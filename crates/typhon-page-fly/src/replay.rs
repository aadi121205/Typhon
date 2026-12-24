//! Playing back telemetry logs.
use gtk::{gio, prelude::*};
use gtk4 as gtk;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{atomic::Ordering::Relaxed, Arc};
use typhon_core::{LinkSpec, LinkState, Replay, VehicleId};
use typhon_ui::{ui, Ctx};

const SPEEDS: [(u32, &str); 7] = [(25, "¼×"), (50, "½×"), (100, "1×"), (200, "2×"), (500, "5×"), (1000, "10×"), (3000, "30×")];

/// The vehicle exists only in a recording: nothing can be sent to it.
pub fn is_replay_vehicle(ctx: &Ctx, id: VehicleId) -> bool {
    let l = ctx.hub.links(); l.iter().any(|l| matches!(l.spec, LinkSpec::Replay { .. })) && !l.iter().any(|l| !matches!(l.spec, LinkSpec::Replay { .. }) && l.systems.contains(&id.sys))
}
pub fn is_replay(ctx: &Ctx) -> bool { ctx.vehicle().is_some_and(|v| is_replay_vehicle(ctx, v.id)) }

/// Ends the live links first: a recording of the same vehicle would otherwise mix with the real one.
pub fn open(ctx: &Rc<Ctx>, path: std::path::PathBuf) {
    if ctx.hub.vehicle_ids().into_iter().any(|i| !is_replay_vehicle(ctx, i) && ctx.hub.snapshot(i).is_some_and(|s| s.armed)) { return ctx.error("A vehicle is armed. Open recordings after the flight."); }
    let start = move |c: &Rc<Ctx>| { c.disconnect_all(); c.hub.connect(LinkSpec::Replay { path }); };
    let live = ctx.hub.links().iter().any(|l| !matches!(l.spec, LinkSpec::Replay { .. }));
    if live { ctx.confirm("Disconnect and open the recording?", "The recording takes the place of the connected vehicle.", "Disconnect", false, start); } else { start(ctx); }
}
pub fn choose(ctx: &Rc<Ctx>) {
    let f = gtk::FileFilter::new(); f.set_name(Some("Telemetry logs")); f.add_pattern("*.tlog"); let all = gtk::FileFilter::new(); all.set_name(Some("All files")); all.add_pattern("*");
    let l = gio::ListStore::new::<gtk::FileFilter>(); l.append(&f); l.append(&all); let d = gtk::FileDialog::builder().title("Open telemetry log").filters(&l).build();
    let dir = typhon_core::hub::default_tlog_dir(); if dir.is_dir() { d.set_initial_folder(Some(&gio::File::for_path(dir))); }
    let c = ctx.clone(); d.open(Some(&ctx.window), gio::Cancellable::NONE, move |r| if let Some(p) = r.ok().and_then(|f| f.path()) { open(&c, p); });
}

pub struct Bar { pub root: gtk::Box, play: gtk::Button, seek: gtk::Scale, time: gtk::Label, ctl: RefCell<Option<(u32, Arc<Replay>)>>, held: Cell<Option<std::time::Instant>>, setting: Cell<bool>, speed: gtk::DropDown }
impl Bar {
    pub fn new(ctx: &Rc<Ctx>, jumped: impl Fn() + 'static) -> Rc<Self> {
        let root = ui::hbox(8); root.add_css_class("map-overlay"); root.set_widget_name("fly-replay"); root.set_visible(false); let play = gtk::Button::from_icon_name("media-playback-pause-symbolic"); play.set_widget_name("fly-replay-play"); play.set_tooltip_text(Some("Pause"));
        let seek = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 1.0); seek.set_hexpand(true); seek.set_draw_value(false); seek.set_widget_name("fly-replay-seek"); seek.update_property(&[gtk::accessible::Property::Label("Position in the recording")]);
        let speed = gtk::DropDown::from_strings(&SPEEDS.map(|s| s.1)); speed.set_selected(2); speed.set_tooltip_text(Some("Speed")); let time = ui::label("", &["numeric"]);
        root.append(&play); root.append(&seek); root.append(&time); root.append(&speed);
        let c = ctx.clone(); let close = ui::icon_button("window-close-symbolic", "Close the recording", move |_| c.disconnect_all()); root.append(&close);
        let me = Rc::new(Self { root, play, seek, time, ctl: Default::default(), held: Cell::new(None), setting: Cell::new(false), speed });
        let w = Rc::downgrade(&me); me.play.connect_clicked(move |_| if let Some(m) = w.upgrade() { if let Some((_, r)) = &*m.ctl.borrow() {
            // At the end, play means again.
            if !r.paused.load(Relaxed) && r.position_us.load(Relaxed) >= r.duration_us.load(Relaxed) { r.seek(0); } else { r.paused.fetch_xor(true, Relaxed); }
        } });
        let w = Rc::downgrade(&me); me.speed.connect_selected_notify(move |d| if let Some(m) = w.upgrade() { if let (Some((_, r)), Some(s)) = (&*m.ctl.borrow(), SPEEDS.get(d.selected() as usize)) { r.speed_pct.store(s.0, Relaxed); } });
        let w = Rc::downgrade(&me); me.seek.connect_value_changed(move |s| if let Some(m) = w.upgrade() { if !m.setting.get() { m.held.set(Some(std::time::Instant::now())); if let Some((_, r)) = &*m.ctl.borrow() { r.seek((s.value() * 1e6) as u64); } jumped(); } });
        me
    }
    pub fn update(&self, ctx: &Rc<Ctx>) {
        let found = ctx.hub.links().into_iter().find(|l| matches!(l.spec, LinkSpec::Replay { .. }));
        let same = self.ctl.borrow().as_ref().map(|c| c.0) == found.as_ref().map(|l| l.id);
        if !same { *self.ctl.borrow_mut() = found.as_ref().and_then(|l| Some((l.id, ctx.hub.replay(l.id)?))); self.root.set_visible(found.is_some()); self.speed.set_selected(2); }
        let (Some(l), Some((_, r))) = (found, &*self.ctl.borrow()) else { return };
        if let LinkState::Down(e) = &l.state { ui::set_text(&self.time, &format!("Cannot play: {e}")); return; }
        let (p, d) = (r.position_us.load(Relaxed) as f64 / 1e6, r.duration_us.load(Relaxed) as f64 / 1e6); let paused = r.paused.load(Relaxed) || p >= d;
        let (icon, tip) = if p >= d && d > 0.0 { ("media-playlist-repeat-symbolic", "Play again") } else if paused { ("media-playback-start-symbolic", "Play") } else { ("media-playback-pause-symbolic", "Pause") };
        if self.play.icon_name().as_deref() != Some(icon) { self.play.set_icon_name(icon); self.play.set_tooltip_text(Some(tip)); }
        ui::set_text(&self.time, &format!("{} / {}", crate::fields::clock(p), crate::fields::clock(d)));
        // Do not pull the slider out of the user's hand.
        if self.held.get().is_none_or(|t| t.elapsed().as_millis() > 400) { self.setting.set(true); self.seek.set_range(0.0, d.max(1.0)); if (self.seek.value() - p).abs() >= 0.5 { self.seek.set_value(p); } self.setting.set(false); }
    }
}
