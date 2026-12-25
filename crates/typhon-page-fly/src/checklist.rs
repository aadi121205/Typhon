//! Pre-flight checklist: what Typhon can see for itself, and the user's own items per kind of vehicle.
//! It informs; nothing here stops anyone from arming.
use crate::map::{terrain_line, MapPane};
use gtk4 as gtk;
use libadwaita::{self as adw, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use typhon_core::{dialect::MavSysStatusSensor, VehicleClass, VehicleId, VehicleState};
use typhon_ui::{ui, Ctx};

const MAX_ITEMS: usize = 40;

/// One automatic item. `ok` is None for things that are good to know but not needed for every flight.
#[derive(Debug, Clone, PartialEq)]
pub struct Item { pub name: &'static str, pub ok: Option<bool>, pub detail: String }

/// What the map knows about the plan on the vehicle.
#[derive(Debug, Clone, Copy, Default)]
pub struct OnBoard { pub waypoints: Option<usize>, pub fence_points: Option<usize>, pub fence_on: Option<bool> }

pub fn automatic(s: &VehicleState, on: OnBoard) -> Vec<Item> {
    let mut v = vec![];
    let mut add = |name, ok, detail: String| v.push(Item { name, ok, detail });
    match &s.gps {
        Some(g) => add("GPS", Some(g.fix >= 3 && g.sats.is_none_or(|n| n >= 8) && g.hdop.is_none_or(|h| h <= 2.0)), format!("{}, {} satellites, HDOP {}", g.fix_name(), g.sats.map(|n| n.to_string()).unwrap_or("–".into()), ui::num(g.hdop, 1))),
        None => add("GPS", Some(false), "No GPS".into()),
    }
    match &s.ekf {
        Some(e) => add("Position estimate", Some(e.has_position() && e.worst() < 0.5), if !e.has_position() { "No position yet".into() } else { format!("EKF variance {:.2}", e.worst()) }),
        None => add("Position estimate", Some(false), "Not reported".into()),
    }
    match s.battery() {
        Some(b) if b.no_pack() => add("Battery", Some(false), "No battery connected".into()),
        Some(b) if b.voltage.is_some() || b.remaining_pct.is_some() => add("Battery", Some(b.remaining_pct.is_none_or(|p| p > 50)), format!("{} V{}", ui::num(b.voltage, 1), b.remaining_pct.map(|p| format!(", {p}% left")).unwrap_or_default())),
        _ => add("Battery", None, "Not measured".into()),
    }
    add("Home", Some(s.home.is_some()), if s.home.is_some() { "Set".into() } else { "Not set".into() });
    match on.waypoints { Some(n) if n > 0 => add("Mission", Some(true), format!("{n} items on the vehicle")), Some(_) => add("Mission", None, "None on the vehicle (Auto needs one)".into()), None => add("Mission", None, "Not read yet".into()) }
    match (s.fence_breached, on.fence_on, on.fence_points) {
        (Some(true), ..) => add("Fence", Some(false), "Breached".into()),
        (_, Some(true), _) => add("Fence", Some(true), "Enabled".into()),
        (_, _, Some(n)) if n > 0 => add("Fence", None, format!("{n} points on the vehicle{}", if on.fence_on == Some(false) { ", not enabled" } else { "" })),
        (_, Some(false), _) => add("Fence", None, "Off".into()),
        _ => add("Fence", None, "None".into()),
    }
    let rc = MavSysStatusSensor::MAV_SYS_STATUS_SENSOR_RC_RECEIVER.bits();
    let rc_bad = s.sensors_present & s.sensors_enabled & rc != 0 && s.sensors_health & rc == 0;
    let channels = s.rc.iter().filter(|c| **c > 0).count();
    add("Radio control", Some(!rc_bad && channels >= 4), if rc_bad { "The receiver reports no signal".into() } else if channels == 0 { "No RC input".into() } else { format!("{channels} channels{}", s.rc_rssi.map(|r| format!(", signal {r}%")).unwrap_or_default()) });
    match (s.armed, s.prearm_ok) { (true, _) => add("Pre-arm checks", Some(true), "Armed".into()), (_, Some(ok)) => add("Pre-arm checks", Some(ok), if ok { "Pass".into() } else { "Failing; the top bar says why".into() }), (_, None) => add("Pre-arm checks", None, "Not reported".into()) }
    let log = MavSysStatusSensor::MAV_SYS_STATUS_LOGGING.bits();
    if s.sensors_present & log == 0 { add("Logging", None, "Off".into()); } else { let ok = s.sensors_health & log != 0; add("Logging", Some(ok), if ok { "Working".into() } else { "Failing".into() }); }
    v
}

fn defaults(c: VehicleClass) -> &'static [&'static str] {
    match c {
        VehicleClass::Copter => &["Propellers tight and undamaged", "Frame, arms and payload secure", "Battery strapped, plug seated", "Area and airspace clear", "Mode switch and failsafes checked"],
        VehicleClass::Plane => &["Control surfaces move the right way", "Propeller tight, spinner secure", "Balance point checked", "Battery strapped, plug seated", "Area and airspace clear", "Mode switch and failsafes checked"],
        VehicleClass::Rover => &["Wheels or propellers turn freely", "Hatches closed and sealed", "Battery secured", "Area clear", "Mode switch and failsafes checked"],
        _ => &["Hull and hatches sealed", "Battery secured", "Area clear", "Failsafes checked"],
    }
}
pub fn parse_items(s: &str) -> Vec<String> {
    let mut v: Vec<String> = vec![];
    for l in s.lines().map(str::trim).filter(|l| !l.is_empty()) { if v.len() < MAX_ITEMS && !v.iter().any(|x| x == l) { v.push(l.chars().take(100).collect()); } }
    v
}
fn key(c: VehicleClass) -> String { format!("fly.checklist.{c:?}") }

/// Ticks live until the vehicle is disarmed after a flight.
#[derive(Default)]
pub struct Ticks { ticked: HashMap<VehicleId, HashSet<String>>, armed: HashMap<VehicleId, bool> }
impl Ticks {
    pub fn is(&self, id: VehicleId, item: &str) -> bool { self.ticked.get(&id).is_some_and(|t| t.contains(item)) }
    pub fn set(&mut self, id: VehicleId, item: &str, on: bool) { let t = self.ticked.entry(id).or_default(); if on { t.insert(item.into()); } else { t.remove(item); } }
    /// True when this state cleared the ticks.
    pub fn watch(&mut self, s: &VehicleState) -> bool {
        let was = self.armed.insert(s.id, s.armed).unwrap_or(false);
        was && !s.armed && self.ticked.remove(&s.id).is_some()
    }
}

pub struct Checklist { ctx: Rc<Ctx>, map: Rc<MapPane>, pub button: gtk::Button, ticks: RefCell<Ticks>, open: RefCell<Option<adw::Dialog>>, dirty: Cell<bool> }

impl Checklist {
    pub fn new(ctx: &Rc<Ctx>, map: &Rc<MapPane>) -> Rc<Self> {
        let button = gtk::Button::builder().label("Pre-flight").css_classes(["flat", "fly-small"]).tooltip_text("Pre-flight checklist").build(); button.set_widget_name("fly-checklist");
        let me = Rc::new(Self { ctx: ctx.clone(), map: map.clone(), button, ticks: Default::default(), open: Default::default(), dirty: Cell::new(false) });
        let w = Rc::downgrade(&me); me.button.connect_clicked(move |_| if let Some(c) = w.upgrade() { c.show(); });
        me
    }
    fn own_items(&self, c: VehicleClass) -> Vec<String> {
        self.ctx.config.borrow().extra.get(&key(c)).map(|s| parse_items(s)).unwrap_or_else(|| defaults(c).iter().map(|s| s.to_string()).collect())
    }
    fn on_board(&self, id: VehicleId) -> OnBoard {
        let plan = self.map.plan(id);
        OnBoard { waypoints: plan.as_ref().map(|p| p.count()), fence_points: plan.as_ref().map(|p| p.fence.len()), fence_on: self.ctx.hub.vehicle(id).param("FENCE_ENABLE").map(|p| p.value != 0.0) }
    }
    /// (done, total) over the items that count.
    pub fn progress(&self, s: &VehicleState) -> (usize, usize) {
        let auto = automatic(s, self.on_board(s.id)); let own = self.own_items(s.class); let t = self.ticks.borrow();
        let done = auto.iter().filter(|i| i.ok == Some(true)).count() + own.iter().filter(|i| t.is(s.id, i)).count();
        (done, auto.iter().filter(|i| i.ok.is_some()).count() + own.len())
    }
    /// Call for every vehicle, on screen or not.
    pub fn watch(&self, s: &VehicleState) { if self.ticks.borrow_mut().watch(s) { self.dirty.set(true); } }
    pub fn update(&self, st: Option<&VehicleState>) {
        let t = match st { Some(s) if !s.armed => { let (d, n) = self.progress(s); format!("Pre-flight {d}/{n}") } _ => "Pre-flight".into() };
        if self.button.label().as_deref() != Some(&t) { self.button.set_label(&t); }
        self.button.set_sensitive(st.is_some());
    }

    pub fn show(self: &Rc<Self>) {
        let Some(s) = self.ctx.state() else { return };
        let (id, class) = (s.id, s.class);
        if let Some(d) = self.open.take().filter(|d| d.is_mapped()) { d.close(); }
        let dialog = adw::Dialog::builder().title("Pre-flight checklist").content_width(520).content_height(600).build(); *self.open.borrow_mut() = Some(dialog.clone());
        let body = ui::vbox(6); ui::margins(&body, 12);
        let head = ui::label("", &["heading", "numeric"]); head.set_widget_name("fly-check-progress"); body.append(&head);
        let bar = gtk::ProgressBar::new(); body.append(&bar);

        let auto_list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list", "fly-menu"]).build();
        let rows: Vec<_> = automatic(&s, self.on_board(id)).iter().map(|i| {
            let r = ui::hbox(10); let icon = gtk::Image::new(); let name = ui::label(i.name, &[]); name.set_width_chars(16); let detail = ui::wrapped("", &["dim"]); detail.set_hexpand(true); detail.set_xalign(1.0); detail.set_justify(gtk::Justification::Right);
            r.append(&icon); r.append(&name); r.append(&detail); auto_list.append(&r); (icon, detail)
        }).collect();
        body.append(&auto_list);
        let terrain = ui::label("", &["dim", "caption"]); body.append(&terrain);

        let own_head = ui::hbox(8); let l = ui::label(&format!("Your checks for this {}", format!("{class:?}").to_lowercase()), &["heading"]); l.set_hexpand(true); own_head.append(&l);
        let edit = gtk::ToggleButton::builder().label("Edit").css_classes(["flat", "fly-small"]).build(); edit.set_widget_name("fly-check-edit"); own_head.append(&edit); body.append(&own_head);
        let own = ui::vbox(2); body.append(&own);
        let text = gtk::TextView::builder().wrap_mode(gtk::WrapMode::WordChar).accepts_tab(false).top_margin(6).bottom_margin(6).left_margin(8).right_margin(8).build(); text.set_widget_name("fly-check-text");
        let frame = gtk::Frame::builder().child(&text).visible(false).build(); body.append(&frame);
        let hint = ui::label("One item per line.", &["dim", "caption"]); hint.set_visible(false); body.append(&hint);
        let fill: Rc<dyn Fn()> = {
            let (w, own) = (Rc::downgrade(self), own.clone());
            Rc::new(move || {
                let Some(me) = w.upgrade() else { return };
                while let Some(x) = own.first_child() { own.remove(&x); }
                for (n, item) in me.own_items(class).into_iter().enumerate() {
                    let c = gtk::CheckButton::builder().label(&item).active(me.ticks.borrow().is(id, &item)).build(); c.set_widget_name(&format!("fly-check-item{n}"));
                    let w = w.clone(); c.connect_toggled(move |c| if let Some(me) = w.upgrade() { me.ticks.borrow_mut().set(id, &item, c.is_active()); });
                    own.append(&c);
                }
            })
        };
        fill();
        let (w, f) = (Rc::downgrade(self), fill.clone());
        let (t2, fr, h2, own2) = (text.clone(), frame.clone(), hint.clone(), own.clone());
        edit.connect_toggled(move |b| {
            let Some(me) = w.upgrade() else { return };
            let on = b.is_active(); fr.set_visible(on); h2.set_visible(on); own2.set_visible(!on); b.set_label(if on { "Done" } else { "Edit" });
            if on { t2.buffer().set_text(&me.own_items(class).join("\n")); return; }
            let buf = t2.buffer(); let items = parse_items(&buf.text(&buf.start_iter(), &buf.end_iter(), false));
            me.ctx.save_config(|c| { c.extra.insert(key(class), items.join("\n")); }); f();
        });

        let v = ui::vbox(0); v.add_css_class("fly-dialog"); v.append(&adw::HeaderBar::new()); v.append(&ui::scroll(&body)); dialog.set_child(Some(&v));
        let w = Rc::downgrade(self); let update = move |st: Option<&VehicleState>| {
            let Some(me) = w.upgrade() else { return };
            let Some(s) = st.filter(|s| s.id == id) else { ui::set_text(&head, "This vehicle is not selected or not connected"); return };
            if me.dirty.replace(false) { fill(); }
            for ((icon, detail), i) in rows.iter().zip(automatic(s, me.on_board(id))) {
                let (name, level) = match i.ok { Some(true) => ("object-select-symbolic", "ok"), Some(false) => ("dialog-warning-symbolic", "warn"), None => ("list-remove-symbolic", "dim") };
                if icon.icon_name().as_deref() != Some(name) { icon.set_icon_name(Some(name)); ui::set_level(icon, level); }
                ui::set_text(detail, &i.detail);
            }
            let (d, n) = me.progress(s); ui::set_text(&head, &if d == n { format!("All {n} checks done") } else { format!("{d} of {n} done") }); bar.set_fraction(d as f64 / n.max(1) as f64);
            ui::set_text(&terrain, &terrain_line(&me.ctx).unwrap_or_default());
        };
        update(Some(&s));
        self.ctx.on_state(&v, move |_, st| update(st));
        dialog.present(Some(&self.ctx.window));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use typhon_core::state::{Battery, Ekf, Gps};
    #[test]
    fn items_reflect_the_state() {
        let mut s = VehicleState::new(VehicleId { sys: 1, comp: 1 });
        let get = |s: &VehicleState, n: &str| automatic(s, OnBoard::default()).into_iter().find(|i| i.name == n).unwrap().ok;
        for n in ["GPS", "Position estimate", "Home", "Radio control"] { assert_eq!(get(&s, n), Some(false), "{n}"); }
        assert_eq!((get(&s, "Battery"), get(&s, "Mission"), get(&s, "Logging")), (None, None, None));
        s.gps = Some(Gps { fix: 3, sats: Some(12), hdop: Some(0.8), ..Default::default() });
        s.ekf = Some(Ekf { flags: 0x33f, ..Default::default() });
        s.batteries = vec![Battery { voltage: Some(12.4), remaining_pct: Some(90), ..Default::default() }];
        s.home = Some((0.0, 0.0, 0.0)); s.rc = vec![1500; 8]; s.prearm_ok = Some(true);
        for n in ["GPS", "Position estimate", "Battery", "Home", "Radio control", "Pre-arm checks"] { assert_eq!(get(&s, n), Some(true), "{n}"); }
        s.batteries[0].remaining_pct = Some(30); s.gps.as_mut().unwrap().sats = Some(6);
        assert_eq!((get(&s, "Battery"), get(&s, "GPS")), (Some(false), Some(false)));
        assert_eq!(automatic(&s, OnBoard { waypoints: Some(3), ..Default::default() })[4].ok, Some(true));
    }
    #[test]
    fn ticks_reset_after_disarm() {
        let mut s = VehicleState::new(VehicleId { sys: 1, comp: 1 }); let mut t = Ticks::default();
        t.watch(&s); t.set(s.id, "a", true);
        assert!(!t.watch(&s)); s.armed = true; assert!(!t.watch(&s) && t.is(s.id, "a"));
        s.armed = false; assert!(t.watch(&s) && !t.is(s.id, "a"));
    }
    #[test]
    fn own_list_is_cleaned() { assert_eq!(parse_items(" a \n\nb\na\n"), ["a", "b"]); assert_eq!(parse_items(&"x\ny\n".repeat(99)).len(), 2); }
}
