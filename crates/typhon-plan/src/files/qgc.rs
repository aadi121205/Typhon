//! QGroundControl `.plan` files.
use super::{FileError, Plan};
use crate::commands::*;
use crate::fence::{self, FenceZone};
use crate::geo::LatLon;
use crate::item::{renumber, MissionItem};
use crate::path;
use serde_json::{json, Value};
use std::collections::HashMap;

fn array<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn point(v: &Value) -> Option<LatLon> {
    Some(LatLon::new(v.get(0)?.as_f64()?, v.get(1)?.as_f64()?)).filter(LatLon::is_valid)
}

fn points(v: &[Value]) -> Option<Vec<LatLon>> {
    v.iter().map(point).collect()
}

fn altitude(v: &Value) -> f32 {
    v.get(2).and_then(Value::as_f64).unwrap_or(0.0) as f32
}

fn invalid(what: &str) -> FileError {
    FileError::Invalid(format!("damaged .plan file: {what}"))
}

pub fn parse_qgc_plan(text: &str) -> Result<Plan, FileError> {
    let root: Value = serde_json::from_str(text).map_err(|e| invalid(&e.to_string()))?;
    if root.get("fileType").and_then(Value::as_str) != Some("Plan") {
        return Err(invalid("it is not marked as a plan"));
    }
    let mut plan = Plan::default();
    if let Some(m) = root.get("mission") {
        parse_mission(m, &mut plan)?;
    }
    if let Some(f) = root.get("geoFence") {
        plan.fence = parse_fence(f)?;
    }
    for p in root.get("rallyPoints").map_or(&[][..], |r| array(r, "points")) {
        let at = point(p).ok_or_else(|| invalid("bad rally point"))?;
        plan.rally.push(MissionItem::global(NAV_RALLY_POINT, FRAME_GLOBAL_RELATIVE_ALT, at.lat, at.lon, altitude(p)));
    }
    renumber(&mut plan.rally, 0);
    Ok(plan)
}

fn parse_mission(m: &Value, plan: &mut Plan) -> Result<(), FileError> {
    plan.vehicle = match m.get("vehicleType").and_then(Value::as_u64) {
        Some(2 | 3 | 4 | 13 | 14 | 15 | 29 | 35) => Some(Vehicle::Copter),
        Some(1 | 19..=25) => Some(Vehicle::Plane),
        Some(10 | 11) => Some(Vehicle::Rover),
        Some(12) => Some(Vehicle::Sub),
        _ => None,
    };
    plan.cruise_speed_ms = m.get("cruiseSpeed").and_then(Value::as_f64).filter(|v| *v > 0.0);
    plan.hover_speed_ms = m.get("hoverSpeed").and_then(Value::as_f64).filter(|v| *v > 0.0);
    let home = m.get("plannedHomePosition").unwrap_or(&Value::Null);
    let at = point(home).unwrap_or_default();
    plan.mission.push(MissionItem::global(NAV_WAYPOINT, FRAME_GLOBAL, at.lat, at.lon, altitude(home)));

    // QGroundControl jumps name the target's doJumpId.
    let mut ids: HashMap<u64, usize> = HashMap::new();
    let mut add = |v: &Value, mission: &mut Vec<MissionItem>| -> Result<(), FileError> {
        let item = parse_simple(v).ok_or_else(|| invalid(&format!("bad mission item {}", mission.len())))?;
        if let Some(id) = v.get("doJumpId").and_then(Value::as_u64) {
            ids.entry(id).or_insert(mission.len());
        }
        mission.push(item);
        Ok(())
    };
    for v in array(m, "items") {
        if v.get("type").and_then(Value::as_str) != Some("ComplexItem") {
            add(v, &mut plan.mission)?;
            continue;
        }
        let kind = v.get("complexItemType").and_then(Value::as_str).unwrap_or("unnamed");
        let items = v.get("TransectStyleComplexItem").map_or(&[][..], |t| array(t, "Items"));
        if items.is_empty() {
            plan.warnings.push(format!("Skipped a \"{kind}\" item: the file does not hold its waypoints"));
        }
        for item in items {
            add(item, &mut plan.mission)?;
        }
        plan.survey_shapes.extend(["polygon", "polyline"].iter().filter_map(|k| points(array(v, k))).filter(|p| !p.is_empty()));
    }
    if plan.mission.len() > u16::MAX as usize {
        return Err(invalid("more than 65535 items"));
    }
    for item in plan.mission.iter_mut().filter(|i| i.command == DO_JUMP) {
        let target = item.params[0];
        match ids.get(&(target.max(0.0) as u64)) {
            Some(i) => item.params[0] = *i as f32,
            None => plan.warnings.push(format!("A jump goes to item {target}, which does not exist")),
        }
    }
    renumber(&mut plan.mission, 0);
    Ok(())
}

fn parse_simple(v: &Value) -> Option<MissionItem> {
    let command = u16::try_from(v.get("command")?.as_u64()?).ok()?;
    let frame = u8::try_from(v.get("frame")?.as_u64()?).ok()?;
    let params = v.get("params")?.as_array()?;
    // null stands for NaN: "not set".
    let param = |i: usize| match params.get(i) {
        None => Some(0.0),
        Some(Value::Null) => Some(f64::NAN),
        Some(p) => p.as_f64(),
    };
    // Old files keep the position apart from the first four parameters.
    let old = v.get("coordinate").filter(|_| params.len() < 7);
    let place = |i: usize| match old {
        Some(c) => c.get(i).map_or(Some(0.0), Value::as_f64),
        None => param(4 + i),
    };
    let scale = xy_scale(command, frame);
    let xy = |v: f64| {
        let v = if v.is_nan() { 0.0 } else { (v * scale).round() };
        (v.abs() <= i32::MAX as f64).then_some(v as i32)
    };
    let z = place(2)? as f32;
    let params = [param(0)? as f32, param(1)? as f32, param(2)? as f32, param(3)? as f32];
    if z.is_infinite() || params.iter().any(|p| p.is_infinite()) {
        return None;
    }
    Some(MissionItem {
        seq: 0,
        frame,
        command,
        current: false,
        autocontinue: v.get("autoContinue").and_then(Value::as_bool).unwrap_or(true),
        params,
        x: xy(place(0)?)?,
        y: xy(place(1)?)?,
        z: if z.is_nan() { 0.0 } else { z },
    })
}

fn parse_fence(f: &Value) -> Result<Vec<MissionItem>, FileError> {
    let inclusion = |v: &Value| v.get("inclusion").and_then(Value::as_bool).unwrap_or(true);
    let mut zones = Vec::new();
    if let Some(p) = f.get("breachReturn").and_then(point) {
        zones.push(FenceZone::ReturnPoint(p));
    }
    for p in array(f, "polygons") {
        let vertices = points(array(p, "polygon")).ok_or_else(|| invalid("bad fence polygon"))?;
        if !vertices.is_empty() {
            zones.push(FenceZone::Polygon { inclusion: inclusion(p), vertices });
        }
    }
    for c in array(f, "circles") {
        let circle = c.get("circle");
        let center = circle.and_then(|c| point(c.get("center")?));
        let radius_m = circle.and_then(|c| c.get("radius")?.as_f64());
        let (Some(center), Some(radius_m)) = (center, radius_m) else { return Err(invalid("bad fence circle")) };
        zones.push(FenceZone::Circle { inclusion: inclusion(c), center, radius_m });
    }
    let items = fence::to_items(&zones);
    if items.len() > u16::MAX as usize {
        return Err(invalid("the fence has too many points"));
    }
    Ok(items)
}

/// Numbers without a fraction are written as integers, NaN as null.
fn number(v: f32) -> Value {
    if v.fract() == 0.0 && v.abs() < 1e9 {
        json!(v as i64)
    } else {
        // Via text, so that 0.1 does not become 0.10000000149011612.
        v.to_string().parse::<f64>().map_or(Value::Null, |v| if v.is_nan() { Value::Null } else { json!(v) })
    }
}

pub fn to_qgc_plan(plan: &Plan) -> Result<String, FileError> {
    let has_home = path::home(&plan.mission).is_some();
    let items: Vec<Value> = plan.mission.iter().enumerate().skip(usize::from(has_home)).map(|(i, it)| {
        let scale = xy_scale(it.command, it.frame);
        let xy = |v: i32| if scale == 1.0 { json!(v) } else { json!(v as f64 / scale) };
        // Ids count from 1. Without home in the list everything moves up by one, jump targets included.
        let shift = usize::from(!has_home);
        let mut p = it.params;
        if it.command == DO_JUMP {
            p[0] += shift as f32;
        }
        let altitude_mode = match AltitudeFrame::from_mav(it.frame) {
            Some(AltitudeFrame::Relative) => 1,
            Some(AltitudeFrame::Terrain) => 4,
            _ => 2,
        };
        json!({
            "type": "SimpleItem", "autoContinue": it.autocontinue, "command": it.command, "doJumpId": i + shift,
            "frame": it.frame, "Altitude": number(it.z), "AltitudeMode": altitude_mode, "AMSLAltAboveTerrain": null,
            "params": [number(p[0]), number(p[1]), number(p[2]), number(p[3]), xy(it.x), xy(it.y), number(it.z)],
        })
    }).collect();
    let home = plan.mission.first().filter(|_| has_home);
    let at = home.and_then(MissionItem::location).or_else(|| plan.mission.iter().find_map(MissionItem::location)).unwrap_or_default();

    let zones = fence::from_items(&plan.fence)
        .map_err(|e| FileError::CannotSave { format: "a .plan file", reason: e.to_string() })?;
    let (mut polygons, mut circles, mut breach_return) = (Vec::new(), Vec::new(), Value::Null);
    for zone in &zones {
        match zone {
            FenceZone::Polygon { inclusion, vertices } => polygons.push(json!({
                "inclusion": inclusion, "version": 1,
                "polygon": vertices.iter().map(|v| json!([v.lat, v.lon])).collect::<Vec<_>>(),
            })),
            FenceZone::Circle { inclusion, center, radius_m } => circles.push(json!({
                "inclusion": inclusion, "version": 1,
                "circle": { "center": [center.lat, center.lon], "radius": radius_m },
            })),
            FenceZone::ReturnPoint(p) => breach_return = json!([p.lat, p.lon, 0]),
        }
    }
    let mut geofence = json!({ "version": 2, "polygons": polygons, "circles": circles });
    if !breach_return.is_null() {
        geofence["breachReturn"] = breach_return;
    }
    let rally: Vec<Value> = plan.rally.iter().map(|r| json!([r.lat(), r.lon(), number(r.z)])).collect();
    let vehicle_type = match plan.vehicle {
        Some(Vehicle::Plane) => 1,
        Some(Vehicle::Rover) => 10,
        Some(Vehicle::Sub) => 12,
        Some(Vehicle::Copter) | None => 2,
    };
    let root = json!({
        "fileType": "Plan", "version": 1, "groundStation": "QGroundControl",
        "geoFence": geofence,
        "rallyPoints": { "version": 2, "points": rally },
        "mission": {
            "version": 2,
            // MAV_AUTOPILOT_ARDUPILOTMEGA
            "firmwareType": 3,
            "vehicleType": vehicle_type,
            "globalPlanAltitudeMode": 1,
            "cruiseSpeed": plan.cruise_speed_ms.unwrap_or(15.0),
            "hoverSpeed": plan.hover_speed_ms.unwrap_or(5.0),
            "plannedHomePosition": [at.lat, at.lon, number(home.map_or(0.0, |h| h.z))],
            "items": items,
        },
    });
    serde_json::to_string_pretty(&root).map_err(|e| FileError::Invalid(e.to_string()))
}
