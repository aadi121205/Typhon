//! SiK telemetry radios: settings, link test, presets, pairing, backups, encryption and firmware.
//!
//! Every operation on the port runs on a worker thread and leaves command mode before it ends.
use super::firmware::{host, release_port};
use crate::form::{actions, dropdown, every, named_button, parse_number, plain_row, View};
use gtk4 as gtk;
use gtk::{glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use typhon_core::state::RadioLink;
use typhon_firmware::ports::{PortInfo, PortKind};
use typhon_firmware::sik::{self, mismatches, setting_info, RadioInfo, Session, Settings, Side, BAUDS};
use typhon_firmware::sik_boot::{self, Firmware};
use typhon_firmware::sik_tools::{self as tools, borrowed, Backup, LinkReport, Plan, Target, Values};
use typhon_firmware::transport::Transport;
use typhon_firmware::CancelToken;
use typhon_ui::{ui, Ctx};
use typhon_widgets::{LivePlot, SeriesId};

#[derive(Clone, Debug, Default)]
pub struct Pair { pub local: Settings, pub remote: Option<Settings>, pub info: RadioInfo, pub remote_info: Option<RadioInfo>, pub why: String }
/// Edits; `both` holds settings that must be equal on the two radios.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Edits { pub both: BTreeMap<String, u32>, pub local: BTreeMap<String, u32>, pub remote: BTreeMap<String, u32> }
impl Edits {
    fn len(&self) -> usize { self.both.len() + self.local.len() + self.remote.len() }
    /// What goes to this radio and to the one on the vehicle.
    fn split(&self, remote: bool) -> (Values, Values) {
        let join = |one: &BTreeMap<String, u32>| one.iter().chain(&self.both).map(|(n, v)| (n.clone(), *v)).collect::<Values>();
        (join(&self.local), if remote { join(&self.remote) } else { vec![] })
    }
}
type Port = Box<dyn Transport + Send>;
type Res<T> = Result<T, String>;

/// Settings shown at once; the rest are behind "More settings".
const MAIN: [&str; 7] = ["NETID", "AIR_SPEED", "TXPOWER", "SERIAL_SPEED", "ECC", "MAVLINK", "NODEID"];
/// Longest a link test runs by itself.
const TEST_LIMIT: Duration = Duration::from_secs(300);

fn serial(path: &Path) -> Res<Port> { host().open(path, 57_600).map_err(|e| format!("{} cannot be opened: {e}", path.display())) }
fn open(path: &Path) -> Res<Session<Port>> { sik::connect(serial(path)?, &BAUDS).map_err(|(e, _)| e.to_string()) }
fn s<E: std::fmt::Display>(e: E) -> String { e.to_string() }

fn read_pair(session: &mut Session<Port>) -> Res<Pair> {
    let mut p = Pair { info: session.info(Side::Local).map_err(s)?, local: session.settings(Side::Local).map_err(s)?, ..Default::default() };
    match session.settings(Side::Remote) { Ok(r) => { p.remote_info = session.info(Side::Remote).ok(); p.remote = Some(r); } Err(e) => p.why = e.to_string() }
    Ok(p)
}
pub fn read(path: &Path) -> Res<Pair> { let mut session = open(path)?; let r = read_pair(&mut session); let _ = session.exit(); r }

/// Read again after the radios have restarted; they need a moment to find each other.
fn reread(path: &Path, remote: bool) -> Res<Pair> {
    let mut h = host();
    h.sleep(Duration::from_secs(3));
    let mut last = read(path)?;
    if remote && last.remote.is_none() { h.sleep(Duration::from_secs(3)); last = read(path)?; }
    Ok(last)
}
/// Store changes, restart the radios concerned, and read them again.
fn commit(path: &Path, local: &Values, remote: &Values) -> Res<Pair> {
    open(path)?.commit(&borrowed(local), &borrowed(remote)).map_err(s)?;
    reread(path, !remote.is_empty())
}
pub fn write(path: &Path, e: &Edits, remote: bool) -> Res<Pair> { let (a, b) = e.split(remote); commit(path, &a, &b) }

fn words(name: &str, v: u32) -> String { match (name, v) { ("ECC" | "OPPRESEND" | "MANCHESTER" | "RTSCTS", 0) | ("LBT_RSSI", 0) => "Off".into(), ("ECC" | "OPPRESEND" | "MANCHESTER" | "RTSCTS", 1) => "On".into(), ("MAVLINK", 0) => "Raw data".into(), ("MAVLINK", 1) => "MAVLink".into(), ("MAVLINK", 2) => "Low latency".into(), ("SERIAL_SPEED", v) => baud_words(v), _ => v.to_string() } }
fn baud_words(v: u32) -> String { match v { 1 => "1200", 2 => "2400", 4 => "4800", 9 => "9600", 19 => "19200", 38 => "38400", 57 => "57600", 115 => "115200", 230 => "230400", 460 => "460800", 921 => "921600", _ => return format!("{v} kBd") }.into() }

/// Signal and noise at both ends in one sentence, with the margin.
fn link_words(rssi: u32, noise: u32, remote_rssi: u32, remote_noise: u32) -> String {
    format!("Here: signal {rssi}, noise {noise}, margin {:.0} dB. Other end: signal {remote_rssi}, noise {remote_noise}, margin {:.0} dB.", tools::margin_db(rssi, noise).max(0.0), tools::margin_db(remote_rssi, remote_noise).max(0.0))
}
fn level_of(v: tools::Verdict) -> &'static str { match v { tools::Verdict::Good => "ok", tools::Verdict::Fair => "warn", _ => "danger" } }

thread_local! {
    /// A radio operation is running; only one port user at a time, and the window stays open until it ends.
    static BUSY: Cell<bool> = const { Cell::new(false) };
    static TEST: RefCell<CancelToken> = RefCell::new(CancelToken::new());
}

fn guard_close(c: &Rc<Ctx>) {
    thread_local!(static ON: Cell<bool> = const { Cell::new(false) });
    if ON.replace(true) { return; }
    let w = Rc::downgrade(c);
    c.window.connect_close_request(move |_| if BUSY.get() {
        TEST.with_borrow(|t| t.cancel());
        if let Some(c) = w.upgrade() { c.error("The radio is still busy. Try again in a moment."); }
        glib::Propagation::Stop
    } else { glib::Propagation::Proceed });
}

struct Page {
    m: Rc<crate::model::Model>,
    ports: gtk::DropDown,
    list: RefCell<Vec<PortInfo>>,
    text: gtk::Label,
    checks: gtk::Box,
    pair: RefCell<Option<Pair>>,
    path: RefCell<PathBuf>,
    edits: RefCell<Edits>,
    card: gtk::Box,
    grid: gtk::Grid,
    more: gtk::Grid,
    count: gtk::Label,
    write: gtk::Button,
    tools: gtk::Box,
    /// Buttons that use the port; off while one of them is working.
    uses_port: RefCell<Vec<gtk::Widget>>,
}

impl Page {
    fn ctx(&self) -> Rc<Ctx> { self.m.ctx() }

    fn port(&self) -> Res<PathBuf> { self.list.borrow().get(self.ports.selected() as usize).map(|p| p.path.clone()).ok_or_else(|| "No radio found on USB".into()) }

    fn say(&self, level: &str, text: &str) { ui::set_level(&self.text, level); ui::set_text(&self.text, text); self.text.set_visible(!text.is_empty()); }

    fn set_busy(&self, on: bool) {
        BUSY.set(on);
        for w in self.uses_port.borrow().iter() { w.set_sensitive(!on); }
        self.update();
    }

    fn update(&self) {
        let n = self.edits.borrow().len();
        ui::set_text(&self.count, &if n == 0 { "No changes".into() } else { format!("{n} changed") });
        self.write.set_sensitive(n > 0 && !BUSY.get());
    }

    /// Free `paths` from the telemetry connection, run `work` on a thread with progress, then `done`.
    fn job<P: Send + 'static, T: Send + 'static>(self: &Rc<Self>, paths: &[&Path], doing: &str, work: impl FnOnce(&dyn Fn(P)) -> Res<T> + Send + 'static, progress: impl Fn(&Rc<Self>, P) + 'static, done: impl FnOnce(&Rc<Self>, Res<T>) + 'static) {
        let c = self.ctx();
        if BUSY.get() { return c.error("The radio is still busy. Try again in a moment."); }
        let mut again = vec![];
        for p in paths {
            match release_port(&c, p) { Ok(a) => again.extend(a), Err(e) => { for a in again { c.connect(&a); } return c.error(&e); } }
        }
        self.set_busy(true);
        self.say("", doing);
        let (p, q) = (self.clone(), self.clone());
        c.run_progress(work, move |_, x| progress(&q, x), move |c, r| {
            p.set_busy(false);
            p.say("", "");
            done(&p, r);
            for a in again { c.connect(&a); }
        });
    }

    /// A job that ends with freshly read radios.
    fn change(self: &Rc<Self>, paths: &[&Path], doing: &str, ok: &str, work: impl FnOnce() -> Res<Pair> + Send + 'static) {
        let ok = ok.to_string();
        let remote = self.pair.borrow().as_ref().is_some_and(|p| p.remote.is_some());
        self.job(paths, doing, move |_: &dyn Fn(())| work(), |_, _| {}, move |p, r| match r {
            Ok(new) => {
                let lost = remote && new.remote.is_none();
                p.show(new);
                if lost { p.ctx().error("Written, but the radio on the vehicle has not come back yet. Read again in a moment."); } else { p.ctx().toast(&ok); }
            }
            Err(e) => p.fail(&e),
        });
    }

    fn fail(&self, e: &str) { self.say("danger", e); self.ctx().error(e); }

    /// The settings as read, one row each, and what looks wrong with them.
    fn show(self: &Rc<Self>, new: Pair) {
        *self.edits.borrow_mut() = Edits::default();
        for g in [&self.grid, &self.more] { while let Some(w) = g.first_child() { g.remove(&w); } }
        self.card.set_visible(true);
        self.tools.set_visible(true);
        let bad = new.remote.as_ref().map(|r| mismatches(&new.local, r)).unwrap_or_default();
        let mut t = format!("This computer: {} ({})", new.info.version, tools::describe(&new.info));
        match (&new.remote, &new.remote_info) {
            (Some(_), Some(i)) => t.push_str(&format!("\nVehicle: {} ({})", i.version, tools::describe(i))),
            (Some(_), None) => {}
            _ => t.push_str("\nThe radio on the vehicle does not answer. Changing a shared setting now would separate the two radios until the other one gets the same value."),
        }
        self.say(if new.remote.is_none() { "warn" } else { "" }, &t);
        while let Some(w) = self.checks.first_child() { self.checks.remove(&w); }
        let issues = tools::check(&new.local, new.remote.as_ref(), &new.info);
        if issues.iter().all(|i| i.level == tools::Level::Note) { self.checks.append(&ui::wrapped("No mistakes found.", &["ok"])); }
        for i in &issues {
            let (mark, class) = match i.level { tools::Level::Problem => ("✕ ", "danger"), tools::Level::Warning => ("! ", "warn"), tools::Level::Note => ("", "dim") };
            self.checks.append(&ui::wrapped(&format!("{mark}{}", i.text), &[class, if class == "dim" { "caption" } else { "body" }]));
        }
        self.checks.set_visible(true);
        for g in [&self.grid, &self.more] {
            g.attach(&ui::label("This computer", &["dim", "caption"]), 1, 0, 1, 1);
            if new.remote.is_some() { g.attach(&ui::label("Vehicle", &["dim", "caption"]), 2, 0, 1, 1); }
        }
        let mut rows = [0, 0];
        for r in new.local.0.iter().filter(|r| r.index != 0) {
            let at = usize::from(!MAIN.contains(&r.name.as_str()));
            rows[at] += 1;
            let (grid, row) = ([&self.grid, &self.more][at], rows[at]);
            let i = setting_info(&r.name);
            // One field for both, unless they differ now: then each needs to be seen.
            let both = i.is_some_and(|i| i.must_match) && new.remote.is_some() && !bad.iter().any(|b| *b == r.name);
            let l = ui::vbox(0); l.set_hexpand(true); l.append(&ui::label(&r.name, &["param-name"])); if let Some(i) = i { l.append(&ui::wrapped(i.description, &["dim", "caption"])); }
            grid.attach(&l, 0, row, 1, 1);
            let a = self.field(&r.name, if both { "both" } else { "local" }, r.value);
            if bad.iter().any(|b| *b == r.name) { a.add_css_class("warning"); l.add_css_class("warn"); }
            grid.attach(&a, 1, row, if both { 2 } else { 1 }, 1);
            if let (false, Some(x)) = (both, new.remote.as_ref().and_then(|x| x.get(&r.name))) { grid.attach(&self.field(&r.name, "remote", x), 2, row, 1, 1); }
        }
        *self.pair.borrow_mut() = Some(new);
        self.update();
    }

    fn field(self: &Rc<Self>, name: &str, side: &'static str, old: u32) -> gtk::Widget {
        let (name, p) = (name.to_string(), Rc::downgrade(self));
        let widget_name = format!("sik:{side}:{name}");
        let set = { let name = name.clone(); move |v: u32| {
            let Some(p) = p.upgrade() else { return };
            { let mut e = p.edits.borrow_mut(); let m = match side { "both" => &mut e.both, "local" => &mut e.local, _ => &mut e.remote }; if v == old && side != "both" { m.remove(&name); } else { m.insert(name.clone(), v); } }
            p.update();
        } };
        let w: gtk::Widget = match setting_info(&name).filter(|i| !i.choices.is_empty()) {
            Some(i) => {
                let mut c = i.choices.to_vec(); if !c.contains(&old) { c.push(old); c.sort(); }
                let d = dropdown(&c.iter().map(|v| words(&name, *v)).collect::<Vec<_>>());
                d.set_selected(c.iter().position(|v| *v == old).unwrap_or(0) as u32);
                d.connect_selected_notify(move |d| if let Some(v) = c.get(d.selected() as usize) { set(*v); });
                d.upcast()
            }
            None => {
                let e = gtk::Entry::builder().text(old.to_string()).width_chars(8).xalign(1.0).build();
                e.connect_changed(move |e| match parse_number(&e.text()).filter(|v| *v >= 0.0 && v.fract() == 0.0 && *v < 1e9) { Some(_) => { e.remove_css_class("error"); if let Ok(v) = e.text().trim().parse() { set(v); } } None => e.add_css_class("error") });
                e.upcast()
            }
        };
        w.set_widget_name(&widget_name); w.set_valign(gtk::Align::Center); w
    }

    /// A button that needs the port.
    fn button(self: &Rc<Self>, name: &str, label: &str, classes: &[&str], f: impl Fn(&Rc<Self>) -> Res<()> + 'static) -> gtk::Button {
        let p = Rc::downgrade(self);
        let b = named_button(name, label, classes, move |_| if let Some(p) = p.upgrade() { if let Err(e) = f(&p) { p.ctx().error(&e); } });
        self.uses_port.borrow_mut().push(b.clone().upcast());
        b
    }

    fn have(&self) -> Res<Pair> { self.pair.borrow().clone().ok_or_else(|| "Read the settings first.".into()) }

    fn confirm(self: &Rc<Self>, title: &str, body: &str, action: &str, run: impl FnOnce(&Rc<Self>) + 'static) {
        let p = self.clone();
        self.ctx().confirm(title, body, action, true, move |_| run(&p));
    }

    fn write_edits(self: &Rc<Self>) -> Res<()> {
        let e = self.edits.borrow().clone();
        let remote = self.have()?.remote.is_some();
        let path = self.path.borrow().clone();
        let mut t: Vec<String> = e.both.iter().map(|(n, v)| format!("{n} = {v} on both")).collect();
        t.extend(e.local.iter().map(|(n, v)| format!("{n} = {v} on this computer")));
        t.extend(e.remote.iter().map(|(n, v)| format!("{n} = {v} on the vehicle")));
        if e.local.contains_key("SERIAL_SPEED") || e.remote.contains_key("SERIAL_SPEED") { t.push("\nThe serial speed must match the speed of the autopilot's port (SERIALn_BAUD) and of the connection on this computer.".into()); }
        if !remote { t.push("\nThe radio on the vehicle does not answer, so only this one is changed.".into()); }
        self.confirm("Write to the radios?", &format!("{}\n\nThe radios restart. Do not do this in flight.", t.join("\n")), "Write", move |p| {
            let q = path.clone();
            p.change(&[&path], "Writing, then reading back…", "Radio settings written and checked", move || write(&q, &e, remote));
        });
        Ok(())
    }

    fn apply_preset(self: &Rc<Self>, id: &str) -> Res<()> {
        let pair = self.have()?;
        let preset = tools::preset(id).ok_or("Unknown preset")?;
        let info = pair.remote_info.clone().unwrap_or_else(|| pair.info.clone());
        let remote = preset.changes(pair.remote.as_ref().ok_or("The radio on the vehicle does not answer. A preset changes settings both radios must share.")?, &info);
        let local = preset.changes(&pair.local, &pair.info);
        let list = local.iter().map(|(n, v)| format!("{n} = {}", words(n, *v))).collect::<Vec<_>>().join("\n");
        let path = self.path.borrow().clone();
        self.confirm(&format!("Apply “{}” to both radios?", preset.name), &format!("{list}\n\nFrequencies and transmit power stay as they are. The radios restart. Do not do this in flight."), "Apply", move |p| {
            let q = path.clone();
            p.change(&[&path], "Writing the preset…", "Preset applied to both radios", move || commit(&q, &local, &remote));
        });
        Ok(())
    }

    fn pair_up(self: &Rc<Self>) -> Res<()> {
        let pair = self.have()?;
        let path = self.path.borrow().clone();
        let netid = tools::random_netid(pair.local.get("NETID")).map_err(s)?;
        let changes = tools::pair_changes(&pair.local, netid);
        let fit = |to: &Settings| changes.iter().filter(|c| to.get(&c.0).is_some()).cloned().collect::<Values>();
        match &pair.remote {
            Some(remote) => {
                let theirs = fit(remote);
                self.confirm("Give the pair a new network number?", &format!("Both radios move to network {netid} and get the same link settings as the one on this computer.\n\nThe radios restart. Do not do this in flight."), "Pair", move |p| {
                    let q = path.clone();
                    p.change(&[&path], "Pairing…", &format!("Paired on network {netid}"), move || commit(&q, &changes, &theirs));
                });
            }
            None => {
                let others: Vec<PathBuf> = self.list.borrow().iter().map(|p| p.path.clone()).filter(|p| *p != path).collect();
                let [other] = &others[..] else { return Err("The other radio does not answer. To pair them by cable, plug both into this computer (and no other serial adapter).".into()) };
                let other = other.clone();
                self.confirm("Pair the two radios on USB?", &format!("{} and {} both get network {netid} and the same link settings, copied from {}.", path.display(), other.display(), path.display()), "Pair", move |p| {
                    let (a, b) = (path.clone(), other.clone());
                    p.change(&[&path, &other], "Pairing…", &format!("Paired on network {netid}"), move || {
                        let second = read(&b)?;
                        let theirs: Values = changes.iter().filter(|c| second.local.get(&c.0).is_some()).cloned().collect();
                        open(&b)?.commit(&borrowed(&theirs), &[]).map_err(s)?;
                        open(&a)?.commit(&borrowed(&changes), &[]).map_err(|e| format!("The second radio was changed but this one was not: {e}. Pair again."))?;
                        reread(&a, true)
                    });
                });
            }
        }
        Ok(())
    }

    fn save_to(self: &Rc<Self>, file: PathBuf) -> Res<()> {
        let path = self.port()?;
        let go = move |p: &Rc<Page>| {
            let q = path.clone();
            p.job(&[&path], "Reading both radios…", move |_: &dyn Fn(())| {
                let pair = read(&q)?;
                let backup = Backup::new(&pair.info, Some(&pair.local), pair.remote.as_ref());
                std::fs::write(&file, backup.to_json()).map_err(|e| format!("{}: {e}", file.display()))?;
                Ok((file, pair.remote.is_some()))
            }, |_, _| {}, |p, r| match r {
                Ok((f, both)) => { let t = format!("Saved {} to {}", if both { "both radios" } else { "this radio only (the other did not answer)" }, f.display()); p.say(if both { "" } else { "warn" }, &t); p.ctx().toast(&t); }
                Err(e) => p.fail(&e),
            });
        };
        go(self);
        Ok(())
    }

    fn load_from(self: &Rc<Self>, file: PathBuf) -> Res<()> {
        let path = self.port()?;
        let q = path.clone();
        self.job(&[&path.clone()], "Comparing the file with the radios…", move |_: &dyn Fn(())| {
            let mut text = String::new();
            use std::io::Read;
            std::fs::File::open(&file).and_then(|f| f.take(1 << 17).read_to_string(&mut text)).map_err(|e| format!("{}: {e}", file.display()))?;
            let backup = Backup::parse(&text).map_err(|e| format!("This file cannot be used: {e}"))?;
            let pair = read(&q)?;
            let into = if backup.local.is_some() && backup.remote.is_some() && pair.remote.is_some() { Target::Both } else { Target::Local };
            let plan = tools::plan(&backup, &pair.local, pair.remote.as_ref(), into)?;
            Ok((plan, pair))
        }, |_, _| {}, move |p, r| {
            let (plan, pair): (Plan, Pair) = match r { Ok(x) => x, Err(e) => return p.fail(&e) };
            p.show(pair);
            let left = if plan.skipped.is_empty() { String::new() } else { format!("\n\nLeft alone:\n{}", plan.skipped.join("\n")) };
            if plan.is_empty() { p.ctx().toast("The radios already have these settings."); return; }
            let (local, remote) = (Plan::changes(&plan.local), Plan::changes(&plan.remote));
            p.confirm("Load these settings?", &format!("{}{left}\n\nThe radios restart. Do not do this in flight.", plan.lines().join("\n")), "Load", move |p| {
                let q = path.clone();
                p.change(&[&path], "Writing, then reading back…", "Settings loaded and checked", move || commit(&q, &local, &remote));
            });
        });
        Ok(())
    }

    fn set_key(self: &Rc<Self>, level: u32) -> Res<()> {
        let remote = self.have()?.remote.is_some();
        if !remote { return Err("The radio on the vehicle does not answer. Both need the same key.".into()); }
        let path = self.path.borrow().clone();
        let (title, body) = if level == 0 { ("Switch encryption off?", "Anyone with a SiK radio and the same settings can then read and command the vehicle.") } else { ("Set a new AES key on both radios?", "A random key is made now and stored in the two radios only. Another radio cannot join this link until you set a new key on all of them.") };
        self.confirm(title, &format!("{body}\n\nThe radios restart. Do not do this in flight."), if level == 0 { "Switch off" } else { "Set key" }, move |p| {
            let q = path.clone();
            p.change(&[&path], "Setting up encryption…", if level == 0 { "Encryption is off" } else { "New key set; encryption is on" }, move || { open(&q)?.set_encryption(level, true).map_err(s)?; reread(&q, true) });
        });
        Ok(())
    }

    fn factory(self: &Rc<Self>, both: bool) -> Res<()> {
        let path = self.port()?;
        self.confirm("Restore factory settings?", &format!("Network number, speeds, limits and any encryption of {} go back to defaults.{}\n\nDo not do this in flight.", if both { "both radios" } else { "the radio on this computer" }, if both { "" } else { " The link is lost if the other radio differs." }), "Restore", move |p| {
            let q = path.clone();
            p.change(&[&path], "Restoring factory settings…", "Factory settings restored", move || { open(&q)?.factory_defaults(both).map_err(s)?; reread(&q, both) });
        });
        Ok(())
    }

    fn update_firmware(self: &Rc<Self>, file: PathBuf, bar: gtk::ProgressBar, out: gtk::Label) -> Res<()> {
        let path = self.port()?;
        let q = path.clone();
        ui::set_text(&out, "");
        self.job(&[&path.clone()], "Looking at the file and the radio…", move |_: &dyn Fn(())| {
            let firmware = Firmware::open(&file).map_err(s)?;
            let mut port = serial(&q)?;
            let found = if sik_boot::is_waiting(&mut port).map_err(s)? { None } else {
                match sik::connect(port, &BAUDS) {
                    Ok(mut session) => Some(session.info(Side::Local).map_err(s)?),
                    Err((e, _)) => return Err(e.to_string()),
                }
            };
            let board = found.as_ref().map(|i| firmware.check_info(i)).transpose().map_err(s)?;
            Ok((firmware, board))
        }, |_, _| {}, move |p, r| {
            let (firmware, board) = match r { Ok(x) => x, Err(e) => { ui::set_level(&out, "danger"); ui::set_text(&out, &format!("Nothing was changed: {e}")); return } };
            let unnamed = if firmware.named_board().is_some() { "" } else { "\n\nThe file's name does not say which board it is for. Make sure it is right." };
            let what = match board { Some(b) => format!("{} will be written to the {} radio on {}.", firmware.name, b.name, path.display()), None => format!("The radio on {} is waiting in its bootloader, as after an interrupted update. {} will be written to it.", path.display(), firmware.name) };
            p.confirm("Update the radio's firmware?", &format!("{what}{unnamed}\n\nKeep it plugged in until this finishes; it cannot be cancelled."), "Update", move |p| {
                bar.set_visible(true); bar.set_fraction(0.0); bar.set_text(Some("Starting")); ui::set_level(&out, ""); ui::set_text(&out, "");
                let q = path.clone();
                let b = bar.clone();
                p.job(&[&path], "Updating. Do not unplug the radio.", move |say: &dyn Fn((sik_boot::Stage, f64))| {
                    sik_boot::flash(serial(&q)?, &firmware, &BAUDS, &mut |stage, f| say((stage, f)), &CancelToken::new()).map_err(s)
                }, move |_, (stage, f)| { b.set_fraction(f.clamp(0.0, 1.0)); b.set_text(Some(&format!("{}  {:.0} %", stage.words(), f * 100.0))); }, move |p, r| {
                    bar.set_visible(false);
                    match r {
                        Ok(report) => { let t = match report.version { Some(v) => format!("Firmware written and verified. The radio now reports {v}."), None => "Firmware written and verified. The radio has not answered yet; unplug it and plug it in again.".into() }; ui::set_level(&out, "ok"); ui::set_text(&out, &t); p.ctx().toast("Radio firmware updated"); }
                        Err(e) => { ui::set_level(&out, "danger"); ui::set_text(&out, &format!("The update stopped: {e}")); p.ctx().error("The firmware update did not finish. See the advice on the page."); }
                    }
                });
            });
        });
        Ok(())
    }
}

/// A path typed or chosen.
fn file_row(p: &Rc<Page>, name: &str, hint: &str, pattern: &'static str, save: bool) -> (gtk::Box, gtk::Entry) {
    let row = ui::hbox(8);
    let e = gtk::Entry::builder().hexpand(true).placeholder_text(hint).build(); e.set_widget_name(name); e.update_property(&[gtk::accessible::Property::Label(hint)]);
    let (w, entry) = (Rc::downgrade(p), e.clone());
    row.append(&e);
    row.append(&ui::button("Choose…", &[], move |_| {
        let Some(p) = w.upgrade() else { return };
        let filter = gtk::FileFilter::new(); filter.set_name(Some(pattern)); filter.add_pattern(pattern);
        let d = gtk::FileDialog::builder().default_filter(&filter).build();
        let entry = entry.clone();
        let done = move |r: Result<gtk::gio::File, glib::Error>| if let Some(f) = r.ok().and_then(|f| f.path()) { entry.set_text(&f.display().to_string()); };
        if save { d.set_initial_name(Some("radio-settings.json")); d.save(Some(&p.ctx().window), gtk::gio::Cancellable::NONE, done); } else { d.open(Some(&p.ctx().window), gtk::gio::Cancellable::NONE, done); }
    }));
    (row, e)
}
fn chosen(e: &gtk::Entry) -> Res<PathBuf> { let t = e.text(); let t = t.trim(); if t.is_empty() { Err("Choose a file first.".into()) } else { Ok(t.into()) } }
fn expander(to: &gtk::Box, title: &str, text: &str) -> gtk::Box {
    let b = ui::vbox(8); ui::margins(&b, 8);
    if !text.is_empty() { b.append(&ui::wrapped(text, &["dim", "caption"])); }
    let x = gtk::Expander::builder().label(title).child(&b).build(); x.set_widget_name(&format!("sik-x:{title}")); x.add_css_class("card-body"); to.append(&x); b
}
fn row_of(to: &gtk::Box, w: &[&gtk::Widget]) { let b = ui::hbox(8); for x in w { b.append(*x); } to.append(&b); }

struct Link { plot: LivePlot, ids: [SeriesId; 4], start: Instant, last: Cell<f64> }
impl Link {
    fn push(&self, rssi: u32, remote_rssi: u32, noise: u32, remote_noise: u32) {
        let t = self.start.elapsed().as_secs_f64();
        for (id, v) in self.ids.iter().zip([rssi, remote_rssi, noise, remote_noise]) { self.plot.push(*id, t, Some(f64::from(v))); }
        self.plot.set_visible(true);
    }
}

fn link_card(v: &Rc<View>, p: &Rc<Page>) {
    let card = v.card("Link", "Signal strength and noise at both ends. About 1.9 units are one decibel; the margin is how far the signal stands above the noise.");
    let vehicle = ui::wrapped("", &["card-body"]); vehicle.set_widget_name("sik-vehicle"); vehicle.set_visible(false); card.append(&vehicle);
    let verdict = ui::wrapped("", &["card-body"]); verdict.set_widget_name("sik-verdict"); verdict.set_visible(false); card.append(&verdict);
    let plot = LivePlot::new(); plot.set_widget_name("sik-plot"); plot.set_time_window(60.0); plot.set_height_request(210); plot.set_visible(false);
    let ids = ["Signal here", "Signal other end", "Noise here", "Noise other end"].map(|n| plot.add_series(n, ""));
    plot.add_css_class("card-body"); card.append(&plot);
    let link = Rc::new(Link { plot, ids, start: Instant::now(), last: Cell::new(-10.0) });
    let testing = Rc::new(Cell::new(false));
    let stop = named_button("sik-stop", "Stop", &[], |_| TEST.with_borrow(|t| t.cancel())); stop.set_visible(false);
    let start = {
        let (link, verdict, stop, testing) = (link.clone(), verdict.clone(), stop.clone(), testing.clone());
        p.button("sik-test", "Test the link", &[], move |p| {
            let path = p.port()?;
            if BUSY.get() { return Err("The radio is still busy. Try again in a moment.".into()); }
            let token = CancelToken::new(); TEST.set(token.clone());
            link.plot.clear(); testing.set(true); stop.set_visible(true); verdict.set_visible(true); ui::set_level(&verdict, ""); ui::set_text(&verdict, "Connecting to the radio…");
            let q = path.clone();
            let (l, v, t) = (link.clone(), verdict.clone(), token.clone());
            let (v2, stop, testing) = (verdict.clone(), stop.clone(), testing.clone());
            p.job(&[&path], "Testing the link. Telemetry is paused until you stop.", move |say: &dyn Fn(LinkReport)| {
                let mut session = open(&q)?;
                let n = session.watch_link(TEST_LIMIT, &token, &mut |r| say(*r)).map_err(s);
                let _ = session.exit();
                n
            }, move |_, r: LinkReport| {
                l.push(r.rssi, r.remote_rssi, r.noise, r.remote_noise);
                // Nothing received since the last report: the values are old.
                let verdict = if r.packets == 0 { tools::Verdict::NoLink } else { r.verdict() };
                ui::set_level(&v, level_of(verdict));
                ui::set_text(&v, &format!("{}\n{}", verdict.words(), link_words(r.rssi, r.noise, r.remote_rssi, r.remote_noise)));
            }, move |p, r| {
                stop.set_visible(false); testing.set(false);
                match r {
                    Ok(0) if t.is_cancelled() => v2.set_visible(false),
                    Ok(_) => {}
                    Err(e) => { v2.set_visible(false); p.fail(&e); }
                }
            });
            Ok(())
        })
    };
    actions(&card, &[start.upcast_ref(), stop.upcast_ref()]);
    // Leaving the page ends the test.
    card.connect_unmap(|_| TEST.with_borrow(|t| t.cancel()));
    // With a vehicle connected through a SiK radio, its own reports need no access to the port.
    let shown = Cell::new(false);
    v.on_state(move |_, st| {
        let radio: Option<&RadioLink> = st.filter(|s| !s.link_lost()).and_then(|s| s.radio.as_ref());
        vehicle.set_visible(radio.is_some());
        let Some(r) = radio.filter(|_| !testing.get()) else { return };
        let known = |v: u8| if v == 255 { 0 } else { u32::from(v) };
        let (a, b, c, d) = (known(r.rssi), known(r.remote_rssi), known(r.noise), known(r.remote_noise));
        let now = link.start.elapsed().as_secs_f64();
        if now - link.last.get() < 1.0 { return; }
        link.last.set(now);
        if !shown.replace(true) { link.plot.clear(); }
        link.push(a, b, c, d);
        let verdict = tools::verdict(a, c, b, d);
        ui::set_level(&vehicle, level_of(verdict));
        ui::set_text(&vehicle, &format!("From the connected vehicle. {}\n{}\nReceive errors {}, repaired {}.", verdict.words(), link_words(a, c, b, d), r.rx_errors, r.fixed));
    });
}

pub fn build(v: &Rc<View>) {
    let ctx = v.m.ctx(); guard_close(&ctx);
    let c = v.card("Radio on this computer", "Both radios need power. Reading interrupts the telemetry link for a few seconds.");
    let ports = dropdown(&["No radio found".into()]); ports.set_width_request(320); ports.set_widget_name("sik-port"); plain_row(&c, "Port", "", &ports);
    let text = ui::wrapped("", &["card-body"]); text.set_widget_name("sik-text"); text.set_visible(false); c.append(&text);
    let checks = ui::vbox(4); checks.add_css_class("card-body"); checks.set_widget_name("sik-checks"); checks.set_visible(false); c.append(&checks);
    let card = ui::vbox(0); let grid = gtk::Grid::builder().row_spacing(6).column_spacing(12).build(); let more = gtk::Grid::builder().row_spacing(6).column_spacing(12).build();
    let count = ui::label("", &["dim"]);
    let tools_box = ui::vbox(12); tools_box.set_visible(false);
    let p = Rc::new(Page { m: v.m.clone(), ports: ports.clone(), list: Default::default(), text, checks, pair: Default::default(), path: Default::default(), edits: Default::default(), card, grid, more, count, write: gtk::Button::with_label("Write to the radios…"), tools: tools_box, uses_port: Default::default() });

    let read_b = p.button("sik-read", "Read settings", &["suggested-action"], |p| {
        let path = p.port()?; let q = path.clone(); *p.path.borrow_mut() = path.clone();
        p.job(&[&path], "Reading. This takes up to ten seconds…", move |_: &dyn Fn(())| read(&q), |_, _| {}, |p, r| match r { Ok(new) => p.show(new), Err(e) => p.say("danger", &e) });
        Ok(())
    });
    actions(&c, &[read_b.upcast_ref()]);

    link_card(v, &p);

    // Settings and what acts on them, once the radios have been read.
    let settings = v.card("Settings", "Values with one field must be the same on both radios and are changed on both together.");
    p.grid.add_css_class("card-body"); settings.append(&p.grid);
    let x = gtk::Expander::builder().label("More settings").child(&p.more).build(); x.set_widget_name("sik-more"); x.add_css_class("card-body"); settings.append(&x);
    p.write.set_widget_name("sik-write"); p.write.add_css_class("suggested-action");
    { let q = Rc::downgrade(&p); p.write.connect_clicked(move |_| if let Some(p) = q.upgrade() { if let Err(e) = p.write_edits() { p.ctx().error(&e); } }); }
    actions(&settings, &[p.count.upcast_ref(), p.write.upcast_ref()]);
    // `show` fills the grid; the card around it appears with it.
    v.root.remove(&settings); p.card.append(&settings); p.card.set_visible(false); v.root.append(&p.card);

    let presets = v.card("Presets and pairing", "Both radios are changed together.");
    let pick = dropdown(&tools::PRESETS.iter().map(|x| x.name.to_string()).collect::<Vec<_>>()); pick.set_widget_name("sik-preset"); pick.set_selected(1);
    let about = ui::wrapped(tools::PRESETS[1].about, &["dim", "caption", "card-body"]);
    { let about = about.clone(); pick.connect_selected_notify(move |d| if let Some(x) = tools::PRESETS.get(d.selected() as usize) { ui::set_text(&about, x.about); }); }
    let apply = { let pick = pick.clone(); p.button("sik-preset-apply", "Apply…", &[], move |p| p.apply_preset(tools::PRESETS.get(pick.selected() as usize).map_or("", |x| x.id))) };
    let h = ui::hbox(8); h.append(&pick); h.append(&apply); plain_row(&presets, "Preset", "", &h); presets.append(&about);
    let pair_b = p.button("sik-pair", "New network number…", &[], |p| p.pair_up());
    plain_row(&presets, "Pair the radios", "A random network number, and the same link settings on both.", &pair_b);
    v.root.remove(&presets); p.tools.append(&presets); v.root.append(&p.tools);

    let rare = v.card("Backup, security and firmware", "");
    let b = expander(&rare, "Save and restore", "Keeps the settings of both radios in a small text file. Loading shows the differences first. Files made with rfdtool.py can be loaded too.");
    let (row, file) = file_row(&p, "sik-file", "Settings file (.json)", "*.json", true); b.append(&row);
    let save = { let file = file.clone(); p.button("sik-save", "Save to file", &[], move |p| {
        let f = chosen(&file)?;
        if !f.exists() { return p.save_to(f); }
        p.confirm("Replace the file?", &format!("{} exists.", f.display()), "Replace", move |p| if let Err(e) = p.save_to(f.clone()) { p.ctx().error(&e); });
        Ok(())
    }) };
    let load = { let file = file.clone(); p.button("sik-load", "Compare and load…", &[], move |p| p.load_from(chosen(&file)?)) };
    row_of(&b, &[save.upcast_ref(), load.upcast_ref()]);

    let b = expander(&rare, "Encryption", "AES keeps others from reading or commanding the vehicle over this link. Needs firmware with encryption on both radios; rules on encrypted radio differ between countries. Read the settings first.");
    let key = p.button("sik-key", "New key on both…", &[], |p| p.set_key(1));
    let off = p.button("sik-key-off", "Switch off…", &[], |p| p.set_key(0));
    row_of(&b, &[key.upcast_ref(), off.upcast_ref()]);

    let b = expander(&rare, "Factory settings", "");
    let one = p.button("sik-reset", "This radio…", &["destructive-action"], |p| p.factory(false));
    let two = p.button("sik-reset-both", "Both radios…", &["destructive-action"], |p| p.factory(true));
    row_of(&b, &[one.upcast_ref(), two.upcast_ref()]);

    let b = expander(&rare, "Firmware update", "Writes a .ihx file of the SiK firmware to the radio on this computer (3DR, Holybro, HM-TRP, RFD900, RFD900u, RFD900p). RFD900x and later need the maker's tool. To update the vehicle's radio, plug it into this computer. If an update is interrupted the radio is not damaged: run it again.");
    let (row, fw) = file_row(&p, "sik-fw-file", "Firmware file (.ihx)", "*.ihx", false); b.append(&row);
    let bar = gtk::ProgressBar::builder().show_text(true).visible(false).build(); bar.set_widget_name("sik-fw-bar");
    let out = ui::wrapped("", &[]); out.set_widget_name("sik-fw-text");
    let flash = { let (bar, out) = (bar.clone(), out.clone()); p.button("sik-fw", "Update firmware…", &[], move |p| p.update_firmware(chosen(&fw)?, bar.clone(), out.clone())) };
    row_of(&b, &[flash.upcast_ref()]); b.append(&bar); b.append(&out);

    // The first card owns the page state: nothing in the state refers back to it, so both go together when
    // the section is left. Everything else holds the state weakly.
    { let keep = p.clone(); c.connect_unrealize(move |_| { let _ = &keep; }); }
    // Buttons built while another view's operation still runs start off; this brings them back.
    let scan = {
        let p = Rc::downgrade(&p); let first = Cell::new(true); let was = Cell::new(false);
        Rc::new(move || {
            let Some(p) = p.upgrade() else { return };
            let busy = BUSY.get();
            if was.replace(busy) != busy || first.get() { for w in p.uses_port.borrow().iter() { w.set_sensitive(!busy && !p.list.borrow().is_empty()); } }
            let Some(c) = p.m.try_ctx() else { return }; let p = p.clone(); let first = first.replace(false);
            c.run(|| host().list().into_iter().filter(|x| matches!(x.kind, PortKind::TelemetryRadio | PortKind::UsbSerial)).collect::<Vec<_>>(), move |_, l| {
                if !first && *p.list.borrow() == l { return; }
                let n: Vec<String> = if l.is_empty() { vec!["No radio found".into()] } else { l.iter().map(|x| format!("{} · {}", x.product.as_deref().unwrap_or(x.kind.label()), x.path.display())).collect() };
                let n: Vec<&str> = n.iter().map(|x| x.as_str()).collect();
                p.ports.set_model(Some(&gtk::StringList::new(&n)));
                let any = !l.is_empty(); *p.list.borrow_mut() = l;
                for w in p.uses_port.borrow().iter() { w.set_sensitive(any && !BUSY.get()); }
            });
        })
    };
    scan(); every(&ports, 1000, move || scan());
    p.update();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn names() { assert_eq!(words("SERIAL_SPEED", 57), "57600"); assert_eq!(words("ECC", 1), "On"); assert_eq!(words("NETID", 25), "25"); }
    #[test] fn shared_edits_go_to_both() {
        let mut e = Edits::default(); e.both.insert("NETID".into(), 3); e.local.insert("TXPOWER".into(), 5);
        let (a, b) = e.split(true); assert_eq!(a.len(), 2); assert_eq!(b, vec![("NETID".to_string(), 3)]);
        assert!(e.split(false).1.is_empty());
    }
    #[test] fn link_sentence() { assert!(link_words(200, 40, 0, 0).contains("margin 84 dB")); assert_eq!(level_of(tools::Verdict::NoLink), "danger"); }
}
