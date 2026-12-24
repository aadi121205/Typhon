//! Camera survey patterns: grids over polygons, corridors along lines, orbits and structure scans.
//!
//! Generated items are self-contained blocks without home; put them into a mission with `edit::insert_block`.
use crate::commands::*;
use crate::geo::{self, destination, haversine, mean, open_ring, polygon_area, LatLon, LocalFrame};
use crate::item::{renumber, MissionItem};
use serde::{Deserialize, Serialize};
use thiserror::Error;

type Xy = (f64, f64);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SurveyError {
    #[error("the area needs at least 3 different points")]
    TooFewPoints,
    #[error("the area has more than {MAX_VERTICES} points")]
    TooManyPoints,
    #[error("the outline of the area crosses itself")]
    SelfIntersecting,
    #[error("{0} is not usable")]
    BadValue(&'static str),
    #[error("the pattern would need more than {MAX_LINES} lines")]
    TooManyLines,
    #[error("no line fits in the area")]
    NoLines,
}

pub const MAX_VERTICES: usize = 4000;
pub const MAX_LINES: usize = 5000;

fn positive(v: f64, what: &'static str) -> Result<f64, SurveyError> {
    if v.is_finite() && v > 0.0 { Ok(v) } else { Err(SurveyError::BadValue(what)) }
}

fn not_negative(v: f64, what: &'static str) -> Result<f64, SurveyError> {
    if v.is_finite() && v >= 0.0 { Ok(v) } else { Err(SurveyError::BadValue(what)) }
}

fn finite(v: f64, what: &'static str) -> Result<f64, SurveyError> {
    if v.is_finite() { Ok(v) } else { Err(SurveyError::BadValue(what)) }
}

/// How the camera is mounted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Orientation {
    /// The long side of the picture lies across the flight direction.
    #[default]
    Landscape,
    /// The long side lies along the flight direction.
    Portrait,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Camera {
    pub sensor_width_mm: f64,
    pub sensor_height_mm: f64,
    /// Real focal length, not the 35 mm equivalent.
    pub focal_length_mm: f64,
    pub image_width_px: u32,
    pub image_height_px: u32,
}

/// Ground size of one picture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Footprint {
    pub across_m: f64,
    pub along_m: f64,
}

const fn camera(name: &'static str, w: f64, h: f64, f: f64, px: u32, py: u32) -> (&'static str, Camera) {
    let c = Camera { sensor_width_mm: w, sensor_height_mm: h, focal_length_mm: f, image_width_px: px, image_height_px: py };
    (name, c)
}

/// Common mapping cameras by name.
pub const CAMERAS: &[(&str, Camera)] = &[
    camera("Canon PowerShot S100, 5.2 mm", 7.6, 5.7, 5.2, 4000, 3000),
    camera("Canon PowerShot SX260 HS, 4.5 mm", 6.17, 4.55, 4.5, 4000, 3000),
    camera("DJI Mavic 2 Pro", 13.2, 8.8, 10.26, 5472, 3648),
    camera("DJI Mavic 3 Enterprise, wide", 17.3, 13.0, 12.29, 5280, 3956),
    camera("DJI Phantom 4 Pro", 13.2, 8.8, 8.8, 5472, 3648),
    camera("DJI Zenmuse P1, 35 mm", 35.9, 24.0, 35.0, 8192, 5460),
    camera("FLIR Vue Pro 640, 13 mm", 10.88, 8.704, 13.0, 640, 512),
    camera("FLIR Vue Pro 640, 19 mm", 10.88, 8.704, 19.0, 640, 512),
    camera("GoPro Hero 4", 6.17, 4.55, 2.98, 4000, 3000),
    camera("MicaSense RedEdge", 4.8, 3.6, 5.5, 1280, 960),
    camera("Parrot Sequoia, monochrome", 4.8, 3.6, 3.98, 1280, 960),
    camera("Parrot Sequoia, RGB", 6.17, 4.63, 4.88, 4608, 3456),
    camera("Raspberry Pi Camera v2", 3.68, 2.76, 3.04, 3280, 2464),
    camera("Raspberry Pi HQ Camera, 6 mm", 6.287, 4.712, 6.0, 4056, 3040),
    camera("Ricoh GR II", 23.7, 15.7, 18.3, 4928, 3264),
    camera("Samsung NX1000, 20 mm", 23.5, 15.7, 20.0, 5472, 3648),
    camera("Sony ILCE-QX1, 16 mm", 23.2, 15.4, 16.0, 5456, 3632),
    camera("Sony NEX-5, 16 mm", 23.4, 15.6, 16.0, 4592, 3056),
    camera("Sony NEX-7, 16 mm", 23.5, 15.6, 16.0, 6000, 4000),
    camera("Sony RX100 II, 10.4 mm", 13.2, 8.8, 10.4, 5472, 3648),
    camera("Sony RX1R II, 35 mm", 35.9, 24.0, 35.0, 7952, 5304),
    camera("Sony a6000, 16 mm", 23.5, 15.6, 16.0, 6000, 4000),
    camera("Sony a6000, 20 mm", 23.5, 15.6, 20.0, 6000, 4000),
    camera("Sony a7R, 28 mm", 35.9, 24.0, 28.0, 7360, 4912),
    camera("Sony a7R II, 35 mm", 35.9, 24.0, 35.0, 7952, 5304),
];

impl Camera {
    fn check(&self) -> Result<(), SurveyError> {
        positive(self.sensor_width_mm, "the sensor width")?;
        positive(self.sensor_height_mm, "the sensor height")?;
        positive(self.focal_length_mm, "the focal length")?;
        Ok(())
    }
    /// Straight down at a height above ground.
    pub fn footprint(&self, height_m: f64, orientation: Orientation) -> Footprint {
        let w = self.sensor_width_mm * height_m / self.focal_length_mm;
        let h = self.sensor_height_mm * height_m / self.focal_length_mm;
        match orientation {
            Orientation::Landscape => Footprint { across_m: w, along_m: h },
            Orientation::Portrait => Footprint { across_m: h, along_m: w },
        }
    }
    /// Ground sample distance in cm per pixel, the worse of the two picture axes.
    pub fn gsd_cm(&self, height_m: f64) -> f64 {
        self.pixel_mm() * height_m / self.focal_length_mm * 100.0
    }
    /// Height above ground that gives a ground sample distance.
    pub fn height_for_gsd(&self, gsd_cm: f64) -> f64 {
        gsd_cm / 100.0 * self.focal_length_mm / self.pixel_mm()
    }
    fn pixel_mm(&self) -> f64 {
        (self.sensor_width_mm / self.image_width_px as f64).max(self.sensor_height_mm / self.image_height_px as f64)
    }
}

/// Where to begin. Corners are those of the area's north-aligned bounding box.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub enum Start {
    #[default]
    SouthWest,
    SouthEast,
    NorthWest,
    NorthEast,
    /// Whichever end of the pattern is nearest, usually to home.
    Nearest(LatLon),
}

/// How far lines reach where the edge of the area runs at an angle to them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LineExtent {
    /// Lines end exactly at the edge, as in Mission Planner. Slivers beside slanted edges can be missed.
    #[default]
    Inside,
    /// Lines are extended until the strip they photograph covers the area. They then reach past slanted edges.
    FullCoverage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Trigger {
    /// Switch the camera on at the start of each line and off at its end.
    #[default]
    PerLine,
    /// Switch it on once, before the first line, and off after the last.
    Continuous,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Survey {
    pub altitude_m: f64,
    pub frame: AltitudeFrame,
    /// Bearing of the lines.
    pub angle_deg: f64,
    pub line_spacing_m: f64,
    pub trigger_distance_m: f64,
    /// Straight run before each line, for settling after the turn.
    pub lead_in_m: f64,
    /// Straight run past the end of each line.
    pub overshoot_m: f64,
    /// Keeps lines this far inside the edge; negative values extend the area.
    pub margin_m: f64,
    /// Adds a second pass at right angles.
    pub crosshatch: bool,
    pub start: Start,
    pub extent: LineExtent,
    /// Smallest number of lanes between consecutive lines, for aircraft with wide turns. 0 and 1 fly neighbours in
    /// order. Some turns are tighter when nothing else is left.
    pub lane_skip: u32,
    pub trigger: Trigger,
}

impl Default for Survey {
    fn default() -> Self {
        Self {
            altitude_m: 100.0,
            frame: AltitudeFrame::Relative,
            angle_deg: 0.0,
            line_spacing_m: 50.0,
            trigger_distance_m: 25.0,
            lead_in_m: 0.0,
            overshoot_m: 0.0,
            margin_m: 0.0,
            crosshatch: false,
            start: Start::SouthWest,
            extent: LineExtent::Inside,
            lane_skip: 0,
            trigger: Trigger::PerLine,
        }
    }
}

impl Survey {
    /// Spacing and trigger distance from a camera. Overlaps are fractions, 0.8 for 80 %.
    pub fn from_camera(
        camera: &Camera, orientation: Orientation, altitude_m: f64, front_overlap: f64, side_overlap: f64,
    ) -> Result<Self, SurveyError> {
        camera.check()?;
        positive(altitude_m, "the altitude")?;
        for (v, what) in [(front_overlap, "the front overlap"), (side_overlap, "the side overlap")] {
            if !(0.0..1.0).contains(&v) {
                return Err(SurveyError::BadValue(what));
            }
        }
        let f = camera.footprint(altitude_m, orientation);
        Ok(Self {
            altitude_m,
            line_spacing_m: f.across_m * (1.0 - side_overlap),
            trigger_distance_m: f.along_m * (1.0 - front_overlap),
            ..Default::default()
        })
    }

    fn check(&self) -> Result<(), SurveyError> {
        finite(self.altitude_m, "the altitude")?;
        finite(self.angle_deg, "the angle")?;
        finite(self.margin_m, "the margin")?;
        positive(self.line_spacing_m, "the line spacing")?;
        if self.trigger != Trigger::None {
            positive(self.trigger_distance_m, "the trigger distance")?;
        }
        not_negative(self.lead_in_m, "the lead-in")?;
        not_negative(self.overshoot_m, "the overshoot")?;
        if let Start::Nearest(p) = self.start {
            if !p.is_valid() {
                return Err(SurveyError::BadValue("the start position"));
            }
        }
        Ok(())
    }

    /// Lines over a polygon, open or closed. Concave areas are split into parts that are finished one after the
    /// other; the way from one part to the next may lead outside the area.
    pub fn grid(&self, polygon: &[LatLon]) -> Result<SurveyPlan, SurveyError> {
        self.check()?;
        let area = Area::new(polygon)?;
        let mut plan = self.empty_plan(polygon_area(polygon));
        plan.lines = self.pass(&area, self.angle_deg, area.start(self.start))?;
        if self.crosshatch {
            let end = plan.lines.last().and_then(|l| l.last()).copied();
            let from = end.map_or(area.start(self.start), |p| area.frame.to_xy(p));
            plan.lines.extend(self.pass(&area, self.angle_deg + 90.0, from)?);
        }
        Ok(plan)
    }

    /// Lines along a path, covering `width_m` centred on it. `margin_m`, `angle_deg`, `extent`, `crosshatch` and
    /// `lane_skip` have no effect. On the outside of bends lines are up to 15 % farther apart. Where the
    /// path bends more tightly than the corridor is wide, inner lines overlap.
    pub fn corridor(&self, path: &[LatLon], width_m: f64) -> Result<SurveyPlan, SurveyError> {
        self.check()?;
        positive(width_m, "the corridor width")?;
        if path.len() > MAX_VERTICES {
            return Err(SurveyError::TooManyPoints);
        }
        let center = mean(path).filter(|_| path.iter().all(LatLon::is_valid)).ok_or(SurveyError::TooFewPoints)?;
        let frame = LocalFrame::new(center);
        let mut xy: Vec<Xy> = path.iter().map(|p| frame.to_xy(*p)).collect();
        xy.dedup_by(|a, b| (a.0 - b.0).hypot(a.1 - b.1) < 0.01);
        if xy.len() < 2 {
            return Err(SurveyError::TooFewPoints);
        }
        let n = lane_count(width_m, self.line_spacing_m)?;
        let mut lanes: Vec<Vec<Xy>> = (0..n)
            .map(|i| offset_line(&xy, (i as f64 - (n - 1) as f64 / 2.0) * self.line_spacing_m)).collect();
        let target = start_point(self.start, &xy, &frame);
        let ends = |l: Option<&Vec<Xy>>| l.and_then(|l| Some((*l.first()?, *l.last()?))).unwrap_or_default();
        let (first, last) = (ends(lanes.first()), ends(lanes.last()));
        let d = |p: Xy| (p.0 - target.0).hypot(p.1 - target.1);
        if d(last.0).min(d(last.1)) < d(first.0).min(d(first.1)) {
            lanes.reverse();
        }
        let start = ends(lanes.first());
        let mut backwards = d(start.1) < d(start.0);
        let mut plan = self.empty_plan(geo_length(path) * width_m);
        for mut lane in lanes {
            if backwards {
                lane.reverse();
            }
            backwards = !backwards;
            plan.lines.push(lane.into_iter().map(|p| frame.to_latlon(p)).collect());
        }
        Ok(plan)
    }

    fn empty_plan(&self, area_m2: f64) -> SurveyPlan {
        SurveyPlan { survey: *self, lines: Vec::new(), area_m2 }
    }

    fn pass(&self, area: &Area, angle_deg: f64, start: Xy) -> Result<Vec<Vec<LatLon>>, SurveyError> {
        let segments = self.segments(area, angle_deg)?;
        let (s, c) = angle_deg.to_radians().sin_cos();
        let start = to_uv(start, s, c);
        let lines = order_segments(segments, start, self.lane_skip.max(1) as usize);
        let back = |p: Xy| area.frame.to_latlon((p.0 * s + p.1 * c, p.0 * c - p.1 * s));
        Ok(lines.into_iter().map(|(a, b)| vec![back(a), back(b)]).collect())
    }

    /// Line pieces in a frame turned so that u runs along the lines and v to their right.
    fn segments(&self, area: &Area, angle_deg: f64) -> Result<Vec<Segment>, SurveyError> {
        let (s, c) = angle_deg.to_radians().sin_cos();
        let uv: Vec<Xy> = area.xy.iter().map(|p| to_uv(*p, s, c)).collect();
        let lo = uv.iter().map(|p| p.1).fold(f64::INFINITY, f64::min) + self.margin_m;
        let hi = uv.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max) - self.margin_m;
        if hi <= lo {
            return Err(SurveyError::NoLines);
        }
        let n = lane_count(hi - lo, self.line_spacing_m)?;
        let first = (lo + hi) / 2.0 - (n - 1) as f64 / 2.0 * self.line_spacing_m;
        let mut out = Vec::new();
        for lane in 0..n {
            let v = first + lane as f64 * self.line_spacing_m;
            let half = self.line_spacing_m / 2.0;
            let pieces = match self.extent {
                LineExtent::Inside => {
                    let mut p = intervals_at(&uv, v, self.margin_m);
                    // Anything shorter is not worth two turns.
                    p.retain(|(a, b)| b - a >= 1.0);
                    p
                }
                LineExtent::FullCoverage if self.margin_m == 0.0 => strip_extent(&uv, v - half, v + half),
                // With a margin the edge of the area is curved at corners; sampling the strip is close enough.
                LineExtent::FullCoverage => {
                    merge((0..=16).flat_map(|i| intervals_at(&uv, v - half + half * i as f64 / 8.0, self.margin_m)).collect())
                }
            };
            out.extend(pieces.into_iter().map(|(u0, u1)| Segment { lane, v, u0, u1 }));
        }
        if out.is_empty() { Err(SurveyError::NoLines) } else { Ok(out) }
    }

    /// Bearing, 0..180, that gives the shortest flight over the polygon. Tries the direction of every edge of its
    /// convex hull, one of which gives the fewest lines.
    pub fn optimal_angle(&self, polygon: &[LatLon]) -> Result<f64, SurveyError> {
        self.check()?;
        let area = Area::new(polygon)?;
        let hull = convex_hull(&area.xy);
        let mut angles: Vec<f64> = hull.iter().zip(hull.iter().cycle().skip(1))
            .map(|(a, b)| (b.0 - a.0).atan2(b.1 - a.1).to_degrees().rem_euclid(180.0)).collect();
        angles.sort_by(f64::total_cmp);
        angles.dedup_by(|a, b| *a - *b < 0.5);
        let mut best: Option<(f64, f64)> = None;
        for angle in angles {
            let Ok(lines) = self.pass(&area, angle, area.start(self.start)) else { continue };
            let length = path_length(&lines) + lines.len() as f64 * (self.lead_in_m + self.overshoot_m);
            if best.is_none_or(|(l, _)| length < l - 0.01) {
                best = Some((length, angle));
            }
        }
        best.map(|(_, a)| a).ok_or(SurveyError::NoLines)
    }
}

fn to_uv(p: Xy, sin: f64, cos: f64) -> Xy {
    (p.0 * sin + p.1 * cos, p.0 * cos - p.1 * sin)
}

fn lane_count(width: f64, spacing: f64) -> Result<usize, SurveyError> {
    // The tolerance keeps projection errors from adding a line to an area that is an exact number of lanes wide.
    let n = (width / spacing - 1e-3).ceil().max(1.0);
    if n > MAX_LINES as f64 { Err(SurveyError::TooManyLines) } else { Ok(n as usize) }
}

/// A checked polygon in local metres.
struct Area {
    frame: LocalFrame,
    xy: Vec<Xy>,
}

impl Area {
    fn new(polygon: &[LatLon]) -> Result<Self, SurveyError> {
        if polygon.len() > MAX_VERTICES {
            return Err(SurveyError::TooManyPoints);
        }
        if !polygon.iter().all(LatLon::is_valid) {
            return Err(SurveyError::BadValue("a point of the area"));
        }
        let ring = open_ring(polygon);
        let frame = LocalFrame::new(mean(ring).ok_or(SurveyError::TooFewPoints)?);
        let mut xy: Vec<Xy> = ring.iter().map(|p| frame.to_xy(*p)).collect();
        xy.dedup();
        if xy.len() < 3 {
            return Err(SurveyError::TooFewPoints);
        }
        if geo::xy_self_intersecting(&xy) {
            return Err(SurveyError::SelfIntersecting);
        }
        Ok(Self { frame, xy })
    }
    fn start(&self, start: Start) -> Xy {
        start_point(start, &self.xy, &self.frame)
    }
}

fn start_point(start: Start, xy: &[Xy], frame: &LocalFrame) -> Xy {
    let fold = |f: fn(&Xy) -> f64, pick: fn(f64, f64) -> f64| xy.iter().map(f).reduce(pick).unwrap_or(0.0);
    let (w, e) = (fold(|p| p.0, f64::min), fold(|p| p.0, f64::max));
    let (s, n) = (fold(|p| p.1, f64::min), fold(|p| p.1, f64::max));
    match start {
        Start::SouthWest => (w, s),
        Start::SouthEast => (e, s),
        Start::NorthWest => (w, n),
        Start::NorthEast => (e, n),
        Start::Nearest(p) => frame.to_xy(p),
    }
}

#[derive(Debug, Clone, Copy)]
struct Segment {
    lane: usize,
    v: f64,
    u0: f64,
    u1: f64,
}

fn edges(poly: &[Xy]) -> impl Iterator<Item = (Xy, Xy)> + '_ {
    poly.iter().copied().zip(poly.iter().copied().cycle().skip(1))
}

fn u_at(a: Xy, b: Xy, v: f64) -> f64 {
    a.0 + (b.0 - a.0) * (v - a.1) / (b.1 - a.1)
}

/// Pieces of the horizontal line at `v` inside the polygon shrunk by `margin`.
fn intervals_at(poly: &[Xy], v: f64, margin: f64) -> Vec<(f64, f64)> {
    let mut cross: Vec<f64> = edges(poly).filter(|(a, b)| (a.1 > v) != (b.1 > v)).map(|(a, b)| u_at(a, b, v)).collect();
    cross.sort_by(f64::total_cmp);
    let mut inside: Vec<(f64, f64)> = cross.chunks_exact(2).map(|c| (c[0], c[1])).collect();
    if margin == 0.0 {
        return inside;
    }
    let near = edges(poly).filter_map(|(a, b)| near_edge(a, b, v, margin.abs()));
    if margin < 0.0 {
        inside.extend(near);
        return merge(inside);
    }
    let near = merge(near.collect());
    let mut out = Vec::new();
    for (start, b) in inside {
        let mut a = start;
        for &(c, d) in near.iter().filter(|(_, d)| *d >= start).take_while(|(c, _)| *c <= b) {
            if c > a {
                out.push((a, c));
            }
            a = a.max(d);
        }
        if a < b {
            out.push((a, b));
        }
    }
    out
}

/// The piece of the horizontal line at `v` within `r` of the edge `a`-`b`. That region is convex, so one interval.
fn near_edge(a: Xy, b: Xy, v: f64, r: f64) -> Option<(f64, f64)> {
    let mut span: Option<(f64, f64)> = None;
    let mut add = |lo: f64, hi: f64| span = Some(span.map_or((lo, hi), |(l, h): (f64, f64)| (l.min(lo), h.max(hi))));
    for p in [a, b] {
        let h2 = r * r - (v - p.1).powi(2);
        if h2 >= 0.0 {
            add(p.0 - h2.sqrt(), p.0 + h2.sqrt());
        }
    }
    let len = (b.0 - a.0).hypot(b.1 - a.1);
    if len > 0.0 {
        let n = ((a.1 - b.1) / len * r, (b.0 - a.0) / len * r);
        let quad = [(a.0 + n.0, a.1 + n.1), (b.0 + n.0, b.1 + n.1), (b.0 - n.0, b.1 - n.1), (a.0 - n.0, a.1 - n.1)];
        for (p, q) in edges(&quad).filter(|(p, q)| (p.1 > v) != (q.1 > v)) {
            let u = u_at(p, q, v);
            add(u, u);
        }
    }
    span
}

/// Along-line extents of the polygon parts within the strip `lo..hi`.
fn strip_extent(poly: &[Xy], lo: f64, hi: f64) -> Vec<(f64, f64)> {
    let mut levels: Vec<f64> = poly.iter().map(|p| p.1).filter(|v| *v > lo && *v < hi).chain([lo, hi]).collect();
    levels.sort_by(f64::total_cmp);
    levels.dedup();
    let mut out = Vec::new();
    for w in levels.windows(2) {
        // No vertex lies between two levels, so the polygon consists of trapezoids there.
        let mid = (w[0] + w[1]) / 2.0;
        let mut sides: Vec<(f64, Xy, Xy)> = edges(poly).filter(|(a, b)| (a.1 > mid) != (b.1 > mid))
            .map(|(a, b)| (u_at(a, b, mid), a, b)).collect();
        sides.sort_by(|a, b| a.0.total_cmp(&b.0));
        out.extend(sides.chunks_exact(2).map(|s| {
            let at = |i: usize, v| u_at(s[i].1, s[i].2, v);
            (at(0, w[0]).min(at(0, w[1])), at(1, w[0]).max(at(1, w[1])))
        }));
    }
    merge(out)
}

fn merge(mut spans: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (a, b) in spans {
        match out.last_mut().filter(|l| a <= l.1) {
            Some(l) => l.1 = l.1.max(b),
            None => out.push((a, b)),
        }
    }
    out
}

/// Groups segments of neighbouring lanes into cells without gaps, then flies the cells back and forth, always going
/// on with the nearest corner of an unfinished cell.
fn order_segments(segments: Vec<Segment>, start: Xy, skip: usize) -> Vec<(Xy, Xy)> {
    let mut cells: Vec<Vec<Segment>> = Vec::new();
    // Cell and segment of each piece in the previous lane.
    let mut previous: Vec<(usize, Segment)> = Vec::new();
    for lane in segments.chunk_by(|a, b| a.lane == b.lane) {
        let touches = |a: &Segment, b: &Segment| a.lane + 1 == b.lane && a.u0 <= b.u1 && b.u0 <= a.u1;
        let mut current = Vec::new();
        for s in lane {
            let mut below = previous.iter().filter(|(_, p)| touches(p, s));
            let joined = match (below.next(), below.next()) {
                (Some((cell, p)), None) if lane.iter().filter(|o| touches(p, o)).count() == 1 => Some(*cell),
                _ => None,
            };
            let cell = joined.unwrap_or_else(|| {
                cells.push(Vec::new());
                cells.len() - 1
            });
            cells[cell].push(*s);
            current.push((cell, *s));
        }
        previous = current;
    }
    let mut at = start;
    let mut out = Vec::with_capacity(segments.len());
    while !cells.is_empty() {
        let corners = cells.iter().enumerate().flat_map(|(i, cell)| {
            [(false, cell.first()), (true, cell.last())].into_iter()
                .flat_map(move |(from_top, s)| s.into_iter().flat_map(move |s| [(i, from_top, false, (s.u0, s.v)), (i, from_top, true, (s.u1, s.v))]))
        });
        let nearest = corners.min_by(|a, b| {
            let d = |p: Xy| (p.0 - at.0).hypot(p.1 - at.1);
            d(a.3).total_cmp(&d(b.3))
        });
        let Some((i, from_top, mut backwards, _)) = nearest else { break };
        let mut cell = cells.swap_remove(i);
        if from_top {
            cell.reverse();
        }
        for i in lane_order(cell.len(), skip) {
            let s = cell[i];
            let (a, b) = ((s.u0, s.v), (s.u1, s.v));
            let line = if backwards { (b, a) } else { (a, b) };
            backwards = !backwards;
            at = line.1;
            out.push(line);
        }
    }
    out
}

/// Visits 0..n starting at 0 in steps of at least `skip`, as small as possible. Where only nearer lanes are left it
/// takes the farthest of them.
fn lane_order(n: usize, skip: usize) -> Vec<usize> {
    if skip <= 1 {
        return (0..n).collect();
    }
    let mut left = vec![true; n];
    let mut out = Vec::with_capacity(n);
    let mut at = 0;
    while out.len() < n {
        left[at] = false;
        out.push(at);
        let free = |d: usize| [at.checked_sub(d), Some(at + d)].into_iter().flatten().find(|i| left.get(*i) == Some(&true));
        match (skip..n).find_map(free).or_else(|| (1..skip.min(n)).rev().find_map(free)) {
            Some(next) => at = next,
            None => break,
        }
    }
    out
}

/// Counter-clockwise hull without collinear points.
fn convex_hull(points: &[Xy]) -> Vec<Xy> {
    let mut p = points.to_vec();
    p.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    p.dedup();
    if p.len() < 3 {
        return p;
    }
    let half = |it: &mut dyn Iterator<Item = &Xy>| {
        let mut h: Vec<Xy> = Vec::new();
        for c in it {
            while let [.., a, b] = h[..] {
                if (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0) > 0.0 {
                    break;
                }
                h.pop();
            }
            h.push(*c);
        }
        h.pop();
        h
    };
    let mut hull = half(&mut p.iter());
    hull.extend(half(&mut p.iter().rev()));
    hull
}

/// Parallel to an open line, `d` metres to its right.
fn offset_line(line: &[Xy], d: f64) -> Vec<Xy> {
    let dirs: Vec<Xy> = line.windows(2).map(|w| {
        let l = (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1);
        ((w[1].0 - w[0].0) / l, (w[1].1 - w[0].1) / l)
    }).collect();
    let mut out = Vec::with_capacity(line.len());
    let shift = |p: Xy, dir: Xy| (p.0 + dir.1 * d, p.1 - dir.0 * d);
    for (i, p) in line.iter().enumerate() {
        match (i.checked_sub(1).and_then(|i| dirs.get(i)), dirs.get(i)) {
            (Some(a), Some(b)) => corner(*p, *a, *b, d, &mut out),
            (Some(dir), None) | (None, Some(dir)) => out.push(shift(*p, *dir)),
            (None, None) => {}
        }
    }
    out
}

/// Joins the offsets of two edges with directions `a` and `b` meeting at `p`. On the outside of the bend the join
/// never comes closer to `p` than the offset.
fn corner(p: Xy, a: Xy, b: Xy, d: f64, out: &mut Vec<Xy>) {
    // Positive for a left turn, up to 180 degrees.
    let turn = (a.0 * b.1 - a.1 * b.0).atan2(a.0 * b.0 + a.1 * b.1);
    let outside = turn * d >= 0.0;
    if !outside && turn.abs() > 2.0 {
        // The lines meet too far away; go around the corner itself.
        out.push((p.0 + a.1 * d, p.1 - a.0 * d));
        out.push((p.0 + b.1 * d, p.1 - b.0 * d));
        return;
    }
    let parts = if outside { (turn.abs() / 60f64.to_radians()).ceil().max(1.0) } else { 1.0 };
    let step = turn / parts;
    let r = d / (step / 2.0).cos();
    for i in 0..parts as usize {
        let (s, c) = (step * (i as f64 + 0.5)).sin_cos();
        let dir = (a.0 * c - a.1 * s, a.0 * s + a.1 * c);
        out.push((p.0 + dir.1 * r, p.1 - dir.0 * r));
    }
}

fn geo_length(points: &[LatLon]) -> f64 {
    points.windows(2).map(|w| haversine(w[0], w[1])).sum()
}

/// Length of the lines and the ways between them.
fn path_length(lines: &[Vec<LatLon>]) -> f64 {
    lines.iter().map(|l| geo_length(l)).sum::<f64>()
        + lines.windows(2).filter_map(|w| Some(haversine(*w[0].last()?, *w[1].first()?))).sum::<f64>()
}

#[derive(Debug, Clone, PartialEq)]
pub struct SurveyPlan {
    pub survey: Survey,
    /// Photographed lines in flight order and direction, without lead-in and overshoot. Grid lines have two points.
    pub lines: Vec<Vec<LatLon>>,
    pub area_m2: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurveyStats {
    pub area_m2: f64,
    pub lines: usize,
    pub photos: usize,
    /// Flight distance from the first waypoint to the last.
    pub distance_m: f64,
    /// Sum of the photographed lines.
    pub line_distance_m: f64,
    pub time_s: f64,
    /// Time between pictures. The camera must be able to keep up. `None` without a trigger.
    pub photo_interval_s: Option<f64>,
}

impl SurveyPlan {
    /// Start of lead-in and end of overshoot; equal to the line's ends when those are 0.
    fn run(&self, line: &[LatLon]) -> Option<(LatLon, LatLon)> {
        let (&first, &last) = (line.first()?, line.last()?);
        let (after, before) = (line.get(1).copied().unwrap_or(first), line.iter().rev().nth(1).copied().unwrap_or(last));
        let s = &self.survey;
        Some((
            if s.lead_in_m > 0.0 { beyond(after, first, s.lead_in_m) } else { first },
            if s.overshoot_m > 0.0 { beyond(before, last, s.overshoot_m) } else { last },
        ))
    }

    /// Every waypoint position, turnarounds included.
    pub fn path(&self) -> Vec<LatLon> {
        let mut out = Vec::new();
        for line in &self.lines {
            let Some((a, b)) = self.run(line) else { continue };
            out.push(a);
            out.extend(line.iter().filter(|p| **p != a && **p != b));
            out.push(b);
        }
        out
    }

    /// Mission items numbered from 0, without home.
    pub fn items(&self) -> Vec<MissionItem> {
        let s = &self.survey;
        let mut out = Vec::new();
        let wp = |p: LatLon| MissionItem::global(NAV_WAYPOINT, s.frame.to_mav(), p.lat, p.lon, s.altitude_m as f32);
        let on = || MissionItem::command(DO_SET_CAM_TRIGG_DIST, [s.trigger_distance_m as f32, 0.0, 1.0, 0.0]);
        let off = || MissionItem::command(DO_SET_CAM_TRIGG_DIST, [0.0; 4]);
        for (i, line) in self.lines.iter().enumerate() {
            let Some((lead, over)) = self.run(line) else { continue };
            let per_line = s.trigger == Trigger::PerLine;
            let (n, mut started) = (line.len(), false);
            if lead != line[0] {
                out.push(wp(lead));
                if s.trigger == Trigger::Continuous && i == 0 {
                    out.push(on());
                    started = true;
                }
            }
            for (j, p) in line.iter().enumerate() {
                // Without switching at the ends, a line's end needs no waypoint of its own when the run goes on.
                let ends_here = (j == 0 && lead != *p) || (j == n - 1 && over != *p);
                if per_line || !ends_here {
                    out.push(wp(*p));
                }
                if j == 0 && !started && (per_line || (s.trigger == Trigger::Continuous && i == 0)) {
                    out.push(on());
                }
            }
            if per_line {
                out.push(off());
            }
            if over != line[n - 1] {
                out.push(wp(over));
            }
        }
        if s.trigger == Trigger::Continuous {
            out.push(off());
        }
        renumber(&mut out, 0);
        out
    }

    /// Where pictures are taken, when triggering per line. Continuous triggering also takes pictures in the turns,
    /// which are not listed.
    pub fn photo_positions(&self) -> Vec<LatLon> {
        let d = self.survey.trigger_distance_m;
        if self.survey.trigger == Trigger::None || d.is_nan() || d <= 0.0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        for line in &self.lines {
            out.extend(line.first());
            let mut next = d;
            for w in line.windows(2) {
                let len = haversine(w[0], w[1]);
                while next <= len + 1e-6 && out.len() < 1_000_000 {
                    out.push(geo::interpolate(w[0], w[1], (next / len).min(1.0)));
                    next += d;
                }
                next -= len;
            }
        }
        out
    }

    /// `turn_s` is the extra time each change of line costs.
    pub fn stats(&self, speed_ms: f64, turn_s: f64) -> SurveyStats {
        let distance_m = geo_length(&self.path());
        let d = self.survey.trigger_distance_m;
        let photos = match self.survey.trigger {
            Trigger::None => 0,
            Trigger::Continuous => (distance_m / d) as usize + 1,
            Trigger::PerLine => self.lines.iter().map(|l| ((geo_length(l) + 1e-6) / d) as usize + 1).sum(),
        };
        SurveyStats {
            area_m2: self.area_m2,
            lines: self.lines.len(),
            photos,
            distance_m,
            line_distance_m: self.lines.iter().map(|l| geo_length(l)).sum(),
            time_s: distance_m / speed_ms + turn_s * self.lines.len().saturating_sub(1) as f64,
            photo_interval_s: (self.survey.trigger != Trigger::None).then_some(d / speed_ms),
        }
    }
}

/// `distance` metres past `to`, coming from `from`.
fn beyond(from: LatLon, to: LatLon, distance: f64) -> LatLon {
    let f = LocalFrame::new(to);
    let (e, n) = f.to_xy(from);
    let l = e.hypot(n);
    if l > 0.0 { f.to_latlon((-e / l * distance, -n / l * distance)) } else { to }
}

/// A circle, or a helix when the altitudes differ, made of waypoints.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Orbit {
    pub center: LatLon,
    pub radius_m: f64,
    pub start_altitude_m: f64,
    pub end_altitude_m: f64,
    pub frame: AltitudeFrame,
    pub turns: f64,
    pub points_per_turn: u32,
    pub clockwise: bool,
    /// Bearing of the first point from the centre.
    pub start_bearing_deg: f64,
    /// Spline waypoints give a smooth curve (Copter only).
    pub spline: bool,
    /// Keeps the camera on the centre at this altitude.
    pub look_at_altitude_m: Option<f64>,
}

impl Orbit {
    pub fn items(&self) -> Result<Vec<MissionItem>, SurveyError> {
        positive(self.radius_m, "the radius")?;
        positive(self.turns, "the number of turns")?;
        finite(self.start_altitude_m, "the start altitude")?;
        finite(self.end_altitude_m, "the end altitude")?;
        finite(self.start_bearing_deg, "the start bearing")?;
        if !self.center.is_valid() {
            return Err(SurveyError::BadValue("the centre"));
        }
        if self.points_per_turn < 3 {
            return Err(SurveyError::BadValue("the number of points"));
        }
        let steps = (self.turns * self.points_per_turn as f64).round().max(1.0);
        if steps > MAX_LINES as f64 {
            return Err(SurveyError::TooManyLines);
        }
        let mut out = Vec::new();
        if let Some(alt) = self.look_at_altitude_m {
            out.push(look_at(self.center, alt, self.frame));
        }
        let command = if self.spline { NAV_SPLINE_WAYPOINT } else { NAV_WAYPOINT };
        let direction = if self.clockwise { 1.0 } else { -1.0 };
        for i in 0..=steps as usize {
            let f = i as f64 / steps;
            let p = destination(self.center, self.start_bearing_deg + direction * 360.0 * self.turns * f, self.radius_m);
            let alt = self.start_altitude_m + (self.end_altitude_m - self.start_altitude_m) * f;
            out.push(MissionItem::global(command, self.frame.to_mav(), p.lat, p.lon, alt as f32));
        }
        if self.look_at_altitude_m.is_some() {
            out.push(MissionItem::command(DO_SET_ROI_NONE, [0.0; 4]));
        }
        renumber(&mut out, 0);
        Ok(out)
    }
}

fn look_at(p: LatLon, alt: f64, frame: AltitudeFrame) -> MissionItem {
    MissionItem::global(DO_SET_ROI_LOCATION, frame.to_mav(), p.lat, p.lon, alt as f32)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Structure {
    /// A mast, chimney or round tower.
    Tower { center: LatLon, radius_m: f64 },
    /// A building outline. The vehicle flies around its convex hull, so it never enters a recess.
    Building(Vec<LatLon>),
}

/// Level rings around a structure, photographing its sides.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructureScan {
    pub structure: Structure,
    /// Distance to the surface. No leg comes closer.
    pub distance_m: f64,
    /// Part of the structure to photograph.
    pub bottom_m: f64,
    pub top_m: f64,
    pub frame: AltitudeFrame,
    /// Height difference between rings; the real one is adjusted to fit.
    pub layer_spacing_m: f64,
    pub trigger_distance_m: f64,
    pub clockwise: bool,
    pub start_at_top: bool,
}

impl StructureScan {
    /// Ring and trigger spacing from a camera pointed level at the surface. Overlaps are fractions.
    pub fn set_camera(
        &mut self, camera: &Camera, orientation: Orientation, side_overlap: f64, vertical_overlap: f64,
    ) -> Result<(), SurveyError> {
        // Moving sideways, the picture's horizontal side lies along the flight direction.
        let s = Survey::from_camera(camera, orientation, self.distance_m, 0.0, 0.0)?;
        let (horizontal, vertical) = (s.line_spacing_m, s.trigger_distance_m);
        if !(0.0..1.0).contains(&side_overlap) || !(0.0..1.0).contains(&vertical_overlap) {
            return Err(SurveyError::BadValue("the overlap"));
        }
        self.trigger_distance_m = horizontal * (1.0 - side_overlap);
        self.layer_spacing_m = vertical * (1.0 - vertical_overlap);
        Ok(())
    }

    /// Ring altitudes in flight order.
    pub fn layers(&self) -> Result<Vec<f64>, SurveyError> {
        finite(self.bottom_m, "the bottom")?;
        let height = positive(self.top_m - self.bottom_m, "the height")?;
        let n = lane_count(height, positive(self.layer_spacing_m, "the layer spacing")?)?;
        let mut out: Vec<f64> = (0..n).map(|i| self.bottom_m + height * (i as f64 + 0.5) / n as f64).collect();
        if self.start_at_top {
            out.reverse();
        }
        Ok(out)
    }

    /// One ring, not closed, and the point the camera looks at.
    pub fn ring(&self) -> Result<(Vec<LatLon>, LatLon), SurveyError> {
        positive(self.distance_m, "the distance")?;
        let (mut ring, center) = match &self.structure {
            Structure::Tower { center, radius_m } => {
                if !center.is_valid() {
                    return Err(SurveyError::BadValue("the centre"));
                }
                const SIDES: usize = 16;
                // The sides, not the corners, keep the distance.
                let r = (not_negative(*radius_m, "the radius")? + self.distance_m) / (std::f64::consts::PI / SIDES as f64).cos();
                ((0..SIDES).map(|i| destination(*center, i as f64 * 360.0 / SIDES as f64, r)).collect::<Vec<_>>(), *center)
            }
            Structure::Building(outline) => {
                let area = Area::new(outline)?;
                let mut hull = convex_hull(&area.xy);
                if hull.len() < 3 {
                    return Err(SurveyError::TooFewPoints);
                }
                // Clockwise, so that the outside is on the left.
                hull.reverse();
                let n = hull.len();
                let dir = |i: usize| {
                    let (a, b) = (hull[i % n], hull[(i + 1) % n]);
                    let l = (b.0 - a.0).hypot(b.1 - a.1);
                    ((b.0 - a.0) / l, (b.1 - a.1) / l)
                };
                let mut xy = Vec::new();
                for (i, p) in hull.iter().enumerate() {
                    corner(*p, dir(i + n - 1), dir(i), -self.distance_m, &mut xy);
                }
                let c = (hull.iter().map(|p| p.0).sum::<f64>() / n as f64, hull.iter().map(|p| p.1).sum::<f64>() / n as f64);
                (xy.into_iter().map(|p| area.frame.to_latlon(p)).collect(), area.frame.to_latlon(c))
            }
        };
        if !self.clockwise {
            ring.reverse();
        }
        Ok((ring, center))
    }

    pub fn items(&self) -> Result<Vec<MissionItem>, SurveyError> {
        positive(self.trigger_distance_m, "the trigger distance")?;
        let (ring, center) = self.ring()?;
        let layers = self.layers()?;
        if layers.len() * (ring.len() + 4) > u16::MAX as usize {
            return Err(SurveyError::TooManyLines);
        }
        let mut out = Vec::new();
        for alt in layers {
            out.push(look_at(center, alt, self.frame));
            for (i, p) in ring.iter().chain(ring.first()).enumerate() {
                out.push(MissionItem::global(NAV_WAYPOINT, self.frame.to_mav(), p.lat, p.lon, alt as f32));
                if i == 0 {
                    out.push(MissionItem::command(DO_SET_CAM_TRIGG_DIST, [self.trigger_distance_m as f32, 0.0, 1.0, 0.0]));
                }
            }
            out.push(MissionItem::command(DO_SET_CAM_TRIGG_DIST, [0.0; 4]));
        }
        out.push(MissionItem::command(DO_SET_ROI_NONE, [0.0; 4]));
        renumber(&mut out, 0);
        Ok(out)
    }
}
