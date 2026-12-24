//! Stacked plots with one time axis, their signals and statistics of the visible span.
use crate::common::sig;
use crate::logdata::{pick_axis, Open, Preset, Signal};
use crate::table::{styled, Select, Table, Text};
use gtk::prelude::*;
use gtk4 as gtk;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use typhon_ui::{ui, Ctx};
use typhon_widgets::{Axis, LogPlot};

struct Pane { frame: gtk::Overlay, plot: LogPlot, hint: gtk::Label, close: gtk::Button, signals: RefCell<Vec<(Arc<Signal>, Axis)>> }
type TimeFn = Box<dyn Fn(Option<f64>)>;
pub struct PlotView { ctx: Rc<Ctx>, pub root: gtk::Box, stack: gtk::Box, panes: RefCell<Vec<Rc<Pane>>>, active: Cell<usize>, pub stats: Table, open: RefCell<Option<Rc<Open>>>, view: Cell<Option<(f64, f64)>>, cursor: Cell<Option<f64>>, events: Cell<bool>, on_cursor: RefCell<Vec<TimeFn>>, on_signals: RefCell<Vec<Box<dyn Fn()>>> }
pub const MAX_PANES: usize = 6;

impl PlotView {
    pub fn new(ctx: &Rc<Ctx>) -> Rc<Self> {
        let stats = Table::new(Select::None); stats.root.set_vexpand(false); stats.root.set_visible(false); let stack = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).homogeneous(true).vexpand(true).hexpand(true).build();
        let v = Rc::new(Self { ctx: ctx.clone(), root: ui::vbox(0), stack, panes: Default::default(), active: Cell::new(0), stats, open: Default::default(), view: Cell::new(None), cursor: Cell::new(None), events: Cell::new(true), on_cursor: Default::default(), on_signals: Default::default() });
        v.root.append(&gtk::ScrolledWindow::builder().child(&v.stack).hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).build()); v.root.append(&v.stats.root); v.columns(); v.add_pane(); v
    }
    fn at(&self, row: usize) -> Option<(usize, usize, Arc<Signal>, Axis)> { let mut n = row; for (p, x) in self.panes.borrow().iter().enumerate() { let s = x.signals.borrow(); if let Some((g, a)) = s.get(n) { return Some((p, n, g.clone(), *a)); } n -= s.len(); } None }
    fn columns(self: &Rc<Self>) {
        let t = &self.stats; let cell = |f: fn(&Self, &Signal) -> String| { let w = Rc::downgrade(self); move |i: usize| -> Text { w.upgrade().and_then(|v| v.at(i).map(|s| styled(f(&v, &s.2), "mono"))).unwrap_or_default() } };
        let w = Rc::downgrade(self); t.text("Plot", 40, false, move |i| w.upgrade().and_then(|v| v.at(i)).map(|s| styled((s.0 + 1).to_string(), "dim")).unwrap_or_default());
        t.text("Signal", -120, false, cell(|_, s| if s.unit.is_empty() { s.expr.clone() } else { format!("{}  ({})", s.expr, s.unit) }));
        fn span(v: &PlotView) -> (f64, f64) { v.view.get().unwrap_or((f64::MIN, f64::MAX)) }
        t.text("At cursor", 92, true, cell(|v, s| v.cursor.get().and_then(|t| s.series.nearest(t, 2.0)).map(|x| sig(x.1)).unwrap_or_else(|| "–".into())));
        t.text("Min", 84, true, cell(|v, s| { let (a, b) = span(v); s.series.min_max(a, b).map(|m| sig(m.0)).unwrap_or_else(|| "–".into()) })); t.text("Max", 84, true, cell(|v, s| { let (a, b) = span(v); s.series.min_max(a, b).map(|m| sig(m.1)).unwrap_or_else(|| "–".into()) }));
        t.text("Mean", 84, true, cell(|v, s| { let (a, b) = span(v); s.sums.over(a, b).map(|m| sig(m.mean)).unwrap_or_else(|| "–".into()) })); t.text("Std dev", 84, true, cell(|v, s| { let (a, b) = span(v); s.sums.over(a, b).map(|m| sig(m.std)).unwrap_or_else(|| "–".into()) })); t.text("Samples", 76, true, cell(|v, s| { let (a, b) = span(v); s.sums.over(a, b).map(|m| m.n.to_string()).unwrap_or_else(|| "0".into()) }));
        { let (a, b) = (Rc::downgrade(self), Rc::downgrade(self)); t.custom("Axis", 66, move |r| { let b = gtk::Button::builder().label("Left").tooltip_text("Move to the other value axis").css_classes(["flat"]).build(); let (a, r) = (a.clone(), r.clone()); b.connect_clicked(move |_| if let (Some(v), Some(i)) = (a.upgrade(), r.get()) { v.flip_axis(i) }); b.upcast() }, move |i, w| if let (Some(v), Some(b)) = (b.upgrade(), w.downcast_ref::<gtk::Button>()) { if let Some(s) = v.at(i) { b.set_label(if s.3 == Axis::Right { "Right" } else { "Left" }); } }); }
        { let a = Rc::downgrade(self); t.custom("", 40, move |r| { let (a, r) = (a.clone(), r.clone()); let b = ui::icon_button("window-close-symbolic", "Remove this signal", move |_| if let (Some(v), Some(i)) = (a.upgrade(), r.get()) { v.remove(i) }); b.add_css_class("flat"); b.upcast() }, |_, _| {}); }
    }
    pub fn add_pane(self: &Rc<Self>) {
        if self.panes.borrow().len() >= MAX_PANES { return self.ctx.toast("Six plots is the most that fits"); }
        let plot = LogPlot::new(); plot.set_vexpand(true); plot.set_hexpand(true); let hint = ui::label("Pick a signal on the left, choose a preset, or type an expression", &["dim"]); hint.set_halign(gtk::Align::Center); hint.set_valign(gtk::Align::Center); let close = ui::icon_button("window-close-symbolic", "Remove this plot", |_| {}); close.set_halign(gtk::Align::End); close.set_valign(gtk::Align::Start); close.add_css_class("flat");
        let frame = gtk::Overlay::builder().child(&plot).build(); frame.add_overlay(&hint); frame.add_overlay(&close); let p = Rc::new(Pane { frame, plot, hint, close, signals: Default::default() });
        let (w, q) = (Rc::downgrade(self), Rc::downgrade(&p)); let me = move || -> Option<(Rc<Self>, Rc<Pane>)> { Some((w.upgrade()?, q.upgrade()?)) };
        { let me = me.clone(); p.close.connect_clicked(move |_| if let Some((v, p)) = me() { v.remove_pane(&p) }); }
        { let me = me.clone(); let g = gtk::GestureClick::new(); g.set_propagation_phase(gtk::PropagationPhase::Capture); g.connect_pressed(move |_, _, _, _| if let Some((v, p)) = me() { let i = v.panes.borrow().iter().position(|x| Rc::ptr_eq(x, &p)); if let Some(i) = i { v.active.set(i); v.show_active(); } }); p.frame.add_controller(g); }
        { let me = me.clone(); p.plot.connect_view_changed(move |a, b| if let Some((v, p)) = me() { v.view.set(Some((a, b))); for x in v.panes.borrow().iter() { if !Rc::ptr_eq(x, &p) { x.plot.set_view(a, b); } } v.stats.refresh(); }); }
        p.plot.connect_cursor_moved(move |t| if let Some((v, p)) = me() { v.cursor.set(t); for x in v.panes.borrow().iter() { if !Rc::ptr_eq(x, &p) { x.plot.set_cursor(t); } } v.stats.refresh(); for f in v.on_cursor.borrow().iter() { f(t); } });
        self.stack.append(&p.frame); self.panes.borrow_mut().push(p); self.active.set(self.panes.borrow().len() - 1); self.show_active();
    }
    fn remove_pane(self: &Rc<Self>, p: &Rc<Pane>) { if self.panes.borrow().len() < 2 { p.signals.borrow_mut().clear(); self.redraw(p); } else { self.stack.remove(&p.frame); self.panes.borrow_mut().retain(|x| !Rc::ptr_eq(x, p)); self.active.set(self.active.get().min(self.panes.borrow().len() - 1)); } self.show_active(); self.signals_changed(); }
    fn show_active(&self) { let n = self.panes.borrow().len(); for (i, p) in self.panes.borrow().iter().enumerate() { if n > 1 && i == self.active.get() { p.frame.add_css_class("pane-active") } else { p.frame.remove_css_class("pane-active") } p.close.set_visible(n > 1); } }
    /// Fill a plot again; the widget cannot take out one series.
    fn redraw(&self, p: &Pane) {
        p.plot.clear(); let o = self.open.borrow(); let Some(o) = o.as_ref() else { p.hint.set_visible(true); return }; let s = p.signals.borrow(); for (g, a) in s.iter() { p.plot.add_series(g.series.clone(), *a); } p.hint.set_visible(s.is_empty()); if s.is_empty() { return; }
        p.plot.set_time_origin(o.range.0); p.plot.set_bands(o.bands.clone()); if self.events.get() { p.plot.set_markers(o.markers.clone()); }
            if let Some((a, b)) = self.view.get() { p.plot.set_view(a, b); }
    }
    fn signals_changed(&self) { let n: usize = self.panes.borrow().iter().map(|p| p.signals.borrow().len()).sum(); self.stats.root.set_visible(n > 0); self.stats.root.set_height_request(30 + 32 * n.clamp(1, 4) as i32); self.stats.set_len(n); for f in self.on_signals.borrow().iter() { f(); } }
    pub fn set_open(self: &Rc<Self>, o: Option<Rc<Open>>) { self.view.set(o.as_ref().map(|o| o.range)); self.cursor.set(None); *self.open.borrow_mut() = o; self.keep_panes(1); for p in self.panes.borrow().iter() { p.signals.borrow_mut().clear(); self.redraw(p); } self.signals_changed(); }
    fn keep_panes(self: &Rc<Self>, n: usize) { while self.panes.borrow().len() > n { if let Some(p) = self.panes.borrow_mut().pop() { self.stack.remove(&p.frame); } } while self.panes.borrow().len() < n { self.add_pane(); } self.active.set(0); self.show_active(); }
    pub fn signals(&self) -> Vec<Arc<Signal>> { self.panes.borrow().iter().flat_map(|p| p.signals.borrow().iter().map(|s| s.0.clone()).collect::<Vec<_>>()).collect() }
    pub fn view(&self) -> Option<(f64, f64)> { self.view.get() }
    pub fn plots(&self) -> Vec<LogPlot> { self.panes.borrow().iter().map(|p| p.plot.clone()).collect() }

    /// Compute signals on a worker and put them into plots. `done` hears about the first failure.
    fn load(self: &Rc<Self>, want: Vec<(usize, String)>, done: impl FnOnce(Option<String>) + 'static) {
        let Some(o) = self.open.borrow().clone() else { return }; let (log, range, v) = (o.log.clone(), o.range, self.clone()); self.ctx.run(move || want.into_iter().map(|(p, e)| (p, Signal::build(&log, range, &e))).collect::<Vec<_>>(), move |_, r| {
            // Another log may have been opened meanwhile.
            if !v.open.borrow().as_ref().is_some_and(|x| Rc::ptr_eq(x, &o)) { return; } let mut bad = None; let mut touched = vec![];
            for (i, s) in r { match s { Err(e) => { bad.get_or_insert(e); } Ok(s) => if let Some(p) = v.panes.borrow().get(i) { let have: Vec<_> = p.signals.borrow().iter().map(|s| (s.0.unit.clone(), s.1)).collect(); let a = pick_axis(&have, &s.unit); if !p.signals.borrow().iter().any(|x| x.0.expr == s.expr) { p.signals.borrow_mut().push((Arc::new(s), a)); touched.push(p.clone()); } } } }
            touched.dedup_by(|a, b| Rc::ptr_eq(a, b)); for p in touched { v.redraw(&p); } v.signals_changed(); done(bad);
        });
    }
    pub fn add(self: &Rc<Self>, expr: &str, done: impl FnOnce(Option<String>) + 'static) { self.load(vec![(self.active.get(), expr.into())], done); }
    /// Add a signal to the active plot, or take it out of whichever plot has it.
    pub fn toggle(self: &Rc<Self>, expr: &str) { let mut n = 0; for p in self.panes.borrow().iter() { let k = p.signals.borrow().len(); if let Some(i) = p.signals.borrow().iter().position(|s| s.0.expr == expr) { n += i; break; } n += k; } if self.at(n).is_some_and(|s| s.2.expr == expr) { self.remove(n) } else { let c = self.ctx.clone(); self.add(expr, move |e| if let Some(e) = e { c.error(&e) }) } }
    fn remove(self: &Rc<Self>, row: usize) { let Some((p, i, ..)) = self.at(row) else { return }; let p = self.panes.borrow()[p].clone(); p.signals.borrow_mut().remove(i); self.redraw(&p); self.signals_changed(); }
    fn flip_axis(self: &Rc<Self>, row: usize) { let Some((p, i, _, a)) = self.at(row) else { return }; let p = self.panes.borrow()[p].clone(); p.signals.borrow_mut()[i].1 = if a == Axis::Left { Axis::Right } else { Axis::Left }; self.redraw(&p); self.stats.refresh(); }
    pub fn preset(self: &Rc<Self>, p: &Preset) -> bool {
        let Some(o) = self.open.borrow().clone() else { return false }; let r = p.resolve(&o.log); if r.is_empty() { return false; } self.keep_panes(r.len()); for p in self.panes.borrow().iter() { p.signals.borrow_mut().clear(); self.redraw(p); } let c = self.ctx.clone(); self.load(r.iter().enumerate().flat_map(|(i, p)| p.iter().map(move |e| (i, e.to_string()))).collect(), move |e| if let Some(e) = e { c.error(&e) }); true
    }
    pub fn zoom(&self, a: f64, b: f64) { let Some(r) = self.open.borrow().as_ref().map(|o| o.range) else { return }; let (a, b) = (a.max(r.0), b.min(r.1)); if b <= a { return; } self.view.set(Some((a, b))); for p in self.panes.borrow().iter() { p.plot.set_view(a, b); } self.stats.refresh(); }
    /// Show a moment with some seconds around it.
    pub fn jump(&self, t: f64, around: f64) { self.zoom(t - around, t + around); self.set_cursor(Some(t)); }
    pub fn fit(&self) { if let Some(r) = self.open.borrow().as_ref().map(|o| o.range) { self.zoom(r.0, r.1) } }
    pub fn set_cursor(&self, t: Option<f64>) { self.cursor.set(t); for p in self.panes.borrow().iter() { p.plot.set_cursor(t); } self.stats.refresh(); for f in self.on_cursor.borrow().iter() { f(t); } }
    pub fn set_events(&self, on: bool) { self.events.set(on); for p in self.panes.borrow().iter() { self.redraw(p); } }
    pub fn connect_cursor(&self, f: impl Fn(Option<f64>) + 'static) { self.on_cursor.borrow_mut().push(Box::new(f)); }
    pub fn connect_signals(&self, f: impl Fn() + 'static) { self.on_signals.borrow_mut().push(Box::new(f)); }
}
