//! Form rows, and an entry for numbers that commits on Enter or when the focus leaves.
//!
//! Scrolling over it never changes the value, unlike with a spin button.
use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk4 as gtk;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use typhon_ui::ui;

type OnNumber = Rc<dyn Fn(f64)>;

struct Inner {
    entry: gtk::Entry,
    /// NaN when unknown.
    value: Cell<f64>,
    decimals: usize,
    range: (f64, f64),
    step: f64,
    /// Also accepts degrees, minutes and seconds.
    angle: bool,
    on: RefCell<Option<OnNumber>>,
    setting: Cell<bool>,
}

#[derive(Clone)]
pub struct NumField(Rc<Inner>);

thread_local! {
    /// The field with text that is not committed yet.
    static PENDING: RefCell<Weak<Inner>> = const { RefCell::new(Weak::new()) };
}

/// Takes over what is being typed, as if Enter was pressed. Call before the selection changes.
pub fn commit_pending() {
    let f = PENDING.with_borrow_mut(std::mem::take);
    if let Some(f) = f.upgrade() {
        f.commit();
    }
}

fn text_of(v: f64, decimals: usize) -> String {
    if !v.is_finite() {
        return String::new();
    }
    let t = format!("{v:.decimals$}");
    let t = if t.contains('.') { t.trim_end_matches('0').trim_end_matches('.') } else { &t };
    if t == "-0" { "0".into() } else { t.into() }
}

impl Inner {
    fn show(&self) {
        self.setting.set(true);
        let t = text_of(self.value.get(), self.decimals);
        if self.entry.text() != t {
            self.entry.set_text(&t);
        }
        self.entry.remove_css_class("error");
        self.setting.set(false);
    }
    fn parsed(&self) -> Option<f64> {
        let t = self.entry.text().trim().replace(',', ".");
        let v = t.parse::<f64>().ok().or_else(|| if self.angle { crate::coords::parse_angle(&t) } else { None })?;
        (v.is_finite() && (self.range.0..=self.range.1).contains(&v)).then_some(v)
    }
    fn change(&self, v: f64) {
        let old = self.value.replace(v);
        self.show();
        // Text that shows the old value again is not a change, even when rounding hides digits.
        if text_of(old, self.decimals) != text_of(v, self.decimals) {
            let f = self.on.borrow().clone();
            if let Some(f) = f {
                f(v);
            }
        } else {
            self.value.set(old);
        }
    }
    fn commit(&self) {
        match self.parsed() {
            Some(v) => self.change(v),
            None => self.show(),
        }
    }
}

impl NumField {
    pub fn new(decimals: usize, range: (f64, f64), step: f64) -> Self {
        Self::build(decimals, range, step, false)
    }
    /// A latitude (`limit` 90) or longitude (180).
    pub fn angle(limit: f64) -> Self {
        Self::build(7, (-limit, limit), 0.00001, true)
    }
    fn build(decimals: usize, range: (f64, f64), step: f64, angle: bool) -> Self {
        let entry = gtk::Entry::builder().width_chars(6).max_width_chars(if angle { 12 } else { 8 }).css_classes(["numeric"]).build();
        let me = Rc::new(Inner { entry, value: Cell::new(f64::NAN), decimals, range, step, angle, on: RefCell::new(None), setting: Cell::new(false) });
        let w = Rc::downgrade(&me);
        me.entry.connect_changed(move |e| {
            let Some(i) = w.upgrade().filter(|i| !i.setting.get()) else { return };
            PENDING.set(Rc::downgrade(&i));
            if i.parsed().is_some() { e.remove_css_class("error") } else { e.add_css_class("error") }
        });
        let w = Rc::downgrade(&me);
        me.entry.connect_activate(move |e| {
            let Some(i) = w.upgrade() else { return };
            PENDING.take();
            if i.parsed().is_some() || e.text().trim().is_empty() {
                i.commit();
            } else {
                e.error_bell();
            }
            e.select_region(0, -1);
        });
        let focus = gtk::EventControllerFocus::new();
        let w = Rc::downgrade(&me);
        focus.connect_leave(move |_| {
            let mine = w.upgrade().filter(|i| PENDING.with_borrow(|p| p.ptr_eq(&Rc::downgrade(i))));
            if mine.is_some() {
                commit_pending();
            }
        });
        me.entry.add_controller(focus);
        let keys = gtk::EventControllerKey::new();
        let w = Rc::downgrade(&me);
        keys.connect_key_pressed(move |_, key, _, state| {
            let Some(i) = w.upgrade() else { return glib::Propagation::Proceed };
            let sign = match key {
                gdk::Key::Up | gdk::Key::KP_Up => 1.0,
                gdk::Key::Down | gdk::Key::KP_Down => -1.0,
                gdk::Key::Escape if PENDING.with_borrow(|p| p.ptr_eq(&Rc::downgrade(&i))) => {
                    PENDING.take();
                    i.show();
                    return glib::Propagation::Stop;
                }
                _ => return glib::Propagation::Proceed,
            };
            let by = if state.contains(gdk::ModifierType::SHIFT_MASK) { 10.0 } else { 1.0 };
            PENDING.take();
            let from = i.parsed().or(Some(i.value.get()).filter(|v| v.is_finite())).unwrap_or(0.0);
            i.change((from + sign * by * i.step).clamp(i.range.0, i.range.1));
            glib::Propagation::Stop
        });
        me.entry.add_controller(keys);
        Self(me)
    }
    pub fn widget(&self) -> &gtk::Entry {
        &self.0.entry
    }
    pub fn value(&self) -> Option<f64> {
        Some(self.0.value.get()).filter(|v| v.is_finite())
    }
    /// Shows a value without reporting it as a change. NaN shows nothing.
    pub fn set(&self, v: f64) {
        let same = self.0.value.replace(v).to_bits() == v.to_bits();
        let typing = PENDING.with_borrow(|p| p.ptr_eq(&Rc::downgrade(&self.0)));
        if !(same && typing) {
            if typing {
                PENDING.take();
            }
            self.0.show();
        }
    }
    pub fn connect(&self, f: impl Fn(f64) + 'static) {
        *self.0.on.borrow_mut() = Some(Rc::new(f));
    }
}

/// Rows of label, field and unit.
pub struct Form {
    pub grid: gtk::Grid,
    rows: Cell<i32>,
}

pub struct RowWidgets(Vec<gtk::Widget>);
impl RowWidgets {
    pub fn set_visible(&self, on: bool) {
        self.0.iter().filter(|w| w.is_visible() != on).for_each(|w| w.set_visible(on));
    }
}

impl Default for Form {
    fn default() -> Self {
        Self { grid: gtk::Grid::builder().row_spacing(4).column_spacing(8).build(), rows: Cell::new(0) }
    }
}

impl Form {
    fn next(&self) -> i32 {
        self.rows.replace(self.rows.get() + 1)
    }
    pub fn row(&self, label: &str, unit: &str, tip: &str, field: &impl IsA<gtk::Widget>) -> RowWidgets {
        let n = self.next();
        let l = ui::label(label, &["dim"]);
        l.set_ellipsize(gtk::pango::EllipsizeMode::End);
        l.set_max_width_chars(26);
        l.set_mnemonic_widget(Some(field));
        field.set_hexpand(true);
        field.upcast_ref::<gtk::Widget>().update_property(&[gtk::accessible::Property::Label(label)]);
        if !tip.is_empty() {
            l.set_tooltip_text(Some(tip));
            field.set_tooltip_text(Some(tip));
        }
        self.grid.attach(&l, 0, n, 1, 1);
        let mut out = vec![l.upcast::<gtk::Widget>(), field.clone().upcast()];
        if unit.is_empty() {
            self.grid.attach(field, 1, n, 2, 1);
        } else {
            let u = ui::label(unit, &["dim"]);
            self.grid.attach(field, 1, n, 1, 1);
            self.grid.attach(&u, 2, n, 1, 1);
            out.push(u.upcast());
        }
        RowWidgets(out)
    }
    pub fn wide(&self, w: &impl IsA<gtk::Widget>) -> RowWidgets {
        self.grid.attach(w, 0, self.next(), 3, 1);
        RowWidgets(vec![w.clone().upcast()])
    }
}

/// A drop-down that reports only changes made by the user.
#[derive(Clone)]
pub struct Choice {
    pub widget: gtk::DropDown,
    quiet: Rc<Cell<bool>>,
}
impl Choice {
    pub fn new(options: &[&str], f: impl Fn(usize) + 'static) -> Self {
        let widget = gtk::DropDown::from_strings(options);
        // The popup is as wide as its longest entry; the button may be narrower.
        let quiet = Rc::new(Cell::new(false));
        let q = quiet.clone();
        widget.connect_selected_notify(move |d| {
            if !q.get() && d.selected() != gtk::INVALID_LIST_POSITION {
                commit_pending();
                f(d.selected() as usize);
            }
        });
        Self { widget, quiet }
    }
    pub fn searchable(self) -> Self {
        let text = gtk::PropertyExpression::new(gtk::StringObject::static_type(), None::<gtk::Expression>, "string");
        self.widget.set_expression(Some(text));
        self.widget.set_enable_search(true);
        self.widget.set_search_match_mode(gtk::StringFilterMatchMode::Substring);
        self
    }
    /// `None` shows nothing selected.
    pub fn set(&self, i: Option<usize>) {
        self.quiet.set(true);
        let n = i.map_or(gtk::INVALID_LIST_POSITION, |i| i as u32);
        if self.widget.selected() != n {
            self.widget.set_selected(n);
        }
        self.quiet.set(false);
    }
}

/// A check button that reports only changes made by the user.
#[derive(Clone)]
pub struct Check {
    pub widget: gtk::CheckButton,
    quiet: Rc<Cell<bool>>,
}
impl Check {
    pub fn new(label: &str, tip: &str, f: impl Fn(bool) + 'static) -> Self {
        let widget = gtk::CheckButton::with_label(label);
        if !tip.is_empty() {
            widget.set_tooltip_text(Some(tip));
        }
        let quiet = Rc::new(Cell::new(false));
        let q = quiet.clone();
        widget.connect_toggled(move |b| if !q.get() { f(b.is_active()) });
        Self { widget, quiet }
    }
    pub fn set(&self, on: bool) {
        self.quiet.set(true);
        self.widget.set_active(on);
        self.quiet.set(false);
    }
}
