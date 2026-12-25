//! Puts the page together and feeds it.
use crate::{actions::Actions, alerts, alerts::Monitor, checklist::Checklist, followui::FollowUi, rules, sensors::Sensors, joypanel::JoyPanel, map::MapPane, messages::Messages, payload, replay, speech::Speech, swarm::Swarm, values::Values, video::Video};
use gtk::{gio, glib, prelude::*};
use gtk4 as gtk;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};
use typhon_core::{Event, VehicleClass, VehicleId, VehicleState};
use typhon_ui::{ui, Ctx};
use typhon_widgets::{GpsFix, Hud, HudData, HudMessage, Level, LinkState, SpeedSource};

/// Time spent on the main thread per state update, in microseconds.
#[derive(Default, Clone)]
pub struct Cost { pub samples: Vec<u32> }

pub struct Fly {
    pub ctx: Rc<Ctx>, pub(crate) map: Rc<MapPane>, pub(crate) messages: Rc<Messages>, pub(crate) joy: Rc<JoyPanel>, pub(crate) video: Rc<Video>, pub(crate) actions: Rc<Actions>,
    hud: Hud, values: Rc<Values>, swarm: Rc<Swarm>, bar: Rc<replay::Bar>, speech: Speech, monitor: RefCell<Monitor>, start: Instant,
    left: gtk::Box, main: gtk::Overlay, small: gtk::Overlay, side: gtk::Box, pages: gtk::Stack, root: gtk::Box, video_big: Cell<bool>, video_on: Cell<bool>, size: Cell<(i32, i32)>,
    pub(crate) checks: Rc<Checklist>, pub(crate) follow: Rc<FollowUi>, sensors: Rc<Sensors>,
    /// MISSION_ITEM_REACHED from all vehicles.
    reached: std::sync::mpsc::Receiver<std::sync::Arc<typhon_core::Frame>>, swarm_at: Cell<Option<Instant>>, pub cost: RefCell<Cost>,
}

thread_local!(static PAGE: RefCell<std::rc::Weak<Fly>> = const { RefCell::new(std::rc::Weak::new()) });
/// The page of this process, for the examples that drive it.
pub fn page() -> Option<Rc<Fly>> { PAGE.with(|p| p.borrow().upgrade()) }

fn css() {
    thread_local!(static DONE: Cell<bool> = const { Cell::new(false) }); if DONE.replace(true) { return; }
    let p = gtk::CssProvider::new(); p.connect_parsing_error(|_, s, e| eprintln!("typhon fly: css {s:?}: {e}")); p.load_from_string(include_str!("fly.css"));
    if let Some(d) = gtk::gdk::Display::default() { gtk::style_context_add_provider_for_display(&d, &p, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 11); }
}

pub fn hud_data(s: &VehicleState) -> HudData {
    let f = |v: Option<f32>| v.map(f64::from); let b = s.battery(); let mut messages = vec![]; let mut say = |level, t: &str| messages.push(HudMessage { level, text: t.into() });
    if matches!(s.system_status, 5 | 6) { say(Level::Danger, "FAILSAFE"); }
    if s.fence_breached == Some(true) { say(Level::Danger, "FENCE BREACH"); }
    let ekf = match &s.ekf { None => Level::Unknown, Some(e) if e.worst() >= 0.8 || (e.flags != 0 && !e.has_position()) => Level::Danger, Some(e) if e.worst() >= 0.5 => Level::Warn, Some(_) => Level::Ok };
    if s.armed && ekf == Level::Danger { say(Level::Danger, "EKF"); }
    if !s.armed && s.prearm_ok == Some(false) { say(Level::Warn, "NOT READY TO ARM"); }
    HudData {
        link: if s.link_lost() { LinkState::Lost { age_s: s.heartbeat_age as f64 } } else { LinkState::Connected }, roll: f(s.roll), pitch: f(s.pitch), heading: f(s.heading.or(s.yaw)),
        course: s.velocity.filter(|v| v[0].hypot(v[1]) > 1.0).map(|v| v[1].atan2(v[0]).to_degrees().rem_euclid(360.0) as f64), airspeed: f(s.airspeed), groundspeed: f(s.groundspeed),
        speed_source: if s.class == VehicleClass::Plane { SpeedSource::Air } else { SpeedSource::Ground }, altitude: f(s.alt_rel), climb: f(s.climb), throttle: s.throttle.map(f64::from), mode: (!s.mode.is_empty()).then(|| s.mode.clone()), armed: Some(s.armed),
        battery_voltage: b.and_then(|b| f(b.voltage)), battery_current: b.and_then(|b| f(b.current)), battery_remaining: b.and_then(|b| b.remaining_pct).map(f64::from),
        gps_fix: s.gps.as_ref().map(|g| match g.fix { 0 => GpsFix::NoGps, 1 => GpsFix::NoFix, 2 => GpsFix::Fix2D, 3 => GpsFix::Fix3D, 4 => GpsFix::Dgps, 5 => GpsFix::RtkFloat, _ => GpsFix::RtkFixed }), gps_satellites: s.gps.as_ref().and_then(|g| g.sats).map(u32::from), gps_hdop: s.gps.as_ref().and_then(|g| f(g.hdop)),
        wind_direction: s.wind.map(|w| w.0 as f64), wind_speed: s.wind.map(|w| w.1 as f64), ekf, vibration: match s.vibration.as_ref().map(|v| v.x.max(v.y).max(v.z)) { None => Level::Unknown, Some(v) if v >= 60.0 => Level::Danger, Some(v) if v >= 30.0 => Level::Warn, _ => Level::Ok },
        // Outside of missions these are zero, not a waypoint.
        waypoint: s.wp_current.filter(|_| s.mode == "AUTO").map(u32::from), waypoint_distance: s.wp_dist.filter(|_| s.mode == "AUTO" || s.mode == "GUIDED").map(f64::from), messages, ..Default::default()
    }
}

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    css(); let map = MapPane::new(ctx); let messages = Messages::new();
    let alert = { let m = messages.clone(); move |t: &str| { m.alert(alerts::Alert { key: "joystick".into(), level: Level::Danger, text: t.into(), speak: t.into(), sticky: true }); if let Some(f) = page() { if !f.root.is_mapped() { f.ctx.error(t); } f.say(true, t); } } };
    let joy = JoyPanel::new(ctx, alert); let video = Video::new(ctx, |on| if let Some(f) = page() { f.show_video(on); });
    let bar = { let m = map.clone(); replay::Bar::new(ctx, move || m.clear_trails()) };

    let root = ui::hbox(0); let left = ui::vbox(6); left.add_css_class("fly-left"); left.set_hexpand(false); let hud = Hud::new(); let values = Values::new(ctx); let actions = Actions::new(ctx, &map);
    messages.panel.set_vexpand(true); messages.panel.set_margin_start(6); for w in [hud.upcast_ref::<gtk::Widget>(), values.root.upcast_ref(), actions.root.upcast_ref(), messages.panel.upcast_ref()] { left.append(w); }

    let main = gtk::Overlay::new(); main.set_hexpand(true); main.set_child(Some(&map.map)); map.map.set_hexpand(true);
    let swarm = Swarm::new(ctx); let top = ui::vbox(6); top.set_halign(gtk::Align::Start); top.set_valign(gtk::Align::Start); ui::margins(&top, 8); top.set_margin_end(60); top.append(&messages.strip); top.append(&swarm.root); main.add_overlay(&top);
    ui::margins(&map.tools, 8); main.add_overlay(&map.tools); map.cursor.set_halign(gtk::Align::Start); map.cursor.set_valign(gtk::Align::End); map.cursor.set_margin_start(8); map.cursor.set_margin_bottom(44); map.cursor.set_can_target(false); main.add_overlay(&map.cursor);
    let bottom = ui::vbox(8); bottom.set_valign(gtk::Align::End); ui::margins(&bottom, 8); bottom.set_margin_bottom(30); let small = gtk::Overlay::new(); small.set_halign(gtk::Align::End); small.set_size_request(280, 158); small.add_css_class("fly-small-slot"); small.set_visible(false); small.set_widget_name("fly-small"); bottom.append(&small); bottom.append(&bar.root); main.add_overlay(&bottom); bottom.set_can_target(true);

    // The tools: hidden until asked for.
    let pages = gtk::Stack::new(); let side = ui::vbox(6); side.add_css_class("fly-side"); side.set_size_request(310, -1); side.set_visible(false); side.set_widget_name("fly-side");
    let tabs = gtk::Box::builder().css_classes(["linked", "fly-tabs"]).homogeneous(false).build(); let mut first: Option<gtk::ToggleButton> = None;
    // The radar sits above the pointer's coordinates, at the bottom left of the map.
    let sensors = Sensors::new(ctx); sensors.radar.widget().set_margin_start(8); sensors.radar.widget().set_margin_bottom(72); main.add_overlay(sensors.radar.widget());
    let servos = ui::vbox(8); servos.append(&sensors.escs); servos.append(&payload::servos(ctx));
    let list: [(&str, &str, gtk::Widget); 5] = [("payload", "Payload", payload::payload(ctx)), ("servos", "Servos", servos.upcast()), ("joystick", "Joystick", joy.root.clone().upcast()), ("video", "Video", video.panel.clone().upcast()), ("tests", "Tests", payload::tests(ctx))];
    for (id, name, w) in list { let sc = ui::scroll(&w); ui::margins(&w, 8); w.set_margin_top(0); pages.add_named(&sc, Some(id)); let b = gtk::ToggleButton::builder().label(name).hexpand(true).build(); b.set_widget_name(&format!("fly-tab-{id}")); if let Some(f) = &first { b.set_group(Some(f)); } else { b.set_active(true); first = Some(b.clone()); } let p = pages.clone(); b.connect_toggled(move |b| if b.is_active() { p.set_visible_child_name(id); }); tabs.append(&b); }
    ui::margins(&tabs, 6); tabs.set_margin_bottom(0); side.append(&tabs); side.append(&pages);
    let more = gtk::ToggleButton::builder().icon_name("applications-utilities-symbolic").tooltip_text("Payload, servos, joystick, video and tests").build(); more.set_widget_name("fly-tools"); let s = side.clone(); more.connect_toggled(move |b| s.set_visible(b.is_active())); map.tools.append(&gtk::Separator::new(gtk::Orientation::Horizontal)); map.tools.append(&more);
    let c = ctx.clone(); let log = ui::icon_button("document-open-symbolic", "Open telemetry log", move |_| replay::choose(&c)); log.set_widget_name("fly-open-log"); map.tools.append(&log);
    let checks = Checklist::new(ctx, &map); messages.add_tool(&checks.button);
    let warnings = ui::icon_button("alarm-symbolic", "Custom warnings", |_| if let Some(f) = page() { let w = Rc::downgrade(&f); rules::edit(&f.ctx, move |r| if let Some(f) = w.upgrade() { let over = f.monitor.borrow_mut().set_rules(r); for c in over { f.messages.change(c); } }); });
    warnings.set_widget_name("fly-warnings"); warnings.add_css_class("flat"); warnings.add_css_class("fly-small"); messages.add_tool(&warnings);
    let follow = FollowUi::new(ctx, &map); map.tools.append(&follow.button); top.prepend(&follow.strip);
    root.append(&left); root.append(&main); root.append(&side);

    let speech = Speech::new(); let reached = ctx.hub.tap(None, &[46]);
    let me = Rc::new(Fly { ctx: ctx.clone(), map, messages, joy, video, actions, hud, values, swarm, bar, speech, monitor: Default::default(), checks, follow, sensors, start: Instant::now(), left, main, small, side, pages, root: root.clone(), video_big: Cell::new(false), video_on: Cell::new(false), size: Cell::new((0, 0)), reached, swarm_at: Cell::new(None), cost: Default::default() });
    PAGE.with(|p| *p.borrow_mut() = Rc::downgrade(&me)); me.monitor.borrow_mut().set_rules(rules::load(ctx)); me.speaker(); me.wire(&more); root.upcast()
}

impl Fly {
    fn speaker(self: &Rc<Self>) {
        let b = &self.messages.speaker; b.set_widget_name("fly-speech"); if !self.speech.available() { b.set_sensitive(false); b.set_tooltip_text(Some("Install speech-dispatcher (spd-say) for spoken alerts")); return; }
        let show = |b: &gtk::ToggleButton| { let on = b.is_active(); b.set_icon_name(if on { "audio-volume-high-symbolic" } else { "audio-volume-muted-symbolic" }); b.set_tooltip_text(Some(if on { "Spoken alerts are on" } else { "Speak alerts" })); };
        b.set_active(self.ctx.config.borrow().speech); show(b); let w = Rc::downgrade(self); b.connect_toggled(move |b| { show(b); if let Some(f) = w.upgrade() { let on = b.is_active(); f.ctx.save_config(|c| c.speech = on); f.say(false, "Spoken alerts are on"); } });
    }
    fn say(&self, urgent: bool, t: &str) { if self.ctx.config.borrow().speech { self.speech.say(urgent, t); } }
    fn wire(self: &Rc<Self>, more: &gtk::ToggleButton) {
        // The page lives as long as its widgets.
        let me = self.clone(); self.ctx.on_state(&self.root, move |_, st| me.update(st));
        let w = Rc::downgrade(self); self.ctx.on_event(move |c, e| { let Some(f) = w.upgrade() else { return }; match e {
            Event::VehicleFound(id) => { f.messages.set_many(c.hub.vehicle_ids().len() > 1); f.map.load(*id); }
            Event::MissionChanged(id) => f.map.load(*id),
            Event::Text { vehicle, severity, text } => { f.messages.text(*vehicle, *severity, text); if alerts::is_critical(*severity, text) { f.raise(alerts::text(*vehicle, &f.name(*vehicle), text)); } }
            _ => {}
        } });
        let w = Rc::downgrade(self); glib::timeout_add_local(Duration::from_millis(250), move || { let Some(f) = w.upgrade() else { return glib::ControlFlow::Break }; f.watch(); glib::ControlFlow::Continue });
        let keys = gtk::ShortcutController::new(); keys.set_scope(gtk::ShortcutScope::Global);
        for (k, act) in [("<Ctrl><Shift>r", 0), ("<Ctrl><Shift>l", 1)] { let w = Rc::downgrade(self); keys.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string(k), Some(gtk::CallbackAction::new(move |_, _| { let Some(f) = w.upgrade().filter(|f| f.root.is_mapped()) else { return glib::Propagation::Proceed }; if act == 0 { f.actions.focus_rtl(); } else { f.actions.hold_now(); } glib::Propagation::Stop })))); } self.root.add_controller(keys);
        // Click the small picture to swap.
        let g = gtk::GestureClick::new(); g.set_propagation_phase(gtk::PropagationPhase::Capture); let w = Rc::downgrade(self); g.connect_released(move |g, _, _, _| if let Some(f) = w.upgrade() { g.set_state(gtk::EventSequenceState::Claimed); f.swap(); }); self.small.add_controller(g); self.small.set_tooltip_text(Some("Click to swap video and map"));
        let act = gio::SimpleAction::new("open-telemetry-log", None); let c = self.ctx.clone(); act.connect_activate(move |_, _| replay::choose(&c)); self.ctx.window.add_action(&act);
        let act = gio::SimpleAction::new("fly-tools", Some(glib::VariantTy::STRING)); let (p, m, side) = (self.pages.clone(), more.clone(), self.side.clone()); act.connect_activate(move |_, v| if let Some(n) = v.and_then(|v| v.str()) { m.set_active(true); side.set_visible(true); p.set_visible_child_name(n); }); self.ctx.window.add_action(&act);
    }
    fn name(&self, id: VehicleId) -> String { if self.ctx.hub.vehicle_ids().len() > 1 { format!("Vehicle {}: ", id.sys) } else { String::new() } }
    fn raise(&self, a: alerts::Alert) {
        if !a.speak.is_empty() { self.say(a.level >= Level::Danger, &a.speak); }
        // The strip is on this page only; what cannot wait is shown on every page.
        if !self.root.is_mapped() && a.level >= Level::Danger { self.ctx.error(&a.text); } self.messages.alert(a);
    }
    /// Runs on every page, a few times a second: alerts must not depend on what is on screen.
    fn watch(&self) {
        let ids = self.ctx.hub.vehicle_ids(); let now = self.start.elapsed().as_secs_f64(); let shown = self.root.is_mapped(); let mut ch = self.monitor.borrow_mut().keep(&ids); self.messages.set_many(ids.len() > 1);
        self.sensors.ask(&ids);
        let sel = self.ctx.state();
        for id in &ids { let s = match sel.as_ref().filter(|s| shown && s.id == *id) { Some(s) => s.clone(), None => match self.ctx.hub.snapshot(*id) { Some(s) => Rc::new(s), None => continue } }; ch.extend(self.monitor.borrow_mut().update(&s, &self.name(*id), now)); self.checks.watch(&s); if !shown { self.map.background(&s); } }
        for c in ch { match c { alerts::Change::Raise(a) => self.raise(a), o => self.messages.change(o) } }
        if let Some(why) = self.follow.tick() { self.raise(alerts::Alert { key: "follow".into(), level: Level::Warn, text: why, speak: "follow me ended".into(), sticky: true }); }
        while let Ok(f) = self.reached.try_recv() { let id = VehicleId { sys: f.sys, comp: f.comp }; if ids.contains(&id) { self.raise(alerts::waypoint(id, &self.name(id), f.u16(0))); } }
    }
    fn update(self: &Rc<Self>, st: Option<&VehicleState>) {
        let t = Instant::now(); self.fit();
        self.hud.set_data(st.map(hud_data).unwrap_or_default()); self.values.update(st); self.actions.update(st); self.map.update(st); self.sensors.update(st);
        if self.swarm_at.get().is_none_or(|t| t.elapsed().as_millis() > 200) {
            self.swarm_at.set(Some(Instant::now())); let ids = self.ctx.hub.vehicle_ids(); let v: Vec<_> = if ids.len() > 1 { let sel = self.ctx.state(); ids.iter().filter_map(|i| match sel.as_ref().filter(|s| s.id == *i) { Some(s) => Some(s.clone()), None => self.ctx.hub.snapshot(*i).map(Rc::new) }).collect() } else { vec![] }; self.swarm.update(&v); self.bar.update(&self.ctx); self.checks.update(st);
        }
        let mut c = self.cost.borrow_mut(); if c.samples.len() < 100_000 { c.samples.push(t.elapsed().as_micros() as u32); }
    }
    /// Sizes for the window: a larger flight display where there is room.
    fn fit(&self) {
        let w = &self.ctx.window; let s = if w.width() > 0 { (w.width(), w.height()) } else { w.default_size() }; if self.size.replace(s) == s { return; }
        let (lw, hh) = if s.0 >= 1700 && s.1 >= 900 { (420, 280) } else if s.1 < 680 { (324, 176) } else { (340, 216) }; self.left.set_size_request(lw, -1); self.hud.set_size_request(lw, hh);
        let small = if s.0 >= 1700 { (420, 236) } else { (280, 158) }; self.small.set_size_request(small.0, small.1);
    }
    fn arrange(&self) {
        let (map, video): (&gtk::Widget, &gtk::Widget) = (self.map.map.upcast_ref(), self.video.view.upcast_ref()); let big = self.video_on.get() && self.video_big.get(); let (b, s) = if big { (video, map) } else { (map, video) };
        if self.main.child().as_ref() == Some(b) && self.small.is_visible() == self.video_on.get() && (!self.video_on.get() || self.small.child().as_ref() == Some(s)) { return; }
        // Swapping the map must not count as the user moving it.
        self.main.set_child(gtk::Widget::NONE); self.small.set_child(gtk::Widget::NONE); self.main.set_child(Some(b)); if self.video_on.get() { self.small.set_child(Some(s)); } self.small.set_visible(self.video_on.get());
    }
    fn show_video(&self, on: bool) { self.video_on.set(on); if !on { self.video_big.set(false); } self.arrange(); }
    pub fn swap(&self) { self.video_big.set(!self.video_big.get()); self.arrange(); }
}
