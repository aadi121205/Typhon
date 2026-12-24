mod common;
use common::Rng;
use std::path::PathBuf;
use typhon_plan::commands::*;
use typhon_plan::fence::{self, FenceZone};
use typhon_plan::files::*;
use typhon_plan::path::home;
use typhon_plan::{renumber, LatLon, MissionItem, PlanKind};

fn plan(text: &str, name: &str) -> Plan {
    match parse(text.as_bytes(), name) {
        Ok(Loaded::Plan(p)) => p,
        other => panic!("not a plan: {other:?}"),
    }
}

fn sample() -> Plan {
    let mut mission = vec![
        MissionItem::global(NAV_WAYPOINT, 0, -35.363262, 149.165237, 584.19),
        MissionItem::global(NAV_TAKEOFF, 3, 0.0, 0.0, 20.0),
        MissionItem { params: [1.5, 0.0, 0.0, f32::NAN], ..MissionItem::global(NAV_WAYPOINT, 3, -35.3601234, -179.9999999, 50.25) },
        MissionItem::global(NAV_SPLINE_WAYPOINT, 10, 12.3456789, 0.0000001, 0.1),
        MissionItem { x: 1, y: 2, ..MissionItem::command(203, [0.1, 1e-7, 3e9, 0.0]) },
        MissionItem::command(DO_JUMP, [2.0, -1.0, 0.0, 0.0]),
        // Unknown to this program; must survive.
        MissionItem { autocontinue: false, ..MissionItem::global(31999, 3, 1.5, -2.5, 7.0) },
        MissionItem { x: 12, y: -34, ..MissionItem::command(31998, [1.0, 2.0, 3.0, 4.0]) },
        MissionItem { x: 15_000, y: -25_000, frame: 1, ..MissionItem::global(NAV_WAYPOINT, 1, 0.0, 0.0, -5.0) },
        MissionItem::command(NAV_RETURN_TO_LAUNCH, [0.0; 4]),
    ];
    renumber(&mut mission, 0);
    let square = [(1.0, 1.0), (1.0, 2.0), (2.0, 2.0), (2.0, 1.0)].map(|(a, b)| LatLon::new(a, b)).to_vec();
    let fence = fence::to_items(&[
        FenceZone::ReturnPoint(LatLon::new(1.5, 1.5)),
        FenceZone::Polygon { inclusion: true, vertices: square.clone() },
        FenceZone::Polygon { inclusion: false, vertices: square[1..].to_vec() },
        FenceZone::Circle { inclusion: true, center: LatLon::new(3.0, 3.0), radius_m: 125.5 },
        FenceZone::Circle { inclusion: false, center: LatLon::new(4.0, 4.0), radius_m: 10.0 },
    ]);
    let mut rally = vec![MissionItem::global(NAV_RALLY_POINT, 3, 5.0, 6.0, 40.0), MissionItem::global(NAV_RALLY_POINT, 3, 5.5, 6.5, 60.0)];
    renumber(&mut rally, 0);
    Plan { mission, fence, rally, ..Default::default() }
}

/// NaN is not equal to itself, so compare the printed form.
fn same(a: &[MissionItem], b: &[MissionItem]) {
    assert_eq!(format!("{a:#?}"), format!("{b:#?}"));
}

#[test]
fn waypoint_round_trip() {
    let p = sample();
    let back = plan(&to_waypoints(&p.mission), "x.waypoints");
    same(&back.mission, &p.mission);
    assert!(back.warnings.is_empty(), "{:?}", back.warnings);
    same(&plan(&to_waypoints(&p.fence), "").fence, &p.fence);
    same(&plan(&to_waypoints(&p.rally), "").rally, &p.rally);
    // Every coordinate survives, not just convenient ones.
    let mut rng = Rng::new(9);
    let mut items: Vec<_> = (0..2000).map(|_| MissionItem {
        x: rng.range(-9e8, 9e8) as i32, y: rng.range(-18e8, 18e8) as i32,
        ..MissionItem::global(16, 3, 0.0, 0.0, rng.range(-100.0, 9000.0) as f32)
    }).collect();
    renumber(&mut items, 0);
    same(&plan(&to_waypoints(&items), "").mission, &items);
}

#[test]
fn mission_planner_waypoints() {
    let p = plan("QGC WPL 110\r\n0\t1\t0\t16\t0\t0\t0\t0\t-35.3632622\t149.1652374\t584.190000\t1\r\n\
        1\t0\t3\t22\t0.00000000\t0.00000000\t0.00000000\t0.00000000\t0.00000000\t0.00000000\t20.000000\t1\r\n\
        2\t0\t3\t16\t0.00000000\t0.00000000\t0.00000000\t0.00000000\t-35.36100000\t149.16500000\t50.000000\t1\r\n\
        3\t0\t0\t203\t0.0\t0.0\t0.0\t0.0\t1.00000000\t0.00000000\t0.000000\t1\r\n", "a.waypoints");
    assert_eq!(home(&p.mission), Some(Some(LatLon::new(-35.3632622, 149.1652374))));
    assert!(p.mission[0].current && !p.mission[1].current);
    assert_eq!((p.mission[2].x, p.mission[2].y, p.mission[2].z), (-353610000, 1491650000, 50.0));
    // The shoot flag is a plain number, not a latitude.
    assert_eq!(p.mission[3].x, 1);
}

#[test]
fn waypoints_with_odd_numbers() {
    let p = plan("QGC WPL 110\n0 0 0 16 0 0 0 0 1 1 0 1\n10 0 3 16 0 0 0 0 1 1 5 1\n20 0 3 16 0 0 0 0 1 1 6 1\n30 0 0 177 20 3 0 0 0 0 0 1\n", "");
    assert_eq!(p.mission[3].params[0], 2.0);
    assert_eq!(p.warnings.len(), 1);
    assert!(p.mission.iter().enumerate().all(|(i, it)| it.seq as usize == i));
}

#[test]
fn damaged_waypoints() {
    for (text, line) in [
        ("QGC WPL 120\n", 1),
        ("QGC WPL 110\n0 0 0 16 0 0 0 0 1 1 0\n", 2),
        ("QGC WPL 110\n\n0 0 0 16 0 0 0 0 1 1 x 1\n", 3),
        ("QGC WPL 110\n0 0 0 70000 0 0 0 0 1 1 0 1\n", 2),
        ("QGC WPL 110\n0 0 0 16 0 0 0 0 900 1 0 1\n", 2),
        ("QGC WPL 110\n0 0 0 16 inf 0 0 0 1 1 0 1\n", 2),
    ] {
        match parse(text.as_bytes(), "x.waypoints") {
            Err(FileError::Line { line: l, .. }) => assert_eq!(l, line, "{text}"),
            other => panic!("{text}: {other:?}"),
        }
    }
}

#[test]
fn qgc_plan_round_trip() {
    let mut p = sample();
    p.vehicle = Some(Vehicle::Plane);
    p.cruise_speed_ms = Some(17.5);
    p.hover_speed_ms = Some(4.0);
    let text = to_qgc_plan(&p).unwrap();
    let back = plan(&text, "x.plan");
    same(&back.mission, &p.mission);
    same(&back.rally, &p.rally);
    same(&back.fence[..1], &p.fence[..1]);
    // Polygons come before circles in this format.
    assert_eq!(back.fence.len(), p.fence.len());
    same(&back.fence, &p.fence);
    assert_eq!((back.vehicle, back.cruise_speed_ms, back.hover_speed_ms), (p.vehicle, p.cruise_speed_ms, p.hover_speed_ms));
    // A list without home gets ids from 1, and its jump still points at the same item.
    let part = Plan { mission: p.mission[1..].to_vec(), ..Default::default() };
    let json: serde_json::Value = serde_json::from_str(&to_qgc_plan(&part).unwrap()).unwrap();
    assert_eq!(json["mission"]["items"][0]["doJumpId"], 1);
    assert_eq!(json["mission"]["items"][4]["params"][0], 3);
}

/// Shaped like files in QGroundControl's and PX4's repositories and its file format documentation.
#[test]
fn qgc_plan_with_survey() {
    let item = |id: u32, command: u32, lat: f64| format!(
        r#"{{"autoContinue":true,"command":{command},"doJumpId":{id},"frame":3,"params":[0,0,0,null,{lat},8.5,20],"type":"SimpleItem"}}"#);
    let text = format!(r#"{{"fileType":"Plan","version":1,"groundStation":"QGroundControl",
        "geoFence":{{"version":2,"circles":[{{"circle":{{"center":[47.39,8.54],"radius":111.05}},"inclusion":false,"version":1}}],
          "polygons":[{{"inclusion":true,"polygon":[[47.4,8.53],[47.4,8.55],[47.3,8.55]],"version":1}}]}},
        "rallyPoints":{{"version":2,"points":[[47.1,8.2,30]]}},
        "mission":{{"version":2,"firmwareType":3,"vehicleType":2,"cruiseSpeed":15,"hoverSpeed":5,"plannedHomePosition":[47.39,8.54,489.3],
          "items":[{},
            {{"type":"ComplexItem","complexItemType":"survey","version":5,"angle":0,"polygon":[[47.1,8.1],[47.2,8.1],[47.2,8.2]],
              "TransectStyleComplexItem":{{"version":2,"Items":[{},{}]}}}},
            {{"type":"ComplexItem","complexItemType":"StructureScan","polygon":[[1,1],[2,2],[3,1]]}},
            {{"autoContinue":true,"command":177,"doJumpId":9,"frame":2,"params":[3,5,0,0,0,0,0],"type":"SimpleItem"}}]}}}}"#,
        item(1, 22, 47.0), item(2, 16, 47.1), item(3, 16, 47.2));
    let p = plan(&text, "survey");
    assert_eq!(p.mission.iter().map(|i| i.command).collect::<Vec<_>>(), [16, 22, 16, 16, 177]);
    assert_eq!(p.mission[4].params[..2], [3.0, 5.0]);
    assert!(p.mission[1].params[3].is_nan());
    assert_eq!((p.mission[0].x, p.mission[0].z), (473900000, 489.3));
    assert_eq!(p.survey_shapes.iter().map(Vec::len).collect::<Vec<_>>(), [3, 3]);
    assert_eq!(p.warnings.len(), 1);
    assert!(p.warnings[0].contains("StructureScan"));
    assert_eq!(p.vehicle, Some(Vehicle::Copter));
    assert_eq!(p.fence.iter().map(|i| i.command).collect::<Vec<_>>(), [5001, 5001, 5001, 5004]);
    assert_eq!((p.rally[0].lat(), p.rally[0].z), (47.1, 30.0));
}

#[test]
fn fen_and_poly() {
    let fen = "#saved by Mission Planner 1.3.80\n-35.363720 149.163651\n-35.358738 149.165070\n-35.359295 149.154434\n-35.372292 149.157135\n-35.358738 149.165070\n";
    // Recognised without help from the name, because the second point closes the polygon.
    for name in ["x.fen", "x"] {
        let p = plan(fen, name);
        assert_eq!(p.fence.iter().map(|i| i.command).collect::<Vec<_>>(), [5000, 5001, 5001, 5001]);
        assert_eq!(p.fence[1].params[0], 3.0);
        let again = plan(&to_fen(&p.fence).unwrap(), "y");
        same(&again.fence, &p.fence);
    }
    let poly = "#saved by Mission Planner 1.3.80\n1 1\n1 2\n2 2\n1 1\n";
    let points = vec![LatLon::new(1.0, 1.0), LatLon::new(1.0, 2.0), LatLon::new(2.0, 2.0)];
    assert_eq!(parse(poly.as_bytes(), "x.poly").unwrap(), Loaded::Polygon(points.clone()));
    assert_eq!(parse(to_poly(&points).as_bytes(), "").unwrap(), Loaded::Polygon(points.clone()));
    assert_eq!(detect(b"1 1\n1 2\n2 2\n3 3\n", "a.fen"), Some(Format::Fen));
    assert_eq!(detect(b"1 1\n1 2\n2 2\n3 3\n", "a.poly"), Some(Format::Poly));
    // What the format cannot hold is refused, not dropped.
    assert!(matches!(to_fen(&sample().fence), Err(FileError::CannotSave { .. })));
    assert!(to_fen(&[]).is_err());
    assert!(parse(b"1 1\n95 2\n", "x.poly").is_err());
}

#[test]
fn rally_lines() {
    let p = plan("RALLY 40.071553\t-105.229401\t10.5\t40.0\t0.0\t0\n", "rally.txt");
    assert_eq!((p.rally[0].command, p.rally[0].x, p.rally[0].z, p.rally[0].frame), (5100, 400715530, 10.5, 3));
}

#[test]
fn params() {
    let text = "#NOTE: 4/7/2017 Plane\nACRO_LOCKING,0\nARMING_CHECK   -1 # comment\n1\t1\tBATT_CAPACITY\t3300.0\t9\n\
        1\t1\tBATT2_CAPACITY\t100.0\t9\t0.0\nDID_ENABLE 1 @READONLY\nlog_bitmask 0xFFFE\n@include other.parm\nACRO_LOCKING,2\n";
    let Loaded::Params(p) = parse(text.as_bytes(), "x.param").unwrap() else { panic!() };
    let values: Vec<_> = p.values.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    assert_eq!(values, [("ACRO_LOCKING", 2.0), ("ARMING_CHECK", -1.0), ("BATT2_CAPACITY", 100.0), ("BATT_CAPACITY", 3300.0), ("DID_ENABLE", 1.0), ("LOG_BITMASK", 65534.0)]);
    assert_eq!(p.warnings.len(), 2);
    for style in [ParamStyle::MissionPlanner, ParamStyle::MavProxy] {
        let text = to_param_text([("A_B", 0.1f32 as f64), ("C", -3.0), ("D", 1e-7f32 as f64)], style);
        let back = parse_params(&text).unwrap();
        assert_eq!(back.values.values().map(|v| *v as f32).collect::<Vec<_>>(), [0.1, -3.0, 1e-7]);
        assert!(text.contains(if style == ParamStyle::MavProxy { "A_B              0.1\n" } else { "A_B,0.1\n" }));
    }
    let p = parse_params("A,1\nB,x\nNAME_LONGER_THAN_16,1\nC,nan\n").unwrap();
    assert_eq!((p.values.len(), p.warnings.len()), (1, 3));
    assert!(p.warnings[0].starts_with("Line 2"));
    assert!(parse_params("A,nan").is_err());
}

#[test]
fn param_diff() {
    let map = |t| parse_params(t).unwrap().values;
    // 0.135 as a float prints as 0.13500000536441803; MAVProxy rounds to six decimals.
    let left = map("SAME,1\nROUND,0.13500000536441803\nTINY,0.1234567\nCHANGED,1\nGONE,5\n");
    let right = map("SAME,1.0\nROUND,0.135\nTINY,0.123457\nCHANGED,1.01\nNEW,6\n");
    let diff: Vec<_> = diff_params(&left, &right).into_iter().map(|d| (d.name, d.left, d.right)).collect();
    assert_eq!(diff, [("CHANGED".into(), Some(1.0), Some(1.01)), ("GONE".into(), Some(5.0), None), ("NEW".into(), None, Some(6.0))]);
}

const KML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<kml xmlns="http://www.opengis.net/kml/2.2" xmlns:gx="http://www.google.com/kml/ext/2.2"><Document><name>Doc</name>
<Folder><Placemark><name> Field </name><Polygon><outerBoundaryIs><LinearRing><coordinates>
  149.1,-35.1,0 149.2,-35.1,0
  149.2, -35.2, 0 149.1,-35.1,0 </coordinates></LinearRing></outerBoundaryIs>
  <innerBoundaryIs><LinearRing><coordinates>149.15,-35.12 149.16,-35.12 149.16,-35.13 149.15,-35.12</coordinates></LinearRing></innerBoundaryIs>
</Polygon></Placemark></Folder>
<Placemark><MultiGeometry><LineString><coordinates>1,2,3 4,5,6</coordinates></LineString>
  <Point><coordinates>7,8</coordinates></Point></MultiGeometry></Placemark>
<Placemark><name>T</name><gx:Track><gx:coord>1 2 3</gx:coord><gx:coord>1.5 2 4</gx:coord></gx:Track></Placemark>
</Document></kml>"#;

#[test]
fn kml_and_kmz() {
    let shapes = parse_kml(KML).unwrap();
    assert_eq!(shapes.len(), 4);
    assert_eq!(shapes[0].name.as_deref(), Some("Field"));
    let Geometry::Polygon { outer, holes } = &shapes[0].geometry else { panic!() };
    assert_eq!(outer, &[LatLon::new(-35.1, 149.1), LatLon::new(-35.1, 149.2), LatLon::new(-35.2, 149.2)]);
    assert_eq!(holes[0].len(), 3);
    let Geometry::Line(line) = &shapes[1].geometry else { panic!() };
    assert_eq!((line[1].position, line[1].altitude_m), (LatLon::new(5.0, 4.0), Some(6.0)));
    let Geometry::Point(point) = &shapes[2].geometry else { panic!() };
    assert_eq!((shapes[2].name.as_deref(), point.position, point.altitude_m), (None, LatLon::new(8.0, 7.0), None));
    assert_eq!(shapes[3].name.as_deref(), Some("T"));

    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for (name, text) in [("images/a.png", "x"), ("doc.kml", KML)] {
        zip.start_file(name, options).unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    let bytes = zip.finish().unwrap().into_inner();
    assert_eq!(detect(&bytes, "whatever"), Some(Format::Kmz));
    assert_eq!(parse(&bytes, "").unwrap(), Loaded::Shapes(shapes));
}

#[test]
fn geojson() {
    let text = r#"{"type":"FeatureCollection","features":[
      {"type":"Feature","properties":{"name":"A"},"geometry":{"type":"Polygon","coordinates":[[[1,2],[3,2],[3,4],[1,2]],[[1.5,2.5],[2,2.5],[2,3],[1.5,2.5]]]}},
      {"type":"Feature","properties":null,"geometry":{"type":"GeometryCollection","geometries":[
         {"type":"MultiLineString","coordinates":[[[1,2],[3,4,5]],[[6,7],[8,9]]]},{"type":"MultiPoint","coordinates":[[1,1],[2,2]]}]}},
      {"type":"Feature","properties":{},"geometry":null},
      {"type":"Feature","properties":{},"geometry":{"type":"MultiPolygon","coordinates":[[[[1,2],[3,2],[3,4],[1,2]]]]}}]}"#;
    let Loaded::Shapes(s) = parse(text.as_bytes(), "").unwrap() else { panic!() };
    assert_eq!(s.len(), 6);
    assert_eq!(s[0].name.as_deref(), Some("A"));
    let Geometry::Polygon { outer, holes } = &s[0].geometry else { panic!() };
    assert_eq!((outer[1], outer.len(), holes.len()), (LatLon::new(2.0, 3.0), 3, 1));
    let Geometry::Line(l) = &s[1].geometry else { panic!() };
    assert_eq!(l[1].altitude_m, Some(5.0));
    for bad in [r#"{"type":"Point","coordinates":[500,2]}"#, r#"{"type":"Circle"}"#, r#"{"type":"Polygon","coordinates":[]}"#] {
        assert!(parse(bad.as_bytes(), "").is_err());
    }
}

#[test]
fn exports() {
    let p = sample();
    let kml = to_kml(&p).unwrap();
    // Our own importer reads it back: path, items, fence zones and rally points.
    let shapes = parse_kml(&kml).unwrap();
    let count = |f: fn(&Geometry) -> bool| shapes.iter().filter(|s| f(&s.geometry)).count();
    assert_eq!(count(|g| matches!(g, Geometry::Line(_))), 1);
    assert_eq!(count(|g| matches!(g, Geometry::Polygon { .. })), 4);
    let Some(Geometry::Line(l)) = shapes.iter().map(|s| &s.geometry).find(|g| matches!(g, Geometry::Line(_))) else { panic!() };
    assert_eq!(l[0].position, LatLon::new(-35.3601234, -179.9999999));

    let gpx = to_gpx(&p);
    let doc = roxmltree::Document::parse(&gpx).unwrap();
    let all = |tag: &str| doc.descendants().filter(|n| n.tag_name().name() == tag).collect::<Vec<_>>();
    assert_eq!(all("wpt").len(), 3);
    let route = all("rtept");
    assert_eq!(route[0].attribute("lat"), Some("-35.3601234"));
    // 584.19 home plus 50.25; the terrain-relative point has no known elevation.
    assert_eq!(route[0].first_element_child().unwrap().text(), Some("634.44"));
    assert_eq!(route[1].first_element_child().unwrap().tag_name().name(), "name");
}

#[test]
fn detection() {
    for (text, format) in [
        ("\u{feff}QGC WPL 110\n", Some(Format::Waypoints)),
        ("  <?xml version='1.0'?><kml></kml>", Some(Format::Kml)),
        ("<gpx></gpx>", None),
        ("{\"fileType\":\"Plan\"}", Some(Format::QgcPlan)),
        ("{\"fileType\":\"GeoFence\"}", None),
        ("{\"a\":1}", None),
        ("# c\nSYSID_THISMAV 1\n", Some(Format::Params)),
        ("hello world\n", None),
        ("", None),
    ] {
        assert_eq!(detect(text.as_bytes(), ""), format, "{text}");
    }
}

#[test]
fn save_and_load() {
    let dir = std::env::temp_dir().join(format!("typhon-plan-files-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = sample();
    for (name, kind) in [("m.waypoints", PlanKind::Mission), ("f.txt", PlanKind::Fence), ("p.plan", PlanKind::Mission)] {
        let path: PathBuf = dir.join(name);
        save_plan(&path, &p, kind).unwrap();
        let Loaded::Plan(back) = load(&path).unwrap() else { panic!() };
        same(back.items(kind), p.items(kind));
    }
    assert!(save_plan(&dir.join("x.doc"), &p, PlanKind::Mission).is_err());
    assert!(matches!(load(&dir.join("missing")), Err(FileError::Io(_))));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3, "no temporary files stay behind");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Truncations and random damage of every format: errors are fine, panics are not.
#[test]
fn damaged_files_do_not_panic() {
    let p = sample();
    let mut files = vec![
        to_waypoints(&p.mission), to_waypoints(&p.fence), to_qgc_plan(&p).unwrap(), KML.to_string(),
        "RALLY 40.0 -105.0 1 2 3 0\n".into(), "A,1\nB 2\n1 1 C 3 9\n".into(), "1 1\n1 2\n2 2\n1 1\n".into(),
        r#"{"type":"Polygon","coordinates":[[[1,2],[3,2],[3,4],[1,2]]]}"#.into(),
    ];
    files.push("[".repeat(100_000));
    files.push(format!("{{\"type\":{}", "[".repeat(100_000)));
    files.push(format!("<kml>{}", "<Folder>".repeat(50_000)));
    let mut rng = Rng::new(11);
    let junk = b"-9e{}[]<>\"\0,\xff 1";
    for text in &files {
        let bytes = text.as_bytes();
        for i in 0..300 {
            let mut b = bytes.to_vec();
            if i % 2 == 0 {
                b.truncate((rng.unit() * b.len() as f64) as usize);
            }
            for _ in 0..rng.next() % 5 {
                if !b.is_empty() {
                    let at = (rng.next() % b.len() as u64) as usize;
                    b[at] = junk[(rng.next() % junk.len() as u64) as usize];
                }
            }
            for name in ["", "x.fen"] {
                if let Ok(Loaded::Plan(p)) = parse(&b, name) {
                    // Whatever was accepted can be handled further.
                    _ = to_qgc_plan(&p);
                    _ = to_kml(&p);
                    _ = typhon_plan::validate::validate_mission(&p.mission, &typhon_plan::validate::Checks::new(Vehicle::Copter));
                    _ = typhon_plan::validate::validate_fence(&p.fence);
                }
            }
            if bytes.len() > 50_000 && i > 5 {
                break;
            }
        }
    }
    for b in [&b"PK\x03\x04"[..], b"PK\x03\x04garbage garbage garbage", b"\xff\xfe\x00"] {
        assert!(parse(b, "x.kmz").is_err());
    }
}

/// Reads every mission, fence, rally, parameter, plan and KML file below the directories in TYPHON_SAMPLES
/// (separated by colons). Run with `cargo test -- --ignored`.
#[test]
#[ignore = "needs a directory of real files"]
fn real_files() {
    let mut dirs: Vec<PathBuf> = std::env::var("TYPHON_SAMPLES").expect("TYPHON_SAMPLES").split(':').map(PathBuf::from).collect();
    let (mut good, mut bad) = (0, 0);
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                dirs.push(path);
                continue;
            }
            let ext = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
            let is_text_plan = ext == "txt" && std::fs::read(&path).is_ok_and(|b| b.starts_with(b"QGC WPL") || b.starts_with(b"RALLY"));
            if !is_text_plan && !["waypoints", "plan", "parm", "param", "params", "kml", "kmz", "fen", "poly"].contains(&ext.as_str()) {
                continue;
            }
            match load(&path) {
                Ok(Loaded::Plan(p)) => {
                    good += 1;
                    same(&plan(&to_waypoints(&p.mission), "").mission, &p.mission);
                    if !p.mission.is_empty() {
                        let again = plan(&to_qgc_plan(&p).unwrap(), "");
                        assert_eq!(again.mission.len(), p.mission.len(), "{path:?}");
                    }
                }
                Ok(_) => good += 1,
                Err(e) => {
                    bad += 1;
                    println!("{}: {e}", path.display());
                }
            }
        }
    }
    println!("{good} files read, {bad} refused");
    assert!(good > 0);
}
