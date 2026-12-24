//! Geodesy helpers. Angles are degrees, distances metres.
//!
//! Great-circle functions use a sphere of mean Earth radius (within 0.6 % of the ellipsoid). [`LocalFrame`] uses the
//! WGS84 radii of curvature at its origin, so distances inside a survey-sized area agree with GPS.
use serde::{Deserialize, Serialize};

/// Mean Earth radius (IUGG R1).
pub const EARTH_RADIUS_M: f64 = 6_371_008.8;
const WGS84_A: f64 = 6_378_137.0;
const WGS84_E2: f64 = 6.694_379_990_141_316e-3;

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct LatLon {
    pub lat: f64,
    pub lon: f64,
}

impl LatLon {
    pub const fn new(lat: f64, lon: f64) -> Self {
        Self { lat, lon }
    }
    /// Finite and inside the legal latitude and longitude ranges.
    pub fn is_valid(&self) -> bool {
        (-90.0..=90.0).contains(&self.lat) && (-180.0..=180.0).contains(&self.lon)
    }
    /// Great-circle distance.
    pub fn distance_to(&self, other: LatLon) -> f64 {
        haversine(*self, other)
    }
    /// Initial great-circle bearing, 0..360.
    pub fn bearing_to(&self, other: LatLon) -> f64 {
        bearing(*self, other)
    }
    pub fn destination(&self, bearing_deg: f64, distance_m: f64) -> LatLon {
        destination(*self, bearing_deg, distance_m)
    }
}

/// Longitude (or longitude difference) wrapped to -180..180.
pub fn wrap_lon(lon: f64) -> f64 {
    if (-180.0..=180.0).contains(&lon) {
        lon
    } else {
        (lon + 180.0).rem_euclid(360.0) - 180.0
    }
}

/// Angle wrapped to 0..360.
pub fn wrap_360(deg: f64) -> f64 {
    let w = deg.rem_euclid(360.0);
    if w >= 360.0 { 0.0 } else { w }
}

pub fn haversine(a: LatLon, b: LatLon) -> f64 {
    let (p1, p2) = (a.lat.to_radians(), b.lat.to_radians());
    let dp = (p2 - p1) / 2.0;
    let dl = wrap_lon(b.lon - a.lon).to_radians() / 2.0;
    let h = dp.sin().powi(2) + p1.cos() * p2.cos() * dl.sin().powi(2);
    2.0 * EARTH_RADIUS_M * h.sqrt().min(1.0).asin()
}

pub fn bearing(a: LatLon, b: LatLon) -> f64 {
    let (p1, p2) = (a.lat.to_radians(), b.lat.to_radians());
    let dl = (b.lon - a.lon).to_radians();
    let y = dl.sin() * p2.cos();
    let x = p1.cos() * p2.sin() - p1.sin() * p2.cos() * dl.cos();
    wrap_360(y.atan2(x).to_degrees())
}

pub fn destination(from: LatLon, bearing_deg: f64, distance_m: f64) -> LatLon {
    let d = distance_m / EARTH_RADIUS_M;
    let (p, b) = (from.lat.to_radians(), bearing_deg.to_radians());
    let sp = (p.sin() * d.cos() + p.cos() * d.sin() * b.cos()).clamp(-1.0, 1.0);
    let dl = (b.sin() * d.sin() * p.cos()).atan2(d.cos() - p.sin() * sp);
    LatLon::new(sp.asin().to_degrees(), wrap_lon(from.lon + dl.to_degrees()))
}

/// Point at `fraction` (0..1) of the way from `a` to `b`, interpolated linearly in latitude and longitude.
pub fn interpolate(a: LatLon, b: LatLon, fraction: f64) -> LatLon {
    LatLon::new(a.lat + (b.lat - a.lat) * fraction, wrap_lon(a.lon + wrap_lon(b.lon - a.lon) * fraction))
}

/// Signed distance of `p` from the great circle through `a` then `b`; positive is right of the track.
pub fn cross_track(a: LatLon, b: LatLon, p: LatLon) -> f64 {
    let d = haversine(a, p) / EARTH_RADIUS_M;
    let t = (bearing(a, p) - bearing(a, b)).to_radians();
    (d.sin() * t.sin()).clamp(-1.0, 1.0).asin() * EARTH_RADIUS_M
}

/// Shortest distance from `p` to the segment `a`-`b`, in a local plane at `p`.
pub fn distance_to_segment(a: LatLon, b: LatLon, p: LatLon) -> f64 {
    let f = LocalFrame::new(p);
    point_segment_distance((0.0, 0.0), f.to_xy(a), f.to_xy(b))
}

pub(crate) fn point_segment_distance(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
    (p.0 - a.0 - t * dx).hypot(p.1 - a.1 - t * dy)
}

/// East/north plane around an origin. Forward and inverse are exact inverses of each other. The scale error grows
/// with distance from the origin: about 0.1 % at 5 km north or south in mid latitudes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalFrame {
    origin: LatLon,
    m_per_deg_lat: f64,
    m_per_deg_lon: f64,
}

impl LocalFrame {
    pub fn new(origin: LatLon) -> Self {
        let p = origin.lat.to_radians();
        let w = 1.0 - WGS84_E2 * p.sin().powi(2);
        let n = WGS84_A / w.sqrt();
        let m = WGS84_A * (1.0 - WGS84_E2) / (w * w.sqrt());
        // Keeps the inverse finite at the poles.
        let c = p.cos().max(1e-9);
        Self { origin, m_per_deg_lat: m.to_radians(), m_per_deg_lon: (n * c).to_radians() }
    }
    pub fn origin(&self) -> LatLon {
        self.origin
    }
    /// (east, north) metres.
    pub fn to_xy(&self, p: LatLon) -> (f64, f64) {
        (wrap_lon(p.lon - self.origin.lon) * self.m_per_deg_lon, (p.lat - self.origin.lat) * self.m_per_deg_lat)
    }
    pub fn to_latlon(&self, xy: (f64, f64)) -> LatLon {
        LatLon::new(self.origin.lat + xy.1 / self.m_per_deg_lat, wrap_lon(self.origin.lon + xy.0 / self.m_per_deg_lon))
    }
    /// (east, north, up) metres; altitudes in the same reference.
    pub fn to_enu(&self, p: LatLon, alt: f64, origin_alt: f64) -> (f64, f64, f64) {
        let (e, n) = self.to_xy(p);
        (e, n, alt - origin_alt)
    }
}

/// Axis-aligned box. `west > east` means the box crosses the antimeridian.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BoundingBox {
    pub south: f64,
    pub west: f64,
    pub north: f64,
    pub east: f64,
}

impl BoundingBox {
    /// Smallest box holding every valid point; `None` when there is none.
    pub fn of(points: &[LatLon]) -> Option<Self> {
        let valid = || points.iter().filter(|p| p.is_valid());
        let mut lons: Vec<f64> = valid().map(|p| p.lon).collect();
        lons.sort_by(f64::total_cmp);
        let (first, last) = (*lons.first()?, *lons.last()?);
        // The box is the complement of the widest empty longitude gap.
        let (mut west, mut east, mut gap) = (first, last, first + 360.0 - last);
        for w in lons.windows(2) {
            if w[1] - w[0] > gap {
                (west, east, gap) = (w[1], w[0], w[1] - w[0]);
            }
        }
        let south = valid().map(|p| p.lat).fold(f64::INFINITY, f64::min);
        let north = valid().map(|p| p.lat).fold(f64::NEG_INFINITY, f64::max);
        Some(Self { south, west, north, east })
    }
    pub fn contains(&self, p: LatLon) -> bool {
        let lon_ok = if self.west <= self.east {
            (self.west..=self.east).contains(&p.lon)
        } else {
            p.lon >= self.west || p.lon <= self.east
        };
        lon_ok && (self.south..=self.north).contains(&p.lat)
    }
    pub fn center(&self) -> LatLon {
        let span = (self.east - self.west).rem_euclid(360.0);
        LatLon::new((self.south + self.north) / 2.0, wrap_lon(self.west + span / 2.0))
    }
}

/// Drops a closing vertex equal to the first one.
pub(crate) fn open_ring(polygon: &[LatLon]) -> &[LatLon] {
    match polygon {
        [first, rest @ .., last] if !rest.is_empty() && first == last => &polygon[..polygon.len() - 1],
        _ => polygon,
    }
}

pub(crate) fn mean(points: &[LatLon]) -> Option<LatLon> {
    let first = points.first()?;
    let n = points.len() as f64;
    let lat = points.iter().map(|p| p.lat).sum::<f64>() / n;
    let dlon = points.iter().map(|p| wrap_lon(p.lon - first.lon)).sum::<f64>() / n;
    Some(LatLon::new(lat, wrap_lon(first.lon + dlon)))
}

/// Area in square metres of a simple polygon, open or closed. Meant for survey-sized polygons (up to tens of km).
pub fn polygon_area(polygon: &[LatLon]) -> f64 {
    let ring = open_ring(polygon);
    let Some(c) = mean(ring) else { return 0.0 };
    if ring.len() < 3 {
        return 0.0;
    }
    let f = LocalFrame::new(c);
    let xy: Vec<_> = ring.iter().map(|p| f.to_xy(*p)).collect();
    signed_area(&xy).abs()
}

/// Positive for counter-clockwise rings.
pub(crate) fn signed_area(xy: &[(f64, f64)]) -> f64 {
    xy.iter().zip(xy.iter().cycle().skip(1)).map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum::<f64>() / 2.0
}

/// Sum of the edge lengths, including the closing edge.
pub fn polygon_perimeter(polygon: &[LatLon]) -> f64 {
    let ring = open_ring(polygon);
    ring.iter().zip(ring.iter().cycle().skip(1)).map(|(a, b)| haversine(*a, *b)).sum()
}

/// Even-odd test. Points exactly on an edge may go either way.
pub fn point_in_polygon(p: LatLon, polygon: &[LatLon]) -> bool {
    let xy: Vec<_> = open_ring(polygon).iter().map(|v| (wrap_lon(v.lon - p.lon), v.lat - p.lat)).collect();
    xy.len() >= 3 && xy_in_polygon((0.0, 0.0), &xy)
}

pub(crate) fn xy_in_polygon(p: (f64, f64), poly: &[(f64, f64)]) -> bool {
    let mut inside = false;
    for (a, b) in poly.iter().zip(poly.iter().cycle().skip(1)) {
        if (a.1 > p.1) != (b.1 > p.1) && p.0 < (b.0 - a.0) * (p.1 - a.1) / (b.1 - a.1) + a.0 {
            inside = !inside;
        }
    }
    inside
}

/// Distance from `p` to the nearest polygon edge, inside or outside. `None` for an empty polygon.
pub fn distance_to_polygon_edge(p: LatLon, polygon: &[LatLon]) -> Option<f64> {
    let ring = open_ring(polygon);
    ring.iter().zip(ring.iter().cycle().skip(1)).map(|(a, b)| distance_to_segment(*a, *b, p)).min_by(f64::total_cmp)
}

/// True when two non-adjacent edges cross or touch.
pub fn is_self_intersecting(polygon: &[LatLon]) -> bool {
    let ring = open_ring(polygon);
    let Some(c) = mean(ring) else { return false };
    let f = LocalFrame::new(c);
    let xy: Vec<_> = ring.iter().map(|p| f.to_xy(*p)).collect();
    xy_self_intersecting(&xy)
}

pub(crate) fn xy_self_intersecting(xy: &[(f64, f64)]) -> bool {
    let n = xy.len();
    let edge = |i: usize| (xy[i], xy[(i + 1) % n]);
    (0..n).any(|i| {
        (i + 2..n).filter(|j| (j + 1) % n != i).any(|j| {
            let ((a, b), (c, d)) = (edge(i), edge(j));
            segments_cross(a, b, c, d)
        })
    })
}

fn segments_cross(a: (f64, f64), b: (f64, f64), c: (f64, f64), d: (f64, f64)) -> bool {
    let side = |p: (f64, f64), q: (f64, f64), r: (f64, f64)| (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0);
    let on = |p: (f64, f64), q: (f64, f64), r: (f64, f64)| {
        r.0 >= p.0.min(q.0) && r.0 <= p.0.max(q.0) && r.1 >= p.1.min(q.1) && r.1 <= p.1.max(q.1)
    };
    let (d1, d2, d3, d4) = (side(c, d, a), side(c, d, b), side(a, b, c), side(a, b, d));
    if ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0)) && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0)) {
        return true;
    }
    (d1 == 0.0 && on(c, d, a)) || (d2 == 0.0 && on(c, d, b)) || (d3 == 0.0 && on(a, b, c)) || (d4 == 0.0 && on(a, b, d))
}
