//! Drives the pre-flight checklist, custom warnings, follow-me, the obstacle radar and the ESC table against a
//! simulator, on a private display:
//! `OUT=dir xvfb-run -a drive_flight -c tcp:127.0.0.1:6100 --size 1280x720 --theme dark`
//! For the radar the simulator needs PRX1_TYPE=10 and an inclusion fence.
use gtk4 as gtk;
use gtk4::{glib, prelude::*};
use std::io::Write;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};
use typhon_core::VehicleState;
use typhon_page_fly::{drive, fly};
use typhon_ui::{Ctx, Page};

const PAGES: &[Page] = &[Page { id: "fly", name: "Fly", icon: "find-location-symbolic", build }];
fn main() -> glib::ExitCode { let h = std::panic::take_hook(); std::panic::set_hook(Box::new(move |i| { h(i); std::process::exit(101) })); typhon_ui::shell::run(PAGES) }

fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    let w = fly::build(ctx); let c = ctx.clone();
    glib::spawn_future_local(async move { run(Drive { ctx: c, f: fly::page().expect("page") }).await; std::process::exit(0); });
    w
}
struct Drive { ctx: Rc<Ctx>, f: Rc<fly::Fly> }
impl Drive {
    async fn sleep(&self, s: f32) { glib::timeout_future(Duration::from_secs_f32(s)).await; }
    fn check(&self, what: &str, ok: bool) { println!("{} {what}", if ok { "ok  " } else { "FAIL" }); if !ok { self.shot("failed"); println!("alerts {:?}", self.f.alerts()); std::process::exit(1); } }
    async fn until(&self, what: &str, secs: f32, f: impl Fn(&VehicleState) -> bool) { let t = Instant::now(); while !self.ctx.state().is_some_and(|s| f(&s)) { if t.elapsed().as_secs_f32() > secs { self.check(what, false); } self.sleep(0.05).await; } self.check(what, true); }
    fn shot(&self, n: &str) { let Ok(d) = std::env::var("OUT") else { return }; let w = &self.ctx.window; let _ = std::process::Command::new("import").args(["-window", "root", "-crop", &format!("{}x{}+0+0", w.width(), w.height()), &format!("{d}/{n}.png")]).status(); }
    fn label(&self, name: &str) -> String { let w = self.f.widget(name); w.downcast_ref::<gtk::Button>().and_then(|b| b.label()).map(String::from).or_else(|| w.downcast_ref::<gtk::Label>().map(|l| l.text().into())).unwrap_or_default() }
    fn toggle(&self, name: &str, on: bool) { let w = self.f.widget(name); if let Some(b) = w.downcast_ref::<gtk::CheckButton>() { b.set_active(on); } else if let Some(b) = w.downcast_ref::<gtk::ToggleButton>() { b.set_active(on); } else if let Some(b) = w.downcast_ref::<gtk::MenuButton>() { if on { b.popup() } else { b.popdown() } } }
    fn visible(&self, name: &str) -> bool { drive::find(self.ctx.window.upcast_ref(), name).is_some_and(|w| w.is_mapped()) }
    /// Closes the dialog that is open.
    fn close_dialog(&self) { if let Some(d) = self.ctx.window.visible_dialog() { d.close(); } }
}
use libadwaita::prelude::*;

/// A receiver that walks east at 2 m/s from a place. `mute` loses the fix.
fn walker(lat: f64, lon: f64, mute: Arc<AtomicBool>) -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap(); let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || for c in l.incoming() {
        let mut c = c.unwrap(); let t0 = Instant::now();
        loop {
            std::thread::sleep(Duration::from_millis(200));
            let t = t0.elapsed().as_secs_f64(); let p = typhon_map::LatLon::new(lat, lon).offset(90.0, 2.0 * t);
            let dm = |v: f64| format!("{:02}{:08.5}", v.abs().trunc() as u32, v.abs().fract() * 60.0);
            let time = format!("11{:02}{:05.2}", (t / 60.0) as u32, t % 60.0);
            let b = if mute.load(Relaxed) { format!("GPGGA,{time},,,,,0,00,99.9,,M,,M,,") } else { format!("GPGGA,{time},{},S,{},E,1,11,0.9,584.0,M,0.0,M,,", dm(p.lat), dm(p.lon)) };
            if c.write_all(format!("${b}*{:02X}\r\n", b.bytes().fold(0, |a, x| a ^ x)).as_bytes()).is_err() { break; }
        }
    });
    port
}

async fn run(d: Drive) {
    d.until("ready", 90.0, |s| s.prearm_ok == Some(true) && s.home.is_some() && s.ekf.as_ref().is_some_and(|e| e.has_position())).await; d.sleep(3.0).await;
    d.shot("ground");
    d.check(&format!("checklist button says {}", d.label("fly-checklist")), d.label("fly-checklist").starts_with("Pre-flight "));

    d.f.click("fly-checklist"); d.sleep(1.0).await; d.shot("checklist");
    let before = d.label("fly-check-progress");
    for i in 0..5 { d.toggle(&format!("fly-check-item{i}"), true); } d.sleep(0.6).await;
    d.check(&format!("progress {before} -> {}", d.label("fly-check-progress")), d.label("fly-check-progress") != before); d.shot("checklist-ticked");
    d.toggle("fly-check-edit", true); d.sleep(0.3).await;
    let t: gtk::TextView = d.f.widget("fly-check-text").downcast().unwrap(); let buf = t.buffer(); let mut own = buf.text(&buf.start_iter(), &buf.end_iter(), false).to_string(); own.push_str("\nSpare propellers in the bag"); buf.set_text(&own); d.shot("checklist-edit");
    d.toggle("fly-check-edit", false); d.sleep(0.5).await;
    d.check("own item added and saved", d.visible("fly-check-item5") && d.ctx.config.borrow().extra.get("fly.checklist.Copter").is_some_and(|s| s.ends_with("Spare propellers in the bag")));
    d.close_dialog(); d.sleep(0.5).await;

    d.f.click("fly-warnings"); d.sleep(0.8).await;
    for (i, (when, text)) in [("alt_rel > 8", "Above eight metres"), ("batt < 101 while armed", "")].iter().enumerate() { d.f.click("fly-rule-add"); d.sleep(0.2).await; d.f.text(&format!("fly-rule-when{i}"), when); d.f.text(&format!("fly-rule-text{i}"), text); }
    d.f.click("fly-rule-add"); d.sleep(0.2).await; d.f.text("fly-rule-when2", "height > 3"); d.sleep(0.3).await;
    d.check(&format!("bad rule explained: {}", d.label("fly-rule-error")), d.label("fly-rule-error").contains("no value called")); d.shot("warnings");
    d.f.click("fly-rule-save"); d.sleep(0.3).await; d.check("a bad rule is not saved", !d.ctx.config.borrow().extra.contains_key("fly.warnings"));
    d.f.text("fly-rule-when2", ""); d.f.click("fly-rule-save"); d.sleep(0.8).await;
    d.check("two rules saved", d.ctx.config.borrow().extra.get("fly.warnings").is_some_and(|s| s.matches("\"when\"").count() == 2));

    let v = d.ctx.vehicle().unwrap();
    gtk::gio::spawn_blocking({ let v = v.clone(); move || { v.set_mode("GUIDED")?; v.arm(false)?; v.takeoff(10.0) } }).await.unwrap().expect("takeoff");
    d.until("climbed", 30.0, |s| s.alt_rel.unwrap_or(0.0) > 9.0).await; d.sleep(3.0).await;
    let a = d.f.alerts(); d.check(&format!("own warnings raised {a:?}"), a.iter().any(|a| a == "Above eight metres") && a.iter().any(|a| a == "batt < 101 while armed"));
    d.shot("warned");
    d.check("radar shown", d.visible("fly-radar"));
    d.f.tool("servos"); d.sleep(1.0).await; d.check("ESC table shown", d.visible("fly-escs")); d.shot("escs");
    d.toggle("fly-tools", false); d.sleep(0.3).await;

    let s = d.ctx.state().unwrap(); let mute = Arc::new(AtomicBool::new(false)); let port = walker(s.lat.unwrap(), s.lon.unwrap(), mute.clone());
    d.toggle("fly-follow", true); d.sleep(0.5).await; d.f.text("fly-follow-source", &format!("tcp:127.0.0.1:{port}")); d.f.number("fly-follow-height", 12.0); d.f.number("fly-follow-distance", 10.0); d.f.number("fly-follow-bearing", 270.0); d.shot("follow-menu");
    d.f.click("fly-follow-start"); d.sleep(8.0).await;
    d.check("strip with Stop shown", d.visible("fly-follow-strip") && d.visible("fly-follow-stop")); d.shot("following");
    let east = d.ctx.state().unwrap().lon.unwrap(); d.check(&format!("vehicle goes east with the receiver ({:.6} -> {east:.6})", s.lon.unwrap()), east > s.lon.unwrap());
    mute.store(true, Relaxed); d.sleep(5.0).await; d.shot("following-lost"); d.check("still running without a fix", d.visible("fly-follow-strip"));
    mute.store(false, Relaxed); d.sleep(1.5).await;
    d.f.click("fly-follow-stop"); d.sleep(1.0).await;
    d.check("stopped", !d.visible("fly-follow-strip")); d.check(&format!("said so {:?}", d.f.alerts()), d.f.alerts().iter().any(|a| a.contains("Follow me ended. Stopped")));
    // Refused when not in GUIDED.
    gtk::gio::spawn_blocking({ let v = v.clone(); move || v.set_mode("LOITER") }).await.unwrap().expect("loiter"); d.sleep(1.5).await;
    d.toggle("fly-follow", true); d.sleep(0.3).await; d.f.click("fly-follow-start"); d.sleep(0.3).await;
    d.check(&format!("refused in LOITER: {}", d.label("fly-follow-status")), d.label("fly-follow-status").contains("GUIDED")); d.toggle("fly-follow", false);

    gtk::gio::spawn_blocking({ let v = v.clone(); move || v.set_mode("LAND") }).await.unwrap().expect("land");
    d.until("landed", 60.0, |s| !s.armed).await; d.sleep(1.5).await;
    d.f.click("fly-checklist"); d.sleep(0.8).await;
    let c: gtk::CheckButton = d.f.widget("fly-check-item0").downcast().unwrap(); d.check("ticks reset after disarm", !c.is_active()); d.shot("checklist-after");
    d.close_dialog(); d.sleep(0.3).await;
    println!("PASS");
}
