//! Parameter forms. Edits are collected in a `Form` and written together; a `View` is one built section.
use crate::logic::{nice_step, stepped};
use crate::model::{same, Model};
use gtk4 as gtk;
use gtk::{glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use typhon_core::{params::format_value, VehicleState};
use typhon_firmware::pdef::ParamMeta;
use typhon_ui::{ui, Ctx};

/// Edits waiting to be written, and the bar that shows them.
pub struct Form {
    pub m: Rc<Model>, pub staged: RefCell<BTreeMap<String, f32>>, bad: RefCell<BTreeSet<String>>, busy: Cell<bool>,
    pub bar: gtk::Revealer, count: gtk::Label, list: gtk::Label, write: gtk::Button, changed: RefCell<Vec<Rc<dyn Fn()>>>, careful: bool,
}
impl Form {
    /// `careful`: ask before gains change by more than half (tuning in flight).
    pub fn new(m: &Rc<Model>, careful: bool) -> Rc<Self> {
        let count = ui::label("", &[]); count.set_hexpand(true); let list = ui::label("", &["numeric"]); list.set_selectable(true);
        let see = gtk::MenuButton::builder().label("Show").valign(gtk::Align::Center).build(); let sc = gtk::ScrolledWindow::builder().child(&list).propagate_natural_height(true).propagate_natural_width(true).max_content_height(320).build(); see.set_popover(Some(&gtk::Popover::builder().child(&sc).build()));
        let b = ui::hbox(8); b.add_css_class("staged-bar"); let write = gtk::Button::with_label("Write to vehicle"); write.add_css_class("suggested-action"); write.set_widget_name("apply"); let rev = gtk::Button::with_label("Revert"); rev.set_widget_name("revert");
        for w in [count.upcast_ref::<gtk::Widget>(), see.upcast_ref(), rev.upcast_ref(), write.upcast_ref()] { b.append(w); }
        let bar = gtk::Revealer::builder().child(&b).transition_type(gtk::RevealerTransitionType::SlideUp).transition_duration(120).build();
        let f = Rc::new(Self { m: m.clone(), staged: Default::default(), bad: Default::default(), busy: Cell::new(false), bar, count, list, write: write.clone(), changed: Default::default(), careful });
        let w = Rc::downgrade(&f); write.connect_clicked(move |_| if let Some(f) = w.upgrade() { f.apply(); }); let w = Rc::downgrade(&f); rev.connect_clicked(move |_| if let Some(f) = w.upgrade() { f.revert(); });
        f
    }
    pub fn on_change(&self, f: impl Fn() + 'static) { self.changed.borrow_mut().push(Rc::new(f)); }
    /// Value the user sees: the edit if there is one, otherwise the vehicle's.
    pub fn value(&self, name: &str) -> Option<f32> { self.staged.borrow().get(name).copied().or_else(|| self.m.get(name)) }
    pub fn is_staged(&self, name: &str) -> bool { self.staged.borrow().contains_key(name) }
    pub fn stage(&self, name: &str, v: f32) {
        if !v.is_finite() || !self.m.has(name) { return; } self.bad.borrow_mut().remove(name);
        if self.m.get(name).is_some_and(|c| same(c, v)) { self.staged.borrow_mut().remove(name); } else { self.staged.borrow_mut().insert(name.into(), v); } self.refresh();
    }
    pub fn stage_all(&self, v: impl IntoIterator<Item = (String, f32)>) { for (n, x) in v { if x.is_finite() && self.m.has(&n) { if self.m.get(&n).is_some_and(|c| same(c, x)) { self.staged.borrow_mut().remove(&n); } else { self.staged.borrow_mut().insert(n, x); } } } self.refresh(); }
    pub fn revert(&self) { self.staged.borrow_mut().clear(); self.bad.borrow_mut().clear(); self.refresh(); }
    fn set_bad(&self, name: &str) { self.staged.borrow_mut().remove(name); self.bad.borrow_mut().insert(name.into()); self.refresh(); }
    /// Drop edits that the vehicle already has, or that no longer exist, and redraw.
    pub fn refresh(&self) {
        self.staged.borrow_mut().retain(|n, v| self.m.get(n).is_some_and(|c| !same(c, *v)));
        let (s, bad) = (self.staged.borrow(), self.bad.borrow()); let n = s.len(); self.bar.set_reveal_child(n > 0 || !bad.is_empty()); self.write.set_sensitive(n > 0 && bad.is_empty() && !self.busy.get());
        let t = if self.busy.get() { "Writing…".into() } else if !bad.is_empty() { format!("Not a number: {}", bad.iter().cloned().collect::<Vec<_>>().join(", ")) } else { format!("{n} change{} not written yet", if n == 1 { "" } else { "s" }) }; ui::set_text(&self.count, &t);
        ui::set_text(&self.list, &s.iter().map(|(k, v)| format!("{k}   {} → {}", self.m.get(k).map_or("–".into(), format_value), format_value(*v))).collect::<Vec<_>>().join("\n")); drop((s, bad));
        let l = self.changed.borrow().clone(); for f in l { f(); }
    }
    pub fn apply(self: &Rc<Self>) {
        if self.busy.get() || !self.bad.borrow().is_empty() || self.staged.borrow().is_empty() { return; } let c = self.m.ctx(); let f = self.clone();
        let big: Vec<String> = if !self.careful { vec![] } else { self.staged.borrow().iter().filter(|(n, _)| is_gain(n)).filter_map(|(n, v)| { let o = self.m.get(n)?; crate::logic::big_change(o, *v).then(|| format!("{n}: {} → {}", format_value(o), format_value(*v))) }).collect() };
        if !big.is_empty() { let more = big.len().saturating_sub(12); return c.confirm("Large change", &format!("These change by more than half, which can make the vehicle oscillate or crash:\n\n{}{}\n\nSmall steps are safer.", big.iter().take(12).cloned().collect::<Vec<_>>().join("\n"), if more > 0 { format!("\nand {more} more") } else { String::new() }), "Write anyway", true, move |_| f.send()); }
        if !self.careful && self.m.armed() { return c.confirm("The vehicle is armed", "Changing the setup of a running vehicle can make it behave differently at once.", "Write anyway", true, move |_| f.send()); }
        self.send();
    }
    fn send(self: &Rc<Self>) {
        let items: Vec<(String, f32)> = self.staged.borrow().iter().map(|(n, v)| (n.clone(), *v)).collect(); if items.is_empty() { return; } self.busy.set(true); self.refresh(); let f = self.clone();
        self.m.write(items, move |c, r| {
            f.busy.set(false); let bad: Vec<_> = r.iter().filter_map(|(n, _, x)| x.as_ref().err().map(|e| (n.clone(), e.clone()))).collect(); let good = r.len() - bad.len();
            f.refresh(); if bad.is_empty() { c.toast(&format!("{good} setting{} written and checked", if good == 1 { "" } else { "s" })); } else { c.error(&format!("{} of {} not written: {}", bad.len(), r.len(), bad.iter().take(3).map(|b| b.1.as_str()).collect::<Vec<_>>().join("; "))); }
        });
        // `write` gives up at once without a vehicle.
        if self.m.ctx().vehicle().is_none() { self.busy.set(false); self.refresh(); }
    }
}
fn is_gain(n: &str) -> bool { crate::logic::is_tuning(n) || n.starts_with("PILOT_") }

type StateFn = Rc<dyn Fn(&Rc<Ctx>, Option<&VehicleState>)>;
/// A built section. Closures given to `on_sync` and `on_state` must not hold the view itself.
pub struct View { pub f: Rc<Form>, pub m: Rc<Model>, pub root: gtk::Box, sync: RefCell<Vec<Rc<dyn Fn()>>>, state: RefCell<Vec<StateFn>>, pub compact: bool }
impl View {
    pub fn new(f: &Rc<Form>, compact: bool) -> Rc<Self> { Rc::new(Self { f: f.clone(), m: f.m.clone(), root: ui::vbox(if compact { 8 } else { 12 }), sync: Default::default(), state: Default::default(), compact }) }
    /// Called now and whenever a parameter or an edit changes.
    pub fn on_sync(&self, f: impl Fn() + 'static) { f(); self.sync.borrow_mut().push(Rc::new(f)); }
    /// Called with telemetry while the section is on screen.
    pub fn on_state(&self, f: impl Fn(&Rc<Ctx>, Option<&VehicleState>) + 'static) { self.state.borrow_mut().push(Rc::new(f)); }
    pub fn run_sync(&self) { let l = self.sync.borrow().clone(); for f in l { f(); } }
    pub fn run_state(&self, c: &Rc<Ctx>, s: Option<&VehicleState>) { let l = self.state.borrow().clone(); for f in l { f(c, s); } }

    /// A titled group of rows.
    pub fn card(&self, title: &str, text: &str) -> gtk::Box {
        let b = ui::vbox(0); b.add_css_class("setup-card"); if !title.is_empty() || !text.is_empty() { let h = ui::vbox(2); h.add_css_class("card-head"); if !title.is_empty() { h.append(&ui::label(title, &["heading"])); }
            if !text.is_empty() { h.append(&ui::wrapped(text, &["dim"])); } b.append(&h); } self.root.append(&b); b
    }
    pub fn note(&self, text: &str, level: &str) -> gtk::Label { let l = ui::wrapped(text, &["note"]); if !level.is_empty() { l.add_css_class(level); } self.root.append(&l); l }

    /// Row for the first of `names` that the vehicle has; false when it has none. Empty `title` or `help` come from the documentation.
    pub fn row(&self, to: &gtk::Box, names: &[&str], title: &str, help: &str) -> bool {
        let Some(name) = self.m.pick(names) else { return false }; let meta = self.m.meta(name); let title = if !title.is_empty() { title.to_string() } else { meta.as_ref().map(|d| d.display_name.clone()).filter(|t| !t.is_empty()).unwrap_or_else(|| name.into()) };
        let doc = meta.as_ref().map(|d| d.description.clone()).unwrap_or_default(); let help = if !help.is_empty() { help.to_string() } else { first_sentence(&doc) };
        let r = ui::hbox(12); r.add_css_class("form-row"); let left = ui::vbox(0); left.set_hexpand(true); left.set_valign(gtk::Align::Center);
        let units = meta.as_ref().and_then(|d| d.units.clone()).unwrap_or_default(); let range = meta.as_ref().and_then(|d| d.range).map(|(a, b)| format!("{}–{}", trim(a), trim(b))).unwrap_or_default();
        let sub = [name, if meta.as_ref().is_some_and(|d| d.reboot_required) { "needs a restart" } else { "" }].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" · ");
        let tl = ui::wrapped(&title, &[]); left.append(&tl); if !self.compact && !help.is_empty() && help != title { left.append(&ui::wrapped(&help, &["dim", "caption"])); } let sl = ui::label(&sub, &["param-name"]); sl.set_ellipsize(gtk::pango::EllipsizeMode::End); left.append(&sl);
        let tip = format!("{name}\n{doc}{}{}{}", if range.is_empty() { String::new() } else { format!("\nUsual range {range} {units}") }, self.m.param(name).and_then(|p| p.default).map(|d| format!("\nDefault {}", format_value(d))).unwrap_or_default(), if self.compact && !help.is_empty() && !doc.contains(&help) { format!("\n{help}") } else { String::new() }); left.set_tooltip_text(Some(tip.trim()));
        r.append(&left); let c = self.control(name, meta.as_ref()); c.set_valign(gtk::Align::Center); if c.is::<gtk::Switch>() { c.set_halign(gtk::Align::End); } else if self.compact { c.set_width_request(172); } else { c.set_width_request(250); } r.append(&c); to.append(&r);
        let (f, w, n) = (self.f.clone(), r.downgrade(), name.to_string()); self.on_sync(move || if let Some(r) = w.upgrade() { mark(&r, f.is_staged(&n)); }); true
    }
    /// Rows for every parameter with one of these prefixes that is not in `skip`.
    pub fn rows_with(&self, to: &gtk::Box, prefixes: &[&str], skip: &[&str]) -> usize {
        let names: Vec<String> = self.m.params.borrow().keys().filter(|n| prefixes.iter().any(|p| n.starts_with(p)) && !skip.contains(&n.as_str())).cloned().collect(); let mut k = 0;
        for n in &names { if self.m.meta(n).is_some_and(|d| d.read_only) { continue; }
            if self.row(to, &[n], "", "") { k += 1; } } k
    }
    /// The editor that suits the parameter.
    pub fn control(&self, name: &str, meta: Option<&ParamMeta>) -> gtk::Widget {
        let w = match meta {
            Some(d) if !d.bitmask.is_empty() => self.bits(name, &d.bitmask),
            Some(d) if is_switch(d) => self.switch(name),
            Some(d) if is_choice(d) => self.choice(name, d.values.iter().map(|(v, t)| (*v as f32, t.clone())).collect()),
            _ => self.number(name, meta),
        }; w.set_widget_name(&format!("param:{name}")); w
    }
    pub fn switch(&self, name: &str) -> gtk::Widget {
        let s = gtk::Switch::builder().halign(gtk::Align::End).valign(gtk::Align::Center).build(); s.update_property(&[gtk::accessible::Property::Label(name)]); let quiet = Rc::new(Cell::new(false));
        { let (f, n, q) = (self.f.clone(), name.to_string(), quiet.clone()); s.connect_active_notify(move |s| if !q.get() { f.stage(&n, s.is_active() as u8 as f32); }); }
        let (f, n, w) = (self.f.clone(), name.to_string(), s.downgrade()); self.on_sync(move || if let Some(s) = w.upgrade() { let on = f.value(&n).is_some_and(|v| v != 0.0); if s.is_active() != on { quiet.set(true); s.set_active(on); quiet.set(false); } }); s.upcast()
    }
    pub fn choice(&self, name: &str, values: Vec<(f32, String)>) -> gtk::Widget {
        let d = dropdown(&values.iter().map(|(v, t)| label_of(*v, t)).collect::<Vec<_>>()); d.update_property(&[gtk::accessible::Property::Label(name)]); let list = d.model().and_downcast::<gtk::StringList>().expect("string list"); let vals = Rc::new(RefCell::new(values.iter().map(|v| v.0).collect::<Vec<_>>())); let quiet = Rc::new(Cell::new(false));
        { let (f, n, q, vals) = (self.f.clone(), name.to_string(), quiet.clone(), vals.clone()); d.connect_selected_notify(move |d| if !q.get() { let v = vals.borrow().get(d.selected() as usize).copied(); if let Some(v) = v { f.stage(&n, v); } }); }
        let (f, n, w) = (self.f.clone(), name.to_string(), d.downgrade()); self.on_sync(move || { let Some(d) = w.upgrade() else { return }; let Some(v) = f.value(&n) else { return }; let at = vals.borrow().iter().position(|x| *x == v); quiet.set(true);
            let i = at.unwrap_or_else(|| { list.append(&format!("{} (undocumented)", format_value(v))); vals.borrow_mut().push(v); vals.borrow().len() - 1 }); if d.selected() != i as u32 { d.set_selected(i as u32); } quiet.set(false); }); d.upcast()
    }
    fn bits(&self, name: &str, bits: &[(u8, String)]) -> gtk::Widget {
        let l = gtk::Label::builder().ellipsize(gtk::pango::EllipsizeMode::End).xalign(0.0).hexpand(true).build(); let b = gtk::MenuButton::builder().child(&l).always_show_arrow(true).build(); let g = gtk::Grid::builder().column_spacing(12).build(); let mut checks = vec![]; let quiet = Rc::new(Cell::new(false)); let half = if bits.len() > 8 { bits.len().div_ceil(2) } else { bits.len() };
        for (i, (bit, t)) in bits.iter().enumerate() {
            let c = gtk::CheckButton::with_label(t); c.set_widget_name(&format!("bit:{name}:{bit}")); g.attach(&c, (i / half.max(1)) as i32, (i % half.max(1)) as i32, 1, 1); let (f, n, q, bit) = (self.f.clone(), name.to_string(), quiet.clone(), *bit);
            c.connect_toggled(move |c| if !q.get() { let v = f.value(&n).unwrap_or(0.0) as i64; let v = if c.is_active() { v | 1 << bit } else { v & !(1 << bit) }; f.stage(&n, v as f32); }); checks.push((bit, t.clone(), c));
        }
        let sc = gtk::ScrolledWindow::builder().child(&g).propagate_natural_height(true).propagate_natural_width(true).max_content_height(380).hscrollbar_policy(gtk::PolicyType::Never).build(); b.set_popover(Some(&gtk::Popover::builder().child(&sc).build()));
        let (f, n) = (self.f.clone(), name.to_string()); let lw = l.downgrade(); let checks: Vec<_> = checks.into_iter().map(|(b, t, c)| (b, t, c.downgrade())).collect();
        self.on_sync(move || { let v = f.value(&n).unwrap_or(0.0) as i64; quiet.set(true); let mut on = vec![]; for (b, t, c) in &checks { let a = v >> b & 1 == 1; if a { on.push(t.as_str()); }
            if let Some(c) = c.upgrade() { if c.is_active() != a { c.set_active(a); } } } quiet.set(false); if let Some(l) = lw.upgrade() { ui::set_text(&l, &if v == 0 { "None".into() } else if on.is_empty() { format!("{v}") } else { on.join(", ") }); } }); b.upcast()
    }
    /// Entry with unit; in compact forms also minus and plus.
    pub fn number(&self, name: &str, meta: Option<&ParamMeta>) -> gtk::Widget {
        let b = ui::hbox(6); let e = gtk::Entry::builder().hexpand(true).width_chars(if self.compact { 7 } else { 9 }).max_width_chars(12).xalign(1.0).input_purpose(gtk::InputPurpose::Number).build(); e.add_css_class("numeric"); e.update_property(&[gtk::accessible::Property::Label(name)]); e.set_widget_name(&format!("entry:{name}"));
        let quiet = Rc::new(Cell::new(false)); let range = meta.and_then(|d| d.range); let inc = meta.and_then(|d| d.increment);
        { let (f, n, q) = (self.f.clone(), name.to_string(), quiet.clone()); e.connect_changed(move |e| if !q.get() { match parse_number(&e.text()) { Some(v) => { e.remove_css_class("error"); f.stage(&n, v) } None => { e.add_css_class("error"); f.set_bad(&n) } } }); }
        { let (f, n, q) = (self.f.clone(), name.to_string(), quiet.clone()); let k = gtk::EventControllerFocus::new(); let w = e.downgrade(); k.connect_leave(move |_| if let Some(e) = w.upgrade() { if let Some(v) = f.value(&n) { q.set(true); e.set_text(&format_value(v)); q.set(false); e.remove_css_class("error"); if f.bad.borrow_mut().remove(&n) { f.refresh(); } } }); e.add_controller(k); }
        { let f = self.f.clone(); e.connect_activate(move |_| f.apply()); }
        if self.compact {
            let nudge = |k: f32| { let (f, n) = (self.f.clone(), name.to_string()); move |_: &gtk::Button| if let Some(v) = f.value(&n) { let s = nice_step(f.m.get(&n).unwrap_or(v), inc); let mut x = stepped(v, s, k); if let Some((a, z)) = range { if v as f64 >= a && v as f64 <= z { x = x.clamp(a as f32, z as f32); } } f.stage(&n, x); } };
            let minus = ui::icon_button("list-remove-symbolic", &format!("Lower {name}"), nudge(-1.0)); minus.set_widget_name(&format!("less:{name}")); let plus = ui::icon_button("list-add-symbolic", &format!("Raise {name}"), nudge(1.0)); plus.set_widget_name(&format!("more:{name}")); b.append(&minus); b.append(&e); b.append(&plus); b.set_spacing(4);
        } else { b.append(&e); let u = meta.and_then(|d| d.units.clone()).unwrap_or_default(); let l = ui::label(&u, &["dim"]); l.set_width_chars(6); l.set_max_width_chars(8); l.set_ellipsize(gtk::pango::EllipsizeMode::End); b.append(&l); }
        let (f, n, w) = (self.f.clone(), name.to_string(), e.downgrade());
        self.on_sync(move || { let Some(e) = w.upgrade() else { return }; let Some(v) = f.value(&n) else { return }; let typing = e.has_css_class("error") && f.bad.borrow().contains(&n); if !typing && parse_number(&e.text()).is_none_or(|x| !same(x, v)) { quiet.set(true); e.set_text(&format_value(v)); quiet.set(false); e.remove_css_class("error"); }
            let out = range.is_some_and(|(a, z)| (v as f64) < a - 1e-6 || v as f64 > z + 1e-6) && f.is_staged(&n); if out != e.has_css_class("warning") { if out { e.add_css_class("warning") } else { e.remove_css_class("warning") } e.set_tooltip_text(if out { Some("Outside the usual range") } else { None }); } }); b.upcast()
    }
}
fn is_choice(d: &ParamMeta) -> bool { !d.values.is_empty() && d.range.is_none_or(|(a, b)| d.values.len() as f64 >= b - a) }
fn is_switch(d: &ParamMeta) -> bool { d.values.len() == 2 && d.values.iter().any(|v| v.0 == 0.0 && v.1.starts_with("Disable")) && d.values.iter().any(|v| v.0 == 1.0 && v.1.starts_with("Enable")) }
fn label_of(v: f32, t: &str) -> String { let t = t.trim(); if t.is_empty() { format_value(v) } else { format!("{t}  ({})", format_value(v)) } }
pub fn trim(v: f64) -> String { format_value(v as f32) }
/// Accepts a decimal comma. None for anything that is not a finite number.
pub fn parse_number(t: &str) -> Option<f32> { t.trim().replace(',', ".").parse::<f32>().ok().filter(|v| v.is_finite()) }
pub fn first_sentence(t: &str) -> String { let t = t.trim(); let end = t.match_indices(". ").map(|m| m.0 + 1).find(|i| !t[..*i].ends_with("e.g.") && !t[..*i].ends_with("i.e.")).unwrap_or(t.len()); let s = &t[..end]; if s.chars().count() > 170 { let c: String = s.chars().take(165).collect(); format!("{}…", c.rsplit_once(' ').map_or(c.as_str(), |x| x.0)) } else { s.into() } }
fn mark(w: &impl IsA<gtk::Widget>, on: bool) { if on != w.has_css_class("param-changed") { if on { w.add_css_class("param-changed") } else { w.remove_css_class("param-changed") } } }
/// Drop-down of strings; long lists can be searched.
pub fn dropdown(items: &[String]) -> gtk::DropDown {
    let l = gtk::StringList::new(&items.iter().map(|s| s.as_str()).collect::<Vec<_>>()); let e = gtk::PropertyExpression::new(gtk::StringObject::static_type(), None::<gtk::Expression>, "string"); let d = gtk::DropDown::new(Some(l), Some(e)); if items.len() > 12 { d.set_enable_search(true); d.set_search_match_mode(gtk::StringFilterMatchMode::Substring); }
    // Long names must not widen the form: the button shortens them, the list shows them in full.
    let f = gtk::SignalListItemFactory::new(); f.connect_setup(|_, i| if let Some(i) = i.downcast_ref::<gtk::ListItem>() { i.set_child(Some(&gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build())); }); f.connect_bind(|_, i| if let Some(i) = i.downcast_ref::<gtk::ListItem>() { if let (Some(l), Some(s)) = (i.child().and_downcast::<gtk::Label>(), i.item().and_downcast::<gtk::StringObject>()) { l.set_text(&s.string()); } }); d.set_factory(Some(&f));
    let g = gtk::SignalListItemFactory::new(); g.connect_setup(|_, i| if let Some(i) = i.downcast_ref::<gtk::ListItem>() { i.set_child(Some(&gtk::Label::builder().xalign(0.0).build())); }); g.connect_bind(|_, i| if let Some(i) = i.downcast_ref::<gtk::ListItem>() { if let (Some(l), Some(s)) = (i.child().and_downcast::<gtk::Label>(), i.item().and_downcast::<gtk::StringObject>()) { l.set_text(&s.string()); } }); d.set_list_factory(Some(&g)); d
}
/// Row with a label on the left and any widget on the right.
pub fn plain_row(to: &gtk::Box, title: &str, help: &str, w: &impl IsA<gtk::Widget>) -> gtk::Box { let r = ui::hbox(12); r.add_css_class("form-row"); let l = ui::vbox(0); l.set_hexpand(true); l.set_valign(gtk::Align::Center); l.append(&ui::wrapped(title, &[])); if !help.is_empty() { l.append(&ui::wrapped(help, &["dim", "caption"])); } r.append(&l); w.set_valign(gtk::Align::Center); r.append(w); to.append(&r); r }
/// Horizontal strip of buttons inside a card.
pub fn actions(to: &gtk::Box, w: &[&gtk::Widget]) -> gtk::Box { let b = ui::hbox(8); b.add_css_class("card-actions"); for x in w { b.append(*x); } to.append(&b); b }
pub fn named_button(name: &str, label: &str, classes: &[&str], f: impl Fn(&gtk::Button) + 'static) -> gtk::Button { let b = ui::button(label, classes, f); b.set_widget_name(name); b }
/// Run `f` every `ms` while `w` is on screen; ends with the widget.
pub fn every(w: &impl IsA<gtk::Widget>, ms: u64, f: impl Fn() + 'static) { let w = w.upcast_ref::<gtk::Widget>().downgrade(); glib::timeout_add_local(std::time::Duration::from_millis(ms), move || { let Some(w) = w.upgrade() else { return glib::ControlFlow::Break }; if w.is_mapped() { f(); } glib::ControlFlow::Continue }); }

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn numbers() { assert_eq!(parse_number(" 0,135 "), Some(0.135)); for t in ["", "-", "nan", "inf", "1.2.3", "1e99"] { assert_eq!(parse_number(t), None, "{t}"); } }
    #[test] fn sentences() { assert_eq!(first_sentence("One thing. Two things."), "One thing."); assert_eq!(first_sentence("Set e.g. 5 here. More"), "Set e.g. 5 here."); assert!(first_sentence(&"wört ".repeat(80)).chars().count() < 170); }
}
