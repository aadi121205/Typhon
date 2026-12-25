//! Persistent status bar: connection, vehicle, mode, arming, battery, GPS, EKF and pre-arm.
use crate::{ctx::Ctx, ui};
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use std::cell::RefCell;
use std::rc::Rc;
use typhon_core::{LinkState, VehicleState};
use typhon_widgets::HoldButton;

struct Chip { button: gtk::MenuButton, text: gtk::Label }
fn chip(tip: &str) -> Chip {
    let text = ui::label("–", &["numeric"]); let button = gtk::MenuButton::builder().child(&text).tooltip_text(tip).valign(gtk::Align::Center).build();
    button.add_css_class("status-chip"); button.update_property(&[gtk::accessible::Property::Label(tip)]); Chip { button, text }
}
impl Chip { fn set(&self, t: &str, level: &str) { ui::set_text(&self.text, t); ui::set_level(&self.button, level); } }
fn popover(child: &impl IsA<gtk::Widget>) -> gtk::Popover { ui::margins(child, 6); gtk::Popover::builder().child(child).build() }

pub fn build(ctx: &Rc<Ctx>) -> adw::HeaderBar {
    let bar = adw::HeaderBar::builder().show_title(false).build(); bar.add_css_class("topbar");
    let (link, vehicle, mode, arm) = (chip("Connection"), chip("Vehicle"), chip("Flight mode"), chip("Arm or disarm")); let (batt, gps, ekf) = (chip("Battery"), chip("GPS"), chip("Pre-arm checks and EKF"));
    for c in [&link, &vehicle, &mode, &arm] { bar.pack_start(&c.button); }
    let sim = ui::label("SIMULATION", &["sim-badge"]); sim.set_tooltip_text(Some("This vehicle is simulated: it has the parameters of ArduPilot's simulator")); sim.set_valign(gtk::Align::Center); sim.set_visible(false); bar.pack_start(&sim);
    // Asked once for every vehicle on every connection, so that a real vehicle never inherits the mark.
    let asked: Rc<RefCell<Option<(typhon_core::VehicleId, Vec<u32>)>>> = Default::default(); for c in [&ekf, &gps, &batt] { bar.pack_end(&c.button); }

    // Connection
    let lbox = ui::vbox(6); lbox.set_width_request(320); link.button.set_popover(Some(&popover(&lbox)));
    { let c = ctx.clone(); let b = lbox.clone(); link.button.connect_active_notify(move |m| if m.is_active() { fill_links(&c, &b); }); }
    // Vehicles
    let vbox = ui::vbox(4); vehicle.button.set_popover(Some(&popover(&vbox)));
    { let c = ctx.clone(); let b = vbox.clone(); vehicle.button.connect_active_notify(move |m| if m.is_active() { while let Some(x) = b.first_child() { b.remove(&x); } for id in c.hub.vehicle_ids() { if let Some(s) = c.hub.snapshot(id) { let (c2, m2) = (c.clone(), m.clone()); b.append(&ui::button(&format!("{}  {:?}  {}{}", id.sys, s.class, s.mode, if s.armed { "  ARMED" } else { "" }), &["flat"], move |_| { c2.select(id); m2.popdown(); })); } } }); }
    // Modes
    let mbox = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).max_children_per_line(3).min_children_per_line(3).homogeneous(true).row_spacing(4).column_spacing(4).build(); mode.button.set_popover(Some(&popover(&mbox)));
    { let c = ctx.clone(); let b = mbox.clone(); mode.button.connect_active_notify(move |m| if m.is_active() { b.remove_all(); let cur = c.state().map(|s| s.custom_mode); if let Some(v) = c.vehicle() { for (n, name) in v.modes() { let (c2, m2, nm) = (c.clone(), m.clone(), name.clone()); let x = ui::button(&name, &[], move |_| { m2.popdown(); let k = nm.clone(); c2.command("", move |v| v.set_mode(&k)); }); if Some(n) == cur { x.add_css_class("suggested-action"); } b.append(&x); } } }); }
    // Arming
    let abox = ui::vbox(8); abox.set_width_request(260); let why = ui::wrapped("", &["dim"]); let hold = HoldButton::new("Hold to arm"); let force = gtk::CheckButton::with_label("Skip pre-arm checks"); let cut = HoldButton::new("Hold to cut motors in flight"); cut.add_css_class("danger-action");
    let danger = ui::wrapped("The vehicle is airborne. It will fall.", &["danger"]); for w in [why.upcast_ref::<gtk::Widget>(), force.upcast_ref(), hold.upcast_ref(), danger.upcast_ref(), cut.upcast_ref()] { abox.append(w); } arm.button.set_popover(Some(&popover(&abox)));
    { let (c, f, m) = (ctx.clone(), force.clone(), arm.button.clone()); hold.connect_confirmed(move |h| { let Some(s) = c.state() else { return }; m.popdown(); let skip = f.is_active(); f.set_active(false); 
        // Do what the label promised when the hold began. The vehicle may have disarmed itself meanwhile, and a hold to disarm must never arm.
        match (h.label().contains("disarm"), s.armed) { (true, true) => c.command("Disarmed", |v| v.disarm(false)), (false, false) => c.command("Armed", move |v| v.arm(skip)), _ => c.error("The vehicle armed or disarmed while you held the button. Nothing was sent.") } }); }
    { let (c, m) = (ctx.clone(), arm.button.clone()); cut.connect_confirmed(move |_| { m.popdown(); c.command("Motors cut", |v| v.disarm(true)); }); }
    // Checks
    let kbox = ui::vbox(6); kbox.set_width_request(340); let ktext = ui::wrapped("", &[]); kbox.append(&ktext); { let c = ctx.clone(); kbox.append(&ui::button("Run checks again", &[], move |_| c.command("", |v| v.prearm_checks()))); } ekf.button.set_popover(Some(&popover(&kbox)));

    // Battery and GPS details
    let detail = |c: &Chip| { let b = ui::vbox(6); b.set_width_request(260); let l = ui::wrapped("", &["numeric"]); b.append(&l); c.button.set_popover(Some(&popover(&b))); l }; let (btext, gtext) = (detail(&batt), detail(&gps));
    let last = RefCell::new(String::new()); let out = bar.clone();
    ctx.on_state(&bar.clone(), move |c, st| {
        let links = c.hub.links();
        let key = st.filter(|s| !s.link_lost()).map(|s| (s.id, links.iter().map(|l| l.id).collect::<Vec<_>>()));
        if key.is_none() { sim.set_visible(false); *asked.borrow_mut() = None; } else if *asked.borrow() != key {
            sim.set_visible(false); *asked.borrow_mut() = key.clone(); let (sim, asked) = (sim.clone(), asked.clone());
            if let Some(v) = c.vehicle() { c.run(move || v.param("SIM_SPEEDUP").is_some() || v.read_param("SIM_SPEEDUP").is_ok(), move |_, yes| if *asked.borrow() == key { sim.set_visible(yes); }); }
        }
        let (t, l) = match (st, links.first()) {
            (_, None) => ("Connect".to_string(), "dim"),
            (Some(s), _) if s.link_lost() => (format!("LINK LOST {:.0} s", s.heartbeat_age), "danger"),
            (Some(s), _) => { let q = s.link_quality.unwrap_or(100.0); (format!("Link {q:.0}%"), if q >= 90.0 { "ok" } else if q >= 70.0 { "warn" } else { "danger" }) }
            (None, Some(l)) => match &l.state { LinkState::Down(_) => ("Retrying…".into(), "warn"), LinkState::Up => ("Waiting for vehicle…".into(), "dim"), _ => ("Connecting…".into(), "dim") },
        };
        link.set(&t, l); let lost = st.is_some_and(|s| s.link_lost()); if lost != bar.has_css_class("link-lost") { if lost { bar.add_css_class("link-lost") } else { bar.remove_css_class("link-lost") } }
        for w in [&vehicle, &mode, &arm, &batt, &gps, &ekf] { w.button.set_sensitive(st.is_some()); }
        let Some(s) = st else { for w in [&vehicle, &mode, &arm, &batt, &gps, &ekf] { w.set("–", "dim"); } return };
        vehicle.set(&format!("{:?} {}", s.class, s.id.sys), "dim"); mode.set(if s.mode.is_empty() { "–" } else { &s.mode }, "");
        arm.set(if s.armed { "ARMED" } else { "Disarmed" }, if s.armed { "danger" } else { "dim" });
        let air = s.airborne(); if !hold.is_holding() { hold.set_label(if s.armed { "Hold to disarm" } else { "Hold to arm" }); } hold.set_visible(!air); force.set_visible(!s.armed); cut.set_visible(air); danger.set_visible(air);
        ui::set_text(&why, match (s.armed, s.prearm_ok) { (true, _) => "Motors are live.", (false, Some(false)) => "Pre-arm checks are failing; arming will be refused.", _ => "Propellers will start." });
        let b = s.battery(); batt.set(&match b { Some(b) if b.no_pack() => "No battery".into(), Some(b) => format!("{} V  {}", ui::num(b.voltage, 1), b.remaining_pct.map(|p| format!("{p}%")).unwrap_or("–".into())), None => "–".into() }, match b.and_then(|b| b.remaining_pct) { _ if s.armed && b.is_some_and(|b| b.no_pack()) => "warn", None => "dim", Some(0..=15) => "danger", Some(16..=25) => "warn", _ if b.is_some_and(|b| b.voltage.is_none()) => "dim", _ => "ok" });
        match &s.gps { Some(g) => gps.set(&format!("{}  {}", g.fix_name(), g.sats.map(|n| n.to_string()).unwrap_or("–".into())), if g.fix < 3 { "danger" } else if g.sats.unwrap_or(0) < 8 || g.hdop.unwrap_or(0.0) > 1.5 { "warn" } else { "ok" }), None => gps.set("–", "dim") }
        if batt.button.is_active() { ui::set_text(&btext, &s.batteries.iter().map(|b| format!("Battery {}\n{} V   {} A   {}\nUsed {} mAh{}", b.id + 1, ui::num(b.voltage, 2), ui::num(b.current, 1), b.remaining_pct.map(|p| format!("{p}% left")).unwrap_or("charge unknown".into()), b.consumed_mah.map(|m| m.to_string()).unwrap_or("–".into()), if b.cells.len() > 1 { format!("\nCells {}", b.cells.iter().map(|c| format!("{c:.2}")).collect::<Vec<_>>().join("  ")) } else { String::new() })).collect::<Vec<_>>().join("\n\n")); }
        if gps.button.is_active() { ui::set_text(&gtext, &[("GPS 1", &s.gps), ("GPS 2", &s.gps2)].iter().filter_map(|(n, g)| g.as_ref().map(|g| format!("{n}: {}\n{} satellites, HDOP {}\nAccuracy {} m\n{:.7}, {:.7}\n{:.1} m above sea level", g.fix_name(), g.sats.map(|x| x.to_string()).unwrap_or("–".into()), ui::num(g.hdop, 2), ui::num(g.h_acc_m, 2), g.lat, g.lon, g.alt_msl))).collect::<Vec<_>>().join("\n\n")); }
        let e = s.ekf.as_ref(); let bad = e.is_some_and(|e| e.worst() >= 0.8 || !e.has_position());
        let (t, l) = if s.armed { if bad { ("EKF bad", "danger") } else if e.is_some_and(|e| e.worst() >= 0.5) { ("EKF marginal", "warn") } else { ("EKF good", "ok") } } else { match s.prearm_ok { Some(true) => ("Ready to arm", "ok"), Some(false) => ("Not ready", "warn"), None => ("Checks –", "dim") } }; ekf.set(t, l);
        if ekf.button.is_active() { let k = check_text(s); if *last.borrow() != k { ktext.set_text(&k); *last.borrow_mut() = k; } }
    });
    out
}

fn check_text(s: &VehicleState) -> String {
    let mut v = vec![]; let recent = typhon_core::now_us().saturating_sub(60_000_000); let mut p: Vec<_> = s.messages.iter().rev().filter(|m| m.time_us > recent && m.text.starts_with("PreArm")).map(|m| m.text.trim_start_matches("PreArm: ").to_string()).collect(); let mut seen = std::collections::HashSet::new(); p.retain(|x| seen.insert(x.clone()));
    if s.prearm_ok == Some(false) && !s.armed { v.push(if p.is_empty() { "Not ready to arm. Waiting for the vehicle to say why.".into() } else { format!("Not ready to arm:\n{}", p.iter().map(|x| format!("• {x}")).collect::<Vec<_>>().join("\n")) }); } else if s.prearm_ok == Some(true) { v.push("Pre-arm checks pass.".into()); }
    let u = s.unhealthy(); if !u.is_empty() { v.push(format!("Unhealthy: {}", u.join(", "))); }
    if let Some(e) = &s.ekf { v.push(format!("EKF variance (below 0.5 is good)\nvelocity {:.2}   position {:.2}   height {:.2}   compass {:.2}", e.velocity, e.pos_horiz, e.pos_vert, e.compass)); }
    if let Some(x) = &s.vibration { v.push(format!("Vibration (below 30 is good)\nx {:.0}   y {:.0}   z {:.0}   clips {}", x.x, x.y, x.z, x.clips.iter().map(|c| *c as u64).sum::<u64>())); } v.join("\n\n")
}
fn fill_links(ctx: &Rc<Ctx>, b: &gtk::Box) {
    while let Some(x) = b.first_child() { b.remove(&x); }
    let refill = { let (c, b) = (ctx.clone(), b.clone()); move || { let (c, b) = (c.clone(), b.clone()); gtk::glib::idle_add_local_once(move || fill_links(&c, &b)); } };
    for l in ctx.hub.links() {
        let r = ui::hbox(8); let t = ui::vbox(0); t.set_hexpand(true); t.append(&ui::label(&l.spec.to_string(), &[])); t.append(&ui::wrapped(&match &l.state { LinkState::Up => format!("Connected, {} kB received", l.rx_bytes / 1000), LinkState::Down(e) => format!("Retrying: {e}"), LinkState::Connecting => "Connecting…".into(), LinkState::Closed => "Closed".into() }, &["dim", "caption"]));
        r.append(&t); let (c, f) = (ctx.clone(), refill.clone()); r.append(&ui::button("Disconnect", &[], move |_| { c.hub.disconnect(l.id); f(); })); b.append(&r); b.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    }
    let e = gtk::Entry::builder().placeholder_text("udp:14550, tcp:host:5760, /dev/ttyACM0:115200").activates_default(true).hexpand(true).build(); if let Some(r) = ctx.config.borrow().connections.first() { e.set_text(r); }
    let go = { let (c, e, f) = (ctx.clone(), e.downgrade(), refill.clone()); move || { let Some(e) = e.upgrade() else { return }; c.connect(e.text().trim()); f(); } }; let g2 = go.clone(); e.connect_activate(move |_| g2()); let r = ui::hbox(6); r.append(&e); r.append(&ui::button("Connect", &["suggested-action"], move |_| go())); b.append(&r);
    let mut v: Vec<(String, String)> = typhon_firmware::ports::list().into_iter().map(|p| (format!("{}:115200", p.stable_path().display()), port_text(&p))).collect();
    for r in ctx.config.borrow().connections.iter() { if !v.iter().any(|x| x.0 == *r) { v.push((r.clone(), "Recent".into())); } }
    for (s, d) in v.into_iter().take(12) { let r = ui::vbox(0); r.append(&ui::label(&s, &[])); r.append(&ui::label(&d, &["dim", "caption"])); let x = gtk::Button::builder().child(&r).css_classes(["flat"]).build(); let (c, f) = (ctx.clone(), refill.clone()); x.connect_clicked(move |_| { c.connect(&s); f(); }); b.append(&x); }
}
fn port_text(p: &typhon_firmware::ports::PortInfo) -> String { let mut t = format!("{}: {}", p.path.display(), p.product.as_deref().unwrap_or(p.kind.label())); for i in &p.issues { t.push_str(&format!(". {i}")); } t }
