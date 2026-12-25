//! Obstacles around the vehicle, seen from above with the nose up.

use crate::draw::{Canvas, Font};
use crate::paint::Paint;
use crate::palette::alpha;
use gtk4::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

/// Nearer than this is drawn as a warning, and as danger below [`NEAR_M`].
const CLOSE_M: f32 = 8.0;
const NEAR_M: f32 = 3.0;

/// Something seen in one direction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RadarPoint {
    /// Degrees clockwise from the nose.
    pub bearing_deg: f32,
    /// Width of the arc that the reading covers.
    pub width_deg: f32,
    pub distance_m: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RadarData {
    pub points: Vec<RadarPoint>,
    /// Distance at the edge of the picture; the sensor's range or a little beyond the furthest reading.
    pub range_m: f32,
    /// Clearance above.
    pub up_m: Option<f32>,
}

impl RadarData {
    pub fn nearest(&self) -> Option<RadarPoint> {
        self.points.iter().copied().filter(|p| p.distance_m.is_finite()).min_by(|a, b| a.distance_m.total_cmp(&b.distance_m))
    }
    /// An edge distance that keeps what is there readable.
    pub fn fit_range(points: &[RadarPoint], sensor_max: f32) -> f32 {
        let far = points.iter().map(|p| p.distance_m).fold(0.0, f32::max);
        let want = (far * 1.2).min(if sensor_max > 0.0 { sensor_max } else { far * 1.2 });
        [5.0, 10.0, 20.0, 40.0, 80.0, 160.0].into_iter().find(|r| *r >= want).unwrap_or(320.0)
    }
}

/// The radar widget. It draws only when its data changes.
pub struct Radar {
    paint: Paint,
    data: Rc<RefCell<RadarData>>,
}

impl Default for Radar {
    fn default() -> Self {
        Self::new()
    }
}

impl Radar {
    pub fn new() -> Self {
        let paint = Paint::new((120, 132), (150, 164));
        let data: Rc<RefCell<RadarData>> = Default::default();
        let d = data.clone();
        paint.set_draw(move |c, w, h| draw(c, w, h, &d.borrow()));
        paint.set_accessible_role(gtk4::AccessibleRole::Img);
        Self { paint, data }
    }
    pub fn widget(&self) -> &gtk4::Widget {
        self.paint.upcast_ref()
    }
    pub fn set_data(&self, d: RadarData) {
        if *self.data.borrow() == d {
            return;
        }
        let text = d.nearest().map(|p| format!("Obstacle radar: nearest {:.1} metres at {:.0} degrees", p.distance_m, p.bearing_deg)).unwrap_or_else(|| "Obstacle radar: nothing in range".into());
        self.paint.update_property(&[gtk4::accessible::Property::Label(&text)]);
        *self.data.borrow_mut() = d;
        self.paint.queue_draw();
    }
}

fn arc(cx: f32, cy: f32, r: f32, from: f32, to: f32) -> Vec<(f32, f32)> {
    let n = ((to - from) / 6.0).ceil().max(1.0) as usize;
    (0..=n).map(|i| {
        let a = (from + (to - from) * i as f32 / n as f32).to_radians();
        (cx + r * a.sin(), cy - r * a.cos())
    }).collect()
}

fn draw(c: &Canvas, w: f32, h: f32, d: &RadarData) {
    let p = c.pal;
    c.panel(0.0, 0.0, w, h, alpha(p.panel, 0.92), p.line);
    let foot = 18.0;
    let (cx, cy) = (w / 2.0, (h - foot) / 2.0 + 2.0);
    let r = (w.min(h - foot) / 2.0 - 6.0).max(10.0);
    let range = d.range_m.max(1.0);
    for k in [0.5, 1.0] {
        c.ring(cx, cy, r * k, 1.0, p.line);
    }
    let small = Font::mono(10.0);
    c.text(small, &format!("{range:.0} m"), cx + r * 0.71, cy + r * 0.71, 0.5, 0.0, p.dim);
    // The vehicle, pointing up.
    c.polygon(&[(cx, cy - 7.0), (cx + 5.0, cy + 6.0), (cx, cy + 3.0), (cx - 5.0, cy + 6.0)], p.text);
    for q in &d.points {
        let k = (q.distance_m / range).clamp(0.0, 1.0);
        let colour = if q.distance_m < NEAR_M { p.danger } else if q.distance_m < CLOSE_M { p.warn } else { p.accent };
        let half = (q.width_deg / 2.0).clamp(1.5, 30.0);
        let line = arc(cx, cy, (r * k).max(9.0), q.bearing_deg - half, q.bearing_deg + half);
        c.stroke(&line, false, 4.0, colour);
    }
    let up = d.up_m.map(|u| format!("  up {u:.1}")).unwrap_or_default();
    let (text, colour) = match d.nearest() {
        Some(n) => (format!("{:.1} m{up}", n.distance_m), if n.distance_m < NEAR_M { p.danger } else if n.distance_m < CLOSE_M { p.warn } else { p.text }),
        None => (format!("clear{up}"), p.dim),
    };
    c.text_fit(Font::mono(13.0), &text, cx, h - foot / 2.0 - 2.0, 0.5, 0.5, w - 6.0, colour);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nearest_and_range() {
        let at = |d| RadarPoint { bearing_deg: 0.0, width_deg: 45.0, distance_m: d };
        let v = RadarData { points: vec![at(12.0), at(f32::NAN), at(4.0)], ..Default::default() };
        assert_eq!(v.nearest().unwrap().distance_m, 4.0);
        assert_eq!(RadarData::fit_range(&[at(12.0)], 200.0), 20.0);
        assert_eq!(RadarData::fit_range(&[at(150.0)], 200.0), 320.0);
        assert_eq!(RadarData::fit_range(&[], 0.0), 5.0);
        assert_eq!(RadarData::fit_range(&[at(9.0)], 10.0), 10.0);
    }
}
