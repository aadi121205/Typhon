//! Web Mercator projection, viewports and small geodesy helpers. No GTK.
//!
//! World coordinates are normalised: x and y both run from 0 to 1 over the Mercator square, y pointing south.
//! Zoom follows the usual convention: at zoom `z` the world is `256 * 2^z` logical pixels wide.

use std::f64::consts::PI;

pub const MAX_LATITUDE: f64 = 85.051_128_779_806_59;
pub const EARTH_RADIUS_M: f64 = 6_378_137.0;
pub const WORLD_SIZE_PX: f64 = 256.0;

/// A position in degrees (WGS84).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct LatLon {
    pub lat: f64,
    pub lon: f64,
}

impl LatLon {
    pub const fn new(lat: f64, lon: f64) -> Self {
        Self { lat, lon }
    }

    pub fn is_valid(&self) -> bool {
        self.lat.is_finite() && self.lon.is_finite() && self.lat.abs() <= 90.0 && self.lon.abs() <= 540.0
    }

    pub fn to_world(self) -> World {
        let lat = self.lat.clamp(-MAX_LATITUDE, MAX_LATITUDE).to_radians();
        World { x: self.lon / 360.0 + 0.5, y: 0.5 - lat.tan().asinh() / (2.0 * PI) }
    }

    /// Great-circle distance in metres.
    pub fn distance_m(self, other: LatLon) -> f64 {
        let (a, b) = (self.lat.to_radians(), other.lat.to_radians());
        let dlat = b - a;
        let dlon = (other.lon - self.lon).to_radians();
        let h = (dlat / 2.0).sin().powi(2) + a.cos() * b.cos() * (dlon / 2.0).sin().powi(2);
        2.0 * EARTH_RADIUS_M * h.clamp(0.0, 1.0).sqrt().asin()
    }

    /// Initial bearing to `other`, 0 to 360 degrees.
    pub fn bearing_deg(self, other: LatLon) -> f64 {
        let (a, b) = (self.lat.to_radians(), other.lat.to_radians());
        let dlon = (other.lon - self.lon).to_radians();
        let y = dlon.sin() * b.cos();
        let x = a.cos() * b.sin() - a.sin() * b.cos() * dlon.cos();
        y.atan2(x).to_degrees().rem_euclid(360.0)
    }

    /// The point `distance_m` away along `bearing_deg`.
    pub fn offset(self, bearing_deg: f64, distance_m: f64) -> LatLon {
        let (lat, brg, d) = (self.lat.to_radians(), bearing_deg.to_radians(), distance_m / EARTH_RADIUS_M);
        let lat2 = (lat.sin() * d.cos() + lat.cos() * d.sin() * brg.cos()).clamp(-1.0, 1.0).asin();
        let dlon = (brg.sin() * d.sin() * lat.cos()).atan2(d.cos() - lat.sin() * lat2.sin());
        LatLon::new(lat2.to_degrees(), wrap_lon(self.lon + dlon.to_degrees()))
    }
}

pub fn wrap_lon(lon: f64) -> f64 {
    if (-180.0..=180.0).contains(&lon) {
        lon
    } else {
        (lon + 180.0).rem_euclid(360.0) - 180.0
    }
}

/// Normalised Mercator position.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct World {
    pub x: f64,
    pub y: f64,
}

impl World {
    pub fn to_latlon(self) -> LatLon {
        let lat = (PI * (1.0 - 2.0 * self.y)).sinh().atan().to_degrees();
        LatLon::new(lat, wrap_lon((self.x - 0.5) * 360.0))
    }

    /// The copy of this point (the world repeats horizontally) that lies closest to `reference_x`.
    pub fn nearest_to(self, reference_x: f64) -> World {
        World { x: self.x - (self.x - reference_x).round(), y: self.y }
    }
}

/// A point in widget pixels.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Px {
    pub x: f64,
    pub y: f64,
}

impl Px {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
    pub fn distance(self, o: Px) -> f64 {
        (self.x - o.x).hypot(self.y - o.y)
    }
    pub fn lerp(self, o: Px, t: f64) -> Px {
        Px::new(self.x + (o.x - self.x) * t, self.y + (o.y - self.y) * t)
    }
}

/// An axis-aligned pixel rectangle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PxRect {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl PxRect {
    pub fn from_points(a: Px, b: Px) -> Self {
        Self { x0: a.x.min(b.x), y0: a.y.min(b.y), x1: a.x.max(b.x), y1: a.y.max(b.y) }
    }
    pub fn grown(self, by: f64) -> Self {
        Self { x0: self.x0 - by, y0: self.y0 - by, x1: self.x1 + by, y1: self.y1 + by }
    }
    pub fn contains(&self, p: Px) -> bool {
        p.x >= self.x0 && p.x <= self.x1 && p.y >= self.y0 && p.y <= self.y1
    }
    pub fn intersects(&self, o: &PxRect) -> bool {
        self.x0 <= o.x1 && o.x0 <= self.x1 && self.y0 <= o.y1 && o.y0 <= self.y1
    }
}

/// A geographic bounding box. `west > east` means that it crosses the antimeridian.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub south: f64,
    pub west: f64,
    pub north: f64,
    pub east: f64,
}

impl Bounds {
    pub fn new(south: f64, west: f64, north: f64, east: f64) -> Self {
        Self { south, west, north, east }
    }

    /// The smallest box around the valid points, taking the short way round the antimeridian.
    pub fn from_points(points: impl IntoIterator<Item = LatLon>) -> Option<Bounds> {
        let mut it = points.into_iter().filter(LatLon::is_valid);
        let first = it.next()?;
        let (mut s, mut n, mut w, mut e) = (first.lat, first.lat, first.lon, first.lon);
        for p in it {
            s = s.min(p.lat);
            n = n.max(p.lat);
            let mid = (w + e) / 2.0;
            let lon = p.lon - ((p.lon - mid) / 360.0).round() * 360.0;
            w = w.min(lon);
            e = e.max(lon);
        }
        if e - w >= 360.0 {
            return Some(Bounds::new(s, -180.0, n, 180.0));
        }
        Some(Bounds::new(s, wrap_lon(w), n, wrap_lon(e)))
    }

    pub fn contains(&self, p: LatLon) -> bool {
        let lon_ok = if self.west <= self.east {
            p.lon >= self.west && p.lon <= self.east
        } else {
            p.lon >= self.west || p.lon <= self.east
        };
        lon_ok && p.lat >= self.south && p.lat <= self.north
    }

    /// North-west and south-east corners in world coordinates, with `se.x >= nw.x`.
    pub(crate) fn world_corners(&self) -> (World, World) {
        let nw = LatLon::new(self.north, self.west).to_world();
        let mut se = LatLon::new(self.south, self.east).to_world();
        if se.x < nw.x {
            se.x += 1.0;
        }
        (nw, se)
    }
}

/// What the widget shows: a centre, a fractional zoom and a size in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub center: World,
    pub zoom: f64,
    pub width: f64,
    pub height: f64,
}

impl Viewport {
    pub fn new(center: LatLon, zoom: f64, width: f64, height: f64) -> Self {
        Self { center: center.to_world(), zoom, width, height }
    }

    /// Logical pixels per world unit.
    pub fn world_px(&self) -> f64 {
        WORLD_SIZE_PX * self.zoom.exp2()
    }

    pub fn world_to_px(&self, w: World) -> Px {
        let s = self.world_px();
        Px::new((w.x - self.center.x) * s + self.width / 2.0, (w.y - self.center.y) * s + self.height / 2.0)
    }

    pub fn px_to_world(&self, p: Px) -> World {
        let s = self.world_px();
        World { x: self.center.x + (p.x - self.width / 2.0) / s, y: self.center.y + (p.y - self.height / 2.0) / s }
    }

    /// Projects the nearest horizontal copy of a point.
    pub fn project(&self, p: LatLon) -> Px {
        self.world_to_px(p.to_world().nearest_to(self.center.x))
    }

    pub fn unproject(&self, p: Px) -> LatLon {
        let mut w = self.px_to_world(p);
        w.y = w.y.clamp(0.0, 1.0);
        w.to_latlon()
    }

    /// Projects a path so that consecutive points take the short way round the antimeridian.
    pub fn project_path(&self, points: impl IntoIterator<Item = LatLon>) -> Vec<Px> {
        let mut reference = self.center.x;
        points
            .into_iter()
            .map(|p| {
                let w = p.to_world().nearest_to(reference);
                reference = w.x;
                self.world_to_px(w)
            })
            .collect()
    }

    pub fn rect(&self) -> PxRect {
        PxRect { x0: 0.0, y0: 0.0, x1: self.width, y1: self.height }
    }

    /// Ground metres per logical pixel at a latitude.
    pub fn metres_per_px(&self, lat: f64) -> f64 {
        2.0 * PI * EARTH_RADIUS_M * lat.to_radians().cos() / self.world_px()
    }

    /// Length in pixels of a ground distance at a latitude.
    pub fn metres_to_px(&self, metres: f64, lat: f64) -> f64 {
        metres / self.metres_per_px(lat.clamp(-MAX_LATITUDE, MAX_LATITUDE))
    }

    /// Changes zoom while the world point under `anchor` stays under it.
    pub fn zoomed_about(mut self, zoom: f64, anchor: Px) -> Self {
        let fixed = self.px_to_world(anchor);
        self.zoom = zoom;
        let s = self.world_px();
        self.center.x = fixed.x - (anchor.x - self.width / 2.0) / s;
        self.center.y = fixed.y - (anchor.y - self.height / 2.0) / s;
        self
    }

    pub fn panned(mut self, dx: f64, dy: f64) -> Self {
        let s = self.world_px();
        self.center.x -= dx / s;
        self.center.y -= dy / s;
        self
    }

    /// The smallest allowed zoom for this size: the world always covers the widget vertically.
    pub fn min_zoom(&self) -> f64 {
        (self.height / WORLD_SIZE_PX).log2().max(1.0)
    }

    /// Wraps the longitude and keeps the poles outside of the view.
    pub fn clamped(mut self, max_zoom: f64) -> Self {
        let min = self.min_zoom();
        self.zoom = if self.zoom.is_finite() { self.zoom.clamp(min, max_zoom.max(min)) } else { min };
        let half = (self.height / 2.0 / self.world_px()).min(0.5);
        self.center.x = if self.center.x.is_finite() { self.center.x.rem_euclid(1.0) } else { 0.5 };
        self.center.y = if self.center.y.is_finite() { self.center.y.clamp(half, 1.0 - half) } else { 0.5 };
        self
    }

    pub fn bounds(&self) -> Bounds {
        let nw = self.unproject(Px::new(0.0, 0.0));
        let se = self.unproject(Px::new(self.width, self.height));
        if self.width >= self.world_px() {
            return Bounds::new(se.lat, -180.0, nw.lat, 180.0);
        }
        Bounds::new(se.lat, nw.lon, nw.lat, se.lon)
    }

    /// The viewport of the same size which shows all of `bounds` with `padding` pixels around it.
    pub fn fitted(&self, bounds: &Bounds, padding: f64, max_zoom: f64) -> Self {
        let (nw, se) = bounds.world_corners();
        let w = (self.width - 2.0 * padding).max(32.0);
        let h = (self.height - 2.0 * padding).max(32.0);
        let sx = w / (se.x - nw.x).max(1e-12);
        let sy = h / (se.y - nw.y).max(1e-12);
        let zoom = (sx.min(sy) / WORLD_SIZE_PX).log2().min(max_zoom);
        Self { center: World { x: (nw.x + se.x) / 2.0, y: (nw.y + se.y) / 2.0 }, zoom, ..*self }.clamped(max_zoom)
    }
}

/// Smooth zoom-and-pan path between two viewports (van Wijk and Nuij, 2003).
#[derive(Clone, Copy, Debug)]
pub struct FlyPath {
    from: Viewport,
    to: Viewport,
    r0: f64,
    /// Path length, in the metric of the paper.
    pub length: f64,
    distance: f64,
}

const RHO: f64 = std::f64::consts::SQRT_2;

impl FlyPath {
    pub fn new(from: Viewport, mut to: Viewport) -> Self {
        to.center = to.center.nearest_to(from.center.x);
        let base = WORLD_SIZE_PX * from.width.max(from.height).max(1.0).recip();
        let w0 = 1.0 / (base * from.zoom.exp2());
        let w1 = 1.0 / (base * to.zoom.exp2());
        let distance = (to.center.x - from.center.x).hypot(to.center.y - from.center.y);
        let (r0, length);
        if distance < w0 * 1e-4 {
            r0 = 0.0;
            length = (w1 / w0).ln().abs() / RHO;
        } else {
            let (d2, rho2) = (distance * distance, RHO * RHO);
            let b0 = (w1 * w1 - w0 * w0 + rho2 * rho2 * d2) / (2.0 * w0 * rho2 * distance);
            let b1 = (w1 * w1 - w0 * w0 - rho2 * rho2 * d2) / (2.0 * w1 * rho2 * distance);
            // -asinh(b) equals ln(sqrt(b^2 + 1) - b) without cancellation.
            r0 = -b0.asinh();
            length = (-b1.asinh() - r0) / RHO;
        }
        Self { from, to, r0, length: length.abs(), distance: if distance < w0 * 1e-4 { 0.0 } else { distance } }
    }

    /// Position at `t` in 0..=1.
    pub fn at(&self, t: f64) -> Viewport {
        if t >= 1.0 {
            return self.to;
        }
        if t <= 0.0 {
            return self.from;
        }
        let mut v = self.from;
        if self.distance == 0.0 {
            v.zoom = self.from.zoom + (self.to.zoom - self.from.zoom) * t;
            v.center.x += (self.to.center.x - self.from.center.x) * t;
            v.center.y += (self.to.center.y - self.from.center.y) * t;
            return v;
        }
        let w0 = self.from.width.max(self.from.height).max(1.0) / (WORLD_SIZE_PX * self.from.zoom.exp2());
        let s = t * self.length;
        let c = self.r0.cosh();
        let u = w0 / (RHO * RHO * self.distance) * (c * (RHO * s + self.r0).tanh() - self.r0.sinh());
        let u = u.clamp(0.0, 1.0);
        v.center.x += (self.to.center.x - self.from.center.x) * u;
        v.center.y += (self.to.center.y - self.from.center.y) * u;
        v.zoom = self.from.zoom - (c / (RHO * s + self.r0).cosh()).log2();
        v
    }

    /// A comfortable duration for the whole path.
    pub fn duration_s(&self) -> f64 {
        (0.25 + self.length * 0.28).clamp(0.25, 2.2)
    }
}

/// A round length for the scale bar and its width in pixels, at most `max_px`.
pub fn scale_bar(metres_per_px: f64, max_px: f64) -> Option<(f64, f64)> {
    let max_m = metres_per_px * max_px;
    if !max_m.is_finite() || max_m <= 0.0 {
        return None;
    }
    let p = 10f64.powf(max_m.log10().floor());
    let m = [5.0, 2.0, 1.0].into_iter().map(|k| k * p).find(|m| *m <= max_m)?;
    Some((m, m / metres_per_px))
}

pub fn format_distance(m: f64) -> String {
    if !m.is_finite() {
        "-".into()
    } else if m >= 100_000.0 {
        format!("{:.0} km", m / 1000.0)
    } else if m >= 1000.0 {
        let s = format!("{:.2}", m / 1000.0);
        format!("{} km", s.trim_end_matches('0').trim_end_matches('.'))
    } else if m >= 10.0 || m == m.round() {
        format!("{m:.0} m")
    } else {
        format!("{m:.1} m")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vp() -> Viewport {
        Viewport::new(LatLon::new(-35.363, 149.165), 15.3, 1000.0, 700.0)
    }

    #[test]
    fn projection_known_values_and_round_trip() {
        let w = LatLon::new(0.0, 0.0).to_world();
        assert!((w.x - 0.5).abs() < 1e-12 && (w.y - 0.5).abs() < 1e-12);
        let top = LatLon::new(MAX_LATITUDE, -180.0).to_world();
        assert!(top.x.abs() < 1e-12 && top.y.abs() < 1e-9);
        for (lat, lon) in [(51.5, -0.12), (-35.363, 149.165), (84.0, 179.9), (28.75, 77.11)] {
            let p = LatLon::new(lat, lon).to_world().to_latlon();
            assert!((p.lat - lat).abs() < 1e-9 && (p.lon - lon).abs() < 1e-9);
        }
    }

    #[test]
    fn screen_round_trip_and_anchor() {
        let v = vp();
        let a = Px::new(123.0, 456.0);
        let before = v.unproject(a);
        let q = v.project(before);
        assert!(q.distance(a) < 1e-4);
        let z = v.zoomed_about(17.8, a);
        assert!(z.project(before).distance(a) < 1e-3);
        let m = v.panned(10.0, -20.0).project(before);
        assert!((m.x - 133.0).abs() < 1e-3 && (m.y - 436.0).abs() < 1e-3);
    }

    #[test]
    fn antimeridian() {
        let v = Viewport::new(LatLon::new(0.0, 179.99), 10.0, 1000.0, 700.0);
        assert!(v.project(LatLon::new(0.0, -179.99)).x < 600.0);
        let b = Bounds::from_points([LatLon::new(1.0, 179.0), LatLon::new(-1.0, -179.0)]).unwrap();
        assert!(b.west > b.east && b.contains(LatLon::new(0.0, 180.0)) && !b.contains(LatLon::new(0.0, 0.0)));
        let f = v.fitted(&b, 20.0, 20.0);
        assert!((f.center.to_latlon().lon.abs() - 180.0).abs() < 1e-6);
        let path = v.project_path([LatLon::new(0.0, 179.9), LatLon::new(0.0, -179.9)]);
        assert!((path[1].x - path[0].x).abs() < 200.0);
    }

    #[test]
    fn geodesy() {
        let a = LatLon::new(0.0, 0.0);
        assert!((a.distance_m(LatLon::new(0.0, 1.0)) - 111_319.49).abs() < 1.0);
        let b = a.offset(90.0, 5000.0);
        assert!((a.distance_m(b) - 5000.0).abs() < 1e-3 && (a.bearing_deg(b) - 90.0).abs() < 1e-6);
        assert!((vp().metres_to_px(vp().metres_per_px(-35.0) * 80.0, -35.0) - 80.0).abs() < 1e-9);
    }

    #[test]
    fn fit_contains_bounds() {
        let b = Bounds::new(-35.37, 149.15, -35.35, 149.18);
        let f = vp().fitted(&b, 40.0, 20.0);
        for p in [LatLon::new(b.north, b.west), LatLon::new(b.south, b.east)] {
            let q = f.project(p);
            assert!(q.x >= 39.0 && q.x <= 961.0 && q.y >= 39.0 && q.y <= 661.0, "{q:?}");
        }
        // One point: the zoom limit applies.
        let one = Bounds::from_points([LatLon::new(1.0, 1.0)]).unwrap();
        assert_eq!(vp().fitted(&one, 40.0, 18.0).zoom, 18.0);
    }

    #[test]
    fn clamp_handles_garbage() {
        let v = Viewport { center: World { x: f64::NAN, y: 9.0 }, zoom: f64::INFINITY, width: 800.0, height: 2000.0 };
        let c = v.clamped(20.0);
        assert!(c.zoom >= 2.9 && c.center.x == 0.5 && c.center.y <= 1.0);
    }

    #[test]
    fn fly_path_ends_and_stays_finite() {
        let a = vp();
        for (lat, lon, zoom) in [(28.7, 77.1, 14.0), (-35.363, 149.165, 18.0), (-35.364, 149.166, 15.3), (0.0, -170.0, 3.0)] {
            let b = Viewport::new(LatLon::new(lat, lon), zoom, 1000.0, 700.0);
            let f = FlyPath::new(a, b);
            let near = f.at(0.999_999);
            assert!((near.zoom - b.zoom).abs() < 1e-2, "{} {}", near.zoom, b.zoom);
            assert!((near.center.y - b.center.y).abs() * near.world_px() < 5.0);
            let start = f.at(1e-6);
            assert!((start.zoom - a.zoom).abs() < 1e-2);
            for i in 0..=50 {
                let v = f.at(i as f64 / 50.0);
                assert!(v.zoom.is_finite() && v.center.x.is_finite());
            }
        }
    }

    #[test]
    fn scale_bar_is_round() {
        let (m, px) = scale_bar(1.3, 120.0).unwrap();
        assert_eq!(m, 100.0);
        assert!(px <= 120.0);
        assert!(scale_bar(0.0, 100.0).is_none());
        assert_eq!(format_distance(1500.0), "1.5 km");
        assert_eq!(format_distance(20.0), "20 m");
        assert_eq!(format_distance(2.34), "2.3 m");
    }
}
