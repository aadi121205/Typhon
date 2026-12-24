//! Coverage of the sphere during compass calibration.

use crate::draw::{pt, rect, Canvas, Font, TextCache};
use crate::math::{fmt, DASH};
use crate::{Level, Palette};
use gtk4::{glib, gsk, prelude::*, subclass::prelude::*};
use std::cell::{Cell, RefCell};
use std::sync::OnceLock;

/// Sections in ArduPilot's geodesic grid, one per bit of `MAG_CAL_PROGRESS.completion_mask`.
pub const SECTIONS: usize = 80;
/// Bytes in a completion mask.
pub const MASK_BYTES: usize = SECTIONS / 8;
const MAX_SAMPLES: usize = 2000;

type V3 = [f32; 3];
type Tri = [V3; 3];

fn unit(v: V3) -> Option<V3> {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (n.is_finite() && n > 1e-12).then(|| v.map(|x| x / n))
}

fn mid(a: V3, b: V3) -> V3 {
    [
        (a[0] + b[0]) / 2.0,
        (a[1] + b[1]) / 2.0,
        (a[2] + b[2]) / 2.0,
    ]
}

/// The triangles in the order documented in ArduPilot's AP_GeodesicGrid.h, in the body frame.
fn sections() -> &'static [Tri] {
    static GRID: OnceLock<Vec<Tri>> = OnceLock::new();
    GRID.get_or_init(|| {
        const G: f32 = 1.618_034;
        let half: [Tri; 10] = [
            [[-G, 1., 0.], [-1., 0., -G], [-G, -1., 0.]],
            [[-1., 0., -G], [-G, -1., 0.], [0., -G, -1.]],
            [[-G, -1., 0.], [0., -G, -1.], [0., -G, 1.]],
            [[-1., 0., -G], [0., -G, -1.], [1., 0., -G]],
            [[0., -G, -1.], [0., -G, 1.], [G, -1., 0.]],
            [[0., -G, -1.], [1., 0., -G], [G, -1., 0.]],
            [[G, -1., 0.], [1., 0., -G], [G, 1., 0.]],
            [[1., 0., -G], [G, 1., 0.], [0., G, -1.]],
            [[1., 0., -G], [0., G, -1.], [-1., 0., -G]],
            [[0., G, -1.], [-G, 1., 0.], [-1., 0., -G]],
        ];
        let all = half
            .into_iter()
            .chain(half.map(|t| t.map(|v| v.map(|x| -x))));
        all.flat_map(|[a, b, c]| {
            let (ma, mb, mc) = (mid(a, b), mid(b, c), mid(c, a));
            [[ma, mb, mc], [a, ma, mc], [ma, b, mb], [mc, mb, c]]
        })
        .map(|t| t.map(|v| unit(v).unwrap_or(v)))
        .collect()
    })
}

fn is_set(mask: &[u8; MASK_BYTES], section: usize) -> bool {
    mask.get(section / 8)
        .is_some_and(|b| b & (1 << (section % 8)) != 0)
}

/// Section of the grid that a direction falls in.
fn section_of(v: V3) -> Option<usize> {
    let v = unit(v)?;
    let cross = |a: V3, b: V3| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let dot = |a: V3, b: V3| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    sections().iter().position(|[a, b, c]| {
        let winding = dot(cross(*a, *b), *c).signum();
        let inside = |p, q| dot(cross(p, q), v) * winding >= -1e-5;
        inside(*a, *b) && inside(*b, *c) && inside(*c, *a) && dot(v, *a) > 0.0
    })
}

/// Equal-area projection of a direction on the upper (`up`) or lower half, on a unit disc. Forward is up on the page;
/// the lower half is drawn as seen from above, through the vehicle, so right stays right.
fn project(v: V3, up: bool) -> (f32, f32) {
    let z = if up { -v[2] } else { v[2] };
    // Lambert azimuthal, scaled so that the horizon has radius 1.
    let k = (1.0 / (1.0 + z).max(0.05)).sqrt();
    (v[1] * k, -v[0] * k)
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct CompassFit {
        pub mask: Cell<Option<[u8; MASK_BYTES]>>,
        pub samples: RefCell<Vec<V3>>,
        pub direction: Cell<Option<V3>>,
        pub progress: Cell<Option<f64>>,
        pub title: RefCell<String>,
        pub outcome: RefCell<Option<(Level, String)>>,
        pub cache: TextCache,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for CompassFit {
        const NAME: &'static str = "TyphonCompassFit";
        type Type = super::CompassFit;
        type ParentType = gtk4::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("compassfit");
            klass.set_accessible_role(gtk4::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for CompassFit {
        fn constructed(&self) {
            self.parent_constructed();
            self.describe();
        }
    }

    impl WidgetImpl for CompassFit {
        fn measure(&self, orientation: gtk4::Orientation, _: i32) -> (i32, i32, i32, i32) {
            if orientation == gtk4::Orientation::Horizontal {
                (180, 420, -1, -1)
            } else {
                (130, 260, -1, -1)
            }
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let obj = self.obj();
            let (w, h) = (obj.width() as f32, obj.height() as f32);
            let c = Canvas {
                s: snapshot,
                cache: &self.cache,
                widget: obj.upcast_ref(),
                pal: Palette::current(),
            };
            self.draw(&c, w, h);
        }

        fn system_setting_changed(&self, setting: &gtk4::SystemSetting) {
            self.parent_system_setting_changed(setting);
            self.cache.clear();
            self.obj().queue_draw();
        }
    }

    impl CompassFit {
        fn covered(&self) -> Option<usize> {
            self.mask
                .get()
                .map(|m| (0..SECTIONS).filter(|i| is_set(&m, *i)).count())
        }

        fn caption(&self) -> String {
            let covered = self.covered().map_or(DASH.into(), |n| n.to_string());
            format!(
                "{}%  {covered} of {SECTIONS} directions",
                fmt(self.progress.get(), 0)
            )
        }

        pub fn describe(&self) {
            let mut text = format!(
                "{} compass coverage: {}",
                self.title.borrow(),
                self.caption()
            );
            if let Some((level, note)) = &*self.outcome.borrow() {
                text.push_str(&format!(", {}: {note}", level.describe()));
            }
            self.obj()
                .update_property(&[gtk4::accessible::Property::Label(text.trim_start())]);
        }

        fn draw(&self, c: &Canvas, w: f32, h: f32) {
            let p = &c.pal;
            let title = self.title.borrow();
            let top = if title.is_empty() { 0.0 } else { 20.0 };
            if top > 0.0 {
                c.text_fit(
                    Font::sans(13.0).bold(),
                    &title,
                    w / 2.0,
                    9.0,
                    0.5,
                    0.5,
                    w,
                    p.text,
                );
            }
            let outcome = self.outcome.borrow();
            let foot = if outcome.is_some() { 38.0 } else { 20.0 };
            let label = 16.0;
            let wide = w >= (h - top - foot);
            let (cell_w, cell_h) = if wide {
                (w / 2.0, h - top - foot)
            } else {
                (w, (h - top - foot) / 2.0)
            };
            let r = ((cell_w - 12.0).min(cell_h - label - 6.0) / 2.0).max(8.0);
            for (i, up) in [true, false].into_iter().enumerate() {
                let k = i as f32;
                let (cx, cy) = if wide {
                    ((k + 0.5) * cell_w, top + (cell_h - label) / 2.0)
                } else {
                    (cell_w / 2.0, top + k * cell_h + (cell_h - label) / 2.0)
                };
                self.disc(c, cx, cy, r, up);
                let name = if up { "Upper half" } else { "Lower half" };
                c.text_fit(
                    Font::sans(11.0),
                    name,
                    cx,
                    cy + r + 10.0,
                    0.5,
                    0.5,
                    cell_w,
                    p.dim,
                );
            }
            let y = h - foot + 9.0;
            c.text_fit(
                Font::mono(12.0),
                &self.caption(),
                w / 2.0,
                y,
                0.5,
                0.5,
                w,
                p.text,
            );
            if let Some((level, note)) = &*outcome {
                let font = Font::sans(12.0).bold();
                let note = c.fit(font, note, w - 18.0);
                let tw = c.measure(font, &note).0 + 16.0;
                c.level_icon(
                    (w - tw) / 2.0,
                    y + 12.0,
                    12.0,
                    *level,
                    p.level(*level),
                    p.panel,
                );
                c.text(
                    font,
                    &note,
                    (w - tw) / 2.0 + 16.0,
                    y + 18.0,
                    0.0,
                    0.5,
                    p.text,
                );
            }
        }

        fn disc(&self, c: &Canvas, cx: f32, cy: f32, r: f32, up: bool) {
            let p = &c.pal;
            let bounds = gsk::RoundedRect::from_rect(rect(cx - r, cy - r, 2.0 * r, 2.0 * r), r);
            c.s.push_rounded_clip(&bounds);
            c.fill(cx - r, cy - r, 2.0 * r, 2.0 * r, p.raised);
            c.s.save();
            c.s.translate(&pt(cx, cy));
            let near = |v: &V3| if up { v[2] <= 0.0 } else { v[2] >= 0.0 };
            let mask = self.mask.get();
            let done = gsk::PathBuilder::new();
            let todo = gsk::PathBuilder::new();
            for (i, t) in sections().iter().enumerate() {
                if !t.iter().any(near) {
                    continue;
                }
                let b = if mask.is_some_and(|m| is_set(&m, i)) {
                    &done
                } else {
                    &todo
                };
                let [a, q, z] = t.map(|v| project(v, up)).map(|(x, y)| (x * r, y * r));
                b.move_to(a.0, a.1);
                b.line_to(q.0, q.1);
                b.line_to(z.0, z.1);
                b.close();
            }
            // Covered sections are solid and closed up; missing ones stay an open mesh.
            let line = gsk::Stroke::new(1.0);
            c.s.append_stroke(&todo.to_path(), &line, &p.dim);
            let done = done.to_path();
            c.s.append_fill(&done, gsk::FillRule::Winding, &p.ok);
            c.s.append_stroke(&done, &line, &p.ok);

            let dots = gsk::PathBuilder::new();
            for v in self.samples.borrow().iter().filter(|v| near(v)) {
                let (x, y) = project(*v, up);
                dots.add_circle(&pt(x * r, y * r), 1.8);
            }
            c.s.append_fill(&dots.to_path(), gsk::FillRule::Winding, &p.text);
            if let Some(v) = self.direction.get().filter(near) {
                let (x, y) = project(v, up);
                let (x, y, s) = (x * r, y * r, (r * 0.09).clamp(5.0, 9.0));
                c.disc(x, y, s + 2.0, Palette::LIGHT.text);
                c.disc(x, y, s, p.path);
            }
            c.s.restore();
            c.s.pop();
            c.ring(cx, cy, r - 0.5, 1.5, p.dim);
            // The nose of the vehicle.
            c.polygon(
                &[
                    (cx, cy - r - 1.0),
                    (cx - 5.0, cy - r + 8.0),
                    (cx + 5.0, cy - r + 8.0),
                ],
                p.text,
            );
        }
    }
}

glib::wrapper! {
    /// Which directions of the field have been sampled, as two half spheres seen from above with the nose at the top.
    /// Covered sections are filled, missing ones are an open mesh, and the yellow dot is where the field points now.
    pub struct CompassFit(ObjectSubclass<imp::CompassFit>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl Default for CompassFit {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl CompassFit {
    pub fn new() -> Self {
        Self::default()
    }

    /// Name of the compass being calibrated.
    pub fn set_title(&self, title: &str) {
        self.imp().title.replace(title.to_owned());
        self.changed();
    }

    /// The `completion_mask` of `MAG_CAL_PROGRESS`.
    pub fn set_completion_mask(&self, mask: Option<[u8; MASK_BYTES]>) {
        if self.imp().mask.replace(mask) != mask {
            self.changed();
        }
    }

    /// Percent complete.
    pub fn set_progress(&self, percent: Option<f64>) {
        let percent = crate::math::quantise(percent, 1.0).map(|p| p.clamp(0.0, 100.0));
        if self.imp().progress.replace(percent) != percent {
            self.changed();
        }
    }

    /// Present direction of the field in the body frame (forward, right, down).
    pub fn set_direction(&self, v: Option<[f32; 3]>) {
        let v = v.and_then(unit);
        if self.imp().direction.replace(v) != v {
            self.queue_draw();
        }
    }

    /// Sample directions in the body frame, relative to the centre of the fitted sphere. Keeps the latest 2000.
    pub fn set_samples(&self, samples: &[[f32; 3]]) {
        let tail = &samples[samples.len().saturating_sub(MAX_SAMPLES)..];
        self.imp()
            .samples
            .replace(tail.iter().copied().filter_map(unit).collect());
        self.queue_draw();
    }

    pub fn add_sample(&self, v: [f32; 3]) {
        let Some(v) = unit(v) else { return };
        let mut s = self.imp().samples.borrow_mut();
        if s.len() >= MAX_SAMPLES {
            s.remove(0);
        }
        s.push(v);
        self.queue_draw();
    }

    /// Result of the calibration, shown underneath.
    pub fn set_outcome(&self, outcome: Option<(Level, &str)>) {
        self.imp()
            .outcome
            .replace(outcome.map(|(l, t)| (l, t.to_owned())));
        self.changed();
    }

    /// Bit of the completion mask that a body-frame direction belongs to.
    pub fn section_of(v: [f32; 3]) -> Option<usize> {
        section_of(v)
    }

    fn changed(&self) {
        self.imp().describe();
        self.queue_draw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_covers_the_sphere_once() {
        assert_eq!(sections().len(), SECTIONS);
        for (i, t) in sections().iter().enumerate() {
            let centre = [0, 1, 2].map(|k| t[0][k] + t[1][k] + t[2][k]);
            assert_eq!(section_of(centre), Some(i));
            // The opposite section is 40 further on.
            assert_eq!(section_of(centre.map(|x| -x)), Some((i + 40) % 80));
        }
        for i in 0..2000 {
            let (a, b) = (i as f32 * 2.399_963, i as f32 / 1000.0 - 1.0);
            let r = (1.0 - b * b).max(0.0).sqrt();
            assert!(section_of([r * a.cos(), r * a.sin(), b]).is_some());
        }
        assert_eq!(section_of([0.0; 3]), None);
        assert_eq!(section_of([f32::NAN; 3]), None);
    }

    #[test]
    fn mask_bits_follow_ardupilot_order() {
        let mut m = [0u8; MASK_BYTES];
        m[1] = 0b10;
        assert!(is_set(&m, 9));
        assert!(!is_set(&m, 8));
        assert!(!is_set(&m, 800));
    }

    #[test]
    fn projection_puts_the_horizon_on_the_rim() {
        for up in [true, false] {
            let (x, y) = project([1.0, 0.0, 0.0], up);
            assert!(x.abs() < 1e-6 && (y + 1.0).abs() < 1e-6);
        }
        assert_eq!(project([0.0, 0.0, -1.0], true), (0.0, 0.0));
    }
}
