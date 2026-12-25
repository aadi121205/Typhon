//! Put small programs on the autopilot, and switch them on.
use crate::form::{actions, named_button, View};
use crate::model::Model;
use gtk4 as gtk;
use gtk::{gio, glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use typhon_core::{scripts, VehicleId};
use typhon_ui::{ui, Ctx};

/// The text being edited; it survives the rebuilds that follow a restart or new parameters.
#[derive(Clone)]
struct Draft { vehicle: Option<VehicleId>, name: String, text: String, saved: String }
thread_local!(static DRAFT: RefCell<Option<Draft>> = const { RefCell::new(None) });

const NEW_SCRIPT: &str = "function update()\n  gcs:send_text(6, \"hello from a script\")\n  return update, 5000\nend\n\nreturn update()\n";

struct Pane { m: Rc<Model>, list: glib::WeakRef<gtk::Box>, status: glib::WeakRef<gtk::Label>, editor: glib::WeakRef<gtk::Box>, name: glib::WeakRef<gtk::Entry>, text: glib::WeakRef<gtk::TextBuffer>, note: glib::WeakRef<gtk::Label>, busy: Cell<bool> }

fn heap(m: &Model) -> Option<u32> { m.get("SCR_HEAP_SIZE").map(|h| h as u32) }
fn size(n: u64) -> String { if n < 1024 { format!("{n} B") } else { format!("{:.1} KiB", n as f64 / 1024.0) } }

impl Pane {
    fn say(&self, t: &str, level: &str) { if let Some(l) = self.status.upgrade() { ui::set_text(&l, t); ui::set_level(&l, level); } }
    fn draft_dirty() -> bool { DRAFT.with_borrow(|d| d.as_ref().is_some_and(|d| d.text != d.saved)) }

    /// Run a file operation, then list again.
    fn act(self: &Rc<Self>, doing: &str, done: String, job: impl FnOnce(&typhon_core::Vehicle) -> typhon_core::Result<()> + Send + 'static) {
        let c = self.m.ctx(); let Some(v) = c.vehicle() else { return c.error("No vehicle connected") };
        if self.busy.replace(true) { return c.toast("Still busy with the last operation"); }
        self.say(&format!("{doing}…"), "dim"); let p = self.clone();
        c.run(move || job(&v), move |c, r| { p.busy.set(false); match r { Ok(()) => { c.toast(&done); p.refresh(); } Err(e) => { p.say(&e.to_string(), "danger"); c.error(&e.to_string()); } } });
    }

    fn refresh(self: &Rc<Self>) {
        let c = self.m.ctx(); let Some(v) = c.vehicle() else { return self.say("No vehicle connected", "warn") };
        self.say("Reading the script folder…", "dim"); let p = self.clone();
        c.run(move || scripts::list(&v), move |_, r| {
            let Some(list) = p.list.upgrade() else { return }; while let Some(w) = list.first_child() { list.remove(&w); }
            let f = match r { Ok(f) => f, Err(e) => return p.say(&e.to_string(), "danger") };
            p.say(&if f.scripts.is_empty() { format!("No scripts in {} yet.", f.path) } else { format!("{} in {}. Changes count after a restart of scripting.", if f.scripts.len() == 1 { "1 script".into() } else { format!("{} scripts", f.scripts.len()) }, f.path) }, "dim");
            for s in f.scripts {
                let r = ui::hbox(8); r.add_css_class("form-row"); r.set_widget_name(&format!("script:{}", s.name));
                let left = ui::vbox(0); left.set_hexpand(true); left.set_valign(gtk::Align::Center);
                let n = ui::label(&s.name, &[]); n.set_ellipsize(gtk::pango::EllipsizeMode::Middle); left.append(&n);
                left.append(&ui::label(&format!("{} · {}", if s.enabled { "on" } else { "off" }, size(s.size)), &["caption", if s.enabled { "ok" } else { "dim" }])); r.append(&left);
                let (q, name, on) = (p.clone(), s.name.clone(), s.enabled);
                r.append(&named_button(&format!("script-toggle:{}", s.name), if on { "Disable" } else { "Enable" }, &[], move |_| { let n = name.clone(); q.act(if on { "Switching off" } else { "Switching on" }, format!("{n} is {}. Restart scripting to apply.", if on { "off" } else { "on" }), move |v| scripts::set_enabled(v, &n, !on)); }));
                let (q, name) = (p.clone(), s.name.clone());
                r.append(&named_button(&format!("script-edit:{}", s.name), "Edit", &[], move |_| q.open(name.clone())));
                let (q, name) = (p.clone(), s.name.clone());
                r.append(&named_button(&format!("script-save:{}", s.name), "Download…", &[], move |_| q.save_copy(name.clone())));
                let (q, name) = (p.clone(), s.name.clone());
                r.append(&named_button(&format!("script-delete:{}", s.name), "Delete", &["destructive-action"], move |_| {
                    let (q, n) = (q.clone(), name.clone()); q.m.ctx().confirm(&format!("Delete {n}?"), "It is removed from the autopilot. A script that is running stays in memory until scripting restarts.", "Delete", true, move |_| { let x = n.clone(); q.act("Deleting", format!("{n} deleted"), move |v| scripts::remove(v, &x)); });
                }));
                let mut b = left.next_sibling(); while let Some(w) = b { w.set_valign(gtk::Align::Center); b = w.next_sibling(); }
                list.append(&r);
            }
        });
    }

    /// Put the draft into the editor and show it.
    fn show_draft(&self) {
        let Some(d) = DRAFT.with_borrow(|d| d.clone()) else { if let Some(e) = self.editor.upgrade() { e.set_visible(false); } return };
        if let (Some(e), Some(n), Some(t)) = (self.editor.upgrade(), self.name.upgrade(), self.text.upgrade()) { e.set_visible(true); n.set_text(&d.name); t.set_text(&d.text); DRAFT.set(Some(d)); }
    }
    /// Ask before an edit that is not on the vehicle is thrown away.
    fn unless_dirty(self: &Rc<Self>, go: impl FnOnce(&Rc<Self>) + 'static) {
        if !Self::draft_dirty() { return go(self); }
        let p = self.clone(); self.m.ctx().confirm("Discard your changes?", "The text in the editor is not on the vehicle.", "Discard", true, move |_| go(&p));
    }
    fn new_draft(self: &Rc<Self>) { self.unless_dirty(|p| { let vehicle = p.m.vid.get(); DRAFT.set(Some(Draft { vehicle, name: "hello.lua".into(), text: NEW_SCRIPT.into(), saved: String::new() })); p.show_draft(); }); }
    fn open(self: &Rc<Self>, name: String) {
        self.unless_dirty(move |p| {
            let c = p.m.ctx(); let Some(v) = c.vehicle() else { return c.error("No vehicle connected") }; p.say(&format!("Reading {name}…"), "dim"); let (q, n) = (p.clone(), name.clone());
            c.run(move || scripts::download(&v, &n, &mut |_, _| true), move |c, r| match r.map_err(|e| e.to_string()).and_then(|d| String::from_utf8(d).map_err(|_| "this file is not plain text; download it instead".to_string())) {
                Ok(text) => { let text = text.replace("\r\n", "\n"); DRAFT.set(Some(Draft { vehicle: q.m.vid.get(), name: name.clone(), saved: text.clone(), text })); q.show_draft(); q.say(&format!("{name} is open in the editor below."), "dim"); }
                Err(e) => c.error(&e),
            });
        });
    }

    /// Upload after showing what looks wrong, and ask before replacing a file.
    fn send(self: &Rc<Self>, name: String, data: Vec<u8>, replacing_is_expected: bool) {
        let c = self.m.ctx(); let Some(v) = c.vehicle() else { return c.error("No vehicle connected") };
        if let Err(e) = scripts::valid_name(&name) { return c.error(&e.to_string()); }
        if self.m.armed() { return c.error("The vehicle is armed. Disarm before uploading a script."); }
        let warnings = scripts::check(&data, heap(&self.m)); let p = self.clone(); let n = name.clone();
        c.run(move || scripts::list(&v).map(|f| f.scripts.iter().any(|s| s.name == n)), move |c, r| {
            let exists = match r { Ok(x) => x, Err(e) => return c.error(&e.to_string()) };
            let replace = exists && !replacing_is_expected;
            let go = { let (p, name, data) = (p.clone(), name.clone(), data.clone()); move || { let n = name.clone(); let sent = String::from_utf8_lossy(&data).into_owned(); p.act("Uploading", format!("{name} is on the vehicle. Restart scripting to run it."), move |v| scripts::upload(v, &n, &data, &mut |_, _| true).map(|_| ())); DRAFT.with_borrow_mut(|d| if let Some(d) = d { if d.name == name { d.saved = sent; } }); } };
            if warnings.is_empty() && !replace { return go(); }
            let mut t = warnings.join("\n"); if replace { if !t.is_empty() { t.push_str("\n\n"); } t.push_str(&format!("A script called {name} is on the vehicle already and will be overwritten.")); }
            c.confirm(if warnings.is_empty() { "Replace the script?" } else { "This script may not work" }, &t, "Upload anyway", true, move |_| go());
        });
    }

    fn add_file(self: &Rc<Self>) {
        let c = self.m.ctx(); let d = gtk::FileDialog::builder().title("Add a Lua script").modal(true).build(); let filter = gtk::FileFilter::new(); filter.set_name(Some("Lua scripts")); filter.add_suffix("lua"); let filters = gio::ListStore::new::<gtk::FileFilter>(); filters.append(&filter); d.set_filters(Some(&filters));
        let p = self.clone(); d.open(Some(&c.window), gio::Cancellable::NONE, move |r| {
            let Some(path) = r.ok().and_then(|f| f.path()) else { return }; let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(); let c = p.m.ctx(); let p = p.clone();
            c.run(move || { let len = std::fs::metadata(&path)?.len(); if len > scripts::MAX_SIZE as u64 { return Err(std::io::Error::other("the file is too large for a script")); } std::fs::read(&path) }, move |c, r| match r { Ok(d) => p.send(name, d, false), Err(e) => c.error(&format!("Not read: {e}")) });
        });
    }
    fn save_copy(self: &Rc<Self>, name: String) {
        let c = self.m.ctx(); let d = gtk::FileDialog::builder().title("Save a copy").initial_name(&name).modal(true).build(); let p = self.clone();
        d.save(Some(&c.window), gio::Cancellable::NONE, move |r| {
            let Some(path) = r.ok().and_then(|f| f.path()) else { return }; let c = p.m.ctx(); let Some(v) = c.vehicle() else { return c.error("No vehicle connected") }; let n = name.clone();
            c.run(move || { let d = scripts::download(&v, &n, &mut |_, _| true).map_err(|e| e.to_string())?; std::fs::write(&path, d).map_err(|e| e.to_string())?; Ok::<_, String>(path.display().to_string()) }, |c, r| match r { Ok(p) => c.toast(&format!("Saved to {p}")), Err(e) => c.error(&e) });
        });
    }
}

fn enable(m: &Rc<Model>) {
    let c = m.ctx(); if m.armed() { return c.error("The vehicle is armed. Disarm first."); }
    let m = m.clone(); c.confirm("Switch Lua scripting on?", "The autopilot sets aside memory for scripts and starts them after its next restart. Restart it when you are ready.", "Switch on", false, move |_| {
        let k = m.clone(); m.write(vec![("SCR_ENABLE".into(), 1.0)], move |c, r| match r.first().map(|x| &x.2) { Some(Ok(_)) => { if !k.meta("SCR_ENABLE").is_some_and(|d| d.reboot_required) { k.need_reboot("Lua scripting switched on"); } c.toast("Scripting is on after a restart"); } Some(Err(e)) => c.error(e), None => {} });
    });
}

pub fn build(v: &Rc<View>) {
    let on = v.m.get("SCR_ENABLE").is_some_and(|x| x != 0.0);
    let c = v.card("Scripting", if on { "Scripts run beside the flight code and can send messages, move servos or add behaviour. Test a new script without propellers." } else { "Lua scripting is off. Switching it on needs a restart of the autopilot; scripts can be put on the vehicle before or after." });
    if !on { let m = v.m.clone(); actions(&c, &[named_button("script-on", "Switch scripting on…", &["suggested-action"], move |_| enable(&m)).upcast_ref()]); }
    v.row(&c, &["SCR_ENABLE"], "Scripting", ""); v.row(&c, &["SCR_HEAP_SIZE"], "Memory for all scripts", "");

    let files = v.card("Scripts on the vehicle", "Only files ending in .lua run; Disable renames one so that it is skipped.");
    let status = ui::wrapped("", &["card-body"]); status.set_widget_name("script-status"); files.append(&status);
    let list = ui::vbox(0); list.set_widget_name("script-list"); files.append(&list);

    let ed = v.card("Editor", ""); ed.set_widget_name("script-editor");
    let name = gtk::Entry::builder().width_chars(24).placeholder_text("name.lua").build(); name.set_widget_name("script-name"); name.update_property(&[gtk::accessible::Property::Label("Script name")]);
    let top = ui::hbox(8); top.add_css_class("card-body"); top.append(&ui::label("Name on the vehicle", &[])); top.append(&name); ed.append(&top);
    let text = gtk::TextView::builder().monospace(true).left_margin(8).right_margin(8).top_margin(6).bottom_margin(6).build(); text.set_widget_name("script-text"); text.update_property(&[gtk::accessible::Property::Label("Script text")]);
    let sc = gtk::ScrolledWindow::builder().child(&text).height_request(300).build(); sc.add_css_class("card-body"); sc.set_has_frame(true); ed.append(&sc);
    let note = ui::wrapped("", &["card-body"]); note.set_widget_name("script-check"); ed.append(&note);

    let p = Rc::new(Pane { m: v.m.clone(), list: list.downgrade(), status: status.downgrade(), editor: ed.downgrade(), name: name.downgrade(), text: text.buffer().downgrade(), note: note.downgrade(), busy: Cell::new(false) });
    { let q = p.clone(); text.buffer().connect_changed(move |b| {
        let t = b.text(&b.start_iter(), &b.end_iter(), false).to_string(); let w = scripts::check(t.as_bytes(), heap(&q.m));
        if let Some(n) = q.note.upgrade() { ui::set_text(&n, &if w.is_empty() { "No obvious mistakes.".into() } else { format!("! {}", w.join(" ")) }); ui::set_level(&n, if w.is_empty() { "dim" } else { "warn" }); }
        DRAFT.with_borrow_mut(|d| if let Some(d) = d { d.text = t; });
    }); }
    name.connect_changed(|e| { let t = e.text().to_string(); DRAFT.with_borrow_mut(|d| if let Some(d) = d { if d.name != t { d.name = t; d.saved.clear(); } }); });

    let q = p.clone(); let save = named_button("script-upload", "Save to vehicle", &["suggested-action"], move |_| {
        let Some(d) = DRAFT.with_borrow(|d| d.clone()) else { return }; let expected = !d.saved.is_empty(); q.send(d.name, d.text.into_bytes(), expected);
    });
    let q = p.clone(); let close = named_button("script-close", "Close", &[], move |_| q.unless_dirty(|p| { DRAFT.set(None); p.show_draft(); }));
    actions(&ed, &[save.upcast_ref(), close.upcast_ref()]);

    let (a, b, c2, d) = (p.clone(), p.clone(), p.clone(), v.m.clone());
    let restart = named_button("script-restart", "Restart scripting", &[], move |_| {
        let c = d.ctx(); if d.armed() { return c.error("The vehicle is armed. Disarm first."); }
        c.confirm("Restart scripting?", "All scripts stop and are loaded again. The autopilot does not restart.", "Restart scripting", false, |c| c.command("Scripting restarted", scripts::restart));
    }); restart.set_sensitive(on); restart.set_tooltip_text(if on { None } else { Some("Scripting is off") });
    actions(&files, &[named_button("script-add", "Add from file…", &[], move |_| a.add_file()).upcast_ref(), named_button("script-new", "New script", &[], move |_| b.new_draft()).upcast_ref(), named_button("script-refresh", "Refresh", &[], move |_| c2.refresh()).upcast_ref(), restart.upcast_ref()]);

    let log = v.card("Messages from the vehicle", "Scripts report here, together with everything else the autopilot says. Errors start with “Lua:”.");
    let out = gtk::TextView::builder().monospace(true).editable(false).cursor_visible(false).wrap_mode(gtk::WrapMode::WordChar).left_margin(8).right_margin(8).top_margin(6).bottom_margin(6).build(); out.set_widget_name("script-log"); out.update_property(&[gtk::accessible::Property::Label("Messages from the vehicle")]);
    let sc = gtk::ScrolledWindow::builder().child(&out).height_request(180).build(); sc.add_css_class("card-body"); sc.set_has_frame(true); log.append(&sc);
    let seen = Cell::new(u64::MAX); let (o, scw) = (out.downgrade(), sc.downgrade());
    v.on_state(move |_: &Rc<Ctx>, s| {
        let Some(s) = s else { return }; if seen.replace(s.message_serial) == s.message_serial { return; } let Some(o) = o.upgrade() else { return };
        let t: Vec<&str> = s.messages.iter().rev().take(100).map(|m| m.text.as_str()).collect(); o.buffer().set_text(&t.into_iter().rev().collect::<Vec<_>>().join("\n"));
        if let Some(sc) = scw.upgrade() { glib::idle_add_local_once(move || { let a = sc.vadjustment(); a.set_value(a.upper()); }); }
    });

    // A draft belongs to the vehicle it was written for.
    DRAFT.with_borrow_mut(|d| if d.as_ref().is_some_and(|d| d.vehicle != v.m.vid.get() && d.text == d.saved) { *d = None; });
    p.show_draft(); p.refresh();
}
