//! The buttons under the flight display. Nothing here needs more than two steps, and RTL needs one.
use crate::{map::MapPane, procedures as pr};
use gtk::prelude::*;
use gtk4 as gtk;
fn down(p: &gtk::glib::WeakRef<gtk::Popover>) { if let Some(p) = p.upgrade() { p.popdown(); } }
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;
use typhon_core::{Vehicle, VehicleClass, VehicleId, VehicleState};
use typhon_ui::{ui, Ctx};
use typhon_widgets::HoldButton;

pub struct Actions {
    pub root: gtk::Grid, ctx: Rc<Ctx>, map: Rc<MapPane>,
    arm: HoldButton, rtl: HoldButton, hold: gtk::Button, takeoff: gtk::MenuButton, land: HoldButton, auto: HoldButton, pins: Vec<gtk::Button>, alt: gtk::MenuButton,
    names: RefCell<Vec<String>>, class: Cell<Option<VehicleClass>>, asked: Cell<Option<VehicleId>>, slow: Cell<Option<Instant>>,
}

fn hold_button(name: &str, label: &str, secs: f64, tip: &str) -> HoldButton { let b = HoldButton::new(label); b.set_hold_time(secs); b.set_widget_name(name); b.set_tooltip_text(Some(tip)); b.set_size_request(40, 40); b.set_hexpand(true); b }
fn menu(name: &str, label: &str, tip: &str) -> gtk::MenuButton { let l = ui::label(label, &[]); l.set_xalign(0.5); l.set_ellipsize(gtk::pango::EllipsizeMode::End); let b = gtk::MenuButton::builder().child(&l).tooltip_text(tip).css_classes(["fly-act"]).build(); b.set_widget_name(name); b }
fn spin(name: &str, lo: f64, hi: f64, step: f64, v: f64) -> gtk::SpinButton { let s = gtk::SpinButton::with_range(lo, hi, step); s.set_value(v); s.set_widget_name(name); s.set_activates_default(true); s }
/// What to show under RTL: the height it returns at, from the parameters read so far.
fn rtl_height(v: &Vehicle) -> Option<f32> { [("RTL_ALT_M", 1.0), ("RTL_ALTITUDE", 1.0), ("RTL_ALT", 0.01), ("ALT_HOLD_RTL", 0.01)].iter().find_map(|(n, k)| v.param(n).map(|p| p.value * k)).filter(|a| *a > 0.0) }
fn rtl_params(c: VehicleClass) -> &'static [&'static str] { match c { VehicleClass::Copter => &["RTL_ALT_M", "RTL_ALT"], VehicleClass::Plane => &["RTL_ALTITUDE", "ALT_HOLD_RTL"], _ => &[] } }

impl Actions {
    pub fn new(ctx: &Rc<Ctx>, map: &Rc<MapPane>) -> Rc<Self> {
        let root = gtk::Grid::builder().column_homogeneous(true).row_spacing(6).column_spacing(6).css_classes(["fly-actions"]).build();
        let arm = hold_button("fly-arm", "Arm", 1.0, "Arm the motors"); arm.add_css_class("danger-action");
        let rtl = hold_button("fly-rtl", "RTL", 0.5, "Return to launch (Ctrl+Shift+R, then hold Space)"); rtl.add_css_class("fly-rtl");
        let hold = ui::button("Hold", &["fly-act"], |_| {}); hold.set_widget_name("fly-hold");
        let takeoff = menu("fly-takeoff", "Take off…", "Arm and take off to a height"); let land = hold_button("fly-land", "Land", 0.5, "Land here");
        let auto = hold_button("fly-auto", "Auto", 0.5, "Fly the mission from where it was left");
        for b in [&land, &auto] { b.add_css_class("fly-plain"); }
        let alt = menu("fly-alt", "Altitude…", "Change the height"); let speed = menu("fly-speed", "Speed…", "Change the speed"); let mission = menu("fly-mission", "Mission…", "Start, resume or pick the waypoint");
        let pins: Vec<_> = (0..3).map(|i| { let b = gtk::Button::builder().label("–").css_classes(["fly-act"]).build(); b.set_widget_name(&format!("fly-pin{i}")); b }).collect();
        let grid: [&gtk::Widget; 12] = [arm.upcast_ref(), rtl.upcast_ref(), hold.upcast_ref(), takeoff.upcast_ref(), land.upcast_ref(), auto.upcast_ref(), pins[0].upcast_ref(), pins[1].upcast_ref(), pins[2].upcast_ref(), alt.upcast_ref(), speed.upcast_ref(), mission.upcast_ref()];
        for (i, w) in grid.iter().enumerate() { root.attach(*w, i as i32 % 3, i as i32 / 3, 1, 1); }
        let me = Rc::new(Self { root, ctx: ctx.clone(), map: map.clone(), arm, rtl, hold, takeoff, land, auto, pins, alt, names: Default::default(), class: Cell::new(None), asked: Cell::new(None), slow: Cell::new(None) });

        let c = ctx.clone(); me.arm.connect_confirmed(move |b| { let Some(s) = c.state() else { return }; match pr::arm_action(&b.label(), s.armed) { Some(true) => c.command("Armed", |v| v.arm(false)), Some(false) => c.command("Disarmed", |v| v.disarm(false)), None => c.error(pr::CHANGED) } });
        let c = ctx.clone(); me.rtl.connect_confirmed(move |_| c.command("", pr::rtl));
        let c = ctx.clone(); me.hold.connect_clicked(move |_| c.command("", pr::hold));
        let (c, m) = (ctx.clone(), map.clone()); me.land.connect_confirmed(move |_| { let seq = c.vehicle().and_then(|v| m.plan(v.id)).is_some_and(|p| p.has_landing()); c.command("", move |v| pr::land(v, seq)); });
        let c = ctx.clone(); me.auto.connect_confirmed(move |b| { let arm = b.label() == "Arm + Auto"; c.command("", move |v| pr::mission(v, None, arm)); });
        for (i, b) in me.pins.iter().enumerate() {
            let w = Rc::downgrade(&me); b.connect_clicked(move |_| if let Some(a) = w.upgrade() { if let Some(n) = a.names.borrow().get(i).cloned() { a.ctx.command("", move |v| v.set_mode(&n)); } });
            let g = gtk::GestureClick::builder().button(gtk::gdk::BUTTON_SECONDARY).build(); let (w, x) = (Rc::downgrade(&me), b.clone()); g.connect_pressed(move |_, _, _, _| if let Some(a) = w.upgrade() { a.pick(i, &x); }); b.add_controller(g);
            let g = gtk::GestureLongPress::new(); let (w, x) = (Rc::downgrade(&me), b.clone()); g.connect_pressed(move |g, _, _| if let Some(a) = w.upgrade() { g.set_state(gtk::EventSequenceState::Claimed); a.pick(i, &x); }); b.add_controller(g);
        }
        let w = Rc::downgrade(&me); me.takeoff.set_create_popup_func(move |b| if let Some(a) = w.upgrade() { b.set_popover(Some(&a.takeoff_menu())); });
        let w = Rc::downgrade(&me); me.alt.set_create_popup_func(move |b| if let Some(a) = w.upgrade() { b.set_popover(Some(&a.number("Altitude, m above home", a.ctx.state().and_then(|s| s.alt_rel).unwrap_or(0.0).round() as f64, 5.0, 5000.0, "Changes to GUIDED and goes to this height.", "Altitude set", |v, x| v.change_altitude(x), true))); });
        let w = Rc::downgrade(&me); speed.set_create_popup_func(move |b| if let Some(a) = w.upgrade() { b.set_popover(Some(&a.number("Speed, m/s", a.ctx.state().and_then(|s| if s.class == VehicleClass::Plane { s.airspeed } else { s.groundspeed }).filter(|v| *v > 1.0).unwrap_or(5.0).round() as f64, 1.0, 100.0, "Lasts until the mode changes.", "Speed set", |v, x| v.change_speed(x), false))); });
        let w = Rc::downgrade(&me); mission.set_create_popup_func(move |b| if let Some(a) = w.upgrade() { b.set_popover(Some(&a.mission_menu())); });
        me.update(None); me
    }
    pub fn focus_rtl(&self) { self.rtl.grab_focus(); }
    pub fn hold_now(&self) { if self.root.is_sensitive() { self.hold.emit_clicked(); } }

    fn takeoff_menu(self: &Rc<Self>) -> gtk::Popover {
        let pop = gtk::Popover::new(); let b = ui::vbox(8); b.set_size_request(230, -1); let st = self.ctx.state();
        let r = ui::hbox(8); let l = ui::label("Climb to, m", &["dim"]); l.set_hexpand(true); r.append(&l); let plane = st.as_ref().is_some_and(|s| s.class == VehicleClass::Plane);
        let saved = self.ctx.config.borrow().takeoff_alt as f64; let alt = spin("fly-takeoff-alt", 1.0, 1000.0, 1.0, if plane { self.ctx.config.borrow().extra.get("fly.takeoff_alt_plane").and_then(|s| s.parse().ok()).unwrap_or(50.0) } else { saved }); r.append(&alt); b.append(&r);
        let armed = st.is_some_and(|s| s.armed); let go = hold_button("fly-takeoff-go", if armed { "Take off" } else { "Arm and take off" }, 1.0, ""); go.add_css_class("danger-action"); b.append(&go);
        if plane { b.append(&ui::wrapped("The motor starts as soon as the plane is armed.", &["dim", "caption"])); }
        let (c, p) = (self.ctx.clone(), pop.downgrade());
        go.connect_confirmed(move |_| { down(&p); alt.update(); let a = alt.value(); c.save_config(|x| if plane { x.extra.insert("fly.takeoff_alt_plane".into(), a.to_string()); } else { x.takeoff_alt = a as f32; }); c.command("Taking off", move |v| pr::takeoff(v, a as f32, !armed)); });
        pop.set_child(Some(&b)); pop
    }
    #[allow(clippy::too_many_arguments)]
    fn number(self: &Rc<Self>, what: &str, v: f64, step: f64, max: f64, note: &str, ok: &'static str, f: fn(&Vehicle, f32) -> typhon_core::Result<()>, height: bool) -> gtk::Popover {
        let pop = gtk::Popover::new(); let b = ui::vbox(8); b.append(&ui::label(what, &["dim"])); let r = ui::hbox(8); let s = spin("fly-number", 0.0, max, step, v); s.set_hexpand(true); r.append(&s);
        let (c, p, s2, m) = (self.ctx.clone(), pop.downgrade(), s.downgrade(), self.map.clone()); let go = Rc::new(move || { let Some(s2) = s2.upgrade() else { return }; s2.update(); let x = s2.value() as f32; down(&p); if height { m.alt.set(x as f64); } c.command(ok, move |v| f(v, x)); });
        let g = go.clone(); let set = ui::button("Set", &["suggested-action"], move |_| g()); set.set_widget_name("fly-number-set"); r.append(&set); s.connect_activate(move |_| go()); b.append(&r); b.append(&ui::label(note, &["dim", "caption"])); pop.set_child(Some(&b)); pop
    }
    fn mission_menu(self: &Rc<Self>) -> gtk::Popover {
        let pop = gtk::Popover::new(); let b = ui::vbox(8); b.set_size_request(250, -1); let st = self.ctx.state(); let plan = self.ctx.vehicle().and_then(|v| self.map.plan(v.id));
        let n = plan.as_ref().map(|p| p.count()).unwrap_or(0); let armed = st.as_ref().is_some_and(|s| s.armed); let cur = st.as_ref().and_then(|s| s.wp_current).unwrap_or(0);
        b.append(&ui::label(&if n == 0 { "No mission on the vehicle".into() } else { format!("{n} items on the vehicle, now at {cur}") }, &["dim"]));
        if n > 0 {
            let cap = |s: &str| if armed { let mut c = s.chars(); c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default() } else { format!("Arm and {s}") }; let secs = if armed { 0.5 } else { 1.0 };
            let add = |name: &str, label: String, from: Option<u16>| { let h = hold_button(name, &label, secs, ""); if !armed { h.add_css_class("danger-action"); } let (c, p) = (self.ctx.clone(), pop.downgrade()); h.connect_confirmed(move |_| { down(&p); c.command("Mission running", move |v| pr::mission(v, from, !armed)); }); b.append(&h); };
            if cur > 1 { add("fly-resume", cap(&format!("resume at waypoint {cur}")), None); }
            add("fly-start", cap("start from the beginning"), Some(1));
            let r = ui::hbox(8); let l = ui::label("Next waypoint", &["dim"]); l.set_hexpand(true); r.append(&l); let s = spin("fly-wp", 1.0, n as f64, 1.0, cur.max(1) as f64); r.append(&s); let (c, p) = (self.ctx.clone(), pop.downgrade());
            let set = ui::button("Set", &["suggested-action"], move |_| { s.update(); let k = s.value() as u16; down(&p); c.command(&format!("Waypoint {k} is next"), move |v| v.set_current(k)); }); set.set_widget_name("fly-wp-set"); r.append(&set); b.append(&r);
        }
        let r = ui::hbox(6); r.set_homogeneous(true); let (m, p) = (self.map.clone(), pop.downgrade()); let c = self.ctx.clone(); r.append(&ui::button("Read again", &["flat"], move |_| { down(&p); if let Some(v) = c.vehicle() { m.load(v.id); } }));
        let (c, p) = (self.ctx.clone(), pop.downgrade()); r.append(&ui::button("Edit in Plan", &["flat"], move |_| { down(&p); c.show_page("plan"); })); b.append(&r);
        pop.set_child(Some(&b)); pop
    }
    fn pick(self: &Rc<Self>, i: usize, at: &gtk::Button) {
        let (Some(v), Some(class)) = (self.ctx.vehicle(), self.class.get()) else { return }; let pop = gtk::Popover::new(); let f = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).max_children_per_line(3).min_children_per_line(3).homogeneous(true).build();
        for (_, m) in v.modes() { let (w, p, n) = (Rc::downgrade(self), pop.downgrade(), m.clone()); f.append(&ui::button(&m, &["flat"], move |_| { down(&p); let Some(a) = w.upgrade() else { return }; { let mut k = a.names.borrow_mut(); if let Some(x) = k.get_mut(i) { *x = n.clone(); } } let s = a.names.borrow().join(","); a.ctx.save_config(|c| { c.extra.insert(format!("fly.pins.{class:?}"), s); }); a.label_pins(); })); }
        let b = ui::vbox(6); b.append(&ui::label("Mode for this button", &["dim"])); b.append(&f); pop.set_child(Some(&b)); pop.set_parent(at); pop.connect_closed(|p| { let p = p.clone(); gtk::glib::idle_add_local_once(move || if p.parent().is_some() { p.unparent(); }); }); pop.popup();
    }
    fn label_pins(&self) { for (b, n) in self.pins.iter().zip(self.names.borrow().iter()) { let l = ui::label(&n.replace('_', " "), &[]); l.set_xalign(0.5); l.set_ellipsize(gtk::pango::EllipsizeMode::End); b.set_child(Some(&l)); b.set_tooltip_text(Some(&format!("Mode {n}. Right click to choose another mode"))); } }
    fn set_class(&self, class: VehicleClass) {
        let saved = self.ctx.config.borrow().extra.get(&format!("fly.pins.{class:?}")).cloned().unwrap_or_default(); let mut v: Vec<String> = saved.split(',').filter(|s| !s.is_empty()).map(String::from).collect(); let d = pr::default_pins(class);
        while v.len() < d.len() { v.push(d[v.len()].into()); } *self.names.borrow_mut() = v; self.label_pins();
        let fly = !matches!(class, VehicleClass::Rover); self.takeoff.set_sensitive(pr::can_take_off(class)); self.land.set_visible(pr::can_land(class)); self.alt.set_sensitive(fly);
        // Something has to fill the gap, or the grid would move under the pointer.
        self.takeoff.set_visible(pr::can_take_off(class)); self.alt.set_visible(fly);
    }
    pub fn update(&self, st: Option<&VehicleState>) {
        let on = st.is_some() && !crate::replay::is_replay(&self.ctx); if self.root.is_sensitive() != on { self.root.set_sensitive(on); }
        let Some(s) = st else { return };
        if self.class.get() != Some(s.class) { self.class.set(Some(s.class)); self.set_class(s.class); }
        let air = s.airborne(); let label = if !s.armed { "Arm" } else if air { "Flying" } else { "Disarm" };
        if !self.arm.is_holding() && self.arm.label() != label { self.arm.set_label(label); self.arm.set_tooltip_text(Some(if air { "To cut the motors in flight, use ARMED in the top bar" } else if s.armed { "Stop the motors" } else { "Arm the motors" })); }
        self.arm.set_sensitive(!air);
        let m = pr::hold_mode(s); let h = format!("Hold ({m})"); let short = if m.len() > 7 { "Hold".to_string() } else { m.to_string() }; if self.hold.tooltip_text().as_deref() != Some(&h) { self.hold.set_tooltip_text(Some(&format!("Hold ({m})"))); self.hold.set_label(&short); }
        self.takeoff.set_sensitive(!air);
        let mark = |w: &gtk::Widget, on: bool| if w.has_css_class("fly-now") != on { if on { w.add_css_class("fly-now") } else { w.remove_css_class("fly-now") } };
        for (b, n) in self.pins.iter().zip(self.names.borrow().iter()) { mark(b.upcast_ref(), *n == s.mode); }
        mark(self.rtl.upcast_ref(), s.mode.ends_with("RTL")); mark(self.auto.upcast_ref(), s.mode == "AUTO"); mark(self.hold.upcast_ref(), s.mode == m); mark(self.land.upcast_ref(), s.mode.ends_with("LAND"));
        // Arming from AUTO and taking off are different promises; say which one it is, and never change it under a finger.
        let auto = if s.armed { "Auto" } else { "Arm + Auto" }; if !self.auto.is_holding() && self.auto.label() != auto { self.auto.set_label(auto); self.auto.set_hold_time(if s.armed { 0.5 } else { 1.0 }); }
        if self.slow.get().is_some_and(|t| t.elapsed().as_millis() < 1000) { return; } self.slow.set(Some(Instant::now()));
        let Some(v) = self.ctx.vehicle() else { return }; let a = rtl_height(&v).map(|a| format!("{a:.0} m")); self.rtl.set_sublabel(a.as_deref());
        if on && self.asked.get() != Some(v.id) { self.asked.set(Some(v.id)); let names = rtl_params(s.class); std::thread::spawn(move || { for n in names { if v.read_param(n).is_ok() { break; } } }); }
    }
}
