//! Helpers for the driving examples: find widgets by name, wait, take pictures. Output goes to $OUT.
#![allow(dead_code)]
use gtk4::{glib, prelude::*};
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};
use typhon_ui::Ctx;
thread_local! { static BAD: Cell<u32> = const { Cell::new(0) }; }
pub fn out(n: &str) -> String { let d = std::env::var("OUT").unwrap_or_else(|_| "/tmp".into()); let _ = std::fs::create_dir_all(&d); format!("{d}/{n}") }
pub fn check(ok: bool, what: &str) { println!("{} {what}", if ok { "ok  " } else { "FAIL" }); if !ok { BAD.with(|b| b.set(b.get() + 1)); } }
pub fn finish() { println!("{} failed", BAD.with(|b| b.get())); }
pub fn all(w: &gtk4::Widget, f: &mut dyn FnMut(&gtk4::Widget) -> bool) -> Option<gtk4::Widget> { if f(w) { return Some(w.clone()); } let mut c = w.first_child(); while let Some(x) = c { if let Some(r) = all(&x, f) { return Some(r); } c = x.next_sibling(); } None }
pub fn find(w: &impl IsA<gtk4::Widget>, name: &str) -> Option<gtk4::Widget> { all(w.upcast_ref(), &mut |x| x.widget_name() == name) }
/// Text of every visible label.
pub fn labels(w: &impl IsA<gtk4::Widget>) -> Vec<String> { let mut v = vec![]; all(w.upcast_ref(), &mut |x| { if let Some(l) = x.downcast_ref::<gtk4::Label>() { if l.is_mapped() { v.push(l.text().to_string()); } } false }); v }
pub fn click(w: &impl IsA<gtk4::Widget>, name: &str) { match find(w, name) { Some(b) => match b.downcast_ref::<gtk4::Button>() { Some(b) if b.is_sensitive() => b.emit_clicked(), _ => check(false, &format!("{name} can be clicked")) }, None => check(false, &format!("{name} exists")) } }
pub async fn pause(s: f64) { glib::timeout_future(Duration::from_secs_f64(s)).await }
pub async fn until(s: f64, f: impl Fn() -> bool) -> bool { let t = Instant::now(); while t.elapsed().as_secs_f64() < s { if f() { return true; } glib::timeout_future(Duration::from_millis(10)).await; } f() }
/// Wait until the next frame has been painted; returns the time from layout to the end of painting in ms.
pub async fn frame(w: &impl IsA<gtk4::Widget>) -> f64 {
    let Some(c) = w.frame_clock() else { return 0.0 }; let (tx, rx) = futures_channel(); let start = Rc::new(Cell::new(None::<Instant>)); let s2 = start.clone(); let tx = Cell::new(Some(tx));
    let a = c.connect_layout(move |_| if s2.get().is_none() { s2.set(Some(Instant::now())) }); let b = c.connect_after_paint(move |_| if let Some(t) = start.get() { if let Some(tx) = tx.take() { tx.set(Some(t.elapsed().as_secs_f64() * 1e3)); } });
    c.request_phase(gtk4::gdk::FrameClockPhase::PAINT | gtk4::gdk::FrameClockPhase::LAYOUT); w.queue_draw(); let t = Instant::now(); while rx.get().is_none() && t.elapsed().as_millis() < 1000 { glib::timeout_future(Duration::from_millis(1)).await; } c.disconnect(a); c.disconnect(b); rx.get().unwrap_or(f64::NAN)
}
type Slot = Rc<Cell<Option<f64>>>;
fn futures_channel() -> (Slot, Slot) { let s: Slot = Default::default(); (s.clone(), s) }
pub fn report(what: &str, mut v: Vec<f64>) { v.retain(|x| x.is_finite()); v.sort_by(f64::total_cmp); if v.is_empty() { return println!("{what}: no samples"); } println!("{what}: median {:.2} ms, 95% {:.2} ms, max {:.2} ms ({} samples)", v[v.len() / 2], v[v.len() * 95 / 100], v[v.len() - 1], v.len()); }
pub fn shot(ctx: &Ctx, name: &str) {
    let w = &ctx.window; let p = gtk4::WidgetPaintable::new(Some(w)); let s = gtk4::Snapshot::new(); p.snapshot(&s, w.width() as f64, w.height() as f64); if let (Some(n), Some(r)) = (s.to_node(), w.renderer()) { let _ = r.render_texture(n, None).save_to_png(out(&format!("{name}.png"))); }
}
