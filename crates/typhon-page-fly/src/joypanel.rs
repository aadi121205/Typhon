//! Joystick settings, live preview and the switch.
use crate::joy::{self, AxisMap, Device, Do, Ended, Joystick, Profile, CHANNELS, LEAVE};
use gtk::{glib, prelude::*};
use gtk4 as gtk;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;
use typhon_core::VehicleId;
use typhon_ui::{ui, Ctx};
use typhon_widgets::HoldButton;

const KEY: &str = "fly.joystick";
const NAMES: [&str; 4] = ["Roll", "Pitch", "Throttle", "Yaw"];

struct Bar { channel: u8, bar: gtk::LevelBar, text: gtk::Label }
pub struct JoyPanel {
    pub root: gtk::Box, ctx: Rc<Ctx>, pick: gtk::DropDown, devices: RefCell<Vec<Device>>, body: gtk::Box, state: gtk::Label, go: HoldButton, off: gtk::Button,
    joy: RefCell<Option<Joystick>>, device: RefCell<Option<Device>>, profile: RefCell<Profile>, bars: RefCell<Vec<Bar>>, pressed: gtk::Label, vehicle: Cell<Option<VehicleId>>,
    /// Shown in the top bar on every page while the joystick flies.
    flag: gtk::Button, filling: Cell<bool>, alert: Box<dyn Fn(&str)>, say: (std::sync::mpsc::Sender<String>, std::sync::mpsc::Receiver<String>),
}

fn saved(ctx: &Ctx) -> BTreeMap<String, Profile> { ctx.config.borrow().extra.get(KEY).and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default() }
fn find_bar(w: &gtk::Widget) -> Option<libadwaita::HeaderBar> { if let Some(b) = w.downcast_ref::<libadwaita::HeaderBar>().filter(|b| b.has_css_class("topbar")) { return Some(b.clone()); } let mut c = w.first_child(); while let Some(x) = c { if let Some(b) = find_bar(&x) { return Some(b); } c = x.next_sibling(); } None }
fn describe(d: &Do) -> String { match d { Do::Mode(m) => m.clone(), Do::Arm => "Arm (hold 1 s)".into(), Do::Disarm => "Disarm (hold 1 s)".into(), Do::Camera => "Take a picture".into(), Do::Grab => "Gripper: grab".into(), Do::Release => "Gripper: release".into(), Do::Channel(c) => format!("Channel {c} high while pressed") } }

impl JoyPanel {
    /// `alert` is called with a sentence when control ended without the user asking for it.
    pub fn new(ctx: &Rc<Ctx>, alert: impl Fn(&str) + 'static) -> Rc<Self> {
        let root = ui::vbox(8); let pick = gtk::DropDown::from_strings(&["No device"]); pick.set_hexpand(true); pick.set_widget_name("fly-joy-device"); let state = ui::wrapped("", &["heading"]);
        let go = HoldButton::new("Fly with the joystick"); go.set_size_request(-1, 40); go.add_css_class("danger-action"); go.set_widget_name("fly-joy-on"); let off = gtk::Button::builder().label("Stop: release all channels").css_classes(["suggested-action"]).visible(false).build(); off.set_widget_name("fly-joy-off");
        let flag = gtk::Button::builder().label("JOYSTICK ON").css_classes(["fly-joy-flag"]).valign(gtk::Align::Center).visible(false).tooltip_text("The joystick controls the vehicle. Click to release it").build(); flag.set_widget_name("fly-joy-flag");
        let me = Rc::new(Self { root, ctx: ctx.clone(), pick, devices: Default::default(), body: ui::vbox(6), state, go, off, joy: Default::default(), device: Default::default(), profile: Default::default(), bars: Default::default(), pressed: ui::label("", &["dim", "caption"]), vehicle: Cell::new(None), flag, filling: Cell::new(false), alert: Box::new(alert), say: std::sync::mpsc::channel() });
        let r = ui::hbox(6); r.append(&me.pick); let w = Rc::downgrade(&me); r.append(&ui::icon_button("view-refresh-symbolic", "Look for devices again", move |_| if let Some(m) = w.upgrade() { m.scan(); })); me.root.append(&r);
        for x in [me.state.upcast_ref::<gtk::Widget>(), me.go.upcast_ref(), me.off.upcast_ref(), me.body.upcast_ref()] { me.root.append(x); }
        let w = Rc::downgrade(&me); me.pick.connect_selected_notify(move |d| if let Some(m) = w.upgrade() { if !m.filling.get() { let i = d.selected() as usize; let dev = if i == 0 { None } else { m.devices.borrow().get(i - 1).cloned() }; m.choose(dev); } });
        let w = Rc::downgrade(&me); me.go.connect_confirmed(move |_| if let Some(m) = w.upgrade() { m.enable(); });
        for b in [&me.off, &me.flag] { let w = Rc::downgrade(&me); b.connect_clicked(move |_| if let Some(m) = w.upgrade() { m.disable(); }); }
        let w = Rc::downgrade(&me); me.root.connect_map(move |_| if let Some(m) = w.upgrade() { if m.joy.borrow().is_none() { m.scan(); } });
        // The window is complete once it is shown.
        let w = Rc::downgrade(&me); ctx.window.connect_map(move |win| if let Some(m) = w.upgrade() { if m.flag.parent().is_none() { if let Some(b) = find_bar(win.upcast_ref()) { b.pack_start(&m.flag); } } });
        ctx.window.connect_destroy(|_| joy::release_all()); ctx.window.connect_close_request(|_| glib::Propagation::Proceed);
        let w = Rc::downgrade(&me); glib::timeout_add_local(Duration::from_millis(50), move || { let Some(m) = w.upgrade() else { return glib::ControlFlow::Break }; m.tick(); glib::ControlFlow::Continue });
        me.show(); me
    }
    pub fn enabled(&self) -> bool { self.joy.borrow().as_ref().is_some_and(|j| j.enabled()) }
    fn scan(&self) {
        let d = joy::devices(); let names: Vec<String> = std::iter::once(if d.is_empty() { "No joystick found".to_string() } else { "Choose a joystick".into() }).chain(d.iter().map(|d| d.name.clone())).collect();
        self.filling.set(true); self.pick.set_model(Some(&gtk::StringList::new(&names.iter().map(String::as_str).collect::<Vec<_>>())));
        let i = self.device.borrow().as_ref().and_then(|c| d.iter().position(|x| x == c)); self.pick.set_selected(i.map_or(0, |i| i as u32 + 1)); self.filling.set(false); *self.devices.borrow_mut() = d;
    }
    fn choose(self: &Rc<Self>, d: Option<Device>) {
        *self.joy.borrow_mut() = None; *self.device.borrow_mut() = None;
        if let Some(d) = d { match joy::Evdev::open(&d.path) { Ok(s) => self.attach(d, Box::new(s)), Err(e) => self.ctx.error(&format!("{}: {e}. Your user may have to be in the group 'input'.", d.name)) } } self.show();
    }
    /// Uses this source as the device. Does not enable anything.
    pub fn attach(self: &Rc<Self>, d: Device, s: Box<dyn joy::Source>) {
        let p = saved(&self.ctx).remove(&d.name).unwrap_or_else(|| Profile::guess(&d.axes)); *self.profile.borrow_mut() = p.clone(); *self.device.borrow_mut() = Some(d); *self.joy.borrow_mut() = Some(Joystick::start(s, p)); self.show();
    }
    fn enable(self: &Rc<Self>) {
        let Some(v) = self.ctx.vehicle() else { return self.ctx.error("No vehicle connected") }; if crate::replay::is_replay(&self.ctx) { return self.ctx.error("This is a recording"); }
        if self.joy.borrow().is_none() { return; }
        let p = self.profile.borrow(); let ch: Vec<u8> = p.axes.iter().filter(|a| a.axis.is_some()).map(|a| a.channel).chain(p.buttons.values().filter_map(|d| if let Do::Channel(c) = d { Some(*c) } else { None })).collect(); drop(p); if ch.is_empty() { return self.ctx.error("Assign an axis to a channel first"); }
        let w = Rc::downgrade(self); let v2 = v.clone(); ui::set_text(&self.state, "Reading the channel limits from the vehicle…");
        self.ctx.run(move || joy::read_ends(&v2, &ch), move |c, e| { let Some(m) = w.upgrade() else { return }; if let Some(j) = &*m.joy.borrow() { let sink = joy::ToVehicle { v: v.clone(), say: m.say.0.clone() }; m.vehicle.set(Some(v.id)); j.enable(Box::new(sink), e); c.toast(&format!("Joystick controls vehicle {}", v.id.sys)); }; });
    }
    pub fn disable(&self) { if let Some(j) = &*self.joy.borrow() { if j.enabled() { j.disable(); self.ctx.toast("Joystick off, channels released"); } } }

    fn change(self: &Rc<Self>, f: impl FnOnce(&mut Profile)) {
        f(&mut self.profile.borrow_mut()); let p = self.profile.borrow().clone(); if let Some(j) = &*self.joy.borrow() { j.set_profile(p.clone()); }
        if let Some(d) = &*self.device.borrow() { let mut all = saved(&self.ctx); all.insert(d.name.clone(), p); if let Ok(s) = serde_json::to_string(&all) { self.ctx.save_config(|c| { c.extra.insert(KEY.into(), s); }); } }
    }
    fn show(self: &Rc<Self>) {
        while let Some(x) = self.body.first_child() { self.body.remove(&x); } self.bars.borrow_mut().clear(); let dev = self.device.borrow().clone(); self.go.set_sensitive(dev.is_some());
        let Some(dev) = dev else { ui::set_text(&self.state, "Choose a joystick or gamepad. Nothing is sent until you switch it on."); return };
        ui::set_text(&self.state, "Off. Check the bars, then hold the button."); let p = self.profile.borrow().clone(); let axes: Vec<String> = std::iter::once("None".to_string()).chain(dev.axes.iter().map(|a| joy::axis_name(*a))).collect(); let list = gtk::StringList::new(&axes.iter().map(String::as_str).collect::<Vec<_>>());
        for (i, m) in p.axes.iter().enumerate() {
            let b = ui::vbox(4); b.add_css_class("fly-joy-row"); let r = ui::hbox(6); let n = ui::label(&format!("{} {}", m.channel, NAMES.get(m.channel as usize - 1).copied().unwrap_or("")), &["heading"]); n.set_hexpand(true); r.append(&n);
            let a = gtk::DropDown::builder().model(&list).build(); a.set_selected(m.axis.and_then(|x| dev.axes.iter().position(|y| *y == x)).map_or(0, |i| i as u32 + 1)); let (w, ax) = (Rc::downgrade(self), dev.axes.clone()); a.connect_selected_notify(move |d| if let Some(p) = w.upgrade() { let x = (d.selected() as usize).checked_sub(1).and_then(|i| ax.get(i).copied()); p.change(|p| if let Some(m) = p.axes.get_mut(i) { m.axis = x; }); }); r.append(&a);
            let v = gtk::ToggleButton::builder().icon_name("object-flip-horizontal-symbolic").tooltip_text("Reverse").active(m.reverse).build(); let w = Rc::downgrade(self); v.connect_toggled(move |t| if let Some(p) = w.upgrade() { let on = t.is_active(); p.change(|p| if let Some(m) = p.axes.get_mut(i) { m.reverse = on; }); }); r.append(&v);
            if i >= 4 { let w = Rc::downgrade(self); let x = ui::icon_button("list-remove-symbolic", "Remove this channel", move |_| if let Some(p) = w.upgrade() { p.change(|p| { p.axes.remove(i); }); p.redraw(); }); r.append(&x); } b.append(&r);
            let r = ui::hbox(6); let bar = gtk::LevelBar::for_interval(0.0, 1.0); for o in ["low", "high", "full"] { bar.remove_offset_value(Some(o)); } bar.set_hexpand(true); bar.set_valign(gtk::Align::Center); let t = ui::label("–", &["numeric"]); t.set_width_chars(5); t.set_xalign(1.0); r.append(&bar); r.append(&t); b.append(&r); self.bars.borrow_mut().push(Bar { channel: m.channel, bar, text: t });
            let r = ui::hbox(6); for (l, v, tip, set) in [("Expo", m.expo, "Softer around the centre, in percent", (|m, v| m.expo = v) as fn(&mut AxisMap, f32)), ("Dead zone", m.deadzone, "Ignore small movements, in percent", |m, v| m.deadzone = v)] { r.append(&ui::label(l, &["dim", "caption"])); let s = gtk::SpinButton::with_range(0.0, if l == "Expo" { 100.0 } else { 50.0 }, 5.0); s.set_width_chars(2); s.set_hexpand(true); s.set_value((v * 100.0).round() as f64); s.set_tooltip_text(Some(tip)); let w = Rc::downgrade(self); s.connect_value_changed(move |s| if let Some(p) = w.upgrade() { let v = s.value() as f32 / 100.0; p.change(|p| if let Some(m) = p.axes.get_mut(i) { set(m, v); }); }); r.append(&s); } b.append(&r); self.body.append(&b);
        }
        let next = (5..=CHANNELS as u8).find(|c| !p.axes.iter().any(|a| a.channel == *c)); if let Some(c) = next { let w = Rc::downgrade(self); self.body.append(&ui::button(&format!("Add channel {c}"), &["flat"], move |_| if let Some(m) = w.upgrade() { m.change(|p| p.axes.push(AxisMap { channel: c, axis: None, reverse: false, expo: 0.0, deadzone: 0.0 })); m.redraw(); })); }
        self.body.append(&ui::label("Buttons", &["heading"])); if self.pressed.parent().is_none() { self.body.append(&self.pressed); }
        for (code, d) in &p.buttons { let r = ui::hbox(6); let l = ui::label(&format!("{}: {}", self.button_name(*code), describe(d)), &[]); l.set_hexpand(true); r.append(&l); let (w, c) = (Rc::downgrade(self), *code); r.append(&ui::icon_button("list-remove-symbolic", "Remove", move |_| if let Some(m) = w.upgrade() { m.change(|p| { p.buttons.remove(&c); }); m.redraw(); })); self.body.append(&r); }
        if !dev.buttons.is_empty() {
            let mut acts = vec![Do::Mode("RTL".into()), Do::Mode("HOLD".into())]; if let Some(v) = self.ctx.vehicle() { acts.extend(v.modes().into_iter().filter(|m| m.1 != "RTL" && m.1 != "HOLD").map(|m| Do::Mode(m.1))); } acts.extend([Do::Arm, Do::Disarm, Do::Camera, Do::Grab, Do::Release]); acts.extend((5..=12).map(Do::Channel));
            let names: Vec<String> = dev.buttons.iter().map(|b| self.button_name(*b)).collect(); let sl = |v: &[String]| gtk::DropDown::from_strings(&v.iter().map(String::as_str).collect::<Vec<_>>()); let (b, a) = (sl(&names), sl(&acts.iter().map(describe).collect::<Vec<_>>())); a.set_hexpand(true);
            let r = ui::hbox(6); r.append(&b); r.append(&a); let (w, codes) = (Rc::downgrade(self), dev.buttons.clone()); r.append(&ui::icon_button("list-add-symbolic", "Assign", move |_| if let (Some(m), Some(c), Some(d)) = (w.upgrade(), codes.get(b.selected() as usize).copied(), acts.get(a.selected() as usize).cloned()) { m.change(|p| { p.buttons.insert(c, d); }); m.redraw(); })); self.body.append(&r);
        }
    }
    fn redraw(self: &Rc<Self>) { let m = self.clone(); glib::idle_add_local_once(move || m.show()); }
    fn button_name(&self, c: u16) -> String { self.device.borrow().as_ref().and_then(|d| d.buttons.iter().position(|b| *b == c)).map_or(format!("Code {c}"), |i| format!("Button {}", i + 1)) }

    fn tick(self: &Rc<Self>) {
        while let Ok(e) = self.say.1.try_recv() { self.ctx.error(&format!("Joystick button: {e}")); }
        let on = self.enabled(); if self.flag.is_visible() != on {
            self.flag.set_visible(on); self.off.set_visible(on); self.go.set_visible(!on); if on { let n = self.vehicle.get().map_or(0, |v| v.sys); self.flag.set_label(&format!("JOYSTICK → {n}")); ui::set_text(&self.state, &format!("ON: the joystick controls vehicle {n}")); } else { ui::set_text(&self.state, "Off. Check the bars, then hold the button."); } ui::set_level(&self.state, if on { "danger" } else { "" });
        }
        let ended = self.joy.borrow().as_ref().and_then(|j| if j.shared.is_done() { Some((j.take_ended(), j.frames() > 0)) } else { None });
        if let Some((e, was)) = ended {
            *self.joy.borrow_mut() = None; *self.device.borrow_mut() = None; self.scan(); self.show();
            let t = match e { Some(Ended::Unplugged) => "Joystick unplugged", Some(Ended::VehicleGone) => "Joystick off: the vehicle was disconnected", _ => "Joystick stopped after an error" }; if was { (self.alert)(&format!("{t}. All channels are released.")); } else { self.ctx.toast(t); }
        }
        if !self.root.is_mapped() { return; } let Some((s, ch)) = self.joy.borrow().as_ref().map(|j| j.live()) else { return };
        for b in self.bars.borrow().iter() { let v = ch[b.channel as usize - 1]; if v == LEAVE { ui::set_text(&b.text, "–"); b.bar.set_value(0.0); } else { ui::set_text(&b.text, &v.to_string()); b.bar.set_value(((v as f64 - 1000.0) / 1000.0).clamp(0.0, 1.0)); } }
        let mut d: Vec<_> = s.buttons.iter().filter(|b| *b.1).map(|b| *b.0).collect(); d.sort(); ui::set_text(&self.pressed, &if d.is_empty() { "Press a button to see its number".into() } else { d.iter().map(|b| self.button_name(*b)).collect::<Vec<_>>().join(", ") });
    }
}
