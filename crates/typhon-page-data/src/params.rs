//! Params page: every parameter of the vehicle or of a file, with its documentation.
//!
//! Edits are staged, reviewed and written together. Staged edits belong to the vehicle or file they were made for.
use crate::common::{self, clear, file_name, named, sheet, spacer};
use crate::pmodel::{self as pm, doubts, meaning, parse_value, same, text, Diff, Docs, Filter, Model, Origin};
use crate::table::{styled, Node, Select, Table, Text, Tree};
use adw::prelude::*;
use gtk::{gio, glib};
use gtk4 as gtk;
use libadwaita as adw;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::sync::{atomic::{AtomicBool, Ordering::Relaxed}, Arc};
use std::time::Duration;
use typhon_core::{params::format_value as fv, Event, VehicleId};
use typhon_firmware::manifest::{Vehicle as Kind, Version};
use typhon_firmware::pdef::ParamDb;
use typhon_ui::{ui, Ctx};

/// The value cell being edited.
struct Edit { name: String, entry: gtk::Entry, cell: gtk::Box, pop: gtk::Popover, issue: gtk::Label, checks: Vec<(u8, gtk::CheckButton)>, quiet: Rc<Cell<bool>>, focus: gtk::EventControllerFocus, keys: gtk::EventControllerKey }

#[allow(clippy::type_complexity)]
struct Page {
    ctx: Rc<Ctx>, root: gtk::Box, models: RefCell<Vec<Model>>, cur: Cell<Option<usize>>, filter: RefCell<Filter>, favs: RefCell<BTreeSet<String>>, shown: RefCell<Vec<usize>>,
    table: Table, tree: Tree, side: gtk::Box, doc: gtk::Box, count: gtk::Label, search: gtk::SearchEntry, toggles: [gtk::ToggleButton; 3], stack: gtk::Stack, empty: adw::StatusPage,
    origin: gtk::DropDown, origins: gtk::StringList, kinds: gtk::DropDown, bar: gtk::Box, bar_text: gtk::Label, reboot: adw::Banner, progress: gtk::ProgressBar, note: gtk::Label,
    edit: RefCell<Option<Edit>>, busy: RefCell<HashSet<VehicleId>>, stop: RefCell<Arc<AtomicBool>>, docs: RefCell<HashMap<(Kind, Option<Version>), Option<Rc<Docs>>>>, stale: Cell<bool>, quiet: Cell<bool>, failed: RefCell<HashSet<VehicleId>>, picked: RefCell<Option<String>>,
}
const KINDS: [Kind; 6] = [Kind::Copter, Kind::Plane, Kind::Rover, Kind::Sub, Kind::Heli, Kind::Tracker];

/// A vehicle and the values to stage for it.
type Waiting = (VehicleId, Vec<(String, f32)>);
thread_local! {
    /// Values another page wants staged, kept until the vehicle's parameters are here.
    static INBOX: RefCell<Vec<Waiting>> = const { RefCell::new(Vec::new()) };
}
/// Stage these values for a vehicle as soon as the Params page shows its parameters. Writing still takes the user's
/// review and confirmation there.
pub(crate) fn stage_later(id: VehicleId, values: Vec<(String, f32)>) {
    INBOX.with_borrow_mut(|i| i.push((id, values)));
}

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    common::css();
    let table = Table::new(Select::One); let tree = Tree::new(); let toggle = |t: &str, tip: &str, n: &str| { let b = gtk::ToggleButton::with_label(t); b.set_tooltip_text(Some(tip)); named(b, n) };
    let origins = gtk::StringList::new(&[]); let kinds = gtk::DropDown::from_strings(&KINDS.map(|k| k.name())); kinds.set_tooltip_text(Some("Which vehicle's documentation to use for this file"));
    let favs = ctx.config.borrow().extra.get("params.favourites").map(|s| s.split(',').filter(|s| !s.is_empty()).map(String::from).collect()).unwrap_or_default();
    let p = Rc::new(Page {
        ctx: ctx.clone(), root: ui::vbox(0), models: Default::default(), cur: Cell::new(None), filter: Default::default(), favs: RefCell::new(favs), shown: Default::default(),
        side: ui::vbox(0), doc: ui::vbox(8), count: named(ui::label("", &["dim"]), "params-count"), search: named(gtk::SearchEntry::builder().placeholder_text("Search names and descriptions").width_request(170).hexpand(true).max_width_chars(44).build(), "params-search"),
        toggles: [toggle("Changed", "Only values that differ from the firmware default", "params-changed"), toggle("Staged", "Only edits not written yet", "params-staged"), toggle("Favourites", "Only favourites", "params-favourites")],
        stack: gtk::Stack::new(), empty: ui::empty("view-list-symbolic", "No parameters", ""), origin: gtk::DropDown::new(Some(origins.clone()), gtk::Expression::NONE), origins, kinds,
        bar: ui::hbox(8), bar_text: ui::label("", &[]), reboot: adw::Banner::new(""), progress: gtk::ProgressBar::builder().visible(false).css_classes(["osd"]).build(), note: ui::label("", &["dim", "caption"]),
        edit: Default::default(), busy: Default::default(), stop: Default::default(), docs: Default::default(), stale: Cell::new(false), quiet: Cell::new(false), failed: Default::default(), picked: Default::default(), table, tree,
    });
    p.layout(); p.columns(); p.actions(); p.events(); p.show(); p.root.clone().upcast()
}

impl Page {
    fn layout(self: &Rc<Self>) {
        let top = ui::hbox(6); top.add_css_class("tool-row"); top.append(&self.origin); top.append(&self.kinds); top.append(&self.search); let f = ui::hbox(0); f.add_css_class("linked"); for t in &self.toggles { f.append(t); } top.append(&f); top.append(&self.count); top.append(&spacer());
        let p = self.clone(); top.append(&named(ui::icon_button("view-refresh-symbolic", "Read all parameters again", move |_| if let Some(id) = p.vehicle_id() { p.fetch(id) }), "params-refresh"));
        let p = self.clone(); top.append(&named(ui::button("Compare or load…", &[], move |_| { let q = p.clone(); common::open_file(&p.ctx, "Parameter file", &[("Parameter files", &["param", "parm", "params"])], move |f| if q.vehicle_id().is_some() || q.with(|_| ()).is_some() { q.compare(&f) } else { q.open(&f) }) }), "params-load"));
        let p = self.clone(); top.append(&named(ui::button("Save…", &[], move |_| { let q = p.clone(); let n = p.with(|m| match &m.origin { Origin::Vehicle(i) => format!("vehicle-{}.param", i.sys), Origin::File(f) => file_name(f) }).unwrap_or_default(); common::save_file(&p.ctx, "Save parameters", &n, move |f| q.save(&f)) }), "params-save"));
        self.kinds.set_visible(false); self.origin.set_visible(false);
        self.side.add_css_class("side"); self.side.set_width_request(170); self.side.append(&self.tree.root);
        ui::margins(&self.doc, 12); let doc = ui::scroll(&self.doc); doc.add_css_class("side-end"); doc.set_width_request(300);
        let mid = ui::hbox(0); mid.append(&self.side); mid.append(&self.table.root); mid.append(&doc);
        self.stack.add_named(&mid, Some("table")); self.stack.add_named(&self.empty, Some("empty")); let none = ui::empty("edit-find-symbolic", "Nothing matches", ""); let p = self.clone(); let b = ui::button("Clear the search and filters", &[], move |_| p.clear_filter()); b.set_halign(gtk::Align::Center); none.set_child(Some(&b)); self.stack.add_named(&none, Some("none"));
        self.stack.set_vexpand(true); self.bar.set_css_classes(&["staged-bar"]); self.bar.set_visible(false); self.bar_text.set_hexpand(true); self.bar.append(&self.bar_text);
        let p = self.clone(); self.bar.append(&ui::button("Discard all", &[], move |_| { let q = p.clone(); p.ctx.confirm("Discard all staged edits?", "The vehicle keeps its current values.", "Discard", true, move |_| { q.with_mut(|m| m.staged.clear()); q.after_edit(); }) }));
        let p = self.clone(); self.bar.append(&named(ui::button("Review and write…", &["suggested-action"], move |_| p.review()), "params-review"));
        let p = self.clone(); self.reboot.set_button_label(Some("Reboot…")); self.reboot.connect_button_clicked(move |_| p.reboot_vehicle());
        for w in [top.upcast_ref::<gtk::Widget>(), self.progress.upcast_ref(), self.reboot.upcast_ref()] { self.root.append(w); }
        // Below this width the table needs the room more than the group list.
        let bin = adw::BreakpointBin::builder().width_request(300).height_request(200).vexpand(true).child(&self.stack).build(); let bp = adw::Breakpoint::new(adw::BreakpointCondition::new_length(adw::BreakpointConditionLengthType::MaxWidth, 1080.0, adw::LengthUnit::Px)); bp.add_setter(&self.side, "visible", Some(&false.to_value())); bin.add_breakpoint(bp); self.root.append(&bin); self.root.append(&self.bar);
        let p = self.clone(); common::drop_files(&self.root, move |f| if p.with(|_| ()).is_some() { p.compare(&f) } else { p.open(&f) });
        let k = gtk::EventControllerKey::new(); let p = self.clone(); k.connect_key_pressed(move |_, k, _, m| if m.contains(gtk::gdk::ModifierType::CONTROL_MASK) && matches!(k, gtk::gdk::Key::f | gtk::gdk::Key::k) { p.search.grab_focus(); glib::Propagation::Stop } else { glib::Propagation::Proceed }); self.root.add_controller(k);
    }
    fn columns(self: &Rc<Self>) {
        let t = &self.table;
        { let (p, q) = (self.clone(), self.clone()); t.custom("", 40, move |r| { let b = gtk::Button::builder().css_classes(["flat"]).tooltip_text("Favourite").icon_name("non-starred-symbolic").build(); let (p, r) = (p.clone(), r.clone()); b.connect_clicked(move |_| if let Some(n) = r.get().and_then(|i| p.name(i)) { p.favourite(&n) }); b.upcast() },
            move |i, w| if let (Some(b), Some(n)) = (w.downcast_ref::<gtk::Button>(), q.name(i)) { let on = q.favs.borrow().contains(&n); b.set_icon_name(if on { "starred-symbolic" } else { "non-starred-symbolic" }); b.set_opacity(if on { 1.0 } else { 0.35 }); }); }
        let p = self.clone(); t.text("Name", 178, false, move |i| p.row(i, |m, r| styled(r.name.clone(), if m.fresh.contains(&r.name) { "mono ok" } else { "mono" })));
        { let (p, q) = (self.clone(), self.clone()); t.custom("Value", 186, move |r| {
            let b = named(ui::hbox(6), "value"); b.add_css_class("value-cell"); b.append(&ui::label("", &["mono"])); let l = ui::label("", &["dim"]); l.set_ellipsize(gtk::pango::EllipsizeMode::End); l.set_hexpand(true); b.append(&l); let i = gtk::Image::from_icon_name("pan-down-symbolic"); i.add_css_class("dim"); b.append(&i);
            let g = gtk::GestureClick::new(); let (p, r) = (p.clone(), r.clone()); g.connect_released(move |g, _, _, _| { let Some(n) = r.get().and_then(|i| p.name(i)) else { return }; if p.edit.borrow().as_ref().is_some_and(|e| e.name == n) { return; } g.set_state(gtk::EventSequenceState::Claimed); p.start_edit(&n) }); b.add_controller(g); b.upcast()
        }, move |i, w| q.bind_value(i, w)); }
        let p = self.clone(); t.text("Default", 84, true, move |i| p.row(i, |_, r| styled(r.default.map(fv).unwrap_or_else(|| "–".into()), "mono dim")));
        let p = self.clone(); t.text("Unit", 62, false, move |i| p.row(i, |m, r| styled(m.meta(&r.name).and_then(|d| d.units.clone()).unwrap_or_default(), "dim")));
        let p = self.clone(); t.text("Description", -140, false, move |i| p.row(i, |m, r| m.meta(&r.name).map(|d| if d.display_name.is_empty() { d.description.clone() } else { d.display_name.clone() }).unwrap_or_default().into()));
        let p = self.clone(); t.connect_selected(move |i| { if p.quiet.get() { return; } *p.picked.borrow_mut() = i.and_then(|i| p.name(i)); p.show_doc() }); let p = self.clone(); t.connect_activate(move |i| if let Some(n) = p.name(i) { p.start_edit(&n) });
        named(t.view.clone(), "params-table");
    }
    fn actions(self: &Rc<Self>) {
        let g = gio::SimpleActionGroup::new();
        let p = self.clone(); common::action(&g, "open", move |f| p.open(Path::new(f))); let p = self.clone(); common::action(&g, "compare", move |f| p.compare(Path::new(f))); let p = self.clone(); common::action(&g, "save", move |f| p.save(Path::new(f)));
        let p = self.clone(); common::action(&g, "edit", move |n| p.start_edit(n)); self.root.insert_action_group("params", Some(&g)); self.root.set_widget_name("params-page");
    }
    fn events(self: &Rc<Self>) {
        // No delay: a search takes well under a frame.
        self.search.set_search_delay(0); let p = self.clone(); self.search.connect_search_changed(move |s| { if p.quiet.get() { return; } let q = s.text().to_string(); { let mut f = p.filter.borrow_mut(); if f.query == q { return; }
            if f.query.is_empty() && f.group.take().is_some() { p.tree.select(""); } f.query = q; } p.apply(true) });
        for (i, t) in self.toggles.iter().enumerate() { let p = self.clone(); t.connect_toggled(move |t| { if p.quiet.get() { return; }
            { let mut f = p.filter.borrow_mut(); match i { 0 => f.changed = t.is_active(), 1 => f.staged = t.is_active(), _ => f.favourites = t.is_active() } } p.apply(true) }); }
        let p = self.clone(); self.tree.connect_picked(move |k| { p.filter.borrow_mut().group = (!k.is_empty()).then(|| k.to_string()); p.apply(true) });
        let p = self.clone(); self.origin.connect_selected_notify(move |d| if !p.quiet.get() && (d.selected() as usize) < p.models.borrow().len() { p.finish_edit(true); p.cur.set(Some(d.selected() as usize)); p.show(); });
        let p = self.clone(); self.kinds.connect_selected_notify(move |d| if !p.quiet.get() { if let Some(k) = KINDS.get(d.selected() as usize) { p.need_docs(*k, None) } });
        let w = Rc::downgrade(self); self.ctx.on_event(move |_, e| { let Some(p) = w.upgrade() else { return }; match e {
            Event::VehicleFound(id) => { p.failed.borrow_mut().remove(id); if p.models.borrow().iter().any(|m| m.origin == Origin::Vehicle(*id)) { p.fetch(*id) } p.follow() } Event::ParamsChanged(_) if !p.stale.replace(true) => { let p = p.clone(); glib::timeout_add_local_once(Duration::from_millis(120), move || { p.stale.set(false); p.sync() }); } _ => {} } });
        let w = Rc::downgrade(self); self.ctx.on_state(&self.root, move |_, _| if let Some(p) = w.upgrade() { p.follow() });
    }

    fn with<T>(&self, f: impl FnOnce(&Model) -> T) -> Option<T> { let m = self.models.borrow(); m.get(self.cur.get()?).map(f) }
    fn with_mut<T>(&self, f: impl FnOnce(&mut Model) -> T) -> Option<T> { let mut m = self.models.borrow_mut(); m.get_mut(self.cur.get()?).map(f) }
    fn name(&self, i: usize) -> Option<String> { let r = *self.shown.borrow().get(i)?; self.with(|m| m.rows.get(r).map(|r| r.name.clone())).flatten() }
    fn row(&self, i: usize, f: impl FnOnce(&Model, &pm::Row) -> Text) -> Text { let Some(r) = self.shown.borrow().get(i).copied() else { return Text::default() }; self.with(|m| m.rows.get(r).map(|r| f(m, r))).flatten().unwrap_or_default() }
    fn place(&self, name: &str) -> Option<usize> { let r = self.with(|m| m.find(name)).flatten()?; self.shown.borrow().iter().position(|x| *x == r) }
    /// The vehicle whose parameters are shown.
    fn vehicle_id(&self) -> Option<VehicleId> { self.with(|m| match m.origin { Origin::Vehicle(i) => Some(i), _ => None }).flatten() }

    fn take_inbox(self: &Rc<Self>) {
        let ready = |id: VehicleId| self.models.borrow().iter().position(|m| m.origin == Origin::Vehicle(id) && !m.rows.is_empty());
        let next = INBOX.with_borrow_mut(|inbox| {
            let at = inbox.iter().position(|(id, _)| ready(*id).is_some())?;
            Some(inbox.remove(at))
        });
        let Some((id, values)) = next else { return };
        let Some(at) = ready(id) else { return };
        let (mut staged, mut missing) = (0, Vec::new());
        if let Some(m) = self.models.borrow_mut().get_mut(at) {
            for (name, value) in values {
                if m.find(&name).is_some() {
                    m.stage(&name, value);
                    staged += 1;
                } else {
                    missing.push(name);
                }
            }
        }
        self.finish_edit(true);
        self.cur.set(Some(at));
        self.show();
        if missing.is_empty() {
            self.ctx.toast(&format!("{staged} values ready. Review and write them when you want to"));
        } else {
            self.ctx.error(&format!("{staged} values ready; not on this vehicle: {}", missing.join(", ")));
        }
    }

    /// Show the selected vehicle, loading its parameters if that has not happened yet.
    fn follow(self: &Rc<Self>) {
        self.take_inbox();
        let Some(v) = self.ctx.vehicle() else { return self.show_if_nothing() }; let at = self.models.borrow().iter().position(|m| m.origin == Origin::Vehicle(v.id));
        match at {
            Some(i) => { // Come back to the vehicle unless the user is working on a file or has another vehicle's edits open.
                if self.cur.get() != Some(i) && self.with(|m| matches!(m.origin, Origin::Vehicle(o) if o != v.id)).unwrap_or(true) { self.finish_edit(true); self.cur.set(Some(i)); self.show(); }
                if self.with(|m| m.docs.is_none()).unwrap_or(false) { self.docs_for_vehicle(v.id); } }
            None if !common::only_replay(&self.ctx) && !self.failed.borrow().contains(&v.id) => self.fetch(v.id), None => self.show_if_nothing(),
        }
    }
    fn fetch(self: &Rc<Self>, id: VehicleId) {
        if !self.busy.borrow_mut().insert(id) { return; } self.failed.borrow_mut().remove(&id); let v = self.ctx.hub.vehicle(id); let stop = Arc::new(AtomicBool::new(false)); *self.stop.borrow_mut() = stop.clone(); self.show_if_nothing(); let (p, q) = (self.clone(), self.clone());
        self.ctx.run_progress(move |say| v.fetch_params(&mut |a, b| { say((a, b)); !stop.load(Relaxed) }), move |_, (a, b): (u64, u64)| { q.progress.set_visible(true); if b > 0 && b < 1 << 20 { q.progress.set_fraction(a as f64 / b as f64) } else { q.progress.pulse() } }, move |c, r| {
            p.busy.borrow_mut().remove(&id); p.progress.set_visible(false);
            match r { Ok(v) => p.take(id, &v), Err(typhon_core::Error::Cancelled) => {} Err(e) => { p.failed.borrow_mut().insert(id); c.error(&format!("Parameters not read: {e}")); p.show_if_nothing() } }
        });
    }
    fn take(self: &Rc<Self>, id: VehicleId, v: &std::collections::BTreeMap<String, typhon_core::Param>) {
        let at = self.models.borrow().iter().position(|m| m.origin == Origin::Vehicle(id));
        let i = at.unwrap_or_else(|| { self.models.borrow_mut().push(Model::new(Origin::Vehicle(id))); self.models.borrow().len() - 1 });
        let same_names = { let mut ms = self.models.borrow_mut(); let m = &mut ms[i]; let s = m.rows.len() == v.len() && m.rows.iter().zip(v.keys()).all(|(r, k)| r.name == *k); m.set_params(v); s };
        // A file with unsaved edits stays in front.
        let hold = self.with(|m| matches!(m.origin, Origin::File(_)) && !m.staged.is_empty()).unwrap_or(false);
        if at.is_none() && !hold && self.ctx.vehicle().is_none_or(|v| v.id == id) { self.finish_edit(true); self.cur.set(Some(i)); self.show(); } else if self.cur.get() == Some(i) { if same_names { self.after_edit() } else { self.show() } } else { self.show_origins(); }
        self.docs_for_vehicle(id);
        if self.root.is_mapped() { self.take_inbox(); }
    }
    /// Another page or another station changed a value.
    fn sync(self: &Rc<Self>) { for id in self.ctx.hub.vehicle_ids() { if self.busy.borrow().contains(&id) || !self.models.borrow().iter().any(|m| m.origin == Origin::Vehicle(id)) { continue; } let v = self.ctx.hub.vehicle(id).params(); if !v.is_empty() { self.take(id, &v); } } }

    fn docs_for_vehicle(self: &Rc<Self>, id: VehicleId) {
        let Some(s) = self.ctx.hub.snapshot(id) else { return }; let Some(k) = pm::docs_kind(&s) else { return };
        // The version arrives a moment after the first heartbeat; `follow` asks again until then.
        if s.version.is_none() && s.last_heartbeat.elapsed().as_secs() < 4 && s.rx_frames < 400 { return; }
        // Development builds are described by the development text.
        let v = s.version.as_ref().filter(|v| !v.flight.contains("dev") && !v.flight.contains("beta")).and_then(|v| v.flight.parse::<Version>().ok()); self.need_docs(k, v);
    }
    fn need_docs(self: &Rc<Self>, k: Kind, v: Option<Version>) {
        let Some(at) = self.with(|m| m.origin.clone()) else { return }; let have = self.docs.borrow().get(&(k, v)).cloned();
        match have { Some(Some(d)) => { if self.with(|m| m.docs.as_ref().is_some_and(|x| Rc::ptr_eq(x, &d))) != Some(true) { self.with_mut(|m| m.docs = Some(d)); self.show(); } return; } Some(None) => return, None => {} }
        self.docs.borrow_mut().insert((k, v), None); ui::set_text(&self.note, "Loading documentation…"); let ua = self.ctx.config.borrow().user_agent.clone(); let p = self.clone();
        self.ctx.run(move || -> Result<(ParamDb, String), typhon_firmware::Error> { let c = typhon_firmware::Client::new()?; let c = typhon_firmware::Client::with(&ua, c.cache_dir()); let (db, s) = ParamDb::fetch(&c, k, v, typhon_firmware::pdef::DEFAULT_MAX_AGE, &mut |_, _| {}, &typhon_firmware::CancelToken::new())?;
            let n = match s.version { Some(x) if s.exact => format!("{} {x} documentation", k.name()), Some(x) => format!("{} {x} documentation (nearest to {})", k.name(), v.map(|v| v.to_string()).unwrap_or_default()), None => format!("{} development documentation", k.name()) }; Ok((db, if s.cached.is_offline() { format!("{n}, {}", s.cached.describe()) } else { n })) }, move |c, r| match r {
            Ok((db, note)) => { let d = Rc::new(Docs { db, kind: k, note }); p.docs.borrow_mut().insert((k, v), Some(d.clone())); { let mut ms = p.models.borrow_mut(); if let Some(m) = ms.iter_mut().find(|m| m.origin == at) { m.docs = Some(d); } } p.show(); }
            // Kept as "tried", so it is not asked for thirty times a second.
            Err(e) => { ui::set_text(&p.note, "No documentation"); c.error(&format!("Parameter documentation is not available: {e}. Values can still be read and written.")); let p = p.clone(); glib::timeout_add_local_once(Duration::from_secs(60), move || { p.docs.borrow_mut().retain(|_, d| d.is_some()); }); }
        });
    }

    fn show_if_nothing(self: &Rc<Self>) { if self.cur.get().is_none() { self.show_empty(); } }
    fn show_empty(self: &Rc<Self>) {
        let (t, d) = match self.ctx.vehicle() {
            Some(v) if self.busy.borrow().contains(&v.id) => ("Reading parameters…", "This takes a moment on a slow link."), Some(_) if common::only_replay(&self.ctx) => ("No parameters in a replay", "A recording cannot answer. Open a parameter file instead."),
            Some(_) => ("Parameters not read", "The vehicle did not answer. Check the link and try again."), None => ("No vehicle connected", "Connect a vehicle to see its parameters, or work on a parameter file."),
        };
        if self.stack.visible_child_name().as_deref() == Some("empty") && self.empty.title() == t { return; }
        self.empty.set_title(t); self.empty.set_description(Some(d)); let b = ui::hbox(8); b.set_halign(gtk::Align::Center);
        if t == "Parameters not read" { let p = self.clone(); b.append(&ui::button("Try again", &["suggested-action"], move |_| if let Some(v) = p.ctx.vehicle() { p.fetch(v.id) })); }
        let p = self.clone(); b.append(&ui::button("Open a parameter file…", &[], move |_| { let q = p.clone(); common::open_file(&p.ctx, "Parameter file", &[("Parameter files", &["param", "parm", "params"])], move |f| q.open(&f)) })); self.empty.set_child(Some(&b)); self.stack.set_visible_child_name("empty"); clear(&self.doc);
    }
    fn show_origins(&self) {
        self.quiet.set(true); let n: Vec<String> = self.models.borrow().iter().map(|m| match &m.origin { Origin::Vehicle(i) => format!("Vehicle {}", i.sys), Origin::File(f) => file_name(f) }).collect(); let r: Vec<&str> = n.iter().map(|s| s.as_str()).collect();
        self.origins.splice(0, self.origins.n_items(), &r); if let Some(c) = self.cur.get() { self.origin.set_selected(c as u32); } self.origin.set_visible(n.len() > 1);
        let k = self.with(|m| matches!(m.origin, Origin::File(_)).then(|| m.docs.as_ref().map(|d| d.kind)).flatten()).flatten(); self.kinds.set_visible(k.is_some()); if let Some(i) = k.and_then(|k| KINDS.iter().position(|x| *x == k)) { self.kinds.set_selected(i as u32); } self.quiet.set(false);
    }
    /// Everything about the current vehicle or file.
    fn show(self: &Rc<Self>) {
        self.show_origins(); let Some(g) = self.with(|m| pm::groups(m.rows.iter().map(|r| r.name.as_str()))) else { return self.show_empty() };
        let total: usize = g.iter().map(|g| g.1).sum(); let mut nodes = vec![Node { key: String::new(), label: "All".into(), detail: total.to_string(), children: vec![] }];
        nodes.extend(g.into_iter().map(|(k, n, kids)| Node { children: kids.into_iter().map(|(s, n)| Node { key: format!("{k}/{s}"), label: s, detail: n.to_string(), children: vec![] }).collect(), key: k.clone(), label: k, detail: n.to_string() }));
        self.tree.set(nodes, false); let g = self.filter.borrow().group.clone().unwrap_or_default(); if let Some((a, _)) = g.split_once('/') { self.tree.set_open(a, true); } self.tree.select(&g);
        ui::set_text(&self.note, &self.with(|m| m.docs.as_ref().map(|d| d.note.clone())).flatten().unwrap_or_default()); self.apply(false); self.show_staged(); self.show_doc();
    }
    /// Run the search and filters again.
    fn apply(self: &Rc<Self>, top: bool) {
        self.finish_edit(true); let keep = self.picked.borrow().clone(); let Some((v, total)) = self.with(|m| (m.view(&self.filter.borrow(), &self.favs.borrow()), m.rows.len())) else { return };
        let n = v.len(); *self.shown.borrow_mut() = v; self.quiet.set(true); self.table.set_len(n); if top { self.table.scroll_top(); }
        let at = keep.as_ref().and_then(|k| self.place(k)); if at != self.table.selected() { self.table.select(at); } self.quiet.set(false);
        ui::set_text(&self.count, &if n == total { format!("{n}") } else { format!("{n} of {total}") }); self.stack.set_visible_child_name(if n == 0 && total > 0 { "none" } else { "table" });
    }
    fn clear_filter(self: &Rc<Self>) { self.quiet.set(true); *self.filter.borrow_mut() = Filter::default(); self.search.set_text(""); for t in &self.toggles { t.set_active(false); } self.quiet.set(false); self.tree.select(""); self.apply(true); }
    fn favourite(self: &Rc<Self>, n: &str) { { let mut f = self.favs.borrow_mut(); if !f.remove(n) { f.insert(n.into()); } } let t = self.favs.borrow().iter().cloned().collect::<Vec<_>>().join(","); self.ctx.save_config(|c| { c.extra.insert("params.favourites".into(), t); }); if self.filter.borrow().favourites { self.apply(false) } else { self.table.refresh() } }

    fn bind_value(&self, i: usize, w: &gtk::Widget) {
        let Some(b) = w.downcast_ref::<gtk::Box>() else { return }; let Some(n) = self.name(i) else { return }; if self.edit.borrow().as_ref().is_some_and(|e| e.cell == *b && e.name == n) { return; }
        let mut c = b.first_child(); let mut k = vec![]; while let Some(x) = c { c = x.next_sibling(); if !x.is::<gtk::Popover>() { k.push(x); } } let [a, m, arrow] = &k[..] else { return }; let (Some(a), Some(l)) = (a.downcast_ref::<gtk::Label>(), m.downcast_ref::<gtk::Label>()) else { return };
        self.with(|m| { let Some(r) = m.row(&n) else { return }; let s = m.staged.get(&n); let v = s.map(|s| s.value).unwrap_or(r.value); let d = m.meta(&n); let what = d.map(|d| meaning(d, v)).unwrap_or_default();
            ui::set_text(a, &fv(v)); ui::set_text(l, &if s.is_some() { if what.is_empty() { format!("was {}", fv(r.value)) } else { format!("{what} (was {})", fv(r.value)) } } else { what.clone() }); let bad = s.is_some_and(|s| s.error.is_some());
            for (c, on) in [("staged-cell", s.is_some() && !bad), ("failed-cell", bad)] { if on { b.add_css_class(c) } else { b.remove_css_class(c) } } b.set_tooltip_text(s.and_then(|s| s.error.as_deref()).or((!what.is_empty()).then_some(what.as_str()))); arrow.set_visible(d.is_some_and(|d| !d.values.is_empty() || !d.bitmask.is_empty()));
            let warn = d.is_some_and(|d| !doubts(d, v).is_empty()); if warn { a.add_css_class("warn") } else { a.remove_css_class("warn") } });
    }
    fn start_edit(self: &Rc<Self>, name: &str) {
        self.finish_edit(true); let Some(i) = self.place(name) else { return }; if self.table.selected() != Some(i) { self.table.select(Some(i)); }
        match self.table.cell(i, "value").and_downcast::<gtk::Box>() { Some(c) => self.edit_in(name, c), None => { self.table.scroll_to(i); let (p, n) = (self.clone(), name.to_string()); glib::timeout_add_local_once(Duration::from_millis(60), move || if let Some(c) = p.place(&n).and_then(|i| p.table.cell(i, "value")).and_downcast::<gtk::Box>() { p.edit_in(&n, c) }); } }
    }
    fn edit_in(self: &Rc<Self>, name: &str, cell: gtk::Box) {
        let Some((v, meta)) = self.with(|m| (m.shown(name).unwrap_or(0.0), m.meta(name).cloned())) else { return }; let mut c = cell.first_child(); while let Some(x) = c { c = x.next_sibling(); x.set_visible(false); }
        let entry = named(gtk::Entry::builder().text(fv(v)).hexpand(true).width_chars(6).css_classes(["mono"]).build(), "params-entry"); cell.prepend(&entry);
        let quiet: Rc<Cell<bool>> = Default::default(); let body = ui::vbox(4); let issue = ui::wrapped("", &["warn"]); issue.set_visible(false); issue.set_max_width_chars(44); let mut checks = vec![];
        if let Some(m) = &meta {
            let mut t = vec![]; if let Some((a, b)) = m.range { t.push(format!("Range {} to {}", common::sig(a), common::sig(b))); }
                if let Some(u) = &m.units_text { t.push(u.clone()); }
                if let Some(i) = m.increment { t.push(format!("step {}", common::sig(i))); }
                if m.read_only { t.push("read-only".into()); }
                if !t.is_empty() { body.append(&ui::label(&t.join(", "), &["dim"])); }
            let list = ui::vbox(0);
            for (b, t) in &m.bitmask { let k = named(gtk::CheckButton::builder().label(format!("{b}  {t}")).active(v as i64 >> *b & 1 == 1).build(), &format!("bit-{b}")); let (e, q, b2) = (entry.clone(), quiet.clone(), *b); k.connect_toggled(move |k| if !q.get() { if let Ok(v) = parse_value(&e.text()) { e.set_text(&fv(pm::set_bit(v, b2, k.is_active()))); } }); list.append(&k); checks.push((*b, k)); }
            if m.bitmask.is_empty() { for (x, t) in &m.values { let on = same(*x as f32, v); let b = named(ui::button(&format!("{}  {t}", fv(*x as f32)), if on { &["flat", "accent-text"] } else { &["flat"] }, { let (p, n, x) = (self.clone(), name.to_string(), *x as f32); move |_| { p.finish_edit(false); p.stage(&n, x) } }), &format!("option-{}", fv(*x as f32))); if let Some(l) = b.child().and_downcast::<gtk::Label>() { l.set_xalign(0.0); } list.append(&b); } }
            if list.first_child().is_some() { body.append(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).max_content_height(300).propagate_natural_height(true).propagate_natural_width(true).child(&list).build()); }
        }
        body.append(&issue); let pop = gtk::Popover::builder().autohide(false).has_arrow(false).position(gtk::PositionType::Bottom).child(&body).build(); pop.set_parent(&cell);
        { let (p, n) = (self.clone(), name.to_string()); entry.connect_changed(move |e| { let bad = match parse_value(&e.text()) { Err(x) => Some((true, x)), Ok(v) => p.with(|m| m.meta(&n).map(|d| doubts(d, v))).flatten().filter(|d| !d.is_empty()).map(|d| (false, d)) };
            if let Some(ed) = p.edit.borrow().as_ref() { ed.issue.set_visible(bad.is_some()); if let Some((_, t)) = &bad { ed.issue.set_text(t); }
                if let Ok(v) = parse_value(&e.text()) { ed.quiet.set(true); for (b, k) in &ed.checks { k.set_active(v as i64 >> *b & 1 == 1); } ed.quiet.set(false); }
                if !ed.pop.is_visible() && bad.is_some() { ed.pop.popup(); } }
            if bad.is_some_and(|b| b.0) { e.add_css_class("error") } else { e.remove_css_class("error") } }); }
        { let p = self.clone(); entry.connect_activate(move |_| { p.finish_edit(true); p.table.view.grab_focus(); }); }
        let keys = gtk::EventControllerKey::new(); { let p = self.clone(); keys.connect_key_pressed(move |_, k, _, _| if k == gtk::gdk::Key::Escape { p.finish_edit(false); p.table.view.grab_focus(); glib::Propagation::Stop } else { glib::Propagation::Proceed }); } cell.add_controller(keys.clone());
        let focus = gtk::EventControllerFocus::new(); { let (p, n) = (self.clone(), name.to_string()); focus.connect_leave(move |_| { let (p, n) = (p.clone(), n.clone()); glib::idle_add_local_once(move || if p.edit.borrow().as_ref().is_some_and(|e| e.name == n && !e.focus.contains_focus()) { p.finish_edit(true) }); }); } cell.add_controller(focus.clone());
        let has = body.first_child().is_some_and(|f| f != issue); *self.edit.borrow_mut() = Some(Edit { name: name.into(), entry: entry.clone(), cell, pop: pop.clone(), issue, checks, quiet, focus, keys }); entry.grab_focus(); entry.select_region(0, -1); if has { pop.popup(); }
    }
    /// Close the editor; `keep` stages what was typed.
    fn finish_edit(self: &Rc<Self>, keep: bool) {
        let Some(e) = self.edit.take() else { return }; let t = e.entry.text(); if e.focus.contains_focus() { self.table.view.grab_focus(); } e.pop.popdown(); e.pop.unparent(); e.cell.remove_controller(&e.focus); e.cell.remove_controller(&e.keys); e.cell.remove(&e.entry); let mut c = e.cell.first_child(); while let Some(x) = c { c = x.next_sibling(); x.set_visible(true); }
        if keep { match parse_value(&t) { Ok(v) => return self.stage(&e.name, v), Err(x) => self.ctx.toast(&format!("{} not changed: {x}", e.name)) } } self.table.refresh();
    }
    fn stage(self: &Rc<Self>, name: &str, v: f32) { self.with_mut(|m| m.stage(name, v)); self.after_edit(); }
    fn after_edit(self: &Rc<Self>) { if self.filter.borrow().staged { self.apply(false) } else { self.table.refresh(); } self.show_staged(); self.show_doc(); }
    fn show_staged(self: &Rc<Self>) {
        let Some((n, bad, reb, file, wait)) = self.with(|m| (m.staged.len(), m.staged.values().filter(|s| s.error.is_some()).count(), m.staged.keys().filter(|k| m.meta(k).is_some_and(|d| d.reboot_required)).count(), matches!(m.origin, Origin::File(_)), m.reboot.clone())) else { self.bar.set_visible(false); return };
        let mut t = format!("{n} edit{} {}", if n == 1 { "" } else { "s" }, if file { "not saved" } else { "not written" }); if bad > 0 { t += &format!(", {bad} failed"); }
            if reb > 0 && !file { t += &format!(", {reb} need{} a reboot", if reb == 1 { "s" } else { "" }); } ui::set_text(&self.bar_text, &t); self.bar.set_visible(n > 0);
        self.reboot.set_revealed(!wait.is_empty()); if !wait.is_empty() { self.reboot.set_title(&format!("Reboot to use the new value of {}", if wait.len() > 3 { format!("{} parameters", wait.len()) } else { wait.iter().cloned().collect::<Vec<_>>().join(", ") })); }
    }
    fn show_doc(self: &Rc<Self>) {
        clear(&self.doc); let d = &self.doc; let Some(n) = self.picked.borrow().clone().filter(|n| self.with(|m| m.row(n).is_some()) == Some(true)) else { d.append(&ui::wrapped("Select a parameter to read about it.", &["dim"])); d.append(&self.note); return };
        let Some((r, m, s)) = self.with(|m| (m.row(&n).cloned(), m.meta(&n).cloned(), m.staged.get(&n).cloned())) else { return }; let Some(r) = r else { return }; let v = s.as_ref().map(|s| s.value).unwrap_or(r.value);
        let h = ui::label(&n, &["title-4", "mono"]); h.set_selectable(true); h.set_wrap(true); h.set_natural_wrap_mode(gtk::NaturalWrapMode::Word); d.append(&h); if let Some(m) = &m { if !m.display_name.is_empty() { d.append(&ui::wrapped(&m.display_name, &["heading"])); } }
        let tags = adw::WrapBox::builder().child_spacing(4).line_spacing(4).build(); if let Some(m) = &m { for (on, t, c) in [(m.reboot_required, "Needs a reboot", "warn"), (m.read_only, "Read-only", "warn"), (m.calibration, "Sensor calibration", "dim"), (m.volatile, "Changes by itself", "dim"), (matches!(m.level, Some(typhon_firmware::pdef::UserLevel::Advanced)), "Advanced", "dim")] { if on { tags.append(&ui::label(t, &["tag", c])); } } }
            if tags.first_child().is_some() { d.append(&tags); }
        let g = gtk::Grid::builder().column_spacing(12).row_spacing(2).build(); let mut y = 0; let mut line = |k: &str, t: String, c: &[&str]| { g.attach(&ui::label(k, &["dim"]), 0, y, 1, 1); let l = ui::wrapped(&t, c); l.set_selectable(true); g.attach(&l, 1, y, 1, 1); y += 1; }; let u = m.as_ref().and_then(|m| m.units.clone()).map(|u| format!(" {u}")).unwrap_or_default();
        line("Value", format!("{}{u}", fv(r.value)), &["mono"]); if s.is_some() { line("Staged", format!("{}{u}", fv(v)), &["mono", "accent-text"]); }
            if let Some(x) = r.default { line("Default", format!("{}{u}", fv(x)), &["mono"]); }
        if let Some(m) = &m { if let Some((a, b)) = m.range { line("Range", format!("{} to {}{u}", common::sig(a), common::sig(b)), &["mono"]); }
            if let Some(i) = m.increment { line("Step", common::sig(i), &["mono"]); } } d.append(&g);
        if let Some(e) = s.as_ref().and_then(|s| s.error.as_ref()) { d.append(&ui::wrapped(e, &["danger"])); }
            if let Some(w) = m.as_ref().map(|m| doubts(m, v)).filter(|w| !w.is_empty()) { d.append(&ui::wrapped(&w, &["warn"])); }
        let b = ui::hbox(6); { let (p, n) = (self.clone(), n.clone()); b.append(&named(ui::button("Edit", &[], move |_| p.start_edit(&n)), "doc-edit")); } if let Some(x) = r.default.filter(|x| !same(*x, v)) { let (p, n) = (self.clone(), n.clone()); b.append(&named(ui::button("Set default", &[], move |_| p.stage(&n, x)), "doc-default")); }
            if s.is_some() { let (p, n) = (self.clone(), n.clone()); b.append(&named(ui::button("Undo", &[], move |_| { p.with_mut(|m| m.staged.remove(&n)); p.after_edit() }), "doc-undo")); } d.append(&b);
        match &m { None => d.append(&ui::wrapped("No documentation for this parameter.", &["dim"])), Some(m) => {
            if !m.description.is_empty() { let l = ui::wrapped(&m.description, &[]); l.set_selectable(true); d.append(&l); }
            let on = m.bit_names(v as f64); for (k, t) in m.bitmask.iter().map(|(b, t)| (format!("bit {b}"), t, on.contains(&t.as_str()))).map(|(k, t, o)| ((k, o), t)).chain(m.values.iter().filter(|_| m.bitmask.is_empty()).map(|(x, t)| ((fv(*x as f32), same(*x as f32, v)), t))) { let (k, o) = k; let r = ui::hbox(10); let l = ui::label(&k, &[if o { "accent-text" } else { "dim" }, "mono"]); l.set_width_chars(6); l.set_valign(gtk::Align::Start); r.append(&l); r.append(&ui::wrapped(t, if o { &["accent-text"] } else { &[] })); d.append(&r); }
        } }
        d.append(&self.note);
    }

    // Files
    fn read(self: &Rc<Self>, f: &Path, then: impl FnOnce(&Rc<Self>, std::collections::BTreeMap<String, f64>) + 'static) {
        let (f2, p) = (f.to_path_buf(), self.clone()); let n = file_name(f); self.ctx.run(move || typhon_plan::files::load(&f2), move |c, r| match r { Ok(typhon_plan::files::Loaded::Params(x)) => { if let Some(w) = x.warnings.first() { c.toast(&format!("{n}: {w}{}", if x.warnings.len() > 1 { format!(" (and {} more)", x.warnings.len() - 1) } else { String::new() })); } then(&p, x.values) } Ok(_) => c.error(&format!("{n} is not a parameter file")), Err(e) => c.error(&format!("{n}: {e}")) });
    }
    /// Work on a file without a vehicle.
    fn open(self: &Rc<Self>, f: &Path) {
        let at = f.to_path_buf(); self.read(f, move |p, v| { let k = pm::guess_kind(v.keys().map(|s| s.as_str())); let o = Origin::File(at); let mut m = Model::new(o.clone()); m.set_file(&v); p.finish_edit(true);
            let i = { let mut ms = p.models.borrow_mut(); match ms.iter().position(|m| m.origin == o) { Some(i) => { ms[i] = m; i } None => { ms.push(m); ms.len() - 1 } } }; p.cur.set(Some(i)); p.show(); p.need_docs(k, None); });
    }
    fn save(self: &Rc<Self>, f: &Path) {
        self.finish_edit(true); let Some((v, file, staged)) = self.with(|m| { let file = matches!(m.origin, Origin::File(_)); (m.values(file), file, m.staged.len()) }) else { return }; let (f, n, p) = (f.to_path_buf(), file_name(f), self.clone()); let at = f.clone(); let count = v.len(); let v2 = v.clone();
        self.ctx.run(move || typhon_plan::files::save_text(&f, &typhon_plan::files::to_param_text(v.iter().map(|(k, x)| (k.as_str(), *x)), typhon_plan::files::ParamStyle::MissionPlanner)), move |c, r| match r { Err(e) => c.error(&format!("{n} not saved: {e}")), Ok(()) => { if file { p.with_mut(|m| if matches!(m.origin, Origin::File(_)) { m.set_file(&v2); m.staged.retain(|k, s| v2.get(k).is_none_or(|x| !same(*x as f32, s.value))); m.origin = Origin::File(at); }); p.show(); } c.toast(&if !file && staged > 0 { format!("{n}: {count} parameters saved, without the {staged} staged edits") } else { format!("{n}: {count} parameters saved") }) } });
    }
    fn compare(self: &Rc<Self>, f: &Path) { self.finish_edit(true); let n = file_name(f); self.read(f, move |p, v| { let Some(d) = p.with(|m| m.compare(&v)) else { return }; if d.is_empty() { return p.ctx.toast(&format!("{n} has the same values")); } p.compare_sheet(&n, Rc::new(d)) }); }
    fn compare_sheet(self: &Rc<Self>, file: &str, d: Rc<Vec<Diff>>) {
        let t = Table::new(Select::None); let all: Rc<Cell<bool>> = Default::default(); let docs = self.with(|m| m.docs.clone()).flatten();
        { let d = d.clone(); t.text("Parameter", 170, false, move |i| styled(d[i].name.clone(), "mono")); } { let d = d.clone(); t.text("Now", 100, true, move |i| styled(text(d[i].here), "mono")); } { let (d, a) = (d.clone(), all.clone()); t.text("In the file", 100, true, move |i| styled(text(d[i].file), if d[i].loads(a.get()) { "mono staged" } else { "mono dim" })); }
        { let (d, a) = (d.clone(), all.clone()); t.text("", -200, false, move |i| { let x = &d[i]; let name = docs.as_ref().and_then(|p| p.db.get(&x.name)).map(|m| m.display_name.clone()).unwrap_or_default(); match (x.file, x.here, x.skip) { (None, ..) => styled("Only here; stays as it is", "dim"), (_, _, Some(s)) if !a.get() => styled(format!("Skipped: {s}"), "dim"), (_, None, _) => styled("Not here yet; written once it appears", "warn"), _ => name.into() } }); }
        t.set_len(d.len()); let foot = ui::hbox(8); let k = named(gtk::CheckButton::with_label("Include sensor calibration and read-only values"), "compare-all"); let go = named(ui::button("", &["suggested-action"], |_| {}), "compare-stage"); let label = { let (d, go) = (d.clone(), go.clone()); move |all: bool| { let n = d.iter().filter(|x| x.loads(all)).count(); go.set_label(&format!("Stage {n} value{}", if n == 1 { "" } else { "s" })); go.set_sensitive(n > 0); } }; label(false);
        { let (t, a) = (t.clone(), all.clone()); k.connect_toggled(move |k| { a.set(k.is_active()); label(k.is_active()); t.refresh(); }); } foot.append(&k); foot.append(&spacer()); foot.append(&go); let s = sheet(&format!("{} differences to {file}", d.len()), 760, 560, &t.root, &foot);
        let (p, s2) = (self.clone(), s.downgrade()); go.connect_clicked(move |_| { p.with_mut(|m| for x in d.iter().filter(|x| x.loads(all.get())) { if let Some(v) = x.file { m.stage(&x.name, v as f32) } }); if let Some(s) = s2.upgrade() { s.close(); } p.after_edit(); }); s.present(Some(&self.ctx.window));
    }

    // Writing
    fn review(self: &Rc<Self>) {
        self.finish_edit(true); if self.with(|m| matches!(m.origin, Origin::File(_))) == Some(true) { let p = self.clone(); let n = self.with(|m| if let Origin::File(f) = &m.origin { file_name(f) } else { String::new() }).unwrap_or_default(); return common::save_file(&self.ctx, "Save parameters", &n, move |f| p.save(&f)); }
        let Some(id) = self.vehicle_id() else { return }; let names: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(self.with(|m| m.staged.keys().cloned().collect()).unwrap_or_default())); if names.borrow().is_empty() { return; }
        let t = Table::new(Select::None); let get = { let (p, n) = (self.clone(), names.clone()); move |i: usize, f: &dyn Fn(&Model, &str, &pm::Staged) -> Text| { let Some(k) = n.borrow().get(i).cloned() else { return Text::default() }; let ms = p.models.borrow(); ms.iter().find(|m| m.origin == Origin::Vehicle(id)).and_then(|m| m.staged.get(&k).map(|s| f(m, &k, s))).unwrap_or_else(|| styled("written", "ok")) } };
        { let n = names.clone(); t.text("Parameter", 170, false, move |i| styled(n.borrow().get(i).cloned().unwrap_or_default(), "mono")); }
        let g = get.clone(); t.text("Old", 90, true, move |i| g(i, &|m, k, _| styled(m.row(k).map(|r| fv(r.value)).unwrap_or("–".into()), "mono dim"))); let g = get.clone(); t.text("New", 90, true, move |i| g(i, &|_, _, s| styled(fv(s.value), "mono staged")));
        let g = get.clone(); t.text("", -240, false, move |i| g(i, &|m, k, s| { if let Some(e) = &s.error { return styled(e.clone(), "danger"); }
            if m.row(k).is_none() { return styled("Not on the vehicle yet; written once it appears", "warn"); } let Some(d) = m.meta(k) else { return Text::default() }; let w = doubts(d, s.value); if !w.is_empty() { return styled(w, "warn"); } let x = meaning(d, s.value); let r = if d.reboot_required { "Needs a reboot" } else { "" }; (if x.is_empty() || r.is_empty() { format!("{x}{r}") } else { format!("{x}. {r}") }).into() }));
        let foot = ui::hbox(8); let state = ui::wrapped("", &[]); state.set_hexpand(true); foot.append(&state); let undo = named(ui::button("Undo failed", &[], |_| {}), "review-undo"); undo.set_visible(false); foot.append(&undo); let go = named(ui::button("", &["suggested-action"], |_| {}), "review-write"); foot.append(&go);
        let s = sheet("Write to the vehicle", 760, 520, &t.root, &foot); let n = names.borrow().len(); go.set_label(&format!("Write {n} value{}", if n == 1 { "" } else { "s" })); t.set_len(n);
        { let c = self.ctx.clone(); let st = state.clone(); let armed = move || c.hub.snapshot(id).is_some_and(|s| s.armed); if armed() { ui::set_text(&st, "The vehicle is armed. Values take effect at once."); st.add_css_class("warn"); } }
        { let (p, s) = (self.clone(), s.downgrade()); undo.connect_clicked(move |_| { { let mut ms = p.models.borrow_mut(); if let Some(m) = ms.iter_mut().find(|m| m.origin == Origin::Vehicle(id)) { m.staged.retain(|_, s| s.error.is_none()); } } p.after_edit(); if let Some(s) = s.upgrade() { s.close(); } }); }
        let stop: Rc<RefCell<Option<Arc<AtomicBool>>>> = Default::default(); let p = self.clone(); let s2 = s.downgrade();
        go.connect_clicked(move |go| { let Some(s2) = s2.upgrade() else { return };
            if let Some(x) = stop.borrow().as_ref() { x.store(true, Relaxed); go.set_sensitive(false); return; }
            let todo: Vec<(String, f32)> = { let ms = p.models.borrow(); ms.iter().find(|m| m.origin == Origin::Vehicle(id)).map(|m| m.staged.iter().map(|(k, s)| (k.clone(), s.value)).collect()).unwrap_or_default() }; if todo.is_empty() { s2.close(); return; }
                if !p.ctx.hub.vehicle_ids().contains(&id) { return p.ctx.error("That vehicle is not connected"); }
            let flag = Arc::new(AtomicBool::new(false)); *stop.borrow_mut() = Some(flag.clone()); go.set_label("Stop"); undo.set_visible(false); state.set_css_classes(&[]); s2.set_can_close(false); p.busy.borrow_mut().insert(id); let v = p.ctx.hub.vehicle(id); let (st, p2, go2, t2, s3, stop2, undo2) = (state.clone(), p.clone(), go.clone(), t.clone(), s2.clone(), stop.clone(), undo.clone()); let (st2, names) = (state.clone(), names.clone());
            p.ctx.run_progress(move |say| pm::write_all(&v, todo, &flag, &|a, b| say((a, b))), move |_, (a, b): (usize, usize)| ui::set_text(&st, &format!("Writing {a} of {b}…")), move |c, r| {
                p2.busy.borrow_mut().remove(&id); s3.set_can_close(true); *stop2.borrow_mut() = None; go2.set_sensitive(true); let (ok, bad) = (r.done.len(), r.failed.len());
                { let mut ms = p2.models.borrow_mut(); if let Some(m) = ms.iter_mut().find(|m| m.origin == Origin::Vehicle(id)) {
                    for (k, v) in &r.done { if m.staged.get(k).is_some_and(|s| same(s.value, *v)) { m.staged.remove(k); }
                        if m.meta(k).is_some_and(|d| d.reboot_required) { m.reboot.insert(k.clone()); } } for (k, e) in &r.failed { if let Some(s) = m.staged.get_mut(k) { s.error = Some(e.clone()); } } } }
                if !r.params.is_empty() { p2.take(id, &r.params); } p2.after_edit(); let more = if r.appeared > 0 { format!(" {} new parameters appeared.", r.appeared) } else { String::new() };
                if bad == 0 { s3.close(); c.toast(&format!("{ok} value{} written and checked.{more}", if ok == 1 { "" } else { "s" })); return; }
                ui::set_text(&st2, &format!("{ok} written, {bad} failed.{more}")); st2.set_css_classes(&["danger"]); go2.set_label("Retry failed"); undo2.set_visible(true); *names.borrow_mut() = r.failed.iter().map(|f| f.0.clone()).collect(); let n = names.borrow().len(); t2.set_len(n);
            });
        });
        s.present(Some(&self.ctx.window));
    }
    fn reboot_vehicle(self: &Rc<Self>) {
        let Some(id) = self.vehicle_id() else { return }; let v = self.ctx.hub.vehicle(id); let p = self.clone(); if v.state().is_ok_and(|s| s.armed) { return self.ctx.error("Disarm before rebooting"); }
        self.ctx.confirm("Reboot the autopilot?", "The link drops for a few seconds.", "Reboot", true, move |c| { let p = p.clone(); c.run(move || { let r = v.reboot(false); if r.is_ok() { std::thread::sleep(Duration::from_secs(4)); } r }, move |c, r| match r { Err(e) => c.error(&e.to_string()), Ok(()) => { { let mut ms = p.models.borrow_mut(); if let Some(m) = ms.iter_mut().find(|m| m.origin == Origin::Vehicle(id)) { m.reboot.clear(); } } p.show_staged(); c.toast("Rebooted. Reading parameters again."); if c.hub.vehicle_ids().contains(&id) { p.fetch(id); } } }) });
    }
}
