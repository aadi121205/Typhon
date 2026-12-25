//! Find, set up and update the devices on the CAN bus: GPS, compass, ESCs, power modules.
//!
//! The open bus and what was read from it live in a session outside the view, because the view is rebuilt whenever the
//! vehicle's parameters change and a firmware update has to survive that.
use crate::form::{actions, dropdown, every, named_button, plain_row, View};
use gtk4 as gtk;
use gtk::{glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};
use typhon_core::can::{self, value_text, Can, Node, NodeParam};
use typhon_core::VehicleId;
use typhon_ui::{ui, Ctx};

/// A long job on one node.
struct Job { node: u8, what: &'static str, done: u64, total: u64, cancel: Arc<AtomicBool> }
#[derive(Default)]
struct Session {
    vid: Option<VehicleId>, bus: u8, can: Option<Arc<Can>>, opening: bool, error: Option<String>, tried: Option<Instant>,
    selected: Option<u8>, params: BTreeMap<u8, Vec<NodeParam>>, /// Edits not yet written, as typed.
    staged: BTreeMap<(u8, String), String>, job: Option<Job>, /// Outcome of the last job: node, text, level.
    said: Option<(u8, String, &'static str)>, /// Bumps when the parameters shown must be rebuilt.
    version: u64, seen: Option<Instant>,
}
thread_local!(static SESSION: Rc<RefCell<Session>> = Rc::new(RefCell::new(Session { bus: 1, ..Default::default() })));
fn session() -> Rc<RefCell<Session>> { SESSION.with(Rc::clone) }

/// Stopping the bus waits for its thread: not on the main thread.
fn close(c: Option<Arc<Can>>) { if let Some(c) = c { std::thread::spawn(move || drop(c)); } }

fn health(n: &Node) -> (&'static str, &'static str) {
    if !n.online { return ("Offline", "dim"); }
    match (n.status.mode, n.status.health) {
        (can::MODE_SOFTWARE_UPDATE, _) => ("Updating", "warn"), (can::MODE_INITIALIZATION, 0) => ("Starting", "warn"), (can::MODE_MAINTENANCE, 0) => ("Maintenance", "warn"),
        (_, can::HEALTH_OK) => ("Healthy", "ok"), (_, can::HEALTH_WARNING) => ("Warning", "warn"), (_, can::HEALTH_ERROR) => ("Error", "danger"), _ => ("Critical", "danger"),
    }
}
fn uptime(s: u32) -> String { if s >= 3600 { format!("{} h {} min", s / 3600, s / 60 % 60) } else if s >= 60 { format!("{} min", s / 60) } else { format!("{s} s") } }
fn title(n: &Node) -> String { n.info.as_ref().map(|i| i.name.clone()).filter(|t| !t.is_empty()).unwrap_or_else(|| format!("Node {}", n.id)) }
fn software(n: &Node) -> String { n.info.as_ref().map_or("–".into(), |i| format!("{}.{}{}", i.sw_major, i.sw_minor, if i.sw_flags & 1 != 0 { format!(" ({:08x})", i.vcs_commit) } else { String::new() })) }

struct NodeRow { id: u8, row: gtk::ListBoxRow, name: gtk::Label, sub: gtk::Label, health: gtk::Label }
struct Ui {
    m: Rc<crate::model::Model>, s: Rc<RefCell<Session>>, off: gtk::Box, enable: gtk::Button, status: gtk::Label, retry: gtk::Button,
    job: gtk::Box, job_text: gtk::Label, job_bar: gtk::ProgressBar, devices: gtk::Box, list: gtk::ListBox, rows: RefCell<Vec<NodeRow>>, none: gtk::Label,
    detail: gtk::Box, built: RefCell<String>, facts: RefCell<Vec<gtk::Label>>, buttons: RefCell<Vec<gtk::Widget>>, write: RefCell<Option<(gtk::Label, gtk::Button, gtk::Button)>>, syncing: Cell<bool>,
}

/// The two lists sit inside cards and take their colour.
fn css() {
    thread_local!(static DONE: Cell<bool> = const { Cell::new(false) }); if DONE.replace(true) { return; }
    let p = gtk::CssProvider::new(); p.load_from_string("#can-nodes, #can-params { background: transparent; }");
    if let Some(d) = gtk::gdk::Display::default() { gtk::style_context_add_provider_for_display(&d, &p, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 12); }
}

pub fn build(v: &Rc<View>) {
    css(); let m = v.m.clone(); let s = session();
    let vid = m.vid.get();
    { let mut x = s.borrow_mut(); if x.vid != vid { close(x.can.take()); if let Some(j) = &x.job { j.cancel.store(true, Relaxed); } let bus = x.bus; *x = Session { vid, bus, ..Default::default() }; } x.seen = Some(Instant::now()); }

    let card = v.card("", ""); let status = ui::wrapped("", &[]); status.set_widget_name("can-status"); status.set_hexpand(true);
    let top = ui::hbox(10); top.add_css_class("form-row"); top.append(&status);
    let buses: Vec<u8> = (1..=3).filter(|n| m.has(&format!("CAN_P{n}_DRIVER"))).collect();
    let retry = named_button("can-retry", "Try again", &[], |_| { let s = session(); let mut x = s.borrow_mut(); x.tried = None; x.error = None; }); retry.set_visible(false); retry.set_valign(gtk::Align::Center); top.append(&retry);
    if buses.len() > 1 {
        let d = dropdown(&buses.iter().map(|b| format!("CAN{b}")).collect::<Vec<_>>()); d.set_widget_name("can-bus"); d.set_valign(gtk::Align::Center);
        let now = s.borrow().bus; d.set_selected(buses.iter().position(|b| *b == now).unwrap_or(0) as u32);
        let (b, mm) = (buses.clone(), m.clone());
        d.connect_selected_notify(move |d| { let Some(&bus) = b.get(d.selected() as usize) else { return }; let s = session(); let mut x = s.borrow_mut(); if x.bus == bus { return; }
            if x.job.is_some() { drop(x); if let Some(c) = mm.try_ctx() { c.error("Wait until the running job has ended"); } return; }
            close(x.can.take()); let vid = x.vid; *x = Session { vid, bus, seen: Some(Instant::now()), ..Default::default() }; });
        top.append(&d);
    }
    card.append(&top);
    let bus = { let mut x = s.borrow_mut(); if !buses.contains(&x.bus) { x.bus = buses.first().copied().unwrap_or(1); } x.bus };

    // CAN switched off: explain, and offer to switch it on.
    let off = v.card("Switch CAN on", "CAN is a two-wire bus that connects smart devices: GPS and compass units, speed controllers, power modules, airspeed sensors. To use them the autopilot has to run the bus with the DroneCAN protocol. The change takes effect after a restart.");
    let k = m.clone();
    let b = named_button("can-enable", &format!("Switch CAN{bus} on"), &["suggested-action"], move |b| {
        if k.armed() { return k.ctx().error("Disarm the vehicle first"); }
        b.set_sensitive(false); let w = b.downgrade(); let bus = session().borrow().bus;
        // One driver serves all ports that name it.
        let items = [(format!("CAN_P{bus}_DRIVER"), 1.0), ("CAN_D1_PROTOCOL".to_string(), 1.0)].into_iter().filter(|(n, _)| k.has(n)).collect();
        let mm = k.clone();
        k.write(items, move |c, r| { let bad: Vec<_> = r.iter().filter_map(|x| x.2.as_ref().err().cloned()).collect(); if bad.is_empty() { mm.need_reboot(&format!("CAN{bus} switched on")); c.toast("CAN switched on. Restart the autopilot to start the bus."); } else { c.error(&bad.join("; ")); if let Some(b) = w.upgrade() { b.set_sensitive(true); } } });
    });
    actions(&off, &[b.upcast_ref()]);

    let job = v.card("", ""); let job_text = ui::wrapped("", &[]); job_text.set_widget_name("can-job"); job_text.set_hexpand(true);
    let job_bar = gtk::ProgressBar::new(); job_bar.set_widget_name("can-progress"); job_bar.set_show_text(true);
    let stop = named_button("can-cancel", "Stop", &[], |_| { if let Some(j) = &session().borrow().job { j.cancel.store(true, Relaxed); } }); stop.set_valign(gtk::Align::Center);
    let col = ui::vbox(6); col.set_hexpand(true); col.append(&job_text); col.append(&job_bar); let row = ui::hbox(12); row.add_css_class("form-row"); row.append(&col); row.append(&stop); job.append(&row);

    let devices = v.card("Devices", ""); let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::Browse).build(); list.set_widget_name("can-nodes"); devices.append(&list);
    let none = ui::wrapped("", &["dim"]); none.set_widget_name("can-none"); none.add_css_class("form-row"); devices.append(&none);
    let detail = ui::vbox(12); v.root.append(&detail);

    let u = Rc::new(Ui { m: m.clone(), s: s.clone(), off, enable: b, status, retry, job, job_text, job_bar, devices, list: list.clone(), rows: Default::default(), none, detail, built: Default::default(), facts: Default::default(), buttons: Default::default(), write: Default::default(), syncing: Cell::new(false) });
    { let w = Rc::downgrade(&u); list.connect_row_selected(move |_, r| { let Some(u) = w.upgrade() else { return }; if u.syncing.get() { return; } let id = r.and_then(|r| u.rows.borrow().iter().find(|x| &x.row == r).map(|x| x.id)); if id.is_some() { u.s.borrow_mut().selected = id; render(&u); } }); }
    render(&u);
    // On the root, which is always shown: the cards are hidden until there is something in them.
    let u2 = u.clone(); every(&v.root, 250, move || { u2.s.borrow_mut().seen = Some(Instant::now()); open(&u2); render(&u2); });
    open(&u);
}

/// Open the bus when there is none, and close it some seconds after the section was left.
fn open(u: &Rc<Ui>) {
    let Some(c) = u.m.try_ctx() else { return }; let Some(v) = c.vehicle() else { return };
    if switched_off(u, u.s.borrow().bus) { return; }
    let bus = { let mut x = u.s.borrow_mut(); if x.can.is_some() || x.opening || x.tried.is_some_and(|t| t.elapsed() < Duration::from_secs(5)) { return; } x.opening = true; x.bus };
    let vid = v.id;
    c.run(move || Can::open(&v, bus), move |_, r| {
        let s = session(); let mut x = s.borrow_mut(); x.opening = false; x.tried = Some(Instant::now());
        if x.vid != Some(vid) || x.bus != bus { if let Ok(c) = r { close(Some(Arc::new(c))); } x.tried = None; return; }
        match r { Ok(c) => { x.can = Some(Arc::new(c)); x.error = None; watch(); } Err(e) => x.error = Some(e.to_string()) }
    });
}
/// Ends the forwarding when the section has not been on screen for a while.
fn watch() {
    glib::timeout_add_local(Duration::from_secs(1), || {
        let s = session(); let mut x = s.borrow_mut(); if x.can.is_none() { return glib::ControlFlow::Break; }
        if x.job.is_none() && x.seen.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) { close(x.can.take()); x.tried = None; return glib::ControlFlow::Break; }
        glib::ControlFlow::Continue
    });
}

fn render(u: &Rc<Ui>) {
    let bus = u.s.borrow().bus; let off = switched_off(u, bus); u.off.set_visible(off);
    if off { close(u.s.borrow_mut().can.take()); }
    let (can, error, opening) = { let x = u.s.borrow(); (x.can.clone(), x.error.clone(), x.opening) };
    if off { let t = format!("Switch CAN{bus} on"); if u.enable.label().as_deref() != Some(t.as_str()) { u.enable.set_label(&t); u.enable.set_sensitive(true); } }
    let nodes = can.as_ref().map(|c| c.nodes()).unwrap_or_default();
    let restart = !u.m.reboot.borrow().is_empty();
    let text = match (&can, &error) {
        _ if off => format!("CAN{bus} is switched off."),
        (_, Some(e)) if can.is_none() => format!("{e}{}", if restart { " A restart is still waiting: use the button above." } else { "" }),
        (Some(_), _) => { let n = nodes.iter().filter(|n| n.online).count(); format!("Listening on CAN{bus}: {n} device{} answering.", if n == 1 { "" } else { "s" }) }
        _ if opening => format!("Opening CAN{bus}…"), _ => "Waiting for the vehicle…".into(),
    };
    ui::set_text(&u.status, &text); ui::set_level(&u.status, if !off && can.is_none() && error.is_some() { "warn" } else { "" });
    u.retry.set_visible(!off && can.is_none() && error.is_some());

    // The running job.
    { let x = u.s.borrow(); u.job.set_visible(x.job.is_some());
        if let Some(j) = &x.job {
            let pct = (j.done * 100).checked_div(j.total);
            let stopping = j.cancel.load(Relaxed);
            ui::set_text(&u.job_text, &match (j.what, pct) {
                _ if stopping => "Stopping…".into(), ("update", Some(100)) => format!("Node {}: all sent. Waiting for the device to start the new firmware.", j.node),
                ("update", _) => format!("Sending firmware to node {}. Keep the vehicle powered.", j.node), ("read", _) => format!("Reading parameters of node {}: {} so far…", j.node, j.done), _ => format!("Writing to node {}…", j.node) });
            u.job_bar.set_visible(j.what == "update"); if j.total > 0 { u.job_bar.set_fraction(j.done as f64 / j.total as f64); u.job_bar.set_text(Some(&format!("{} of {} kB", j.done / 1024, j.total.div_ceil(1024)))); }
        }
    }

    // Node list.
    u.devices.set_visible(can.is_some());
    let ids: Vec<u8> = nodes.iter().map(|n| n.id).collect();
    if ids != u.rows.borrow().iter().map(|r| r.id).collect::<Vec<_>>() {
        u.syncing.set(true); while let Some(r) = u.list.first_child() { u.list.remove(&r); }
        let rows: Vec<NodeRow> = ids.iter().map(|&id| {
            let name = ui::label("", &["heading"]); name.set_ellipsize(gtk::pango::EllipsizeMode::End); let sub = ui::label("", &["dim", "caption"]); sub.set_ellipsize(gtk::pango::EllipsizeMode::End);
            let left = ui::vbox(0); left.set_hexpand(true); left.append(&name); left.append(&sub); let health = ui::label("", &[]); let b = ui::hbox(12); b.add_css_class("form-row"); b.append(&left); b.append(&health);
            let row = gtk::ListBoxRow::builder().child(&b).build(); row.set_widget_name(&format!("can-node:{id}")); u.list.append(&row); NodeRow { id, row, name, sub, health }
        }).collect();
        *u.rows.borrow_mut() = rows; u.syncing.set(false);
    }
    let autopilot = u.m.get("CAN_D1_UC_NODE").map(|v| v as u8);
    { let selected = { let mut x = u.s.borrow_mut(); if x.selected.is_none_or(|s| !ids.contains(&s)) { x.selected = ids.iter().copied().find(|i| Some(*i) != autopilot).or(ids.first().copied()); } x.selected };
        for (r, n) in u.rows.borrow().iter().zip(&nodes) {
            ui::set_text(&r.name, &if Some(n.id) == autopilot { format!("Autopilot ({})", title(n)) } else { title(n) });
            ui::set_text(&r.sub, &format!("Node {} · software {} · {}", n.id, software(n), if n.online { format!("up {}", uptime(n.status.uptime_sec)) } else { format!("silent for {}", uptime(n.age as u32)) }));
            let (t, l) = health(n); ui::set_text(&r.health, t); ui::set_level(&r.health, l);
            if Some(r.id) == selected && u.list.selected_row().as_ref() != Some(&r.row) { u.syncing.set(true); u.list.select_row(Some(&r.row)); u.syncing.set(false); }
        }
    }
    u.list.set_visible(!nodes.is_empty());
    let asking = can.as_ref().is_some_and(|c| c.allocation_requests()); let heard = can.as_ref().map_or(0, |c| c.frames());
    // ArduPilot itself is a node, so a bus with nothing wired to it still shows one.
    let alone = nodes.iter().all(|n| Some(n.id) == autopilot);
    let none = if !alone { if asking { "A device without a node number is asking for one. The autopilot gives numbers out; if it stays like this, restart the device.".to_string() } else { String::new() } } else {
        format!("{}{}. Check that:\n• the device is powered,\n• CAN H goes to CAN H and CAN L to CAN L,\n• both ends of the bus have a 120 Ω termination,\n• the device and CAN_P{bus}_BITRATE use the same speed (normally 1000000),\n• it speaks DroneCAN (CAN_D1_PROTOCOL = 1).",
            if nodes.is_empty() { "No devices heard" } else { "Only the autopilot itself is on the bus" }, if asking { ", and a device without a node number is asking for one" } else if nodes.is_empty() && heard > 0 { " yet, although there is traffic" } else { "" })
    };
    u.none.set_visible(!none.is_empty()); ui::set_text(&u.none, &none);
    render_detail(u, &nodes, autopilot);
}
fn switched_off(u: &Ui, bus: u8) -> bool { u.m.get(&format!("CAN_P{bus}_DRIVER")) == Some(0.0) }

fn render_detail(u: &Rc<Ui>, nodes: &[Node], autopilot: Option<u8>) {
    let node = { let x = u.s.borrow(); x.selected.and_then(|i| nodes.iter().find(|n| n.id == i)).cloned() };
    let Some(n) = node else { u.detail.set_visible(false); u.built.borrow_mut().clear(); return }; u.detail.set_visible(true);
    let (key, busy) = { let x = u.s.borrow(); (format!("{} {} {} {}", n.id, x.version, autopilot == Some(n.id), n.info.is_some()), x.job.is_some()) };
    if *u.built.borrow() != key { *u.built.borrow_mut() = key; build_detail(u, &n, autopilot == Some(n.id)); }
    let (t, _) = health(&n);
    // For ArduPilot peripherals the two hardware numbers together are the board number of the firmware.
    let hw = n.info.as_ref().map_or("–".into(), |i| { let board = u16::from_be_bytes([i.hw_major, i.hw_minor]); format!("{}.{}{}", i.hw_major, i.hw_minor, if autopilot != Some(n.id) && i.name.starts_with("org.ardupilot.") { format!(" (board {board})") } else { String::new() }) });
    let uid = n.info.as_ref().map_or("–".into(), |i| i.unique_id.iter().map(|b| format!("{b:02x}")).collect());
    let values = [n.id.to_string(), format!("{t}{}", if n.status.vendor_code != 0 { format!(", vendor status 0x{:04x}", n.status.vendor_code) } else { String::new() }), software(&n), hw, uid,
        if n.restarts > 0 { format!("{} (restarted {} time{})", uptime(n.status.uptime_sec), n.restarts, if n.restarts == 1 { "" } else { "s" }) } else { uptime(n.status.uptime_sec) }];
    for (l, v) in u.facts.borrow().iter().zip(values) { ui::set_text(l, &v); }
    let may = !busy && n.online && !u.m.armed();
    for b in u.buttons.borrow().iter() { let on = if b.widget_name() == "can-read" { !busy && n.online } else { may }; if b.is_sensitive() != on { b.set_sensitive(on); } }
    if let Some((count, revert, write)) = u.write.borrow().as_ref() {
        let x = u.s.borrow(); let mine: Vec<_> = x.staged.iter().filter(|(k, _)| k.0 == n.id).collect();
        let bad = mine.iter().any(|((_, name), t)| x.params.get(&n.id).and_then(|p| p.iter().find(|p| &p.name == name)).is_none_or(|p| can::parse_value(p, t).is_err()));
        ui::set_text(count, &if bad { "A value is not valid".into() } else if mine.is_empty() { String::new() } else { format!("{} change{} not written", mine.len(), if mine.len() == 1 { "" } else { "s" }) });
        revert.set_sensitive(!mine.is_empty() && !busy); write.set_sensitive(!mine.is_empty() && !bad && may);
    }
}

fn build_detail(u: &Rc<Ui>, n: &Node, is_autopilot: bool) {
    while let Some(c) = u.detail.first_child() { u.detail.remove(&c); }
    u.facts.borrow_mut().clear(); u.buttons.borrow_mut().clear(); *u.write.borrow_mut() = None;
    let id = n.id;
    let card = |heading: &str| { let b = ui::vbox(0); b.add_css_class("setup-card"); let h = ui::label(heading, &["heading"]); h.add_css_class("card-head"); h.set_ellipsize(gtk::pango::EllipsizeMode::End); b.append(&h); u.detail.append(&b); b };
    let about = card(&title(n)); about.set_widget_name("can-about");
    let grid = gtk::Grid::builder().column_spacing(16).row_spacing(3).build(); grid.add_css_class("card-actions");
    for (i, name) in ["Node number", "State", "Software", "Hardware", "Unique id", "Running for"].iter().enumerate() {
        let v = ui::label("", &["numeric"]); v.set_selectable(true); v.set_ellipsize(gtk::pango::EllipsizeMode::End); v.set_hexpand(true); v.set_focusable(false); grid.attach(&ui::label(name, &["dim"]), 0, i as i32, 1, 1); grid.attach(&v, 1, i as i32, 1, 1); u.facts.borrow_mut().push(v);
    }
    about.append(&grid);
    if let Some((_, text, level)) = u.s.borrow().said.as_ref().filter(|s| s.0 == id) { let l = ui::wrapped(text, &["note"]); l.add_css_class(level); l.add_css_class("form-row"); l.set_widget_name("can-said"); about.append(&l); }
    if is_autopilot {
        let l = ui::wrapped("This is the autopilot itself. Set it up with the other sections of this page.", &["dim"]); l.add_css_class("form-row"); about.append(&l); return;
    }
    if u.m.armed() { let l = ui::wrapped("The vehicle is armed: devices can be looked at but not changed.", &["warn", "form-row"]); about.append(&l); }
    let w = Rc::downgrade(u);
    let restart = named_button("can-restart", "Restart device", &[], move |_| { let Some(u) = w.upgrade() else { return }; let w = Rc::downgrade(&u);
        u.m.ctx().confirm(&format!("Restart node {id}?"), "The device stops working for a few seconds.", "Restart", true, move |_| if let Some(u) = w.upgrade() { run(&u, id, "write", move |c, _| c.restart(id), "The device is restarting."); }); });
    let w = Rc::downgrade(u);
    let reset = named_button("can-reset", "Reset to defaults", &["destructive-action"], move |_| { let Some(u) = w.upgrade() else { return }; let w = Rc::downgrade(&u);
        u.m.ctx().confirm(&format!("Reset all parameters of node {id}?"), "Every setting of this device goes back to its default. This cannot be undone.", "Reset", true, move |_| if let Some(u) = w.upgrade() { run(&u, id, "write", move |c, _| { c.erase(id) }, "Defaults restored. Restart the device to use them."); forget(&u, id); }); });
    actions(&about, &[restart.upcast_ref(), reset.upcast_ref()]);
    u.buttons.borrow_mut().extend([restart.upcast::<gtk::Widget>(), reset.upcast()]);

    build_params(u, &card("Parameters"), id);

    let fw = card("Firmware");
    let choose = named_button("can-update", "Choose file…", &[], { let w = Rc::downgrade(u); move |_| {
        let Some(u) = w.upgrade() else { return }; let c = u.m.ctx(); let f = gtk::FileFilter::new(); f.set_name(Some("Device firmware (.bin)")); f.add_pattern("*.bin");
        let d = gtk::FileDialog::builder().title("Firmware for the device").default_filter(&f).build(); let w = w.clone();
        d.open(Some(&c.window), gtk::gio::Cancellable::NONE, move |r| if let (Some(u), Some(p)) = (w.upgrade(), r.ok().and_then(|f| f.path())) { offer(&u, id, p); });
    } });
    plain_row(&fw, "Update the device's program", "Use the .bin file made for exactly this device, for example from firmware.ardupilot.org under AP_Periph.", &choose);
    // Lets tests hand over a file without the dialog of the desktop.
    { let e = gtk::Entry::builder().visible(false).build(); e.set_widget_name("can-path"); fw.append(&e); let w = Rc::downgrade(u); e.connect_activate(move |e| if let Some(u) = w.upgrade() { offer(&u, id, e.text().to_string().into()); }); }
    u.buttons.borrow_mut().push(choose.upcast());
}

fn build_params(u: &Rc<Ui>, card: &gtk::Box, id: u8) {
    let params = u.s.borrow().params.get(&id).cloned();
    let Some(params) = params else {
        let w = Rc::downgrade(u); let read = named_button("can-read", "Read parameters", &["suggested-action"], move |_| if let Some(u) = w.upgrade() { read(&u, id); });
        plain_row(card, "The settings stored in the device", "", &read); u.buttons.borrow_mut().push(read.upcast()); return;
    };
    let search = gtk::SearchEntry::builder().placeholder_text(format!("Search {} parameters", params.len())).hexpand(true).build(); search.set_widget_name("can-search");
    let count = ui::label("", &["dim"]); count.set_widget_name("can-changes");
    let revert = named_button("can-revert", "Revert", &[], { let w = Rc::downgrade(u); move |_| if let Some(u) = w.upgrade() { let mut x = u.s.borrow_mut(); x.staged.retain(|k, _| k.0 != id); x.version += 1; } });
    let write = named_button("can-write", "Write and save", &["suggested-action"], { let w = Rc::downgrade(u); move |_| if let Some(u) = w.upgrade() { write_staged(&u, id); } });
    let bar = ui::hbox(8); bar.add_css_class("card-actions"); bar.append(&search); bar.append(&count); bar.append(&revert); bar.append(&write); card.append(&bar);
    *u.write.borrow_mut() = Some((count, revert, write));

    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).build(); list.set_widget_name("can-params");
    for p in &params {
        let name = ui::label(&p.name, &["param-name"]); name.set_ellipsize(gtk::pango::EllipsizeMode::End); name.set_hexpand(true); name.set_xalign(0.0);
        let d = value_text(&p.default); let range = if p.min != can::Value::Empty && p.max != can::Value::Empty { format!("{} to {}", value_text(&p.min), value_text(&p.max)) } else { String::new() };
        let hint = ui::label(&if d.is_empty() { String::new() } else { format!("default {d}") }, &["dim", "caption"]); hint.set_ellipsize(gtk::pango::EllipsizeMode::End); hint.set_max_width_chars(20);
        let e = gtk::Entry::builder().width_chars(12).max_width_chars(14).xalign(1.0).build(); e.add_css_class("numeric"); e.set_widget_name(&format!("can-entry:{}", p.name)); e.update_property(&[gtk::accessible::Property::Label(&p.name)]);
        let typed = u.s.borrow().staged.get(&(id, p.name.clone())).cloned(); e.set_text(&typed.unwrap_or_else(|| value_text(&p.value)));
        let b = ui::hbox(12); b.add_css_class("form-row"); b.append(&name); b.append(&hint); b.append(&e); if !range.is_empty() { b.set_tooltip_text(Some(&format!("{}\nRange {range}", p.name))); }
        let row = gtk::ListBoxRow::builder().child(&b).activatable(false).build(); list.append(&row);
        let (p, w, rw) = (p.clone(), Rc::downgrade(u), b.downgrade());
        let mark = move |e: &gtk::Entry, changed: bool, ok: bool| { if let Some(b) = rw.upgrade() { if changed { b.add_css_class("param-changed") } else { b.remove_css_class("param-changed") } } if ok { e.remove_css_class("error") } else { e.add_css_class("error") } };
        mark(&e, e.text() != value_text(&p.value), can::parse_value(&p, &e.text()).is_ok() || e.text() == value_text(&p.value));
        e.connect_changed(move |e| { let Some(u) = w.upgrade() else { return }; let t = e.text().to_string(); let parsed = can::parse_value(&p, &t);
            let changed = t != value_text(&p.value) && parsed.as_ref().map_or(true, |v| *v != p.value);
            { let mut x = u.s.borrow_mut(); if changed { x.staged.insert((id, p.name.clone()), t); } else { x.staged.remove(&(id, p.name.clone())); } }
            mark(e, changed, !changed || parsed.is_ok()); e.set_tooltip_text(parsed.err().filter(|_| changed).map(|e| e.to_string()).as_deref()); });
    }
    { let s = search.clone(); let names: Vec<String> = params.iter().map(|p| p.name.to_ascii_uppercase()).collect(); list.set_filter_func(move |r| names.get(r.index() as usize).is_some_and(|n| n.contains(&s.text().trim().to_ascii_uppercase()))); }
    { let l = list.downgrade(); search.connect_search_changed(move |_| if let Some(l) = l.upgrade() { l.invalidate_filter(); }); }
    let scroll = gtk::ScrolledWindow::builder().child(&list).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).min_content_height((params.len() as i32 * 52).min(312)).max_content_height(380).build(); card.append(&scroll);
}

fn forget(u: &Rc<Ui>, id: u8) { let mut x = u.s.borrow_mut(); x.params.remove(&id); x.staged.retain(|k, _| k.0 != id); x.version += 1; }

/// Start a job. None when there is no bus or another job runs.
fn start(u: &Rc<Ui>, node: u8, what: &'static str) -> Option<(Arc<Can>, Arc<AtomicBool>)> {
    let mut x = u.s.borrow_mut(); let can = x.can.clone()?; if x.job.is_some() { return None; }
    let cancel = Arc::new(AtomicBool::new(false)); x.job = Some(Job { node, what, done: 0, total: 0, cancel: cancel.clone() }); x.said = None; x.version += 1; Some((can, cancel))
}
/// The outcome is shown with the node and as a toast; it may arrive after the view was rebuilt.
fn finish(c: &Rc<Ctx>, node: u8, r: Result<String, String>) {
    let s = session(); let mut x = s.borrow_mut(); x.job = None; x.version += 1;
    match r { Ok(t) => { c.toast(&t); x.said = Some((node, t, "ok")); } Err(e) => { c.error(&e); x.said = Some((node, e, "danger")); } }
}
fn run(u: &Rc<Ui>, id: u8, what: &'static str, f: impl FnOnce(&Can, u8) -> typhon_core::Result<()> + Send + 'static, ok: &'static str) {
    let Some((can, _)) = start(u, id, what) else { return };
    u.m.ctx().run(move || f(&can, id).map_err(|e| e.to_string()), move |c, r| finish(c, id, r.map(|()| ok.to_string())));
}

fn read(u: &Rc<Ui>, id: u8) {
    let Some((can, cancel)) = start(u, id, "read") else { return };
    u.m.ctx().run_progress(move |report| can.params(id, &mut |n, _| { report(n); !cancel.load(Relaxed) }), move |_, n| if let Some(j) = session().borrow_mut().job.as_mut() { j.done = n; },
        move |c, r| {
            let s = session(); let mut x = s.borrow_mut(); x.job = None; x.version += 1;
            match r { Ok(p) if p.is_empty() => { x.said = Some((id, "This device has no parameters.".into(), "dim")); x.params.insert(id, p); }
                Ok(p) => { x.staged.retain(|k, _| k.0 != id); x.params.insert(id, p); }
                Err(typhon_core::Error::Cancelled) => {} Err(e) => { drop(x); finish(c, id, Err(format!("Parameters not read: {e}"))); } }
        });
}

fn write_staged(u: &Rc<Ui>, id: u8) {
    let items: Vec<(NodeParam, String)> = { let x = u.s.borrow(); let Some(p) = x.params.get(&id) else { return }; x.staged.iter().filter(|(k, _)| k.0 == id).filter_map(|((_, n), t)| p.iter().find(|p| &p.name == n).map(|p| (p.clone(), t.clone()))).collect() };
    if items.is_empty() { return; }
    let Some((can, _)) = start(u, id, "write") else { return };
    u.m.ctx().run(move || {
        let mut good = vec![]; let mut bad = vec![];
        for (p, t) in items { match can::parse_value(&p, &t).and_then(|v| can.set_value(id, &p, v)) { Ok(p) => good.push(p), Err(e) => { let dead = e.to_string().contains("did not answer"); bad.push(e.to_string()); if dead { break; } } } }
        let saved = if good.is_empty() { Ok(()) } else { can.save(id).map_err(|e| e.to_string()) };
        (good, bad, saved)
    }, move |c, (good, bad, saved)| {
        let n = good.len();
        { let s = session(); let mut x = s.borrow_mut(); for g in &good { x.staged.remove(&(id, g.name.clone())); if let Some(p) = x.params.get_mut(&id).and_then(|v| v.iter_mut().find(|p| p.name == g.name)) { p.value = g.value.clone(); } } }
        finish(c, id, match (bad.first(), saved) {
            (Some(e), _) => Err(format!("{} of {} not written: {e}", bad.len(), bad.len() + n)),
            (None, Err(e)) => Err(format!("Written, but not saved: {e}")),
            (None, Ok(())) => Ok(format!("{n} parameter{} written and saved. Some take effect after the device restarts.", if n == 1 { "" } else { "s" })),
        });
    });
}

/// Check a chosen file, ask, and send it.
fn offer(u: &Rc<Ui>, id: u8, path: std::path::PathBuf) {
    let Some(can) = u.s.borrow().can.clone() else { return }; let Some(node) = can.node(id) else { return };
    let w = Rc::downgrade(u); let file = path.file_name().map_or_else(String::new, |f| f.to_string_lossy().into_owned()); let info = node.info.clone();
    u.m.ctx().run(move || { let data = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?; can::check_firmware(&data, info.as_ref()).map_err(|e| e.to_string())?; Ok::<_, String>(data) }, move |c, r| {
        let data = match r { Ok(d) => d, Err(e) => return finish(c, id, Err(e)) };
        let checked = if can::firmware_board(&data).is_some() { "" } else { "\n\nThe file does not say which device it is for, so that could not be checked." };
        c.confirm(&format!("Update node {id}?"), &format!("{} now runs software {}.\n\nIts program will be replaced by {file} ({} kB). Keep the vehicle powered until it has finished.{checked}", title(&node), software(&node), data.len().div_ceil(1024)), "Update", true, move |_| if let Some(u) = w.upgrade() { send(&u, id, data); });
    });
}
fn send(u: &Rc<Ui>, id: u8, data: Vec<u8>) {
    let Some((can, cancel)) = start(u, id, "update") else { return };
    forget(u, id);
    u.m.ctx().run_progress(move |report| can.update_firmware(id, data, &mut |a, b| { report((a, b)); !cancel.load(Relaxed) }), move |_, (a, b)| if let Some(j) = session().borrow_mut().job.as_mut() { j.done = a; j.total = b; },
        move |c, r| finish(c, id, match r {
            Ok(i) => Ok(format!("Node {id} is running software {}.{}.", i.sw_major, i.sw_minor)),
            Err(typhon_core::Error::Cancelled) => Err("Update stopped. The device may wait in its bootloader: send the firmware again before flying.".into()),
            Err(e) => Err(format!("Update failed: {e}")),
        }));
}
