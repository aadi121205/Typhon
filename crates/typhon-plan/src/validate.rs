//! Mission and fence checks that help before an upload.
use crate::commands::*;
use crate::fence::{self, FenceZone};
use crate::geo::{haversine, is_self_intersecting, open_ring};
use crate::item::MissionItem;
use crate::path::{execution_order, flight_path, home, is_jump, jump_target};
use crate::terrain::{elevation_profile, Elevation};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Info,
    Warning,
    /// The autopilot will refuse the item or something dangerous is likely.
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IssueKind {
    Empty,
    MissingTakeoff,
    NoLanding,
    FirstWaypointFar,
    UnknownCommand,
    UnsupportedCommand,
    UnsupportedFrame,
    InvalidPosition,
    InvalidParameter,
    ZeroAltitude,
    BelowHome,
    BelowTerrain,
    LowClearance,
    OutsideFence,
    LegLeavesFence,
    JumpTarget,
    JumpLoop,
    RepeatsForever,
    TooLong,
    FencePolygon,
    FenceCircle,
    FenceItems,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Issue {
    pub severity: Severity,
    pub kind: IssueKind,
    /// Index of the item at fault.
    pub item: Option<usize>,
    pub message: String,
}

pub struct Checks<'a> {
    pub vehicle: Vehicle,
    pub fence: &'a [FenceZone],
    /// Any inclusion zone is enough (bit 1 of FENCE_OPTIONS).
    pub fence_union: bool,
    pub terrain: Option<&'a dyn Elevation>,
    pub min_clearance_m: f64,
    pub max_first_waypoint_m: f64,
}

impl Checks<'_> {
    pub fn new(vehicle: Vehicle) -> Self {
        Self { vehicle, fence: &[], fence_union: false, terrain: None, min_clearance_m: 10.0, max_first_waypoint_m: 500.0 }
    }
}

/// Checks a mission whose item 0 is home. Issues come in item order, those about the whole mission first.
pub fn validate_mission(items: &[MissionItem], checks: &Checks) -> Vec<Issue> {
    let mut out = Vec::new();
    let mut add = |severity, kind, item: Option<usize>, message: String| out.push(Issue { severity, kind, item, message });
    use Severity::*;
    let vehicle = checks.vehicle;
    let flies = matches!(vehicle, Vehicle::Copter | Vehicle::Plane);
    let first = usize::from(home(items).is_some());
    if items.len() <= first {
        add(Warning, IssueKind::Empty, None, "The mission has no items".into());
        return out;
    }

    for (i, item) in items.iter().enumerate().skip(first) {
        check_item(i, item, vehicle, &mut add);
        if is_jump(item) {
            if jump_target(items, i).is_none() {
                let what = if item.command == DO_JUMP { "item" } else { "tag" };
                add(Error, IssueKind::JumpTarget, Some(i), format!("Jumps to {what} {}, which does not exist", item.params[0]));
            } else if item.params[1] < 0.0 {
                add(Info, IssueKind::RepeatsForever, Some(i), "Jump repeats forever".into());
            }
        }
    }
    for i in jump_loops(items) {
        add(Error, IssueKind::JumpLoop, Some(i), "Jump loops without a navigation command in between".into());
    }

    let order = execution_order(items);
    if order.truncated {
        add(Warning, IssueKind::TooLong, None, "Jumps make the mission too long to check fully".into());
    }
    let mut navs = order.items.iter().filter(|i| is_nav(items[**i].command));
    if flies {
        let takes_off = navs.clone().map(|i| items[*i].command).find(|c| *c != NAV_DELAY)
            .is_some_and(|c| matches!(c, NAV_TAKEOFF | NAV_VTOL_TAKEOFF));
        if !takes_off {
            add(Warning, IssueKind::MissingTakeoff, None, "The mission does not start with a takeoff".into());
        }
        let ends = navs.next_back().is_some_and(|i| {
            matches!(items[*i].command, NAV_LAND | NAV_VTOL_LAND | NAV_RETURN_TO_LAUNCH | NAV_LOITER_UNLIM)
        });
        if !ends && !order.endless && !order.truncated {
            add(Info, IssueKind::NoLanding, None, "The mission does not end with a landing or return".into());
        }
    }

    let points = flight_path(items, &order, Some(vehicle), checks.terrain);
    if let Some(Some(h)) = home(items) {
        if let Some(p) = points.iter().find(|p| p.item != 0 && haversine(h, p.position) > 0.1) {
            let d = haversine(h, p.position);
            if d > checks.max_first_waypoint_m {
                add(Warning, IssueKind::FirstWaypointFar, Some(p.item), format!("The first waypoint is {d:.0} m from home"));
            }
        }
    }

    let mut seen = std::collections::HashSet::new();
    for (n, p) in points.iter().enumerate().filter(|(_, p)| p.item >= first) {
        let ok = fence::allows(checks.fence, p.position, checks.fence_union);
        if !ok && seen.insert((p.item, IssueKind::OutsideFence)) {
            add(Error, IssueKind::OutsideFence, Some(p.item), "Outside the fence".into());
        }
        let Some(from) = n.checked_sub(1).and_then(|n| points.get(n)) else { continue };
        if ok && fence::allows(checks.fence, from.position, checks.fence_union)
            && !fence::allows_leg(checks.fence, from.position, p.position, checks.fence_union)
            && seen.insert((p.item, IssueKind::LegLeavesFence))
        {
            add(Error, IssueKind::LegLeavesFence, Some(p.item), "The way here crosses the fence".into());
        }
    }

    if let Some(terrain) = checks.terrain.filter(|_| flies) {
        let on_ground = |i: usize| i < first || matches!(items[i].command, NAV_TAKEOFF | NAV_VTOL_TAKEOFF | NAV_LAND | NAV_VTOL_LAND | NAV_RETURN_TO_LAUNCH);
        let mut worst: std::collections::BTreeMap<usize, f64> = Default::default();
        for s in elevation_profile(&points, terrain, 30.0) {
            // Around takeoff and landing the vehicle is meant to be low.
            if let Some(c) = s.clearance_m.filter(|_| !(on_ground(s.item) || (s.leg_fraction == 0.0 && on_ground(s.from_item)))) {
                let w = worst.entry(s.item).or_insert(f64::INFINITY);
                *w = w.min(c);
            }
        }
        for (i, c) in worst {
            if c < 0.0 {
                add(Error, IssueKind::BelowTerrain, Some(i), format!("Goes {:.0} m below the terrain", -c));
            } else if c < checks.min_clearance_m {
                add(Warning, IssueKind::LowClearance, Some(i), format!("Only {c:.0} m above the terrain"));
            }
        }
    }
    out.sort_by_key(|i| i.item);
    out
}

fn check_item(i: usize, item: &MissionItem, vehicle: Vehicle, add: &mut impl FnMut(Severity, IssueKind, Option<usize>, String)) {
    use Severity::*;
    let Some(info) = info(item.command) else {
        return add(Error, IssueKind::UnknownCommand, Some(i), format!("Unknown command {}", item.command));
    };
    if !info.vehicles.contains(vehicle) || matches!(info.kind, CommandKind::Fence | CommandKind::Rally) {
        add(Error, IssueKind::UnsupportedCommand, Some(i), format!("{vehicle:?} does not support {}", info.name));
    }
    // The fields AP_Mission::sanity_check_params lets be NaN.
    let nan_ok: &[usize] = match item.command {
        NAV_WAYPOINT | NAV_LOITER_UNLIM | NAV_LAND | NAV_TAKEOFF | NAV_VTOL_TAKEOFF => &[3],
        NAV_ARC_WAYPOINT => &[1, 2, 3],
        NAV_VTOL_LAND => &[2, 3],
        _ => &[],
    };
    for (n, p) in item.params.iter().enumerate() {
        if p.is_infinite() || (p.is_nan() && !nan_ok.contains(&n)) {
            add(Error, IssueKind::InvalidParameter, Some(i), format!("Parameter {} is not a number", n + 1));
        }
    }
    if !info.has_location {
        return;
    }
    let Some(frame) = AltitudeFrame::from_mav(item.frame) else {
        return add(Error, IssueKind::UnsupportedFrame, Some(i), format!("Unsupported frame {}", item.frame));
    };
    if !item.position().is_valid() || !item.z.is_finite() || item.z.abs() >= 83_000.0 {
        return add(Error, IssueKind::InvalidPosition, Some(i), "Invalid position".into());
    }
    let flies = matches!(vehicle, Vehicle::Copter | Vehicle::Plane);
    let at_altitude = is_nav(item.command) && !matches!(item.command, NAV_LAND | NAV_VTOL_LAND | NAV_PAYLOAD_PLACE);
    if flies && at_altitude && frame != AltitudeFrame::Absolute {
        if item.z == 0.0 {
            add(Warning, IssueKind::ZeroAltitude, Some(i), "Altitude is 0".into());
        } else if item.z < 0.0 {
            let (kind, what) = if frame == AltitudeFrame::Terrain { (IssueKind::BelowTerrain, "the terrain") } else { (IssueKind::BelowHome, "home") };
            add(Warning, kind, Some(i), format!("Altitude is {:.0} m below {what}", -item.z));
        }
    }
}

/// One jump of every cycle that contains no navigation command.
fn jump_loops(items: &[MissionItem]) -> Vec<usize> {
    let next = |i: usize| -> Option<usize> {
        let item = items.get(i).filter(|it| !is_nav(it.command))?;
        if is_jump(item) && item.params[1] != 0.0 { jump_target(items, i) } else { Some(i + 1).filter(|n| *n < items.len()) }
    };
    // 0 = new, otherwise the number of the walk that visited the item.
    let mut visited = vec![0usize; items.len()];
    let mut loops = Vec::new();
    for start in 0..items.len() {
        let mut at = Some(start);
        while let Some(i) = at {
            if visited[i] == start + 1 {
                // Back in this walk: find the jump that closes the cycle.
                let mut j = i;
                while !is_jump(&items[j]) {
                    j += 1;
                }
                loops.push(j);
            }
            if visited[i] != 0 {
                break;
            }
            visited[i] = start + 1;
            at = next(i);
        }
    }
    loops
}

/// Checks the shapes of a fence.
pub fn validate_fence(items: &[MissionItem]) -> Vec<Issue> {
    let zones = match fence::from_items(items) {
        Ok(z) => z,
        Err(e) => {
            let message = e.to_string();
            return vec![Issue { severity: Severity::Error, kind: IssueKind::FenceItems, item: None, message }];
        }
    };
    let mut out = Vec::new();
    let mut at = 0;
    for zone in &zones {
        let mut add = |kind, message: &str| {
            out.push(Issue { severity: Severity::Error, kind, item: Some(at), message: message.into() });
        };
        match zone {
            FenceZone::Polygon { vertices, .. } => {
                let n = open_ring(vertices).len();
                if n < 3 {
                    add(IssueKind::FencePolygon, "The polygon needs at least 3 vertices");
                } else if n > 255 {
                    add(IssueKind::FencePolygon, "The polygon has more than 255 vertices");
                } else if is_self_intersecting(vertices) {
                    add(IssueKind::FencePolygon, "The polygon crosses itself");
                }
                at += vertices.len();
            }
            FenceZone::Circle { radius_m, .. } => {
                if radius_m.is_nan() || *radius_m <= 0.0 {
                    add(IssueKind::FenceCircle, "The circle has no radius");
                }
                at += 1;
            }
            FenceZone::ReturnPoint(_) => at += 1,
        }
    }
    out
}
