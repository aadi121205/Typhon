//! The mission table. Rows are positional: an edit changes the text of rows in place, and only visible rows have
//! widgets, so a thousand items cost no more than twenty.
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use gtk4 as gtk;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

mod imp {
    use super::*;
    use gtk::subclass::prelude::*;

    #[derive(Default, glib::Properties)]
    #[properties(wrapper_type = super::Row)]
    pub struct Row {
        #[property(get, set)]
        pub number: RefCell<String>,
        #[property(get, set)]
        pub command: RefCell<String>,
        #[property(get, set)]
        pub altitude: RefCell<String>,
        #[property(get, set)]
        pub distance: RefCell<String>,
        /// Icon name of the worst problem, or empty.
        #[property(get, set)]
        pub mark: RefCell<String>,
        #[property(get, set)]
        pub problem: RefCell<String>,
        #[property(get, set)]
        pub mark_classes: RefCell<Vec<String>>,
        #[property(get, set)]
        pub classes: RefCell<Vec<String>>,
    }
    #[glib::object_subclass]
    impl ObjectSubclass for Row {
        const NAME: &'static str = "TyphonPlanRow";
        type Type = super::Row;
    }
    #[glib::derived_properties]
    impl ObjectImpl for Row {}
}
glib::wrapper! { pub struct Row(ObjectSubclass<imp::Row>); }

#[derive(Clone, Default, PartialEq, Debug)]
pub struct RowText {
    pub number: String,
    pub command: String,
    pub altitude: String,
    pub distance: String,
    pub problem: String,
    pub error: bool,
    /// Commands that do not fly anywhere are indented and dimmed.
    pub minor: bool,
}

impl Row {
    fn update(&self, old: &RowText, new: &RowText) {
        if old.number != new.number { self.set_number(new.number.clone()); }
        if old.command != new.command { self.set_command(new.command.clone()); }
        if old.altitude != new.altitude { self.set_altitude(new.altitude.clone()); }
        if old.distance != new.distance { self.set_distance(new.distance.clone()); }
        if old.minor != new.minor { self.set_classes(if new.minor { vec!["dim".to_string()] } else { vec![] }); }
        if (&old.problem, old.error) != (&new.problem, new.error) {
            let (icon, class) = match () {
                () if new.problem.is_empty() => ("", ""),
                () if new.error => ("dialog-error-symbolic", "danger"),
                () => ("dialog-warning-symbolic", "warn"),
            };
            self.set_mark(icon);
            self.set_mark_classes(vec![class.to_string()]);
            self.set_problem(new.problem.clone());
        }
    }
}

type OnSelect = Rc<dyn Fn(BTreeSet<usize>)>;
type OnDrop = Rc<dyn Fn(usize, usize)>;

pub struct Table {
    pub view: gtk::ColumnView,
    store: gio::ListStore,
    selection: gtk::MultiSelection,
    shown: RefCell<Vec<RowText>>,
    quiet: Rc<Cell<bool>>,
}

fn text(property: &'static str, end: bool, number: bool) -> impl Fn(&gtk::ListItem) -> gtk::Widget {
    move |item| {
        let l = gtk::Label::builder().xalign(if end { 1.0 } else { 0.0 }).ellipsize(gtk::pango::EllipsizeMode::End).build();
        if number {
            l.add_css_class("numeric");
        }
        let row = item.property_expression_weak("item");
        row.chain_property::<Row>(property).bind(&l, "label", gtk::Widget::NONE);
        row.chain_property::<Row>("classes").bind(&l, "css-classes", gtk::Widget::NONE);
        l.upcast()
    }
}

impl Table {
    /// `select` reports rows picked by the user, `drop` a dragged row and the row it was dropped before, `activate` a
    /// double click.
    pub fn new(select: impl Fn(BTreeSet<usize>) + 'static, drop: impl Fn(usize, usize) + 'static, activate: impl Fn(usize) + 'static) -> Self {
        let store = gio::ListStore::new::<Row>();
        let selection = gtk::MultiSelection::new(Some(store.clone()));
        let view = gtk::ColumnView::builder().model(&selection).show_row_separators(false).reorderable(false).css_classes(["mission-table", "plan-table"]).build();
        view.update_property(&[gtk::accessible::Property::Label("Mission items")]);
        let drop: OnDrop = Rc::new(drop);
        let column = |title: &str, width: i32, expand: bool, make: Rc<dyn Fn(&gtk::ListItem) -> gtk::Widget>| {
            let f = gtk::SignalListItemFactory::new();
            let drop = drop.clone();
            f.connect_setup(move |_, o| {
                let Some(item) = o.downcast_ref::<gtk::ListItem>() else { return };
                let w = make(item);
                make_movable(&w, item, drop.clone());
                item.set_child(Some(&w));
            });
            let c = gtk::ColumnViewColumn::builder().title(title).factory(&f).expand(expand).resizable(expand).build();
            if width > 0 {
                c.set_fixed_width(width);
            }
            view.append_column(&c);
        };
        column("#", 58, false, Rc::new(text("number", true, true)));
        column("Command", 0, true, Rc::new(text("command", false, false)));
        column("Altitude", 108, false, Rc::new(text("altitude", true, true)));
        column("Distance", 84, false, Rc::new(text("distance", true, true)));
        column("", 36, false, Rc::new(|item| {
            let i = gtk::Image::new();
            let row = item.property_expression_weak("item");
            row.chain_property::<Row>("mark").bind(&i, "icon-name", gtk::Widget::NONE);
            row.chain_property::<Row>("mark-classes").bind(&i, "css-classes", gtk::Widget::NONE);
            row.chain_property::<Row>("problem").bind(&i, "tooltip-text", gtk::Widget::NONE);
            i.upcast()
        }));
        let quiet = Rc::new(Cell::new(false));
        let select: OnSelect = Rc::new(select);
        let q = quiet.clone();
        selection.connect_selection_changed(move |s, _, _| {
            if !q.get() {
                select(picked(s));
            }
        });
        view.connect_activate(move |_, i| activate(i as usize));
        Self { view, store, selection, shown: RefCell::default(), quiet }
    }

    /// Shows these rows. Only what differs is touched.
    pub fn set_rows(&self, rows: Vec<RowText>) {
        let mut shown = self.shown.borrow_mut();
        self.quiet.set(true);
        let (old, new) = (shown.len(), rows.len());
        for (i, (a, b)) in shown.iter().zip(&rows).enumerate() {
            if a != b {
                if let Some(r) = self.store.item(i as u32).and_downcast::<Row>() {
                    r.update(a, b);
                }
            }
        }
        if new > old {
            let more: Vec<Row> = rows[old..].iter().map(|t| {
                let r: Row = glib::Object::new();
                r.update(&RowText::default(), t);
                r
            }).collect();
            self.store.extend_from_slice(&more);
        } else if new < old {
            self.store.splice(new as u32, (old - new) as u32, &[] as &[Row]);
        }
        *shown = rows;
        self.quiet.set(false);
    }

    /// Selects without reporting it. `scroll` brings the last selected row into view.
    pub fn set_selected(&self, rows: &BTreeSet<usize>, scroll: bool) {
        if picked(&self.selection) != *rows {
            self.quiet.set(true);
            let want = gtk::Bitset::new_empty();
            rows.iter().for_each(|i| _ = want.add(*i as u32));
            let all = gtk::Bitset::new_range(0, self.store.n_items());
            self.selection.set_selection(&want, &all);
            self.quiet.set(false);
        }
        if let Some(i) = rows.last().filter(|i| scroll && (**i as u32) < self.store.n_items()) {
            self.view.scroll_to(*i as u32, None, gtk::ListScrollFlags::NONE, None);
        }
    }
    pub fn len(&self) -> usize {
        self.store.n_items() as usize
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn row(&self, i: usize) -> Option<RowText> {
        self.shown.borrow().get(i).cloned()
    }
    /// Selects as a click would, reporting it.
    pub fn click(&self, i: usize) {
        self.selection.select_item(i as u32, true);
    }
}

fn picked(s: &gtk::MultiSelection) -> BTreeSet<usize> {
    let b = s.selection();
    (0..b.size()).map(|n| b.nth(n as u32) as usize).collect()
}

/// Lets a row be dragged by any of its cells, and dropped on another one.
fn make_movable(w: &gtk::Widget, item: &gtk::ListItem, drop: OnDrop) {
    let drag = gtk::DragSource::builder().actions(gdk::DragAction::MOVE).build();
    let i = item.downgrade();
    drag.connect_prepare(move |_, _, _| {
        let n = i.upgrade()?.position();
        // Home stays where it is.
        (n > 0 && n != gtk::INVALID_LIST_POSITION).then(|| gdk::ContentProvider::for_value(&n.to_value()))
    });
    w.add_controller(drag);
    let target = gtk::DropTarget::new(u32::static_type(), gdk::DragAction::MOVE);
    let i = item.downgrade();
    let cell = w.downgrade();
    target.connect_drop(move |_, value, _, y| {
        let (Some(item), Some(cell), Ok(from)) = (i.upgrade(), cell.upgrade(), value.get::<u32>()) else { return false };
        let below = y > f64::from(cell.height()) / 2.0;
        drop(from as usize, item.position() as usize + usize::from(below));
        true
    });
    w.add_controller(target);
}
