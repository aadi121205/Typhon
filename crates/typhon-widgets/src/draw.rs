//! Thin drawing layer over `GtkSnapshot` with a cache of laid-out text.

use crate::{Level, Palette};
use gtk4::{gdk::RGBA, graphene, gsk, pango, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

/// Font for digits: monospaced so that readouts do not jitter.
const MONO: &str = "JetBrains Mono, Adwaita Mono, monospace";
const MAX_CACHED_LAYOUTS: usize = 600;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Font {
    quarter_px: u16,
    bold: bool,
    mono: bool,
}

impl Font {
    pub fn mono(px: f32) -> Self {
        Self {
            quarter_px: (px * 4.0).round() as u16,
            bold: true,
            mono: true,
        }
    }
    pub fn sans(px: f32) -> Self {
        Self {
            quarter_px: (px * 4.0).round() as u16,
            bold: false,
            mono: false,
        }
    }
    pub fn bold(self) -> Self {
        Self { bold: true, ..self }
    }
    pub fn px(self) -> f32 {
        self.quarter_px as f32 / 4.0
    }
}

pub struct Text {
    layout: pango::Layout,
    pub w: f32,
    pub h: f32,
}

type ByText = HashMap<Box<str>, Rc<Text>>;

/// Laid-out text kept between frames. Clear it when the style or scale of the widget changes.
#[derive(Default)]
pub struct TextCache {
    map: RefCell<HashMap<Font, ByText>>,
    count: Cell<usize>,
}

impl TextCache {
    pub fn clear(&self) {
        self.map.borrow_mut().clear();
        self.count.set(0);
    }

    pub fn get(&self, widget: &gtk4::Widget, font: Font, text: &str) -> Rc<Text> {
        if let Some(t) = self.map.borrow().get(&font).and_then(|m| m.get(text)) {
            return t.clone();
        }
        if self.count.get() >= MAX_CACHED_LAYOUTS {
            self.clear();
        }
        let layout = widget.create_pango_layout(Some(text));
        let mut desc = widget
            .pango_context()
            .font_description()
            .unwrap_or_default();
        if font.mono {
            desc.set_family(MONO);
        }
        desc.set_absolute_size(font.px() as f64 * pango::SCALE as f64);
        desc.set_weight(if font.bold {
            pango::Weight::Semibold
        } else {
            pango::Weight::Normal
        });
        layout.set_font_description(Some(&desc));
        let (w, h) = layout.size();
        let t = Rc::new(Text {
            layout,
            w: w as f32 / pango::SCALE as f32,
            h: h as f32 / pango::SCALE as f32,
        });
        self.map
            .borrow_mut()
            .entry(font)
            .or_default()
            .insert(text.into(), t.clone());
        self.count.set(self.count.get() + 1);
        t
    }
}

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> graphene::Rect {
    graphene::Rect::new(x, y, w.max(0.0), h.max(0.0))
}

pub fn pt(x: f32, y: f32) -> graphene::Point {
    graphene::Point::new(x, y)
}

/// Draws into a snapshot on behalf of one widget.
pub struct Canvas<'a> {
    pub s: &'a gtk4::Snapshot,
    pub cache: &'a TextCache,
    pub widget: &'a gtk4::Widget,
    pub pal: Palette,
}

impl Canvas<'_> {
    pub fn fill(&self, x: f32, y: f32, w: f32, h: f32, c: RGBA) {
        if w > 0.0 && h > 0.0 {
            self.s.append_color(&c, &rect(x, y, w, h));
        }
    }

    /// A border drawn inside the rectangle.
    pub fn frame(&self, x: f32, y: f32, w: f32, h: f32, lw: f32, c: RGBA) {
        let r = gsk::RoundedRect::from_rect(rect(x, y, w, h), 0.0);
        self.s.append_border(&r, &[lw; 4], &[c; 4]);
    }

    /// A filled box with a border.
    pub fn panel(&self, x: f32, y: f32, w: f32, h: f32, fill: RGBA, line: RGBA) {
        self.fill(x, y, w, h, fill);
        self.frame(x, y, w, h, 1.0, line);
    }

    pub fn polygon(&self, points: &[(f32, f32)], c: RGBA) {
        if let Some(p) = polyline(points, true) {
            self.s.append_fill(&p, gsk::FillRule::Winding, &c);
        }
    }

    pub fn stroke(&self, points: &[(f32, f32)], closed: bool, width: f32, c: RGBA) {
        if let Some(p) = polyline(points, closed) {
            let st = gsk::Stroke::builder(width)
                .line_join(gsk::LineJoin::Round)
                .line_cap(gsk::LineCap::Round)
                .build();
            self.s.append_stroke(&p, &st, &c);
        }
    }

    pub fn disc(&self, x: f32, y: f32, r: f32, c: RGBA) {
        let b = gsk::PathBuilder::new();
        b.add_circle(&pt(x, y), r);
        self.s.append_fill(&b.to_path(), gsk::FillRule::Winding, &c);
    }

    pub fn ring(&self, x: f32, y: f32, r: f32, width: f32, c: RGBA) {
        let b = gsk::PathBuilder::new();
        b.add_circle(&pt(x, y), r);
        self.s
            .append_stroke(&b.to_path(), &gsk::Stroke::new(width), &c);
    }

    pub fn measure(&self, font: Font, text: &str) -> (f32, f32) {
        let t = self.cache.get(self.widget, font, text);
        (t.w, t.h)
    }

    #[allow(clippy::too_many_arguments)]
    /// Text anchored at (x, y); `ax`, `ay` run from 0 (left/top) to 1 (right/bottom).
    pub fn text(&self, font: Font, text: &str, x: f32, y: f32, ax: f32, ay: f32, c: RGBA) -> f32 {
        let t = self.cache.get(self.widget, font, text);
        self.s.save();
        self.s
            .translate(&pt((x - t.w * ax).round(), (y - t.h * ay).round()));
        self.s.append_layout(&t.layout, &c);
        self.s.restore();
        t.w
    }

    /// As `text`, shortened with an ellipsis to fit `max_w`. Returns the drawn width.
    #[allow(clippy::too_many_arguments)]
    pub fn text_fit(
        &self,
        font: Font,
        text: &str,
        x: f32,
        y: f32,
        ax: f32,
        ay: f32,
        max_w: f32,
        c: RGBA,
    ) -> f32 {
        let fitted = self.fit(font, text, max_w);
        if fitted.is_empty() {
            return 0.0;
        }
        self.text(font, &fitted, x, y, ax, ay, c)
    }

    /// Longest prefix of `text` (with an ellipsis if cut) no wider than `max_w`.
    pub fn fit(&self, font: Font, text: &str, max_w: f32) -> String {
        if self.measure(font, text).0 <= max_w {
            return text.to_owned();
        }
        let chars: Vec<char> = text.chars().take(400).collect();
        let (mut lo, mut hi) = (0, chars.len());
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            let s: String = chars[..mid].iter().collect::<String>() + "\u{2026}";
            // Measured without the cache: probes would only fill it with rubbish.
            let l = self.widget.create_pango_layout(Some(&s));
            l.set_font_description(
                self.cache
                    .get(self.widget, font, "x")
                    .layout
                    .font_description()
                    .as_ref(),
            );
            if l.size().0 as f32 / pango::SCALE as f32 <= max_w {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        if lo == 0 {
            return String::new();
        }
        chars[..lo].iter().collect::<String>().trim_end().to_owned() + "\u{2026}"
    }

    /// The shape for a level, in a `size` square with its top left at (x, y).
    pub fn level_icon(&self, x: f32, y: f32, size: f32, level: Level, fill: RGBA, mark: RGBA) {
        let (cx, cy, r) = (x + size / 2.0, y + size / 2.0, size / 2.0);
        let w = (size / 7.0).max(1.2);
        match level {
            Level::Unknown => {
                self.ring(cx, cy, r - w / 2.0, w, fill);
                self.fill(cx - r * 0.4, cy - w / 2.0, r * 0.8, w, fill);
            }
            Level::Ok => {
                self.disc(cx, cy, r, fill);
                let tick = [
                    (cx - r * 0.45, cy + r * 0.05),
                    (cx - r * 0.1, cy + r * 0.4),
                    (cx + r * 0.5, cy - r * 0.35),
                ];
                self.stroke(&tick, false, w, mark);
            }
            Level::Warn => {
                self.polygon(&[(cx, y), (x + size, y + size), (x, y + size)], fill);
                self.fill(cx - w / 2.0, y + size * 0.36, w, size * 0.32, mark);
                self.fill(cx - w / 2.0, y + size * 0.76, w, w, mark);
            }
            Level::Danger => {
                self.fill(x, y, size, size, fill);
                let d = r * 0.45;
                self.stroke(&[(cx - d, cy - d), (cx + d, cy + d)], false, w, mark);
                self.stroke(&[(cx - d, cy + d), (cx + d, cy - d)], false, w, mark);
            }
        }
    }
}

pub fn polyline(points: &[(f32, f32)], closed: bool) -> Option<gsk::Path> {
    let (first, rest) = points.split_first()?;
    let b = gsk::PathBuilder::new();
    b.move_to(first.0, first.1);
    for p in rest {
        b.line_to(p.0, p.1);
    }
    if closed {
        b.close();
    }
    Some(b.to_path())
}
