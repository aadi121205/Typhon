//! Gyro noise spectrum: one line per axis on a decibel scale, with its peaks.
use gtk::{cairo, prelude::*};
use gtk4 as gtk;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use typhon_logs::{Peak, Spectrum};
use typhon_widgets::Palette;

pub const AXES: [&str; 3] = ["Roll", "Pitch", "Yaw"];
#[allow(clippy::type_complexity)]
#[derive(Clone)]
pub struct SpectrumPlot { pub area: gtk::DrawingArea, data: Rc<RefCell<Option<(Spectrum, [Vec<Peak>; 3])>>>, pointer: Rc<Cell<Option<f64>>> }
const L: f64 = 52.0; const R: f64 = 12.0; const T: f64 = 30.0; const B: f64 = 34.0;
fn db(p: f64) -> f64 { 10.0 * p.max(1e-12).log10() }
fn set(c: &cairo::Context, k: gtk::gdk::RGBA, a: f64) { c.set_source_rgba(k.red() as f64, k.green() as f64, k.blue() as f64, k.alpha() as f64 * a); }
/// Distance between grid lines giving about `n` of them.
pub fn step(span: f64, n: f64) -> f64 { let r = span / n; let p = 10f64.powf(r.log10().floor()); [1.0, 2.0, 5.0, 10.0].into_iter().map(|k| k * p).find(|s| *s >= r).unwrap_or(p * 10.0) }

impl SpectrumPlot {
    pub fn new() -> Self {
        let area = gtk::DrawingArea::builder().hexpand(true).vexpand(true).content_height(220).content_width(300).build(); let s = Self { area, data: Default::default(), pointer: Default::default() };
        { let s2 = s.clone(); s.area.set_draw_func(move |_, c, w, h| s2.draw(c, w as f64, h as f64)); } let m = gtk::EventControllerMotion::new(); { let s2 = s.clone(); m.connect_motion(move |_, x, _| { s2.pointer.set(Some(x)); s2.area.queue_draw(); }); } { let s2 = s.clone(); m.connect_leave(move |_| { s2.pointer.set(None); s2.area.queue_draw(); }); } s.area.add_controller(m); s
    }
    pub fn show(&self, d: Option<(Spectrum, [Vec<Peak>; 3])>) { *self.data.borrow_mut() = d; self.area.queue_draw(); }
    fn draw(&self, c: &cairo::Context, w: f64, h: f64) {
        let p = Palette::current(); set(c, p.panel, 1.0); let _ = c.paint(); let d = self.data.borrow(); let Some((s, peaks)) = d.as_ref() else { return }; let (pw, ph) = (w - L - R, h - T - B); if pw < 20.0 || ph < 20.0 { return; }
        let fmax = s.frequencies_hz.last().copied().unwrap_or(1.0).max(1.0); let (mut lo, mut hi) = (f64::MAX, f64::MIN); for a in &s.psd { for v in a.iter().skip(1) { let v = db(*v); lo = lo.min(v); hi = hi.max(v); } } if lo > hi { return; } lo = lo.max(hi - 90.0); let pad = ((hi - lo) * 0.06).max(1.0); lo -= pad; hi += pad;
        let (x, y) = (|f: f64| L + f / fmax * pw, |v: f64| T + (hi - v.clamp(lo, hi)) / (hi - lo) * ph); c.select_font_face("sans-serif", cairo::FontSlant::Normal, cairo::FontWeight::Normal); c.set_font_size(11.0); let text = |t: &str, x: f64, y: f64, right: bool| { let e = c.text_extents(t).map(|e| e.x_advance()).unwrap_or(0.0); c.move_to(if right { x - e } else { x }, y); let _ = c.show_text(t); e };
        c.set_line_width(1.0); let st = step(hi - lo, ph / 44.0); let mut v = (lo / st).ceil() * st; while v <= hi { set(c, p.line, 0.8); c.move_to(L, y(v).round() + 0.5); c.line_to(w - R, y(v).round() + 0.5); let _ = c.stroke(); set(c, p.dim, 1.0); text(&format!("{v:.0}"), L - 6.0, y(v) + 4.0, true); v += st; }
        let st = step(fmax, pw / 80.0); let mut f = 0.0; while f <= fmax { set(c, p.line, 0.8); c.move_to(x(f).round() + 0.5, T); c.line_to(x(f).round() + 0.5, h - B); let _ = c.stroke(); set(c, p.dim, 1.0); text(&format!("{f:.0}"), x(f) - 8.0, h - B + 14.0, false); f += st; }
        set(c, p.dim, 1.0); text("Frequency (Hz)", w - R, h - 6.0, true); text("dB (deg/s)²/Hz", 6.0, T - 14.0, false); let mut lx = L + 90.0;
        for (i, a) in s.psd.iter().enumerate() { let k = p.series(i).color; set(c, k, 1.0); c.set_line_width(1.5); for (j, v) in a.iter().enumerate().skip(1) { let (px, py) = (x(s.frequencies_hz.get(j).copied().unwrap_or(0.0)), y(db(*v))); if j == 1 { c.move_to(px, py) } else { c.line_to(px, py) } } let _ = c.stroke(); c.rectangle(lx, T - 21.0, 14.0, 4.0); let _ = c.fill(); lx += 20.0; lx += text(AXES[i], lx, T - 14.0, false) + 16.0; }
        let mut used: Vec<(f64, f64, String)> = vec![]; for (i, a) in peaks.iter().enumerate() { for q in a.iter().take(2) { let (px, py) = (x(q.frequency_hz), y(db(q.psd))); set(c, p.series(i).color, 1.0); c.new_path(); c.arc(px, py, 3.5, 0.0, std::f64::consts::TAU); let _ = c.fill(); let t = format!("{:.0} Hz", q.frequency_hz); if used.iter().any(|u| u.2 == t && (u.1 - py).abs() < 40.0) { continue; } let mut ty = py - 8.0; while used.iter().any(|u| (u.0 - px).abs() < 46.0 && (u.1 - ty).abs() < 13.0) { ty -= 13.0; } let ty = ty.max(T + 8.0); set(c, p.text, 1.0); text(&t, px + 5.0, ty, false); used.push((px, ty, t)); } }
        if let Some(px) = self.pointer.get().filter(|x| *x >= L && *x <= w - R) { let f = (px - L) / pw * fmax; let j = s.frequencies_hz.partition_point(|a| *a < f).min(s.frequencies_hz.len().saturating_sub(1)); set(c, p.text, 0.6); c.set_line_width(1.0); c.move_to(px, T); c.line_to(px, h - B); let _ = c.stroke(); set(c, p.text, 1.0); let t = format!("{:.1} Hz   {}", s.frequencies_hz[j], (0..3).map(|i| format!("{} {:.0} dB", AXES[i], db(s.psd[i].get(j).copied().unwrap_or(0.0)))).collect::<Vec<_>>().join("   ")); text(&t, w - R, T - 14.0, true); }
    }
}
#[cfg(test)]
mod tests { #[test] fn steps() { assert_eq!(super::step(100.0, 10.0), 10.0); assert_eq!(super::step(1000.0, 3.0), 500.0); } }
