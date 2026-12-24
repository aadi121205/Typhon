//! What the vehicle will do with a mission: item order after jumps, and the positions and altitudes it visits.
use crate::commands::*;
use crate::geo::LatLon;
use crate::item::MissionItem;
use crate::terrain::Elevation;
use std::collections::HashMap;

/// Longest item sequence that is followed. Nested jumps can otherwise repeat billions of times.
pub const MAX_STEPS: usize = 20_000;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ExecutionOrder {
    /// Item indices in the order they run, without home and jumps.
    pub items: Vec<usize>,
    /// The mission contains a jump that repeats forever or an unlimited loiter. Such a jump is followed zero times,
    /// and the order ends at the loiter.
    pub endless: bool,
    /// Stopped at [`MAX_STEPS`].
    pub truncated: bool,
}

/// Index a DO_JUMP or DO_JUMP_TAG at `index` goes to. `None` if it is not a jump or its target does not exist.
/// Targets are item numbers, which must equal the indices plus the number of the first item.
pub fn jump_target(items: &[MissionItem], index: usize) -> Option<usize> {
    let item = items.get(index)?;
    let p1 = item.params[0];
    match item.command {
        DO_JUMP if p1 >= 0.0 => {
            let i = (p1 as usize).checked_sub(items.first()?.seq as usize)?;
            // Item 0 is home, which ArduPilot refuses as a target.
            (i < items.len() && p1 as usize != 0).then_some(i)
        }
        DO_JUMP_TAG => items.iter().position(|t| t.command == JUMP_TAG && t.params[0] == p1),
        _ => None,
    }
}

pub(crate) fn is_jump(item: &MissionItem) -> bool {
    matches!(item.command, DO_JUMP | DO_JUMP_TAG)
}

/// Follows jumps the way ArduPilot does. `items[0]` is home when its number is 0.
pub fn execution_order(items: &[MissionItem]) -> ExecutionOrder {
    let mut out = ExecutionOrder::default();
    let mut runs: HashMap<usize, (u32, Option<usize>)> = HashMap::new();
    let mut i = first_index(items);
    let mut steps = 0;
    while let Some(item) = items.get(i) {
        steps += 1;
        if steps > MAX_STEPS {
            out.truncated = true;
            break;
        }
        if !is_jump(item) {
            out.items.push(i);
            if item.command == NAV_LOITER_UNLIM {
                out.endless = true;
                break;
            }
            i += 1;
            continue;
        }
        let (count, target) = runs.entry(i).or_insert_with(|| (0, jump_target(items, i)));
        let Some(target) = *target else { break };
        if item.params[1] < 0.0 {
            out.endless = true;
            i += 1;
        } else if *count < item.params[1] as u32 {
            *count += 1;
            i = target;
        } else {
            *count = 0;
            i += 1;
        }
    }
    out
}

fn first_index(items: &[MissionItem]) -> usize {
    usize::from(home(items).is_some())
}

/// Home, stored as item 0 of a mission. `None` when it is missing; its position is `None` when not set yet.
pub fn home(items: &[MissionItem]) -> Option<Option<LatLon>> {
    let h = items.first().filter(|h| h.seq == 0 && h.command == NAV_WAYPOINT)?;
    Some(h.location())
}

/// Home altitude above sea level.
pub fn home_altitude(items: &[MissionItem]) -> Option<f64> {
    home(items)??;
    items.first().filter(|h| h.z.is_finite()).map(|h| h.z as f64)
}

/// Altitude above sea level of `z` metres in `frame` at `pos`.
pub fn resolve_altitude(
    z: f64, frame: AltitudeFrame, pos: Option<LatLon>, home_amsl: Option<f64>, terrain: Option<&dyn Elevation>,
) -> Option<f64> {
    match frame {
        AltitudeFrame::Absolute => Some(z),
        AltitudeFrame::Relative => home_amsl.map(|h| h + z),
        AltitudeFrame::Terrain => terrain?.elevation(pos?).map(|t| t + z),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathPoint {
    /// Index of the item that leads here.
    pub item: usize,
    pub position: LatLon,
    pub altitude_amsl: Option<f64>,
    /// Height above ground being held, when the item uses the terrain frame.
    pub terrain_offset: Option<f64>,
    /// Seconds spent here, from holds and delays.
    pub hold_s: f64,
    /// Distance flown here, from loiter turns.
    pub loiter_m: f64,
}

/// The positions visited, starting at home when it is known. An item that changes only the altitude, such as a
/// takeoff, gives a point at the same position.
pub fn flight_path(
    items: &[MissionItem], order: &ExecutionOrder, vehicle: Option<Vehicle>, terrain: Option<&dyn Elevation>,
) -> Vec<PathPoint> {
    let home_amsl = home_altitude(items);
    let mut out: Vec<PathPoint> = Vec::new();
    if let Some(Some(position)) = home(items) {
        out.push(PathPoint { item: 0, position, altitude_amsl: home_amsl, terrain_offset: None, hold_s: 0.0, loiter_m: 0.0 });
    }
    for &i in &order.items {
        let Some(item) = items.get(i).filter(|it| is_nav(it.command)) else { continue };
        let secs = |s: f32| if s.is_finite() { s.max(0.0) as f64 } else { 0.0 };
        let last = out.last().copied();
        match item.command {
            NAV_DELAY => {
                if let Some(l) = out.last_mut() {
                    l.hold_s += secs(item.params[0]);
                }
                continue;
            }
            NAV_RETURN_TO_LAUNCH => {
                if let Some(Some(position)) = home(items) {
                    let alt = last.and_then(|l| l.altitude_amsl);
                    out.push(PathPoint { item: i, position, altitude_amsl: alt, terrain_offset: None, hold_s: 0.0, loiter_m: 0.0 });
                    if vehicle != Some(Vehicle::Plane) {
                        out.push(PathPoint { item: i, position, altitude_amsl: home_amsl, terrain_offset: None, hold_s: 0.0, loiter_m: 0.0 });
                    }
                }
                continue;
            }
            c if !has_location(c, item.frame) => continue,
            _ => {}
        }
        let Some(frame) = AltitudeFrame::from_mav(item.frame) else { continue };
        let climbs_in_place = matches!(item.command, NAV_TAKEOFF | NAV_VTOL_TAKEOFF | NAV_CONTINUE_AND_CHANGE_ALT);
        let here = last.map(|l| l.position);
        let target = if climbs_in_place { here.or(item.location()) } else { item.location().or(here) };
        let Some(position) = target else { continue };
        let keeps_altitude = vehicle == Some(Vehicle::Copter) && item.z == 0.0 && !climbs_in_place;
        let lands_vertically = item.command == NAV_VTOL_LAND
            || (item.command == NAV_LAND && matches!(vehicle, Some(Vehicle::Copter | Vehicle::Sub)));
        let mut point = PathPoint {
            item: i,
            position,
            altitude_amsl: resolve_altitude(item.z as f64, frame, Some(position), home_amsl, terrain),
            terrain_offset: (frame == AltitudeFrame::Terrain).then_some(item.z as f64),
            hold_s: 0.0,
            loiter_m: 0.0,
        };
        if keeps_altitude || lands_vertically {
            point.altitude_amsl = last.and_then(|l| l.altitude_amsl);
            point.terrain_offset = last.and_then(|l| l.terrain_offset);
        }
        match item.command {
            NAV_WAYPOINT | NAV_SPLINE_WAYPOINT if vehicle != Some(Vehicle::Plane) => point.hold_s = secs(item.params[0]),
            NAV_LOITER_TIME => point.hold_s = secs(item.params[0]),
            NAV_LOITER_TURNS => point.loiter_m = secs(item.params[0]) * std::f64::consts::TAU * secs(item.params[2].abs()),
            _ => {}
        }
        out.push(point);
        if lands_vertically {
            let ground = terrain.and_then(|t| t.elevation(position)).or(home_amsl);
            out.push(PathPoint { altitude_amsl: ground, terrain_offset: None, hold_s: 0.0, loiter_m: 0.0, ..point });
        }
    }
    out
}
