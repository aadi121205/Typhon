//! Distances, times and gradients of a mission.
use crate::commands::{Vehicle, DO_CHANGE_SPEED};
use crate::geo::{bearing, haversine, LatLon};
use crate::item::MissionItem;
use crate::path::{execution_order, flight_path, ExecutionOrder};
use crate::terrain::Elevation;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Speeds {
    pub cruise_ms: f64,
    pub climb_ms: f64,
    pub descent_ms: f64,
}

impl Default for Speeds {
    /// ArduCopter's defaults.
    fn default() -> Self {
        Self { cruise_ms: 10.0, climb_ms: 2.5, descent_ms: 1.5 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Leg {
    pub from_item: usize,
    pub to_item: usize,
    pub start: LatLon,
    pub end: LatLon,
    /// Horizontal distance.
    pub distance_m: f64,
    /// `None` for vertical legs.
    pub bearing_deg: Option<f64>,
    /// `None` when an altitude is unknown.
    pub climb_m: Option<f64>,
    /// Climb over distance in percent. `None` for vertical legs and unknown altitudes.
    pub gradient_pct: Option<f64>,
    /// Straight-line length including the climb; the horizontal distance when the climb is unknown.
    pub length_m: f64,
    /// Travel time plus the time spent at the end point.
    pub time_s: f64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct MissionStats {
    /// In flight order. Repeated jumps repeat their legs.
    pub legs: Vec<Leg>,
    /// Horizontal distance including loiter circles.
    pub distance_m: f64,
    pub time_s: f64,
    /// `None` without a home position.
    pub max_distance_from_home_m: Option<f64>,
    pub min_altitude_amsl: Option<f64>,
    pub max_altitude_amsl: Option<f64>,
    /// The mission never ends; the numbers count each endless part once.
    pub endless: bool,
    /// The mission was too long to follow to its end.
    pub truncated: bool,
}

/// Statistics of a mission whose item 0 is home. DO_CHANGE_SPEED overrides `speeds` from its place onwards.
/// Not modelled: acceleration, wind, turn radius, the climb to RTL_ALT, and loiter circles with a default radius.
pub fn mission_stats(
    items: &[MissionItem], vehicle: Option<Vehicle>, speeds: Speeds, terrain: Option<&dyn Elevation>,
) -> MissionStats {
    let order = execution_order(items);
    let ExecutionOrder { endless, truncated, .. } = order;
    let points = flight_path(items, &order, vehicle, terrain);
    let mut out = MissionStats { endless, truncated, ..Default::default() };
    let home = crate::path::home(items).flatten();
    out.max_distance_from_home_m = home.and_then(|h| points.iter().map(|p| haversine(h, p.position)).max_by(f64::total_cmp));
    let alts = || points.iter().filter_map(|p| p.altitude_amsl);
    out.min_altitude_amsl = alts().min_by(f64::total_cmp);
    out.max_altitude_amsl = alts().max_by(f64::total_cmp);

    let mut speed = speeds;
    // Speed changes run when their preceding waypoint is reached, so replay them in step with the points.
    let mut pending = order.items.iter().peekable();
    if let Some(first) = points.first() {
        out.distance_m += first.loiter_m;
        out.time_s += first.hold_s + first.loiter_m / speed.cruise_ms;
    }
    for w in points.windows(2) {
        let (a, b) = (w[0], w[1]);
        if a.item != b.item {
            while let Some(i) = pending.next_if(|i| **i != b.item) {
                apply_speed(&items[*i], &mut speed);
            }
            pending.next();
        }
        let distance_m = haversine(a.position, b.position);
        let climb_m = a.altitude_amsl.zip(b.altitude_amsl).map(|(a, b)| b - a);
        let vertical = distance_m < 0.01;
        let c = climb_m.unwrap_or(0.0);
        let climb_time = if c >= 0.0 { c / speed.climb_ms } else { -c / speed.descent_ms };
        let time_s = (distance_m / speed.cruise_ms).max(climb_time) + b.hold_s + b.loiter_m / speed.cruise_ms;
        out.distance_m += distance_m + b.loiter_m;
        out.time_s += time_s;
        out.legs.push(Leg {
            from_item: a.item,
            to_item: b.item,
            start: a.position,
            end: b.position,
            distance_m,
            bearing_deg: (!vertical).then(|| bearing(a.position, b.position)),
            climb_m,
            gradient_pct: climb_m.filter(|_| !vertical).map(|c| c / distance_m * 100.0),
            length_m: distance_m.hypot(c),
            time_s,
        });
    }
    out
}

fn apply_speed(item: &MissionItem, speed: &mut Speeds) {
    let v = item.params[1] as f64;
    if item.command != DO_CHANGE_SPEED || !v.is_finite() || v <= 0.0 {
        return;
    }
    match item.params[0] as i32 {
        0 | 1 => speed.cruise_ms = v,
        2 => speed.climb_ms = v,
        3 => speed.descent_ms = v,
        _ => {}
    }
}
