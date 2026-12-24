//! Real-time plot of several series.

use crate::draw::Canvas;
use crate::legend::Legend;
use crate::math;
use crate::paint::Paint;
use crate::palette::alpha;
use crate::plotdata::{decimate, pad_range, Ring};
use crate::plotdraw::{self, Area, ReadoutRow};
use gtk4::{glib, prelude::*, subclass::prelude::*};
use std::cell::{Cell, RefCell};

/// Handle for a series in a [`LivePlot`], in the order added.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SeriesId(usize);

/// Value axis of a [`LivePlot`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum YRange {
    /// Follows the visible data.
    #[default]
    Auto,
    Fixed {
        min: f64,
        max: f64,
    },
}

struct Series {
    name: String,
    unit: String,
    visible: bool,
    ring: Ring,
    /// Copy taken when paused, so that the picture stays while data keeps arriving.
    frozen: Option<Ring>,
}

impl Series {
    fn data(&self) -> &Ring {
        self.frozen.as_ref().unwrap_or(&self.ring)
    }
}

mod imp {
    use super::*;

    pub struct LivePlot {
        pub canvas: Paint,
        pub legend: Legend,
        pub(super) series: RefCell<Vec<Series>>,
        pub markers: RefCell<Vec<(f64, String)>>,
        pub window: Cell<f64>,
        pub capacity: Cell<usize>,
        pub range: Cell<YRange>,
        pub auto: Cell<Option<(f64, f64)>>,
        pub paused: Cell<bool>,
        pub cursor: Cell<Option<f32>>,
        pub legend_pending: Cell<bool>,
        pub title: RefCell<String>,
    }

    impl Default for LivePlot {
        fn default() -> Self {
            Self {
                canvas: Paint::new((200, 90), (600, 300)),
                legend: Legend::default(),
                series: RefCell::default(),
                markers: RefCell::default(),
                window: Cell::new(10.0),
                capacity: Cell::new(6000),
                range: Cell::default(),
                auto: Cell::new(None),
                paused: Cell::new(false),
                cursor: Cell::new(None),
                legend_pending: Cell::new(false),
                title: RefCell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for LivePlot {
        const NAME: &'static str = "TyphonLivePlot";
        type Type = super::LivePlot;
        type ParentType = gtk4::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("plot");
            klass.set_accessible_role(gtk4::AccessibleRole::Group);
        }
    }

    impl ObjectImpl for LivePlot {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            self.legend.root.set_parent(&*obj);
            self.canvas.set_parent(&*obj);
            let weak = obj.downgrade();
            self.canvas.set_draw(move |c, w, h| {
                if let Some(o) = weak.upgrade() {
                    o.imp().draw(c, w, h);
                }
            });
            let motion = gtk4::EventControllerMotion::new();
            let weak = obj.downgrade();
            let set = move |x: Option<f32>| {
                if let Some(o) = weak.upgrade() {
                    o.imp().cursor.set(x);
                    o.imp().canvas.queue_draw();
                }
            };
            let s = set.clone();
            motion.connect_motion(move |_, x, _| s(Some(x as f32)));
            motion.connect_leave(move |_| set(None));
            self.canvas.add_controller(motion);
        }

        fn dispose(&self) {
            self.legend.root.unparent();
            self.canvas.unparent();
        }
    }

    impl WidgetImpl for LivePlot {
        fn request_mode(&self) -> gtk4::SizeRequestMode {
            gtk4::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk4::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            self.legend.measure(&self.canvas, orientation, for_size)
        }

        fn size_allocate(&self, width: i32, height: i32, _: i32) {
            self.legend.allocate(&self.canvas, width, height);
        }
    }

    impl LivePlot {
        fn draw(&self, c: &Canvas, w: f32, h: f32) {
            let left = plotdraw::LEFT;
            let area = Area {
                x: left,
                y: 1.0,
                w: w - left - 8.0,
                h: h - plotdraw::BOTTOM - 1.0,
            };
            if area.w < 20.0 || area.h < 20.0 {
                return;
            }
            c.fill(area.x, area.y, area.w, area.h, c.pal.panel);
            let series = self.series.borrow();
            let shown = || series.iter().enumerate().filter(|(_, s)| s.visible);
            let window = self.window.get();
            let latest = series
                .iter()
                .filter_map(|s| s.data().last())
                .map(|l| l.0)
                .max_by(f64::total_cmp);
            let t1 = latest.unwrap_or(0.0);
            let t0 = t1 - window;

            let range = match self.range.get() {
                YRange::Fixed { min, max } => (min, max),
                YRange::Auto => {
                    let data = shown()
                        .filter_map(|(_, s)| s.data().min_max(t0, t1))
                        .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)));
                    let r = auto_range(self.auto.get(), data);
                    self.auto.set(Some(r));
                    r
                }
            };
            let mut units = shown().map(|(_, s)| s.unit.as_str());
            let first = units.next().unwrap_or("");
            let unit = if units.all(|u| u == first) { first } else { "" };
            plotdraw::value_axis(c, area, range, unit, true, true);
            plotdraw::time_axis(c, area, t0, t1, t1, "s");

            let k = area.w as f64 / window;
            let x_of = |t: f64| ((t - t0) * k) as f32;
            for (t, _) in self
                .markers
                .borrow()
                .iter()
                .filter(|m| m.0 >= t0 && m.0 <= t1)
            {
                let x = area.x + x_of(*t);
                c.fill(x.round(), area.y, 1.0, area.h, c.pal.accent);
            }
            for (i, s) in shown() {
                let runs = decimate(s.data().window(t0, t1), x_of, |v| area.y_of(v, range));
                plotdraw::series(c, area, &runs, c.pal.series(i), 1.8);
            }
            let note = |x: f32, y: f32, font, text: &str| {
                let text = c.fit(font, text, area.x + area.w - x - 6.0);
                let (w, h) = c.measure(font, &text);
                c.fill(x, y, w + 6.0, h, alpha(c.pal.panel, 0.85));
                c.text(font, &text, x + 3.0, y, 0.0, 0.0, c.pal.text);
            };
            for (t, label) in self
                .markers
                .borrow()
                .iter()
                .filter(|m| m.0 >= t0 && m.0 <= t1)
            {
                note(
                    area.x + x_of(*t) + 1.0,
                    area.y + area.h - 20.0,
                    crate::draw::Font::sans(11.0),
                    label,
                );
            }
            let title = self.title.borrow();
            if !title.is_empty() {
                note(
                    area.x + 3.0,
                    area.y + 3.0,
                    crate::draw::Font::sans(12.0).bold(),
                    &title,
                );
            }
            if latest.is_none() {
                let font = crate::draw::Font::sans(13.0);
                let (x, y) = (area.x + area.w / 2.0, area.y + area.h / 2.0);
                c.text_fit(font, "Waiting for data", x, y, 0.5, 0.5, area.w, c.pal.dim);
                return;
            }
            if let Some(x) = self
                .cursor
                .get()
                .filter(|x| (area.x..=area.x + area.w).contains(x))
            {
                let t = t0 + (x - area.x) as f64 / k;
                // Do not report a value from far away as if it were under the cursor.
                let within = (window / 20.0).max(4.0 / k);
                let rows: Vec<_> = shown()
                    .map(|(i, s)| {
                        let hit = s.data().nearest(t, within);
                        if let Some((ht, v)) = hit {
                            let y = area.y + area.y_of(v, range);
                            if (area.y..=area.y + area.h).contains(&y) {
                                c.disc(area.x + x_of(ht), y, 4.5, c.pal.panel);
                                c.disc(area.x + x_of(ht), y, 3.0, c.pal.series(i).color);
                            }
                        }
                        ReadoutRow {
                            style: c.pal.series(i),
                            name: s.name.clone(),
                            value: value_text(hit.map(|h| h.1), &s.unit),
                        }
                    })
                    .collect();
                plotdraw::readout(
                    c,
                    area,
                    x,
                    &format!("{} s", math::fmt(Some(t - t1), 2)),
                    &rows,
                );
            }
            if self.paused.get() {
                plotdraw::badge(
                    c,
                    area.x + area.w - 4.0,
                    area.y + area.h - 22.0,
                    "PAUSED",
                    c.pal.warn,
                );
            }
        }

        pub fn schedule_legend(&self) {
            if self.paused.get() || self.legend_pending.replace(true) {
                return;
            }
            let weak = self.obj().downgrade();
            glib::timeout_add_local_once(std::time::Duration::from_millis(200), move || {
                let Some(o) = weak.upgrade() else { return };
                let imp = o.imp();
                imp.legend_pending.set(false);
                let texts: Vec<_> = imp
                    .series
                    .borrow()
                    .iter()
                    .map(|s| value_text(s.data().last().and_then(|l| l.1), ""))
                    .collect();
                for (i, t) in texts.iter().enumerate() {
                    imp.legend.set_value(i, t);
                }
            });
        }
    }
}

/// Value with a sensible number of digits and its unit.
pub(crate) fn value_text(v: Option<f64>, unit: &str) -> String {
    let decimals = match v {
        Some(v) if v.abs() >= 1000.0 => 1,
        Some(v) if v.abs() >= 10.0 => 2,
        _ => 3,
    };
    let s = math::fmt(v, decimals);
    if unit.is_empty() || v.is_none() {
        s
    } else {
        format!("{s} {unit}")
    }
}

/// Grows at once to include all data, shrinks only when the data has clearly become smaller, so the axis is calm.
fn auto_range(current: Option<(f64, f64)>, data: Option<(f64, f64)>) -> (f64, f64) {
    let Some((lo, hi)) = data else {
        return current.unwrap_or((-1.0, 1.0));
    };
    let want = pad_range(lo, hi);
    match current {
        Some((a, b)) if a <= lo && b >= hi && (want.1 - want.0) > 0.6 * (b - a) => (a, b),
        _ => want,
    }
}

glib::wrapper! {
    /// Several series against time, scrolling as samples arrive, with a legend of toggles and a cursor readout.
    ///
    /// All series share one value axis. Redraws are coalesced to the frame clock however often you push.
    pub struct LivePlot(ObjectSubclass<imp::LivePlot>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl Default for LivePlot {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl LivePlot {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a series. Its colour follows from its position and never changes.
    pub fn add_series(&self, name: &str, unit: &str) -> SeriesId {
        let imp = self.imp();
        let id = imp.series.borrow().len();
        let ring = Ring::new(imp.capacity.get());
        let frozen = imp.paused.get().then(|| ring.clone());
        let (name, unit) = (name.to_owned(), unit.to_owned());
        imp.series.borrow_mut().push(Series {
            name: name.clone(),
            unit: unit.clone(),
            visible: true,
            ring,
            frozen,
        });
        let weak = self.downgrade();
        imp.legend.add(id, &name, &unit, move |on| {
            if let Some(p) = weak.upgrade() {
                if let Some(s) = p.imp().series.borrow_mut().get_mut(id) {
                    s.visible = on;
                }
                p.imp().auto.set(None);
                p.imp().canvas.queue_draw();
            }
        });
        SeriesId(id)
    }

    /// Appends a sample at `t` seconds on any steady clock shared by all series. `None` breaks the line.
    pub fn push(&self, id: SeriesId, t: f64, value: Option<f64>) {
        let imp = self.imp();
        if let Some(s) = imp.series.borrow_mut().get_mut(id.0) {
            s.ring.push(t, value);
        }
        if !imp.paused.get() && self.is_mapped() {
            imp.canvas.queue_draw();
            imp.schedule_legend();
        }
    }

    /// Marks a moment, such as a step input or a parameter write.
    pub fn add_marker(&self, t: f64, label: &str) {
        let mut m = self.imp().markers.borrow_mut();
        if m.len() >= 200 {
            m.remove(0);
        }
        m.push((t, label.to_owned()));
        self.imp().canvas.queue_draw();
    }

    /// Seconds of history shown (0.1 to 3600). History beyond the capacity is not kept.
    pub fn set_time_window(&self, seconds: f64) {
        if seconds.is_finite() {
            self.imp().window.set(seconds.clamp(0.1, 3600.0));
            self.imp().auto.set(None);
            self.imp().canvas.queue_draw();
        }
    }

    pub fn time_window(&self) -> f64 {
        self.imp().window.get()
    }

    /// Samples kept per series; default 6000, which is two minutes at 50 Hz.
    pub fn set_capacity(&self, samples: usize) {
        self.imp().capacity.set(samples);
        for s in self.imp().series.borrow_mut().iter_mut() {
            s.ring.set_capacity(samples);
        }
    }

    /// Ignores a fixed range that is empty or not finite.
    pub fn set_range(&self, range: YRange) {
        if let YRange::Fixed { min, max } = range {
            if !(min.is_finite() && max.is_finite() && max > min) {
                return;
            }
        }
        self.imp().range.set(range);
        self.imp().auto.set(None);
        self.imp().canvas.queue_draw();
    }

    /// Freezes the picture. Samples keep being recorded and appear when resumed.
    pub fn set_paused(&self, paused: bool) {
        let imp = self.imp();
        if imp.paused.replace(paused) == paused {
            return;
        }
        for s in imp.series.borrow_mut().iter_mut() {
            s.frozen = paused.then(|| s.ring.clone());
        }
        imp.canvas.queue_draw();
        imp.schedule_legend();
    }

    pub fn is_paused(&self) -> bool {
        self.imp().paused.get()
    }

    /// Same as clicking the legend entry.
    pub fn set_series_visible(&self, id: SeriesId, visible: bool) {
        self.imp().legend.set_active(id.0, visible);
    }

    pub fn set_title(&self, title: &str) {
        self.imp().title.replace(title.to_owned());
        self.update_property(&[gtk4::accessible::Property::Label(title)]);
        self.imp().canvas.queue_draw();
    }

    /// Forgets all samples and markers but keeps the series.
    pub fn clear(&self) {
        let imp = self.imp();
        for s in imp.series.borrow_mut().iter_mut() {
            s.ring.clear();
            if let Some(f) = &mut s.frozen {
                f.clear();
            }
        }
        imp.markers.borrow_mut().clear();
        imp.auto.set(None);
        imp.canvas.queue_draw();
    }

    /// Removes every series. Existing [`SeriesId`]s become invalid.
    pub fn remove_all_series(&self) {
        self.clear();
        self.imp().series.borrow_mut().clear();
        self.imp().legend.clear();
    }

    /// Places the cursor at a horizontal pixel of the canvas, as the pointer would. For demos and screenshots.
    #[doc(hidden)]
    pub fn set_cursor_px(&self, x: Option<f32>) {
        self.imp().cursor.set(x);
        self.imp().canvas.queue_draw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_range_grows_at_once_and_shrinks_reluctantly() {
        let r = auto_range(None, Some((0.0, 10.0)));
        assert_eq!(auto_range(Some(r), Some((1.0, 9.0))), r);
        assert!(auto_range(Some(r), Some((0.0, 20.0))).1 > 20.0);
        assert!(auto_range(Some(r), Some((4.0, 5.0))).1 < 6.0);
        assert_eq!(auto_range(Some(r), None), r);
        assert_eq!(auto_range(None, None), (-1.0, 1.0));
    }

    #[test]
    fn value_digits() {
        assert_eq!(value_text(Some(1.23456), "m"), "1.235 m");
        assert_eq!(value_text(Some(1234.56), ""), "1234.6");
        assert_eq!(value_text(None, "m"), math::DASH);
    }
}
