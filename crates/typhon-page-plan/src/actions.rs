//! What menus, buttons and keys do: editing tools, files, dialogs, and transfers to and from the vehicle.
use crate::analysis;
use crate::fields::commit_pending;
use crate::model::{self, kind_name, KINDS};
use crate::panels::names;
use crate::plan::{from_map, to_map, Mode, Place, PlanPage, Tab, Weakly};
use crate::store::{self, Parts, Recovered};
use crate::transfer::{self, Written};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use gtk4 as gtk;
use libadwaita as adw;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use typhon_map::{Bounds, MapItem, Px};
use typhon_plan::commands::{self, DO_JUMP};
use typhon_plan::fence::FenceZone;
use typhon_plan::files::{self, Geometry, Loaded, Shape};
use typhon_plan::{edit, LatLon, MissionItem, PlanKind};
use typhon_ui::ui;

impl PlanPage {
    // Editing tools ----------------------------------------------------------------------------------------------

    /// Changes the altitude or frame of the selected items that have one, or of all.
    pub fn each_located(self: &Rc<Self>, label: &str, f: impl Fn(&mut MissionItem)) {
        self.change(|d| d.each(label, None, |m| if commands::has_location(m.command, m.frame) && commands::AltitudeFrame::from_mav(m.frame).is_some() { f(m) }));
    }
    /// Runs `f` on the selected items, or all, with their centre.
    pub fn transform(self: &Rc<Self>, label: &str, f: impl FnOnce(&mut Vec<MissionItem>, LatLon)) {
        self.change(|d| d.edit(label, None, |c, s| {
            let all = Arc::make_mut(&mut c.mission);
            let mut at: Vec<usize> = s.mission.iter().copied().filter(|i| *i > 0).collect();
            if at.is_empty() {
                at = (1..all.len()).collect();
            }
            let mut part: Vec<MissionItem> = at.iter().map(|i| all[*i].clone()).collect();
            let Some(center) = edit::centroid(&part, 0..usize::MAX) else { return };
            f(&mut part, center);
            at.into_iter().zip(part).for_each(|(i, m)| all[i] = m);
        }));
    }
    pub fn reverse(self: &Rc<Self>) {
        self.change(|d| d.edit("reverse items", None, |c, s| {
            let items = Arc::make_mut(&mut c.mission);
            let picked: Vec<usize> = s.mission.iter().copied().filter(|i| *i > 0).collect();
            let range = match (picked.first(), picked.last()) {
                (Some(a), Some(b)) if b > a => *a..b + 1,
                _ => edit::reversible_range(items),
            };
            edit::reverse(items, range);
        }));
    }
    pub fn nudge(self: &Rc<Self>, down: bool) {
        commit_pending();
        self.change(|d| d.nudge_selected(down));
    }
    pub fn fit(&self) {
        let points: Vec<_> = {
            let d = self.doc.borrow();
            let c = d.content();
            let mut p: Vec<LatLon> = c.mission.iter().chain(c.rally.iter()).filter_map(MissionItem::location).collect();
            for z in c.fence.iter() {
                match z {
                    FenceZone::Polygon { vertices, .. } => p.extend(vertices),
                    FenceZone::Circle { center, radius_m, .. } => p.extend([0.0, 90.0, 180.0, 270.0].map(|b| center.destination(b, *radius_m))),
                    FenceZone::ReturnPoint(r) => p.push(*r),
                }
            }
            p.extend(c.shape.iter());
            p
        };
        match Bounds::from_points(points.into_iter().map(to_map)) {
            Some(b) => self.map.fit_bounds(b, 60.0, 18.0),
            None => self.show_vehicle(),
        }
    }
    pub fn show_vehicle(&self) {
        match self.ctx.state().and_then(|s| s.lat.zip(s.lon)) {
            Some((lat, lon)) => self.map.fly_to(typhon_map::LatLon::new(lat, lon), Some(self.map.zoom().max(16.0))),
            None => self.ctx.toast("There is no vehicle position to show"),
        }
    }

    // Menus ------------------------------------------------------------------------------------------------------

    pub fn install_actions(self: &Rc<Self>) {
        let g = gio::SimpleActionGroup::new();
        let w = Rc::downgrade(self);
        let add = |name: &str, f: fn(&Rc<PlanPage>)| {
            let a = gio::SimpleAction::new(name, None);
            let f = w.on(f);
            a.connect_activate(move |_, _| f());
            g.add_action(&a);
        };
        add("undo", |p| p.undo());
        add("redo", |p| p.redo());
        add("open", |p| p.open_dialog(false));
        add("import", |p| p.open_dialog(true));
        add("clear-import", |p| { p.imported.borrow_mut().clear(); p.sync(); });
        add("save", |p| p.save_dialog(false));
        add("save-as", |p| p.save_dialog(true));
        add("clear", |p| p.new_plan());
        add("read-all", |p| p.read(&KINDS));
        add("write-all", |p| p.write(&KINDS));
        add("measure", |p| p.set_mode(Mode::Measure));
        add("goto", |p| p.goto_dialog());
        add("mark-centre", |p| p.mark_place(from_map(p.map.center())));
        add("mark-here", |p| if let Some((at, _)) = p.menu_at.get() { p.mark_place(at) });
        add("unmark", |p| if let Some((_, Some(MapItem::UserPoint(i)))) = p.menu_at.get() {
            if (i as usize) < p.places.borrow().len() {
                p.places.borrow_mut().remove(i as usize);
                p.save_places();
            }
        });
        add("download", |p| p.download_dialog());
        add("delete", |p| p.delete_selected());
        add("select-all", |p| p.select_all());
        add("home-here", |p| if let Some((at, _)) = p.menu_at.get() { p.set_home(at, None) });
        add("rally-here", |p| if let Some((at, _)) = p.menu_at.get() { p.add_rally(at) });
        add("return-here", |p| if let Some((at, _)) = p.menu_at.get() { p.set_return_point(at) });
        add("copy-position", |p| if let Some((at, _)) = p.menu_at.get() {
            p.root.clipboard().set_text(&crate::coords::format(at));
            p.ctx.toast("Position copied");
        });
        add("jump-here", |p| p.jump_here());
        add("remove-corner", |p| p.remove_corner());
        add("reverse", |p| p.reverse());
        let insert = gio::SimpleAction::new("insert", Some(glib::VariantTy::UINT16));
        let f = w.on1(|p, c: u16| p.insert_from_menu(c));
        insert.connect_activate(move |_, v| if let Some(c) = v.and_then(|v| v.get::<u16>()) { f(c) });
        g.add_action(&insert);
        let source = gio::SimpleAction::new("source", Some(glib::VariantTy::STRING));
        let f = w.on1(|p, s: String| {
            p.ctx.save_config(|c| c.map_source = s);
            p.apply_source();
        });
        source.connect_activate(move |_, v| if let Some(s) = v.and_then(|v| v.get::<String>()) { f(s) });
        g.add_action(&source);
        self.root.insert_action_group("plan", Some(&g));

        // Bubbling from the window, after the focused widget: an entry keeps its own Delete and Ctrl+Z.
        let keys = gtk::ShortcutController::new();
        keys.set_scope(gtk::ShortcutScope::Global);
        let add = |trigger: &str, f: fn(&Rc<PlanPage>)| {
            let w = w.clone();
            let run = gtk::CallbackAction::new(move |_, _| match w.upgrade() {
                Some(p) if p.root.is_mapped() => { f(&p); glib::Propagation::Stop }
                _ => glib::Propagation::Proceed,
            });
            keys.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string(trigger), Some(run)));
        };
        add("<Control>z", |p| p.undo());
        add("<Control><Shift>z", |p| p.redo());
        add("<Control>y", |p| p.redo());
        add("<Control>s", |p| p.save_dialog(false));
        add("<Control><Shift>s", |p| p.save_dialog(true));
        add("<Control>o", |p| p.open_dialog(false));
        add("<Control>w", |p| p.write(&[p.tab.get().kind()]));
        self.root.add_controller(keys);
        // Keys without a modifier only while the page itself has the focus, not a menu or a text field.
        let keys = gtk::EventControllerKey::new();
        let w2 = w.clone();
        keys.connect_key_pressed(move |_, key, _, state| {
            use gdk::Key;
            let Some(p) = w2.upgrade() else { return glib::Propagation::Proceed };
            let typing = gtk::prelude::RootExt::focus(&p.ctx.window).is_some_and(|f| f.is::<gtk::Text>());
            let (ctrl, alt) = (state.contains(gdk::ModifierType::CONTROL_MASK), state.contains(gdk::ModifierType::ALT_MASK));
            match key {
                Key::Up if alt => p.nudge(false),
                Key::Down if alt => p.nudge(true),
                Key::Escape => p.escape(),
                _ if typing || alt => return glib::Propagation::Proceed,
                Key::a if ctrl => p.select_all(),
                _ if ctrl => return glib::Propagation::Proceed,
                Key::Delete | Key::BackSpace | Key::KP_Delete => p.delete_selected(),
                Key::Return | Key::KP_Enter if p.drawing.get().is_some() => { p.finish_zone(); p.set_mode(Mode::Select); }
                Key::a if p.tab.get() != Tab::Fence => p.set_mode(Mode::Add),
                Key::space if p.map.has_focus() => p.fit(),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        self.root.add_controller(keys);

        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        drop.connect_drop(move |_, v, _, _| {
            let (Some(p), Ok(l)) = (w.upgrade(), v.get::<gdk::FileList>()) else { return false };
            let paths: Vec<PathBuf> = l.files().iter().filter_map(|f| f.path()).collect();
            paths.iter().for_each(|f| p.open_path(f, false));
            !paths.is_empty()
        });
        self.root.add_controller(drop);
    }

    pub fn open_menu(self: &Rc<Self>, pos: LatLon, at: Px, item: Option<MapItem>) {
        self.menu_at.set(Some((pos, item)));
        let m = gio::Menu::new();
        let part = |l: &[(&str, &str)]| {
            let s = gio::Menu::new();
            l.iter().for_each(|(l, a)| s.append(Some(l), Some(a)));
            m.append_section(None, &s);
        };
        let tab = self.tab.get();
        match (tab, item) {
            (Tab::Mission, Some(MapItem::Waypoint(i))) => {
                let Some(i) = self.item_of(i) else { return };
                // The menu acts on the selection, so the item under the pointer joins it.
                if !self.doc.borrow().selection.mission.contains(&i) {
                    self.change(|d| d.selection.mission = BTreeSet::from([i]));
                }
                let n = self.doc.borrow().selection.mission.len();
                part(&[(&if n > 1 { format!("Delete {n} items") } else { format!("Delete item {i}") }, "plan.delete")]);
                part(&[(&format!("Jump back to item {i} from the end"), "plan.jump-here")]);
                m.append_submenu(Some("Insert behind it"), &crate::layout::insert_menu(self));
            }
            (Tab::Mission, i) => {
                m.append_section(None, &{
                    let s = gio::Menu::new();
                    s.append_submenu(Some(if matches!(i, Some(MapItem::MissionLeg(_))) { "Insert on this leg" } else { "Add here" }), &crate::layout::insert_menu(self));
                    s
                });
                part(&[("Set home here", "plan.home-here"), ("Add rally point here", "plan.rally-here")]);
            }
            (Tab::Fence, Some(MapItem::FenceVertex { .. })) => part(&[("Remove this corner", "plan.remove-corner")]),
            (Tab::Fence, _) => {
                if self.doc.borrow().selection.fence.is_some() {
                    part(&[("Delete the selected zone", "plan.delete")]);
                }
                part(&[("Set return point here", "plan.return-here")]);
            }
            (Tab::Rally, Some(MapItem::Rally(i))) => {
                if !self.doc.borrow().selection.rally.contains(&i) {
                    self.change(|d| d.selection.rally = BTreeSet::from([i]));
                }
                part(&[("Delete rally point", "plan.delete")]);
            }
            (Tab::Rally, _) => part(&[("Add rally point here", "plan.rally-here")]),
            (Tab::Survey, Some(MapItem::SurveyVertex(_) | MapItem::MeasurePoint(_))) => part(&[("Remove this point", "plan.remove-corner"), ("Clear the drawing", "plan.delete")]),
            (Tab::Survey, _) => part(&[("Set home here", "plan.home-here"), ("Clear the drawing", "plan.delete")]),
        }
        match item {
            Some(MapItem::UserPoint(i)) if (i as usize) < self.places.borrow().len() => part(&[("Remove this mark", "plan.unmark")]),
            _ => part(&[("Mark this place…", "plan.mark-here"), ("Copy position", "plan.copy-position")]),
        }
        let pop = gtk::PopoverMenu::from_model(Some(&m));
        pop.set_has_arrow(false);
        pop.set_halign(gtk::Align::Start);
        pop.set_pointing_to(Some(&gdk::Rectangle::new(at.x as i32, at.y as i32, 1, 1)));
        pop.set_parent(&self.w.overlay);
        pop.connect_closed(|p| {
            // The chosen action still runs after "closed".
            let p = p.clone();
            glib::idle_add_local_once(move || if p.parent().is_some() { p.unparent() });
        });
        if let Some(old) = self.menu.replace(Some(pop.clone())) {
            old.popdown();
        }
        pop.popup();
    }
    fn insert_from_menu(self: &Rc<Self>, c: u16) {
        let place = self.menu_at.get();
        let at = match place {
            Some((_, Some(MapItem::MissionLeg(i)))) => self.item_of(i),
            Some((_, Some(MapItem::Waypoint(i)))) => self.item_of(i).map(|i| i + 1),
            _ => None,
        };
        if c == DO_JUMP {
            // Back to the start of the mission until the user says otherwise.
            let (at, first) = {
                let d = self.doc.borrow();
                let first = d.mission().iter().skip(1).position(|m| m.command == commands::NAV_WAYPOINT).map_or(1, |i| i + 1);
                (at.unwrap_or(d.insertion_index()), first)
            };
            if self.doc.borrow().mission().len() < 2 {
                return self.ctx.error("A jump needs an item to go to: add waypoints first");
            }
            return self.insert_jump(at, first);
        }
        let pos = place.map_or_else(|| from_map(self.map.center()), |p| p.0);
        self.insert(c, Some(pos), at);
    }
    fn jump_here(self: &Rc<Self>) {
        let Some((_, Some(MapItem::Waypoint(i)))) = self.menu_at.get() else { return };
        let Some(target) = self.item_of(i) else { return };
        let at = {
            let mut d = self.doc.borrow_mut();
            d.selection.mission.clear();
            d.insertion_index()
        };
        self.insert_jump(at, target);
    }
    fn remove_corner(self: &Rc<Self>) {
        let Some((_, Some(item))) = self.menu_at.get() else { return };
        match item {
            MapItem::FenceVertex { fence, vertex } => {
                let Some(z) = self.zone_of(fence) else { return };
                self.change(|d| d.edit("remove corner", None, |c, s| {
                    let f = Arc::make_mut(&mut c.fence);
                    let Some(FenceZone::Polygon { vertices, .. }) = f.get_mut(z) else { return };
                    if vertices.len() > 3 {
                        vertices.remove(vertex.min(vertices.len() - 1));
                    } else {
                        // Nothing with fewer than three corners is an area.
                        f.remove(z);
                        s.fence = None;
                    }
                }));
            }
            MapItem::SurveyVertex(i) | MapItem::MeasurePoint(i) => self.change(|d| d.edit("remove point", None, |c, _| {
                if i < c.shape.len() {
                    Arc::make_mut(&mut c.shape).remove(i);
                }
            })),
            _ => {}
        }
    }

    // Dialogs ----------------------------------------------------------------------------------------------------

    /// Asks for a line of text. `check` refuses bad input while it is typed.
    fn ask(self: &Rc<Self>, title: &str, body: &str, start: &str, buttons: &[(&str, &str)], check: fn(&str) -> Result<(), String>, done: impl Fn(&Rc<Self>, &str, &str) + 'static) {
        let d = adw::AlertDialog::new(Some(title), Some(body));
        d.add_response("cancel", "Cancel");
        for (id, label) in buttons {
            d.add_response(id, label);
        }
        let ids: Vec<String> = buttons.iter().map(|b| b.0.to_string()).collect();
        let e = gtk::Entry::builder().text(start).activates_default(true).css_classes(["plan-ask"]).build();
        let note = ui::wrapped("", &["danger"]);
        let b = ui::vbox(6);
        b.append(&e);
        b.append(&note);
        d.set_extra_child(Some(&b));
        if let Some(first) = ids.first() {
            d.set_default_response(Some(first));
            d.set_response_appearance(first, adw::ResponseAppearance::Suggested);
        }
        let verify = {
            let (d, ids, note) = (d.downgrade(), ids.clone(), note.clone());
            move |e: &gtk::Entry| {
                let r = check(&e.text());
                if let Some(d) = d.upgrade() {
                    ids.iter().for_each(|i| d.set_response_enabled(i, r.is_ok()));
                }
                let quiet = e.text().trim().is_empty();
                ui::set_text(&note, &r.err().filter(|_| !quiet).unwrap_or_default());
            }
        };
        verify(&e);
        e.connect_changed(verify);
        let w = Rc::downgrade(self);
        let entry = e.clone();
        d.connect_response(None, move |_, r| if let Some(p) = w.upgrade().filter(|_| r != "cancel" && r != "close") { done(&p, r, &entry.text()) });
        d.present(Some(&self.ctx.window));
        e.grab_focus();
    }
    pub fn goto_dialog(self: &Rc<Self>) {
        self.ask("Go to coordinates", "Decimal degrees, degrees minutes seconds, UTM or MGRS", "", &[("go", "Show"), ("add", "Add waypoint")], |t| crate::coords::parse(t).map(|_| ()), |p, r, t| {
            if let Ok(at) = crate::coords::parse(t) {
                p.map.fly_to(to_map(at), Some(p.map.zoom().max(15.0)));
                if r == "add" {
                    p.set_tab(Tab::Mission);
                    p.insert(commands::NAV_WAYPOINT, Some(at), None);
                }
            }
        });
    }
    fn mark_place(self: &Rc<Self>, at: LatLon) {
        let n = self.places.borrow().len() + 1;
        self.ask("Mark a place", "The mark stays on this map. It is not sent to the vehicle.", &format!("Place {n}"), &[("ok", "Mark")], |t| if t.trim().is_empty() { Err(String::new()) } else { Ok(()) }, move |p, _, t| {
            p.places.borrow_mut().push(Place { name: t.trim().into(), pos: at });
            p.save_places();
        });
    }
    fn download_dialog(self: &Rc<Self>) {
        let Some(source) = self.map.source() else { return self.ctx.error("Choose a map first") };
        if let typhon_map::PrefetchPolicy::Forbidden(why) = source.prefetch_policy() {
            let d = adw::AlertDialog::new(Some("This map cannot be downloaded"), Some(&format!("{}: {why}.\n\nAreas that you have looked at stay available offline for a while. For a planned download, choose a map server that allows it, for example your own.", source.name())));
            d.add_response("close", "Close");
            return d.present(Some(&self.ctx.window));
        }
        let low = (self.map.zoom().floor().max(1.0) as u8).min(*source.zooms().end());
        let high = *source.zooms().end();
        let d = adw::AlertDialog::new(Some("Download this area"), Some(&format!("Saves the visible part of {} for use without internet.", source.name())));
        let b = ui::vbox(8);
        let levels: Vec<u8> = (low..=high).collect();
        let texts: Vec<String> = levels.iter().map(|z| format!("{z}: {:.1} m per pixel", 156_543.0 * self.map.center().lat.to_radians().cos() / f64::from(*z).exp2())).collect();
        let level = gtk::DropDown::from_strings(&texts.iter().map(String::as_str).collect::<Vec<_>>());
        level.set_selected((3.min(levels.len() - 1)) as u32);
        b.append(&ui::label("Finest detail", &["dim"]));
        b.append(&level);
        d.set_extra_child(Some(&b));
        d.add_responses(&[("cancel", "Cancel"), ("go", "Download")]);
        d.set_response_appearance("go", adw::ResponseAppearance::Suggested);
        let (w, bounds) = (Rc::downgrade(self), self.map.visible_bounds());
        d.connect_response(Some("go"), move |_, _| {
            let Some(p) = w.upgrade() else { return };
            let to = levels.get(level.selected() as usize).copied().unwrap_or(low);
            let Some(cancel) = p.begin_transfer("Downloading map") else { return };
            let w = Rc::downgrade(&p);
            let r = p.map.prefetch(bounds, low..=to, move |x| {
                let Some(p) = w.upgrade() else { return };
                p.show_step(&transfer::Step { text: "Downloading map".into(), done: x.done, total: x.total });
                if x.finished {
                    p.end_transfer();
                    match (x.done < x.total, x.failed) {
                        (true, _) => p.ctx.toast("Map download cancelled. What was downloaded is kept."),
                        (_, 0) => p.ctx.toast(&format!("{} map tiles are ready for offline use", x.total)),
                        (_, f) => p.ctx.error(&format!("{f} of {} map tiles could not be downloaded. Try again to get the rest.", x.total)),
                    }
                }
            }, cancel);
            if let Err(e) = r {
                p.end_transfer();
                p.ctx.error(&e.to_string());
            }
        });
        d.present(Some(&self.ctx.window));
    }

    // Files ------------------------------------------------------------------------------------------------------

    pub fn new_plan(self: &Rc<Self>) {
        commit_pending();
        let clear = |p: &Rc<Self>| {
            p.drawing.set(None);
            p.change(|d| {
                d.edit("clear the plan", None, |c, _| {
                    let home = c.mission[0].clone();
                    c.mission = Arc::new(vec![home]);
                    (c.fence, c.rally, c.shape) = Default::default();
                });
                d.mark_saved();
            });
            p.file.take();
            p.sync();
        };
        let risky = { let d = self.doc.borrow(); d.unsaved() && !d.content().is_empty() };
        if !risky {
            return clear(self);
        }
        let w = Rc::downgrade(self);
        self.ctx.confirm("Start a new plan?", "The current plan has changes that are not in a file. Undo brings it back while Typhon runs.", "New plan", true, move |_| if let Some(p) = w.upgrade() { clear(&p) });
    }
    fn filters() -> (gio::ListStore, gtk::FileFilter) {
        let l = gio::ListStore::new::<gtk::FileFilter>();
        let f = gtk::FileFilter::new();
        f.set_name(Some("Plans and outlines"));
        for e in ["plan", "waypoints", "txt", "fen", "poly", "ral", "rally", "kml", "kmz", "geojson", "json"] {
            f.add_suffix(e);
        }
        l.append(&f);
        let all = gtk::FileFilter::new();
        all.set_name(Some("All files"));
        all.add_pattern("*");
        l.append(&all);
        (l, f)
    }
    pub fn open_dialog(self: &Rc<Self>, outline: bool) {
        commit_pending();
        let (filters, first) = Self::filters();
        let d = gtk::FileDialog::builder().title(if outline { "Show outlines" } else { "Open plan" }).filters(&filters).default_filter(&first).build();
        if let Some(dir) = self.file.borrow().as_ref().and_then(|f| f.parent()) {
            d.set_initial_folder(Some(&gio::File::for_path(dir)));
        }
        let w = Rc::downgrade(self);
        d.open(Some(&self.ctx.window), gio::Cancellable::NONE, move |r| {
            if let (Some(p), Some(path)) = (w.upgrade(), r.ok().and_then(|f| f.path())) {
                p.open_path(&path, outline);
            }
        });
    }
    /// Opens a file of any supported kind. `outline`: only show its shapes on the map.
    pub fn open_path(self: &Rc<Self>, path: &Path, outline: bool) {
        commit_pending();
        let (w, path) = (Rc::downgrade(self), path.to_path_buf());
        let from = path.clone();
        self.ctx.run(move || files::load(&from).map_err(|e| e.to_string()), move |c, r| {
            let Some(p) = w.upgrade() else { return };
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            match r {
                Err(e) => c.error(&format!("{name} was not opened: {e}")),
                Ok(Loaded::Params(_)) => c.error(&format!("{name} is a parameter file. Open it on the Params page.")),
                Ok(Loaded::Plan(plan)) => {
                    let whole = !plan.mission.is_empty() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("plan"));
                    match store::parts(plan, whole) {
                        Ok(parts) => p.take_file(path.clone(), name, parts),
                        Err(e) => c.error(&format!("{name} was not opened: {e}")),
                    }
                }
                Ok(Loaded::Polygon(l)) => p.offer_shapes(&name, vec![Shape { name: None, geometry: Geometry::Polygon { outer: l, holes: vec![] } }]),
                Ok(Loaded::Shapes(s)) if s.is_empty() => c.error(&format!("{name} holds no shapes")),
                Ok(Loaded::Shapes(s)) if outline => p.show_outlines(s),
                Ok(Loaded::Shapes(s)) => p.offer_shapes(&name, s),
            }
        });
    }
    fn take_file(self: &Rc<Self>, path: PathBuf, name: String, parts: Parts) {
        let kinds: Vec<PlanKind> = [(PlanKind::Mission, parts.mission.is_some()), (PlanKind::Fence, parts.fence.is_some()), (PlanKind::Rally, parts.rally.is_some())].iter().filter(|k| k.1).map(|k| k.0).collect();
        if kinds.is_empty() {
            return self.ctx.error(&format!("{name} is empty"));
        }
        let risky = { let d = self.doc.borrow(); d.unsaved() && kinds.iter().any(|k| !d.content().items(*k).is_empty()) };
        let parts = RefCell::new(Some(parts));
        let k2 = kinds.clone();
        let take = move |p: &Rc<Self>| {
            let Some(x) = parts.take() else { return };
            p.drawing.set(None);
            let warnings = x.warnings;
            p.change(|d| {
                let was_empty = d.content().is_empty();
                d.replace("open file", x.mission, x.fence, x.rally);
                if let Some(s) = x.shapes.into_iter().next() {
                    d.edit("open file", None, |c, _| c.shape = Arc::new(s));
                }
                if was_empty || k2.len() == 3 {
                    d.mark_saved();
                }
            });
            *p.file.borrow_mut() = Some(path.clone());
            let tab = if k2.contains(&PlanKind::Mission) { Tab::Mission } else if k2.contains(&PlanKind::Fence) { Tab::Fence } else { Tab::Rally };
            p.set_tab(tab);
            p.set_mode(Mode::Select);
            p.fit();
            if warnings.is_empty() {
                p.ctx.toast(&format!("Opened {name}"));
            } else {
                p.tell(&format!("{name} was opened with remarks"), &warnings);
            }
        };
        if !risky {
            return take(self);
        }
        let w = Rc::downgrade(self);
        self.ctx.confirm("Replace the current plan?", &format!("The {} here has changes that are not in a file. Undo brings them back while Typhon runs.", names(&kinds)), "Open", true, move |_| if let Some(p) = w.upgrade() { take(&p) });
    }
    fn show_outlines(self: &Rc<Self>, s: Vec<Shape>) {
        let points = s.iter().flat_map(points_of).map(to_map).collect::<Vec<_>>();
        self.imported.borrow_mut().extend(s);
        self.sync();
        if let Some(b) = Bounds::from_points(points) {
            self.map.fit_bounds(b, 60.0, 18.0);
        }
    }
    /// Asks what the shapes of a file are for.
    fn offer_shapes(self: &Rc<Self>, name: &str, shapes: Vec<Shape>) {
        let areas = shapes.iter().filter(|s| matches!(s.geometry, Geometry::Polygon { .. })).count();
        let lines = shapes.iter().filter(|s| matches!(s.geometry, Geometry::Line(_))).count();
        let points = shapes.len() - areas - lines;
        let count = |n: usize, t: &str| match n { 0 => None, 1 => Some(format!("1 {t}")), n => Some(format!("{n} {t}s")) };
        let what: Vec<String> = [count(areas, "area"), count(lines, "line"), count(points, "point")].into_iter().flatten().collect();
        let d = adw::AlertDialog::new(Some(&format!("Use {name} as")), Some(&format!("The file holds {}.", what.join(", "))));
        d.set_prefer_wide_layout(false);
        d.add_response("cancel", "Cancel");
        d.add_response("show", "Outlines on the map only");
        if lines + points > 0 {
            d.add_response("waypoints", "Waypoints");
        }
        if areas > 0 {
            d.add_response("out", "Fence: keep out");
            d.add_response("in", "Fence: stay inside");
        }
        if areas + lines > 0 {
            d.add_response("survey", if areas > 0 { "Survey area" } else { "Survey corridor" });
        }
        let w = Rc::downgrade(self);
        let shapes = RefCell::new(Some(shapes));
        d.connect_response(None, move |_, r| if let (Some(p), Some(s)) = (w.upgrade(), shapes.take()) { p.use_shapes(r, s) });
        d.present(Some(&self.ctx.window));
    }
    pub fn use_shapes(self: &Rc<Self>, how: &str, shapes: Vec<Shape>) {
        let all: Vec<LatLon> = shapes.iter().flat_map(points_of).collect();
        match how {
            "show" => return self.show_outlines(shapes),
            "survey" => {
                let area = shapes.iter().find_map(|s| match &s.geometry { Geometry::Polygon { outer, .. } => Some(outer.clone()), _ => None });
                let line = shapes.iter().find_map(|s| match &s.geometry { Geometry::Line(l) => Some(l.iter().map(|p| p.position).collect()), _ => None });
                let (pattern, shape) = match (area, line) {
                    (Some(a), _) => (crate::pattern::Pattern::Area, a),
                    (_, Some(l)) => (crate::pattern::Pattern::Corridor, l),
                    _ => return,
                };
                self.change(|d| d.edit("import survey outline", None, |c, _| (c.shape, c.survey.pattern) = (Arc::new(shape), pattern)));
                self.set_tab(Tab::Survey);
                self.set_mode(Mode::Select);
            }
            "in" | "out" => {
                self.change(|d| d.edit("import fence", None, |c, s| {
                    let f = Arc::make_mut(&mut c.fence);
                    for x in shapes {
                        if let Geometry::Polygon { outer, holes } = x.geometry {
                            f.push(FenceZone::Polygon { inclusion: how == "in", vertices: outer });
                            if how == "in" {
                                f.extend(holes.into_iter().map(|h| FenceZone::Polygon { inclusion: false, vertices: h }));
                            }
                        }
                    }
                    s.fence = f.len().checked_sub(1);
                }));
                self.set_tab(Tab::Fence);
            }
            "waypoints" => {
                let def = self.defaults();
                let items: Vec<MissionItem> = shapes.iter().filter(|s| !matches!(s.geometry, Geometry::Polygon { .. })).flat_map(points_of).map(|p| model::new_item(commands::NAV_WAYPOINT, Some(p), def)).collect();
                if !items.is_empty() {
                    self.change(|d| { let at = d.insertion_index(); d.insert_mission("import waypoints", at, items); });
                    self.set_tab(Tab::Mission);
                    self.set_mode(Mode::Select);
                }
            }
            _ => return,
        }
        if let Some(b) = Bounds::from_points(all.into_iter().map(to_map)) {
            self.map.fit_bounds(b, 60.0, 18.0);
        }
    }
    pub fn save_dialog(self: &Rc<Self>, ask: bool) {
        commit_pending();
        let known = self.file.borrow().clone();
        // Saving back into a format that holds only a part, or that cannot be opened as a plan, needs a decision.
        if let Some(f) = known.as_ref().filter(|f| !ask && f.extension().is_some_and(|e| e.eq_ignore_ascii_case("plan"))) {
            return self.save_path(f);
        }
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        for (ext, what) in store::EXTENSIONS {
            let f = gtk::FileFilter::new();
            f.set_name(Some(&format!("{what} (.{ext})")));
            f.add_suffix(ext);
            filters.append(&f);
        }
        let start = known.as_ref().and_then(|f| f.file_name()).map_or("mission.plan".into(), |n| n.to_string_lossy().into_owned());
        let d = gtk::FileDialog::builder().title("Save plan").initial_name(start).filters(&filters).build();
        if let Some(dir) = known.as_ref().and_then(|f| f.parent()) {
            d.set_initial_folder(Some(&gio::File::for_path(dir)));
        }
        let w = Rc::downgrade(self);
        d.save(Some(&self.ctx.window), gio::Cancellable::NONE, move |r| {
            if let (Some(p), Some(path)) = (w.upgrade(), r.ok().and_then(|f| f.path())) {
                p.save_path(&path);
            }
        });
    }
    /// Saves in the format of the extension.
    pub fn save_path(self: &Rc<Self>, path: &Path) {
        commit_pending();
        let (plan, shape, revision) = {
            let d = self.doc.borrow();
            (store::to_plan(d.content(), self.vehicle(), self.prefs.borrow().speed), d.content().shape.clone(), d.revision())
        };
        let (path, kind, w) = (path.to_path_buf(), self.tab.get().kind(), Rc::downgrade(self));
        self.ctx.run(move || store::save(&path, &plan, &shape, kind), move |c, r| {
            let Some(p) = w.upgrade() else { return };
            match r {
                Ok((path, left_out)) => {
                    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    let ext = path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
                    // Only a file that brings the whole plan back counts as saved.
                    let complete = left_out.is_none() && !matches!(ext.as_str(), "kml" | "gpx");
                    if complete && p.doc.borrow().revision() == revision {
                        p.doc.borrow_mut().mark_saved();
                        p.autosave.clear();
                    }
                    if complete {
                        *p.file.borrow_mut() = Some(path);
                    }
                    c.toast(&match left_out { Some(l) => format!("Saved {name}: {l}"), None => format!("Saved {name}") });
                    p.sync();
                }
                Err(e) => c.error(&format!("Not saved: {e}")),
            }
        });
    }

    /// A plan left behind by a crash.
    pub fn offer_recovery(self: &Rc<Self>) {
        let (a, w) = (self.autosave.clone(), Rc::downgrade(self));
        self.ctx.run(move || a.find(), move |_, r| if let (Some(p), Some(r)) = (w.upgrade(), r) { p.show_recovery(r) });
    }
    fn show_recovery(self: &Rc<Self>, r: Recovered) {
        let when = glib::DateTime::from_unix_local(r.time as i64).ok().and_then(|t| t.format("%-d %B, %H:%M").ok()).map_or(String::new(), |t| format!(" from {t}"));
        let c = &r.content;
        let mut what = vec![];
        for (n, t) in [(c.mission.len() - 1, "mission item"), (c.fence.len(), "fence zone"), (c.rally.len(), "rally point"), (c.shape.len(), "survey point")] {
            if n > 0 {
                what.push(format!("{n} {t}{}", if n == 1 { "" } else { "s" }));
            }
        }
        let b = ui::hbox(8);
        b.add_css_class("plan-notice");
        let l = ui::label(&format!("Unsaved plan{when}: {}", what.join(", ")), &[]);
        l.set_hexpand(true);
        l.set_ellipsize(gtk::pango::EllipsizeMode::End);
        b.append(&l);
        let r = Rc::new(r);
        let (w, bar, r2) = (Rc::downgrade(self), b.clone(), r.clone());
        b.append(&ui::button("Restore", &["suggested-action"], move |_| {
            let Some(p) = w.upgrade() else { return };
            p.change(|d| d.edit("restore the plan", None, |c, _| *c = r2.content.clone()));
            *p.file.borrow_mut() = r2.file.clone();
            p.fit();
            p.sync();
            // Our own automatic copy takes over from here.
            let _ = p.autosave.write(&r2.content, r2.file.as_deref());
            r2.discard();
            p.w.notices.remove(&bar);
        }));
        let (w, bar) = (Rc::downgrade(self), b.clone());
        b.append(&ui::button("Discard", &[], move |_| if let Some(p) = w.upgrade() {
            r.discard();
            p.w.notices.remove(&bar);
        }));
        self.w.notices.append(&b);
    }

    fn tell(self: &Rc<Self>, title: &str, lines: &[String]) {
        let mut t: Vec<String> = lines.iter().take(12).cloned().collect();
        if lines.len() > 12 {
            t.push(format!("and {} more", lines.len() - 12));
        }
        let d = adw::AlertDialog::new(Some(title), Some(&t.join("\n")));
        d.add_response("close", "Close");
        d.present(Some(&self.ctx.window));
    }

    // Vehicle ----------------------------------------------------------------------------------------------------

    /// Shows the progress bar. `None` when something else is running.
    fn begin_transfer(self: &Rc<Self>, text: &str) -> Option<Arc<AtomicBool>> {
        if self.transfer.borrow().is_some() {
            self.ctx.error("Wait for the running transfer, or cancel it");
            return None;
        }
        let c = Arc::new(AtomicBool::new(false));
        *self.transfer.borrow_mut() = Some(c.clone());
        self.show_step(&transfer::Step { text: text.into(), done: 0, total: 0 });
        self.w.idle.set_visible(false);
        self.w.transfer.set_visible(true);
        Some(c)
    }
    fn show_step(&self, s: &transfer::Step) {
        let t = if s.total > 0 { format!("{} {}/{}", s.text, s.done, s.total) } else { format!("{}…", s.text) };
        ui::set_text(&self.w.transfer_text, &t);
        self.w.transfer_bar.set_fraction(if s.total > 0 { s.done as f64 / s.total as f64 } else { 0.0 });
    }
    fn end_transfer(self: &Rc<Self>) {
        self.transfer.take();
        self.w.idle.set_visible(true);
        self.w.transfer.set_visible(false);
        self.sync();
    }
    pub fn cancel_transfer(&self) {
        if let Some(c) = &*self.transfer.borrow() {
            c.store(true, Ordering::Relaxed);
        }
    }
    pub fn transferring(&self) -> bool {
        self.transfer.borrow().is_some()
    }

    pub fn read(self: &Rc<Self>, kinds: &[PlanKind]) {
        commit_pending();
        self.finish_zone();
        if self.ctx.vehicle().is_none() {
            return self.ctx.error("No vehicle connected");
        }
        // Work that exists only here.
        let lost: Vec<PlanKind> = { let d = self.doc.borrow(); kinds.iter().copied().filter(|k| d.unsaved() && !d.content().items(*k).is_empty() && d.matches_vehicle(*k) != Some(true)).collect() };
        let kinds = kinds.to_vec();
        if lost.is_empty() {
            return self.start_read(kinds);
        }
        let w = Rc::downgrade(self);
        self.ctx.confirm("Replace unsaved work?", &format!("The {} here has changes that are neither in a file nor on the vehicle. Undo brings them back while Typhon runs.", names(&lost)), "Read anyway", true, move |_| if let Some(p) = w.upgrade() { p.start_read(kinds) });
    }
    fn start_read(self: &Rc<Self>, kinds: Vec<PlanKind>) {
        let Some(v) = self.ctx.vehicle() else { return };
        let Some(cancel) = self.begin_transfer("Reading") else { return };
        let (w, w2, id) = (Rc::downgrade(self), Rc::downgrade(self), v.id);
        type Read = Vec<(PlanKind, Vec<MissionItem>)>;
        self.ctx.run_progress(move |step| {
            let mut out: Read = vec![];
            for k in kinds {
                out.push((k, transfer::read(&v, k, &cancel, step)?));
            }
            Ok::<Read, String>(out)
        }, move |_, s| if let Some(p) = w2.upgrade() { p.show_step(&s) }, move |c, r| {
            let Some(p) = w.upgrade() else { return };
            match r {
                Err(e) => c.error(&e),
                Ok(l) => {
                    let mut text = vec![];
                    let (mut mission, mut fence, mut rally) = (None, None, None);
                    for (k, items) in &l {
                        text.push(format!("{} {}", items.len().saturating_sub(usize::from(*k == PlanKind::Mission)), match k { PlanKind::Mission => "mission items", PlanKind::Fence => "fence points", PlanKind::Rally => "rally points" }));
                        match k {
                            PlanKind::Mission => mission = Some(items.clone()),
                            PlanKind::Rally => rally = Some(items.clone()),
                            PlanKind::Fence => match typhon_plan::fence::from_items(items) {
                                Ok(f) => fence = Some(f),
                                Err(e) => { p.end_transfer(); return c.error(&format!("The vehicle's fence is damaged: {e}")); }
                            },
                        }
                    }
                    let first = p.doc.borrow().content().is_empty();
                    p.change(|d| {
                        d.replace("read from vehicle", mission, fence, rally);
                        if p.ctx.vehicle().is_some_and(|v| v.id == id) {
                            for (k, items) in l {
                                d.set_on_vehicle(k, Some(items));
                            }
                        }
                    });
                    if first {
                        p.fit();
                    }
                    if p.tab.get() != Tab::Survey {
                        p.set_mode(Mode::Select);
                    }
                    c.toast(&format!("Read {}", text.join(", ")));
                }
            }
            p.end_transfer();
        });
    }

    /// Checks, asks where something is risky, writes, reads back and compares.
    pub fn write(self: &Rc<Self>, kinds: &[PlanKind]) {
        commit_pending();
        self.finish_zone();
        if self.ctx.vehicle().is_none() {
            return self.ctx.error("No vehicle connected");
        }
        if self.transferring() {
            return self.ctx.error("Wait for the running transfer, or cancel it");
        }
        // Checked now: the last report may be older than the last edit.
        let (input, kinds, w) = (self.analysis_input(), kinds.to_vec(), Rc::downgrade(self));
        self.ctx.run(move || analysis::run(&input), move |c, report| {
            let Some(p) = w.upgrade() else { return };
            let Some(s) = c.state() else { return c.error("The vehicle is gone") };
            let items: Vec<(PlanKind, Vec<MissionItem>)> = { let d = p.doc.borrow(); kinds.iter().map(|k| (*k, d.content().items(*k))).collect() };
            let mut why = vec![];
            let errors: Vec<String> = kinds.iter().flat_map(|k| report.errors(*k).map(|i| match i.item {
                Some(n) if *k == PlanKind::Mission => format!("• Item {n}: {}", i.message),
                _ => format!("• {}: {}", kind_name(*k), i.message),
            }).collect::<Vec<_>>()).collect();
            if !errors.is_empty() {
                let more = errors.len().saturating_sub(6);
                why.push(format!("The checks found errors:\n{}{}", errors[..errors.len().min(6)].join("\n"), if more > 0 { format!("\n• and {more} more") } else { String::new() }));
            }
            if s.armed {
                why.push(format!("The vehicle is armed{}. Changing its plan now can change where it goes at once.", if s.mode.is_empty() { String::new() } else { format!(" and in {}", s.mode) }));
            }
            let gone: Vec<PlanKind> = items.iter().filter(|i| i.1.is_empty()).map(|i| i.0).collect();
            // Writing everything commonly includes something that was never used.
            if !gone.is_empty() && (kinds.len() == 1 || gone.iter().any(|k| p.doc.borrow().matches_vehicle(*k) == Some(false))) {
                why.push(format!("There is nothing here to write for: {}. This erases it on the vehicle.", names(&gone)));
            }
            if why.is_empty() {
                return p.start_write(items);
            }
            let w = Rc::downgrade(&p);
            let title = if errors.is_empty() { "Write to the vehicle?" } else { "The plan has errors" };
            c.confirm(title, &why.join("\n\n"), "Write anyway", true, move |_| if let Some(p) = w.upgrade() { p.start_write(items) });
        });
    }
    fn start_write(self: &Rc<Self>, items: Vec<(PlanKind, Vec<MissionItem>)>) {
        let Some(v) = self.ctx.vehicle() else { return self.ctx.error("No vehicle connected") };
        let Some(cancel) = self.begin_transfer("Writing") else { return };
        let (w, w2, class, id) = (Rc::downgrade(self), Rc::downgrade(self), self.vehicle(), v.id);
        self.ctx.run_progress(move |step| {
            let mut out: Vec<(PlanKind, Vec<MissionItem>, Result<Written, String>)> = vec![];
            for (k, l) in items {
                let r = transfer::write(&v, k, &l, class, &cancel, step);
                let failed = r.is_err();
                out.push((k, l, r));
                if failed {
                    break;
                }
            }
            out
        }, move |_, s| if let Some(p) = w2.upgrade() { p.show_step(&s) }, move |c, l| {
            let Some(p) = w.upgrade() else { return };
            let same = p.ctx.vehicle().is_some_and(|v| v.id == id);
            let (mut good, mut remarks) = (vec![], vec![]);
            for (k, items, r) in l {
                let n = items.len().saturating_sub(usize::from(k == PlanKind::Mission));
                let there = match r {
                    Ok(Written::Verified) => {
                        good.push(if items.is_empty() { format!("{} erased", kind_name(k)) } else { format!("{} ({n})", kind_name(k)) });
                        Some(items)
                    }
                    Ok(Written::Differs(d)) => {
                        remarks.extend(d.into_iter().map(|d| format!("{} {}: {}", if k == PlanKind::Mission { "Item" } else { kind_name(k) }, d.item, d.what)));
                        None
                    }
                    Ok(Written::Unverified(e)) => {
                        c.error(&format!("The vehicle accepted the {}, but reading it back failed: {e}", kind_name(k)));
                        None
                    }
                    Err(e) => {
                        c.error(&e);
                        None
                    }
                };
                if same {
                    p.doc.borrow_mut().set_on_vehicle(k, there);
                }
            }
            if !good.is_empty() {
                c.toast(&format!("Written and checked: {}", good.join(", ")));
            }
            if !remarks.is_empty() {
                p.tell("The vehicle stored something else than was sent", &remarks);
            }
            p.end_transfer();
        });
    }
}

fn points_of(s: &Shape) -> Vec<LatLon> {
    match &s.geometry {
        Geometry::Polygon { outer, .. } => outer.clone(),
        Geometry::Line(l) => l.iter().map(|p| p.position).collect(),
        Geometry::Point(p) => vec![p.position],
    }
}
