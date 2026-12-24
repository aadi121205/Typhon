//! A bare widget whose drawing and size are supplied by closures. The composite widgets are built from it.

use crate::draw::{Canvas, TextCache};
use crate::Palette;
use gtk4::{glib, prelude::*, subclass::prelude::*};
use std::cell::{Cell, RefCell};

type DrawFn = Box<dyn Fn(&Canvas, f32, f32)>;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Paint {
        pub cache: TextCache,
        pub draw: RefCell<Option<DrawFn>>,
        pub min: Cell<(i32, i32)>,
        pub natural: Cell<(i32, i32)>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Paint {
        const NAME: &'static str = "TyphonPaint";
        type Type = super::Paint;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for Paint {}

    impl WidgetImpl for Paint {
        fn measure(&self, orientation: gtk4::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let (m, n) = (self.min.get(), self.natural.get());
            let (m, n) = if orientation == gtk4::Orientation::Horizontal {
                (m.0, n.0)
            } else {
                (m.1, n.1)
            };
            (m, n.max(m), -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let w = self.obj();
            let (width, height) = (w.width() as f32, w.height() as f32);
            if width < 1.0 || height < 1.0 {
                return;
            }
            if let Some(draw) = &*self.draw.borrow() {
                let c = Canvas {
                    s: snapshot,
                    cache: &self.cache,
                    widget: w.upcast_ref(),
                    pal: Palette::current(),
                };
                draw(&c, width, height);
            }
        }

        fn system_setting_changed(&self, setting: &gtk4::SystemSetting) {
            self.parent_system_setting_changed(setting);
            self.cache.clear();
            self.obj().queue_draw();
        }
    }
}

glib::wrapper! {
    pub struct Paint(ObjectSubclass<imp::Paint>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl Paint {
    pub fn new(min: (i32, i32), natural: (i32, i32)) -> Self {
        let w: Self = glib::Object::new();
        w.imp().min.set(min);
        w.imp().natural.set(natural);
        w
    }

    pub fn set_draw(&self, f: impl Fn(&Canvas, f32, f32) + 'static) {
        self.imp().draw.replace(Some(Box::new(f)));
        self.queue_draw();
    }
}
