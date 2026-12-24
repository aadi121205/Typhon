//! Parameters of the selected vehicle and their documentation, kept up to date for both pages.
use crate::logic::{Facts, Params};
use gtk4 as gtk;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashSet};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};
use typhon_core::{Event, Param, VehicleClass, VehicleId};
use typhon_firmware::{manifest, pdef::{self, ParamDb, ParamMeta}, CancelToken, Client};
use typhon_ui::Ctx;

#[derive(Clone, Debug, PartialEq)]
pub enum Phase { NoVehicle, Loading(u64, u64), Ready, Failed(String) }
/// What a listener is told.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change { /// The set of parameters, the vehicle or the documentation changed: rebuild.
    Shape, Values, Phase }

type Listener = Rc<dyn Fn(Change)>;
pub struct Model {
    ctx: Weak<Ctx>,
    pub params: RefCell<Rc<Params>>,
    pub docs: RefCell<Option<Arc<ParamDb>>>,
    /// Why documentation is missing or not exact; empty when all is well.
    pub docs_note: RefCell<String>,
    pub class: Cell<VehicleClass>,
    pub vid: Cell<Option<VehicleId>>,
    pub phase: RefCell<Phase>,
    shape: Cell<u64>,
    listeners: RefCell<Vec<Listener>>,
    /// Reasons why the vehicle has to restart.
    pub reboot: RefCell<BTreeSet<String>>,
    dirty: Cell<bool>, found: Cell<Option<Instant>>, fetching: Cell<bool>, fetch_wanted: Cell<bool>, seen_count: Cell<usize>,
    docs_for: RefCell<String>, boot: Cell<Option<(u32, Instant)>>,
}
thread_local!(static SHARED: RefCell<Weak<Model>> = const { RefCell::new(Weak::new()) });

type Written = Vec<(String, f32, Result<f32, String>)>;

impl Model {
    /// The model shared by the pages of this window.
    pub fn shared(ctx: &Rc<Ctx>) -> Rc<Self> {
        if let Some(m) = SHARED.with_borrow(|w| w.upgrade()).filter(|m| m.ctx.ptr_eq(&Rc::downgrade(ctx))) { return m; }
        let m = Rc::new(Self { ctx: Rc::downgrade(ctx), params: Default::default(), docs: Default::default(), docs_note: Default::default(), class: Cell::new(VehicleClass::Unknown), vid: Cell::new(None), phase: RefCell::new(Phase::NoVehicle), shape: Cell::new(0), listeners: Default::default(), reboot: Default::default(), dirty: Cell::new(false), found: Cell::new(None), fetching: Cell::new(false), fetch_wanted: Cell::new(false), seen_count: Cell::new(0), docs_for: Default::default(), boot: Cell::new(None) });
        SHARED.set(Rc::downgrade(&m));
        let w = m.clone();
        ctx.on_event(move |_, e| match e {
            Event::ParamsChanged(id) if Some(*id) == w.vid.get() => w.dirty.set(true),
            Event::Text { vehicle, text, .. } if Some(*vehicle) == w.vid.get() => { let t = text.to_lowercase(); if t.contains("requires reboot") || t.contains("reboot required") || t.contains("reboot board") { w.need_reboot(text.trim_start_matches("PreArm: ")); } }
            _ => {}
        });
        let w = Rc::downgrade(&m); glib::timeout_add_local(Duration::from_millis(200), move || match w.upgrade() { Some(m) if m.ctx.upgrade().is_some() => { m.tick(); glib::ControlFlow::Continue } _ => glib::ControlFlow::Break });
        m
    }
    pub fn try_ctx(&self) -> Option<Rc<Ctx>> { self.ctx.upgrade() }
    /// Only for handlers of widgets, which cannot run after the window is gone.
    pub fn ctx(&self) -> Rc<Ctx> { self.ctx.upgrade().expect("the window owns the context") }
    pub fn listen(&self, f: impl Fn(Change) + 'static) { self.listeners.borrow_mut().push(Rc::new(f)); }
    fn tell(&self, c: Change) { let l = self.listeners.borrow().clone(); for f in l { f(c); } }
    fn set_phase(&self, p: Phase) { if *self.phase.borrow() != p { *self.phase.borrow_mut() = p; self.tell(Change::Phase); } }
    pub fn ready(&self) -> bool { *self.phase.borrow() == Phase::Ready }

    pub fn get(&self, name: &str) -> Option<f32> { self.params.borrow().get(name).map(|p| p.value) }
    pub fn param(&self, name: &str) -> Option<Param> { self.params.borrow().get(name).cloned() }
    pub fn has(&self, name: &str) -> bool { self.params.borrow().contains_key(name) }
    /// The first of several names (parameters were renamed over the years) that this vehicle has.
    pub fn pick<'a>(&self, names: &[&'a str]) -> Option<&'a str> { let p = self.params.borrow(); names.iter().copied().find(|n| p.contains_key(*n)) }
    pub fn meta(&self, name: &str) -> Option<ParamMeta> { self.docs.borrow().as_ref()?.get(name).cloned() }
    pub fn facts<T>(&self, f: impl FnOnce(&Facts) -> T) -> T { let p = self.params.borrow().clone(); let s = self.try_ctx().and_then(|c| c.state()); f(&Facts { class: self.class.get(), params: &p, state: s.as_deref() }) }
    pub fn armed(&self) -> bool { self.try_ctx().and_then(|c| c.state()).is_some_and(|s| s.armed) }

    fn on_screen(&self, c: &Ctx) -> bool { c.stack.visible_child_name().is_some_and(|n| n == "setup" || n == "tune") }
    fn tick(self: &Rc<Self>) {
        let Some(c) = self.try_ctx() else { return }; let id = c.vehicle().map(|v| v.id);
        if id != self.vid.get() {
            self.vid.set(id); self.found.set(Some(Instant::now())); *self.params.borrow_mut() = Default::default(); self.shape.set(0); self.reboot.borrow_mut().clear(); self.boot.set(None); self.class.set(VehicleClass::Unknown); self.seen_count.set(0); self.fetch_wanted.set(false);
            self.set_phase(if id.is_some() { Phase::Loading(0, 0) } else { Phase::NoVehicle }); self.tell(Change::Shape);
        }
        let (Some(v), Some(s)) = (c.vehicle(), c.state()) else { return }; if !self.on_screen(&c) || Some(s.id) != self.vid.get() { return; }
        self.class.set(s.class); self.load_docs(&c, &s);
        self.watch_boot(&c);
        if self.fetching.get() { return; }
        if self.fetch_wanted.get() { self.fetch_wanted.set(false); return self.fetch(); }
        let first = !self.ready();
        if first {
            if matches!(*self.phase.borrow(), Phase::Failed(_)) { return; }
            // Another page may be loading the parameters already: use them as soon as their number stops growing.
            let n = v.params().len(); let grew = n != self.seen_count.replace(n); let waited = self.found.get().map_or(0.0, |t| t.elapsed().as_secs_f32());
            if n > 300 && !grew { self.dirty.set(true); } else if n > 40 && grew { return; } else if waited > 0.8 { return self.fetch(); } else { return; }
        }
        if self.dirty.replace(false) || first { self.pull(first); }
    }
    /// Take over what the vehicle object knows.
    fn pull(self: &Rc<Self>, first: bool) {
        let Some(v) = self.try_ctx().and_then(|c| c.vehicle()) else { return }; let new = v.params(); if new.is_empty() { return; }
        use std::hash::{DefaultHasher, Hash, Hasher}; let mut h = DefaultHasher::new(); for k in new.keys() { k.hash(&mut h); } self.class.get().firmware_name().hash(&mut h); let shape = h.finish();
        let same = **self.params.borrow() == new; if !same { *self.params.borrow_mut() = Rc::new(new); }
        if first { *self.phase.borrow_mut() = Phase::Ready; }
        if self.shape.replace(shape) != shape || first { self.tell(Change::Shape); } else if !same { self.tell(Change::Values); }
    }
    /// Read all parameters again, for example after a feature was switched on that brings new ones.
    pub fn refetch(&self) { self.fetch_wanted.set(true); }
    pub fn retry(self: &Rc<Self>) { *self.phase.borrow_mut() = Phase::Loading(0, 0); self.fetch(); self.tell(Change::Phase); }
    fn fetch(self: &Rc<Self>) {
        let Some(c) = self.try_ctx() else { return }; let Some(v) = c.vehicle() else { return }; if self.fetching.replace(true) { return; }
        let id = v.id; let (a, b) = (self.clone(), self.clone());
        c.run_progress(move |p| v.fetch_params(&mut |x, y| { p((x, y)); true }).map(|_| ()), move |_, (x, y)| if !a.ready() { a.set_phase(Phase::Loading(x, y)); }, move |c, r| {
            b.fetching.set(false); if b.vid.get() != Some(id) { return; }
            match r { Ok(()) => { let first = !b.ready(); b.pull(first); if first { b.tell(Change::Phase); } } Err(e) if b.ready() => c.error(&format!("Parameters not refreshed: {e}")), Err(e) => b.set_phase(Phase::Failed(e.to_string())) }
        });
    }
    fn load_docs(self: &Rc<Self>, c: &Rc<Ctx>, s: &typhon_core::VehicleState) {
        let kind = match s.class { _ if s.mav_type == 4 => manifest::Vehicle::Heli, VehicleClass::Copter => manifest::Vehicle::Copter, VehicleClass::Plane => manifest::Vehicle::Plane, VehicleClass::Rover => manifest::Vehicle::Rover, VehicleClass::Sub => manifest::Vehicle::Sub, VehicleClass::Tracker => manifest::Vehicle::Tracker, VehicleClass::Unknown => return };
        if s.version.is_none() && self.found.get().is_some_and(|t| t.elapsed().as_secs() < 5) { return; }
        // Development builds have no fixed documentation; the newest text fits them best.
        let ver = s.version.as_ref().filter(|v| !v.flight.contains('-')).and_then(|v| v.flight.parse::<manifest::Version>().ok()); let key = format!("{kind:?} {ver:?}"); if *self.docs_for.borrow() == key { return; }
        *self.docs_for.borrow_mut() = key.clone(); let (ua, offline) = { let k = c.config.borrow(); (k.user_agent.clone(), k.offline) }; let m = self.clone();
        c.run(move || {
            let cl = Client::with(&ua, Client::new()?.cache_dir()); let cancel = CancelToken::new(); let age = if offline { cancel.cancel(); Duration::from_secs(u32::MAX as u64) } else { Duration::from_secs(7 * 86400).max(pdef::DEFAULT_MAX_AGE) };
            ParamDb::fetch(&cl, kind, ver, age, &mut |_, _| {}, &cancel)
        }, move |_, r| {
            if *m.docs_for.borrow() != key { return; }
            match r { Ok((db, src)) => { *m.docs.borrow_mut() = Some(Arc::new(db)); *m.docs_note.borrow_mut() = if src.exact { String::new() } else { "Descriptions are for another firmware version and may differ slightly.".into() }; } Err(e) => { *m.docs.borrow_mut() = None; *m.docs_note.borrow_mut() = format!("Descriptions and value names are missing ({e})."); } }
            if m.ready() { m.tell(Change::Shape); }
        });
    }
    /// Notice a restart, whoever caused it, by the vehicle's clock going back.
    fn watch_boot(self: &Rc<Self>, c: &Rc<Ctx>) {
        if self.boot.get().is_some_and(|b| b.1.elapsed().as_millis() < 1000) { return; }
        let Some(id) = self.vid.get() else { return }; let Some(ms) = c.hub.message_stats().iter().find(|m| m.sys == id.sys && m.comp == id.comp && m.msgid == 30).map(|m| m.last.u32(0)) else { return };
        if let Some((old, at)) = self.boot.replace(Some((ms, Instant::now()))) { let expect = old as f64 + at.elapsed().as_millis() as f64 * 0.8; if (ms as f64) < expect - 10_000.0 || ms < old { self.reboot.borrow_mut().clear(); self.refetch(); self.tell(Change::Values); c.toast("The vehicle has restarted"); } }
    }
    pub fn need_reboot(&self, why: &str) { if self.reboot.borrow_mut().insert(why.to_string()) { self.tell(Change::Values); } }
    pub fn reboot_now(self: &Rc<Self>) {
        let c = self.ctx(); if self.armed() { return c.error("The vehicle is armed. Disarm before restarting it."); }
        c.confirm("Restart the autopilot?", "The link drops for some seconds and comes back by itself.", "Restart", true, |c| c.command("Restarting", |v| v.reboot(false)));
    }

    /// Write parameters, checking each one. `done` gets the outcome of every item.
    pub fn write(self: &Rc<Self>, items: Vec<(String, f32)>, done: impl FnOnce(&Rc<Ctx>, Written) + 'static) {
        let c = self.ctx(); let Some(v) = c.vehicle() else { return c.error("No vehicle connected") }; let m = self.clone(); let old: Vec<Option<f32>> = items.iter().map(|(n, _)| self.get(n)).collect();
        c.run(move || {
            let mut r: Written = vec![]; let mut dead = 0;
            for (n, x) in items { if dead >= 2 { r.push((n, x, Err("not sent: the vehicle does not answer".into()))); continue; } let a = v.set_param(&n, x); if matches!(a, Err(typhon_core::Error::Timeout(_))) { dead += 1 } else { dead = 0 } r.push((n, x, a.map_err(|e| e.to_string()))); }
            r
        }, move |c, r| {
            for ((n, _, res), old) in r.iter().zip(&old) { if res.is_ok() && res.as_ref().ok() != old.as_ref() { if m.meta(n).is_some_and(|d| d.reboot_required) { m.need_reboot(n); }
                if brings_params(n) { m.refetch(); } } }
            m.pull(false); done(c, r);
        });
    }
}
/// Switching such a parameter makes others appear or vanish.
fn brings_params(n: &str) -> bool { ["_ENABLE", "_TYPE", "_ENABLED", "_MONITOR", "ENABL"].iter().any(|e| n.ends_with(e)) && !n.starts_with("FS_") }

/// Values of the named parameters that differ from `have`, in order, each once.
pub fn differing(new: &[(String, f32)], have: &Params) -> Vec<(String, f32, f32)> { let mut seen = HashSet::new(); new.iter().filter(|(n, _)| seen.insert(n.clone())).filter_map(|(n, v)| { let o = have.get(n)?.value; (!same(o, *v)).then(|| (n.clone(), o, *v)) }).collect() }
pub fn same(a: f32, b: f32) -> bool { a == b || (a - b).abs() <= a.abs().max(b.abs()) * 1e-6 }

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn differences() { let p: Params = [("A", 1.0), ("B", 2.0)].iter().map(|(n, v)| (n.to_string(), Param { value: *v, default: None, ty: 9, index: None })).collect(); assert_eq!(differing(&[("A".into(), 1.0000001), ("B".into(), 3.0), ("B".into(), 4.0), ("C".into(), 1.0)], &p), [("B".into(), 2.0, 3.0)]); }
    #[test] fn enabling() { assert!(brings_params("INS_HNTCH_ENABLE") && brings_params("ARSPD_TYPE") && brings_params("BATT_MONITOR") && !brings_params("FS_THR_ENABLE") && !brings_params("SERIAL1_BAUD")); }
}
