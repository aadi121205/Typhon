//! Virtual table: rows are plain indices, so changing what is shown costs only the cells on screen.
use gtk::{gio, glib, prelude::*, subclass::prelude::*};
use gtk4 as gtk;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

mod imp {
    use super::*;
    #[derive(Default)]
    pub struct IndexModel { pub n: Cell<u32> }
    #[glib::object_subclass]
    impl ObjectSubclass for IndexModel { const NAME: &'static str = "TyphonIndexModel"; type Type = super::IndexModel; type Interfaces = (gio::ListModel,); }
    impl ObjectImpl for IndexModel {}
    impl ListModelImpl for IndexModel {
        fn item_type(&self) -> glib::Type { glib::BoxedAnyObject::static_type() }
        fn n_items(&self) -> u32 { self.n.get() }
        fn item(&self, i: u32) -> Option<glib::Object> { (i < self.n.get()).then(|| glib::BoxedAnyObject::new(i).upcast()) }
    }
}
glib::wrapper! {
    /// A list of `n` anonymous items. Only growth and shrinkage at the end are ever reported.
    pub struct IndexModel(ObjectSubclass<imp::IndexModel>) @implements gio::ListModel;
}
impl IndexModel {
    pub fn new() -> Self { glib::Object::new() }
    pub fn set_len(&self, n: u32) {
        let old = self.imp().n.replace(n); let keep = old.min(n);
        if old != n { self.items_changed(keep, old - keep, n - keep); }
    }
}
impl Default for IndexModel { fn default() -> Self { Self::new() } }

/// The row a cell shows now; handlers created with the cell read it when they fire.
pub type RowRef = Rc<Cell<Option<usize>>>;
type Bind = Rc<dyn Fn(usize, &gtk::Widget)>;
pub type Bound = Rc<RefCell<HashMap<usize, Vec<(RowRef, gtk::Widget, Bind)>>>>;

#[derive(Default, Clone, PartialEq, Debug)]
pub struct Text { pub text: String, pub class: &'static str }
impl From<String> for Text { fn from(text: String) -> Self { Self { text, class: "" } } }
impl From<&str> for Text { fn from(t: &str) -> Self { t.to_string().into() } }
pub fn styled(text: impl Into<String>, class: &'static str) -> Text { Text { text: text.into(), class } }

#[derive(Clone, Copy, PartialEq)]
pub enum Select { None, One, Many }

#[derive(Clone)]
pub struct Table { pub view: gtk::ColumnView, pub root: gtk::ScrolledWindow, model: IndexModel, sel: gtk::SelectionModel, bound: Bound }

/// Width in pixels; a negative width expands and is the least width.
pub type Width = i32;

impl Table {
    pub fn new(select: Select) -> Self {
        let model = IndexModel::new();
        let sel: gtk::SelectionModel = match select {
            Select::None => gtk::NoSelection::new(Some(model.clone())).upcast(),
            Select::One => gtk::SingleSelection::builder().model(&model).autoselect(false).can_unselect(true).build().upcast(),
            Select::Many => gtk::MultiSelection::new(Some(model.clone())).upcast(),
        };
        let view = gtk::ColumnView::builder().model(&sel).css_classes(["data-table"]).build();
        let root = gtk::ScrolledWindow::builder().child(&view).vexpand(true).hexpand(true).build();
        Self { view, root, model, sel, bound: Default::default() }
    }
    /// A column of plain text.
    pub fn text<T: Into<Text>>(&self, title: &str, width: Width, right: bool, f: impl Fn(usize) -> T + 'static) -> gtk::ColumnViewColumn {
        self.custom(title, width, move |_| gtk::Label::builder().xalign(if right { 1.0 } else { 0.0 }).ellipsize(gtk::pango::EllipsizeMode::End).build().upcast(),
            move |i, w| if let Some(l) = w.downcast_ref::<gtk::Label>() { let t: Text = f(i).into(); if l.text() != t.text { l.set_text(&t.text); }
                if t.class.is_empty() { if !l.css_classes().is_empty() { l.set_css_classes(&[]); } } else { let c: Vec<&str> = t.class.split(' ').collect(); l.set_css_classes(&c); } })
    }
    /// A column of any widget. `make` builds one cell, `bind` shows a row in it and may run again at any time.
    pub fn custom(&self, title: &str, width: Width, make: impl Fn(&RowRef) -> gtk::Widget + 'static, bind: impl Fn(usize, &gtk::Widget) + 'static) -> gtk::ColumnViewColumn {
        let f = gtk::SignalListItemFactory::new(); let bind: Bind = Rc::new(bind); let refs: Rc<RefCell<HashMap<usize, RowRef>>> = Default::default();
        let key = |o: &glib::Object| o.as_ptr() as usize;
        { let refs = refs.clone(); f.connect_setup(move |_, o| { let Some(li) = o.downcast_ref::<gtk::ColumnViewCell>() else { return }; let r: RowRef = Default::default(); li.set_child(Some(&make(&r))); refs.borrow_mut().insert(key(o), r); }); }
        { let (refs, bound) = (refs.clone(), self.bound.clone()); f.connect_bind(move |_, o| {
            let Some(li) = o.downcast_ref::<gtk::ColumnViewCell>() else { return }; let (Some(w), Some(r)) = (li.child(), refs.borrow().get(&key(o)).cloned()) else { return };
            let i = li.position() as usize; r.set(Some(i)); bound.borrow_mut().entry(i).or_default().push((r, w.clone(), bind.clone())); bind(i, &w);
        }); }
        { let (refs, bound) = (refs.clone(), self.bound.clone()); f.connect_unbind(move |_, o| {
            let Some(r) = refs.borrow().get(&key(o)).cloned() else { return };
            if let Some(i) = r.take() { let mut b = bound.borrow_mut(); if let Some(v) = b.get_mut(&i) { v.retain(|x| !Rc::ptr_eq(&x.0, &r)); if v.is_empty() { b.remove(&i); } } }
        }); }
        f.connect_teardown(move |_, o| { refs.borrow_mut().remove(&key(o)); });
        let c = gtk::ColumnViewColumn::new(Some(title), Some(f)); c.set_resizable(true);
        if width < 0 { c.set_expand(true); } else { c.set_fixed_width(width); }
        self.view.append_column(&c); c
    }
    pub fn len(&self) -> usize { self.model.n_items() as usize }
    /// Show `n` rows, all of them possibly different from before.
    pub fn set_len(&self, n: usize) { self.model.set_len(n as u32); self.refresh(); }
    /// Update every cell on screen.
    pub fn refresh(&self) { let v: Vec<_> = self.bound.borrow().iter().flat_map(|(i, c)| c.iter().map(|c| (*i, c.1.clone(), c.2.clone()))).collect(); for (i, w, b) in v { if i < self.len() { b(i, &w); } } }
    pub fn selected(&self) -> Option<usize> { let s = self.sel.selection(); (!s.is_empty()).then(|| s.nth(0) as usize) }
    pub fn all_selected(&self) -> Vec<usize> { let s = self.sel.selection(); (0..s.size() as u32).map(|i| s.nth(i) as usize).collect() }
    pub fn select(&self, i: Option<usize>) { match i { Some(i) => { self.sel.select_item(i as u32, true); } // SingleSelection ignores unselect_all, so it is told directly.
        None => match self.sel.downcast_ref::<gtk::SingleSelection>() { Some(s) => s.set_selected(gtk::INVALID_LIST_POSITION), None => { self.sel.unselect_all(); } } } }
    pub fn connect_selected(&self, f: impl Fn(Option<usize>) + 'static) { let t = self.clone(); self.sel.connect_selection_changed(move |_, _, _| f(t.selected())); }
    pub fn connect_activate(&self, f: impl Fn(usize) + 'static) { self.view.connect_activate(move |_, i| f(i as usize)); }
    pub fn scroll_to(&self, i: usize) { if i < self.len() { self.view.scroll_to(i as u32, None, gtk::ListScrollFlags::NONE, None); } }
    pub fn scroll_top(&self) { self.root.vadjustment().set_value(0.0); }
    /// The widget showing row `i` whose name is `name`, while on screen.
    pub fn cell(&self, i: usize, name: &str) -> Option<gtk::Widget> { self.bound.borrow().get(&i)?.iter().find(|c| c.1.widget_name() == name).map(|c| c.1.clone()) }
}

/// One entry of a [`Tree`].
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Node { pub key: String, pub label: String, pub detail: String, pub children: Vec<Node> }

type Picked = Rc<RefCell<Vec<Box<dyn Fn(&str)>>>>;
#[allow(clippy::type_complexity)]
/// Two or more levels of names. Built on the same virtual list, so thousands of nodes cost nothing until shown.
#[derive(Clone)]
pub struct Tree { pub root: gtk::ScrolledWindow, pub list: gtk::ListView, model: IndexModel, sel: gtk::SingleSelection, nodes: Rc<RefCell<Vec<Node>>>, open: Rc<RefCell<std::collections::HashSet<String>>>, shown: Rc<RefCell<Vec<(usize, Vec<usize>)>>>, marked: Rc<RefCell<std::collections::HashSet<String>>>, bound: Rc<RefCell<HashMap<usize, (u32, gtk::Box)>>>, picked: Picked }
impl Tree {
    pub fn new() -> Self {
        let model = IndexModel::new(); let sel = gtk::SingleSelection::builder().model(&model).autoselect(false).can_unselect(true).build(); let f = gtk::SignalListItemFactory::new();
        let list = gtk::ListView::builder().model(&sel).factory(&f).single_click_activate(true).css_classes(["tree-list"]).build();
        let root = gtk::ScrolledWindow::builder().child(&list).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
        let t = Self { root, list, model, sel, nodes: Default::default(), open: Default::default(), shown: Default::default(), marked: Default::default(), bound: Default::default(), picked: Default::default() };
        f.connect_setup(|_, o| { let Some(li) = o.downcast_ref::<gtk::ListItem>() else { return }; let b = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            b.append(&gtk::Image::new()); let l = gtk::Label::builder().xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).build(); b.append(&l); b.append(&gtk::Label::builder().css_classes(["dim", "caption"]).build()); li.set_child(Some(&b)); });
        { let t2 = t.clone(); f.connect_bind(move |_, o| if let Some(li) = o.downcast_ref::<gtk::ListItem>() { if let Some(b) = li.child().and_downcast::<gtk::Box>() { t2.bound.borrow_mut().insert(b.as_ptr() as usize, (li.position(), b.clone())); t2.show(li.position(), &b); } }); }
        { let b2 = t.bound.clone(); f.connect_unbind(move |_, o| if let Some(b) = o.downcast_ref::<gtk::ListItem>().and_then(|l| l.child()) { b2.borrow_mut().remove(&(b.as_ptr() as usize)); }); }
        { let t2 = t.clone(); t.list.connect_activate(move |_, i| t2.activate(i as usize)); }
        let k = gtk::EventControllerKey::new(); { let t2 = t.clone(); k.connect_key_pressed(move |_, k, _, _| { let want = match k { gtk::gdk::Key::Right => true, gtk::gdk::Key::Left => false, _ => return glib::Propagation::Proceed }; if let Some(key) = t2.key_at(t2.sel.selected() as usize) { t2.set_open(&key, want); } glib::Propagation::Stop }); } t.list.add_controller(k);
        t
    }
    fn at(&self, i: usize) -> Option<Node> { let s = self.shown.borrow(); let path = &s.get(i)?.1; let n = self.nodes.borrow(); let mut x = n.get(*path.first()?)?; for p in &path[1..] { x = x.children.get(*p)?; } Some(Node { key: x.key.clone(), label: x.label.clone(), detail: x.detail.clone(), children: if x.children.is_empty() { vec![] } else { vec![Node::default()] } }) }
    pub fn key_at(&self, i: usize) -> Option<String> { self.at(i).map(|n| n.key) }
    fn show(&self, i: u32, b: &gtk::Box) {
        let Some(n) = self.at(i as usize) else { return }; let depth = self.shown.borrow().get(i as usize).map(|s| s.0).unwrap_or(0); let mark = self.marked.borrow().contains(&n.key);
        let img = b.first_child().and_downcast::<gtk::Image>(); let l = img.as_ref().and_then(|i| i.next_sibling()).and_downcast::<gtk::Label>(); let d = l.as_ref().and_then(|l| l.next_sibling()).and_downcast::<gtk::Label>();
        let (Some(img), Some(l), Some(d)) = (img, l, d) else { return }; b.set_margin_start(depth as i32 * 14);
        img.set_icon_name(if n.children.is_empty() { mark.then_some("object-select-symbolic") } else if self.open.borrow().contains(&n.key) { Some("pan-down-symbolic") } else { Some("pan-end-symbolic") });
        l.set_text(&n.label); if mark { l.add_css_class("accent-text") } else { l.remove_css_class("accent-text") } d.set_text(&n.detail); b.set_tooltip_text(Some(&n.key));
    }
    fn layout(&self) {
        fn walk(n: &[Node], depth: usize, path: &mut Vec<usize>, open: &std::collections::HashSet<String>, out: &mut Vec<(usize, Vec<usize>)>) { for (i, x) in n.iter().enumerate() { path.push(i); out.push((depth, path.clone())); if !x.children.is_empty() && open.contains(&x.key) { walk(&x.children, depth + 1, path, open, out); } path.pop(); } }
        let mut out = vec![]; walk(&self.nodes.borrow(), 0, &mut vec![], &self.open.borrow(), &mut out); let n = out.len(); *self.shown.borrow_mut() = out; self.model.set_len(n as u32); self.refresh();
    }
    pub fn refresh(&self) { let v: Vec<_> = self.bound.borrow().values().cloned().collect(); for (i, b) in v { self.show(i, &b); } }
    /// Replace the contents. `open_all` shows every level, as for search results.
    pub fn set(&self, nodes: Vec<Node>, open_all: bool) {
        if open_all { fn keys(n: &[Node], o: &mut std::collections::HashSet<String>) { for x in n { if !x.children.is_empty() { o.insert(x.key.clone()); keys(&x.children, o); } } } keys(&nodes, &mut self.open.borrow_mut()); } else { self.open.borrow_mut().clear(); }
        *self.nodes.borrow_mut() = nodes; self.layout();
    }
    pub fn set_open(&self, key: &str, open: bool) { let ch = if open { self.open.borrow_mut().insert(key.into()) } else { self.open.borrow_mut().remove(key) }; if ch { self.layout(); } }
    pub fn mark(&self, keys: impl IntoIterator<Item = String>) { *self.marked.borrow_mut() = keys.into_iter().collect(); self.refresh(); }
    pub fn select(&self, key: &str) { let n = self.shown.borrow().len(); self.sel.set_selected((0..n).find(|i| self.key_at(*i).as_deref() == Some(key)).map(|i| i as u32).unwrap_or(gtk::INVALID_LIST_POSITION)); }
    /// As a click on row `i`: opens or closes a branch and reports the key.
    pub fn activate(&self, i: usize) { let Some(n) = self.at(i) else { return }; if !n.children.is_empty() { let o = self.open.borrow().contains(&n.key); self.set_open(&n.key, !o); } for f in self.picked.borrow().iter() { f(&n.key); } }
    pub fn connect_picked(&self, f: impl Fn(&str) + 'static) { self.picked.borrow_mut().push(Box::new(f)); }
}
impl Default for Tree { fn default() -> Self { Self::new() } }
