//! Drives the Setup and Tune pages against a simulator through their own widgets.
//! usage: KIND=copter|plane|rover [PAGE=tune] [APJ=file.apj] OUT=dir drive_setup -c tcp:127.0.0.1:6120
//! No serial port is ever touched: the pages get a simulated flight controller instead.
#[path = "../../typhon-page-data/examples/util/mod.rs"] mod util;
use gtk4::{gdk, prelude::*};
use std::rc::Rc;
use typhon_firmware::sim::{SimBoard, SimHost};
use typhon_ui::{Ctx, Page};
use util::*;

fn kind() -> String { std::env::var("KIND").unwrap_or_else(|_| "copter".into()) }
fn run(ctx: &Rc<Ctx>, w: gtk4::Widget) { let c = ctx.clone(); gtk4::glib::spawn_future_local(async move { if std::env::var("PAGE").is_ok_and(|p| p == "tune") { tune(c.clone(), w).await } else { setup(c.clone(), w).await } finish(); c.window.destroy(); }); }
fn build_setup(ctx: &Rc<Ctx>) -> gtk4::Widget { let w = typhon_page_setup::setup::build(ctx); run(ctx, w.clone()); w }
fn build_tune(ctx: &Rc<Ctx>) -> gtk4::Widget { let w = typhon_page_setup::tune::build(ctx); run(ctx, w.clone()); w }
fn main() -> gtk4::glib::ExitCode {
    let board = SimBoard::new(9); typhon_page_setup::set_port_host(move || Box::new(SimHost::new(board.clone())));
    let tune = std::env::var("PAGE").is_ok_and(|p| p == "tune");
    const S: &[Page] = &[Page { id: "setup", name: "Setup", icon: "preferences-system-symbolic", build: build_setup }]; const T: &[Page] = &[Page { id: "tune", name: "Tune", icon: "media-playlist-shuffle-symbolic", build: build_tune }];
    typhon_ui::shell::run(if tune { T } else { S })
}

fn every_widget(w: &gtk4::Widget) -> Vec<gtk4::Widget> { let mut v = vec![]; all(w, &mut |x| { v.push(x.clone()); false }); v }
fn label(w: &gtk4::Widget, n: &str) -> String { find(w, n).and_downcast::<gtk4::Label>().map(|l| l.text().to_string()).unwrap_or_default() }
/// Presses a button of an open dialog.
fn dialog(ctx: &Ctx, t: &str) -> bool { let mut hit = None; all(ctx.window.upcast_ref(), &mut |x| { if let Some(b) = x.downcast_ref::<gtk4::Button>() { if b.label().as_deref() == Some(t) && b.is_mapped() { hit = Some(b.clone()); } } false }); if let Some(b) = &hit { b.emit_clicked(); } hit.is_some() }
fn key(w: &gtk4::Widget, signal: &str) { for c in w.observe_controllers().iter::<gtk4::glib::Object>().filter_map(|c| c.ok()?.downcast::<gtk4::EventControllerKey>().ok()) { if signal == "key-pressed" { let _: bool = c.emit_by_name(signal, &[&gdk::Key::space, &0u32, &gdk::ModifierType::empty()]); } else { c.emit_by_name::<()>(signal, &[&gdk::Key::space, &0u32, &gdk::ModifierType::empty()]); } } }
/// Compares what each editor shows with the vehicle's value. Returns (compared, differing).
fn compare(ctx: &Ctx, w: &gtk4::Widget) -> (usize, Vec<String>) {
    let p = ctx.hub.vehicle(ctx.vehicle().unwrap().id).params(); let (mut n, mut bad) = (0, vec![]);
    for x in every_widget(w) {
        let name = x.widget_name(); let Some(name) = name.strip_prefix("param:") else { continue }; let Some(v) = p.get(name).map(|p| p.value) else { continue };
        let shown = if let Some(s) = x.downcast_ref::<gtk4::Switch>() { Some(if s.is_active() == (v != 0.0) { v } else { f32::NAN }) }
            else if let Some(d) = x.downcast_ref::<gtk4::DropDown>() { d.selected_item().and_downcast::<gtk4::StringObject>().and_then(|s| { let t = s.string(); match t.rsplit_once('(') { Some((_, n)) if n.ends_with(')') => n.trim_end_matches(')').parse().ok(), _ => t.parse().ok() } }) }
            else { every_widget(&x).iter().find(|e| e.widget_name() == format!("entry:{name}")).and_then(|e| e.downcast_ref::<gtk4::Entry>()?.text().parse().ok()) };
        let Some(s) = shown else { continue }; n += 1; if s.is_nan() || (s - v).abs() > v.abs() * 1e-5 + 1e-6 { bad.push(format!("{name} shows {s}, vehicle has {v}")); }
    }
    (n, bad)
}
/// Types a value into a form, writes it, reads it back, and puts the old value back.
async fn change(ctx: &Rc<Ctx>, w: &gtk4::Widget, name: &str, step: f32) {
    let v = ctx.vehicle().unwrap(); let Some(old) = v.param(name).map(|p| p.value) else { return check(false, &format!("{name} exists")) };
    for value in [old + step, old] {
        let Some(e) = find(w, &format!("entry:{name}")).and_downcast::<gtk4::Entry>() else { return check(false, &format!("editor for {name}")) };
        e.set_text(&typhon_core::params::format_value(value)); pause(0.3).await; click(ctx.window.upcast_ref::<gtk4::Widget>(), "apply"); pause(1.0).await;
        let read = v.read_param(name).map(|p| p.value).ok(); check(read == Some(value), &format!("{name} = {value} written through the form, vehicle reports {read:?}"));
    }
}

async fn setup(ctx: Rc<Ctx>, w: gtk4::Widget) {
    let kind = kind(); let online = std::env::args().any(|a| a == "-c");
    let list: gtk4::ListBox = find(&w, "setup-list").and_downcast().unwrap();
    let row = |id: &str| find(&w, &format!("section:{id}")).and_downcast::<gtk4::ListBoxRow>().unwrap();
    let open = |id: &str| list.select_row(Some(&row(id)));
    if online { check(until(25.0, || row("frame").is_sensitive() && row("accel").is_sensitive()).await, "parameters read"); pause(2.0).await; }
    let ids: &[&str] = match kind.as_str() { "copter" => &["firmware", "frame", "radio", "accel", "compass", "modes", "battery", "failsafe", "outputs", "motors", "serial", "gps", "arming", "sik", "rtk", "advanced"], _ => &["frame", "modes", "outputs", "failsafe", "motors", "accel"] };
    for id in ids {
        if !row(id).is_visible() { println!("  {id}: not offered for this vehicle"); continue; }
        if !online && !row(id).is_sensitive() { println!("  {id}: greyed out without a vehicle"); continue; }
        open(id); pause(0.8).await; shot(&ctx, &format!("setup-{kind}-{id}"));
        if online { let (n, bad) = compare(&ctx, &w); check(bad.is_empty(), &format!("{id}: {n} editors match the vehicle{}", bad.iter().take(4).map(|b| format!("; {b}")).collect::<String>())); } else { println!("  {id}: shown"); }
    }
    if !online { open("frame"); pause(0.5).await; shot(&ctx, "setup-offline"); return; }
    if kind != "copter" { ctx.disconnect_all(); pause(1.5).await; shot(&ctx, &format!("setup-{kind}-dropped")); check(!row("frame").is_sensitive(), "sections are greyed out after the link drops"); return; }

    open("battery"); pause(0.8).await; change(&ctx, &w, "BATT_CAPACITY", 1000.0).await;

    open("compass"); pause(0.8).await; click(&w, "compass-start"); check(until(8.0, || find(&w, "compass-cancel").is_some_and(|b| b.is_visible())).await, "compass calibration started"); check(until(8.0, || find(&w, "fit:0").is_some()).await, "progress from the vehicle"); pause(2.0).await; shot(&ctx, "setup-compass-running"); click(&w, "compass-cancel"); check(until(8.0, || label(&w, "compass-text").starts_with("Cancelled")).await, &format!("cancel: {}", label(&w, "compass-text")));

    open("motors"); pause(0.8).await; let v = ctx.vehicle().unwrap(); let rx = ctx.hub.tap(Some(v.id.sys), &[36]);
    let out = Rc::new(std::cell::Cell::new(0u16)); let o2 = out.clone(); let id = gtk4::glib::timeout_add_local(std::time::Duration::from_millis(20), move || { for f in rx.try_iter() { o2.set((0..4).map(|i| f.u16(4 + 2 * i)).max().unwrap_or(0)); } gtk4::glib::ControlFlow::Continue });
    let motor = find(&w, "motor:1").unwrap(); check(!motor.is_sensitive(), "motor buttons are off until the propellers are confirmed removed");
    find(&w, "props-off").and_downcast::<gtk4::CheckButton>().unwrap().set_active(true); check(until(3.0, || motor.is_sensitive()).await, "motor buttons on after confirming"); pause(0.5).await;
    let idle = out.get(); key(&motor, "key-pressed"); pause(0.2).await; key(&motor, "key-released"); let mut top = 0; for _ in 0..30 { pause(0.05).await; top = top.max(out.get()); } check(top <= idle.max(1000), &format!("a short press does nothing (output {top}, idle {idle})"));
    key(&motor, "key-pressed"); check(until(4.0, || out.get() > 1040).await, &format!("holding runs the motor (output {})", out.get())); pause(1.5).await; check(out.get() > 1040, &format!("still running while held (output {}) {}", out.get(), label(&w, "motor-say"))); shot(&ctx, "setup-motor-running");
    let t = std::time::Instant::now(); key(&motor, "key-released"); check(until(3.0, || out.get() <= 1000).await, &format!("releasing stops it after {:.2} s (output {})", t.elapsed().as_secs_f64(), out.get())); id.remove();

    open("advanced"); pause(0.8).await; if let Some(e) = find(&w, "sign-pass") { if let Some(e) = e.downcast_ref::<gtk4::Editable>() { e.set_text("typhon simulator test"); } }
    click(&w, "sign-set"); pause(0.5).await; check(dialog(&ctx, "Store key"), "signing asks first"); check(until(8.0, || label(&w, "sign-state").contains("The vehicle answers")).await, &format!("signing on: {}", label(&w, "sign-state")));
    click(&w, "sign-off"); pause(0.5).await; check(dialog(&ctx, "Remove key"), "removing asks first"); check(until(8.0, || label(&w, "sign-state") == "Signing is off.").await, &format!("signing off: {}", label(&w, "sign-state"))); check(v.read_param("SYSID_THISMAV").or_else(|_| v.read_param("MAV_SYSID")).is_ok(), "vehicle answers unsigned requests");

    if let Ok(apj) = std::env::var("APJ") {
        open("firmware"); check(until(6.0, || every_widget(&w).iter().any(|x| x.widget_name().starts_with("fw-port:"))).await, "simulated board listed"); let e: gtk4::Entry = find(&w, "fw-path").and_downcast().unwrap(); e.set_text(&apj); e.emit_activate();
        check(until(5.0, || find(&w, "fw-flash").is_some_and(|b| b.is_sensitive())).await, &label(&w, "fw-what")); let what = label(&w, "fw-what");
        if what.contains("/dev/tty") && !what.contains("sim") && std::env::var("APJ").is_ok() { println!("  port in use: {what}"); }
        click(&w, "fw-flash"); pause(0.5).await; shot(&ctx, "setup-fw-confirm"); check(dialog(&ctx, "Write firmware"), "flashing asks first"); check(until(30.0, || find(&w, "fw-result").is_some_and(|x| x.is_visible())).await, &format!("result: {}", label(&w, "fw-result"))); pause(0.3).await; shot(&ctx, "setup-fw-done");
    }
    open("frame"); pause(0.5).await; ctx.disconnect_all(); pause(1.5).await; shot(&ctx, "setup-dropped"); println!("  links {} vehicles {:?} selected {}", ctx.hub.links().len(), ctx.hub.vehicle_ids(), ctx.vehicle().is_some()); check(!row("frame").is_sensitive(), "sections are greyed out after the link drops");
}

async fn tune(ctx: Rc<Ctx>, w: gtk4::Widget) {
    let kind = kind(); if !std::env::args().any(|a| a == "-c") { pause(0.8).await; shot(&ctx, "tune-offline"); return; }
    let gain = match kind.as_str() { "plane" => "RLL_RATE_P", "rover" => "ATC_STR_RAT_FF", _ => "ATC_RAT_RLL_P" };
    check(until(25.0, || find(&w, &format!("entry:{gain}")).is_some()).await, "gains shown"); pause(3.0).await; shot(&ctx, &format!("tune-{kind}"));
    let (n, bad) = compare(&ctx, &w); check(n > 0 && bad.is_empty(), &format!("{n} editors match the vehicle{}", bad.iter().take(4).map(|b| format!("; {b}")).collect::<String>()));
    let old = ctx.vehicle().unwrap().param(gain).map(|p| p.value).unwrap_or(0.0); change(&ctx, &w, gain, (old * 0.1).max(0.001)).await;
    ctx.disconnect_all(); pause(1.5).await; shot(&ctx, &format!("tune-{kind}-dropped"));
}
