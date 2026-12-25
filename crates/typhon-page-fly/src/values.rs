//! Grid of values; click one to show something else there.
use crate::fields::{self, Field};
use gtk::prelude::*;
use gtk4 as gtk;
fn down(p: &gtk::glib::WeakRef<gtk::Popover>) { if let Some(p) = p.upgrade() { p.popdown(); } }
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use typhon_core::VehicleState;
use typhon_ui::{ui, Ctx};

const KEY: &str = "fly.fields";
struct Cell_ { field: &'static Field, value: gtk::Label }
pub struct Values { pub root: gtk::Grid, ctx: Rc<Ctx>, cells: RefCell<Vec<Cell_>>, shown: RefCell<Vec<&'static Field>>, columns: Cell<i32> }

impl Values {
    pub fn new(ctx: &Rc<Ctx>) -> Rc<Self> {
        let shown = fields::parse(ctx.config.borrow().extra.get(KEY).map(String::as_str).unwrap_or(""));
        let me = Rc::new(Self { root: gtk::Grid::builder().column_homogeneous(true).css_classes(["fly-values"]).build(), ctx: ctx.clone(), cells: Default::default(), shown: RefCell::new(shown), columns: Cell::new(3) });
        me.fill(); me
    }
    fn change(self: &Rc<Self>, f: impl FnOnce(&mut Vec<&'static Field>)) {
        let s = { let mut v = self.shown.borrow_mut(); f(&mut v); fields::join(&v) };
        self.ctx.save_config(|c| { c.extra.insert(KEY.into(), s); });
        // Later: the popover that asked for this belongs to a cell that is about to go.
        let me = self.clone(); gtk::glib::idle_add_local_once(move || { me.fill(); me.update(me.ctx.state().as_deref()); });
    }
    fn fill(self: &Rc<Self>) {
        while let Some(w) = self.root.first_child() { self.root.remove(&w); }
        let shown = self.shown.borrow().clone(); let cols = self.columns.get();
        let cells = shown.iter().enumerate().map(|(i, f)| {
            let value = ui::label("–", &["instrument-value"]); value.set_ellipsize(gtk::pango::EllipsizeMode::End);
            let name = if f.unit.is_empty() { f.label.to_string() } else { format!("{} {}", f.label, f.unit) };
            // Units keep their case; the style turns labels into capitals.
            let l = ui::hbox(3); let a = ui::label(f.label, &["instrument-label"]); a.set_ellipsize(gtk::pango::EllipsizeMode::End); l.append(&a); if !f.unit.is_empty() { l.append(&ui::label(f.unit, &["dim", "fly-unit"])); }
            let b = ui::vbox(0); b.append(&l); b.append(&value);
            let button = gtk::MenuButton::builder().child(&b).css_classes(["flat", "fly-value"]).tooltip_text(format!("{name}. Click to change")).build();
            let (w, me) = (Rc::downgrade(self), i); button.set_create_popup_func(move |b| if let Some(v) = w.upgrade() { b.set_popover(Some(&v.menu(me))); });
            self.root.attach(&button, i as i32 % cols, i as i32 / cols, 1, 1);
            Cell_ { field: f, value }
        }).collect();
        *self.cells.borrow_mut() = cells;
    }
    fn menu(self: &Rc<Self>, at: usize) -> gtk::Popover {
        let pop = gtk::Popover::new(); let b = ui::vbox(6);
        let search = gtk::SearchEntry::builder().placeholder_text("Show here…").build();
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["fly-menu"]).build();
        let st = self.ctx.state();
        for f in fields::FIELDS {
            let r = ui::hbox(12); let l = ui::label(f.label, &[]); l.set_hexpand(true); r.append(&l);
            r.append(&ui::label(&st.as_ref().map(|s| format!("{} {}", (f.get)(s), f.unit)).unwrap_or_default(), &["dim", "numeric"])); list.append(&r);
        }
        let s2 = search.downgrade(); list.set_filter_func(move |r| { let q = s2.upgrade().map(|s| s.text()).unwrap_or_default().to_lowercase(); q.is_empty() || fields::FIELDS.get(r.index() as usize).is_some_and(|f| f.label.to_lowercase().contains(&q)) });
        let l2 = list.clone(); search.connect_search_changed(move |_| l2.invalidate_filter());
        let (w, p) = (Rc::downgrade(self), pop.downgrade());
        list.connect_row_activated(move |_, r| { let Some(f) = fields::FIELDS.get(r.index() as usize) else { return }; down(&p); if let Some(v) = w.upgrade() { v.change(|s| if at < s.len() { s[at] = f }); } });
        let sc = ui::scroll(&list); sc.set_min_content_height(280); sc.set_size_request(240, -1); b.append(&search); b.append(&sc);
        let row = ui::hbox(6); row.set_homogeneous(true); let n = self.shown.borrow().len();
        let (w, p) = (Rc::downgrade(self), pop.downgrade()); let add = ui::button("Add another", &[], move |_| { down(&p); if let Some(v) = w.upgrade() { v.change(|s| { let f = fields::FIELDS.iter().find(|f| !s.iter().any(|x| x.id == f.id)).unwrap_or(&fields::FIELDS[0]); s.insert((at + 1).min(s.len()), f); }); } }); add.set_sensitive(n < fields::MAX);
        let (w, p) = (Rc::downgrade(self), pop.downgrade()); let del = ui::button("Remove", &[], move |_| { down(&p); if let Some(v) = w.upgrade() { v.change(|s| if s.len() > 1 { s.remove(at); }); } }); del.set_sensitive(n > 1);
        row.append(&add); row.append(&del); b.append(&row); pop.set_child(Some(&b)); pop
    }
    pub fn update(&self, st: Option<&VehicleState>) {
        let lost = st.is_some_and(|s| s.link_lost());
        for c in self.cells.borrow().iter() { match st { Some(s) => ui::set_text(&c.value, &(c.field.get)(s)), None => ui::set_text(&c.value, "–") } ui::set_level(&c.value, if lost || st.is_none() { "dim" } else { "" }); }
    }
}
