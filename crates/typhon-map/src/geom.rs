//! Screen geometry: clipping, simplification and distances. No GTK.

use crate::geo::{LatLon, Px, PxRect, Viewport, World, WORLD_SIZE_PX};
use std::collections::VecDeque;

/// Clips a segment to a rectangle (Liang-Barsky).
pub fn clip_segment(a: Px, b: Px, r: &PxRect) -> Option<(Px, Px)> {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for (p, q) in [(-dx, a.x - r.x0), (dx, r.x1 - a.x), (-dy, a.y - r.y0), (dy, r.y1 - a.y)] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else if p < 0.0 {
            t0 = t0.max(q / p);
        } else {
            t1 = t1.min(q / p);
        }
    }
    (t0 <= t1).then(|| (a.lerp(b, t0), a.lerp(b, t1)))
}

/// Clips a polyline; calls `emit(point, starts_new_run)`.
pub fn clip_polyline(points: &[Px], r: &PxRect, mut emit: impl FnMut(Px, bool)) {
    let mut last: Option<Px> = None;
    for w in points.windows(2) {
        match clip_segment(w[0], w[1], r) {
            Some((a, b)) => {
                if last != Some(a) {
                    emit(a, true);
                }
                emit(b, false);
                last = Some(b);
            }
            None => last = None,
        }
    }
}

/// Clips a filled polygon (Sutherland-Hodgman).
pub fn clip_polygon(points: &[Px], r: &PxRect) -> Vec<Px> {
    let mut poly = points.to_vec();
    let side = |k: usize, p: Px| match k {
        0 => p.x - r.x0,
        1 => r.x1 - p.x,
        2 => p.y - r.y0,
        _ => r.y1 - p.y,
    };
    for k in 0..4 {
        let input = std::mem::take(&mut poly);
        let Some(&end) = input.last() else { break };
        let mut prev = end;
        for p in input {
            let (d0, d1) = (side(k, prev), side(k, p));
            if (d0 >= 0.0) != (d1 >= 0.0) {
                poly.push(prev.lerp(p, d0 / (d0 - d1)));
            }
            if d1 >= 0.0 {
                poly.push(p);
            }
            prev = p;
        }
    }
    poly
}

/// Splits a polyline into dashes: calls `emit(a, b)` for each visible piece. `dash` is the length of a dash and of a gap.
pub fn dash_polyline(points: &[Px], r: &PxRect, dash: (f64, f64), mut emit: impl FnMut(Px, Px)) {
    let period = dash.0 + dash.1;
    if !(dash.0 > 0.0 && dash.1 >= 0.0 && period.is_finite()) {
        return;
    }
    // Position in the pattern at the start of the segment.
    let mut phase = 0.0;
    for w in points.windows(2) {
        let len = w[0].distance(w[1]);
        if !len.is_finite() || len <= 0.0 {
            continue;
        }
        if let Some((a, b)) = clip_segment(w[0], w[1], r) {
            let (from, to) = (w[0].distance(a), w[0].distance(b));
            let mut start = ((from + phase) / period).floor() * period - phase;
            while start < to {
                let (s, e) = (start.max(from), (start + dash.0).min(to));
                if e > s {
                    emit(w[0].lerp(w[1], s / len), w[0].lerp(w[1], e / len));
                }
                start += period;
            }
        }
        phase = (phase + len) % period;
    }
}

pub fn segment_distance(p: Px, a: Px, b: Px) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 { (((p.x - a.x) * dx + (p.y - a.y) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
    p.distance(a.lerp(b, t))
}

/// Douglas-Peucker without recursion. The first and the last point always stay.
pub fn simplify(points: &[World], tolerance: f64) -> Vec<World> {
    if points.len() < 3 {
        return points.to_vec();
    }
    let px = |w: World| Px::new(w.x, w.y);
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;
    let mut stack = vec![(0, points.len() - 1)];
    while let Some((a, b)) = stack.pop() {
        let (pa, pb) = (px(points[a]), px(points[b]));
        let far = (a + 1..b)
            .map(|i| (i, segment_distance(px(points[i]), pa, pb)))
            .max_by(|x, y| x.1.total_cmp(&y.1));
        if let Some((i, d)) = far.filter(|f| f.1 > tolerance) {
            debug_assert!(d > 0.0);
            keep[i] = true;
            stack.extend([(a, i), (i, b)]);
        }
    }
    points.iter().zip(keep).filter(|(_, k)| *k).map(|(p, _)| *p).collect()
}

const CHUNK: usize = 256;
const LEVELS_KEPT: usize = 4;

#[derive(Debug, Clone, Default)]
struct Chunk {
    points: Vec<World>,
    min: World,
    max: World,
    /// Simplified copies by integer zoom level, most recent last. Only for full chunks.
    levels: Vec<(u8, Vec<World>)>,
}

/// A bounded breadcrumb trail. Points live in chunks which are simplified once per zoom level, so drawing costs
/// depend on what is visible and not on the number of points.
#[derive(Debug, Clone)]
pub struct Trail {
    chunks: VecDeque<Chunk>,
    limit: usize,
    len: usize,
}

impl Trail {
    pub fn new(limit: usize) -> Self {
        Self { chunks: VecDeque::new(), limit: limit.max(CHUNK), len: 0 }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.chunks.clear();
        self.len = 0;
    }

    /// Sets the largest number of points; the oldest go first, in blocks.
    pub fn set_limit(&mut self, limit: usize) {
        self.limit = limit.max(CHUNK);
        self.enforce_limit();
    }

    fn enforce_limit(&mut self) -> bool {
        let before = self.chunks.len();
        while self.len > self.limit && self.chunks.len() > 1 {
            if let Some(c) = self.chunks.pop_front() {
                // Neighbouring chunks share a point.
                self.len -= c.points.len() - 1;
            }
        }
        self.chunks.len() != before
    }

    /// Adds a point. Returns `None` if it was ignored (invalid or not moved), else whether the
    /// finished part changed, too: a chunk was completed or an old one dropped.
    pub fn push(&mut self, p: LatLon) -> Option<bool> {
        if !p.is_valid() {
            return None;
        }
        let mut w = p.to_world();
        let mut completed = false;
        if let Some(last) = self.chunks.back().and_then(|c| c.points.last().copied()) {
            w = w.nearest_to(last.x);
            // About 5 cm on the ground at the equator.
            if (w.x - last.x).abs() < 1.2e-9 && (w.y - last.y).abs() < 1.2e-9 {
                return None;
            }
            if self.chunks.back().is_some_and(|c| c.points.len() >= CHUNK) {
                self.chunks.push_back(Chunk { points: vec![last], min: last, max: last, levels: vec![] });
                completed = true;
            }
        } else {
            self.chunks.push_back(Chunk { points: vec![], min: w, max: w, levels: vec![] });
        }
        if let Some(c) = self.chunks.back_mut() {
            c.points.push(w);
            c.min = World { x: c.min.x.min(w.x), y: c.min.y.min(w.y) };
            c.max = World { x: c.max.x.max(w.x), y: c.max.y.max(w.y) };
            self.len += 1;
        }
        let dropped = self.enforce_limit();
        Some(completed || dropped)
    }

    /// Projects the visible part. `tail` selects the unfinished last chunk, otherwise all the others.
    pub fn project(&mut self, v: &Viewport, tail: bool, mut emit: impl FnMut(&[Px])) {
        let level = v.zoom.ceil().clamp(0.0, 30.0) as u8;
        // At most one pixel at the upper end of the level.
        let tolerance = 1.0 / (WORLD_SIZE_PX * f64::from(level).exp2());
        let view = v.rect().grown(8.0);
        let last = self.chunks.len().saturating_sub(1);
        let mut line = Vec::new();
        for (i, c) in self.chunks.iter_mut().enumerate() {
            if (i == last) != tail {
                continue;
            }
            let mid = World { x: (c.min.x + c.max.x) / 2.0, y: 0.0 };
            let shift = mid.nearest_to(v.center.x).x - mid.x;
            let at = |w: World| v.world_to_px(World { x: w.x + shift, y: w.y });
            if !PxRect::from_points(at(c.min), at(c.max)).intersects(&view) {
                continue;
            }
            line.clear();
            if tail {
                line.extend(simplify(&c.points, tolerance).into_iter().map(at));
            } else {
                let pos = c.levels.iter().position(|(l, _)| *l == level).unwrap_or_else(|| {
                    if c.levels.len() >= LEVELS_KEPT {
                        c.levels.remove(0);
                    }
                    c.levels.push((level, simplify(&c.points, tolerance)));
                    c.levels.len() - 1
                });
                line.extend(c.levels[pos].1.iter().copied().map(at));
            }
            emit(&line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: PxRect = PxRect { x0: 0.0, y0: 0.0, x1: 100.0, y1: 100.0 };

    #[test]
    fn clipping() {
        let (a, b) = clip_segment(Px::new(-100.0, 50.0), Px::new(1e9, 50.0), &R).unwrap();
        assert!(a.x.abs() < 1e-6 && (b.x - 100.0).abs() < 1e-3);
        assert!(clip_segment(Px::new(-10.0, 0.0), Px::new(0.0, -10.1), &R).is_none());
        let mut runs = 0;
        let zigzag = [Px::new(10.0, 10.0), Px::new(10.0, 200.0), Px::new(50.0, 200.0), Px::new(50.0, 10.0)];
        clip_polyline(&zigzag, &R, |p, new| {
            assert!(R.grown(1e-6).contains(p));
            runs += usize::from(new);
        });
        assert_eq!(runs, 2);
        let big = [Px::new(-1e6, -1e6), Px::new(1e6, -1e6), Px::new(1e6, 1e6), Px::new(-1e6, 1e6)];
        let c = clip_polygon(&big, &R);
        assert!(c.len() == 4 && c.iter().all(|p| R.grown(1e-3).contains(*p)));
        assert!(clip_polygon(&[Px::new(200.0, 0.0), Px::new(300.0, 0.0), Px::new(300.0, 9.0)], &R).is_empty());
    }

    #[test]
    fn dashes_continue_round_corners() {
        let mut out = Vec::new();
        let pts = [Px::new(0.0, 0.0), Px::new(10.0, 0.0), Px::new(10.0, 100.0)];
        dash_polyline(&pts, &R, (8.0, 4.0), |a, b| out.push((a, b)));
        assert_eq!(out[0], (Px::new(0.0, 0.0), Px::new(8.0, 0.0)));
        assert!((out[1].0.y - 2.0).abs() < 1e-9 && (out[1].1.y - 10.0).abs() < 1e-9);
        // A very long line costs only what is visible.
        out.clear();
        dash_polyline(&[Px::new(-1e9, 5.0), Px::new(1e9, 5.0)], &R, (8.0, 4.0), |a, b| out.push((a, b)));
        assert!(out.len() < 12 && out.iter().all(|(a, b)| a.distance(*b) <= 8.001));
    }

    #[test]
    fn simplification_stays_within_tolerance() {
        let pts: Vec<_> = (0..1000).map(|i| f64::from(i) / 100.0).map(|x| World { x, y: x.sin() }).collect();
        let s = simplify(&pts, 0.01);
        assert!(s.len() < 60 && s[0] == pts[0] && s.last() == pts.last());
        for p in &pts {
            let p = Px::new(p.x, p.y);
            let d = s
                .windows(2)
                .map(|w| segment_distance(p, Px::new(w[0].x, w[0].y), Px::new(w[1].x, w[1].y)))
                .fold(f64::MAX, f64::min);
            assert!(d <= 0.0101);
        }
        // Identical points.
        assert_eq!(simplify(&[World::default(); 5], 0.0).len(), 2);
    }

    #[test]
    fn trail_is_bounded_and_cheap_to_draw() {
        let mut t = Trail::new(50_000);
        let home = LatLon::new(-35.363, 149.165);
        for i in 0..80_000 {
            let a = f64::from(i) * 0.002;
            t.push(home.offset(a.to_degrees() % 360.0, 300.0 + a * 5.0));
        }
        assert!(t.len() <= 50_000 && t.len() > 49_000);
        assert_eq!(t.push(LatLon::new(f64::NAN, 0.0)), None);
        for zoom in [3.0, 12.0, 15.5, 18.0] {
            let v = Viewport::new(home, zoom, 1920.0, 1080.0);
            let mut n = 0;
            t.project(&v, false, |l| n += l.len());
            t.project(&v, true, |l| n += l.len());
            assert!(n > 0 || zoom > 17.0);
            assert!(n < 15_000, "{n} points at zoom {zoom}");
        }
    }

    #[test]
    fn trail_chunks_connect() {
        let mut t = Trail::new(10_000);
        let start = LatLon::new(0.0, 179.99);
        for i in 0..600 {
            t.push(start.offset(90.0, f64::from(i) * 10.0));
        }
        assert_eq!(t.len(), 600);
        let v = Viewport::new(start, 12.0, 2000.0, 1000.0);
        let mut lines: Vec<Vec<Px>> = Vec::new();
        t.project(&v, false, |l| lines.push(l.to_vec()));
        t.project(&v, true, |l| lines.push(l.to_vec()));
        assert_eq!(lines.len(), 3);
        for w in lines.windows(2) {
            assert!(w[0].last().unwrap().distance(w[1][0]) < 1e-6);
        }
    }
}
