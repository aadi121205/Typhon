//! Shared application context. Everything here runs on the GTK main thread; blocking work goes through `run`.
use adw::prelude::*;
use libadwaita as adw;
use gtk4 as gtk;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Instant;
use typhon_core::{config::Config, Event, Hub, Vehicle, VehicleId, VehicleState};

type StateFn = Box<dyn Fn(&Rc<Ctx>, Option<&VehicleState>)>;
type EventFn = Box<dyn Fn(&Rc<Ctx>, &Event)>;

/// `config.extra` key: "off" stops Typhon from sending terrain heights to vehicles.
pub const TERRAIN_SERVE: &str = "terrain.serve";

pub struct Ctx {
    pub hub: Hub,
    /// Answers the vehicles' terrain requests. None without a home directory.
    pub terrain: Option<typhon_core::terrain::TerrainServer>,
    pub config: RefCell<Config>,
    /// False when the config file could not be read: then it is never written over.
    config_ok: Cell<bool>,
    pub window: adw::ApplicationWindow,
    pub toasts: adw::ToastOverlay,
    pub stack: gtk::Stack,
    state: RefCell<Option<Rc<VehicleState>>>,
    selected: Cell<Option<VehicleId>>,
    state_fns: RefCell<Vec<(glib::WeakRef<gtk::Widget>, Rc<StateFn>)>>,
    event_fns: RefCell<Vec<Rc<EventFn>>>,
    last_toast: RefCell<(String, Option<Instant>)>,
}

impl Ctx {
    pub fn new(window: adw::ApplicationWindow, toasts: adw::ToastOverlay, stack: gtk::Stack) -> Rc<Self> {
        let (config, err) = match Config::load() { Ok(c) => (c, None), Err(e) => (Config::default(), Some(e)) };
        let hub = Hub::new(); hub.set_gcs_sysid(config.gcs_sysid); hub.set_rate_scale(config.rate_percent);
        if config.record_tlogs { hub.set_tlog_dir(Some(typhon_core::hub::default_tlog_dir())); }
        let terrain = hub.serve_terrain(&config.user_agent, config.offline, config.rate_percent);
        if let Some(t) = &terrain { t.set_enabled(config.extra.get(TERRAIN_SERVE).is_none_or(|v| v != "off")); }
        let c = Rc::new(Self { hub, terrain, config: RefCell::new(config), config_ok: Cell::new(err.is_none()), window, toasts, stack, state: RefCell::new(None), selected: Cell::new(None), state_fns: Default::default(), event_fns: Default::default(), last_toast: Default::default() });
        if let Some(e) = err { c.error(&format!("Settings not loaded: {e}")); }
        c.start(); c
    }
    fn start(self: &Rc<Self>) {
        let rx = self.hub.subscribe(); let w: Weak<Self> = Rc::downgrade(self); let seen = Cell::new((u64::MAX, Instant::now()));
        // 30 Hz is above every telemetry rate; widgets interpolate between samples on the frame clock.
        glib::timeout_add_local(std::time::Duration::from_millis(33), move || {
            let Some(c) = w.upgrade() else { return glib::ControlFlow::Break };
            while let Ok(e) = rx.try_recv() { if matches!(e, Event::VehicleFound(_) | Event::Link(_)) { c.pick(); } let fs: Vec<_> = c.event_fns.borrow().clone(); for f in fs { f(&c, &e); } }
            let (g, t) = seen.get(); let now = c.hub.generation();
            if now != g || t.elapsed().as_millis() > 250 { seen.set((now, Instant::now())); c.refresh(); }
            glib::ControlFlow::Continue
        });
    }
    fn pick(&self) { let ids = self.hub.vehicle_ids(); if self.selected.get().is_none_or(|s| !ids.contains(&s)) { self.selected.set(ids.first().copied()); } }
    pub fn select(self: &Rc<Self>, id: VehicleId) { self.selected.set(Some(id)); self.refresh(); }
    fn refresh(self: &Rc<Self>) {
        self.pick(); *self.state.borrow_mut() = self.selected.get().and_then(|i| self.hub.snapshot(i)).map(Rc::new); let st = self.state();
        self.state_fns.borrow_mut().retain(|(w, _)| w.upgrade().is_some());
        let fs: Vec<_> = self.state_fns.borrow().iter().filter(|(w, _)| w.upgrade().is_some_and(|w| w.is_mapped())).map(|(_, f)| f.clone()).collect();
        for f in fs { f(self, st.as_deref()); }
    }
    /// Latest state of the selected vehicle; None when no vehicle is connected.
    pub fn state(&self) -> Option<Rc<VehicleState>> { self.state.borrow().clone() }
    pub fn vehicle(&self) -> Option<Vehicle> { self.selected.get().filter(|i| self.hub.vehicle_ids().contains(i)).map(|i| self.hub.vehicle(i)) }
    /// Call `f` with fresh state (at most 30 Hz, at least 4 Hz) while `widget` is on screen.
    pub fn on_state(self: &Rc<Self>, widget: &impl IsA<gtk::Widget>, f: impl Fn(&Rc<Self>, Option<&VehicleState>) + 'static) {
        let f: Rc<StateFn> = Rc::new(Box::new(f)); let g = f.clone(); let w = Rc::downgrade(self);
        widget.connect_map(move |_| if let Some(c) = w.upgrade() { g(&c, c.state().as_deref()); });
        self.state_fns.borrow_mut().push((widget.upcast_ref::<gtk::Widget>().downgrade(), f));
    }
    pub fn on_event(&self, f: impl Fn(&Rc<Self>, &Event) + 'static) { self.event_fns.borrow_mut().push(Rc::new(Box::new(f))); }
    /// Run `job` on a worker thread, then `done` back on the main thread.
    pub fn run<T: Send + 'static>(self: &Rc<Self>, job: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(&Rc<Self>, T) + 'static) {
        let w = Rc::downgrade(self);
        glib::spawn_future_local(async move { let r = gtk::gio::spawn_blocking(job).await; if let Some(c) = w.upgrade() { match r { Ok(v) => done(&c, v), Err(_) => c.error("An internal error stopped this operation") } } });
    }
    /// Like `run`, with progress messages from the worker delivered on the main thread.
    pub fn run_progress<P: Send + 'static, T: Send + 'static>(self: &Rc<Self>, job: impl FnOnce(&dyn Fn(P)) -> T + Send + 'static, progress: impl Fn(&Rc<Self>, P) + 'static, done: impl FnOnce(&Rc<Self>, T) + 'static) {
        let (tx, rx) = std::sync::mpsc::channel::<P>(); let w = Rc::downgrade(self); let rx = Rc::new(rx); let progress = Rc::new(progress); let (r2, p2) = (rx.clone(), progress.clone());
        glib::timeout_add_local(std::time::Duration::from_millis(33), move || { let Some(c) = w.upgrade() else { return glib::ControlFlow::Break }; let mut last = None;
            // The worker's end closes when the job returns or panics; `done` runs only in the first case.
            let over = loop { match r2.try_recv() { Ok(p) => last = Some(p), Err(e) => break e == std::sync::mpsc::TryRecvError::Disconnected } };
            if let Some(p) = last { p2(&c, p); } if over { glib::ControlFlow::Break } else { glib::ControlFlow::Continue } });
        self.run(move || job(&|p| { let _ = tx.send(p); }), move |c, v| { if let Some(p) = rx.try_iter().last() { progress(c, p); } done(c, v) });
    }
    /// Send a command to the selected vehicle. Shows `ok` (when not empty) or the vehicle's reason for refusing.
    pub fn command(self: &Rc<Self>, ok: &str, f: impl FnOnce(&Vehicle) -> typhon_core::Result<()> + Send + 'static) {
        let Some(v) = self.vehicle() else { return self.error("No vehicle connected") }; let ok = ok.to_string();
        self.run(move || f(&v), move |c, r| match r { Ok(()) => if !ok.is_empty() { c.toast(&ok) }, Err(e) => c.error(&e.to_string()) });
    }
    pub fn toast(&self, t: &str) { self.show_toast(t, 3, adw::ToastPriority::Normal); }
    pub fn error(&self, t: &str) { eprintln!("typhon: {t}"); self.show_toast(t, 8, adw::ToastPriority::High); }
    fn show_toast(&self, t: &str, secs: u32, p: adw::ToastPriority) {
        { let mut l = self.last_toast.borrow_mut(); if l.0 == t && l.1.is_some_and(|i| i.elapsed().as_secs() < 3) { return; } *l = (t.into(), Some(Instant::now())); }
        let x = adw::Toast::new(&glib::markup_escape_text(t)); x.set_timeout(secs); x.set_priority(p); self.toasts.add_toast(x);
    }
    /// Modal question. `run` is called only when the user picks `action`; Cancel has the focus.
    pub fn confirm(self: &Rc<Self>, title: &str, body: &str, action: &str, destructive: bool, run: impl FnOnce(&Rc<Self>) + 'static) {
        let d = adw::AlertDialog::new(Some(title), Some(body)); d.add_responses(&[("cancel", "Cancel"), ("go", action)]); d.set_default_response(Some("cancel")); d.set_close_response("cancel");
        d.set_response_appearance("go", if destructive { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested });
        let w = Rc::downgrade(self); let run = RefCell::new(Some(run)); d.connect_response(None, move |_, r| if r == "go" { if let (Some(c), Some(f)) = (w.upgrade(), run.take()) { f(&c); } }); d.present(Some(&self.window));
    }
    pub fn save_config(&self, f: impl FnOnce(&mut Config)) { f(&mut self.config.borrow_mut()); if self.config_ok.get() { if let Err(e) = self.config.borrow().save() { self.error(&format!("Settings not saved: {e}")); } } }
    pub fn connect(self: &Rc<Self>, spec: &str) {
        match spec.parse::<typhon_core::LinkSpec>() { Ok(l) => { for x in self.hub.links().iter().filter(|x| x.spec == l) { self.hub.disconnect(x.id); } self.hub.connect(l); let s = spec.to_string(); self.save_config(|c| c.remember(&s)); } Err(e) => self.error(&e) }
    }
    pub fn disconnect_all(self: &Rc<Self>) { for l in self.hub.links() { self.hub.disconnect(l.id); } self.pick(); self.refresh(); }
    pub fn set_terrain_serving(self: &Rc<Self>, on: bool) {
        if let Some(t) = &self.terrain { t.set_enabled(on); }
        self.save_config(|c| { if on { c.extra.remove(TERRAIN_SERVE); } else { c.extra.insert(TERRAIN_SERVE.into(), "off".into()); } });
    }
    /// Names: fly, plan, setup, tune, params, logs, inspect.
    pub fn show_page(&self, name: &str) { self.stack.set_visible_child_name(name); }
}
