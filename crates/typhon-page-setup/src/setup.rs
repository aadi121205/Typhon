//! Setup page: a list of sections with a status each, the chosen section, and the bars for restart and unwritten edits.
use crate::form::{named_button, Form, View};
use crate::logic::{self, Facts};
use crate::model::{Change, Model, Phase};
use crate::sections as s;
use gtk4 as gtk;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use typhon_core::VehicleClass;
use typhon_ui::{ui, Ctx};
use typhon_widgets::Level;

pub struct Section {
    pub id: &'static str, pub name: &'static str, pub group: &'static str, pub about: &'static str,
    /// Usable without a vehicle.
    pub offline: bool,
    pub applies: fn(&Facts) -> bool, pub status: fn(&Facts) -> (Level, String), pub build: fn(&Rc<View>),
}
const fn sec(id: &'static str, name: &'static str, group: &'static str, about: &'static str, applies: fn(&Facts) -> bool, status: fn(&Facts) -> (Level, String), build: fn(&Rc<View>)) -> Section { Section { id, name, group, about, offline: false, applies, status, build } }
fn any(_: &Facts) -> bool { true }
fn info(t: &'static str) -> (Level, String) { (Level::Unknown, t.into()) }
const REQ: &str = "Required"; const OPT: &str = "Sensors and devices"; const TOOLS: &str = "Tools";

pub const SECTIONS: &[Section] = &[
    Section { offline: true, ..sec("firmware", "Firmware", REQ, "Put ArduPilot, or a newer version of it, on a flight controller plugged in by USB.", any, |f| match f.state.and_then(|s| s.version.as_ref()) { Some(v) => (Level::Ok, format!("{} {} is running", f.class.firmware_name(), v.flight)), None => info("Not known without a vehicle") }, s::firmware::build) },
    sec("frame", "Frame", REQ, "Tell ArduPilot how the motors are arranged. A wrong choice makes the vehicle flip at take-off.", |f| f.has("FRAME_CLASS") || f.has("Q_ENABLE"), logic::st_frame, s::frame::build),
    sec("accel", "Accelerometer", REQ, "Teach the autopilot which way is down, by placing the vehicle in six positions.", |f| f.has("INS_ACCOFFS_X"), logic::st_accel, s::accel::build),
    sec("compass", "Compass", REQ, "Measure how the vehicle's own metal bends the magnetic field, by turning it in every direction.", |f| f.has("COMPASS_USE"), logic::st_compass, s::compass::build),
    sec("radio", "Radio", REQ, "Record the range of every stick and switch, so that full stick means full command.", |f| f.has("RC1_MIN"), logic::st_radio, s::radio::build),
    sec("modes", "Flight modes", REQ, "Choose what each position of the mode switch does.", |f| f.has("FLTMODE1") || f.has("MODE1"), logic::st_modes, s::modes::build),
    sec("failsafe", "Failsafes", REQ, "Decide what the vehicle does by itself when something is lost or runs out.", any, logic::st_failsafe, s::failsafe::build),
    sec("battery", "Battery", REQ, "Measure voltage and current correctly, so that warnings and failsafes come in time.", |f| f.has("BATT_MONITOR"), logic::st_battery, s::battery::build),
    sec("motors", "ESC and motors", REQ, "Match the speed controllers to the autopilot and check the order and direction of every motor.", |f| f.copter() || f.rover() || f.quadplane(), |_| info("Check after every change to wiring"), s::motors::build),
    sec("outputs", "Servo outputs", REQ, "Assign a function to every output and set its end points.", |f| f.has("SERVO1_FUNCTION"), logic::st_outputs, s::outputs::build),
    sec("serial", "Serial ports", OPT, "Tell each connector which device is plugged into it and at what speed.", |f| f.has("SERIAL1_PROTOCOL"), |_| info("Depends on what is wired"), s::groups::serial),
    sec("gps", "GPS", OPT, "Receiver type, satellite systems and what counts as a good position.", |f| f.has("GPS_TYPE") || f.has("GPS1_TYPE"), logic::st_gps, s::groups::gps),
    sec("airspeed", "Airspeed", OPT, "Pitot tube settings. Zero the sensor with the tube covered before flight.", |f| (f.plane() || f.copter()) && (f.has("ARSPD_TYPE") || f.has("ARSPD_ENABLE")), |f| logic::st_device(f, &["ARSPD_TYPE"]), s::groups::airspeed),
    sec("rangefinder", "Rangefinder", OPT, "Distance sensors that measure the height above ground or obstacles.", |f| f.has("RNGFND1_TYPE"), |f| logic::st_device(f, &["RNGFND1_TYPE", "RNGFND2_TYPE", "RNGFND3_TYPE"]), s::groups::rangefinder),
    sec("flow", "Optical flow", OPT, "A camera that looks down and measures movement where there is no GPS.", |f| f.has("FLOW_TYPE"), |f| logic::st_device(f, &["FLOW_TYPE"]), s::groups::flow),
    sec("osd", "On-screen display", OPT, "Telemetry drawn over the pilot's video.", |f| f.has("OSD_TYPE"), |f| logic::st_device(f, &["OSD_TYPE"]), s::groups::osd),
    sec("osdlayout", "OSD layout", OPT, "Drag the parts of the on-screen display to where the pilot wants them.", |f| f.has("OSD_TYPE"), |_| info("Optional"), s::osdlayout::build),
    sec("adsb", "ADS-B", OPT, "Receive the positions of manned aircraft, and optionally avoid them.", |f| f.has("ADSB_TYPE"), |f| logic::st_device(f, &["ADSB_TYPE"]), s::groups::adsb),
    sec("can", "DroneCAN devices", OPT, "Find, set up and update the devices on the CAN bus: GPS, compass, ESCs, power modules.", |f| f.has("CAN_P1_DRIVER"), |_| info("Not checked"), s::can::build),
    sec("mount", "Gimbal and gripper", OPT, "Camera mount, camera trigger and cargo gripper.", |f| f.has("MNT1_TYPE") || f.has("GRIP_ENABLE"), |f| logic::st_device(f, &["MNT1_TYPE", "MNT2_TYPE", "GRIP_ENABLE"]), s::groups::mount),
    sec("arming", "Arming checks", OPT, "Checks that must pass before the motors may start. Leave them all on unless you know why one is wrong.", |f| f.has("ARMING_CHECK") || f.has("ARMING_SKIPCHK"), logic::st_arming, s::groups::arming),
    Section { offline: true, ..sec("sik", "Telemetry radio", TOOLS, "Settings, signal test, pairing, backup and firmware of a SiK radio pair (3DR, RFD900, Holybro) plugged in by USB.", any, |_| info("Not checked"), s::sik::build) },
    Section { offline: true, ..sec("rtk", "RTK corrections", TOOLS, "Send corrections to the GPS for centimetre accuracy, from an NTRIP caster on the internet or from your own u-blox base station.", any, s::rtk::status, s::rtk::build) },
    sec("scripts", "Lua scripts", TOOLS, "Put small programs on the autopilot, and switch them on.", |f| f.has("SCR_ENABLE"), |_| info("Optional"), s::scripts::build),
    Section { offline: true, ..sec("sim", "Simulator", TOOLS, "Fly a simulated vehicle on this computer, to practise or to try settings.", any, |_| info("Optional"), s::sim::build) },
    Section { offline: true, ..sec("advanced", "Advanced", TOOLS, "Link signing, forwarding, restart and factory reset.", any, |_| info("Nothing to do here in normal use"), s::advanced::build) },
];

struct Row { sec: &'static Section, row: gtk::ListBoxRow, dot: gtk::Label }
struct Page { m: Rc<Model>, form: Rc<Form>, rows: Vec<Row>, list: gtk::ListBox, body: gtk::ScrolledWindow, title: gtk::Label, about: gtk::Label, status: gtk::Label, view: RefCell<Option<Rc<View>>>, current: Cell<usize>, head: gtk::Box }

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    crate::css(); let m = Model::shared(ctx); let form = Form::new(&m, false);
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::Browse).build(); list.set_widget_name("setup-list"); let mut rows = vec![];
    for sec in SECTIONS { let b = ui::hbox(6); let dot = ui::label("·", &["dot", "dim"]); dot.set_xalign(0.5); b.append(&dot); b.append(&ui::label(sec.name, &[])); let row = gtk::ListBoxRow::builder().child(&b).build(); row.set_widget_name(&format!("section:{}", sec.id)); list.append(&row); rows.push(Row { sec, row, dot }); }
    list.set_header_func(|r, before| { let g = |r: &gtk::ListBoxRow| SECTIONS.get(r.index() as usize).map(|s| s.group); if before.is_none_or(|b| g(b) != g(r)) { r.set_header(Some(&ui::label(g(r).unwrap_or(""), &["group"]))); } else { r.set_header(None::<&gtk::Widget>); } });
    let nav = gtk::ScrolledWindow::builder().child(&list).hscrollbar_policy(gtk::PolicyType::Never).width_request(196).build(); nav.add_css_class("setup-nav");
    let title = ui::label("", &["setup-title"]); let about = ui::wrapped("", &["dim"]); let status = ui::wrapped("", &[]); let head = ui::vbox(2); for w in [&title, &about, &status] { head.append(w); }
    let body = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).hexpand(true).build();
    let col = ui::vbox(0); col.set_hexpand(true); col.append(&reboot_bar(&m)); col.append(&body); col.append(&form.bar); let root = ui::hbox(0); root.append(&nav); root.append(&col);
    let last = ctx.config.borrow().extra.get("setup.section").and_then(|s| SECTIONS.iter().position(|x| x.id == s)).unwrap_or(0);
    let p = Rc::new(Page { m: m.clone(), form: form.clone(), rows, list: list.clone(), body, title, about, status, view: RefCell::new(None), current: Cell::new(last), head });
    list.select_row(Some(&p.rows[last].row));
    { let q = p.clone(); list.connect_row_selected(move |_, r| if let Some(r) = r { let i = r.index() as usize; if i != q.current.get() { q.open(i); } }); }
    { let q = p.clone(); form.on_change(move || { let v = q.view.borrow().clone(); if let Some(v) = v { v.run_sync(); } }); }
    { let q = p.clone(); m.listen(move |c| match c { Change::Values => { q.form.refresh(); q.dots(); } Change::Shape => { q.form.refresh(); q.dots(); q.rebuild(); } Change::Phase => { q.dots(); q.rebuild(); } }); }
    { let q = p.clone(); let n = Cell::new(0u32); ctx.on_state(&root, move |c, s| { if n.replace(n.get() + 1).is_multiple_of(20) { q.dots(); } let v = q.view.borrow().clone(); if let Some(v) = v { v.run_state(c, s); } }); }
    p.dots(); p.rebuild(); root.upcast()
}

/// Bar that stays until the vehicle has restarted.
pub fn reboot_bar(m: &Rc<Model>) -> gtk::Widget {
    let b = ui::hbox(12); b.add_css_class("reboot-bar"); b.set_widget_name("reboot-bar"); let l = ui::wrapped("", &[]); l.set_hexpand(true); b.append(&l); let k = m.clone(); b.append(&named_button("reboot-now", "Restart now", &[], move |_| k.reboot_now())); b.set_visible(false);
    let (k, w) = (m.clone(), b.clone()); m.listen(move |_| { let r = k.reboot.borrow(); w.set_visible(!r.is_empty()); if !r.is_empty() { let v: Vec<_> = r.iter().take(4).cloned().collect(); let more = r.len() - v.len(); ui::set_text(&l, &format!("Restart needed for changes to take effect: {}{}", v.join(", "), if more > 0 { format!(" and {more} more") } else { String::new() })); } }); b.upcast()
}

impl Page {
    fn usable(&self, i: usize) -> bool { let s = &SECTIONS[i]; s.offline || (self.m.ready() && self.m.facts(|f| (s.applies)(f))) }
    /// Status of every section, and which of them apply to this vehicle.
    fn dots(&self) {
        let ready = self.m.ready(); let i = self.current.get();
        let st: Vec<(bool, (Level, String))> = self.m.facts(|f| SECTIONS.iter().map(|s| (if ready { (s.applies)(f) } else { true }, if ready || s.id == "firmware" || s.id == "rtk" { (s.status)(f) } else { info("Not known without a vehicle") })).collect());
        for (n, (r, (vis, (l, t)))) in self.rows.iter().zip(&st).enumerate() {
            debug_assert_eq!(SECTIONS[n].id, r.sec.id); if r.row.is_visible() != *vis { r.row.set_visible(*vis); } let usable = ready || r.sec.offline; if r.row.is_sensitive() != usable { r.row.set_sensitive(usable); } ui::set_text(&r.dot, match l { Level::Ok => "✓", Level::Warn => "!", Level::Danger => "✕", Level::Unknown => "·" }); ui::set_level(&r.dot, l.css_class()); if r.row.tooltip_text().as_deref() != Some(t) { r.row.set_tooltip_text(Some(t)); }
        }
        let (l, t) = &st[i].1; let shown = ready || SECTIONS[i].offline; self.status.set_visible(shown && *l != Level::Unknown); ui::set_text(&self.status, &format!("{} {t}", if *l == Level::Ok { "✓" } else { "!" })); ui::set_level(&self.status, l.css_class());
    }
    fn open(self: &Rc<Self>, i: usize) {
        self.current.set(i); self.body.vadjustment().set_value(0.0); self.dots(); self.rebuild(); let c = self.m.ctx(); c.save_config(|c| { c.extra.insert("setup.section".into(), SECTIONS[i].id.into()); });
    }
    fn rebuild(self: &Rc<Self>) {
        let i = self.current.get(); let s = &SECTIONS[i]; ui::set_text(&self.title, s.name); ui::set_text(&self.about, s.about);
        // Offline sections do not depend on the parameters: keep what the user has typed.
        if s.offline && self.view.borrow().is_some() && self.body.widget_name() == s.id && s.id != "advanced" { return; }
        let at = self.body.vadjustment().value(); let keep = self.body.widget_name() == s.id; if self.head.parent().is_some() { self.head.unparent(); } *self.view.borrow_mut() = None;
        if !self.usable(i) { self.body.set_widget_name("none"); let gone = self.m.ready(); self.body.set_child(Some(&waiting(&self.m, gone))); return; }
        let v = View::new(&self.form, false); let out = ui::vbox(12); out.append(&self.head); out.append(&v.root); ui::margins(&out, 16);
        if !s.offline { let n = self.m.docs_note.borrow(); if !n.is_empty() { v.note(&n, "warn"); } else if self.m.docs.borrow().is_none() { v.note("Loading descriptions…", "dim"); } }
        (s.build)(&v); let clamp = libadwaita::Clamp::builder().maximum_size(920).tightening_threshold(700).child(&out).build(); self.body.set_child(Some(&clamp)); self.body.set_widget_name(s.id);
        let c = self.m.ctx(); v.run_state(&c, c.state().as_deref()); *self.view.borrow_mut() = Some(v);
        if keep && at > 0.0 { let a = self.body.vadjustment(); gtk::glib::idle_add_local_once(move || a.set_value(at)); }
        let _ = &self.list;
    }
}
/// Shown in place of a section, or of the Tune page, that needs a vehicle.
pub fn waiting(m: &Rc<Model>, not_for_this: bool) -> gtk::Widget {
    if not_for_this { return ui::empty("dialog-information-symbolic", "Not for this vehicle", "Choose another section on the left.").upcast(); }
    let phase = m.phase.borrow().clone();
    match phase {
        Phase::Loading(a, b) => { let p = ui::empty("emblem-synchronizing-symbolic", "Reading parameters", &if let Some(pct) = (a * 100).checked_div(b) { format!("{pct} %") } else { "Asking the vehicle for its settings…".into() }); p.upcast() }
        Phase::Failed(e) => { let p = ui::empty("dialog-warning-symbolic", "Parameters not read", &gtk::glib::markup_escape_text(&e)); let k = m.clone(); let b = ui::button("Try again", &["suggested-action"], move |_| k.retry()); b.set_halign(gtk::Align::Center); p.set_child(Some(&b)); p.upcast() }
        _ => ui::empty("network-offline-symbolic", "No vehicle connected", "Connect a vehicle with the button at the top left. Firmware, telemetry radio and RTK work without one.").upcast(),
    }
}
/// Vehicle class for texts that differ.
pub fn noun(c: VehicleClass) -> &'static str { match c { VehicleClass::Copter => "copter", VehicleClass::Plane => "plane", VehicleClass::Rover => "rover", _ => "vehicle" } }
