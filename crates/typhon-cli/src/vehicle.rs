use crate::{bar, out, s, Cx, Res};
use clap::Subcommand;
use std::time::{Duration, Instant};
use typhon_core::vehicle::{AccelEvent, AccelStep};
use typhon_core::{Event, Vehicle, VehicleClass, VehicleState};

#[derive(Subcommand)]
pub enum Cmd {
    /// Show the vehicle's state
    Status { /// Keep updating until Ctrl-C
        #[arg(short, long)] watch: bool },
    /// Print vehicle messages as they arrive
    Messages,
    /// List vehicles heard on the link
    Vehicles,
    /// Arm the motors
    Arm { /// Skip pre-arm checks
        #[arg(long)] force: bool },
    /// Disarm the motors
    Disarm { /// Cut the motors even in flight
        #[arg(long)] force: bool },
    /// Change flight mode, or list modes when no name is given
    Mode { name: Option<String> },
    /// Take off to an altitude in metres (copter: arms if you also pass --arm)
    Takeoff { alt: Option<f32>, #[arg(long)] arm: bool },
    /// Return to launch
    Rtl,
    /// Land at the current position
    Land,
    /// Stop and hold: BRAKE/LOITER for copters, LOITER for planes, HOLD for rovers
    Hold,
    /// Go to a position in GUIDED mode
    Goto { #[arg(allow_negative_numbers = true)] lat: f64, #[arg(allow_negative_numbers = true)] lon: f64, /// Metres above home
        #[arg(allow_negative_numbers = true)] alt: Option<f32> },
    /// Change target altitude (metres above home) in GUIDED mode
    Alt { alt: f32 },
    /// Change target speed in m/s
    Speed { speed: f32 },
    /// Start the mission (AUTO), optionally at a waypoint
    Start { #[arg(long)] from: Option<u16> },
    /// Set home to the current position, or to the one given (altitude above sea level)
    Home { #[arg(allow_negative_numbers = true, requires_all = ["lon", "alt"])] lat: Option<f64>, #[arg(allow_negative_numbers = true)] lon: Option<f64>, #[arg(allow_negative_numbers = true)] alt: Option<f32> },
    /// Point the camera at a position (altitude above home)
    Roi { #[arg(allow_negative_numbers = true)] lat: f64, #[arg(allow_negative_numbers = true)] lon: f64, #[arg(default_value_t = 0.0)] alt: f32 },
    /// Turn the geofence on or off
    FenceEnable { #[arg(value_parser = ["on", "off"])] state: String },
    /// Spin one motor. Remove the propellers first
    MotorTest { motor: u8, #[arg(default_value_t = 5.0)] throttle: f32, #[arg(default_value_t = 2.0)] seconds: f32 },
    /// Set a servo output to a PWM value
    Servo { channel: u8, pwm: u16 },
    /// Switch a relay
    Relay { number: u8, #[arg(value_parser = ["on", "off"])] state: String },
    /// Reboot the autopilot
    Reboot { /// Stay in the bootloader
        #[arg(long)] bootloader: bool },
    /// Run pre-arm checks and show the results
    Prearm,
    /// Calibrate a sensor
    #[command(subcommand)]
    Calibrate(Cal),
    /// Read and write parameters
    #[command(subcommand)]
    Param(Param),
    /// Show message rates, or decode one message type
    Inspect { message: Option<String>, #[arg(short, long)] watch: bool },
    /// Mirror the link to other ground stations, e.g. udpout:192.168.1.5:14550
    Forward { #[arg(required = true)] to: Vec<String> },
    /// Send RTK corrections from an NTRIP caster (settings in config.toml)
    Ntrip,
    /// Files on the vehicle, over MAVLink FTP
    #[command(subcommand)]
    Ftp(Ftp),
}
#[derive(Subcommand)]
pub enum Cal { /// Six-position accelerometer calibration
    Accel, /// One-position accelerometer calibration for large vehicles
    AccelSimple, /// Rotate the vehicle through all directions
    Compass { /// Known true heading: calibrate without moving
        #[arg(long)] heading: Option<f32> }, Gyro, Baro, /// Set the current attitude as level
    Level }
#[derive(Subcommand)]
pub enum Param {
    /// List parameters, optionally only names containing the text (`*` works too)
    List { filter: Option<String>, /// Only values that differ from the firmware default
        #[arg(short = 'd', long)] changed: bool },
    Get { #[arg(required = true)] names: Vec<String> },
    /// Set one or more: NAME VALUE or NAME=VALUE ...
    Set { #[arg(required = true, allow_negative_numbers = true)] args: Vec<String> },
    /// Save all parameters to a file
    Save { file: std::path::PathBuf },
    /// Compare the vehicle with a file
    Diff { file: std::path::PathBuf },
    /// Write a file's values to the vehicle, showing the differences first
    Load { file: std::path::PathBuf, /// Also write sensor calibration and read-only values
        #[arg(long)] all: bool },
    /// Search the parameter documentation (works without a vehicle)
    Search { #[arg(required = true)] text: Vec<String>, #[arg(long, default_value = "copter")] vehicle: String },
    /// Show the documentation of one parameter
    Describe { name: String, #[arg(long, default_value = "copter")] vehicle: String },
}
#[derive(Subcommand)]
pub enum Ftp { Ls { #[arg(default_value = "/")] path: String }, Get { remote: String, local: Option<String> }, Put { local: String, remote: String }, Rm { remote: String } }

fn o<T: std::fmt::Display>(v: Option<T>, unit: &str) -> String { v.map(|v| format!("{v:.1}{unit}")).unwrap_or("-".into()) }
pub fn severity(n: u8) -> &'static str { ["EMERG", "ALERT", "CRIT", "ERROR", "WARN", "NOTICE", "INFO", "DEBUG"].get(n as usize).copied().unwrap_or("?") }
fn settle(v: &Vehicle) -> Result<VehicleState, String> {
    let end = Instant::now() + Duration::from_secs(4);
    loop { let st = v.state().map_err(s)?; if (st.roll.is_some() && st.version.is_some() && st.gps.is_some() && st.ekf.is_some() && st.battery().is_some()) || Instant::now() > end { return Ok(st); } std::thread::sleep(Duration::from_millis(50)); }
}
fn show(v: &VehicleState) -> String {
    let ver = v.version.as_ref().map(|x| format!("{} {} ({})", v.class.firmware_name(), x.flight, x.git)).unwrap_or_else(|| format!("{:?}", v.class));
    let pos = match (v.lat, v.lon) { (Some(a), Some(b)) => format!("{a:.7}, {b:.7}"), _ => "-".into() };
    let mut t = format!("Vehicle {}  {ver}\n", v.id.sys);
    let mut row = |k: &str, x: String| { t.push_str(&format!("{k:<10}{x}\n")); };
    row("State", format!("{}  {}{}", if v.armed { "ARMED" } else { "Disarmed" }, v.mode, if v.link_lost() { format!("  LINK LOST {:.0} s ago", v.heartbeat_age) } else { String::new() }));
    row("Pre-arm", match v.prearm_ok { Some(true) => "ready".into(), Some(false) => "not ready (see: typhon prearm)".into(), None => "-".into() });
    row("Position", pos); row("Altitude", format!("{} above home, {} above sea level, climb {}", o(v.alt_rel, " m"), o(v.alt_msl, " m"), o(v.climb, " m/s")));
    row("Speed", format!("ground {}, air {}", o(v.groundspeed, " m/s"), o(v.airspeed, " m/s"))); row("Attitude", format!("roll {} pitch {} heading {}", o(v.roll, "°"), o(v.pitch, "°"), o(v.heading, "°")));
    row("Home", format!("{} away", o(v.distance_home(), " m")));
    row("GPS", v.gps.as_ref().map(|g| format!("{}, {} satellites, HDOP {}", g.fix_name(), g.sats.map(|x| x.to_string()).unwrap_or("-".into()), g.hdop.map(|h| format!("{h:.2}")).unwrap_or("-".into()))).unwrap_or("-".into()));
    for b in &v.batteries { row("Battery", format!("{} {} {}", b.voltage.map(|v| format!("{v:.2} V")).unwrap_or("-".into()), o(b.current, " A"), b.remaining_pct.map(|p| format!("{p}%")).unwrap_or("-".into()))); }
    row("EKF", v.ekf.as_ref().map(|e| format!("{} (worst variance {:.2})", if !e.has_position() { "no position" } else if e.worst() < 0.5 { "good" } else if e.worst() < 0.8 { "marginal" } else { "bad" }, e.worst())).unwrap_or("-".into()));
    row("Waypoint", format!("{} of {}, {} to go", v.wp_current.map(|x| x.to_string()).unwrap_or("-".into()), v.wp_total.map(|x| x.to_string()).unwrap_or("-".into()), o(v.wp_dist, " m")));
    let bad = v.unhealthy(); if !bad.is_empty() { row("Unhealthy", bad.join(", ")); }
    row("Link", format!("{} received", o(v.link_quality, "%")));
    t
}
fn done(v: &Vehicle, what: &str) -> Res { let st = v.state().map_err(s)?; out!("{what}. {} {}", if st.armed { "Armed," } else { "Disarmed," }, st.mode); Ok(()) }

pub fn run(cx: &Cx, c: Cmd) -> Res {
    match c {
        Cmd::Vehicles => { let h = cx.hub()?; h.wait_vehicle(None, Duration::from_secs(10)); std::thread::sleep(Duration::from_millis(1500)); for i in h.vehicle_ids() { if let Some(v) = h.snapshot(i) { out!("{}\t{:?}\t{}\t{}", i.sys, v.class, v.mode, if v.armed { "armed" } else { "disarmed" }); } } }
        Cmd::Status { watch } => {
            let v = cx.vehicle()?; let mut st = settle(&v)?;
            loop { if cx.json { out!("{}", serde_json::to_string(&st).map_err(s)?); } else if watch { out!("\x1b[H\x1b[2J{}", show(&st)); } else { out!("{}", show(&st).trim_end()); } if !watch { break; } std::thread::sleep(Duration::from_millis(500)); st = v.state().map_err(s)?; }
        }
        Cmd::Messages => { let v = cx.vehicle()?; let rx = v.hub.subscribe(); for m in v.state().map_err(s)?.messages { out!("{:<6} {}", severity(m.severity), m.text); } for e in rx { if let Event::Text { severity: n, text, vehicle } = e { if vehicle == v.id { out!("{:<6} {text}", severity(n)); } } } }
        Cmd::Arm { force } => { let v = cx.vehicle()?; cx.confirm(if force { "Arm WITHOUT pre-arm checks? Propellers may start." } else { "Arm? Propellers may start." })?; v.arm(force).map_err(s)?; done(&v, "Armed")?; }
        Cmd::Disarm { force } => { let v = cx.vehicle()?; if force { cx.confirm("Cut the motors now? A flying vehicle will fall.")?; } v.disarm(force).map_err(s)?; done(&v, "Disarmed")?; }
        Cmd::Mode { name: None } => { let v = cx.vehicle()?; let e = Instant::now() + Duration::from_secs(2); while v.modes().is_empty() && Instant::now() < e { std::thread::sleep(Duration::from_millis(50)); } let cur = v.state().map_err(s)?.custom_mode; for (n, m) in v.modes() { out!("{} {n:>3} {m}", if n == cur { '*' } else { ' ' }); } }
        Cmd::Mode { name: Some(m) } => { let v = cx.vehicle()?; v.set_mode(&m).map_err(s)?; done(&v, "Mode set")?; }
        Cmd::Takeoff { alt, arm } => {
            let v = cx.vehicle()?; let alt = alt.unwrap_or(cx.config.takeoff_alt); let st = v.state().map_err(s)?;
            if !st.armed && !arm { return Err("the vehicle is disarmed; arm it first or pass --arm".into()); } cx.confirm(&format!("Take off to {alt} m?"))?;
            if st.class == VehicleClass::Copter { if st.mode != "GUIDED" { v.set_mode("GUIDED").map_err(s)?; } if !st.armed { v.arm(false).map_err(s)?; } v.takeoff(alt).map_err(s)?; } else { v.takeoff(alt).map_err(s)?; if !st.armed { v.arm(false).map_err(s)?; } }
            done(&v, "Taking off")?;
        }
        Cmd::Rtl => { let v = cx.vehicle()?; v.set_mode("RTL").map_err(s)?; done(&v, "RTL set")?; }
        Cmd::Land => { let v = cx.vehicle()?; let m = match v.state().map_err(s)?.class { VehicleClass::Copter => "LAND", VehicleClass::Plane => if v.modes().iter().any(|m| m.1 == "QLAND") { "QLAND" } else { "AUTOLAND" }, _ => return Err("this vehicle cannot land".into()) }; v.set_mode(m).map_err(s)?; done(&v, "Landing mode set")?; }
        Cmd::Hold => { let v = cx.vehicle()?; v.set_mode(hold_mode(v.state().map_err(s)?.class)).map_err(s)?; done(&v, "Hold set")?; }
        Cmd::Goto { lat, lon, alt } => { let v = cx.vehicle()?; if !v.state().map_err(s)?.armed { return Err("the vehicle is disarmed".into()); } if alt.is_none() { settle(&v)?; } v.goto(lat, lon, alt).map_err(s)?; done(&v, "On the way")?; }
        Cmd::Alt { alt } => { let v = cx.vehicle()?; settle(&v)?; v.change_altitude(alt).map_err(s)?; done(&v, "Altitude changed")?; }
        Cmd::Speed { speed } => { let v = cx.vehicle()?; v.change_speed(speed).map_err(s)?; done(&v, "Speed changed")?; }
        Cmd::Start { from } => { let v = cx.vehicle()?; if let Some(n) = from { v.set_current(n).map_err(s)?; } v.set_mode("AUTO").map_err(s)?; if v.state().map_err(s)?.armed { v.mission_start().map_err(s)?; } done(&v, "Mission mode set")?; }
        Cmd::Home { lat, lon, alt } => { let v = cx.vehicle()?; match (lat, lon, alt) { (Some(a), Some(b), Some(c)) => v.set_home(a, b, c), _ => v.set_home_here() }.map_err(s)?; out!("Home set."); }
        Cmd::Roi { lat, lon, alt } => { cx.vehicle()?.set_roi(lat, lon, alt).map_err(s)?; out!("Camera target set."); }
        Cmd::FenceEnable { state } => { cx.vehicle()?.fence_enable(state == "on").map_err(s)?; out!("Fence {state}."); }
        Cmd::MotorTest { motor, throttle, seconds } => { let v = cx.vehicle()?; cx.confirm(&format!("Spin motor {motor} at {throttle}% for {seconds} s? Propellers must be OFF."))?; v.motor_test(motor, throttle, seconds).map_err(s)?; out!("Motor {motor} running for {seconds} s."); }
        Cmd::Servo { channel, pwm } => { let v = cx.vehicle()?; cx.confirm(&format!("Move servo output {channel} to {pwm}?"))?; v.set_servo(channel, pwm).map_err(s)?; out!("Done."); }
        Cmd::Relay { number, state } => { let v = cx.vehicle()?; cx.confirm(&format!("Switch relay {number} {state}?"))?; v.set_relay(number, state == "on").map_err(s)?; out!("Done."); }
        Cmd::Reboot { bootloader } => { let v = cx.vehicle()?; cx.confirm("Reboot the autopilot?")?; v.reboot(bootloader).map_err(s)?; out!("Rebooting."); }
        Cmd::Prearm => { let v = cx.vehicle()?; settle(&v)?; let n = v.state().map_err(s)?.message_serial; let _ = v.prearm_checks(); std::thread::sleep(Duration::from_millis(1200)); let st = v.state().map_err(s)?; let new = (st.message_serial - n) as usize; let mut p: Vec<_> = st.messages.iter().rev().take(new).filter(|m| m.text.contains("PreArm") || m.text.contains("Arm:")).map(|m| m.text.clone()).collect(); p.sort(); p.dedup(); for x in &p { out!("{x}"); } if p.is_empty() { match st.prearm_ok { Some(false) => return Err("not ready, but the vehicle gave no reason".into()), Some(true) => out!("Ready to arm."), None => out!("The vehicle does not report pre-arm state.") } } else { return Err("not ready to arm".into()); } }
        Cmd::Calibrate(k) => calibrate(cx, k)?,
        Cmd::Param(p) => param(cx, p)?,
        Cmd::Inspect { message, watch } => { let v = cx.vehicle()?; std::thread::sleep(Duration::from_millis(2500));
            // Not every message is streamed, so ask for the one that was named. The rate lasts until the vehicle restarts.
            if let Some(n) = &message { let seen = || v.hub.message_stats().iter().any(|m| m.name.eq_ignore_ascii_case(n) && m.sys == v.id.sys);
                if !seen() { let id = typhon_core::message_id(&n.to_uppercase()).ok_or_else(|| format!("there is no message called {n}"))?; v.message_interval(id, 5.0).map_err(|e| format!("no {n} message received: {e}"))?; let t = Instant::now(); while !seen() && t.elapsed() < Duration::from_secs(2) { std::thread::sleep(Duration::from_millis(50)); } } }
            loop {
            let st = v.hub.message_stats(); if watch && !cx.json { out!("\x1b[H\x1b[2J"); }
            match &message { None => for m in &st { out!("{:>3}/{:<3} {:<32} {:>6.1} Hz {:>8}", m.sys, m.comp, m.name, m.hz, m.count); }, Some(n) => { let m = st.iter().find(|m| m.name.eq_ignore_ascii_case(n) && m.sys == v.id.sys).ok_or_else(|| format!("no {n} message received"))?; out!("{}", serde_json::to_string_pretty(&m.last.decode().ok_or("message cannot be decoded")?).map_err(s)?); } }
            if !watch { break; } std::thread::sleep(Duration::from_millis(500)); } }
        Cmd::Forward { to } => { let v = cx.vehicle()?; for t in to { v.hub.forward(t.parse()?); } out!("Forwarding. Ctrl-C to stop."); loop { std::thread::sleep(Duration::from_secs(5)); for l in v.hub.links() { out!("{} {:?} rx {} tx {}", l.spec, l.state, l.rx_bytes, l.tx_bytes); } } }
        Cmd::Ntrip => { let n = &cx.config.ntrip; if n.host.is_empty() { return Err(format!("set [ntrip] host, mountpoint, user and password in {}", typhon_core::config::path().display())); } let v = cx.vehicle()?; let h = v.hub.start_ntrip(typhon_core::ntrip::NtripConfig { host: n.host.clone(), port: n.port, mountpoint: n.mountpoint.clone(), user: n.user.clone(), password: n.password.clone() }); loop { std::thread::sleep(Duration::from_secs(2)); let st = v.state().map_err(s)?; out!("{} ({} bytes), GPS {}", h.status.lock().unwrap(), h.bytes.load(std::sync::atomic::Ordering::Relaxed), st.gps.map(|g| g.fix_name()).unwrap_or("-")); } }
        Cmd::Ftp(f) => { let v = cx.vehicle()?; let mut t = typhon_core::ftp::Ftp::new(&v); match f {
            Ftp::Ls { path } => for e in t.list(&path).map_err(s)? { out!("{}\t{}", if e.is_dir { "dir".into() } else { e.size.to_string() }, e.name); },
            Ftp::Get { remote, local } => { let l = local.unwrap_or_else(|| remote.rsplit('/').next().unwrap_or("file").into()); let d = t.read(&remote, &mut bar(&remote)).map_err(s)?; std::fs::write(&l, &d).map_err(s)?; out!("{l}: {} bytes", d.len()); }
            Ftp::Put { local, remote } => { let d = std::fs::read(&local).map_err(|e| format!("{local}: {e}"))?; t.write(&remote, &d, &mut bar(&remote)).map_err(s)?; out!("{remote}: {} bytes", d.len()); }
            Ftp::Rm { remote } => { cx.confirm(&format!("Delete {remote} on the vehicle?"))?; t.remove(&remote).map_err(s)?; out!("Deleted."); } } }
    }
    Ok(())
}
pub fn hold_mode(c: VehicleClass) -> &'static str { match c { VehicleClass::Copter => "LOITER", VehicleClass::Plane => "LOITER", VehicleClass::Sub => "ALT_HOLD", _ => "HOLD" } }

fn enter(p: &str) -> Res { eprint!("{p}, then press Enter "); let mut l = String::new(); if std::io::stdin().read_line(&mut l).map_err(s)? == 0 { return Err("input closed".into()); } Ok(()) }
fn calibrate(cx: &Cx, k: Cal) -> Res {
    let v = cx.vehicle()?; if v.state().map_err(s)?.armed { return Err("disarm first".into()); }
    match k {
        Cal::Gyro => { v.calibrate_gyro().map_err(s)?; out!("Gyros calibrated."); }
        Cal::Baro => { v.calibrate_baro().map_err(s)?; out!("Barometer calibrated."); }
        Cal::Level => { cx.confirm("Is the vehicle level?")?; v.calibrate_level().map_err(s)?; out!("Level saved."); }
        Cal::AccelSimple => { cx.confirm("Is the vehicle level and still?")?; v.calibrate_accel_simple().map_err(s)?; out!("Accelerometers calibrated. Reboot to use them."); }
        Cal::Accel => { let mut c = v.calibrate_accel().map_err(s)?; loop { match c.next(Duration::from_secs(20)) {
            Some(AccelEvent::Place(p)) => { enter(match p { AccelStep::Level => "Place the vehicle level", AccelStep::Left => "Place it on its LEFT side", AccelStep::Right => "Place it on its RIGHT side", AccelStep::NoseDown => "Point the nose DOWN", AccelStep::NoseUp => "Point the nose UP", AccelStep::Back => "Place it on its BACK" })?; c.confirm(); }
            Some(AccelEvent::Success) => { out!("Accelerometers calibrated. Reboot to use them."); break; } Some(AccelEvent::Failed) => return Err("calibration failed; hold the vehicle still at each step and try again".into()), None => return Err("the vehicle stopped answering".into()) } } }
        Cal::Compass { heading: Some(h) } => { v.compass_large_vehicle(h).map_err(s)?; out!("Compass offsets set."); }
        Cal::Compass { heading: None } => { v.compass_start().map_err(s)?; eprintln!("Rotate the vehicle through every direction. Ctrl-C stops watching."); let mut last = String::new(); loop { std::thread::sleep(Duration::from_millis(300)); let st = v.state().map_err(s)?; let l = st.mag_cal.iter().map(|c| format!("compass {}: {} {}%{}", c.compass + 1, c.status_name(), c.pct, c.fitness.map(|f| format!(" fitness {f:.1}")).unwrap_or_default())).collect::<Vec<_>>().join("  "); if l != last { out!("{l}"); last = l; } if !st.mag_cal.is_empty() && st.mag_cal.iter().all(|c| c.done()) { if st.mag_cal.iter().all(|c| c.status == 4) { if st.mag_cal.iter().any(|c| !c.autosaved) { v.compass_accept().map_err(s)?; } out!("Saved. Reboot to use it."); break; } let _ = v.compass_cancel(); return Err("calibration failed; move away from metal and try again".into()); } } }
    }
    Ok(())
}
fn param(cx: &Cx, p: Param) -> Res {
    use typhon_core::params::format_value as fv;
    match p {
        Param::List { filter, changed } => {
            let v = cx.vehicle()?; let all = v.fetch_params(&mut bar("Parameters")).map_err(s)?; let pat = filter.unwrap_or_default().to_uppercase();
            let sel = all.iter().filter(|(k, x)| glob(&pat, k) && (!changed || x.default.is_some_and(|d| d != x.value)));
            if cx.json { out!("{}", serde_json::to_string(&sel.collect::<std::collections::BTreeMap<_, _>>()).map_err(s)?); } else { for (k, x) in sel { match x.default { Some(d) if d != x.value => out!("{k:<17}{:<14}default {}", fv(x.value), fv(d)), _ => out!("{k:<17}{}", fv(x.value)) } } }
        }
        Param::Get { names } => { let v = cx.vehicle()?; for n in names { let n = n.to_uppercase(); out!("{n:<17}{}", fv(v.read_param(&n).map_err(s)?.value)); } }
        Param::Set { args } => {
            let pairs: Vec<(String, f32)> = if args.iter().all(|a| a.contains('=')) { args.iter().filter_map(|a| a.split_once('=')).map(|(a, b)| Ok((a.trim().to_uppercase(), b.trim().parse().map_err(|_| format!("'{b}' is not a number"))?))).collect::<Result<_, String>>()? } else if args.len() == 2 { vec![(args[0].to_uppercase(), args[1].parse().map_err(|_| format!("'{}' is not a number", args[1]))?)] } else { return Err("use NAME VALUE or NAME=VALUE ...".into()) };
            let v = cx.vehicle()?; for (n, x) in pairs { let old = v.read_param(&n).map_err(s)?.value; let new = v.set_param(&n, x).map_err(s)?; out!("{n:<17}{} -> {}", fv(old), fv(new)); }
        }
        Param::Save { file } => { let v = cx.vehicle()?; if file.exists() { cx.confirm(&format!("{} exists. Replace it?", file.display()))?; } let p = v.fetch_params(&mut bar("Parameters")).map_err(s)?; use typhon_plan::files as f; f::save_text(&file, &f::to_param_text(p.iter().map(|(k, x)| (k.as_str(), short(x.value))), f::ParamStyle::MissionPlanner)).map_err(s)?; out!("{}: {} parameters", file.display(), p.len()); }
        Param::Diff { file } => { let v = cx.vehicle()?; let d = differences(&v, &file)?; for x in &d { out!("{:<17}vehicle {:<14}file {}", x.name, x.left.map(|a| a.to_string()).unwrap_or("-".into()), x.right.map(|a| a.to_string()).unwrap_or("-".into())); } if d.is_empty() { out!("No differences."); } }
        Param::Load { file, all } => {
            let v = cx.vehicle()?; let st = v.state().map_err(s)?; if st.armed { return Err("disarm before loading parameters".into()); } let class = st.class.firmware_name().trim_start_matches("Ardu").to_string(); let docs = crate::fw::docs(cx, &class, None).ok(); if docs.is_none() && !all { return Err("cannot tell which values are sensor calibration without the documentation; go online or pass --all".into()); }
            let mut w = vec![]; for x in differences(&v, &file)? { let (Some(a), Some(b)) = (x.left, x.right) else { continue }; if !all && docs.as_ref().and_then(|d| d.get(&x.name)).is_some_and(|m| m.calibration || m.read_only || m.volatile) { out!("{:<17}skipped (belongs to this vehicle)", x.name); continue; } out!("{:<17}{a} -> {b}", x.name); w.push((x.name, b as f32)); }
            if w.is_empty() { out!("Nothing to write."); return Ok(()); } cx.confirm(&format!("Write {} parameters?", w.len()))?; let mut bad = vec![]; for (n, x) in &w { if let Err(e) = v.set_param(n, *x) { bad.push(e.to_string()); } }
            // Enabling a feature can make more parameters appear; those need a second pass.
            out!("{} written, {} failed.", w.len() - bad.len(), bad.len()); for b in &bad { out!("  {b}"); } if !bad.is_empty() { return Err("some values were not written; if they belong to a feature you just enabled, reboot and load again".into()); }
        }
        Param::Search { text, vehicle } => for m in crate::fw::docs(cx, &vehicle, None)?.search(&text.join(" "), 25) { out!("{:<17}{}", m.name, m.display_name); },
        Param::Describe { name, vehicle } => { let d = crate::fw::docs(cx, &vehicle, None)?; let m = d.get(&name.to_uppercase()).ok_or(format!("no documentation for {name}"))?; out!("{}  {}\n{}", m.name, m.display_name, m.description); if let Some((a, b)) = m.range { out!("Range {a} to {b} {}", m.units.clone().unwrap_or_default()); } for (v, t) in &m.values { out!("  {v}: {t}"); } for (v, t) in &m.bitmask { out!("  bit {v} (+{}): {t}", 1u64 << v); } if m.reboot_required { out!("Needs a reboot."); } }
    }
    Ok(())
}
/// f32 to the f64 with the same short decimal text, so files say 0.1 and not 0.10000000149.
fn short(v: f32) -> f64 { v.to_string().parse().unwrap_or(v as f64) }
fn differences(v: &Vehicle, file: &std::path::Path) -> Result<Vec<typhon_plan::files::ParamDiff>, String> {
    use typhon_plan::files as f; let f::Loaded::Params(p) = f::load(file).map_err(|e| format!("{}: {e}", file.display()))? else { return Err(format!("{} is not a parameter file", file.display())) }; for w in &p.warnings { eprintln!("warning: {w}"); }
    let mine = v.fetch_params(&mut bar("Parameters")).map_err(s)?.into_iter().map(|(k, x)| (k, short(x.value))).collect(); Ok(f::diff_params(&mine, &p.values))
}
/// Substring match, or `*` wildcards when present.
fn glob(p: &str, t: &str) -> bool {
    if !p.contains('*') { return t.contains(p); }
    let mut parts = p.split('*'); let first = parts.next().unwrap_or(""); let Some(mut r) = t.strip_prefix(first) else { return false }; let v: Vec<_> = parts.collect();
    for (i, q) in v.iter().enumerate() { if i + 1 == v.len() { return r.ends_with(q); } match r.find(q) { Some(x) => r = &r[x + q.len()..], None => return false } } true
}
#[cfg(test)]
mod tests { #[test] fn cli_is_consistent() { use clap::CommandFactory; crate::Cli::command().debug_assert(); } #[test] fn globs() { use super::glob; assert!(glob("ATC", "ATC_X")); assert!(glob("ATC*P", "ATC_RAT_P")); assert!(!glob("ATC*P", "ATC_RAT_D")); assert!(glob("*", "A")); assert!(!glob("X*", "AX")); } }
