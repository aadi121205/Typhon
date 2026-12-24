//! Geofence zones and their mission-item form.
use crate::commands::{
    has_location, FRAME_GLOBAL, NAV_FENCE_CIRCLE_EXCLUSION, NAV_FENCE_CIRCLE_INCLUSION, NAV_FENCE_POLYGON_EXCLUSION,
    NAV_FENCE_POLYGON_INCLUSION, NAV_FENCE_RETURN_POINT,
};
use crate::geo::{distance_to_segment, haversine, interpolate, open_ring, point_in_polygon, LatLon, LocalFrame};
use crate::item::{renumber, MissionItem};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FenceZone {
    Polygon { inclusion: bool, vertices: Vec<LatLon> },
    Circle { inclusion: bool, center: LatLon, radius_m: f64 },
    ReturnPoint(LatLon),
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FenceError {
    #[error("item {0} is not a fence item")]
    NotFence(usize),
    #[error("polygon starting at item {item} should have {expected} vertices but has {found}")]
    VertexCount { item: usize, expected: usize, found: usize },
}

/// Fence items numbered from 0, ready for upload.
pub fn to_items(zones: &[FenceZone]) -> Vec<MissionItem> {
    let mut out = Vec::new();
    let mut push = |command, p1: f32, p: LatLon| {
        let mut item = MissionItem::global(command, FRAME_GLOBAL, p.lat, p.lon, 0.0);
        item.params[0] = p1;
        out.push(item);
    };
    for zone in zones {
        match zone {
            FenceZone::Polygon { inclusion, vertices } => {
                let ring = open_ring(vertices);
                let command = if *inclusion { NAV_FENCE_POLYGON_INCLUSION } else { NAV_FENCE_POLYGON_EXCLUSION };
                ring.iter().for_each(|v| push(command, ring.len() as f32, *v));
            }
            FenceZone::Circle { inclusion, center, radius_m } => {
                let command = if *inclusion { NAV_FENCE_CIRCLE_INCLUSION } else { NAV_FENCE_CIRCLE_EXCLUSION };
                push(command, *radius_m as f32, *center);
            }
            FenceZone::ReturnPoint(p) => push(NAV_FENCE_RETURN_POINT, 0.0, *p),
        }
    }
    renumber(&mut out, 0);
    out
}

pub fn from_items(items: &[MissionItem]) -> Result<Vec<FenceZone>, FenceError> {
    let mut zones = Vec::new();
    let mut i = 0;
    while let Some(item) = items.get(i) {
        let inclusion = matches!(item.command, NAV_FENCE_POLYGON_INCLUSION | NAV_FENCE_CIRCLE_INCLUSION);
        match item.command {
            NAV_FENCE_RETURN_POINT => zones.push(FenceZone::ReturnPoint(item.position())),
            NAV_FENCE_CIRCLE_INCLUSION | NAV_FENCE_CIRCLE_EXCLUSION => zones.push(FenceZone::Circle {
                inclusion,
                center: item.position(),
                radius_m: item.params[0] as f64,
            }),
            NAV_FENCE_POLYGON_INCLUSION | NAV_FENCE_POLYGON_EXCLUSION => {
                let expected = item.params[0].max(1.0) as usize;
                let vertices: Vec<_> = items[i..].iter().take(expected)
                    .take_while(|v| v.command == item.command && v.params[0] == item.params[0])
                    .map(MissionItem::position).collect();
                if vertices.len() != expected {
                    return Err(FenceError::VertexCount { item: i, expected, found: vertices.len() });
                }
                i += expected - 1;
                zones.push(FenceZone::Polygon { inclusion, vertices });
            }
            _ => return Err(FenceError::NotFence(i)),
        }
        i += 1;
    }
    Ok(zones)
}

fn violates(zone: &FenceZone, p: LatLon) -> bool {
    match zone {
        FenceZone::Polygon { inclusion, vertices } => point_in_polygon(p, vertices) != *inclusion,
        FenceZone::Circle { inclusion, center, radius_m } => (haversine(*center, p) <= *radius_m) != *inclusion,
        FenceZone::ReturnPoint(_) => false,
    }
}

fn is_inclusion(zone: &FenceZone) -> bool {
    matches!(zone, FenceZone::Polygon { inclusion: true, .. } | FenceZone::Circle { inclusion: true, .. })
}

/// Whether a position is allowed. With `union`, being inside any inclusion zone is enough (bit 1 of ArduPilot's
/// FENCE_OPTIONS); otherwise all of them must contain the position.
pub fn allows(zones: &[FenceZone], p: LatLon, union: bool) -> bool {
    let (inc, exc): (Vec<_>, Vec<_>) = zones.iter().partition(|z| is_inclusion(z));
    let inside = if union && !inc.is_empty() {
        inc.iter().any(|z| !violates(z, p))
    } else {
        inc.iter().all(|z| !violates(z, p))
    };
    inside && !exc.iter().any(|z| violates(z, p))
}

/// Whether the straight line between two allowed positions stays allowed.
pub fn allows_leg(zones: &[FenceZone], a: LatLon, b: LatLon, union: bool) -> bool {
    let overlapping = union && zones.iter().filter(|z| is_inclusion(z)).count() > 1;
    if overlapping && !(0..=200).all(|i| allows(zones, interpolate(a, b, i as f64 / 200.0), union)) {
        return false;
    }
    zones.iter().filter(|z| !(overlapping && is_inclusion(z))).all(|zone| match zone {
        FenceZone::Polygon { vertices, .. } => !crosses(a, b, vertices),
        FenceZone::Circle { inclusion: false, center, radius_m } => distance_to_segment(a, b, *center) > *radius_m,
        // A circle is convex, so its two ends decide.
        _ => !violates(zone, a) && !violates(zone, b),
    })
}

fn crosses(a: LatLon, b: LatLon, polygon: &[LatLon]) -> bool {
    let f = LocalFrame::new(a);
    let e = f.to_xy(b);
    let xy: Vec<_> = open_ring(polygon).iter().map(|p| f.to_xy(*p)).collect();
    let side = |p: (f64, f64), q: (f64, f64), r: (f64, f64)| (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0) > 0.0;
    let o = (0.0, 0.0);
    xy.iter().zip(xy.iter().cycle().skip(1))
        .any(|(c, d)| side(o, e, *c) != side(o, e, *d) && side(*c, *d, o) != side(*c, *d, e))
}

/// True for commands that belong in a fence plan.
pub fn is_fence_command(command: u16) -> bool {
    (NAV_FENCE_RETURN_POINT..=NAV_FENCE_CIRCLE_EXCLUSION).contains(&command) && has_location(command, 0)
}
