//! Drives the RTK base card against a pretend receiver, through the section's own widgets.
//! usage: OUT=dir [W=1280 H=720] TYPHON_CONFIG=scratch.toml drive_rtkbase -c tcp:127.0.0.1:6100
#[path = "../../typhon-page-data/examples/util/mod.rs"] mod util;
use gtk4::{glib, prelude::*};
use std::rc::Rc;
use std::time::Duration;
use typhon_core::rtkbase::{self, sim, Chip};
use typhon_ui::{Ctx, Page};
use util::*;

fn build(ctx: &Rc<Ctx>) -> gtk4::Widget {
    let w = typhon_page_setup::setup::build(ctx); let (c, x) = (ctx.clone(), w.clone());
    glib::spawn_future_local(async move { run(c.clone(), x.clone()).await; finish(); c.window.destroy(); });
    w
}
fn main() -> glib::ExitCode { const P: &[Page] = &[Page { id: "setup", name: "Setup", icon: "preferences-system-symbolic", build }]; typhon_ui::shell::run(P) }

fn label(w: &gtk4::Widget, n: &str) -> String { find(w, n).and_downcast::<gtk4::Label>().map(|l| l.text().to_string()).unwrap_or_default() }
fn entry(w: &gtk4::Widget, n: &str, t: &str) { find(w, n).and_downcast::<gtk4::Entry>().expect(n).set_text(t); }
/// Scroll the section so that a widget is at the top.
async fn show(w: &gtk4::Widget, name: &str) {
    let Some(x) = find(w, name) else { return }; let (mut p, mut outer) = (x.parent(), None); while let Some(q) = p { if let Some(s) = q.downcast_ref::<gtk4::ScrolledWindow>() { outer = Some(s.clone()); } p = q.parent(); }
    if let Some(s) = outer { if let Some(c) = s.child() { if let Some(pt) = x.compute_point(&c, &gtk4::graphene::Point::new(0.0, 0.0)) { s.vadjustment().set_value(s.vadjustment().value() + pt.y() as f64 - 60.0); } } }
    pause(0.4).await;
}

async fn run(ctx: Rc<Ctx>, w: gtk4::Widget) {
    let (port, told) = sim::spawn(Chip::F9, Duration::from_millis(400)).unwrap();
    pause(1.0).await;
    let list: gtk4::ListBox = find(&w, "setup-list").and_downcast().unwrap();
    check(until(30.0, || find(&w, "section:rtk").is_some_and(|r| r.is_sensitive())).await, "RTK section available");
    list.select_row(find(&w, "section:rtk").and_downcast::<gtk4::ListBoxRow>().as_ref()); pause(0.5).await;
    check(label(&w, "rtkb-status") == "Not running.", "idle");
    show(&w, "rtkb-port").await; shot(&ctx, "rtkb-idle");
    entry(&w, "rtkb-port", &format!("tcp:127.0.0.1:{port}"));
    let time: gtk4::SpinButton = find(&w, "rtkb-time").and_downcast().unwrap(); time.set_value(10.0);
    click(&w, "rtkb-start");
    check(until(10.0, || label(&w, "rtkb-status").starts_with("Surveying")).await, &label(&w, "rtkb-status").replace('\n', " | "));
    show(&w, "rtkb-start").await; shot(&ctx, "rtkb-survey");
    check(until(30.0, || label(&w, "rtkb-status").starts_with("Sending corrections") && label(&w, "rtkb-status").contains("1230:")).await, "sending, all message types counted");
    pause(1.2).await; show(&w, "rtkb-status").await; shot(&ctx, "rtkb-sending");
    check(told.lock().unwrap().layers.iter().all(|l| *l == 1), "receiver settings in RAM only");
    entry(&w, "rtkb-name", "Field"); click(&w, "rtkb-save"); pause(0.3).await;
    check(rtkbase::positions(&ctx.config.borrow()).iter().any(|p| p.name == "Field" && (p.lat + 35.36).abs() < 0.1), "surveyed position saved");
    click(&w, "rtkb-stop"); pause(1.3).await; check(label(&w, "rtkb-status") == "Not running.", "stopped");
    let mode: gtk4::DropDown = find(&w, "rtkb-mode").and_downcast().unwrap(); mode.set_selected(1);
    entry(&w, "rtkb-lat", "91"); entry(&w, "rtkb-lon", "1"); entry(&w, "rtkb-height", "1"); click(&w, "rtkb-start"); pause(1.2).await;
    check(label(&w, "rtkb-status") == "Not running.", "impossible latitude refused");
    let saved: gtk4::DropDown = find(&w, "rtkb-saved").and_downcast().unwrap(); saved.set_selected(1); pause(0.2).await;
    check(find(&w, "rtkb-lat").and_downcast::<gtk4::Entry>().is_some_and(|e| e.text().starts_with("-35.3")), "saved position fills the fields");
    click(&w, "rtkb-start");
    check(until(20.0, || label(&w, "rtkb-status").starts_with("Sending corrections")).await, "known position sends without a survey");
    check(told.lock().unwrap().keys.get(&0x20030001) == Some(&2), "receiver in fixed mode");
    show(&w, "rtkb-mode").await; shot(&ctx, "rtkb-fixed");
    click(&w, "rtkb-remove"); pause(0.3).await; check(rtkbase::positions(&ctx.config.borrow()).is_empty(), "saved position removed");
    click(&w, "rtkb-stop");
}
