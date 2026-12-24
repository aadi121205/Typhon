//! Compact state indicator for the top bar.

use crate::math::DASH;
use crate::paint::Paint;
use crate::Level;
use gtk4::{glib, prelude::*, subclass::prelude::*};
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct StatusChip {
        pub label: gtk4::Label,
        pub value: gtk4::Label,
        pub image: gtk4::Image,
        pub shape: OnceCell<Paint>,
        pub level: Cell<Level>,
        /// Level the shape shows: unknown while stale.
        pub drawn: Rc<Cell<Level>>,
        pub stale: Cell<bool>,
        pub shown: RefCell<Option<String>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for StatusChip {
        const NAME: &'static str = "TyphonStatusChip";
        type Type = super::StatusChip;
        type ParentType = gtk4::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_layout_manager_type::<gtk4::BoxLayout>();
            klass.set_css_name("statuschip");
            klass.set_accessible_role(gtk4::AccessibleRole::Status);
        }
    }

    impl ObjectImpl for StatusChip {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.add_css_class("status-chip");
            if let Some(l) = obj.layout_manager().and_downcast::<gtk4::BoxLayout>() {
                l.set_spacing(6);
            }
            let shape = Paint::new((14, 14), (14, 14));
            shape.set_valign(gtk4::Align::Center);
            let level = self.drawn.clone();
            shape.set_draw(move |c, w, h| {
                let l = level.get();
                let s = w.min(h);
                c.level_icon(
                    (w - s) / 2.0,
                    (h - s) / 2.0,
                    s,
                    l,
                    c.pal.level(l),
                    c.pal.panel,
                );
            });
            self.image.set_visible(false);
            self.label.add_css_class("chip-label");
            self.value.add_css_class("chip-value");
            shape.set_parent(&*obj);
            for w in [
                self.image.upcast_ref::<gtk4::Widget>(),
                self.label.upcast_ref(),
                self.value.upcast_ref(),
            ] {
                w.set_parent(&*obj);
            }
            let _ = self.shape.set(shape);
            obj.refresh();
        }

        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for StatusChip {}
}

glib::wrapper! {
    /// Shape, name and value of one thing to watch. The level is told by shape and wording as well as colour.
    pub struct StatusChip(ObjectSubclass<imp::StatusChip>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl StatusChip {
    /// Starts out unknown, showing a dash.
    pub fn new(label: &str) -> Self {
        let chip: Self = glib::Object::new();
        chip.imp().label.set_label(label);
        chip.refresh();
        chip
    }

    /// Changes value and level together. `None` shows a dash and, whatever `level` says, counts as unknown.
    pub fn set_status(&self, value: Option<&str>, level: Level) {
        let imp = self.imp();
        let level = if value.is_none() {
            Level::Unknown
        } else {
            level
        };
        if imp.level.get() == level && imp.shown.borrow().as_deref() == value {
            return;
        }
        imp.level.set(level);
        imp.shown.replace(value.map(str::to_owned));
        self.refresh();
    }

    pub fn level(&self) -> Level {
        self.imp().level.get()
    }

    pub fn set_label(&self, label: &str) {
        self.imp().label.set_label(label);
        self.refresh();
    }

    /// Hides the name where space is short; assistive technology still gets it.
    pub fn set_compact(&self, compact: bool) {
        self.imp().label.set_visible(!compact);
    }

    /// An extra themed icon after the level shape.
    pub fn set_icon_name(&self, name: Option<&str>) {
        self.imp().image.set_icon_name(name);
        self.imp().image.set_visible(name.is_some());
    }

    /// Greys the chip and strikes out the value: this is the last known state, not the present one.
    pub fn set_stale(&self, stale: bool) {
        if self.imp().stale.replace(stale) != stale {
            self.refresh();
        }
    }

    fn refresh(&self) {
        let imp = self.imp();
        let (level, stale) = (imp.level.get(), imp.stale.get());
        imp.drawn.set(if stale { Level::Unknown } else { level });
        for l in Level::ALL {
            self.remove_css_class(l.css_class());
        }
        self.add_css_class(if stale { "dim" } else { level.css_class() });
        if stale {
            self.add_css_class("stale");
        } else {
            self.remove_css_class("stale");
        }
        let shown = imp.shown.borrow();
        let value = shown.as_deref().unwrap_or(DASH);
        imp.value.set_label(value);
        let state = if stale {
            "out of date"
        } else {
            level.describe()
        };
        let spoken = if shown.is_some() { value } else { "no data" };
        let text = format!("{}: {spoken}, {state}", imp.label.label());
        self.update_property(&[gtk4::accessible::Property::Label(&text)]);
        if let Some(s) = imp.shape.get() {
            s.queue_draw();
        }
    }
}
