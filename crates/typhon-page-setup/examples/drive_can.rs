//! Drives the DroneCAN section against a simulator with devices on its CAN bus, through its own widgets.
//! usage: OUT=dir [FW=firmware.bin] [ENABLE=1] drive_can -c tcp:127.0.0.1:6070
#[path = "../../typhon-page-data/examples/util/mod.rs"] mod util;
use gtk4::prelude::*;
use std::rc::Rc;
use typhon_ui::{Ctx, Page};
use util::*;

fn build(ctx: &Rc<Ctx>) -> gtk4::Widget {
    let w = typhon_page_setup::setup::build(ctx); let (c, w2) = (ctx.clone(), w.clone());
    gtk4::glib::spawn_future_local(async move { drive(c.clone(), w2).await; finish(); c.window.destroy(); }); w
}
fn main() -> gtk4::glib::ExitCode { const P: &[Page] = &[Page { id: "setup", name: "Setup", icon: "preferences-system-symbolic", build }]; typhon_ui::shell::run(P) }

fn text(w: &gtk4::Widget, n: &str) -> String { find(w, n).and_downcast::<gtk4::Label>().map(|l| l.text().to_string()).unwrap_or_default() }
fn mapped(w: &gtk4::Widget, n: &str) -> bool { find(w, n).is_some_and(|x| x.is_mapped()) }
fn sensitive(w: &gtk4::Widget, n: &str) -> bool { find(w, n).is_some_and(|x| x.is_mapped() && x.is_sensitive()) }
/// Presses a button of an open dialog.
fn dialog(ctx: &Ctx, t: &str) -> bool { let mut hit = None; all(ctx.window.upcast_ref(), &mut |x| { if let Some(b) = x.downcast_ref::<gtk4::Button>() { if b.label().as_deref() == Some(t) && b.is_mapped() { hit = Some(b.clone()); } } false }); if let Some(b) = &hit { b.emit_clicked(); } hit.is_some() }
fn entry(w: &gtk4::Widget, n: &str) -> Option<gtk4::Entry> { find(w, n).and_downcast() }
fn select(w: &gtk4::Widget, id: u8) { if let (Some(l), Some(r)) = (find(w, "can-nodes").and_downcast::<gtk4::ListBox>(), find(w, &format!("can-node:{id}")).and_downcast::<gtk4::ListBoxRow>()) { l.select_row(Some(&r)); } }
/// Scrolls the section so that `n` is visible.
async fn show(w: &gtk4::Widget, n: &str) {
    let Some(x) = find(w, n) else { return }; let Some(s) = x.ancestor(gtk4::ScrolledWindow::static_type()).and_downcast::<gtk4::ScrolledWindow>() else { return };
    let mut s = s; while let Some(o) = s.parent().and_then(|p| p.ancestor(gtk4::ScrolledWindow::static_type())).and_downcast::<gtk4::ScrolledWindow>() { s = o; }
    if let Some(p) = x.compute_point(&s.child().unwrap(), &gtk4::graphene::Point::new(0.0, 0.0)) { s.vadjustment().set_value(p.y() as f64 - 60.0); } pause(0.3).await;
}

async fn drive(ctx: Rc<Ctx>, w: gtk4::Widget) {
    let list: gtk4::ListBox = find(&w, "setup-list").and_downcast().unwrap();
    let row = find(&w, "section:can").and_downcast::<gtk4::ListBoxRow>().unwrap();
    check(until(25.0, || row.is_sensitive() && row.is_visible()).await, "parameters read, section offered");
    list.select_row(Some(&row)); pause(1.0).await;
    if std::env::var("ENABLE").is_ok() {
        check(text(&w, "can-status").contains("switched off"), &format!("says it is off: {}", text(&w, "can-status"))); shot(&ctx, "can-off");
        click(&w, "can-enable"); check(until(10.0, || mapped(&w, "reboot-now")).await, "written, and a restart is asked for"); shot(&ctx, "can-enabled");
        let v = ctx.vehicle().unwrap(); check(v.read_param("CAN_P1_DRIVER").is_ok_and(|p| p.value == 1.0), "CAN_P1_DRIVER is 1 on the vehicle"); return;
    }
    check(until(15.0, || mapped(&w, "can-node:42") && mapped(&w, "can-node:43")).await, "devices listed");
    pause(2.0).await; select(&w, 42); pause(0.6).await; check(until(8.0, || mapped(&w, "can-read")).await, "device 42 shown"); shot(&ctx, "can-list");
    click(&w, "can-read"); check(until(15.0, || mapped(&w, "can-params")).await, "parameters read"); pause(0.5).await;
    let Some(e) = entry(&w, "can-entry:GPS_RATE_MS") else { return check(false, "parameter editors") };
    check(!sensitive(&w, "can-write"), "write is off with nothing changed");
    e.set_text("9999"); pause(0.5).await; check(!sensitive(&w, "can-write") && e.has_css_class("error"), &format!("out of range is refused: {}", text(&w, "can-changes")));
    e.set_text("100"); let s = entry(&w, "can-entry:COMPASS_SCALE").unwrap(); s.set_text("1.1"); pause(0.5).await; check(sensitive(&w, "can-write") && text(&w, "can-changes").starts_with("2 changes"), &text(&w, "can-changes"));
    show(&w, "can-search").await; shot(&ctx, "can-staged");
    let search = find(&w, "can-search").and_downcast::<gtk4::SearchEntry>().unwrap(); search.set_text("gps"); pause(0.8).await; shot(&ctx, "can-search"); search.set_text(""); pause(0.4).await;
    click(&w, "can-write"); check(until(10.0, || mapped(&w, "can-said")).await, "write finished"); pause(0.5).await; check(text(&w, "can-said").starts_with("2 parameters written and saved"), &text(&w, "can-said"));
    check(entry(&w, "can-entry:GPS_RATE_MS").is_some_and(|e| e.text() == "100"), "the editor shows the new value");
    click(&w, "can-reset"); pause(0.5).await; check(dialog(&ctx, "Reset"), "reset asks first"); check(until(10.0, || text(&w, "can-said").starts_with("Defaults restored")).await, &text(&w, "can-said"));
    click(&w, "can-read"); check(until(15.0, || mapped(&w, "can-params")).await, "read again"); check(entry(&w, "can-entry:GPS_RATE_MS").is_some_and(|e| e.text() == "200"), "defaults are back");
    click(&w, "can-restart"); pause(0.5).await; check(dialog(&ctx, "Restart"), "restart asks first"); check(until(10.0, || text(&w, "can-said").starts_with("The device is restarting")).await, &text(&w, "can-said"));

    if let Ok(fw) = std::env::var("FW") {
        pause(3.0).await;
        let send = |p: &str| { let e = entry(&w, "can-path").unwrap(); e.set_text(p); e.emit_activate(); };
        select(&w, 43); pause(0.8).await; send(&fw); check(until(5.0, || text(&w, "can-said").contains("is for board") || text(&w, "can-said").contains("for board")).await, &format!("wrong board refused: {}", text(&w, "can-said"))); shot(&ctx, "can-wrong-board");
        select(&w, 42); pause(0.8).await; send(&fw); pause(1.0).await; shot(&ctx, "can-confirm"); check(dialog(&ctx, "Update"), "update asks first");
        check(until(20.0, || mapped(&w, "can-progress") && find(&w, "can-progress").and_downcast::<gtk4::ProgressBar>().is_some_and(|p| p.fraction() > 0.15)).await, "progress moves"); show(&w, "can-job").await; shot(&ctx, "can-updating");
        check(until(60.0, || text(&w, "can-said").starts_with("Node 42 is running")).await, &text(&w, "can-said")); pause(0.5).await; show(&w, "can-about").await; shot(&ctx, "can-updated");
        // Stopping an update half way.
        send(&fw); pause(0.8).await; check(dialog(&ctx, "Update"), "asks again"); check(until(20.0, || mapped(&w, "can-cancel")).await, "running"); pause(1.0).await; click(&w, "can-cancel");
        check(until(10.0, || text(&w, "can-said").starts_with("Update stopped")).await, &text(&w, "can-said")); shot(&ctx, "can-stopped");
    }
    select(&w, 10); pause(0.8).await; check(!mapped(&w, "can-restart") && !mapped(&w, "can-update"), "nothing to change on the autopilot itself"); shot(&ctx, "can-autopilot");
}
