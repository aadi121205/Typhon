//! Command sender and file browser of the Inspect page.
use crate::common::{self, bytes, clear, file_name, named, spacer};
use crate::table::{styled, Select, Table};
use gtk::prelude::*;
use gtk4 as gtk;
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::{atomic::{AtomicBool, Ordering::Relaxed}, Arc};
use std::time::{Duration, Instant};
use typhon_core::ftp::{DirEntry, Ftp};
use typhon_core::{Error, Vehicle};
use typhon_ui::{ui, Ctx};
use typhon_widgets::HoldButton;

pub struct Command { pub id: u16, pub name: &'static str, pub located: bool, pub about: &'static str, /// Label, unit and explanation; empty when unused.
    pub params: [(&'static str, &'static str, &'static str); 7] }
/// Every MAV_CMD of the common and ArduPilot definitions.
pub fn command_list() -> Vec<Command> {
    include_str!("../data/mav_cmd.tsv").lines().filter(|l| !l.starts_with('#')).filter_map(|l| { let f: Vec<&'static str> = l.split('\t').collect(); Some(Command { id: f.first()?.parse().ok()?, name: f.get(1)?, located: *f.get(2)? == "1", about: f.get(3)?, params: std::array::from_fn(|i| { let mut p = f.get(i + 4).copied().unwrap_or("").splitn(3, '|'); (p.next().unwrap_or(""), p.next().unwrap_or(""), p.next().unwrap_or("")) }) }) }).collect()
}
/// Commands that can start motors or drop the vehicle: these need a held button.
pub fn dangerous(id: u16) -> bool { matches!(id, 22 | 84 | 185 | 208 | 209 | 310 | 400 | 420) }

pub fn commands(ctx: &Rc<Ctx>) -> gtk::Widget {
    let list = Rc::new(command_list()); let left = ui::vbox(0); left.add_css_class("side"); left.set_width_request(330); let r = ui::hbox(0); r.add_css_class("tool-row"); let search = named(gtk::SearchEntry::builder().placeholder_text("Search commands or enter a number").hexpand(true).build(), "command-search"); r.append(&search); left.append(&r); let t = Table::new(Select::One); let shown: Rc<RefCell<Vec<usize>>> = Rc::new(RefCell::new((0..list.len()).collect()));
    { let (l, s) = (list.clone(), shown.clone()); t.text("Id", 60, true, move |i| s.borrow().get(i).map(|i| styled(l[*i].id.to_string(), "mono dim")).unwrap_or_default()); } { let (l, s) = (list.clone(), shown.clone()); t.text("Command", -160, false, move |i| s.borrow().get(i).map(|i| styled(l[*i].name, "mono")).unwrap_or_default()); } t.set_len(list.len()); left.append(&t.root); named(t.view.clone(), "command-table");
    let form = ui::vbox(8); ui::margins(&form, 16); form.append(&ui::wrapped("Pick a command. Nothing is sent before you confirm it.", &["dim"])); let answers = ui::vbox(4); let right = ui::vbox(0); right.set_hexpand(true); right.append(&ui::scroll(&form)); ui::margins(&answers, 12); right.append(&gtk::Separator::new(gtk::Orientation::Horizontal)); right.append(&answers);
    { let (l, s, t) = (list.clone(), shown.clone(), t.clone()); search.set_search_delay(0); search.connect_search_changed(move |e| { let q = e.text().trim().to_lowercase(); let w: Vec<&str> = q.split([' ', '_']).filter(|w| !w.is_empty()).collect(); let hit = |c: &Command, deep: bool| c.id.to_string() == q || w.iter().all(|w| c.name.to_lowercase().contains(w) || (deep && c.about.to_lowercase().contains(w))); let mut v: Vec<usize> = (0..l.len()).filter(|i| hit(&l[*i], false)).collect(); let more: Vec<usize> = (0..l.len()).filter(|i| hit(&l[*i], true) && !v.contains(i)).collect(); v.extend(more); let n = v.len(); *s.borrow_mut() = v; t.select(None); t.set_len(n); t.scroll_top(); }); }
    { let (l, s, c) = (list, shown, ctx.clone()); t.connect_selected(move |i| if let Some(i) = i.and_then(|i| s.borrow().get(i).copied()) { fill_form(&c, &form, &answers, &l[i]) }); }
    let b = ui::hbox(0); b.append(&left); b.append(&right); b.upcast()
}
fn fill_form(ctx: &Rc<Ctx>, form: &gtk::Box, answers: &gtk::Box, k: &Command) {
    clear(form); let known = typhon_plan::commands::info(k.id); form.append(&ui::wrapped(&format!("{}  ({})", k.name, k.id), &["title-4", "mono"])); form.append(&ui::wrapped(k.about, &[])); let g = gtk::Grid::builder().column_spacing(12).row_spacing(8).build(); let mut entries: Vec<gtk::Entry> = vec![];
    for (i, (label, unit, about)) in k.params.iter().enumerate() {
        let e = named(gtk::Entry::builder().text("0").width_chars(12).max_width_chars(14).css_classes(["mono"]).build(), &format!("command-p{}", i + 1)); let used = !label.is_empty(); let l = ui::label(&if used { format!("{}  {label}", i + 1) } else { format!("{}  unused", i + 1) }, if used { &[] } else { &["dim"] }); l.set_width_chars(18); g.attach(&l, 0, i as i32, 1, 1); g.attach(&e, 1, i as i32, 1, 1); g.attach(&ui::label(unit, &["dim"]), 2, i as i32, 1, 1);
        // Named values from the mission editor's tables are clearer than the bare definition.
        let ch = known.filter(|_| i < 4).and_then(|c| c.params[i].as_ref()).map(|p| p.choices).filter(|c| !c.is_empty()); let mut t = about.to_string(); if let Some(c) = ch { t += &format!(" ({})", c.iter().map(|(n, s)| format!("{n}: {s}")).collect::<Vec<_>>().join(", ")); } let d = ui::wrapped(&t, &["dim", "caption"]); d.set_hexpand(true); g.attach(&d, 3, i as i32, 1, 1); entries.push(e);
    } form.append(&g);
    let (id, name, located) = (k.id, k.name, k.located); let entries = Rc::new(entries); let read = { let e = entries.clone(); move || -> Result<[f64; 7], String> { let mut o = [0.0; 7]; for (i, e) in e.iter().enumerate() { let t = e.text(); let t = t.trim(); o[i] = if t.eq_ignore_ascii_case("nan") { f64::NAN } else { t.parse::<f64>().ok().filter(|v| v.is_finite()).ok_or(format!("Parameter {} is not a number", i + 1))? }; } if located && !((-90.0..=90.0).contains(&o[4]) && (-180.0..=180.0).contains(&o[5])) { return Err("The position is out of range".into()); } Ok(o) } };
    let send = { let (c, a) = (ctx.clone(), answers.clone()); move |p: [f64; 7]| { let Some(v) = c.vehicle() else { return c.error("No vehicle connected") }; let a = a.clone(); let t = Instant::now(); c.run(move || { let f = p.map(|x| x as f32); if located { v.command_int(name, id, 3, [f[0], f[1], f[2], f[3]], p[4], p[5], f[6]) } else { v.command_wait(name, id, f, Duration::from_secs(10)) } }, move |c, r| { let (s, k) = match &r { Ok(()) => (format!("{name}: accepted after {:.0} ms", t.elapsed().as_secs_f64() * 1e3), "ok"), Err(e) => (e.to_string(), "danger") }; let l = ui::wrapped(&s, &[k]); l.set_widget_name("command-answer"); a.prepend(&l); while a.observe_children().n_items() > 6 { if let Some(x) = a.last_child() { a.remove(&x); } } c.toast(&s); }); } };
    let r = ui::hbox(8); r.set_margin_top(8); if dangerous(id) { form.append(&ui::wrapped("This can start motors or make a flying vehicle fall.", &["danger"])); let h = named(HoldButton::new("Hold to send"), "command-hold"); h.add_css_class("danger-action"); let c = ctx.clone(); h.connect_confirmed(move |_| match read() { Ok(p) => send(p), Err(e) => c.error(&e) }); r.append(&h); }
    else { let c = ctx.clone(); r.append(&named(ui::button("Send…", &["suggested-action", "action-button"], move |_| match read() { Err(e) => c.error(&e), Ok(p) => { let send = send.clone(); let who = c.state().map(|s| format!("{:?} {}{}", s.class, s.id.sys, if s.armed { ", which is ARMED" } else { "" })).unwrap_or_else(|| "the vehicle".into()); c.confirm(&format!("Send {name}?"), &format!("To {who}.\nParameters: {}", p.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(", ")), "Send", false, move |_| send(p)) } }), "command-send")); } form.append(&r);
}

struct Files { ctx: Rc<Ctx>, path: RefCell<String>, list: Rc<RefCell<Vec<DirEntry>>>, table: Table, entry: gtk::Entry, note: gtk::Label, bar: gtk::ProgressBar, bar_row: gtk::Box, bar_text: gtk::Label, stop: RefCell<Option<Arc<AtomicBool>>>, shown: Cell<Option<typhon_core::VehicleId>>, act: gtk::Box }
pub fn files(ctx: &Rc<Ctx>) -> gtk::Widget {
    let f = Rc::new(Files { ctx: ctx.clone(), path: RefCell::new("/".into()), list: Default::default(), table: Table::new(Select::One), entry: named(gtk::Entry::builder().text("/").hexpand(true).css_classes(["mono"]).build(), "files-path"), note: ui::wrapped("", &["dim"]), bar: gtk::ProgressBar::builder().hexpand(true).valign(gtk::Align::Center).build(), bar_row: ui::hbox(8), bar_text: ui::label("", &["numeric"]), stop: Default::default(), shown: Cell::new(None), act: ui::hbox(6) });
    let b = ui::vbox(0); let r = ui::hbox(6); r.add_css_class("tool-row"); { let f2 = f.clone(); r.append(&named(ui::icon_button("go-up-symbolic", "Up", move |_| { let p = parent(&f2.path.borrow()); f2.go(&p) }), "files-up")); } r.append(&f.entry); { let f2 = f.clone(); f.entry.connect_activate(move |e| f2.go(&e.text())); } { let f2 = f.clone(); r.append(&ui::icon_button("view-refresh-symbolic", "Read again", move |_| { let p = f2.path.borrow().clone(); f2.go(&p) })); }
    { let f2 = f.clone(); r.append(&ui::button("Upload…", &[], move |_| { let f3 = f2.clone(); common::open_file(&f2.ctx, "File to upload", &[], move |p| { let d = f3.path.borrow().clone(); f3.upload(&p, &join(&d, &file_name(&p))) }) })); } { let f2 = f.clone(); let s = ui::button("Upload Lua script…", &[], move |_| { let f3 = f2.clone(); common::open_file(&f2.ctx, "Lua script", &[("Lua scripts", &["lua"])], move |p| f3.script(&p)) }); s.set_tooltip_text(Some("Puts the script into the scripts folder")); r.append(&s); } b.append(&r);
    let t = &f.table; { let l = f.list.clone(); t.custom("", 36, |_| gtk::Image::new().upcast(), move |i, w| if let (Some(m), Some(e)) = (w.downcast_ref::<gtk::Image>(), l.borrow().get(i)) { m.set_icon_name(Some(if e.is_dir { "folder-symbolic" } else { "text-x-generic-symbolic" })) }); } { let l = f.list.clone(); t.text("Name", -200, false, move |i| l.borrow().get(i).map(|e| styled(e.name.clone(), "mono")).unwrap_or_default()); } { let l = f.list.clone(); t.text("Size", 110, true, move |i| l.borrow().get(i).map(|e| styled(if e.is_dir { String::new() } else { bytes(e.size as f64) }, "mono dim")).unwrap_or_default()); }
    { let f2 = f.clone(); t.connect_activate(move |i| { let e = f2.list.borrow().get(i).cloned(); if let Some(e) = e { let p = join(&f2.path.borrow(), &e.name); if e.is_dir { f2.go(&p) } else { f2.save(&e) } } }); } { let a = f.act.clone(); let l = f.list.clone(); t.connect_selected(move |i| a.set_sensitive(i.and_then(|i| l.borrow().get(i).map(|e| !e.is_dir)).unwrap_or(false))); }
    ui::margins(&f.note, 8); b.append(&f.note); b.append(&t.root); let foot = ui::hbox(8); foot.add_css_class("foot"); f.act.set_sensitive(false); { let f2 = f.clone(); f.act.append(&ui::button("Download…", &[], move |_| if let Some(e) = f2.picked() { f2.save(&e) })); } { let f2 = f.clone(); f.act.append(&named(ui::button("Delete…", &[], move |_| if let Some(e) = f2.picked() { f2.delete(&e) }), "files-delete")); } foot.append(&f.act); f.bar_row.append(&f.bar_text); f.bar_row.append(&f.bar); { let f2 = f.clone(); f.bar_row.append(&ui::button("Cancel", &[], move |_| if let Some(s) = f2.stop.borrow().as_ref() { s.store(true, Relaxed) })); } f.bar_row.set_visible(false); f.bar_row.set_hexpand(true); foot.append(&f.bar_row); foot.append(&spacer()); b.append(&foot);
    let g = gtk::gio::SimpleActionGroup::new(); { let f = f.clone(); common::action(&g, "go", move |p| f.go(p)); } { let f = f.clone(); common::action(&g, "script", move |p| f.script(Path::new(p))); } { let f = f.clone(); common::action(&g, "upload", move |p| { let d = f.path.borrow().clone(); f.upload(Path::new(p), &join(&d, &file_name(Path::new(p)))) }); } { let f = f.clone(); common::action(&g, "download", move |p| if let Some((n, to)) = p.split_once('\n') { let from = join(&f.path.borrow(), n); f.download(&from, Path::new(to)) }); } b.insert_action_group("files", Some(&g)); b.set_widget_name("files-page"); { let f2 = f.clone(); common::drop_files(&b, move |p| { let d = f2.path.borrow().clone(); f2.upload(&p, &join(&d, &file_name(&p))) }); }
    let f2 = f.clone(); ctx.on_state(&b, move |c, _| { let id = c.vehicle().map(|v| v.id); if f2.shown.get() != id || (id.is_none() && f2.note.text().is_empty()) { f2.shown.set(id); f2.go("/"); } }); b.upcast()
}
pub fn join(d: &str, n: &str) -> String { if d.ends_with('/') { format!("{d}{n}") } else { format!("{d}/{n}") } }
pub fn parent(p: &str) -> String { match p.trim_end_matches('/').rsplit_once('/') { Some(("", _)) | None => "/".into(), Some((d, _)) => d.into() } }
impl Files {
    fn picked(&self) -> Option<DirEntry> { self.table.selected().and_then(|i| self.list.borrow().get(i).cloned()) }
    fn go(self: &Rc<Self>, p: &str) {
        let Some(v) = self.ctx.vehicle().filter(|_| !common::only_replay(&self.ctx)) else { self.list.borrow_mut().clear(); self.table.set_len(0); ui::set_text(&self.note, "Connect a vehicle to see its files."); self.note.set_visible(true); return }; if self.stop.borrow().is_some() { return self.ctx.toast("Wait for the transfer to finish"); } let p = if p.trim().is_empty() { "/".to_string() } else { p.trim().to_string() }; let (q, f) = (p.clone(), self.clone());
        self.ctx.run(move || { raw_ftp(&v, 0, &[]); Ftp::new(&v).list(&q) }, move |c, r| match r { Ok(mut l) => { l.retain(|e| e.name != "." && e.name != ".."); l.sort_by_key(|e| (!e.is_dir, e.name.to_lowercase())); let n = l.len(); *f.list.borrow_mut() = l; f.table.select(None); f.act.set_sensitive(false); f.table.set_len(n); f.table.scroll_top(); f.entry.set_text(&p); *f.path.borrow_mut() = p; ui::set_text(&f.note, if n == 0 { "This folder is empty." } else { "" }); f.note.set_visible(n == 0); } Err(e) => { let now = f.path.borrow().clone(); f.entry.set_text(&now); c.error(&format!("{p}: {e}")) } });
    }
    /// One transfer at a time: ArduPilot has a single FTP session per link.
    fn transfer(self: &Rc<Self>, what: &str, job: impl FnOnce(&Vehicle, &mut dyn FnMut(u64, u64) -> bool) -> Result<String, Error> + Send + 'static, reload: bool) {
        let Some(v) = self.ctx.vehicle() else { return self.ctx.error("No vehicle connected") }; if self.stop.borrow().is_some() { return self.ctx.toast("Another transfer is running"); } let s = Arc::new(AtomicBool::new(false)); *self.stop.borrow_mut() = Some(s.clone()); self.bar.set_fraction(0.0); ui::set_text(&self.bar_text, what); self.bar_row.set_visible(true); let (f, g, w) = (self.clone(), self.clone(), what.to_string());
        self.ctx.run_progress(move |say| job(&v, &mut |a, b| { say((a, b)); !s.load(Relaxed) }), move |_, (a, b): (u64, u64)| g.bar.set_fraction((a as f64 / b.max(1) as f64).min(1.0)), move |c, r| { *f.stop.borrow_mut() = None; f.bar_row.set_visible(false); match r { Ok(t) => c.toast(&t), Err(Error::Cancelled) => c.toast("Cancelled"), Err(e) => c.error(&format!("{w} failed: {e}")) } if reload { let p = f.path.borrow().clone(); f.go(&p); } });
    }
    fn save(self: &Rc<Self>, e: &DirEntry) { let from = join(&self.path.borrow(), &e.name); let f = self.clone(); common::save_file(&self.ctx, "Save file", &e.name, move |to| f.download(&from, &to)); }
    fn download(self: &Rc<Self>, from: &str, to: &Path) { let (from, to) = (from.to_string(), to.to_path_buf()); self.transfer(&format!("Download of {from}"), move |v, p| { let d = Ftp::new(v).read(&from, p)?; std::fs::write(&to, &d)?; Ok(format!("{} saved, {}", file_name(&to), bytes(d.len() as f64))) }, false); }
    fn upload(self: &Rc<Self>, from: &Path, to: &str) {
        let have = self.list.borrow().iter().any(|e| join(&self.path.borrow(), &e.name) == to); let (f, from, to) = (self.clone(), from.to_path_buf(), to.to_string()); let go = move |f: &Rc<Self>| { let t2 = to.clone(); f.transfer(&format!("Upload of {to}"), move |v, p| { let d = std::fs::read(&from)?; put(v, &t2, &d, p)?; Ok(format!("{t2} uploaded and checked, {}", bytes(d.len() as f64))) }, true) };
        if have { self.ctx.confirm("Replace the file on the vehicle?", "A file with this name is already there.", "Replace", true, move |_| go(&f)); } else { go(&f) }
    }
    fn script(self: &Rc<Self>, from: &Path) {
        let n = file_name(from); if !n.to_lowercase().ends_with(".lua") { return self.ctx.error(&format!("{n} is not a Lua script")); } let (from, f) = (from.to_path_buf(), self.clone());
        self.transfer(&format!("Upload of {n}"), move |v, p| { let d = std::fs::read(&from)?; let _ = make_dir(v, "/APM"); let _ = make_dir(v, "/APM/scripts"); put(v, &format!("/APM/scripts/{n}"), &d, p)?;
            let on = v.read_param("SCR_ENABLE").map(|p| p.value > 0.0).unwrap_or(false); Ok(if !on { format!("{n} uploaded. Set SCR_ENABLE to 1 and reboot to run scripts.") } else if v.state().is_ok_and(|s| !s.armed) && v.command("restart scripts", 42701, [3.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]).is_ok() { format!("{n} uploaded and scripts restarted") } else { format!("{n} uploaded. It runs after the next reboot.") }) }, false);
        let g = f.clone(); gtk::glib::timeout_add_local(Duration::from_millis(200), move || if g.stop.borrow().is_some() { gtk::glib::ControlFlow::Continue } else { g.go("/APM/scripts"); gtk::glib::ControlFlow::Break });
    }
    fn delete(self: &Rc<Self>, e: &DirEntry) { let p = join(&self.path.borrow(), &e.name); let f = self.clone(); self.ctx.confirm(&format!("Delete {}?", e.name), &format!("{p} will be removed from the vehicle. This cannot be undone."), "Delete", true, move |_| f.transfer(&format!("Deleting {p}"), move |v, _| { Ftp::new(v).remove(&p)?; Ok(format!("{p} deleted")) }, true)); }
}
/// Write a file and read it back.
fn put(v: &Vehicle, to: &str, d: &[u8], p: &mut dyn FnMut(u64, u64) -> bool) -> Result<(), Error> { let mut f = Ftp::new(v); f.write(to, d, p)?; let back = f.read(to, &mut |_, _| true)?; if back == d { Ok(()) } else { Err(Error::Invalid("the file on the vehicle differs from the original; upload it again".into())) } }
/// ArduPilot answers a request that repeats the previous sequence number with its previous reply.
/// `Ftp` counts from one in every client, so a listing that failed would be replayed to all later
/// ones. Every raw request therefore gets a number of its own.
fn raw_ftp(v: &Vehicle, op: u8, data: &[u8]) {
    static SEQ: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);
    let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| (d.subsec_millis() * 7) as u16);
    let seq = 0x4000u16.wrapping_add(seed).wrapping_add(SEQ.fetch_add(101, Relaxed));
    let mut p = [0u8; 254]; p[1] = v.id.sys; p[2] = v.id.comp; p[3..5].copy_from_slice(&seq.to_le_bytes()); p[6] = op; p[7] = data.len() as u8; p[15..15 + data.len()].copy_from_slice(data); v.hub.send_raw(v.id.sys, 110, &p);
}
/// The FTP client has no "create directory", so ask directly.
fn make_dir(v: &Vehicle, path: &str) -> Result<(), Error> {
    let rx = v.hub.tap(Some(v.id.sys), &[110]); raw_ftp(v, 9, path.as_bytes());
    let end = Instant::now() + Duration::from_millis(900); while let Ok(f) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) { if f.u8(8) == 9 { return if f.u8(6) == 128 { Ok(()) } else { Err(Error::Invalid("folder not created".into())) }; } } Err(Error::Timeout(path.into()))
}

#[cfg(test)]
mod tests { use super::*; #[test] fn catalogue() { let l = command_list(); assert!(l.len() > 150); let a = l.iter().find(|c| c.id == 400).unwrap(); assert_eq!((a.name, a.params[0].0, a.located), ("COMPONENT_ARM_DISARM", "Arm", false)); assert!(l.iter().find(|c| c.id == 16).unwrap().located); for c in typhon_plan::commands::all() { if c.id < 5000 && !l.iter().any(|x| x.id == c.id) { println!("missing {}", c.name); } } } #[test] fn paths() { assert_eq!(join("/", "a"), "/a"); assert_eq!(join("/a", "b"), "/a/b"); assert_eq!(parent("/a/b"), "/a"); assert_eq!(parent("/a"), "/"); assert_eq!(parent("/"), "/"); } }
