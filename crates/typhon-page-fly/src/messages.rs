//! The message list, and the strip of things that need attention over the map.
use crate::alerts::{Alert, Change};
use gtk::{glib, pango, prelude::*};
use gtk4 as gtk;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use typhon_core::VehicleId;
use typhon_ui::ui;
use typhon_widgets::Level;

const KEEP: usize = 200;
/// Alerts shown at once; the rest are counted.
const SHOWN: usize = 4;

pub struct Entry { pub id: u64, pub vehicle: VehicleId, pub severity: u8, pub text: String, pub count: u32, pub time: String }
/// Messages, newest last. A repeat moves up and is counted instead of filling the list.
#[derive(Default)]
pub struct Log { entries: Vec<Entry>, next: u64 }
impl Log {
    /// Returns the entry's id, whether it is a repeat, and the id of one that had to go.
    pub fn push(&mut self, vehicle: VehicleId, severity: u8, text: &str, time: String) -> (u64, bool, Option<u64>) {
        if let Some(i) = self.entries.iter().rposition(|e| e.vehicle == vehicle && e.severity == severity && e.text == text) {
            let mut e = self.entries.remove(i); e.count += 1; e.time = time; let id = e.id; self.entries.push(e); return (id, true, None);
        }
        self.next += 1; self.entries.push(Entry { id: self.next, vehicle, severity, text: text.into(), count: 1, time });
        let gone = (self.entries.len() > KEEP).then(|| self.entries.remove(0).id);
        (self.next, false, gone)
    }
    pub fn last(&self) -> Option<&Entry> { self.entries.last() }
    pub fn clear(&mut self) { self.entries.clear(); }
}

struct Row { row: gtk::ListBoxRow, time: gtk::Label, count: gtk::Label }
struct Shown { alert: Alert, widget: gtk::Box, text: gtk::Label, serial: u64 }
pub struct Messages {
    pub panel: gtk::Box, pub strip: gtk::Box, pub speaker: gtk::ToggleButton, head: gtk::Box,
    list: gtk::ListBox, log: RefCell<Log>, rows: RefCell<HashMap<u64, Row>>, many: Cell<bool>,
    alerts: RefCell<Vec<Shown>>, more: gtk::Label, unread: gtk::Button, serial: Cell<u64>,
}

fn class(severity: u8, text: &str) -> &'static str { if crate::alerts::is_prearm(text) { "severity-warning" } else { match severity { 0..=3 => "severity-error", 4 => "severity-warning", _ => "severity-info" } } }

impl Messages {
    pub fn new() -> Rc<Self> {
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["message-list", "fly-messages"]).build();
        list.set_placeholder(Some(&ui::label("No messages yet", &["dim", "fly-placeholder"])));
        let speaker = gtk::ToggleButton::builder().icon_name("audio-volume-muted-symbolic").css_classes(["flat", "fly-small"]).build();
        let unread = gtk::Button::builder().css_classes(["fly-unread", "fly-small"]).visible(false).tooltip_text("Mark all as read").build();
        let head = ui::hbox(6); let title = ui::label("Messages", &["heading"]); title.set_hexpand(true); head.append(&title); head.append(&unread); head.append(&speaker);
        let panel = ui::vbox(2); panel.append(&head); let sc = ui::scroll(&list); sc.set_min_content_height(72); panel.append(&sc);
        let strip = ui::vbox(4); strip.set_halign(gtk::Align::Start); strip.set_valign(gtk::Align::Start); strip.set_accessible_role(gtk::AccessibleRole::Alert);
        let more = ui::label("", &["map-overlay", "fly-more"]); more.set_visible(false); strip.append(&more);
        let me = Rc::new(Self { panel, strip, speaker, head: head.clone(), list, log: Default::default(), rows: Default::default(), many: Cell::new(false), alerts: Default::default(), more, unread, serial: Cell::new(0) });
        let clear = ui::icon_button("edit-clear-all-symbolic", "Clear the list", { let w = Rc::downgrade(&me); move |_| if let Some(m) = w.upgrade() { m.list.remove_all(); m.rows.borrow_mut().clear(); m.log.borrow_mut().clear(); } }); clear.add_css_class("flat"); clear.add_css_class("fly-small"); head.append(&clear);
        let w = Rc::downgrade(&me); me.unread.connect_clicked(move |_| if let Some(m) = w.upgrade() { m.dismiss_all(); });
        me
    }
    /// A button in the header of the list, before the others.
    pub fn add_tool(&self, w: &impl IsA<gtk::Widget>) { self.head.insert_child_after(w, self.head.first_child().as_ref()); }
    /// With several vehicles every message says whose it is.
    pub fn set_many(&self, many: bool) { self.many.set(many); }
    pub fn text(&self, vehicle: VehicleId, severity: u8, text: &str) {
        let now = glib::DateTime::now_local().and_then(|t| t.format("%H:%M:%S")).map(|t| t.to_string()).unwrap_or_default();
        let mut log = self.log.borrow_mut(); let mut rows = self.rows.borrow_mut();
        let (id, repeat, gone) = log.push(vehicle, severity, text, now); let Some(e) = log.last() else { return };
        if let Some(r) = gone.and_then(|g| rows.remove(&g)) { self.list.remove(&r.row); }
        if repeat {
            let Some(r) = rows.get(&id) else { return };
            r.time.set_text(&e.time); r.count.set_text(&format!("×{}", e.count)); r.count.set_visible(true);
            if r.row.index() != 0 { self.list.remove(&r.row); self.list.prepend(&r.row); }
            return;
        }
        let b = ui::hbox(8); let time = ui::label(&e.time, &["dim", "numeric", "caption"]); time.set_valign(gtk::Align::Start);
        let body = if self.many.get() { format!("{}: {text}", vehicle.sys) } else { text.into() };
        let t = ui::wrapped(&body, &[]); t.set_wrap_mode(pango::WrapMode::WordChar); t.set_hexpand(true); t.set_selectable(false);
        let count = ui::label("", &["dim", "numeric", "caption"]); count.set_visible(false); count.set_valign(gtk::Align::Start);
        b.append(&time); b.append(&t); b.append(&count);
        let row = gtk::ListBoxRow::builder().child(&b).activatable(false).css_classes([class(severity, text)]).build();
        self.list.prepend(&row); rows.insert(id, Row { row, time, count });
    }

    pub fn alert(self: &Rc<Self>, a: Alert) {
        let serial = self.serial.get() + 1; self.serial.set(serial);
        let mut v = self.alerts.borrow_mut();
        // The same thing again: update in place, so that the strip does not jump.
        let pos = v.iter().position(|s| s.alert.key == a.key);
        let (widget, text) = if let Some(i) = pos { let s = v.remove(i); (s.widget, s.text) } else {
            let b = ui::hbox(8); b.add_css_class("map-overlay"); b.add_css_class("fly-alert"); let icon = gtk::Image::new(); let t = ui::wrapped("", &["heading"]); t.set_hexpand(true); t.set_max_width_chars(44); t.set_wrap_mode(pango::WrapMode::WordChar);
            b.append(&icon); b.append(&t);
            let (w, key) = (Rc::downgrade(self), a.key.clone()); let x = ui::icon_button("window-close-symbolic", "Seen", move |_| if let Some(m) = w.upgrade() { m.remove(&key); }); x.add_css_class("flat"); b.append(&x); self.strip.prepend(&b); (b, t)
        };
        ui::set_level(&widget, a.level.css_class()); text.set_text(&a.text);
        if let Some(i) = widget.first_child().and_downcast::<gtk::Image>() { i.set_icon_name(Some(if a.level >= Level::Warn { "dialog-warning-symbolic" } else { "object-select-symbolic" })); }
        if !a.sticky { self.expire(a.key.clone(), serial, 5); }
        v.push(Shown { alert: a, widget, text, serial }); drop(v); self.arrange();
    }
    fn expire(self: &Rc<Self>, key: String, serial: u64, secs: u32) {
        let w = Rc::downgrade(self);
        glib::timeout_add_seconds_local_once(secs, move || if let Some(m) = w.upgrade() { if m.alerts.borrow().iter().any(|s| s.alert.key == key && s.serial == serial) { m.remove(&key); } });
    }
    pub fn change(self: &Rc<Self>, c: Change) {
        match c {
            Change::Raise(a) => self.alert(a),
            // Do not make it vanish unseen: say that it is over, then let it go.
            Change::Over(k) => { let mut v = self.alerts.borrow_mut(); let Some(s) = v.iter_mut().find(|s| s.alert.key == k && s.alert.sticky) else { return };
                s.alert.sticky = false; s.serial = self.serial.get() + 1; self.serial.set(s.serial); s.text.set_text(&format!("{} (over)", s.alert.text)); ui::set_level(&s.widget, "dim"); let n = s.serial; drop(v); self.expire(k, n, 10); self.arrange(); }
        }
    }
    fn remove(&self, key: &str) { let mut v = self.alerts.borrow_mut(); if let Some(i) = v.iter().position(|s| s.alert.key == key) { let s = v.remove(i); drop(v); self.strip.remove(&s.widget); self.arrange(); } }
    pub fn dismiss_all(&self) { let v = std::mem::take(&mut *self.alerts.borrow_mut()); for s in v { self.strip.remove(&s.widget); } self.arrange(); }
    /// Texts of the alerts on display, newest first.
    pub fn showing(&self) -> Vec<String> { self.alerts.borrow().iter().rev().map(|s| s.text.text().into()).collect() }
    fn arrange(&self) {
        let mut v = self.alerts.borrow_mut();
        // Important ones on top, then the newest.
        v.sort_by_key(|s| (s.alert.sticky, s.alert.level, s.serial));
        let mut before: Option<gtk::Box> = None;
        for (i, s) in v.iter().rev().enumerate() { s.widget.set_visible(i < SHOWN); self.strip.reorder_child_after(&s.widget, before.as_ref()); before = Some(s.widget.clone()); }
        self.strip.reorder_child_after(&self.more, before.as_ref());
        self.more.set_visible(v.len() > SHOWN); ui::set_text(&self.more, &format!("and {} more", v.len().saturating_sub(SHOWN)));
        let n = v.iter().filter(|s| s.alert.sticky).count(); self.unread.set_visible(n > 0); let t = format!("{n} unread"); if self.unread.label().as_deref() != Some(&t) { self.unread.set_label(&t); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const V: VehicleId = VehicleId { sys: 1, comp: 1 };
    #[test]
    fn repeats_are_counted_and_move_up() {
        let mut l = Log::default();
        let (a, r, _) = l.push(V, 4, "PreArm: x", "1".into()); assert!(!r);
        l.push(V, 6, "y", "2".into());
        assert_eq!(l.push(V, 4, "PreArm: x", "3".into()), (a, true, None));
        let e = l.last().unwrap(); assert_eq!((e.count, e.time.as_str(), l.entries.len()), (2, "3", 2));
        // Another vehicle's message is not a repeat.
        assert!(!l.push(VehicleId { sys: 2, comp: 1 }, 4, "PreArm: x", "4".into()).1);
    }
    #[test]
    fn the_list_is_bounded() {
        let mut l = Log::default();
        for i in 0..KEEP { assert_eq!(l.push(V, 6, &i.to_string(), String::new()).2, None); }
        assert_eq!(l.push(V, 6, "new", String::new()).2, Some(1));
        assert_eq!(l.entries.len(), KEEP);
    }
}
