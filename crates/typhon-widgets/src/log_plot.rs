//! Plot of recorded series, up to millions of samples each.

use crate::draw::{Canvas, Font, TextCache};
use crate::legend::Legend;
use crate::live_plot::value_text;
use crate::math;
use crate::paint::Paint;
use crate::palette::alpha;
use crate::plotdata::{clamp_view, pad_range, zoom, LogSeries};
use crate::plotdraw::{self, Area, ReadoutRow};
use crate::Level;
use gtk4::{gdk, glib, gsk, prelude::*, subclass::prelude::*};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// The value axis a series is drawn against.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Axis {
    #[default]
    Left,
    Right,
}

/// A span of the log in one flight mode.
#[derive(Clone, Debug, PartialEq)]
pub struct ModeBand {
    pub start: f64,
    pub end: f64,
    pub label: String,
    /// Bands with the same number share a tint; use the mode number.
    pub color_index: usize,
}

/// A moment in the log.
#[derive(Clone, Debug, PartialEq)]
pub struct EventMarker {
    pub time: f64,
    pub label: String,
    pub level: Level,
}

struct Entry {
    data: LogSeries,
    axis: Axis,
    visible: bool,
}

type TimeCallback = Rc<dyn Fn(Option<f64>)>;
type ViewCallback = Rc<dyn Fn(f64, f64)>;

#[derive(Clone, Copy, Debug)]
enum Drag {
    /// Selecting a span to zoom to, in canvas pixels.
    Select(f32, f32),
    /// Moving the view that was shown when the drag began.
    Pan((f64, f64)),
}

const LANE: f32 = 16.0;

mod imp {
    use super::*;

    type BodyKey = (f32, f32, bool, (f64, f64), u64);

    pub struct LogPlot {
        pub canvas: Paint,
        pub legend: Legend,
        pub(super) series: RefCell<Vec<Entry>>,
        pub bands: RefCell<Vec<ModeBand>>,
        pub markers: RefCell<Vec<EventMarker>>,
        pub view: Cell<Option<(f64, f64)>>,
        pub fixed: Cell<[Option<(f64, f64)>; 2]>,
        pub ranges: Cell<[Option<(f64, f64)>; 2]>,
        pub cursor: Cell<Option<f64>>,
        pub origin: Cell<f64>,
        pub(super) drag: Cell<Option<Drag>>,
        pub pointer_x: Cell<f32>,
        /// Bumped whenever the body must be drawn again.
        pub revision: Cell<u64>,
        pub(super) body: RefCell<Option<(BodyKey, Option<gsk::RenderNode>)>>,
        pub text: TextCache,
        pub(super) on_cursor: RefCell<Vec<TimeCallback>>,
        pub(super) on_view: RefCell<Vec<ViewCallback>>,
    }

    impl Default for LogPlot {
        fn default() -> Self {
            Self {
                canvas: Paint::new((220, 120), (800, 360)),
                legend: Legend::default(),
                series: RefCell::default(),
                bands: RefCell::default(),
                markers: RefCell::default(),
                view: Cell::new(None),
                fixed: Cell::new([None; 2]),
                ranges: Cell::new([None; 2]),
                cursor: Cell::new(None),
                origin: Cell::new(0.0),
                drag: Cell::new(None),
                pointer_x: Cell::new(0.0),
                revision: Cell::new(0),
                body: RefCell::default(),
                text: TextCache::default(),
                on_cursor: RefCell::default(),
                on_view: RefCell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for LogPlot {
        const NAME: &'static str = "TyphonLogPlot";
        type Type = super::LogPlot;
        type ParentType = gtk4::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("plot");
            klass.set_accessible_role(gtk4::AccessibleRole::Group);
        }
    }

    impl ObjectImpl for LogPlot {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.update_property(&[gtk4::accessible::Property::Label("Log plot")]);
            self.legend.root.set_parent(&*obj);
            self.canvas.set_parent(&*obj);
            self.canvas.set_focusable(true);
            self.canvas.add_css_class("plot-canvas");
            self.canvas.set_tooltip_text(None);
            let weak = obj.downgrade();
            self.canvas.set_draw(move |c, w, h| {
                if let Some(o) = weak.upgrade() {
                    o.imp().draw(c, w, h);
                }
            });
            self.add_controllers();
        }

        fn dispose(&self) {
            self.legend.root.unparent();
            self.canvas.unparent();
        }
    }

    impl WidgetImpl for LogPlot {
        fn request_mode(&self) -> gtk4::SizeRequestMode {
            gtk4::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk4::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            self.legend.measure(&self.canvas, orientation, for_size)
        }

        fn size_allocate(&self, width: i32, height: i32, _: i32) {
            self.legend.allocate(&self.canvas, width, height);
        }

        fn system_setting_changed(&self, setting: &gtk4::SystemSetting) {
            self.parent_system_setting_changed(setting);
            self.text.clear();
            self.invalidate();
        }
    }

    impl LogPlot {
        pub fn invalidate(&self) {
            self.revision.set(self.revision.get().wrapping_add(1));
            self.canvas.queue_draw();
        }

        fn has_right(&self) -> bool {
            self.series.borrow().iter().any(|s| s.axis == Axis::Right)
        }

        fn area(&self, w: f32, h: f32) -> Area {
            let left = plotdraw::LEFT;
            let right = if self.has_right() {
                plotdraw::RIGHT
            } else {
                8.0
            };
            let top = if self.bands.borrow().is_empty() {
                1.0
            } else {
                LANE + 1.0
            };
            Area {
                x: left,
                y: top,
                w: w - left - right,
                h: h - top - plotdraw::BOTTOM,
            }
        }

        fn canvas_area(&self) -> Area {
            self.area(self.canvas.width() as f32, self.canvas.height() as f32)
        }

        /// Extent of all series, whether shown or not.
        pub fn bounds(&self) -> Option<(f64, f64)> {
            let (a, b) = self
                .series
                .borrow()
                .iter()
                .filter_map(|s| s.data.span())
                .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))?;
            Some(if b > a { (a, b) } else { (a - 0.5, a + 0.5) })
        }

        pub fn current_view(&self) -> Option<(f64, f64)> {
            self.view.get().or_else(|| self.bounds())
        }

        fn time_at(&self, x: f32) -> Option<f64> {
            let (a, (t0, t1)) = (self.canvas_area(), self.current_view()?);
            (a.w > 1.0).then(|| t0 + ((x - a.x) / a.w).clamp(0.0, 1.0) as f64 * (t1 - t0))
        }

        /// Applies a view from user input and tells listeners.
        fn user_view(&self, view: (f64, f64)) {
            if self.current_view() == Some(view) {
                return;
            }
            self.view.set(Some(view));
            self.canvas.queue_draw();
            let callbacks = self.on_view.borrow().clone();
            for f in callbacks {
                f(view.0, view.1);
            }
        }

        fn user_cursor(&self, t: Option<f64>) {
            if self.cursor.replace(t) == t {
                return;
            }
            self.canvas.queue_draw();
            let callbacks = self.on_cursor.borrow().clone();
            for f in callbacks {
                f(t);
            }
        }

        fn zoom_at(&self, t: f64, factor: f64) {
            if let (Some(v), Some(b)) = (self.current_view(), self.bounds()) {
                self.user_view(zoom(v, t, factor, b));
            }
        }

        fn pan_by(&self, from: (f64, f64), dt: f64) {
            if let Some(b) = self.bounds() {
                self.user_view(clamp_view((from.0 + dt, from.1 + dt), b));
            }
        }

        fn begin_drag(&self, x: f32, pan: bool) {
            self.drag.set(match self.current_view() {
                Some(v) if pan => Some(Drag::Pan(v)),
                Some(_) => Some(Drag::Select(x, x)),
                None => None,
            });
        }

        fn update_drag(&self, start: f32, dx: f32) {
            match self.drag.get() {
                Some(Drag::Select(..)) => {
                    self.drag.set(Some(Drag::Select(start, start + dx)));
                    self.canvas.queue_draw();
                }
                Some(Drag::Pan(from)) => {
                    let w = self.canvas_area().w.max(1.0);
                    self.pan_by(from, -(dx / w) as f64 * (from.1 - from.0));
                }
                None => {}
            }
        }

        fn end_drag(&self) {
            if let Some(Drag::Select(a, b)) = self.drag.take() {
                if (a - b).abs() >= 6.0 {
                    if let (Some(t0), Some(t1), Some(bounds)) = (
                        self.time_at(a.min(b)),
                        self.time_at(a.max(b)),
                        self.bounds(),
                    ) {
                        // Going through zoom applies the smallest span.
                        let v = zoom((t0, t1.max(t0 + 1e-9)), (t0 + t1) / 2.0, 1.0, bounds);
                        self.user_view(v);
                    }
                }
            }
            self.canvas.queue_draw();
        }

        fn add_controllers(&self) {
            let weak = self.obj().downgrade();
            macro_rules! with {
                ($weak:ident, $o:ident => $body:expr) => {
                    if let Some(o) = $weak.upgrade() {
                        let $o = o.imp();
                        $body
                    }
                };
            }

            let motion = gtk4::EventControllerMotion::new();
            {
                let weak = weak.clone();
                motion.connect_motion(move |_, x, _| {
                    with!(weak, s => {
                        s.pointer_x.set(x as f32);
                        s.user_cursor(s.time_at(x as f32));
                    })
                });
            }
            {
                let weak = weak.clone();
                motion.connect_leave(move |_| with!(weak, s => s.user_cursor(None)));
            }
            self.canvas.add_controller(motion);

            for button in [gdk::BUTTON_PRIMARY, gdk::BUTTON_MIDDLE] {
                let drag = gtk4::GestureDrag::builder().button(button).build();
                {
                    let weak = weak.clone();
                    drag.connect_drag_begin(move |g, x, _| {
                        let shift = g
                            .current_event_state()
                            .contains(gdk::ModifierType::SHIFT_MASK);
                        with!(weak, s => {
                            s.canvas.grab_focus();
                            s.begin_drag(x as f32, shift || button == gdk::BUTTON_MIDDLE);
                        })
                    });
                }
                {
                    let weak = weak.clone();
                    drag.connect_drag_update(move |g, dx, _| {
                        let Some((x, _)) = g.start_point() else {
                            return;
                        };
                        with!(weak, s => s.update_drag(x as f32, dx as f32))
                    });
                }
                {
                    let weak = weak.clone();
                    drag.connect_drag_end(move |_, _, _| with!(weak, s => s.end_drag()));
                }
                {
                    let weak = weak.clone();
                    drag.connect_cancel(move |_, _| {
                        with!(weak, s => {
                            s.drag.set(None);
                            s.canvas.queue_draw();
                        })
                    });
                }
                self.canvas.add_controller(drag);
            }

            let click = gtk4::GestureClick::new();
            {
                let weak = weak.clone();
                click.connect_pressed(move |_, n, _, _| {
                    if n == 2 {
                        with!(weak, s => {
                            s.drag.set(None);
                            if let Some(b) = s.bounds() {
                                s.user_view(b);
                            }
                        })
                    }
                });
            }
            self.canvas.add_controller(click);

            let scroll =
                gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::BOTH_AXES);
            {
                let weak = weak.clone();
                scroll.connect_scroll(move |c, dx, dy| {
                    // Touchpads report pixels, wheels report notches.
                    let notch = if c.unit() == gdk::ScrollUnit::Surface {
                        1.0 / 30.0
                    } else {
                        1.0
                    };
                    with!(weak, s => {
                        if dx != 0.0 && dx.abs() > dy.abs() {
                            if let Some(v) = s.current_view() {
                                s.pan_by(v, dx * notch * 0.08 * (v.1 - v.0));
                            }
                        } else if let Some(t) = s.time_at(s.pointer_x.get()) {
                            s.zoom_at(t, 1.2f64.powf((dy * notch).clamp(-5.0, 5.0)));
                        }
                    });
                    glib::Propagation::Stop
                });
            }
            self.canvas.add_controller(scroll);

            let pinch = gtk4::GestureZoom::new();
            let start = Rc::new(Cell::new(None));
            {
                let (weak, start) = (weak.clone(), start.clone());
                pinch.connect_begin(move |_, _| {
                    with!(weak, s => {
                        s.drag.set(None);
                        start.set(s.current_view());
                    })
                });
            }
            {
                let weak = weak.clone();
                pinch.connect_scale_changed(move |g, scale| {
                    with!(weak, s => if let (Some(v), Some(b), true) = (start.get(), s.bounds(), scale > 0.01) {
                        let a = s.canvas_area();
                        let x = g.bounding_box_center().map_or(a.x + a.w / 2.0, |c| c.0 as f32);
                        let t = v.0 + ((x - a.x) / a.w.max(1.0)) as f64 * (v.1 - v.0);
                        s.user_view(zoom(v, t, 1.0 / scale, b));
                    })
                });
            }
            self.canvas.add_controller(pinch);

            let keys = gtk4::EventControllerKey::new();
            keys.connect_key_pressed(move |_, key, _, _| {
                let Some(o) = weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                let s = o.imp();
                let Some(v) = s.current_view() else {
                    return glib::Propagation::Proceed;
                };
                let span = v.1 - v.0;
                let centre = s
                    .cursor
                    .get()
                    .filter(|t| (v.0..=v.1).contains(t))
                    .unwrap_or((v.0 + v.1) / 2.0);
                let nudge = |k: f64| Some((centre + k * span).clamp(v.0, v.1));
                match key {
                    gdk::Key::Left => s.pan_by(v, -span * 0.1),
                    gdk::Key::Right => s.pan_by(v, span * 0.1),
                    gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add => {
                        s.zoom_at(centre, 1.0 / 1.5)
                    }
                    gdk::Key::minus | gdk::Key::KP_Subtract => s.zoom_at(centre, 1.5),
                    gdk::Key::comma => s.user_cursor(nudge(-0.01)),
                    gdk::Key::period => s.user_cursor(nudge(0.01)),
                    gdk::Key::Home | gdk::Key::_0 => {
                        if let Some(b) = s.bounds() {
                            s.user_view(b);
                        }
                    }
                    gdk::Key::Escape if s.drag.get().is_some() => {
                        s.drag.set(None);
                        s.canvas.queue_draw();
                    }
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            });
            self.canvas.add_controller(keys);
        }

        fn draw(&self, c: &Canvas, w: f32, h: f32) {
            let area = self.area(w, h);
            if area.w < 20.0 || area.h < 20.0 {
                return;
            }
            let Some(view) = self.current_view() else {
                c.panel(area.x, area.y, area.w, area.h, c.pal.panel, c.pal.line);
                let (x, y) = (area.x + area.w / 2.0, area.y + area.h / 2.0);
                c.text_fit(
                    Font::sans(13.0),
                    "No series selected",
                    x,
                    y,
                    0.5,
                    0.5,
                    area.w,
                    c.pal.dim,
                );
                return;
            };
            // The body is kept as a render node: moving the cursor then costs a line and a box, not every series.
            let key = (w, h, c.pal.dark, view, self.revision.get());
            let mut body = self.body.borrow_mut();
            if body.as_ref().is_none_or(|b| b.0 != key) {
                let s = gtk4::Snapshot::new();
                self.draw_body(
                    &Canvas {
                        s: &s,
                        cache: &self.text,
                        widget: c.widget,
                        pal: c.pal,
                    },
                    area,
                    view,
                );
                *body = Some((key, s.to_node()));
            }
            if let Some((_, Some(node))) = &*body {
                c.s.append_node(node);
            }
            if let Some(Drag::Select(a, b)) = self.drag.get() {
                let lo = a.min(b).max(area.x);
                let hi = a.max(b).min(area.x + area.w);
                c.fill(lo, area.y, hi - lo, area.h, alpha(c.pal.accent, 0.22));
                c.fill(lo, area.y, 1.0, area.h, c.pal.accent);
                c.fill(hi, area.y, 1.0, area.h, c.pal.accent);
            }
            if let Some(t) = self.cursor.get().filter(|t| *t >= view.0 && *t <= view.1) {
                self.draw_cursor(c, area, view, t);
            }
        }

        fn draw_cursor(&self, c: &Canvas, area: Area, view: (f64, f64), t: f64) {
            let k = area.w as f64 / (view.1 - view.0);
            let x_of = |t: f64| area.x + ((t - view.0) * k) as f32;
            let series = self.series.borrow();
            let rows: Vec<_> = series
                .iter()
                .enumerate()
                .filter(|(_, s)| s.visible)
                .map(|(i, s)| {
                    // Slow series (GPS, battery) are sampled about once a second.
                    let hit = s.data.nearest(t, (6.0 / k).max(1.5));
                    if let (Some((ht, v)), Some(r)) = (hit, self.ranges.get()[s.axis as usize]) {
                        let (x, y) = (x_of(ht), area.y + area.y_of(v, r));
                        if (area.x..=area.x + area.w).contains(&x)
                            && (area.y..=area.y + area.h).contains(&y)
                        {
                            c.disc(x, y, 4.5, c.pal.panel);
                            c.disc(x, y, 3.0, c.pal.series(i).color);
                        }
                    }
                    ReadoutRow {
                        style: c.pal.series(i),
                        name: s.data.name().to_owned(),
                        value: value_text(hit.map(|h| h.1), s.data.unit()),
                    }
                })
                .collect();
            let rel = t - self.origin.get();
            let mut title = plotdraw::fmt_time(rel, 3, rel.abs() >= 120.0);
            if rel.abs() < 120.0 {
                title.push_str(" s");
            }
            if let Some(b) = self
                .bands
                .borrow()
                .iter()
                .find(|b| b.start <= t && t < b.end)
            {
                title.push_str("  ");
                title.push_str(&b.label);
            }
            plotdraw::readout(c, area, x_of(t), &title, &rows);
        }

        fn draw_body(&self, c: &Canvas, area: Area, view: (f64, f64)) {
            let (t0, t1) = view;
            let k = area.w as f64 / (t1 - t0);
            let x_of = |t: f64| area.x + ((t.clamp(t0, t1) - t0) * k) as f32;
            c.fill(area.x, area.y, area.w, area.h, c.pal.panel);

            for b in self
                .bands
                .borrow()
                .iter()
                .filter(|b| b.end > t0 && b.start < t1)
            {
                let (a, z) = (x_of(b.start), x_of(b.end));
                let tint = c.pal.series(b.color_index).color;
                c.fill(a, area.y, z - a, area.h, alpha(tint, 0.09));
                c.fill(a, area.y - LANE, z - a - 1.0, LANE - 1.0, c.pal.raised);
                c.fill(a, area.y - LANE, z - a - 1.0, 3.0, tint);
                c.text_fit(
                    Font::sans(11.0).bold(),
                    &b.label,
                    a + 4.0,
                    area.y - LANE / 2.0 + 1.0,
                    0.0,
                    0.5,
                    z - a - 8.0,
                    c.pal.text,
                );
            }

            let series = self.series.borrow();
            let mut ranges = [None; 2];
            for axis in [Axis::Left, Axis::Right] {
                let i = axis as usize;
                let own = || series.iter().filter(|s| s.visible && s.axis == axis);
                let data = own()
                    .filter_map(|s| s.data.min_max(t0, t1))
                    .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
                    .map(|(a, b)| pad_range(a, b));
                ranges[i] = self.fixed.get()[i]
                    .filter(|_| own().next().is_some())
                    .or(data);
                let mut units = own().map(|s| s.data.unit());
                let first = units.next().unwrap_or("");
                let unit = if units.all(|u| u == first) { first } else { "" };
                if let Some(r) = ranges[i] {
                    // The grid belongs to the left axis, or to the right one when it is alone.
                    let grid = axis == Axis::Left || ranges[0].is_none();
                    plotdraw::value_axis(c, area, r, unit, axis == Axis::Left, grid);
                }
            }
            self.ranges.set(ranges);
            plotdraw::time_axis(c, area, t0, t1, self.origin.get(), "s");

            for (i, s) in series.iter().enumerate().filter(|(_, s)| s.visible) {
                if let Some(r) = ranges[s.axis as usize] {
                    let (style, y_of) = (c.pal.series(i), |v| area.y_of(v, r));
                    // Dashes tell series apart, so dashed ones are always stroked.
                    let dense = if style.dash.is_empty() {
                        s.data.outlines(t0, t1, area.w, 1.5, y_of)
                    } else {
                        None
                    };
                    match dense {
                        Some(outlines) => plotdraw::dense_series(c, area, &outlines, style.color),
                        None => plotdraw::series(
                            c,
                            area,
                            &s.data.runs(t0, t1, area.w, y_of),
                            style,
                            1.5,
                        ),
                    }
                }
            }
            self.draw_markers(c, area, view, x_of);
        }

        fn draw_markers(
            &self,
            c: &Canvas,
            area: Area,
            (t0, t1): (f64, f64),
            x_of: impl Fn(f64) -> f32,
        ) {
            let font = Font::sans(11.0).bold();
            let rows = if area.h > 160.0 { 3 } else { 1 };
            let mut ends = [f32::MIN; 3];
            let mut last_x = f32::MIN;
            let markers = self.markers.borrow();
            for m in markers.iter().filter(|m| m.time >= t0 && m.time <= t1) {
                let x = x_of(m.time);
                if x - last_x < 1.0 {
                    continue;
                }
                last_x = x;
                let ink = c.pal.level(m.level);
                c.fill(x.round(), area.y, 1.0, area.h, ink);
                let text = c.fit(font, &m.label, 180.0);
                let w = c.measure(font, &text).0 + 19.0;
                // Labels sit at the bottom, clear of the readout; one that has no room is left to its line.
                let left = if x + w <= area.x + area.w {
                    x + 1.0
                } else {
                    x - w
                };
                let Some(row) = (0..rows).find(|&r| ends[r] + 2.0 <= left) else {
                    continue;
                };
                if left < area.x {
                    continue;
                }
                ends[row] = left + w;
                let y = area.y + area.h - 18.0 * (row + 1) as f32;
                c.fill(left, y, w, 16.0, alpha(c.pal.panel, 0.92));
                c.level_icon(left + 2.0, y + 3.0, 10.0, m.level, ink, c.pal.panel);
                c.text(font, &text, left + 15.0, y + 8.0, 0.0, 0.5, c.pal.text);
            }
        }
    }
}

glib::wrapper! {
    /// Recorded series with zoom, pan, two value axes, mode bands and event markers.
    ///
    /// Drag selects a span to zoom to; the wheel zooms at the pointer; middle or Shift drag, a sideways scroll and
    /// the arrow keys pan; `+` and `-` zoom; `,` and `.` step the cursor; double click or Home shows everything.
    /// The value axes fit the visible part unless fixed.
    pub struct LogPlot(ObjectSubclass<imp::LogPlot>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl Default for LogPlot {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl LogPlot {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a series and returns its index. The colour follows from the index and never changes.
    pub fn add_series(&self, data: LogSeries, axis: Axis) -> usize {
        let imp = self.imp();
        let index = imp.series.borrow().len();
        let (name, mut note) = (data.name().to_owned(), data.unit().to_owned());
        if axis == Axis::Right {
            note = format!("{note} (right)").trim_start().to_owned();
        }
        imp.series.borrow_mut().push(Entry {
            data,
            axis,
            visible: true,
        });
        let weak = self.downgrade();
        imp.legend.add(index, &name, &note, move |on| {
            if let Some(p) = weak.upgrade() {
                if let Some(s) = p.imp().series.borrow_mut().get_mut(index) {
                    s.visible = on;
                }
                p.imp().invalidate();
            }
        });
        imp.invalidate();
        index
    }

    pub fn clear(&self) {
        let imp = self.imp();
        imp.series.borrow_mut().clear();
        imp.legend.clear();
        imp.bands.borrow_mut().clear();
        imp.markers.borrow_mut().clear();
        imp.view.set(None);
        imp.cursor.set(None);
        imp.invalidate();
    }

    pub fn set_series_visible(&self, index: usize, visible: bool) {
        self.imp().legend.set_active(index, visible);
    }

    pub fn set_bands(&self, mut bands: Vec<ModeBand>) {
        bands.retain(|b| b.start.is_finite() && b.end.is_finite() && b.end > b.start);
        self.imp().bands.replace(bands);
        self.imp().invalidate();
    }

    pub fn set_markers(&self, mut markers: Vec<EventMarker>) {
        markers.retain(|m| m.time.is_finite());
        markers.sort_by(|a, b| a.time.total_cmp(&b.time));
        self.imp().markers.replace(markers);
        self.imp().invalidate();
    }

    /// Time shown as zero on the axis.
    pub fn set_time_origin(&self, t: f64) {
        if t.is_finite() {
            self.imp().origin.set(t);
            self.imp().invalidate();
        }
    }

    /// Fixes a value axis, or lets it follow the visible data again.
    pub fn set_axis_range(&self, axis: Axis, range: Option<(f64, f64)>) {
        let mut fixed = self.imp().fixed.get();
        fixed[axis as usize] = range.filter(|r| r.0.is_finite() && r.1.is_finite() && r.1 > r.0);
        self.imp().fixed.set(fixed);
        self.imp().invalidate();
    }

    /// Visible time span; `None` without data.
    pub fn view(&self) -> Option<(f64, f64)> {
        self.imp().current_view()
    }

    /// Shows `t0..t1`, clamped to the data. Does not call the view callbacks, so plots can be linked both ways.
    pub fn set_view(&self, t0: f64, t1: f64) {
        if !(t0.is_finite() && t1.is_finite() && t1 > t0) {
            return;
        }
        let view = self
            .imp()
            .bounds()
            .map_or((t0, t1), |b| clamp_view((t0, t1), b));
        self.imp().view.set(Some(view));
        self.imp().canvas.queue_draw();
    }

    /// Shows the whole log.
    pub fn reset_view(&self) {
        self.imp().view.set(None);
        self.imp().canvas.queue_draw();
    }

    /// Moves the cursor from outside. Does not call the cursor callbacks.
    pub fn set_cursor(&self, t: Option<f64>) {
        let t = math::finite(t);
        if self.imp().cursor.replace(t) != t {
            self.imp().canvas.queue_draw();
        }
    }

    pub fn cursor(&self) -> Option<f64> {
        self.imp().cursor.get()
    }

    /// Called with the time under the pointer, or `None` when it leaves.
    pub fn connect_cursor_moved(&self, f: impl Fn(Option<f64>) + 'static) {
        self.imp().on_cursor.borrow_mut().push(Rc::new(f));
    }

    /// Called when the user zooms or pans.
    pub fn connect_view_changed(&self, f: impl Fn(f64, f64) + 'static) {
        self.imp().on_view.borrow_mut().push(Rc::new(f));
    }
}
