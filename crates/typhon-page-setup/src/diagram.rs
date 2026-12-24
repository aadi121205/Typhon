//! Drawing of a multicopter from above: motor numbers, direction of rotation and test order.
use crate::frames_data::M;
use crate::logic::motor_letter;
use gtk4 as gtk;
use gtk::{cairo, gdk, prelude::*};
use std::cell::Cell;
use std::rc::Rc;
use typhon_widgets::Palette;

#[derive(Clone)]
pub struct Diagram { pub area: gtk::DrawingArea, layout: Rc<Cell<Option<&'static [M]>>>, active: Rc<Cell<Option<u8>>> }
impl Diagram {
    /// `letters`: also show the test order (A, B ...), which the motor test uses.
    pub fn new(size: i32, letters: bool) -> Self {
        let area = gtk::DrawingArea::builder().content_width(size).content_height(size).halign(gtk::Align::Center).valign(gtk::Align::Center).accessible_role(gtk::AccessibleRole::Img).build(); let layout: Rc<Cell<Option<&'static [M]>>> = Default::default(); let active: Rc<Cell<Option<u8>>> = Default::default();
        { let (l, a) = (layout.clone(), active.clone()); area.set_draw_func(move |_, c, w, h| if let Some(m) = l.get() { draw(c, w as f64, h as f64, m, a.get(), letters); }); }
        let w = area.downgrade(); let id = libadwaita::StyleManager::default().connect_dark_notify(move |_| if let Some(a) = w.upgrade() { a.queue_draw(); }); let id = Cell::new(Some(id)); area.connect_destroy(move |_| if let Some(i) = id.take() { libadwaita::StyleManager::default().disconnect(i); });
        Self { area, layout, active }
    }
    pub fn set(&self, m: Option<&'static [M]>) { self.layout.set(m); self.area.set_visible(m.is_some()); let t = m.map(describe).unwrap_or_default(); self.area.update_property(&[gtk::accessible::Property::Label(&t)]); self.area.queue_draw(); }
    /// Highlight the motor at this place in the test order.
    pub fn set_active(&self, order: Option<u8>) { if self.active.replace(order) != order { self.area.queue_draw(); } }
}
fn describe(m: &[M]) -> String { m.iter().map(|m| format!("motor {} {} {}", m.0, place(m), spin(m.3))).collect::<Vec<_>>().join(", ") }
/// Where a motor sits, in words.
pub fn place(m: &M) -> String { let fb = if m.2 > 0.25 { "front" } else if m.2 < -0.25 { "back" } else { "" }; let lr = if m.1 > 0.25 { "right" } else if m.1 < -0.25 { "left" } else { "" }; let t = format!("{fb} {lr}"); let t = t.trim(); if t.is_empty() { "centre".into() } else { t.into() } }
pub fn spin(s: i8) -> &'static str { match s { 1 => "counter-clockwise", -1 => "clockwise", _ => "either way" } }

fn colour(c: &cairo::Context, r: gdk::RGBA, a: f64) { c.set_source_rgba(r.red() as f64, r.green() as f64, r.blue() as f64, a); }
fn text(c: &cairo::Context, t: &str, x: f64, y: f64, px: f64, bold: bool) { c.select_font_face("Sans", cairo::FontSlant::Normal, if bold { cairo::FontWeight::Bold } else { cairo::FontWeight::Normal }); c.set_font_size(px); if let Ok(e) = c.text_extents(t) { c.move_to(x - e.width() / 2.0 - e.x_bearing(), y - e.height() / 2.0 - e.y_bearing()); let _ = c.show_text(t); } }

fn draw(c: &cairo::Context, w: f64, h: f64, motors: &[M], active: Option<u8>, letters: bool) {
    let p = Palette::current(); let size = w.min(h); let n = motors.len() as f64; let far = motors.iter().map(|m| (m.1 as f64).hypot(m.2 as f64)).fold(0.01, f64::max);
    let coaxial = |i: usize| motors[..i].iter().any(|o| (o.1 - motors[i].1).abs() < 0.05 && (o.2 - motors[i].2).abs() < 0.05); let coax = (0..motors.len()).any(coaxial);
    let r = (size * if coax { 0.092 } else if n > 8.0 { 0.085 } else if n > 4.0 { 0.115 } else { 0.15 }).max(7.0); let arm = size / 2.0 - r * if coax { 3.5 } else { 1.32 } - 4.0; let (cx, cy) = (w / 2.0, h / 2.0);
    c.set_line_cap(cairo::LineCap::Round);
    for m in motors { colour(c, p.line, 1.0); c.set_line_width(size * 0.022); c.move_to(cx, cy); c.line_to(cx + m.1 as f64 / far * arm, cy - m.2 as f64 / far * arm); let _ = c.stroke(); }
    // Body with an arrow to the front.
    let b = size * 0.085; colour(c, p.raised, 1.0); c.arc(cx, cy, b, 0.0, std::f64::consts::TAU); let _ = c.fill_preserve(); colour(c, p.dim, 1.0); c.set_line_width(1.0); let _ = c.stroke();
    colour(c, p.danger, 1.0); c.move_to(cx, cy - b * 0.75); c.line_to(cx - b * 0.5, cy + b * 0.35); c.line_to(cx + b * 0.5, cy + b * 0.35); c.close_path(); let _ = c.fill();
    for (i, m) in motors.iter().enumerate() {
        let (ux, uy) = (m.1 as f64 / far, -m.2 as f64 / far); let len = ux.hypot(uy).max(0.01); let out = if coaxial(i) { r * 2.15 } else { 0.0 }; let (x, y) = (cx + ux * arm + ux / len * out, cy + uy * arm + uy / len * out); let on = active == Some(m.4); let col = match m.3 { 1 => p.accent, -1 => p.ok, _ => p.dim };
        colour(c, if on { p.warn } else { p.panel }, 1.0); c.arc(x, y, r, 0.0, std::f64::consts::TAU); let _ = c.fill_preserve(); colour(c, col, 1.0); c.set_line_width((r * 0.13).max(1.5));
        if m.3 == 0 { let _ = c.stroke(); } else {
            // Open ring with an arrow head that shows the direction of rotation.
            c.new_path(); let (a0, a1) = (-0.35f64, -0.35 + 5.4); c.arc(x, y, r, a0, a1); let _ = c.stroke(); let (at, dir) = if m.3 < 0 { (a1, 1.0) } else { (a0, -1.0) }; let (hx, hy) = (x + r * at.cos(), y + r * at.sin()); let (tx, ty) = (-at.sin() * dir, at.cos() * dir); let k = r * 0.42; c.move_to(hx + tx * k, hy + ty * k); c.line_to(hx + at.cos() * k * 0.7, hy + at.sin() * k * 0.7); c.line_to(hx - at.cos() * k * 0.7, hy - at.sin() * k * 0.7); c.close_path(); let _ = c.fill();
        }
        colour(c, if on { p.on_fill } else { p.text }, 1.0); let t = if letters { format!("{}{}", motor_letter(m.4), m.0) } else { m.0.to_string() }; text(c, &t, x, y, r * if letters { 0.78 } else { 1.0 }, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn words() { let q = crate::logic::layout(1, 1).unwrap(); assert_eq!((place(&q[0]).as_str(), spin(q[0].3)), ("front right", "counter-clockwise")); assert_eq!(place(&q[1]), "back left"); assert_eq!(place(&crate::logic::layout(1, 0).unwrap()[2]), "front"); }
}
