//! Legend of toggle buttons shared by the plots. Real buttons, so they work by keyboard and with a screen reader.

use crate::draw::Font;
use crate::paint::Paint;
use crate::plotdraw;
use gtk4::prelude::*;
use libadwaita as adw;
use std::cell::RefCell;
use std::rc::Rc;

struct Item {
    button: gtk4::ToggleButton,
    value: Paint,
    text: Rc<RefCell<String>>,
}

/// Height of one line of entries, and the space below the legend.
const ROW: i32 = 30;
const GAP: i32 = 4;

pub struct Legend {
    pub root: gtk4::ScrolledWindow,
    wrap: adw::WrapBox,
    items: RefCell<Vec<Item>>,
}

impl Default for Legend {
    fn default() -> Self {
        let wrap = adw::WrapBox::builder()
            .child_spacing(4)
            .line_spacing(4)
            .build();
        let root = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .child(&wrap)
            .css_classes(["plot-legend"])
            .visible(false)
            .build();
        Self {
            root,
            wrap,
            items: RefCell::default(),
        }
    }
}

impl Legend {
    fn height(&self, width: i32) -> i32 {
        if self.root.is_visible() {
            self.wrap.measure(gtk4::Orientation::Vertical, width).1 + GAP
        } else {
            0
        }
    }

    /// Size request of a plot made of this legend above `canvas`.
    pub fn measure(
        &self,
        canvas: &Paint,
        orientation: gtk4::Orientation,
        for_size: i32,
    ) -> (i32, i32, i32, i32) {
        let (min, natural, ..) = canvas.measure(orientation, -1);
        if orientation == gtk4::Orientation::Horizontal {
            let own = self.wrap.measure(orientation, -1).0;
            return (min.max(own), natural.max(own), -1, -1);
        }
        let row = if self.root.is_visible() { ROW + GAP } else { 0 };
        (
            min + row,
            natural + self.height(if for_size < 0 { 600 } else { for_size }),
            -1,
            -1,
        )
    }

    /// Gives the legend the height it needs, up to a third of the plot; beyond that it scrolls.
    pub fn allocate(&self, canvas: &Paint, width: i32, height: i32) {
        let legend = self
            .height(width)
            .min((height / 3).max(ROW + GAP))
            .min(height);
        if self.root.is_visible() {
            // GTK wants every visible child measured before it is given a size.
            self.root.measure(gtk4::Orientation::Vertical, width);
            self.root.allocate(width, (legend - GAP).max(0), -1, None);
        }
        canvas.measure(gtk4::Orientation::Vertical, width);
        let down =
            gtk4::gsk::Transform::new().translate(&gtk4::graphene::Point::new(0.0, legend as f32));
        canvas.allocate(width, height - legend, -1, Some(down));
    }

    /// Adds the entry for series `index`. `on_toggle` hears about clicks and [`Legend::set_active`].
    pub fn add(&self, index: usize, name: &str, note: &str, on_toggle: impl Fn(bool) + 'static) {
        let swatch = Paint::new((18, 12), (18, 12));
        swatch.set_valign(gtk4::Align::Center);
        let on = Rc::new(std::cell::Cell::new(true));
        let state = on.clone();
        swatch.set_draw(move |c, w, h| {
            if state.get() {
                plotdraw::swatch(c, 0.0, h / 2.0, w, c.pal.series(index));
            } else {
                c.frame(0.0, h / 2.0 - 3.0, w, 6.0, 1.0, c.pal.dim);
            }
        });
        let label = gtk4::Label::builder()
            .label(name)
            .ellipsize(gtk4::pango::EllipsizeMode::Middle)
            .max_width_chars(24);
        // Drawn rather than a label: a label would lay the window out again with every new number.
        let value = Paint::new((62, 16), (62, 16));
        value.set_visible(false);
        let text = Rc::new(RefCell::new(String::new()));
        let shown = text.clone();
        value.set_draw(move |c, w, h| {
            c.text_fit(
                Font::mono(12.0),
                &shown.borrow(),
                w,
                h / 2.0,
                1.0,
                0.5,
                w,
                c.pal.text,
            );
        });
        let content = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        content.append(&swatch);
        content.append(&label.build());
        if !note.is_empty() {
            content.append(
                &gtk4::Label::builder()
                    .label(note)
                    .css_classes(["dim"])
                    .build(),
            );
        }
        content.append(&value);
        let button = gtk4::ToggleButton::builder()
            .child(&content)
            .active(true)
            .build();
        button.set_tooltip_text(Some(&format!("Show or hide {name}")));
        button.update_property(&[gtk4::accessible::Property::Label(name)]);
        button.connect_toggled(move |b| {
            on.set(b.is_active());
            swatch.queue_draw();
            on_toggle(b.is_active());
        });
        self.wrap.append(&button);
        self.items.borrow_mut().push(Item {
            button,
            value,
            text,
        });
        self.root.set_visible(true);
    }

    pub fn set_value(&self, index: usize, text: &str) {
        if let Some(i) = self.items.borrow().get(index) {
            if *i.text.borrow() != text {
                text.clone_into(&mut i.text.borrow_mut());
                i.value.set_visible(true);
                i.value.queue_draw();
            }
        }
    }

    pub fn set_active(&self, index: usize, active: bool) {
        let button = self.items.borrow().get(index).map(|i| i.button.clone());
        if let Some(b) = button {
            b.set_active(active);
        }
    }

    pub fn clear(&self) {
        for i in self.items.take() {
            self.wrap.remove(&i.button);
        }
        self.root.set_visible(false);
    }
}
