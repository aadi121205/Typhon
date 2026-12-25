//! Drives the Lua scripts, OSD layout and simulator sections through their own widgets.
//! usage: OUT=dir [PART=scripts|osd|sim] [W=1280 H=720] drive_extras -c tcp:127.0.0.1:6080
//! The scripts and OSD parts need a simulator with SCR_ENABLE=1 and OSD_TYPE set; the sim part starts its own (instance SIM_INSTANCE, from SIM_DIR).
#[path = "../../typhon-page-data/examples/util/mod.rs"] mod util;
use gtk4::{gdk, glib, prelude::*};
use std::rc::Rc;
use typhon_ui::{Ctx, Page};
use util::*;

fn build(ctx: &Rc<Ctx>) -> gtk4::Widget {
    let w = typhon_page_setup::setup::build(ctx); let (c, x) = (ctx.clone(), w.clone());
    glib::spawn_future_local(async move {
        let part = std::env::var("PART").unwrap_or_default(); pause(0.5).await;
        if part.is_empty() || part == "scripts" { scripts(c.clone(), x.clone()).await }
        if part.is_empty() || part == "osd" { osd(c.clone(), x.clone()).await }
        if part == "sim" { sim(c.clone(), x.clone()).await }
        if part == "off" { off(c.clone(), x.clone()).await }
        finish(); c.window.destroy();
    });
    w
}
fn main() -> glib::ExitCode { const P: &[Page] = &[Page { id: "setup", name: "Setup", icon: "preferences-system-symbolic", build }]; typhon_ui::shell::run(P) }

fn open(w: &gtk4::Widget, id: &str) { let l: gtk4::ListBox = find(w, "setup-list").and_downcast().unwrap(); l.select_row(find(w, &format!("section:{id}")).and_downcast::<gtk4::ListBoxRow>().as_ref()); }
fn sensitive(w: &gtk4::Widget, id: &str) -> bool { find(w, &format!("section:{id}")).is_some_and(|r| r.is_sensitive()) }
fn label(w: &gtk4::Widget, n: &str) -> String { find(w, n).and_downcast::<gtk4::Label>().map(|l| l.text().to_string()).unwrap_or_default() }
fn text(w: &gtk4::Widget, n: &str) -> String { find(w, n).and_downcast::<gtk4::TextView>().map(|t| { let b = t.buffer(); b.text(&b.start_iter(), &b.end_iter(), false).to_string() }).unwrap_or_default() }
/// Presses a button of an open dialog.
fn dialog(ctx: &Ctx, t: &str) -> bool { let mut hit = None; all(ctx.window.upcast_ref(), &mut |x| { if let Some(b) = x.downcast_ref::<gtk4::Button>() { if b.label().as_deref() == Some(t) && b.is_mapped() { hit = Some(b.clone()); } } false }); if let Some(b) = &hit { b.emit_clicked(); } hit.is_some() }
/// Scroll the section so that a widget is at the top.
async fn show(w: &gtk4::Widget, name: &str) {
    let Some(x) = find(w, name) else { return }; let (mut p, mut outer) = (x.parent(), None); while let Some(q) = p { if let Some(s) = q.downcast_ref::<gtk4::ScrolledWindow>() { outer = Some(s.clone()); } p = q.parent(); }
    if let Some(s) = outer { if let Some(c) = s.child() { if let Some(pt) = x.compute_point(&c, &gtk4::graphene::Point::new(0.0, 0.0)) { s.vadjustment().set_value(pt.y() as f64 - 40.0); } } }
    pause(0.4).await;
}

async fn scripts(ctx: Rc<Ctx>, w: gtk4::Widget) {
    check(until(30.0, || sensitive(&w, "scripts")).await, "parameters read"); open(&w, "scripts");
    check(until(10.0, || !label(&w, "script-status").is_empty() && !label(&w, "script-status").starts_with("Reading")).await, &label(&w, "script-status")); pause(0.5).await; shot(&ctx, "scripts-empty");
    let v = ctx.vehicle().unwrap(); let file = "zz_drive.lua";
    click(&w, "script-new"); pause(0.3).await;
    let e: gtk4::Entry = find(&w, "script-name").and_downcast().unwrap(); e.set_text(file);
    let t: gtk4::TextView = find(&w, "script-text").and_downcast().unwrap(); t.buffer().set_text("function update()\n"); pause(0.2).await; check(label(&w, "script-check").contains("never closed"), &format!("warns: {}", label(&w, "script-check")));
    t.buffer().set_text("function update()\n  gcs:send_text(6, \"drive script alive\")\n  return update, 1000\nend\nreturn update()\n"); pause(0.2).await; check(label(&w, "script-check") == "No obvious mistakes.", "good text passes");
    click(&w, "script-upload"); check(until(10.0, || find(&w, &format!("script:{file}")).is_some()).await, "uploaded and listed");
    pause(1.0).await; click(&w, "script-restart"); pause(0.5).await; check(dialog(&ctx, "Restart scripting"), "restart asks first");
    check(until(20.0, || text(&w, "script-log").contains("drive script alive")).await, "message from the script shown");
    show(&w, "script-status").await; shot(&ctx, "scripts-list"); show(&w, "script-editor").await; shot(&ctx, "scripts-editor");
    click(&w, &format!("script-toggle:{file}")); check(until(10.0, || find(&w, &format!("script-toggle:{file}")).and_downcast::<gtk4::Button>().is_some_and(|b| b.label().as_deref() == Some("Enable"))).await, "disabled");
    click(&w, &format!("script-toggle:{file}")); check(until(10.0, || find(&w, &format!("script-toggle:{file}")).and_downcast::<gtk4::Button>().is_some_and(|b| b.label().as_deref() == Some("Disable"))).await, "enabled");
    click(&w, "script-close"); pause(0.3).await; check(find(&w, "script-editor").is_some_and(|e| !e.is_visible()), "editor closed");
    click(&w, &format!("script-edit:{file}")); check(until(10.0, || text(&w, "script-text").contains("drive script alive")).await, "downloaded into the editor");
    click(&w, &format!("script-delete:{file}")); pause(0.5).await; check(dialog(&ctx, "Delete"), "delete asks first"); check(until(10.0, || find(&w, &format!("script:{file}")).is_none()).await, "deleted");
    check(typhon_core::scripts::list(&v).is_ok_and(|f| f.scripts.iter().all(|s| s.name != file)), "gone on the vehicle");
}

fn controller<T: IsA<gtk4::EventController> + IsA<glib::Object>>(w: &gtk4::Widget) -> Option<T> { w.observe_controllers().iter::<glib::Object>().filter_map(|c| c.ok()?.downcast::<T>().ok()).next() }
/// Position of an item in cells, from the parameters the vehicle has or the edit that waits.
fn entry_value(w: &gtk4::Widget) -> (i32, i32) { let t = label(w, "osd-selected"); let n: Vec<i32> = t.split(|c: char| !c.is_ascii_digit() && c != '-').filter_map(|x| x.parse().ok()).collect(); if n.len() >= 2 { (n[n.len() - 2], n[n.len() - 1]) } else { (-1, -1) } }
fn cells(a: &gtk4::Widget) -> (f64, f64, f64) { let (w, h) = (a.width() as f64, a.height() as f64); let cw = (w / 30.0).min(h * 0.70 / 16.0); (cw, cw / 0.70, ((w - cw * 30.0) / 2.0).max(0.0)) }

async fn osd(ctx: Rc<Ctx>, w: gtk4::Widget) {
    check(until(30.0, || sensitive(&w, "osdlayout")).await, "parameters read"); open(&w, "osdlayout");
    check(until(10.0, || find(&w, "osd-canvas").is_some()).await, "canvas built");
    // Documentation arrives a little later and rebuilds the section once.
    pause(4.0).await; shot(&ctx, "osd-default");
    let v = ctx.vehicle().unwrap(); let area = find(&w, "osd-canvas").unwrap();
    let get = |n: &str| v.read_param(n).map(|p| p.value as i32).unwrap_or(-99);
    let (x0, y0) = (get("OSD1_ALTITUDE_X"), get("OSD1_ALTITUDE_Y")); check(get("OSD1_ALTITUDE_EN") == 1, &format!("ALTITUDE is on, at {x0},{y0}"));
    let (cw, ch, left) = cells(&area); let drag: gtk4::GestureDrag = controller(&area).unwrap();
    let dx = if x0 > 10 { -4 } else { 4 }; let dy = if y0 > 8 { -2 } else { 2 };
    drag.emit_by_name::<()>("drag-begin", &[&(left + (x0 as f64 + 0.5) * cw), &((y0 as f64 + 0.5) * ch)]); drag.emit_by_name::<()>("drag-update", &[&(dx as f64 * cw), &(dy as f64 * ch)]); pause(0.3).await;
    check(entry_value(&w) == (x0 + dx, y0 + dy), &format!("dragged: {}", label(&w, "osd-selected")));
    check(get("OSD1_ALTITUDE_X") == x0, "nothing sent while dragging");
    let keys: gtk4::EventControllerKey = controller(&area).unwrap(); let _: bool = keys.emit_by_name("key-pressed", &[&gdk::Key::Right, &0u32, &gdk::ModifierType::empty()]); pause(0.2).await;
    check(entry_value(&w) == (x0 + dx + 1, y0 + dy), &format!("arrow key: {}", label(&w, "osd-selected")));
    println!("  warnings: {}", label(&w, "osd-warn")); shot(&ctx, "osd-moved");
    click(ctx.window.upcast_ref::<gtk4::Widget>(), "apply"); pause(1.5).await;
    check(get("OSD1_ALTITUDE_X") == x0 + dx + 1 && get("OSD1_ALTITUDE_Y") == y0 + dy, &format!("written and read back: {},{}", get("OSD1_ALTITUDE_X"), get("OSD1_ALTITUDE_Y")));
    let item: gtk4::CheckButton = find(&w, "osd-item:HDOP").and_downcast().unwrap(); let was = item.is_active(); item.set_active(!was); pause(0.3).await;
    check(find(ctx.window.upcast_ref::<gtk4::Widget>(), "apply").is_some_and(|b| b.is_sensitive()), "ticking an item stages it"); click(ctx.window.upcast_ref::<gtk4::Widget>(), "revert"); pause(0.3).await; check(item.is_active() == was, "revert restores the tick");
    let top = ctx.window.upcast_ref::<gtk4::Widget>().clone();
    if let Some(b) = find(&w, "osd-screen:2").and_downcast::<gtk4::ToggleButton>() {
        b.set_active(true); pause(0.8).await;
        if get("OSD2_ENABLE") == 0 {
            shot(&ctx, "osd-screen2-off");
            match find(&w, "param:OSD2_ENABLE") { Some(x) => if let Some(s) = x.downcast_ref::<gtk4::Switch>() { s.set_active(true) } else if let Some(d) = x.downcast_ref::<gtk4::DropDown>() { d.set_selected(1) }, None => check(false, "switch for screen 2") }
            pause(0.3).await; click(&top, "apply"); check(until(15.0, || find(&w, "osd-copy").is_some()).await, "screen 2 switched on, items appear"); pause(1.0).await;
        }
        click(&w, "osd-copy"); pause(0.5).await; shot(&ctx, "osd-screen2-copied");
        click(&top, "apply"); pause(3.0).await; check(get("OSD2_ALTITUDE_X") == get("OSD1_ALTITUDE_X") && get("OSD2_ALTITUDE_Y") == get("OSD1_ALTITUDE_Y"), &format!("screen 1 copied to screen 2: {},{}", get("OSD2_ALTITUDE_X"), get("OSD2_ALTITUDE_Y")));
        click(&w, "osd-reset"); pause(0.5).await; click(&top, "apply"); pause(2.0).await; check(get("OSD2_ALTITUDE_X") != x0 + dx + 1, "screen 2 reset");
        find(&w, "osd-screen:1").and_downcast::<gtk4::ToggleButton>().unwrap().set_active(true); pause(0.8).await;
    } else { check(false, "screen 2 offered"); }
    // Back to where it was, by the firmware's defaults.
    click(&w, "osd-reset"); pause(0.3).await; show(&w, "osd-item:HDOP").await; shot(&ctx, "osd-items"); click(&top, "apply"); pause(2.0).await;
    check(get("OSD1_ALTITUDE_X") == x0 && get("OSD1_ALTITUDE_Y") == y0, &format!("reset to default: {},{}", get("OSD1_ALTITUDE_X"), get("OSD1_ALTITUDE_Y")));
}

async fn sim(ctx: Rc<Ctx>, w: gtk4::Widget) {
    pause(0.5).await; open(&w, "sim"); pause(0.8).await; shot(&ctx, "sim-idle");
    let dir: gtk4::Entry = find(&w, "sim-dir").and_downcast().unwrap(); dir.set_text(&std::env::var("SIM_DIR").unwrap_or_default());
    let inst: u8 = std::env::var("SIM_INSTANCE").ok().and_then(|x| x.parse().ok()).unwrap_or(32);
    find(&w, "sim-instance").and_downcast::<gtk4::SpinButton>().unwrap().set_value(inst as f64); find(&w, "sim-count").and_downcast::<gtk4::SpinButton>().unwrap().set_value(2.0); find(&w, "sim-wipe").and_downcast::<gtk4::Switch>().unwrap().set_active(true);
    let get: gtk4::Button = find(&w, "sim-download").and_downcast().unwrap(); get.emit_clicked(); check(!get.is_sensitive(), "download started"); check(until(60.0, || get.is_sensitive()).await, "download finished");
    println!("  {}", label(&w, "sim-found")); check(label(&w, "sim-found").contains("(downloaded)"), "downloaded program found"); click(&w, "sim-start");
    let port = 5760 + 10 * inst as u16;
    check(until(30.0, || ctx.hub.vehicle_ids().len() == 2).await, &format!("two vehicles connected: {:?}", ctx.hub.vehicle_ids()));
    check(until(30.0, || ctx.state().is_some_and(|s| s.gps.as_ref().is_some_and(|g| g.fix >= 3))).await, "the selected one has a GPS fix");
    check(ctx.window.title().is_some_and(|t| t.contains("SIMULATION")), &format!("window title: {:?}", ctx.window.title()));
    pause(1.0).await; shot(&ctx, "sim-running"); show(&w, "sim-log").await; shot(&ctx, "sim-log");
    click(&w, &format!("sim-stop:{port}")); click(&w, &format!("sim-stop:{}", port + 10)); pause(1.5).await;
    let gone = |p: u16| std::net::TcpStream::connect(("127.0.0.1", p)).is_err();
    check(gone(port) && gone(port + 10), "both simulators stopped"); check(ctx.window.title().is_some_and(|t| !t.contains("SIMULATION")), "mark removed");
    check(ctx.hub.links().is_empty(), "links closed"); show(&w, "sim-running").await; shot(&ctx, "sim-stopped");
}

/// A vehicle with scripting and the OSD still off.
async fn off(ctx: Rc<Ctx>, w: gtk4::Widget) {
    check(until(30.0, || sensitive(&w, "scripts")).await, "parameters read"); open(&w, "osdlayout"); pause(4.0).await; check(find(&w, "param:OSD_TYPE").is_some(), "OSD off: the display type is offered"); shot(&ctx, "osd-off");
    open(&w, "scripts"); pause(1.0).await; shot(&ctx, "scripts-off"); click(&w, "script-on"); pause(0.5).await; check(dialog(&ctx, "Switch on"), "asks first");
    let v = ctx.vehicle().unwrap(); check(until(10.0, || v.param("SCR_ENABLE").is_some_and(|p| p.value == 1.0)).await, "SCR_ENABLE written");
    check(until(5.0, || find(ctx.window.upcast_ref::<gtk4::Widget>(), "reboot-bar").is_some_and(|b| b.is_visible())).await, "restart asked for"); pause(1.0).await; shot(&ctx, "scripts-switched-on");
}
