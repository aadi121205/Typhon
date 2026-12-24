//! Live check against a SITL vehicle: `sitlcheck tcp:127.0.0.1:5960 [slow]`. Changes parameters and flies; never point it at real hardware.
use std::time::{Duration, Instant};
use typhon_core::*;
fn step<T: std::fmt::Debug>(n: &str, fails: &mut u32, f: impl FnOnce() -> Result<T>) -> Option<T> {
    let t = Instant::now(); let r = f(); let ms = t.elapsed().as_millis();
    match r { Ok(v) => { println!("ok   {n} ({ms} ms)"); Some(v) } Err(e) => { println!("FAIL {n} ({ms} ms): {e}"); *fails += 1; None } }
}
fn wait(s: f32, f: impl Fn() -> bool) -> Result<()> { let e = Instant::now() + Duration::from_secs_f32(s); while !f() { if Instant::now() > e { return Err(Error::Timeout("condition".into())); } std::thread::sleep(Duration::from_millis(50)); } Ok(()) }
fn main() {
    let a: Vec<String> = std::env::args().collect(); let hub = Hub::new(); let mut n = 0; let f = &mut n;
    let dir = std::env::temp_dir().join(format!("typhon-check-{}", std::process::id())); hub.set_tlog_dir(Some(dir.clone()));
    hub.connect(a[1].parse().expect("address")); let Some(v) = hub.wait_vehicle(None, Duration::from_secs(20)) else { println!("FAIL no vehicle"); std::process::exit(1) };
    let st = || v.state().unwrap(); let class = st().class; println!("vehicle {:?} {:?}", v.id, class);
    step("telemetry", f, || wait(10.0, || st().roll.is_some() && st().version.is_some() && st().batteries.first().is_some_and(|b| b.voltage.is_some())));
    println!("     firmware {:?}", st().version.map(|x| (x.flight, x.git, x.board_id)));
    let p = step("params over ftp", f, || v.fetch_params(&mut |_, _| true)).unwrap_or_default(); println!("     {} params, {} with defaults, {} changed", p.len(), p.values().filter(|x| x.default.is_some()).count(), p.values().filter(|x| x.default.is_some_and(|d| d != x.value)).count());
    let q = step("params classic", f, || v.fetch_params_classic(&mut |_, _| true)).unwrap_or_default();
    let diff: Vec<_> = q.iter().filter(|(k, x)| p.get(*k).is_none_or(|y| y.value != x.value && !k.starts_with("STAT_"))).map(|(k, _)| k).take(5).collect(); println!("     classic {} params, mismatches {diff:?}", q.len()); if q.len() != p.len() || !diff.is_empty() { *f += 1; println!("FAIL param sets differ"); }
    step("param write", f, || { let o = v.read_param("FENCE_RADIUS")?.value; v.set_param("FENCE_RADIUS", o + 7.5)?; let r = v.read_param("FENCE_RADIUS")?.value; v.set_param("FENCE_RADIUS", o)?; if r == o + 7.5 { Ok(()) } else { Err(Error::Invalid(format!("read back {r}"))) } });
    println!("     bad param: {:?}", v.set_param("NOPE_XYZ", 1.0));
    step("modes list", f, || wait(8.0, || v.modes().len() > 5)); println!("     {:?}", v.modes().iter().map(|m| m.1.clone()).collect::<Vec<_>>());
    println!("     bad mode: {:?}", v.set_mode("BANANA"));
    step("position", f, || wait(60.0, || st().lat.is_some() && st().ekf.is_some_and(|e| e.has_position()) && st().home.is_some()));
    let h = st().home.unwrap_or_default();
    let mk = |i: usize, c: u16, a: f32| MissionItem::global(c, 3, h.0 + 0.001 * (i % 7) as f64, h.1 + 0.001 * (i % 5) as f64, a);
    let mut m = vec![MissionItem::global(16, 0, h.0, h.1, h.2), mk(0, 22, 30.0)]; for i in 1..120 { m.push(mk(i, 16, 30.0 + (i % 9) as f32)); } let mut j = mk(0, 177, 0.0); j.x = 0; j.y = 0; j.frame = 0; j.params = [2.0, 1.0, 0.0, 0.0]; m.push(j); m.iter_mut().enumerate().for_each(|(i, x)| x.seq = i as u16);
    step("mission upload 122", f, || v.upload_plan(PlanKind::Mission, &m, &mut |_, _| true));
    let d = step("mission download", f, || v.download_plan(PlanKind::Mission, &mut |_, _| true)).unwrap_or_default();
    let bad: Vec<_> = m.iter().zip(&d).skip(1).filter(|(a, b)| a.command != b.command || (a.x - b.x).abs() > 1 || (a.y - b.y).abs() > 1 || (a.z - b.z).abs() > 0.02).take(3).collect(); if d.len() != m.len() || !bad.is_empty() { *f += 1; println!("FAIL mission differs: {} vs {} {bad:?}", d.len(), m.len()); }
    let fence: Vec<MissionItem> = [(-0.01, -0.01), (-0.01, 0.01), (0.01, 0.01), (0.01, -0.01)].iter().enumerate().map(|(i, (a, b))| { let mut x = MissionItem::global(5001, 0, h.0 + a, h.1 + b, 0.0); x.seq = i as u16; x.params[0] = 4.0; x }).collect();
    step("fence round trip", f, || { v.upload_plan(PlanKind::Fence, &fence, &mut |_, _| true)?; let g = v.download_plan(PlanKind::Fence, &mut |_, _| true)?; v.clear_plan(PlanKind::Fence)?; if g.len() == 4 && g[2].x == fence[2].x { Ok(()) } else { Err(Error::Invalid(format!("{g:?}"))) } });
    step("rally round trip", f, || { v.upload_plan(PlanKind::Rally, &[MissionItem::global(5100, 3, h.0 + 0.002, h.1, 40.0)], &mut |_, _| true)?; let g = v.download_plan(PlanKind::Rally, &mut |_, _| true)?; v.clear_plan(PlanKind::Rally)?; if g.len() == 1 { Ok(()) } else { Err(Error::Invalid(format!("{g:?}"))) } });
    step("arm (waits for pre-arm)", f, || { let e = Instant::now() + Duration::from_secs(60); if class == VehicleClass::Copter { v.set_mode("GUIDED")?; } else if class == VehicleClass::Plane { v.set_param("TKOFF_ALT", 40.0)?; v.set_mode("FBWA")?; } else { v.set_mode("GUIDED")?; } loop { match v.arm(false) { Ok(()) => return Ok(()), Err(x) if Instant::now() > e => return Err(x), Err(x) => { println!("     arm: {x}"); std::thread::sleep(Duration::from_secs(2)); } } } });
    println!("     reboot while armed: {:?}", v.reboot(false));
    if class != VehicleClass::Rover { step("takeoff", f, || { v.takeoff(20.0)?; wait(60.0, || st().alt_rel.unwrap_or(0.0) > 15.0) }); if class == VehicleClass::Plane { let _ = wait(20.0, || st().airspeed.unwrap_or(0.0) > 15.0); } }
    let (la, lo) = (h.0 + 0.0008, h.1 + 0.0008); step("goto", f, || { v.goto(la, lo, Some(40.0))?; wait(5.0, || st().mode == "GUIDED")?; let d0 = st().distance_home().unwrap_or(0.0); wait(40.0, || st().distance_home().unwrap_or(0.0) > d0 + 40.0 || st().distance_home().unwrap_or(0.0) > 90.0) });
    println!("     alt {:?} speed {:?} airborne {} landed {:?} target {:?} quality {:?}", st().alt_rel, st().groundspeed, st().airborne(), st().landed, st().nav_target, st().link_quality);
    step("rtl", f, || v.set_mode("RTL"));
    step("force disarm", f, || v.disarm(true));
    let l = step("log list", f, || v.list_logs()).unwrap_or_default(); if let Some(x) = l.iter().filter(|x| x.size > 0 && x.size < 30_000_000).max_by_key(|x| x.size) { let t = Instant::now(); let p = dir.join("log.bin"); if step(&format!("log download {} bytes", x.size), f, || v.download_log(x, &p, &mut |_, _| true)).is_some() { let b = std::fs::read(&p).unwrap(); println!("     {:.1} MB/s, header {:02x?}, size match {}", b.len() as f64 / 1e6 / t.elapsed().as_secs_f64(), &b[..4], b.len() == x.size as usize); } }
    step("ftp list", f, || ftp::Ftp::new(&v).list("/")).map(|d| println!("     {} entries", d.len()));
    step("compass cal start/cancel", f, || { v.compass_start()?; let r = wait(5.0, || !st().mag_cal.is_empty()); v.compass_cancel()?; r });
    println!("     last messages {:?}", st().messages.iter().rev().take(4).map(|m| m.text.clone()).collect::<Vec<_>>());
    let t = std::fs::read_dir(&dir).unwrap().flatten().find(|e| e.path().extension().is_some_and(|x| x == "tlog")).unwrap().path(); drop(v.clone()); std::thread::sleep(Duration::from_secs(6));
    let h2 = Hub::new(); h2.set_quiet(true); let id = h2.connect(LinkSpec::Replay { path: t }); step("tlog replay", f, || { wait(5.0, || h2.replay(id).unwrap().duration_us.load(std::sync::atomic::Ordering::Relaxed) > 0)?; h2.replay(id).unwrap().speed_pct.store(5000, std::sync::atomic::Ordering::Relaxed); wait(10.0, || h2.vehicle_ids().first().and_then(|i| h2.snapshot(*i)).is_some_and(|s| s.roll.is_some() && s.lat.is_some())) });
    let _ = std::fs::remove_dir_all(&dir); println!("{}", if n == 0 { "ALL OK".into() } else { format!("{n} FAILED") }); std::process::exit((n > 0) as i32);
}
