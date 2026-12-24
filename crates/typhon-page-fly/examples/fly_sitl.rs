//! Flies simulators through the page's own widgets and checks what the vehicles do. Run it on a private display:
//! `TYPHON_FLIGHT=copter TYPHON_SHOTS=dir xvfb-run -a fly_sitl -c tcp:127.0.0.1:6060`
use gtk4 as gtk;
use gtk4::{glib, prelude::*};
use std::rc::Rc;
use std::time::{Duration, Instant};
use typhon_core::{MissionItem, PlanKind, VehicleId, VehicleState};
use typhon_page_fly::{fly, joy};
use typhon_ui::{Ctx, Page};

const PAGES: &[Page] = &[Page { id: "fly", name: "Fly", icon: "find-location-symbolic", build }, Page { id: "other", name: "Other", icon: "go-next-symbolic", build: |_| gtk::Label::new(Some("Another page")).upcast() }];
fn main() -> glib::ExitCode { let h = std::panic::take_hook(); std::panic::set_hook(Box::new(move |i| { h(i); std::process::exit(101) })); typhon_ui::shell::run(PAGES) }

fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    let w = fly::build(ctx); let c = ctx.clone();
    // Frames that come late show what the main thread was doing.
    glib::spawn_future_local(async move { let d = Drive { ctx: c, f: fly::page().expect("page"), t: Instant::now() }; let name = std::env::var("TYPHON_FLIGHT").unwrap_or("copter".into()); d.sleep(1.0).await; match name.as_str() { "copter" => d.copter().await, "plane" => d.plane().await, "rover" => d.rover().await, "swarm" => d.swarm().await, "joystick" => d.joystick().await, "replay" => d.replay().await, "video" => d.video().await, "look" => d.look().await, "drop" => d.drop_link().await, "refuse" => d.refuse().await, n => panic!("no flight {n}") } d.log("PASS"); std::process::exit(0); }); w
}
struct Drive { ctx: Rc<Ctx>, f: Rc<fly::Fly>, t: Instant }
impl Drive {
    fn log(&self, s: &str) { println!("[{:6.1}] {s}", self.t.elapsed().as_secs_f32()); }
    async fn sleep(&self, s: f32) { glib::timeout_future(Duration::from_secs_f32(s)).await; }
    fn s(&self) -> Rc<VehicleState> { self.ctx.state().expect("a vehicle") }
    async fn until(&self, what: &str, secs: f32, f: impl Fn(&VehicleState) -> bool) { let t = Instant::now(); loop { if self.ctx.state().is_some_and(|s| f(&s)) { self.log(&format!("{what}: ok after {:.2} s", t.elapsed().as_secs_f32())); return; }
    if t.elapsed().as_secs_f32() > secs { let s = self.ctx.state(); self.shot("failed"); println!("FAIL {what}; state {:?}; alerts {:?}; last messages {:?}", s.as_ref().map(|s| (s.mode.clone(), s.armed, s.alt_rel, s.groundspeed, s.lat, s.lon, s.wp_current, s.rc.clone())), self.f.alerts(), s.map(|s| s.messages.iter().rev().take(6).map(|m| m.text.clone()).collect::<Vec<_>>())); std::process::exit(1); } self.sleep(0.02).await; } }
    fn check(&self, what: &str, ok: bool) { if ok { self.log(&format!("{what}: ok")); } else { self.shot("failed"); println!("FAIL {what}"); std::process::exit(1); } }
    /// The whole private screen, menus included.
    fn shot(&self, n: &str) { let Ok(d) = std::env::var("TYPHON_SHOTS") else { return }; let w = &self.ctx.window; let g = format!("{}x{}+0+0", w.width(), w.height()); let _ = std::process::Command::new("import").args(["-window", "root", "-crop", &g, &format!("{d}/{n}.png")]).status(); }
    async fn hold(&self, name: &str, secs: f32) { self.f.press(name); self.sleep(secs).await; self.f.release(name); }
    async fn ready(&self) { self.until("connected and ready", 100.0, |s| s.prearm_ok == Some(true) && s.home.is_some() && s.gps.as_ref().is_some_and(|g| g.fix >= 3) && s.ekf.as_ref().is_some_and(|e| e.has_position())).await; self.sleep(1.0).await; }
    async fn upload(&self, items: Vec<MissionItem>) { let v = self.ctx.vehicle().unwrap(); let r = gtk::gio::spawn_blocking(move || v.upload_plan(PlanKind::Mission, &items, &mut |_, _| true)).await.unwrap(); r.expect("upload"); }
    fn away(&self, lat: f64, lon: f64) -> f64 { let s = self.s(); typhon_map::LatLon::new(s.lat.unwrap(), s.lon.unwrap()).distance_m(typhon_map::LatLon::new(lat, lon)) }
    async fn near(&self, what: &str, secs: f32, lat: f64, lon: f64, m: f64) { self.until(what, secs, move |s| typhon_map::LatLon::new(s.lat.unwrap(), s.lon.unwrap()).distance_m(typhon_map::LatLon::new(lat, lon)) < m).await; }
    fn cost(&self) { let mut c = std::mem::take(&mut self.f.cost.borrow_mut().samples); c.sort(); if c.is_empty() { return; } let q = |p: f64| c[((c.len() - 1) as f64 * p) as usize]; self.log(&format!("main loop per state update: {} updates, median {} us, 95% {} us, 99% {} us, max {} us", c.len(), q(0.5), q(0.95), q(0.99), q(1.0))); }

    async fn copter(&self) {
        self.ready().await; let h = self.s().home.unwrap(); let at = |n: f64, e: f64| typhon_map::LatLon::new(h.0, h.1).offset(0.0, n).offset(90.0, e);
        let g = |c, n, e, z| { let p = at(n, e); MissionItem::global(c, 3, p.lat, p.lon, z) }; let mut m = vec![MissionItem::global(16, 0, h.0, h.1, h.2), g(22, 0.0, 0.0, 12.0), g(16, 40.0, 0.0, 12.0), g(16, 40.0, 40.0, 12.0), MissionItem::command(20, [0.0; 4])]; typhon_plan::renumber(&mut m, 0); self.upload(m).await;
        let t = Instant::now(); while self.f.plan_size().map(|p| p.0) != Some(5) { assert!(t.elapsed().as_secs() < 20, "plan {:?}", self.f.plan_size()); self.sleep(0.1).await; } self.log("mission shown after MissionChanged"); self.shot("copter-ground");
        // Too short a hold does nothing.
        self.hold("fly-arm", 0.4).await; self.sleep(1.0).await; self.check("a short hold does not arm", !self.s().armed);
        self.f.click("fly-takeoff"); self.sleep(0.4).await; self.f.number("fly-takeoff-alt", 15.0); self.shot("copter-takeoff-menu"); self.hold("fly-takeoff-go", 1.3).await; self.until("armed in GUIDED", 8.0, |s| s.armed && s.mode == "GUIDED").await; self.until("at 15 m", 30.0, |s| s.alt_rel.unwrap_or(0.0) > 14.0).await;
        let p = at(120.0, 60.0); self.f.right_click(p.lat, p.lon); self.sleep(0.4).await; self.shot("copter-map-menu"); self.f.number("fly-here-alt", 20.0); self.f.click("fly-here"); self.sleep(3.0).await; self.shot("copter-guided"); self.near("fly here: arrived", 60.0, p.lat, p.lon, 3.0).await; self.until("at 20 m", 20.0, |s| (s.alt_rel.unwrap() - 20.0).abs() < 1.0).await;
        self.f.click("fly-alt"); self.sleep(0.3).await; self.f.number("fly-number", 28.0); self.f.click("fly-number-set"); self.until("altitude 28 m", 30.0, |s| (s.alt_rel.unwrap() - 28.0).abs() < 1.0).await; self.check("stayed over the place", self.away(p.lat, p.lon) < 5.0);
        self.f.click("fly-speed"); self.sleep(0.3).await; self.f.number("fly-number", 3.0); self.f.click("fly-number-set"); self.sleep(1.0).await; let q = at(60.0, 60.0); self.f.right_click(q.lat, q.lon); self.sleep(0.2).await; self.f.click("fly-here"); self.sleep(2.0).await; self.check(&format!("speed limited to 3 m/s ({:?})", self.s().groundspeed), self.s().groundspeed.is_some_and(|v| v > 1.0 && v < 3.6));
        self.f.click("fly-hold"); self.until("hold", 5.0, |s| s.mode == "BRAKE" && s.groundspeed.unwrap() < 0.5).await; self.sleep(2.0).await; self.check("holds its height", (self.s().alt_rel.unwrap() - 28.0).abs() < 2.0);
        self.hold("fly-auto", 0.8).await; self.until("auto", 5.0, |s| s.mode == "AUTO").await; self.until("mission passes a waypoint", 60.0, |s| s.wp_current.unwrap_or(0) >= 3).await; self.shot("copter-auto"); self.check(&format!("waypoint alert in {:?}", self.f.alerts()), self.f.alerts().iter().any(|a| a.starts_with("Waypoint")));
        let t = Instant::now(); self.f.press("fly-rtl"); self.until("RTL from first touch", 5.0, |s| s.mode == "RTL").await; self.f.release("fly-rtl"); self.log(&format!("RTL took {:.2} s including the hold", t.elapsed().as_secs_f32())); self.until("RTL brings it home and lands", 100.0, |s| !s.armed).await; self.check(&format!("home within 2 m ({:.1})", self.away(h.0, h.1)), self.away(h.0, h.1) < 2.0);
        self.f.click("fly-takeoff"); self.sleep(0.3).await; self.f.number("fly-takeoff-alt", 6.0); self.hold("fly-takeoff-go", 1.3).await; self.until("second takeoff", 30.0, |s| s.alt_rel.unwrap_or(0.0) > 5.0).await; self.hold("fly-land", 0.8).await; self.until("landing", 5.0, |s| s.mode == "LAND").await; self.until("landed and disarmed", 60.0, |s| !s.armed).await;
        self.f.click("fly-mission"); self.sleep(0.3).await; self.shot("copter-mission-menu"); self.hold("fly-start", 1.3).await; self.until("mission from the ground", 10.0, |s| s.armed && s.mode == "AUTO").await; self.until("mission climbs", 30.0, |s| s.alt_rel.unwrap() > 8.0).await; self.hold("fly-land", 0.8).await; self.until("landed", 60.0, |s| !s.armed).await;
        self.f.tool("payload"); self.sleep(0.5).await; self.shot("copter-payload"); self.f.tool("servos"); self.sleep(0.3).await; self.shot("copter-servos"); self.f.click("fly-servo-9-High"); self.until("servo 9 moved", 5.0, |s| s.servos.get(8) == Some(&1900)).await;
        self.f.tool("tests"); self.f.text("fly-test-cmd", "DO_SET_SERVO"); self.f.text("fly-test-p1", "9"); self.f.text("fly-test-p2", "1300"); self.sleep(0.3).await; self.shot("copter-tests"); self.f.click("fly-test-send"); self.sleep(0.5).await; self.shot("copter-tests-confirm"); answer(&self.ctx, "go"); self.until("free command moved servo 9", 5.0, |s| s.servos.get(8) == Some(&1300)).await;
        // A button does only what its label said when the hold began.
        let v = self.ctx.vehicle().unwrap(); let gcs = |f: fn(&typhon_core::Vehicle) -> typhon_core::Result<()>| { let v = v.clone(); gtk::gio::spawn_blocking(move || f(&v)) };
        gcs(|v| v.set_mode("STABILIZE")).await.unwrap().unwrap(); self.hold("fly-arm", 1.3).await; self.until("armed again", 8.0, |s| s.armed).await; self.sleep(0.3).await;
        self.f.press("fly-arm"); self.sleep(0.2).await; gcs(|v| v.disarm(false)).await.unwrap().unwrap(); self.until("disarmed during the hold", 5.0, |s| !s.armed).await; self.sleep(1.2).await; self.f.release("fly-arm"); self.sleep(1.5).await; self.check("a held Disarm never arms", !self.s().armed);
        let r = gtk::gio::spawn_blocking({ let v = v.clone(); move || typhon_page_fly::procedures::mission(&v, None, false) }).await.unwrap(); self.log(&format!("Auto without arming on a disarmed copter: {:?}", r.as_ref().err().map(|e| e.to_string()))); self.sleep(1.5).await; self.check("Auto does not arm", r.is_err() && !self.s().armed && self.s().mode == "STABILIZE");
        let r = gtk::gio::spawn_blocking({ let v = v.clone(); move || typhon_page_fly::procedures::takeoff(&v, 5.0, false) }).await.unwrap(); self.check("Take off without arming refuses", r.is_err() && !self.s().armed && self.s().mode == "STABILIZE");
        // Home by a hold in the map menu.
        let p = at(30.0, 0.0); self.f.right_click(p.lat, p.lon); self.sleep(0.4).await; self.hold("fly-home-here", 0.8).await; self.until("home moved", 10.0, move |s| s.home.is_some_and(|h| typhon_map::LatLon::new(h.0, h.1).distance_m(p) < 1.0)).await; self.cost();
    }
    async fn plane(&self) {
        self.ready().await; let h = self.s().home.unwrap(); self.shot("plane-ground"); self.f.click("fly-takeoff"); self.sleep(0.4).await; self.f.number("fly-takeoff-alt", 60.0); self.hold("fly-takeoff-go", 1.3).await; self.until("armed in TAKEOFF", 10.0, |s| s.armed && s.mode == "TAKEOFF").await; self.until("at 50 m", 60.0, |s| s.alt_rel.unwrap_or(0.0) > 50.0).await;
        let p = typhon_map::LatLon::new(self.s().lat.unwrap(), self.s().lon.unwrap()).offset(45.0, 200.0); self.f.right_click(p.lat, p.lon); self.sleep(0.4).await; self.f.number("fly-here-alt", 90.0); self.f.click("fly-here"); self.until("GUIDED", 5.0, |s| s.mode == "GUIDED").await; self.near("circles the place", 90.0, p.lat, p.lon, 110.0).await; self.until("at 90 m", 60.0, |s| (s.alt_rel.unwrap() - 90.0).abs() < 8.0).await; self.shot("plane-guided");
        self.f.click("fly-hold"); self.until("hold is LOITER", 5.0, |s| s.mode == "LOITER").await; self.f.click("fly-pin0"); self.until("quick mode FBWA", 5.0, |s| s.mode == "FBWA").await; self.hold("fly-rtl", 0.7).await; self.until("RTL", 5.0, |s| s.mode == "RTL").await; self.near("back home", 120.0, h.0, h.1, 130.0).await; self.hold("fly-land", 0.8).await; self.until("landing mode", 6.0, |s| s.mode == "AUTOLAND").await; self.shot("plane-landing"); self.until("landed", 240.0, |s| !s.armed || s.landed == Some(1)).await; self.cost();
    }
    async fn rover(&self) {
        self.ready().await; let h = self.s().home.unwrap(); self.shot("rover-ground"); self.hold("fly-arm", 1.3).await; self.until("armed", 8.0, |s| s.armed).await; let p = typhon_map::LatLon::new(h.0, h.1).offset(20.0, 40.0); self.f.right_click(p.lat, p.lon); self.sleep(0.4).await; self.shot("rover-menu"); self.check("no altitude for a rover", !self.f.has("fly-here-alt")); self.f.click("fly-here"); self.near("drive here: arrived", 60.0, p.lat, p.lon, 3.0).await; let q = typhon_map::LatLon::new(h.0, h.1).offset(100.0, 60.0); self.f.right_click(q.lat, q.lon); self.sleep(0.2).await; self.f.click("fly-here"); self.sleep(2.0).await; self.f.click("fly-hold"); self.until("hold", 5.0, |s| s.mode == "HOLD" && s.groundspeed.unwrap() < 0.3).await; self.shot("rover-hold"); self.hold("fly-rtl", 0.7).await; self.until("RTL", 5.0, |s| s.mode == "RTL").await; self.near("home", 90.0, h.0, h.1, 4.0).await;
        let g = |b, d| { let p = typhon_map::LatLon::new(h.0, h.1).offset(b, d); MissionItem::global(16, 3, p.lat, p.lon, 0.0) }; let mut m = vec![MissionItem::global(16, 0, h.0, h.1, h.2), g(0.0, 25.0), g(90.0, 25.0)]; typhon_plan::renumber(&mut m, 0); self.upload(m).await; self.hold("fly-auto", 0.8).await; self.until("mission", 60.0, |s| s.mode == "AUTO" && s.wp_current == Some(2)).await; self.f.click("fly-hold"); self.until("hold", 5.0, |s| s.mode == "HOLD").await; self.hold("fly-arm", 1.3).await; self.until("disarmed", 5.0, |s| !s.armed).await; self.cost();
    }
    async fn swarm(&self) {
        let t = Instant::now(); while self.ctx.hub.vehicle_ids().len() < 2 { assert!(t.elapsed().as_secs() < 30); self.sleep(0.1).await; } self.ready().await; let ids = self.ctx.hub.vehicle_ids(); self.ctx.select(ids[1]); self.ready().await; self.shot("swarm-ground");
        let st = |i: VehicleId| self.ctx.hub.snapshot(i).unwrap(); let select = |i: VehicleId| self.f.click(&format!("fly-select-{}", i.sys));
        for id in &ids { select(*id); self.sleep(0.3).await; self.check("selected by the list", self.ctx.vehicle().unwrap().id == *id); self.f.click("fly-takeoff"); self.sleep(0.4).await; self.f.number("fly-takeoff-alt", 10.0 + id.sys as f64 * 3.0); self.hold("fly-takeoff-go", 1.3).await; self.until("takes off", 20.0, |s| s.armed && s.alt_rel.unwrap() > 4.0).await; }
        let h = st(ids[0]).home.unwrap(); for (n, id) in ids.iter().enumerate() { select(*id); self.sleep(0.3).await; let p = typhon_map::LatLon::new(h.0, h.1).offset(90.0 * n as f64, 60.0); self.f.right_click(p.lat, p.lon); self.sleep(0.3).await; self.f.click("fly-here"); self.sleep(0.5).await; } self.f.cost.borrow_mut().samples.clear(); let g = self.ctx.hub.generation(); let t = Instant::now(); self.sleep(10.0).await; self.log(&format!("{:.0} messages/s from both", (self.ctx.hub.generation() - g) as f32 / t.elapsed().as_secs_f32())); self.shot("swarm-flying"); self.cost(); self.check("two different vehicles fly", ids.iter().all(|i| st(*i).mode == "GUIDED" && st(*i).armed));
        self.f.click("fly-swarm-send"); self.sleep(0.4).await; self.shot("swarm-menu"); self.f.click("fly-swarm-rtl"); self.sleep(0.6).await; self.shot("swarm-confirm"); self.check("nothing is sent before the answer", ids.iter().all(|i| st(*i).mode == "GUIDED")); answer(&self.ctx, "go"); let t = Instant::now(); while !ids.iter().all(|i| st(*i).mode == "RTL") { assert!(t.elapsed().as_secs() < 8, "RTL for both"); self.sleep(0.05).await; } self.log("RTL reached both");
        // Alerts go on while another page is shown.
        self.ctx.show_page("other"); let t = Instant::now(); while ids.iter().any(|i| st(*i).armed) { assert!(t.elapsed().as_secs() < 100, "both land"); self.sleep(0.2).await; } self.sleep(0.6).await; self.check(&format!("alerts from the other page {:?}", self.f.alerts()), self.f.alerts().iter().any(|a| a.contains("Disarmed"))); self.ctx.show_page("fly"); self.log("both landed");
    }
    async fn joystick(&self) {
        self.ready().await; let (tx, rx) = std::sync::mpsc::channel(); self.f.tool("joystick"); self.sleep(0.4).await; self.shot("joystick-none"); self.f.attach_joystick(&[0, 1, 3, 4], Box::new(Fake(rx))); let ax = |a, v| tx.send(joy::Input::Axis(a, v)).unwrap(); for a in [0, 1, 3, 4] { ax(a, 0.0); }
        let v = self.ctx.vehicle().unwrap(); let before = self.s().rc.clone(); self.log(&format!("rc before {:?}", &before[..4])); ax(3, 0.8); self.sleep(1.0).await; self.check("choosing a joystick sends nothing", !self.f.joystick_on() && self.s().rc[0].abs_diff(before[0]) < 5); ax(3, 0.0); self.shot("joystick-off");
        self.f.click("fly-takeoff"); self.sleep(0.4).await; self.hold("fly-takeoff-go", 1.3).await; self.until("flying", 30.0, |s| s.alt_rel.unwrap() > 8.0).await;
        self.hold("fly-joy-on", 1.3).await; self.until("sticks reach the vehicle", 15.0, |s| s.rc[2].abs_diff(1500) < 30 && s.rc[0].abs_diff(1500) < 30).await; self.check("switched on", self.f.joystick_on()); let v2 = v.clone(); gtk::gio::spawn_blocking(move || v2.set_mode("LOITER")).await.unwrap().unwrap(); self.until("LOITER", 3.0, |s| s.mode == "LOITER").await; self.sleep(0.5).await; self.shot("joystick-on");
        let p = (self.s().lat.unwrap(), self.s().lon.unwrap()); ax(4, -1.0); self.until("pitch forward on channel 2", 3.0, |s| s.rc[1] < 1050).await; self.sleep(3.0).await; self.check(&format!("flew {:.0} m by stick", self.away(p.0, p.1)), self.away(p.0, p.1) > 5.0); ax(4, 0.0);
        self.f.click("fly-hold"); self.sleep(0.5).await; self.check("hold is LOITER while the stick is centred", self.s().mode == "LOITER"); self.hold("fly-rtl", 0.7).await; self.until("RTL overrides the stick mode", 4.0, |s| s.mode == "RTL").await;
        self.ctx.show_page("other"); self.sleep(0.5).await; self.shot("joystick-other-page"); self.check("the top bar warns on other pages", self.f.has("fly-joy-flag")); self.ctx.show_page("fly"); self.sleep(0.3).await;
        drop(tx); let t = Instant::now(); self.until("unplugged: channels released", 4.0, |s| s.rc[2].abs_diff(before[2]) < 30).await; self.log(&format!("released after {:.2} s", t.elapsed().as_secs_f32())); self.sleep(0.3).await; self.check(&format!("alert {:?}", self.f.alerts()), !self.f.joystick_on() && self.f.alerts().iter().any(|a| a.contains("unplugged"))); self.shot("joystick-unplugged");
        // Again, ended by the button and then by closing the window.
        for how in ["button", "close"] {
            let (tx, rx) = std::sync::mpsc::channel(); self.f.attach_joystick(&[0, 1, 3, 4], Box::new(Fake(rx))); for a in [0, 1, 3, 4] { tx.send(joy::Input::Axis(a, 0.0)).unwrap(); } self.sleep(0.4).await; self.hold("fly-joy-on", 1.3).await; self.until("on again", 15.0, |s| s.rc[2].abs_diff(1500) < 30).await;
            if how == "button" { self.f.click("fly-joy-off"); self.until("released by the button", 3.0, |s| s.rc[2].abs_diff(before[2]) < 30).await; } else { let rx = self.ctx.hub.tap(None, &[65]); joy::release_all(); let t = Instant::now(); let mut ok = false; while t.elapsed().as_secs() < 3 && !ok { ok = rx.try_iter().any(|f| f.u16(8).abs_diff(before[2]) < 30); self.sleep(0.02).await; } self.check(&format!("released on exit after {:.2} s", t.elapsed().as_secs_f32()), ok); } drop(tx); self.sleep(0.6).await;
        }
    }
    async fn replay(&self) {
        let p = std::env::var("TYPHON_TLOG").expect("TYPHON_TLOG"); self.ctx.hub.connect(typhon_core::LinkSpec::Replay { path: p.into() }); self.until("vehicle in the recording", 20.0, |s| s.lat.is_some()).await; self.sleep(1.0).await; self.shot("replay"); self.check("the bar is shown", self.f.has("fly-replay")); self.check("no commands to a recording", !self.f.widget("fly-rtl").is_sensitive());
        let id = self.ctx.hub.links()[0].id; let r = self.ctx.hub.replay(id).unwrap(); use std::sync::atomic::Ordering::Relaxed; let pos = || r.position_us.load(Relaxed) as f64 / 1e6; self.f.click("fly-replay-play"); self.sleep(0.3).await; let a = pos(); self.sleep(1.0).await; self.check("paused", pos() == a); let s = self.f.widget("fly-replay-seek").downcast::<gtk::Scale>().unwrap(); let d = r.duration_us.load(Relaxed) as f64 / 1e6; s.set_value(d * 0.5); self.sleep(0.5).await; self.check(&format!("seek to the middle: {:.1} of {d:.1} s", pos()), (pos() - d * 0.5).abs() < 1.0); self.f.click("fly-replay-play"); self.sleep(1.0).await; self.check("plays on", pos() > d * 0.5 + 0.7); self.shot("replay-middle");
    }
    async fn video(&self) {
        self.f.tool("video"); self.f.text("fly-video-address", &std::env::var("TYPHON_VIDEO").unwrap_or("udp:5677".into())); if std::env::var("TYPHON_CODEC").is_ok_and(|c| c == "h265") { self.f.widget("fly-video-codec").downcast::<gtk::DropDown>().unwrap().set_selected(1); } self.f.click("fly-video-start"); let t = Instant::now(); while self.f.video_frames() < 30 { if t.elapsed().as_secs() > 25 { self.shot("video-failed"); println!("FAIL no video"); std::process::exit(1); } self.sleep(0.1).await; } self.log(&format!("30 frames after {:.1} s", t.elapsed().as_secs_f32())); self.sleep(1.0).await; self.shot("video-small"); self.f.swap(); self.sleep(1.0).await; self.shot("video-big"); self.f.swap(); self.sleep(0.5).await; self.shot("video-back");
        let b = self.f.widget("fly-video-record").downcast::<gtk::ToggleButton>().unwrap(); b.set_active(true); self.sleep(4.0).await; let n = self.f.video_frames(); b.set_active(false); self.sleep(1.5).await; self.check("the picture goes on after recording", self.f.video_frames() > n + 10); self.shot("video-recorded"); self.f.click("fly-video-start"); self.sleep(0.5).await; self.check("hidden", !self.f.has("fly-small"));
    }
    /// Takes off, then whoever runs this stops the simulator at "AIRBORNE".
    async fn drop_link(&self) {
        self.ready().await; self.f.click("fly-takeoff"); self.sleep(0.4).await; self.hold("fly-takeoff-go", 1.3).await; self.until("flying", 40.0, |s| s.alt_rel.unwrap_or(0.0) > 5.0).await; self.log("AIRBORNE");
        self.until("link lost", 40.0, |s| s.link_lost()).await; self.sleep(3.0).await; self.shot("link-lost");
        // Commands stay usable and fail with a message, not a crash.
        self.f.click("fly-hold"); self.hold("fly-rtl", 0.7).await; self.f.click("fly-mission"); self.sleep(0.4).await; let p = typhon_map::LatLon::new(self.s().lat.unwrap(), self.s().lon.unwrap()); self.f.right_click(p.lat, p.lon); self.sleep(8.0).await; self.shot("link-lost-commands");
    }
    /// Arming in AUTO is refused by a copter: the vehicle's own reason has to reach the screen.
    async fn refuse(&self) {
        self.ready().await; let v = self.ctx.vehicle().unwrap(); gtk::gio::spawn_blocking(move || v.set_mode("AUTO")).await.unwrap().unwrap(); self.until("AUTO", 5.0, |s| s.mode == "AUTO").await;
        self.hold("fly-arm", 1.3).await; self.sleep(1.5).await; self.check("refused", !self.s().armed); self.shot("refused");
    }
    /// Pictures only.
    async fn look(&self) { self.sleep(std::env::var("TYPHON_WAIT").ok().and_then(|s| s.parse().ok()).unwrap_or(6.0)).await; self.shot(&std::env::var("TYPHON_NAME").unwrap_or("look".into())); }
}
struct Fake(std::sync::mpsc::Receiver<joy::Input>);
impl joy::Source for Fake { fn poll(&mut self, t: Duration) -> std::io::Result<Vec<joy::Input>> { use std::sync::mpsc::RecvTimeoutError as E; match self.0.recv_timeout(t) { Ok(i) => { let mut v = vec![i]; v.extend(self.0.try_iter()); Ok(v) } Err(E::Timeout) => Ok(vec![]), Err(E::Disconnected) => Err(std::io::ErrorKind::NotConnected.into()) } } }
/// Answers the question on display.
fn answer(ctx: &Rc<Ctx>, response: &str) {
    use libadwaita::prelude::*;
    let d = ctx.window.visible_dialog().and_downcast::<libadwaita::AlertDialog>().expect("a question");
    d.emit_by_name::<()>("response", &[&response]);
    d.force_close();
}
