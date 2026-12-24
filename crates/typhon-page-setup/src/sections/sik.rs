//! Settings of a pair of SiK telemetry radios.
use super::firmware::{host, release_port};
use crate::form::{actions, dropdown, every, named_button, parse_number, plain_row, View};
use gtk4 as gtk;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use typhon_firmware::{ports::{PortInfo, PortKind}, sik::{self, mismatches, setting_info, RadioInfo, Session, Settings, Side, BAUDS}, transport::Transport};
use typhon_ui::ui;

#[derive(Clone, Debug, Default)]
pub struct Pair { pub local: Settings, pub remote: Option<Settings>, pub info: RadioInfo, pub remote_info: Option<RadioInfo>, pub why: String }
/// Edits; `both` holds settings that must be equal on the two radios.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Edits { pub both: BTreeMap<String, u32>, pub local: BTreeMap<String, u32>, pub remote: BTreeMap<String, u32> }
impl Edits { fn len(&self) -> usize { self.both.len() + self.local.len() + self.remote.len() } }
type Port = Box<dyn Transport + Send>;

fn open(path: &std::path::Path) -> Result<Session<Port>, String> { let p = host().open(path, 57_600).map_err(|e| format!("{} cannot be opened: {e}", path.display()))?; sik::connect(p, &BAUDS).map_err(|(e, _)| e.to_string()) }
fn read_pair(s: &mut Session<Port>) -> Result<Pair, String> { let mut p = Pair { info: s.info(Side::Local).map_err(|e| e.to_string())?, local: s.settings(Side::Local).map_err(|e| e.to_string())?, ..Default::default() }; match s.settings(Side::Remote) { Ok(r) => { p.remote_info = s.info(Side::Remote).ok(); p.remote = Some(r); } Err(e) => p.why = e.to_string() } Ok(p) }
pub fn read(path: &std::path::Path) -> Result<Pair, String> { let mut s = open(path)?; let r = read_pair(&mut s); let _ = s.exit(); r }
/// Write, restart the radios, and read them again.
pub fn write(path: &std::path::Path, e: &Edits, remote: bool) -> Result<Pair, String> {
    let list = |m: &BTreeMap<String, u32>| m.iter().map(|(n, v)| (n.clone(), *v)).collect::<Vec<_>>(); let refs = |v: &[(String, u32)]| -> Vec<(String, u32)> { v.to_vec() }; let mut s = open(path)?;
    let side = |s: &mut Session<Port>, side, m: Vec<(String, u32)>| -> Result<(), String> { let v: Vec<(&str, u32)> = m.iter().map(|(n, v)| (n.as_str(), *v)).collect(); s.apply(side, &v).map(drop).map_err(|e| e.to_string()) };
    if remote { side(&mut s, Side::Remote, list(&e.remote)).map_err(|e| format!("The radio on the vehicle was not changed: {e}"))?; } side(&mut s, Side::Local, list(&e.local))?;
    if remote { let b = refs(&list(&e.both)); let v: Vec<(&str, u32)> = b.iter().map(|(n, v)| (n.as_str(), *v)).collect(); s.apply_to_both(&v).map(drop).map_err(|(e, s)| { let _ = s.exit(); format!("The shared settings were not changed: {e}") })?; }
    else { side(&mut s, Side::Local, list(&e.both))?; s.reboot_local().map(drop).map_err(|e| e.to_string())?; }
    // The radios need a moment to find each other again.
    let mut h = host(); h.sleep(std::time::Duration::from_secs(3)); let mut last = read(path)?; if remote && last.remote.is_none() { h.sleep(std::time::Duration::from_secs(3)); last = read(path)?; } Ok(last)
}
fn words(name: &str, v: u32) -> String { match (name, v) { ("ECC" | "OPPRESEND" | "MANCHESTER" | "RTSCTS", 0) | ("LBT_RSSI", 0) => "Off".into(), ("ECC" | "OPPRESEND" | "MANCHESTER" | "RTSCTS", 1) => "On".into(), ("MAVLINK", 0) => "Raw data".into(), ("MAVLINK", 1) => "MAVLink".into(), ("MAVLINK", 2) => "Low latency".into(), ("SERIAL_SPEED", v) => typhon_baud(v), _ => v.to_string() } }
fn typhon_baud(v: u32) -> String { match v { 1 => "1200", 2 => "2400", 4 => "4800", 9 => "9600", 19 => "19200", 38 => "38400", 57 => "57600", 115 => "115200", 230 => "230400", 460 => "460800", 921 => "921600", _ => return format!("{v} kBd") }.into() }

pub fn build(v: &Rc<View>) {
    let c = v.card("Radio on this computer", "Both radios need power. Reading interrupts the telemetry link for a few seconds."); let ports = dropdown(&["No radio found".into()]); ports.set_width_request(320); ports.set_widget_name("sik-port"); plain_row(&c, "Port", "", &ports); let go = named_button("sik-read", "Read settings", &["suggested-action"], |_| {}); let text = ui::wrapped("", &["card-body"]); text.set_widget_name("sik-text"); c.append(&text); actions(&c, &[go.upcast_ref()]);
    let list: Rc<RefCell<Vec<PortInfo>>> = Default::default(); let card = v.card("Settings", "Values with one field must be the same on both radios and are changed on both together."); card.set_visible(false); let grid = gtk::Grid::builder().row_spacing(6).column_spacing(12).build(); grid.add_css_class("card-body"); card.append(&grid);
    let count = ui::label("", &["dim"]); let write_b = named_button("sik-write", "Write to the radios…", &["suggested-action"], |_| {}); actions(&card, &[count.upcast_ref(), write_b.upcast_ref()]);
    let scan = { let (m, ports, list, go) = (v.m.clone(), ports.clone(), list.clone(), go.clone()); let first = Cell::new(true); Rc::new(move || { let Some(c) = m.try_ctx() else { return }; let (ports, list, go) = (ports.clone(), list.clone(), go.clone()); let first = first.replace(false); c.run(|| host().list().into_iter().filter(|p| matches!(p.kind, PortKind::TelemetryRadio | PortKind::UsbSerial)).collect::<Vec<_>>(), move |_, l| { if !first && *list.borrow() == l { return; } let n: Vec<String> = if l.is_empty() { vec!["No radio found".into()] } else { l.iter().map(|p| format!("{} · {}", p.product.as_deref().unwrap_or(p.kind.label()), p.path.display())).collect() }; let n: Vec<&str> = n.iter().map(|s| s.as_str()).collect(); ports.set_model(Some(&gtk::StringList::new(&n))); go.set_sensitive(!l.is_empty()); *list.borrow_mut() = l; }); }) }; scan(); { let s = scan.clone(); every(&ports, 2000, move || s()); }
    let pair: Rc<RefCell<Option<Pair>>> = Default::default(); let edits: Rc<RefCell<Edits>> = Default::default(); let busy = Rc::new(Cell::new(false)); let path: Rc<RefCell<PathBuf>> = Default::default();
    let update = { let (e, count, w, busy) = (edits.clone(), count.clone(), write_b.clone(), busy.clone()); Rc::new(move || { let n = e.borrow().len(); ui::set_text(&count, &if n == 0 { "No changes".into() } else { format!("{n} changed") }); w.set_sensitive(n > 0 && !busy.get()); }) };
    // Show what was read, one row per setting that the radio has.
    let show = { let (grid, card, text, pair, edits, update) = (grid.clone(), card.clone(), text.clone(), pair.clone(), edits.clone(), update.clone()); Rc::new(move || {
        let p = pair.borrow(); let Some(p) = p.as_ref() else { return }; while let Some(w) = grid.first_child() { grid.remove(&w); } card.set_visible(true); *edits.borrow_mut() = Edits::default();
        let bad = p.remote.as_ref().map(|r| mismatches(&p.local, r)).unwrap_or_default(); let mut t = format!("This computer: {}", p.info.version); match (&p.remote, &p.remote_info) { (Some(_), Some(i)) => t.push_str(&format!("\nVehicle: {}", i.version)), (Some(_), None) => {} _ => t.push_str("\nThe radio on the vehicle does not answer. Changing a shared setting now would separate the two radios until the other one gets the same value.") } if !bad.is_empty() { t.push_str(&format!("\nThese differ although they must be equal: {}", bad.join(", "))); } ui::set_text(&text, &t); ui::set_level(&text, if p.remote.is_none() || !bad.is_empty() { "warn" } else { "" });
        grid.attach(&ui::label("This computer", &["dim", "caption"]), 1, 0, 1, 1); if p.remote.is_some() { grid.attach(&ui::label("Vehicle", &["dim", "caption"]), 2, 0, 1, 1); }
        for (row, r) in p.local.0.iter().filter(|r| r.index != 0).enumerate() {
            let row = row as i32 + 1; let i = setting_info(&r.name); let both = i.is_some_and(|i| i.must_match) && p.remote.is_some(); let l = ui::vbox(0); l.set_hexpand(true); l.append(&ui::label(&r.name, &["param-name"])); if let Some(i) = i { l.append(&ui::wrapped(i.description, &["dim", "caption"])); } grid.attach(&l, 0, row, 1, 1);
            let field = |side: &'static str, old: u32| -> gtk::Widget {
                let (name, e, up) = (r.name.clone(), edits.clone(), update.clone()); let set = move |v: u32| { let mut e = e.borrow_mut(); let m = match side { "both" => &mut e.both, "local" => &mut e.local, _ => &mut e.remote }; if v == old && side != "both" { m.remove(&name); } else { m.insert(name.clone(), v); } drop(e); up(); };
                match i.filter(|i| !i.choices.is_empty()) {
                    Some(i) => { let mut c = i.choices.to_vec(); if !c.contains(&old) { c.push(old); c.sort(); } let d = dropdown(&c.iter().map(|v| words(&r.name, *v)).collect::<Vec<_>>()); d.set_selected(c.iter().position(|v| *v == old).unwrap_or(0) as u32); d.connect_selected_notify(move |d| if let Some(v) = c.get(d.selected() as usize) { set(*v); }); d.upcast() }
                    None => { let e = gtk::Entry::builder().text(old.to_string()).width_chars(8).xalign(1.0).build(); e.connect_changed(move |e| match parse_number(&e.text()).filter(|v| *v >= 0.0 && v.fract() == 0.0 && *v < 1e9) { Some(_) => { e.remove_css_class("error"); if let Ok(v) = e.text().trim().parse() { set(v); } } None => e.add_css_class("error") }); e.upcast() }
                }
            };
            let a = field(if both { "both" } else { "local" }, r.value); a.set_widget_name(&format!("sik:{}:{}", if both { "both" } else { "local" }, r.name)); a.set_valign(gtk::Align::Center); if bad.iter().any(|b| *b == r.name) { a.add_css_class("warning"); } grid.attach(&a, 1, row, if both { 2 } else { 1 }, 1);
            if let (false, Some(x)) = (both, p.remote.as_ref().and_then(|x| x.get(&r.name))) { let w = field("remote", x); w.set_widget_name(&format!("sik:remote:{}", r.name)); w.set_valign(gtk::Align::Center); grid.attach(&w, 2, row, 1, 1); }
        } update();
    }) };
    { let (m, ports, list, text, pair, show, path) = (v.m.clone(), ports.clone(), list.clone(), text.clone(), pair.clone(), show.clone(), path.clone()); go.connect_clicked(move |b| {
        let c = m.ctx(); let Some(p) = list.borrow().get(ports.selected() as usize).cloned() else { return c.error("No radio found on USB") }; let again = match release_port(&c, &p.path) { Ok(a) => a, Err(e) => return c.error(&e) }; *path.borrow_mut() = p.path.clone(); b.set_sensitive(false); ui::set_level(&text, ""); ui::set_text(&text, "Reading. This takes up to ten seconds…"); let (b, text, pair, show) = (b.clone(), text.clone(), pair.clone(), show.clone());
        c.run(move || read(&p.path), move |c, r| { b.set_sensitive(true); match r { Ok(p) => { *pair.borrow_mut() = Some(p); show(); } Err(e) => { ui::set_level(&text, "danger"); ui::set_text(&text, &e); } } if let Some(s) = again { c.connect(&s); } });
    }); }
    let m = v.m.clone(); write_b.connect_clicked(move |_| {
        let c = m.ctx(); let e = edits.borrow().clone(); let remote = pair.borrow().as_ref().is_some_and(|p| p.remote.is_some()); let mut t: Vec<String> = e.both.iter().map(|(n, v)| format!("{n} = {v} on both")).collect(); t.extend(e.local.iter().map(|(n, v)| format!("{n} = {v} on this computer"))); t.extend(e.remote.iter().map(|(n, v)| format!("{n} = {v} on the vehicle"))); if e.local.contains_key("SERIAL_SPEED") || e.remote.contains_key("SERIAL_SPEED") { t.push("\nThe serial speed must match the speed of the autopilot's port (SERIALn_BAUD) and of the connection on this computer.".into()); }
            if !remote { t.push("\nThe radio on the vehicle does not answer, so only this one is changed.".into()); }
        let (busy, update, text, pair, show, path) = (busy.clone(), update.clone(), text.clone(), pair.clone(), show.clone(), path.borrow().clone());
        c.confirm("Write to the radios?", &format!("{}\n\nThe radios restart. Do not do this in flight.", t.join("\n")), "Write", true, move |c| {
            let again = match release_port(c, &path) { Ok(a) => a, Err(e) => return c.error(&e) }; busy.set(true); update(); ui::set_text(&text, "Writing, then reading back…"); let (busy, update, text, pair, show) = (busy.clone(), update.clone(), text.clone(), pair.clone(), show.clone());
            c.run(move || write(&path, &e, remote), move |c, r| { busy.set(false); match r { Ok(p) => { let lost = remote && p.remote.is_none(); *pair.borrow_mut() = Some(p); show(); if lost { c.error("Written, but the radio on the vehicle has not come back yet. Read again in a moment."); } else { c.toast("Radio settings written and checked"); } } Err(e) => { update(); ui::set_level(&text, "danger"); ui::set_text(&text, &e); c.error(&e); } } if let Some(s) = again { c.connect(&s); } });
        });
    }); 
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn names() { assert_eq!(words("SERIAL_SPEED", 57), "57600"); assert_eq!(words("ECC", 1), "On"); assert_eq!(words("NETID", 25), "25"); }
}
