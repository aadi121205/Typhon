//! Follow me: the button on the map, its settings, and the strip with the Stop button while it runs.
use crate::map::MapPane;
use gtk::prelude::*;
use gtk4 as gtk;
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use typhon_core::follow::{self, Following, Settings, Source};
use typhon_core::VehicleClass;
use typhon_map::{self as tm, LatLon};
use typhon_ui::{ui, Ctx};

const KEY: &str = "fly.follow";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved { pub source: String, pub height: f64, pub distance: f64, pub bearing: f64, pub relative: bool }
impl Default for Saved { fn default() -> Self { let d = Settings::default(); Self { source: "gpsd".into(), height: d.height_m as f64, distance: d.distance_m as f64, bearing: d.bearing_deg as f64, relative: d.relative } } }

pub struct FollowUi {
    ctx: Rc<Ctx>, map: Rc<MapPane>,
    pub button: gtk::MenuButton,
    /// Shown over the map while following.
    pub strip: gtk::Box, text: gtk::Label,
    status: gtk::Label, start: gtk::Button, stop: gtk::Button,
    run: RefCell<Option<Following>>, shown: Cell<Option<(f64, f64)>>,
}

impl FollowUi {
    pub fn new(ctx: &Rc<Ctx>, map: &Rc<MapPane>) -> Rc<Self> {
        let saved: Saved = ctx.config.borrow().extra.get(KEY).and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
        let button = gtk::MenuButton::builder().icon_name("system-users-symbolic").tooltip_text("Follow me: fly to where a GPS receiver on this computer is").direction(gtk::ArrowType::Left).build(); button.set_widget_name("fly-follow");
        let strip = ui::hbox(10); strip.add_css_class("map-overlay"); strip.add_css_class("fly-alert"); strip.add_css_class("warn"); strip.set_halign(gtk::Align::Start); strip.set_visible(false); strip.set_widget_name("fly-follow-strip");
        let text = ui::wrapped("", &["heading", "numeric"]); text.set_max_width_chars(36); strip.append(&text);
        let strip_stop = gtk::Button::builder().label("Stop following").css_classes(["destructive-action"]).valign(gtk::Align::Center).build(); strip_stop.set_widget_name("fly-follow-stop"); strip.append(&strip_stop);

        let b = ui::vbox(8); b.set_size_request(300, -1);
        b.append(&ui::label("Follow me", &["heading"]));
        b.append(&ui::wrapped("The vehicle goes where a GPS receiver is: yours, or a boat's. It must be armed, flying and in GUIDED (or FOLLOW).", &["dim", "caption"]));
        b.append(&ui::label("Receiver", &["dim", "caption"]));
        let source = gtk::Entry::builder().text(&saved.source).placeholder_text("gpsd, tcp:HOST:PORT or /dev/ttyUSB0:9600").width_chars(28).build(); source.set_widget_name("fly-follow-source"); b.append(&source);
        let spin = |label: &str, name: &str, lo: f64, hi: f64, v: f64| { let r = ui::hbox(8); let l = ui::label(label, &["dim"]); l.set_hexpand(true); r.append(&l); let s = gtk::SpinButton::with_range(lo, hi, 5.0); s.set_value(v); s.set_width_chars(4); s.set_widget_name(name); r.append(&s); b.append(&r); s };
        let height = spin("Height above home, m", "fly-follow-height", 0.0, 1000.0, saved.height);
        let distance = spin("Stay this far away, m", "fly-follow-distance", 0.0, 1000.0, saved.distance);
        let bearing = spin("Towards, degrees", "fly-follow-bearing", 0.0, 359.0, saved.bearing);
        let relative = gtk::CheckButton::builder().label("Degrees from the direction I move (180 is behind)").active(saved.relative).build(); if let Some(l) = relative.last_child().and_downcast::<gtk::Label>() { l.set_wrap(true); l.set_max_width_chars(32); } b.append(&relative);
        let start = gtk::Button::builder().label("Start following").css_classes(["suggested-action"]).build(); start.set_widget_name("fly-follow-start"); b.append(&start);
        let stop = gtk::Button::builder().label("Stop").css_classes(["destructive-action"]).visible(false).build(); b.append(&stop);
        let status = ui::wrapped("", &["caption"]); status.set_max_width_chars(36); status.set_widget_name("fly-follow-status"); b.append(&status);
        let pop = gtk::Popover::builder().child(&b).build(); button.set_popover(Some(&pop));

        let me = Rc::new(Self { ctx: ctx.clone(), map: map.clone(), button, strip, text, status, start, stop, run: Default::default(), shown: Cell::new(None) });
        for s in [&strip_stop, &me.stop] { let w = Rc::downgrade(&me); s.connect_clicked(move |_| if let Some(f) = w.upgrade() { if let Some(r) = f.run.borrow_mut().as_mut() { r.stop(); } }); }
        let w = Rc::downgrade(&me);
        me.start.connect_clicked(move |_| {
            let Some(f) = w.upgrade() else { return };
            height.update(); distance.update(); bearing.update();
            let k = Saved { source: source.text().trim().into(), height: height.value(), distance: distance.value(), bearing: bearing.value(), relative: relative.is_active() };
            let src: Source = match k.source.parse() { Ok(s) => s, Err(e) => return f.status.set_text(&e) };
            let Some(v) = f.ctx.vehicle() else { return f.status.set_text("No vehicle connected") };
            if crate::replay::is_replay(&f.ctx) { return f.status.set_text("This is a recording"); }
            let set = Settings { height_m: k.height as f32, distance_m: k.distance as f32, bearing_deg: k.bearing as f32, relative: k.relative };
            if let Ok(s) = serde_json::to_string(&k) { f.ctx.save_config(|c| { c.extra.insert(KEY.into(), s); }); }
            match follow::start(v, src, set) {
                Ok(r) => { *f.run.borrow_mut() = Some(r); pop.popdown(); f.tick(); }
                Err(e) => f.status.set_text(&e.to_string()),
            }
        });
        me
    }
    /// Shows what following is doing. Returns why it ended, once.
    pub fn tick(&self) -> Option<String> {
        let st = self.run.borrow().as_ref().map(|r| (r.status(), r.vehicle));
        let Some((st, vehicle)) = st else { return None };
        ui::set_text(&self.status, &st.text);
        let who = if self.ctx.hub.vehicle_ids().len() > 1 { format!("Vehicle {}: ", vehicle.sys) } else { String::new() };
        let rover = self.ctx.hub.snapshot(vehicle).is_some_and(|s| s.class == VehicleClass::Rover);
        ui::set_text(&self.text, &if st.sending { format!("{who}{}{}", st.text, if rover { "" } else { ". Keep watching the vehicle" }) } else { format!("{who}{}", st.text) });
        if st.position != self.shown.replace(st.position) {
            self.map.map.set_user_points(st.position.map(|(a, o)| tm::UserPoint { id: 1, pos: LatLon::new(a, o), label: "Receiver".into(), color: tm::overlay::OK, selected: false }).into_iter().collect());
        }
        self.strip.set_visible(!st.ended); self.start.set_visible(st.ended); self.stop.set_visible(!st.ended); self.button.set_css_classes(if st.ended { &[] } else { &["fly-recording"] });
        if !st.ended { return None; }
        self.run.borrow_mut().take(); self.shown.set(None); self.map.map.set_user_points(vec![]);
        Some(format!("{who}Follow me ended. {}", st.text))
    }
}
