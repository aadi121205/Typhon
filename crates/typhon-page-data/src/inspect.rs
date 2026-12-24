//! Inspect page: live messages and their fields, console, command sender, files on the vehicle and link statistics.
use crate::common::{self, bytes, clear, named, sig, spacer};
use crate::table::{styled, Select, Table};
use crate::tools;
use gtk::{glib, prelude::*};
use gtk4 as gtk;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::{mpsc::Receiver, Arc};
use std::time::{Duration, Instant};
use typhon_core::{Event, Frame, LinkState, MsgStat};
use typhon_ui::{ui, Ctx};
use typhon_widgets::{LivePlot, SeriesId};

type Key = (u8, u8, u32);
struct Trace { key: Key, field: String, id: SeriesId }
struct Line { time: String, sys: u8, severity: u8, text: String }

struct Messages {
    ctx: Rc<Ctx>, rows: RefCell<Vec<MsgStat>>, shown: RefCell<Vec<usize>>, table: Table, search: gtk::SearchEntry, count: gtk::Label, picked: Cell<Option<Key>>, fields: RefCell<Vec<(String, String, bool)>>, ftable: Table, title: gtk::Label, rate: gtk::SpinButton, rate_box: gtk::Box,
    plot: LivePlot, plot_box: gtk::Box, traces: RefCell<Vec<Trace>>, taps: RefCell<HashMap<Key, Receiver<Arc<Frame>>>>, start: Cell<Option<u64>>, ticking: Cell<bool>, paused: gtk::ToggleButton, last: Cell<Instant>, last_fields: Cell<Instant>,
}

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    common::css(); let root = ui::vbox(0); root.set_widget_name("inspect-page"); let stack = gtk::Stack::builder().vexpand(true).hexpand(true).build(); let top = ui::hbox(8); top.add_css_class("tool-row"); top.append(&common::segments(&stack, &[("mavlink", "MAVLink"), ("console", "Console"), ("command", "Command"), ("files", "Files"), ("links", "Links")])); root.append(&top);
    stack.add_named(&messages(ctx), Some("mavlink")); stack.add_named(&console(ctx), Some("console")); stack.add_named(&tools::commands(ctx), Some("command")); stack.add_named(&tools::files(ctx), Some("files")); stack.add_named(&links(ctx), Some("links")); root.append(&stack); root.upcast()
}

/// JSON of a decoded message as `path`, text and whether it is a number.
pub fn flatten(v: &serde_json::Value) -> Vec<(String, String, bool)> {
    use serde_json::Value as V;
    fn walk(p: &str, v: &V, out: &mut Vec<(String, String, bool)>) {
        if out.len() > 400 { return; } match v {
            V::Object(m) if m.len() == 1 && m.contains_key("type") => out.push((p.into(), m["type"].as_str().unwrap_or("").into(), false)),
            V::Object(m) => for (k, x) in m { if p.is_empty() && k == "type" { continue; } walk(&if p.is_empty() { k.clone() } else { format!("{p}.{k}") }, x, out) },
            V::Array(a) => for (i, x) in a.iter().enumerate() { walk(&format!("{p}[{i}]"), x, out) }, V::Number(n) => out.push((p.into(), n.as_f64().map(|f| if n.is_f64() { sig(f) } else { n.to_string() }).unwrap_or_default(), true)),
            V::String(s) => out.push((p.into(), s.trim_end_matches('\0').into(), false)), V::Bool(b) => out.push((p.into(), b.to_string(), false)), V::Null => out.push((p.into(), "–".into(), true)),
        }
    }
    let mut o = vec![]; walk("", v, &mut o); o
}
/// The number at a path made by [`flatten`].
pub fn number(v: &serde_json::Value, path: &str) -> Option<f64> { let mut x = v; for part in path.split('.') { let (name, idx) = part.split_once('[').unwrap_or((part, "")); if !name.is_empty() { x = x.get(name)?; } for i in idx.split('[').filter(|s| !s.is_empty()) { x = x.get(i.trim_end_matches(']').parse::<usize>().ok()?)?; } } x.as_f64() }

fn messages(ctx: &Rc<Ctx>) -> gtk::Widget {
    let plot = LivePlot::new(); plot.set_time_window(30.0); plot.set_vexpand(true); let m = Rc::new(Messages { ctx: ctx.clone(), rows: Default::default(), shown: Default::default(), table: Table::new(Select::One), search: named(gtk::SearchEntry::builder().placeholder_text("Filter messages").hexpand(true).build(), "inspect-search"), count: ui::label("", &["dim"]), picked: Cell::new(None), fields: Default::default(), ftable: Table::new(Select::None), title: ui::label("Select a message", &["heading"]), rate: named(gtk::SpinButton::with_range(0.0, 400.0, 1.0), "inspect-rate"), rate_box: ui::hbox(6), plot, plot_box: ui::vbox(0), traces: Default::default(), taps: Default::default(), start: Cell::new(None), ticking: Cell::new(false), paused: gtk::ToggleButton::with_label("Pause"), last: Cell::new(Instant::now() - Duration::from_secs(9)), last_fields: Cell::new(Instant::now()) });
    let left = ui::vbox(0); let r = ui::hbox(6); r.add_css_class("tool-row"); r.append(&m.search); r.append(&m.count); left.append(&r); let t = &m.table;
    let col = |f: fn(&MsgStat) -> crate::table::Text| { let m = Rc::downgrade(&m); move |i: usize| m.upgrade().and_then(|m| { let r = m.shown.borrow().get(i).copied()?; m.rows.borrow().get(r).map(f) }).unwrap_or_default() };
    t.text("From", 62, true, col(|r| styled(format!("{}/{}", r.sys, r.comp), "mono dim"))); t.text("Message", -170, false, col(|r| styled(r.name, "mono"))); t.text("Hz", 62, true, col(|r| styled(format!("{:.1}", r.hz), if r.hz < 0.05 { "mono dim" } else { "mono" }))); t.text("Count", 80, true, col(|r| styled(r.count.to_string(), "mono dim"))); left.append(&t.root); left.set_width_request(400);
    let right = ui::vbox(0); let r = ui::hbox(8); r.add_css_class("tool-row"); m.title.set_hexpand(true); m.title.set_ellipsize(gtk::pango::EllipsizeMode::End); r.append(&m.title); m.rate_box.append(&ui::label("Rate", &["dim"])); m.rate.set_tooltip_text(Some("Messages per second; 0 stops the message")); m.rate_box.append(&m.rate); m.rate_box.append(&ui::label("Hz", &["dim"])); { let m2 = m.clone(); m.rate_box.append(&named(ui::button("Set", &[], move |_| m2.set_rate()), "inspect-set-rate")); } m.rate_box.set_visible(false); r.append(&m.rate_box); right.append(&r);
    let f = &m.ftable; { let m2 = Rc::downgrade(&m); f.text("Field", 210, false, move |i| m2.upgrade().and_then(|m| m.fields.borrow().get(i).map(|f| styled(f.0.clone(), "mono"))).unwrap_or_default()); } { let m2 = Rc::downgrade(&m); f.text("Value", -150, false, move |i| m2.upgrade().and_then(|m| m.fields.borrow().get(i).map(|f| styled(f.1.clone(), "mono"))).unwrap_or_default()); }
    { let (a, b) = (m.clone(), m.clone()); f.custom("Plot", 56, move |r| { let k = gtk::CheckButton::builder().halign(gtk::Align::Center).tooltip_text("Plot this field").build(); let (a, r) = (a.clone(), r.clone()); k.connect_toggled(move |k| { let n = r.get().and_then(|i| a.fields.borrow().get(i).map(|f| f.0.clone())); if let Some(n) = n { a.trace(&n, k.is_active()) } }); k.upcast() }, move |i, w| if let Some(k) = w.downcast_ref::<gtk::CheckButton>() { let f = b.fields.borrow().get(i).cloned(); k.set_visible(f.as_ref().is_some_and(|f| f.2)); let on = f.is_some_and(|f| b.traced(&f.0)); if k.is_active() != on { k.set_active(on); } }); }
    right.append(&f.root); let r = ui::hbox(8); r.add_css_class("tool-row"); let l = ui::label("Live plot", &["section"]); r.append(&l); r.append(&spacer()); let w = gtk::DropDown::from_strings(&["10 s", "30 s", "2 min", "10 min"]); w.set_selected(1); { let p = m.plot.clone(); w.connect_selected_notify(move |w| p.set_time_window([10.0, 30.0, 120.0, 600.0].get(w.selected() as usize).copied().unwrap_or(30.0))); } r.append(&w); { let p = m.plot.clone(); m.paused.connect_toggled(move |b| p.set_paused(b.is_active())); } r.append(&m.paused); { let m2 = m.clone(); r.append(&ui::button("Clear", &[], move |_| m2.clear_plot())); } m.plot.set_capacity(60_000);
    m.plot_box.append(&r); m.plot_box.append(&m.plot); m.plot_box.set_height_request(260); m.plot_box.set_visible(false); right.append(&m.plot_box); right.set_hexpand(true);
    let body = gtk::Paned::new(gtk::Orientation::Horizontal); body.set_start_child(Some(&left)); body.set_end_child(Some(&right)); body.set_shrink_start_child(false); body.set_shrink_end_child(false); body.set_resize_start_child(false);
    let stack = gtk::Stack::new(); stack.add_named(&ui::empty("network-offline-symbolic", "No messages", "Connect a vehicle with the button at the top left to see its messages."), Some("empty")); stack.add_named(&body, Some("live"));
    { let m2 = m.clone(); t.connect_selected(move |i| { let k = i.and_then(|i| { let r = m2.shown.borrow().get(i).copied()?; m2.rows.borrow().get(r).map(|r| (r.sys, r.comp, r.msgid, r.hz)) }); if let Some((s, c, id, hz)) = k { m2.pick((s, c, id), hz); } }); } { let m2 = m.clone(); m.search.set_search_delay(0); m.search.connect_search_changed(move |_| m2.filter()); }
    { let (m2, s) = (m.clone(), stack.clone()); ctx.on_state(&stack, move |_, _| m2.tick(&s)); } stack.upcast()
}
impl Messages {
    fn tick(self: &Rc<Self>, stack: &gtk::Stack) {
        // Numbers that change more than a few times a second cannot be read.
        if self.last.get().elapsed().as_millis() >= 240 { self.last.set(Instant::now()); let mut v = self.ctx.hub.message_stats(); v.sort_by(|a, b| (a.name, a.sys, a.comp).cmp(&(b.name, b.sys, b.comp))); let same = { let o = self.rows.borrow(); o.len() == v.len() && o.iter().zip(&v).all(|(a, b)| (a.sys, a.comp, a.msgid) == (b.sys, b.comp, b.msgid)) }; let any = !v.is_empty(); *self.rows.borrow_mut() = v; if same { self.table.refresh() } else { self.filter() } let n = if any { "live" } else { "empty" }; if stack.visible_child_name().as_deref() != Some(n) { stack.set_visible_child_name(n); } }
        if self.last_fields.get().elapsed().as_millis() >= 95 { self.last_fields.set(Instant::now()); self.decode(); }
    }
    fn filter(&self) { let q = self.search.text().to_uppercase(); let q = q.trim(); let v: Vec<usize> = self.rows.borrow().iter().enumerate().filter(|(_, r)| r.name.contains(&q.replace(' ', "_")) || r.msgid.to_string() == q).map(|x| x.0).collect(); let n = v.len(); *self.shown.borrow_mut() = v; self.table.set_len(n); ui::set_text(&self.count, &n.to_string()); let k = self.picked.get(); let at = { let r = self.rows.borrow(); self.shown.borrow().iter().position(|i| r.get(*i).map(|r| (r.sys, r.comp, r.msgid)) == k) }; if k.is_some() && at != self.table.selected() { self.table.select(at); } }
    fn pick(self: &Rc<Self>, k: Key, hz: f32) { if self.picked.replace(Some(k)) == Some(k) { return; } self.rate.set_value(hz.round().max(if hz > 0.0 { 1.0 } else { 0.0 }) as f64); self.rate_box.set_visible(true); self.fields.borrow_mut().clear(); self.decode(); self.ftable.scroll_top(); }
    fn decode(&self) {
        let Some(k) = self.picked.get() else { return }; let f = self.rows.borrow().iter().find(|r| (r.sys, r.comp, r.msgid) == k).map(|r| (r.name, r.last.clone())); let Some((n, _)) = f else { return }; let Some(last) = self.ctx.hub.message_stats().into_iter().find(|r| (r.sys, r.comp, r.msgid) == k).map(|r| r.last) else { return };
        ui::set_text(&self.title, &format!("{n}  ({}) from {}/{}", k.2, k.0, k.1)); let v = match last.decode().and_then(|m| serde_json::to_value(&m).ok()) { Some(v) => flatten(&v), None => vec![("(not in the MAVLink definitions)".into(), last.payload.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" "), false)] }; let len = v.len(); *self.fields.borrow_mut() = v; self.ftable.set_len(len);
    }
    fn traced(&self, f: &str) -> bool { self.picked.get().is_some_and(|k| self.traces.borrow().iter().any(|t| t.key == k && t.field == f)) }
    fn trace(self: &Rc<Self>, f: &str, on: bool) {
        let Some(k) = self.picked.get() else { return }; if on == self.traced(f) { return; }
            if on { let n = self.rows.borrow().iter().find(|r| (r.sys, r.comp, r.msgid) == k).map(|r| r.name).unwrap_or(""); let multi = self.traces.borrow().iter().any(|t| t.key.0 != k.0); let id = self.plot.add_series(&format!("{}{n}.{f}", if multi { format!("{}:", k.0) } else { String::new() }), ""); self.traces.borrow_mut().push(Trace { key: k, field: f.into(), id }); if !self.taps.borrow().contains_key(&k) { self.taps.borrow_mut().insert(k, self.ctx.hub.tap(Some(k.0), &[k.2])); } }
        else { let keep: Vec<_> = self.traces.borrow().iter().filter(|t| !(t.key == k && t.field == f)).map(|t| (t.key, t.field.clone())).collect(); self.plot.remove_all_series(); let names: HashMap<Key, &'static str> = self.rows.borrow().iter().map(|r| ((r.sys, r.comp, r.msgid), r.name)).collect(); *self.traces.borrow_mut() = keep.into_iter().map(|(key, field)| Trace { id: self.plot.add_series(&format!("{}.{field}", names.get(&key).unwrap_or(&"")), ""), key, field }).collect(); let t = self.traces.borrow(); self.taps.borrow_mut().retain(|k, _| t.iter().any(|t| t.key == *k)); }
        self.plot_box.set_visible(!self.traces.borrow().is_empty()); if self.traces.borrow().is_empty() || self.ticking.replace(true) { return; }
        // Every message counts here, not only the latest, so they are taken from a tap.
        let m = self.clone(); glib::timeout_add_local(Duration::from_millis(33), move || { m.drain(); if m.traces.borrow().is_empty() { m.ticking.set(false); glib::ControlFlow::Break } else { glib::ControlFlow::Continue } });
    }
    fn drain(&self) { for (k, rx) in self.taps.borrow().iter() { for f in rx.try_iter() { if f.comp != k.1 { continue; } let t0 = self.start.get().unwrap_or_else(|| { self.start.set(Some(f.time_us)); f.time_us }); let t = (f.time_us as i64 - t0 as i64) as f64 / 1e6; let Some(v) = f.decode().and_then(|m| serde_json::to_value(&m).ok()) else { continue }; for x in self.traces.borrow().iter().filter(|x| x.key == *k) { self.plot.push(x.id, t, number(&v, &x.field)); } } } }
    fn clear_plot(&self) { self.traces.borrow_mut().clear(); self.taps.borrow_mut().clear(); self.plot.remove_all_series(); self.plot_box.set_visible(false); self.paused.set_active(false); self.ftable.refresh(); }
    fn set_rate(&self) { let Some(k) = self.picked.get() else { return }; let hz = self.rate.value() as f32; let v = typhon_core::Vehicle { hub: self.ctx.hub.clone(), id: typhon_core::VehicleId { sys: k.0, comp: k.1 } }; let n = typhon_core::frame::message_name(k.2); let t = if hz > 0.0 { format!("{n} set to {hz} Hz") } else { format!("{n} stopped") }; self.ctx.run(move || v.message_interval(k.2, hz), move |c, r| match r { Ok(()) => c.toast(&t), Err(e) => c.error(&e.to_string()) }); }
}

fn console(ctx: &Rc<Ctx>) -> gtk::Widget {
    let b = ui::vbox(0); let r = ui::hbox(8); r.add_css_class("tool-row"); let search = named(gtk::SearchEntry::builder().placeholder_text("Filter text").hexpand(true).build(), "console-search"); let level = gtk::DropDown::from_strings(&["Everything", "Info and worse", "Warnings and errors", "Errors only"]); level.set_tooltip_text(Some("Least severity")); let follow = gtk::ToggleButton::builder().label("Follow").active(true).tooltip_text("Keep the newest message in view").build(); let count = ui::label("", &["dim"]);
    let lines: Rc<RefCell<VecDeque<Line>>> = Default::default(); let shown: Rc<RefCell<Vec<usize>>> = Default::default(); let t = Table::new(Select::Many); let dirty: Rc<Cell<bool>> = Rc::new(Cell::new(true)); let get = |f: fn(&Line) -> crate::table::Text| { let (l, s) = (lines.clone(), shown.clone()); move |i: usize| s.borrow().get(i).and_then(|i| l.borrow().get(*i).map(f)).unwrap_or_default() };
    fn class(s: u8) -> &'static str { match s { 0..=3 => "danger", 4 => "warn", _ => "" } } const NAMES: [&str; 8] = ["Emergency", "Alert", "Critical", "Error", "Warning", "Notice", "Info", "Debug"];
    t.text("Time", 84, false, get(|l| styled(l.time.clone(), "mono dim"))); t.text("System", 64, true, get(|l| styled(l.sys.to_string(), "mono dim"))); t.text("Severity", 92, false, get(|l| styled(NAMES.get(l.severity as usize).copied().unwrap_or("?"), if l.severity > 5 { "dim" } else { class(l.severity) }))); t.text("Message", -240, false, get(|l| styled(l.text.clone(), class(l.severity)))); named(t.view.clone(), "console-table");
    // The vehicle may have spoken before this page was built.
    let seen: Rc<RefCell<std::collections::HashSet<typhon_core::VehicleId>>> = Default::default();
    { let (l, d) = (lines.clone(), dirty.clone()); let push = move |sys: u8, severity: u8, text: &str, us: u64| { let mut l = l.borrow_mut(); l.push_back(Line { time: local_time(us), sys, severity, text: text.into() }); if l.len() > 5000 { l.drain(..500); } d.set(true); }; ctx.on_event(move |c, e| match e { Event::VehicleFound(id) if seen.borrow_mut().insert(*id) => if let Some(s) = c.hub.snapshot(*id) { for m in &s.messages { push(id.sys, m.severity, &m.text, m.time_us); } }, Event::Text { vehicle, severity, text } => if !seen.borrow_mut().insert(*vehicle) { push(vehicle.sys, *severity, text, typhon_core::now_us()) } else if let Some(s) = c.hub.snapshot(*vehicle) { for m in &s.messages { push(vehicle.sys, m.severity, &m.text, m.time_us); } }, _ => {} }); }
    let update = { let (l, s, t, q, k, d, f, n) = (lines.clone(), shown.clone(), t.clone(), search.clone(), level.clone(), dirty.clone(), follow.clone(), count.clone()); Rc::new(move || { if !d.replace(false) { return; } let q = q.text().to_lowercase(); let max = [7, 6, 4, 3][(k.selected() as usize).min(3)]; let v: Vec<usize> = l.borrow().iter().enumerate().filter(|(_, l)| l.severity <= max && (q.is_empty() || l.text.to_lowercase().contains(&q))).map(|x| x.0).collect(); let c = v.len(); *s.borrow_mut() = v; t.set_len(c); ui::set_text(&n, &c.to_string()); if f.is_active() && c > 0 { t.scroll_to(c - 1); } }) };
    search.set_search_delay(0); { let (u, d) = (update.clone(), dirty.clone()); search.connect_search_changed(move |_| { d.set(true); u() }); } { let (u, d) = (update.clone(), dirty.clone()); level.connect_selected_notify(move |_| { d.set(true); u() }); } { let (u, d) = (update.clone(), dirty.clone()); follow.connect_toggled(move |_| { d.set(true); u() }); } { let u = update.clone(); ctx.on_state(&b, move |_, _| u()); }
    let copy = { let (l, s, t, c) = (lines.clone(), shown.clone(), t.clone(), ctx.clone()); move || { let sel = t.all_selected(); let s = s.borrow(); let l = l.borrow(); let pick: Vec<usize> = if sel.is_empty() { s.clone() } else { sel.iter().filter_map(|i| s.get(*i).copied()).collect() }; let x: String = pick.iter().filter_map(|i| l.get(*i)).map(|l| format!("{} {} {}\n", l.time, NAMES.get(l.severity as usize).copied().unwrap_or("?"), l.text)).collect(); if let Some(d) = gtk::gdk::Display::default() { d.clipboard().set_text(&x); } c.toast(&format!("{} messages copied", pick.len())); } };
    let k = gtk::EventControllerKey::new(); { let copy = copy.clone(); k.connect_key_pressed(move |_, k, _, m| if k == gtk::gdk::Key::c && m.contains(gtk::gdk::ModifierType::CONTROL_MASK) { copy(); glib::Propagation::Stop } else { glib::Propagation::Proceed }); } t.view.add_controller(k);
    r.append(&search); r.append(&level); r.append(&count); r.append(&follow); let cp = named(ui::button("Copy", &[], move |_| copy()), "console-copy"); cp.set_tooltip_text(Some("Copy the selected messages, or all that are shown")); r.append(&cp); { let (l, d, u) = (lines, dirty, update); r.append(&ui::button("Clear", &[], move |_| { l.borrow_mut().clear(); d.set(true); u() })); } b.append(&r); b.append(&t.root); b.upcast()
}
fn local_time(us: u64) -> String { glib::DateTime::from_unix_local((us / 1_000_000) as i64).and_then(|d| d.format("%H:%M:%S")).map(|s| s.to_string()).unwrap_or_default() }

fn links(ctx: &Rc<Ctx>) -> gtk::Widget {
    let b = ui::vbox(12); ui::margins(&b, 16); let last: RefCell<HashMap<u32, (u64, u64, Instant)>> = Default::default(); let shown = RefCell::new(String::new()); let when = Cell::new(Instant::now() - Duration::from_secs(5));
    let root = ui::scroll(&b); ctx.on_state(&root, move |c, s| {
        if when.get().elapsed().as_millis() < 1000 { return; } when.set(Instant::now()); let mut blocks: Vec<(String, Vec<(&str, String)>)> = vec![]; let mut l2 = last.borrow_mut();
        for l in c.hub.links() { let now = Instant::now(); let (rx, tx) = match l2.insert(l.id, (l.rx_bytes, l.tx_bytes, now)) { Some((a, b, t)) => { let d = t.elapsed().as_secs_f64().max(0.1); ((l.rx_bytes.saturating_sub(a)) as f64 / d, (l.tx_bytes.saturating_sub(b)) as f64 / d) } None => (0.0, 0.0) };
            blocks.push((format!("{}{}", l.spec, if l.forward { "  (forwarding)" } else { "" }), vec![("State", match &l.state { LinkState::Up => "Connected".into(), LinkState::Connecting => "Connecting…".into(), LinkState::Closed => "Closed".into(), LinkState::Down(e) => format!("Retrying: {e}") }), ("Received", format!("{}   {}/s", bytes(l.rx_bytes as f64), bytes(rx))), ("Sent", format!("{}   {}/s", bytes(l.tx_bytes as f64), bytes(tx))), ("Unreadable", bytes(l.bad_bytes as f64)), ("Systems heard", l.systems.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(", "))])); }
        if let Some(s) = s { let mut v = vec![("Frames received", s.rx_frames.to_string()), ("Frames lost", s.lost_frames.to_string()), ("Quality", s.link_quality.map(|q| format!("{q:.0} %")).unwrap_or_else(|| "–".into())), ("Last heartbeat", format!("{:.0} s ago", s.heartbeat_age))]; if let Some(r) = &s.radio { v.extend([("Radio here", format!("signal {}, noise {}", r.rssi, r.noise)), ("Radio on the vehicle", format!("signal {}, noise {}", r.remote_rssi, r.remote_noise)), ("Radio errors", format!("{} lost, {} repaired", r.rx_errors, r.fixed))]); } blocks.push((format!("Vehicle {}", s.id.sys), v)); }
        let key = format!("{blocks:?}"); if *shown.borrow() == key { return; } *shown.borrow_mut() = key; clear(&b); if blocks.is_empty() { b.append(&ui::empty("network-offline-symbolic", "Not connected", "Connect with the button at the top left.")); }
        for (t, v) in blocks { let p = ui::vbox(6); p.add_css_class("panel"); p.append(&ui::label(&t, &["heading"])); let g = gtk::Grid::builder().column_spacing(24).row_spacing(4).build(); for (i, (k, x)) in v.iter().enumerate() { let l = ui::label(k, &["dim"]); l.set_width_chars(20); g.attach(&l, 0, i as i32, 1, 1); let x = ui::wrapped(x, &["mono"]); x.set_selectable(false); g.attach(&x, 1, i as i32, 1, 1); } p.append(&g); b.append(&p); }
    }); root.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn json_paths() { let v = serde_json::json!({"type": "X", "a": 1.5, "b": [1, 2], "c": {"type": "MAV_OK"}, "d": {"e": 7}, "s": "hi\0\0"}); let f = flatten(&v); assert_eq!(f.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["a", "b[0]", "b[1]", "c", "d.e", "s"]); assert_eq!(f[3].1, "MAV_OK"); assert_eq!(f[5].1, "hi"); assert_eq!(number(&v, "b[1]"), Some(2.0)); assert_eq!(number(&v, "d.e"), Some(7.0)); assert_eq!(number(&v, "nope[3]"), None); }
}
