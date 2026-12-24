//! PWM bars for radio calibration and servo outputs.

use crate::draw::{Canvas, Font, TextCache};
use crate::math::DASH;
use crate::palette::alpha;
use crate::Palette;
use gtk4::{glib, prelude::*, subclass::prelude::*};
use std::cell::{Cell, RefCell};

/// Most channels shown.
pub const MAX_CHANNELS: usize = 32;

/// One channel, in microseconds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServoChannel {
    pub number: u8,
    /// Function or stick name; may be empty.
    pub label: String,
    pub value: Option<u16>,
    pub min: Option<u16>,
    pub trim: Option<u16>,
    pub max: Option<u16>,
    pub reversed: bool,
}

const ROW_MIN: i32 = 20;
const ROW_NATURAL: i32 = 26;

/// Columns for `n` rows at this width, so that bars stay long enough to read.
fn columns(width: i32, n: usize) -> usize {
    ((width / 280).clamp(1, 4) as usize)
        .min(n.div_ceil(4))
        .max(1)
}

fn fraction(v: u16, range: (u16, u16)) -> f32 {
    ((v as f32 - range.0 as f32) / (range.1 as f32 - range.0 as f32)).clamp(0.0, 1.0)
}

/// True when a value lies beyond its own limits.
fn outside(c: &ServoChannel) -> bool {
    match (c.value, c.min, c.max) {
        (Some(v), min, max) => min.is_some_and(|m| v < m) || max.is_some_and(|m| v > m),
        _ => false,
    }
}

mod imp {
    use super::*;

    pub struct ServoBars {
        pub channels: RefCell<Vec<ServoChannel>>,
        pub range: Cell<(u16, u16)>,
        pub stale: Cell<bool>,
        pub cache: TextCache,
    }

    impl Default for ServoBars {
        fn default() -> Self {
            Self {
                channels: RefCell::default(),
                range: Cell::new((800, 2200)),
                stale: Cell::new(false),
                cache: TextCache::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ServoBars {
        const NAME: &'static str = "TyphonServoBars";
        type Type = super::ServoBars;
        type ParentType = gtk4::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("servobars");
            klass.set_accessible_role(gtk4::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for ServoBars {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj()
                .update_property(&[gtk4::accessible::Property::Label("Channel values")]);
        }
    }

    impl WidgetImpl for ServoBars {
        fn request_mode(&self) -> gtk4::SizeRequestMode {
            gtk4::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk4::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            if orientation == gtk4::Orientation::Horizontal {
                return (240, 560, -1, -1);
            }
            let n = self.channels.borrow().len().max(1);
            // Without a width, answer for the widest layout: that is the least height there can be.
            let width = if for_size < 0 { i32::MAX } else { for_size };
            let rows = n.div_ceil(columns(width, n)) as i32;
            (rows * ROW_MIN, rows * ROW_NATURAL, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let obj = self.obj();
            let (w, h) = (obj.width() as f32, obj.height() as f32);
            let c = Canvas {
                s: snapshot,
                cache: &self.cache,
                widget: obj.upcast_ref(),
                pal: Palette::current(),
            };
            let channels = self.channels.borrow();
            if channels.is_empty() {
                c.text_fit(
                    Font::sans(13.0),
                    "No channels",
                    w / 2.0,
                    h / 2.0,
                    0.5,
                    0.5,
                    w,
                    c.pal.dim,
                );
                return;
            }
            let cols = columns(obj.width(), channels.len());
            let rows = channels.len().div_ceil(cols);
            let gap = 20.0;
            let col_w = (w - gap * (cols - 1) as f32) / cols as f32;
            let row_h = (h / rows as f32).min(34.0);
            let label_w = if channels.iter().all(|c| c.label.is_empty()) {
                0.0
            } else {
                (col_w * 0.28).min(120.0)
            };
            for (i, ch) in channels.iter().enumerate() {
                let x = (i / rows) as f32 * (col_w + gap);
                self.row(&c, ch, x, (i % rows) as f32 * row_h, col_w, row_h, label_w);
            }
        }

        fn system_setting_changed(&self, setting: &gtk4::SystemSetting) {
            self.parent_system_setting_changed(setting);
            self.cache.clear();
            self.obj().queue_draw();
        }
    }

    impl ServoBars {
        #[allow(clippy::too_many_arguments)]
        fn row(&self, c: &Canvas, ch: &ServoChannel, x: f32, y: f32, w: f32, h: f32, label_w: f32) {
            let p = &c.pal;
            let (range, stale) = (self.range.get(), self.stale.get());
            let mono = Font::mono(12.0);
            let mid = y + h / 2.0;
            let ink = if stale || ch.value.is_none() {
                p.dim
            } else {
                p.text
            };
            c.text(mono, &ch.number.to_string(), x + 18.0, mid, 1.0, 0.5, p.dim);
            if label_w > 0.0 {
                c.text_fit(
                    Font::sans(12.0),
                    &ch.label,
                    x + 26.0,
                    mid,
                    0.0,
                    0.5,
                    label_w - 8.0,
                    p.text,
                );
            }
            let bx = x + 26.0 + label_w;
            let bw = w - 26.0 - label_w - 52.0;
            let bh = (h - 8.0).clamp(8.0, 16.0);
            let by = mid - bh / 2.0;
            let at = |v: u16| bx + 1.0 + fraction(v, range) * (bw - 2.0);
            c.panel(bx, by, bw, bh, p.bg, p.line);
            if let (Some(a), Some(b)) = (ch.min, ch.max) {
                let (a, b) = (at(a.min(b)), at(a.max(b)));
                c.fill(a, by + 1.0, b - a, bh - 2.0, p.line);
            }
            let bad = outside(ch) && !stale;
            if let Some(v) = ch.value {
                // From trim, so that the direction of deflection shows; from the left when there is no trim.
                let from = ch.trim.map_or(bx + 1.0, at);
                let to = at(v);
                let fill = match () {
                    _ if stale => alpha(p.dim, 0.5),
                    _ if bad => p.warn,
                    _ => p.accent,
                };
                c.fill(from.min(to), by + 3.0, (to - from).abs(), bh - 6.0, fill);
                c.fill(to - 1.5, by, 3.0, bh, if stale { p.dim } else { p.text });
            }
            if let Some(t) = ch.trim {
                // Trim: a triangle above, distinct from the limit lines.
                let t = at(t);
                c.polygon(
                    &[(t - 4.0, by - 3.0), (t + 4.0, by - 3.0), (t, by + 3.0)],
                    p.dim,
                );
            }
            for m in [ch.min, ch.max].into_iter().flatten() {
                c.fill(at(m) - 1.0, by - 3.0, 2.0, bh + 6.0, p.dim);
            }
            let text = ch.value.map_or(DASH.into(), |v| v.to_string());
            c.text(mono, &text, x + w - 14.0, mid, 1.0, 0.5, ink);
            if bad {
                c.text(mono, "!", x + w - 3.0, mid, 1.0, 0.5, p.warn);
            } else if ch.reversed {
                c.text(Font::mono(11.0), "R", x + w - 3.0, mid, 1.0, 0.5, p.dim);
            }
        }
    }
}

glib::wrapper! {
    /// Up to 32 channels as bars with limit lines and a trim marker. `R` marks a reversed channel and `!` a value
    /// beyond its limits. Lays itself out in one to four columns; put it in a scrolled window where height is short.
    pub struct ServoBars(ObjectSubclass<imp::ServoBars>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl Default for ServoBars {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl ServoBars {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the channels; those beyond [`MAX_CHANNELS`] are ignored.
    pub fn set_channels(&self, channels: &[ServoChannel]) {
        let channels = &channels[..channels.len().min(MAX_CHANNELS)];
        let mut now = self.imp().channels.borrow_mut();
        if *now == channels {
            return;
        }
        let resize = now.len() != channels.len();
        channels.clone_into(&mut now);
        drop(now);
        if resize {
            self.queue_resize();
        } else {
            self.queue_draw();
        }
    }

    /// Ends of the scale in microseconds; default 800 to 2200.
    pub fn set_scale(&self, min: u16, max: u16) {
        if max > min {
            self.imp().range.set((min, max));
            self.queue_draw();
        }
    }

    pub fn set_stale(&self, stale: bool) {
        if self.imp().stale.replace(stale) != stale {
            self.queue_draw();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_count() {
        assert_eq!(columns(320, 32), 1);
        assert_eq!(columns(700, 32), 2);
        assert_eq!(columns(1900, 32), 4);
        assert_eq!(columns(1900, 4), 1);
        assert_eq!(columns(0, 0), 1);
    }

    #[test]
    fn limits() {
        let mut c = ServoChannel {
            value: Some(1000),
            min: Some(1100),
            max: Some(1900),
            ..Default::default()
        };
        assert!(outside(&c));
        c.value = Some(1500);
        assert!(!outside(&c));
        c.value = None;
        assert!(!outside(&c));
        assert_eq!(fraction(0, (800, 2200)), 0.0);
        assert_eq!(fraction(1500, (800, 2200)), 0.5);
    }
}
