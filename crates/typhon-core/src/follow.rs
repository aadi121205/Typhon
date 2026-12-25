//! Follow me and moving base: the position of a GPS receiver on this computer (or a boat, or a car) becomes the
//! vehicle's target.
//!
//! In GUIDED the target is the position moved by the chosen distance and bearing, at the chosen height above home. In
//! FOLLOW the raw position is reported with FOLLOW_TARGET and the vehicle keeps its own `FOLL_OFS_*` offsets.
//!
//! Nothing is sent unless the vehicle is armed, flying and in the mode it was in at the start, and the fix is fresh,
//! accurate and continuous. Once ended it never starts again by itself.
use crate::link::{Conn, LinkSpec};
use crate::rtkbase::{Demux, Packet};
use crate::{Error, Result, Vehicle, VehicleClass, VehicleState};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use typhon_plan::geo::{destination, haversine};
use typhon_plan::LatLon;

/// A fix older than this is not sent.
pub const STALE: Duration = Duration::from_secs(3);
/// Without a usable fix for this long, following ends.
pub const GIVE_UP: Duration = Duration::from_secs(30);
/// Faster than this between two fixes is a jump, m/s (270 km/h).
const MAX_SPEED: f64 = 75.0;
/// A target this far from the vehicle is more likely a wrong receiver, a wrong vehicle, or a bad fix after a gap.
/// Checked before every position that is sent.
const MAX_REACH: f64 = 500.0;
const SEND_EVERY: Duration = Duration::from_millis(250);
const GPSD: u16 = 2947;

/// Where the position comes from.
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    /// A gpsd daemon, JSON protocol.
    Gpsd { host: String, port: u16 },
    /// A receiver that speaks NMEA or UBX NAV-PVT, on a serial port or over TCP.
    Receiver(LinkSpec),
}

impl std::str::FromStr for Source {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, String> {
        let s = s.trim();
        if s.is_empty() || s == "gpsd" { return Ok(Self::Gpsd { host: "127.0.0.1".into(), port: GPSD }); }
        if let Some(r) = s.strip_prefix("gpsd:") {
            let (h, p) = r.rsplit_once(':').unwrap_or((r, "2947"));
            return Ok(Self::Gpsd { host: h.into(), port: p.parse().map_err(|_| format!("bad port in '{s}'"))? });
        }
        match s.parse::<LinkSpec>()? {
            l @ (LinkSpec::Serial { .. } | LinkSpec::Tcp { .. }) => Ok(Self::Receiver(l)),
            _ => Err("give gpsd, tcp:HOST:PORT or a serial port such as /dev/ttyUSB0:9600".into()),
        }
    }
}
impl std::fmt::Display for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self { Self::Gpsd { host, port } => write!(f, "gpsd:{host}:{port}"), Self::Receiver(l) => write!(f, "{l}") }
    }
}

/// One position from the receiver.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fix {
    pub lat: f64,
    pub lon: f64,
    pub alt_msl: Option<f64>,
    /// m/s over ground.
    pub speed: Option<f64>,
    /// Degrees from true north, the direction of travel.
    pub course: Option<f64>,
    pub h_acc: Option<f64>,
    pub hdop: Option<f64>,
    pub sats: Option<u32>,
    /// The receiver's own clock, so that a frozen receiver repeating itself is noticed.
    pub time_ms: Option<u64>,
    /// False when the receiver says it has no fix.
    pub valid: bool,
}

impl Fix {
    pub fn at(lat: f64, lon: f64) -> Self { Self { lat, lon, alt_msl: None, speed: None, course: None, h_acc: None, hdop: None, sats: None, time_ms: None, valid: true } }
    fn pos(&self) -> LatLon { LatLon::new(self.lat, self.lon) }
    /// Why this fix is too poor to fly by.
    pub fn poor(&self) -> Option<String> {
        if !self.valid || !self.pos().is_valid() || (self.lat == 0.0 && self.lon == 0.0) { return Some("the receiver has no fix".into()); }
        if let Some(h) = self.h_acc.filter(|h| *h > 10.0) { return Some(format!("accuracy is only {h:.0} m")); }
        if let Some(h) = self.hdop.filter(|h| *h > 3.0) { return Some(format!("HDOP is {h:.1}")); }
        if let Some(n) = self.sats.filter(|n| *n < 5) { return Some(format!("only {n} satellites")); }
        None
    }
}

/// `$__GGA` gives a fix; speed and course come from the last `$__RMC` or `$__VTG`.
#[derive(Default)]
pub struct Nmea { speed: Option<f64>, course: Option<f64> }

impl Nmea {
    /// Sentences without a correct checksum are ignored.
    pub fn sentence(&mut self, s: &str) -> Option<Fix> {
        let (body, sum) = s.strip_prefix('$')?.split_once('*')?;
        if u8::from_str_radix(sum.get(..2)?, 16).ok()? != body.bytes().fold(0, |a, b| a ^ b) { return None; }
        let f: Vec<&str> = body.split(',').collect();
        let num = |i: usize| f.get(i).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite());
        let angle = |i: usize, neg: &str| -> Option<f64> {
            let v = num(i)?; let d = (v / 100.0).floor(); let a = d + (v - d * 100.0) / 60.0;
            Some(if f.get(i + 1) == Some(&neg) { -a } else { a })
        };
        match f.first()?.get(2..)? {
            "GGA" => {
                let time_ms = num(1).map(|t| { let h = (t / 10_000.0).floor(); let m = ((t - h * 10_000.0) / 100.0).floor(); ((h * 3600.0 + m * 60.0 + t - h * 10_000.0 - m * 100.0) * 1000.0).round() as u64 });
                let quality = num(6).unwrap_or(0.0) as u32;
                let (lat, lon) = (angle(2, "S"), angle(4, "W"));
                Some(Fix { lat: lat.unwrap_or(0.0), lon: lon.unwrap_or(0.0), alt_msl: num(9), speed: self.speed, course: self.course, h_acc: None, hdop: num(8), sats: num(7).map(|n| n as u32), time_ms,
                    // 6 is dead reckoning.
                    valid: lat.is_some() && lon.is_some() && matches!(quality, 1..=5) })
            }
            "RMC" => { if f.get(2) == Some(&"A") { self.speed = num(7).map(|k| k * 0.514444); self.course = num(8); } else { (self.speed, self.course) = (None, None); } None }
            "VTG" => { self.course = num(1); self.speed = num(7).map(|k| k / 3.6); None }
            _ => None,
        }
    }
}

/// UBX NAV-PVT (class 0x01, id 0x07).
pub fn nav_pvt(p: &[u8]) -> Option<Fix> {
    if p.len() < 92 { return None; }
    let i = |o: usize| i32::from_le_bytes([p[o], p[o + 1], p[o + 2], p[o + 3]]) as f64;
    let speed = i(60) / 1000.0;
    Some(Fix { lat: i(28) * 1e-7, lon: i(24) * 1e-7, alt_msl: Some(i(36) / 1000.0), speed: Some(speed), course: (speed > 0.5).then(|| (i(64) * 1e-5).rem_euclid(360.0)), h_acc: Some(u32::from_le_bytes([p[40], p[41], p[42], p[43]]) as f64 / 1000.0), hdop: None, sats: Some(p[23] as u32),
        time_ms: Some(u32::from_le_bytes([p[0], p[1], p[2], p[3]]) as u64), valid: matches!(p[20], 2..=4) && p[21] & 1 != 0 })
}

/// gpsd's JSON reports: TPV is a fix, SKY says how good the sky is.
#[derive(Default)]
pub struct Gpsd { hdop: Option<f64>, sats: Option<u32> }

impl Gpsd {
    pub fn line(&mut self, s: &str) -> Option<Fix> {
        let v: serde_json::Value = serde_json::from_str(s).ok()?;
        let n = |k: &str| v.get(k).and_then(|x| x.as_f64());
        match v.get("class")?.as_str()? {
            "SKY" => {
                if let Some(h) = n("hdop") { self.hdop = Some(h); }
                if let Some(u) = n("uSat") { self.sats = Some(u as u32); } else if let Some(a) = v.get("satellites").and_then(|a| a.as_array()) { self.sats = Some(a.iter().filter(|s| s.get("used").and_then(|u| u.as_bool()) == Some(true)).count() as u32); }
                None
            }
            "TPV" => {
                let (lat, lon) = (n("lat"), n("lon"));
                // Time of day from "2026-01-02T10:11:12.500Z".
                let time_ms = v.get("time").and_then(|t| t.as_str()).and_then(|t| { let mut p = t.split_once('T')?.1.trim_end_matches('Z').split(':'); let h: f64 = p.next()?.parse().ok()?; let m: f64 = p.next()?.parse().ok()?; let s: f64 = p.next()?.parse().ok()?; Some(((h * 3600.0 + m * 60.0 + s) * 1000.0).round() as u64) });
                Some(Fix { lat: lat.unwrap_or(0.0), lon: lon.unwrap_or(0.0), alt_msl: n("altMSL").or_else(|| n("alt")), speed: n("speed"), course: n("track"), h_acc: n("eph"), hdop: self.hdop, sats: self.sats, time_ms, valid: n("mode").is_some_and(|m| m >= 2.0) && lat.is_some() && lon.is_some() })
            }
            _ => None,
        }
    }
}

/// Decides which fixes may be flown to.
#[derive(Default)]
pub struct Filter { last: Option<(Fix, Instant)> }

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Good,
    /// Do not send this one.
    Poor(String),
    /// The position moved further than anything can; end following.
    Jump(f64),
}

impl Filter {
    pub fn check(&mut self, f: &Fix, now: Instant) -> Verdict {
        if let Some(why) = f.poor() { return Verdict::Poor(why); }
        if let Some((l, t)) = &self.last {
            if f.time_ms.is_some() && f.time_ms == l.time_ms { return Verdict::Poor("the receiver's clock stands still".into()); }
            let d = haversine(l.pos(), f.pos());
            // Sentences arrive in bursts, so never assume less than a fifth of a second between two.
            let dt = now.saturating_duration_since(*t).as_secs_f64().max(0.2);
            if d > 25.0 + MAX_SPEED * dt + 2.0 * f.h_acc.unwrap_or(0.0) { return Verdict::Jump(d); }
        }
        self.last = Some((*f, now));
        Verdict::Good
    }
    /// The newest good fix, unless it is too old to use.
    pub fn fresh(&self, now: Instant) -> Option<Fix> { self.last.as_ref().filter(|(_, t)| now.saturating_duration_since(*t) <= STALE).map(|(f, _)| *f) }
    fn since(&self, now: Instant) -> Option<Duration> { self.last.as_ref().map(|(_, t)| now.saturating_duration_since(*t)) }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    /// Metres above home. Ignored by rovers and boats.
    pub height_m: f32,
    pub distance_m: f32,
    /// Where the vehicle goes, seen from the receiver.
    pub bearing_deg: f32,
    /// Measure the bearing from the direction of travel instead of from north.
    pub relative: bool,
}
impl Default for Settings { fn default() -> Self { Self { height_m: 20.0, distance_m: 10.0, bearing_deg: 180.0, relative: false } } }

/// Lowest height following accepts.
pub fn min_height(c: VehicleClass) -> f32 { match c { VehicleClass::Copter => 5.0, VehicleClass::Plane => 40.0, _ => 0.0 } }

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode { Guided, Follow }

/// Whether following may start now, and how.
pub fn may_start(s: &VehicleState, set: &Settings) -> std::result::Result<Mode, String> {
    if !matches!(s.class, VehicleClass::Copter | VehicleClass::Plane | VehicleClass::Rover) { return Err("Following works with copters, planes, rovers and boats".into()); }
    if s.link_lost() { return Err("The link to the vehicle is lost".into()); }
    if !s.armed { return Err("Arm and take off first".into()); }
    if s.class != VehicleClass::Rover && !s.airborne() { return Err("Take off first".into()); }
    let mode = match s.mode.as_str() { "GUIDED" => Mode::Guided, "FOLLOW" => Mode::Follow, m => return Err(format!("Switch to GUIDED first (the vehicle is in {m})")) };
    if s.class != VehicleClass::Rover && !(min_height(s.class)..=1000.0).contains(&set.height_m) { return Err(format!("The height must be from {:.0} to 1000 m above home", min_height(s.class))); }
    if !(0.0..=1000.0).contains(&set.distance_m) || !set.bearing_deg.is_finite() { return Err("The distance must be from 0 to 1000 m".into()); }
    Ok(mode)
}

/// Why following has to end, if it does.
pub fn must_stop(s: &VehicleState, mode: Mode) -> Option<String> {
    let want = match mode { Mode::Guided => "GUIDED", Mode::Follow => "FOLLOW" };
    if s.link_lost() { Some("The link to the vehicle was lost".into()) }
    else if !s.armed { Some("The vehicle was disarmed".into()) }
    else if s.mode != want { Some(format!("The mode changed to {}", s.mode)) }
    else if s.class != VehicleClass::Rover && !s.airborne() { Some("The vehicle is no longer flying".into()) }
    else { None }
}

/// Where the vehicle should be in GUIDED. `course` is the last known direction of travel.
pub fn target(f: &Fix, set: &Settings, course: Option<f64>) -> Option<LatLon> {
    let base = if set.relative { course? } else { 0.0 };
    Some(if set.distance_m < 0.1 { f.pos() } else { destination(f.pos(), (base + set.bearing_deg as f64).rem_euclid(360.0), set.distance_m as f64) })
}

/// How far the vehicle would have to go.
fn reach(s: &VehicleState, to: LatLon) -> Option<f64> { Some(haversine(LatLon::new(s.lat?, s.lon?), to)) }

/// SET_POSITION_TARGET_GLOBAL_INT, position only, height above home.
fn position_target(sys: u8, comp: u8, p: LatLon, height: f32) -> [u8; 53] {
    let mut b = [0u8; 53];
    b[4..8].copy_from_slice(&((p.lat * 1e7).round() as i32).to_le_bytes()); b[8..12].copy_from_slice(&((p.lon * 1e7).round() as i32).to_le_bytes()); b[12..16].copy_from_slice(&height.to_le_bytes());
    // Ignore velocity, acceleration, yaw and yaw rate.
    b[48..50].copy_from_slice(&0x0DF8u16.to_le_bytes()); b[50] = sys; b[51] = comp; b[52] = 6; b
}
/// DO_REPOSITION as COMMAND_INT without the "change mode" flag, which is what planes take in GUIDED.
fn reposition(sys: u8, comp: u8, p: LatLon, height: f32) -> [u8; 35] {
    let mut b = [0u8; 35];
    for (i, v) in [-1.0f32, 0.0, 0.0, f32::NAN].iter().enumerate() { b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes()); }
    b[16..20].copy_from_slice(&((p.lat * 1e7).round() as i32).to_le_bytes()); b[20..24].copy_from_slice(&((p.lon * 1e7).round() as i32).to_le_bytes()); b[24..28].copy_from_slice(&height.to_le_bytes());
    b[28..30].copy_from_slice(&192u16.to_le_bytes()); b[30] = sys; b[31] = comp; b[32] = 6; b
}
/// FOLLOW_TARGET with position, velocity when moving, and heading when known. Height is above sea level.
fn follow_target(ms: u64, f: &Fix, alt_msl: f32, course: Option<f64>) -> [u8; 93] {
    let mut b = [0u8; 93]; let mut caps = 1u8;
    b[0..8].copy_from_slice(&ms.to_le_bytes());
    b[16..20].copy_from_slice(&((f.lat * 1e7).round() as i32).to_le_bytes()); b[20..24].copy_from_slice(&((f.lon * 1e7).round() as i32).to_le_bytes()); b[24..28].copy_from_slice(&alt_msl.to_le_bytes());
    if let (Some(v), Some(c)) = (f.speed, f.course.or(course)) {
        let r = c.to_radians(); b[28..32].copy_from_slice(&((v * r.cos()) as f32).to_le_bytes()); b[32..36].copy_from_slice(&((v * r.sin()) as f32).to_le_bytes()); caps |= 2;
    }
    let mut q = [1.0f32, 0.0, 0.0, 0.0];
    if let Some(c) = course { let half = (c.to_radians() / 2.0) as f32; q = [half.cos(), 0.0, 0.0, half.sin()]; caps |= 8; }
    for (i, v) in q.iter().enumerate() { b[52 + i * 4..56 + i * 4].copy_from_slice(&v.to_le_bytes()); }
    b[92] = caps; b
}

/// What following is doing, for the user.
#[derive(Debug, Clone, Default)]
pub struct Status {
    pub ended: bool,
    /// Plain words: what is happening, or why it ended.
    pub text: String,
    /// True while positions are going to the vehicle.
    pub sending: bool,
    /// The newest position of the receiver, good enough to fly by.
    pub position: Option<(f64, f64)>,
    pub target: Option<(f64, f64)>,
    pub sent: u64,
}

/// A running follow-me. Dropping it stops it; the vehicle then holds at the last target.
pub struct Following { stop: Arc<AtomicBool>, status: Arc<Mutex<Status>>, pub vehicle: crate::VehicleId, thread: Option<std::thread::JoinHandle<()>> }
impl Following {
    pub fn status(&self) -> Status { lock(&self.status).clone() }
    pub fn stop(&mut self) { self.stop.store(true, Relaxed); if let Some(t) = self.thread.take() { let _ = t.join(); } }
}
/// Does not wait, so that a window can let go of it.
impl Drop for Following { fn drop(&mut self) { self.stop.store(true, Relaxed); } }
fn lock(m: &Mutex<Status>) -> MutexGuard<'_, Status> { m.lock().unwrap_or_else(|e| e.into_inner()) }

enum Parser { Receiver(Demux, Nmea), Gpsd(Vec<u8>, Gpsd) }
impl Parser {
    fn push(&mut self, d: &[u8]) -> Vec<Fix> {
        match self {
            Self::Receiver(x, n) => x.push(d).into_iter().filter_map(|p| match p { Packet::Nmea(s) => n.sentence(&s), Packet::Ubx { class: 1, id: 7, payload } => nav_pvt(&payload), _ => None }).collect(),
            Self::Gpsd(buf, g) => {
                buf.extend_from_slice(d);
                let mut out = vec![];
                while let Some(e) = buf.iter().position(|c| *c == b'\n') { let l: Vec<u8> = buf.drain(..=e).collect(); out.extend(g.line(&String::from_utf8_lossy(&l))); }
                if buf.len() > 65_536 { buf.clear(); }
                out
            }
        }
    }
}

fn open(s: &Source) -> std::io::Result<(Conn, Parser)> {
    match s {
        Source::Receiver(l) => Ok((Conn::open(l)?, Parser::Receiver(Demux::default(), Nmea::default()))),
        Source::Gpsd { host, port } => { let c = Conn::open(&LinkSpec::Tcp { host: host.clone(), port: *port })?; c.write(b"?WATCH={\"enable\":true,\"json\":true};\n", 0)?; Ok((c, Parser::Gpsd(vec![], Gpsd::default()))) }
    }
}

/// Start following. Fails at once when the vehicle is not in a state for it.
pub fn start(v: Vehicle, source: Source, set: Settings) -> Result<Following> {
    let mode = may_start(&v.state()?, &set).map_err(Error::Invalid)?;
    let stop = Arc::new(AtomicBool::new(false));
    let status = Arc::new(Mutex::new(Status { text: format!("Opening {source}"), ..Default::default() }));
    let id = v.id;
    let (s2, st2) = (stop.clone(), status.clone());
    let thread = std::thread::Builder::new().name("follow".into()).spawn(move || {
        let why = run(&v, &source, set, mode, &s2, &st2);
        let mut s = lock(&st2);
        (s.ended, s.sending, s.text) = (true, false, why);
    }).map_err(|e| Error::Io(e.to_string()))?;
    Ok(Following { stop, status, vehicle: id, thread: Some(thread) })
}

fn run(v: &Vehicle, source: &Source, set: Settings, mode: Mode, stop: &AtomicBool, status: &Mutex<Status>) -> String {
    let began = Instant::now();
    let mut conn: Option<(Conn, Parser)> = None;
    let mut retry = began;
    let (mut filter, mut course, mut buf) = (Filter::default(), None, [0u8; 4096]);
    let mut problem = "Waiting for a position".to_string();
    let mut sent_at = began - SEND_EVERY;
    loop {
        if stop.load(Relaxed) { return "Stopped".into(); }
        let s = match v.state() { Ok(s) => s, Err(e) => return e.to_string() };
        if let Some(why) = must_stop(&s, mode) { return why; }
        let now = Instant::now();
        match &mut conn {
            None => {
                if now >= retry {
                    match open(source) { Ok(c) => conn = Some(c), Err(e) => { problem = format!("Cannot open {source}: {e}"); retry = Instant::now() + Duration::from_secs(2); } }
                } else { std::thread::sleep(Duration::from_millis(50)); }
            }
            Some((c, p)) => match c.read(&mut buf, 50) {
                Ok(Some((n, _))) => {
                    for f in p.push(&buf[..n]) {
                        match filter.check(&f, Instant::now()) {
                            Verdict::Good => { if f.speed.is_some_and(|v| v > 1.0) { course = f.course.or(course); } }
                            Verdict::Poor(why) => problem = format!("Not sending: {why}"),
                            Verdict::Jump(d) => return format!("The position jumped {d:.0} m. Check the receiver, then start again"),
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => { problem = format!("Receiver: {e}"); conn = None; retry = now + Duration::from_secs(2); }
            },
        }
        let now = Instant::now();
        if filter.since(now).unwrap_or_else(|| now - began) >= GIVE_UP { return format!("No usable position for {} s. {problem}", GIVE_UP.as_secs()); }
        if sent_at.elapsed() < SEND_EVERY { continue; }
        sent_at = now;
        let Some(f) = filter.fresh(now) else {
            let mut st = lock(status);
            (st.sending, st.position) = (false, None);
            st.text = if filter.since(now).is_some() && !problem.starts_with("Not sending") && !problem.starts_with("Receiver") { "Not sending: the position is more than 3 s old".into() } else { problem.clone() };
            continue;
        };
        problem = "Waiting for a position".into();
        let to = match mode { Mode::Guided => target(&f, &set, course), Mode::Follow => Some(f.pos()) };
        let mut st = lock(status);
        st.position = Some((f.lat, f.lon));
        let Some(to) = to else { st.sending = false; st.text = "Not sending: start moving so the direction of travel is known".into(); continue };
        match reach(&s, to) {
            None => { st.sending = false; st.text = "Not sending: the vehicle's position is unknown".into(); continue }
            Some(d) if d > MAX_REACH => return format!("The target is {d:.0} m from the vehicle, more than {MAX_REACH:.0} m, so it was not sent"),
            Some(_) => {}
        }
        match mode {
            Mode::Guided if s.class == VehicleClass::Plane => v.hub.send_raw(v.id.sys, 75, &reposition(v.id.sys, v.id.comp, to, set.height_m)),
            Mode::Guided => v.hub.send_raw(v.id.sys, 86, &position_target(v.id.sys, v.id.comp, to, if s.class == VehicleClass::Rover { 0.0 } else { set.height_m })),
            Mode::Follow => {
                let Some(home) = s.home else { st.sending = false; st.text = "Not sending: the vehicle has no home position".into(); continue };
                let alt = if s.class == VehicleClass::Rover { home.2 } else { home.2 + set.height_m };
                v.hub.send_raw(v.id.sys, 144, &follow_target(began.elapsed().as_millis() as u64, &f, alt, course));
            }
        }
        st.sent += 1;
        st.sending = true;
        st.target = (mode == Mode::Guided).then_some((to.lat, to.lon));
        st.text = match mode { Mode::Guided => "Following".into(), Mode::Follow => "Reporting the target to FOLLOW mode".into() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VehicleId;

    fn nmea(body: &str) -> String { format!("${body}*{:02X}", body.bytes().fold(0, |a, b| a ^ b)) }
    fn flying() -> VehicleState {
        let mut s = VehicleState::new(VehicleId { sys: 1, comp: 1 });
        (s.class, s.armed, s.mode, s.landed) = (VehicleClass::Copter, true, "GUIDED".into(), Some(2));
        s
    }

    #[test]
    fn nmea_gga_and_rmc() {
        let mut p = Nmea::default();
        assert!(p.sentence(&nmea("GPRMC,101112.00,A,3521.7957,S,14909.9142,E,3.89,90.0,251226,,,A")).is_none());
        let f = p.sentence(&nmea("GNGGA,101112.50,3521.7957,S,14909.9142,E,1,12,0.8,584.0,M,0.0,M,,")).unwrap();
        assert!((f.lat + 35.363262).abs() < 1e-6 && (f.lon - 149.165237).abs() < 1e-6, "{f:?}");
        assert!((f.speed.unwrap() - 2.0).abs() < 0.01 && f.course == Some(90.0) && f.time_ms == Some(36_672_500) && f.poor().is_none());
        assert!(p.sentence("$GPGGA,101112,3521.7957,S,14909.9142,E,1,12,0.8,584.0,M,0.0,M,,*00").is_none(), "bad checksum");
        let lost = p.sentence(&nmea("GPGGA,101113.00,,,,,0,00,99.9,,,,,,")).unwrap();
        assert!(!lost.valid && lost.poor().is_some());
        for s in ["", "$", "$*", "$GPGGA*ZZ", "$é*00"] { assert!(p.sentence(s).is_none()); }
    }

    #[test]
    fn ubx_nav_pvt_and_gpsd() {
        let mut b = [0u8; 92];
        b[20] = 3; b[21] = 1; b[23] = 14;
        b[24..28].copy_from_slice(&1_491_652_370i32.to_le_bytes()); b[28..32].copy_from_slice(&(-353_632_620i32).to_le_bytes()); b[40..44].copy_from_slice(&800u32.to_le_bytes());
        let f = nav_pvt(&b).unwrap();
        assert!(f.valid && f.sats == Some(14) && f.h_acc == Some(0.8) && (f.lon - 149.165237).abs() < 1e-7);
        b[21] = 0;
        assert!(!nav_pvt(&b).unwrap().valid);
        assert!(nav_pvt(&b[..91]).is_none());
        let mut g = Gpsd::default();
        assert!(g.line(r#"{"class":"SKY","hdop":0.9,"uSat":11}"#).is_none());
        let f = g.line(r#"{"class":"TPV","mode":3,"time":"2026-12-25T01:02:03.500Z","lat":-35.0,"lon":149.0,"altMSL":600.5,"speed":1.5,"track":45.0,"eph":2.5}"#).unwrap();
        assert_eq!((f.valid, f.sats, f.h_acc, f.time_ms), (true, Some(11), Some(2.5), Some(3_723_500)));
        assert!(!g.line(r#"{"class":"TPV","mode":1}"#).unwrap().valid);
        assert!(g.line("nonsense").is_none());
    }

    #[test]
    fn poor_stale_and_jumping_fixes() {
        let t = Instant::now(); let mut fil = Filter::default();
        let mut f = Fix::at(-35.0, 149.0);
        f.hdop = Some(5.0);
        assert!(matches!(fil.check(&f, t), Verdict::Poor(_)));
        assert!(fil.fresh(t).is_none());
        f.hdop = Some(1.0);
        assert_eq!(fil.check(&f, t), Verdict::Good);
        assert!(fil.fresh(t + Duration::from_secs(3)).is_some());
        assert!(fil.fresh(t + Duration::from_millis(3100)).is_none());
        // About 11 m further a second later is walking fast; 1.1 km is not.
        f.lat = -35.0001;
        assert_eq!(fil.check(&f, t + Duration::from_secs(1)), Verdict::Good);
        f.lat = -35.01;
        assert!(matches!(fil.check(&f, t + Duration::from_secs(2)), Verdict::Jump(d) if d > 1000.0));
        let mut fil = Filter::default(); let mut f = Fix::at(1.0, 1.0); f.time_ms = Some(5);
        assert_eq!(fil.check(&f, t), Verdict::Good);
        assert!(matches!(fil.check(&f, t + Duration::from_secs(1)), Verdict::Poor(_)), "frozen receiver");
    }

    #[test]
    fn starts_only_when_flying_in_guided_and_ends_on_any_change() {
        let set = Settings::default(); let s = flying();
        assert_eq!(may_start(&s, &set), Ok(Mode::Guided));
        assert_eq!(must_stop(&s, Mode::Guided), None);
        let changes: [fn(&mut VehicleState); 4] = [|s| s.armed = false, |s| s.mode = "LOITER".into(), |s| s.landed = Some(1), |s| s.heartbeat_age = 4.0];
        for change in changes {
            let mut x = s.clone(); change(&mut x);
            assert!(may_start(&x, &set).is_err() && must_stop(&x, Mode::Guided).is_some());
        }
        assert!(may_start(&s, &Settings { height_m: 3.0, ..set }).is_err());
        assert!(may_start(&s, &Settings { height_m: f32::NAN, ..set }).is_err());
        let mut f = s.clone(); f.mode = "FOLLOW".into();
        assert_eq!(may_start(&f, &set), Ok(Mode::Follow));
        assert!(must_stop(&f, Mode::Guided).is_some());
    }

    #[test]
    fn target_offset_and_messages() {
        let f = Fix { speed: Some(2.0), course: Some(90.0), ..Fix::at(0.0, 0.0) };
        let set = Settings { distance_m: 100.0, bearing_deg: 180.0, ..Default::default() };
        let t = target(&f, &set, None).unwrap();
        assert!(t.lat < 0.0 && t.lon.abs() < 1e-9 && (haversine(f.pos(), t) - 100.0).abs() < 0.1);
        let rel = Settings { relative: true, ..set };
        assert!(target(&f, &rel, None).is_none(), "no course, no relative target");
        assert!(target(&f, &rel, Some(90.0)).unwrap().lon < 0.0, "behind when heading east is west");
        let decode = |id: u32, p: &[u8]| { let mut d = crate::frame::Decoder::default(); d.push(&crate::frame::encode(0, 255, 190, id, p, None)); d.next(0, 0).unwrap().decode().unwrap() };
        use crate::dialect::MavMessage as M;
        let M::SET_POSITION_TARGET_GLOBAL_INT(m) = decode(86, &position_target(3, 1, t, 25.0)) else { panic!() };
        assert_eq!((m.target_system, m.alt, m.lat_int, m.type_mask.bits(), m.coordinate_frame as u8), (3, 25.0, (t.lat * 1e7).round() as i32, 0x0DF8, 6));
        let M::FOLLOW_TARGET(m) = decode(144, &follow_target(7, &f, 600.0, Some(90.0))) else { panic!() };
        assert_eq!((m.alt, m.est_capabilities, m.timestamp), (600.0, 11, 7));
        assert!((m.vel[1] - 2.0).abs() < 1e-5 && (m.attitude_q[3] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-5);
        let M::COMMAND_INT(m) = decode(75, &reposition(3, 1, t, 60.0)) else { panic!() };
        assert_eq!((m.command as u32, m.param2, m.z), (192, 0.0, 60.0));
    }
}

/// Against a simulator: TYPHON_SITL=tcp:127.0.0.1:6100 cargo test -p typhon-core live_follow -- --ignored --nocapture
#[cfg(test)]
mod live {
    use super::*;
    use crate::Hub;
    use std::io::Write;

    /// A GPS receiver that walks north at 3 m/s, over TCP. `mute` loses the fix.
    #[derive(Default)]
    struct Walker { mute: bool, jump: f64, north: f64 }

    fn serve(w: Arc<Mutex<Walker>>, lat: f64, lon: f64) -> u16 {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let t0 = Instant::now();
            for c in l.incoming() {
                let mut c = c.unwrap();
                loop {
                    std::thread::sleep(Duration::from_millis(200));
                    let (mute, p) = { let mut w = w.lock().unwrap(); w.north += 0.6; (w.mute, destination(LatLon::new(lat, lon), 0.0, w.north + w.jump)) };
                    let t = t0.elapsed().as_secs_f64();
                    let dm = |v: f64| format!("{:02}{:08.5}", v.abs().trunc() as u32, v.abs().fract() * 60.0);
                    let line = |b: String| format!("${b}*{:02X}\r\n", b.bytes().fold(0, |a, x| a ^ x));
                    let time = format!("10{:02}{:05.2}", (t / 60.0) as u32, t % 60.0);
                    let out = if mute { line(format!("GPGGA,{time},,,,,0,00,99.9,,M,,M,,")) } else {
                        line(format!("GPRMC,{time},A,{},S,{},E,5.83,0.0,251226,,,A", dm(p.lat), dm(p.lon))) + &line(format!("GPGGA,{time},{},S,{},E,1,11,0.9,584.0,M,0.0,M,,", dm(p.lat), dm(p.lon)))
                    };
                    if c.write_all(out.as_bytes()).is_err() { break; }
                }
            }
        });
        port
    }

    fn wait(secs: f32, mut f: impl FnMut() -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs_f32(secs);
        while Instant::now() < end { if f() { return true; } std::thread::sleep(Duration::from_millis(100)); }
        f()
    }

    fn fly(hub: &Hub) -> Vehicle {
        let spec = std::env::var("TYPHON_SITL").expect("TYPHON_SITL");
        hub.connect(spec.parse().unwrap());
        let v = hub.wait_vehicle(None, Duration::from_secs(30)).expect("vehicle");
        assert!(wait(60.0, || v.state().is_ok_and(|s| s.prearm_ok == Some(true) && s.lat.is_some())), "ready to arm");
        if !v.state().unwrap().airborne() {
            v.set_mode("GUIDED").unwrap();
            assert!(wait(30.0, || v.arm(false).is_ok()), "arm");
            v.takeoff(15.0).unwrap();
            assert!(wait(30.0, || v.state().unwrap().alt_rel.unwrap_or(0.0) > 13.0), "climb");
        }
        v
    }

    #[test]
    #[ignore = "needs a simulator"]
    fn live_follow() {
        let hub = Hub::new();
        let v = fly(&hub);
        v.set_mode("GUIDED").unwrap();
        let s = v.state().unwrap();
        let (lat, lon) = (s.lat.unwrap(), s.lon.unwrap());
        let walker = Arc::new(Mutex::new(Walker::default()));
        let port = serve(walker.clone(), lat, lon);
        let source: Source = format!("tcp:127.0.0.1:{port}").parse().unwrap();
        let set = Settings { height_m: 20.0, distance_m: 15.0, bearing_deg: 90.0, relative: false };
        let away = |v: &Vehicle, f: &Following| { let s = v.state().unwrap(); let t = f.status().target.unwrap(); (haversine(LatLon::new(s.lat.unwrap(), s.lon.unwrap()), LatLon::new(t.0, t.1)), s.alt_rel.unwrap()) };
        let f = start(v.clone(), source.clone(), set).unwrap();
        assert!(wait(10.0, || f.status().sending), "{:?}", f.status());
        std::thread::sleep(Duration::from_secs(12));
        let (d, h) = away(&v, &f);
        let st = f.status();
        println!("following: {d:.1} m from the target, height {h:.1}, sent {}, walker {:.0} m north", st.sent, walker.lock().unwrap().north);
        assert!(d < 12.0 && (h - 20.0).abs() < 2.0);
        let east = haversine(LatLon::new(st.position.unwrap().0, st.position.unwrap().1), LatLon::new(st.target.unwrap().0, st.target.unwrap().1));
        assert!((east - 15.0).abs() < 0.5, "offset {east}");

        // Fix lost: nothing more may be sent, and following resumes when it is back.
        walker.lock().unwrap().mute = true;
        assert!(wait(6.0, || !f.status().sending), "{:?}", f.status());
        let sent = f.status().sent;
        std::thread::sleep(Duration::from_secs(2));
        println!("fix lost: sent {} -> {}, '{}'", sent, f.status().sent, f.status().text);
        assert_eq!(f.status().sent, sent);
        walker.lock().unwrap().mute = false;
        assert!(wait(5.0, || f.status().sending && f.status().sent > sent), "{:?}", f.status());

        // Mode change: ends for good.
        v.set_mode("LOITER").unwrap();
        assert!(wait(3.0, || f.status().ended), "{:?}", f.status());
        println!("mode change: '{}'", f.status().text);
        let sent = f.status().sent;
        v.set_mode("GUIDED").unwrap();
        std::thread::sleep(Duration::from_secs(1));
        assert!(f.status().ended && f.status().sent == sent);

        // A jump ends it too. The walker has gone on, so start again from where the vehicle is.
        { let mut w = walker.lock().unwrap(); w.north = 0.0; }
        let f = start(v.clone(), source, set).unwrap();
        assert!(wait(10.0, || f.status().sending), "{:?}", f.status());
        walker.lock().unwrap().jump = 800.0;
        assert!(wait(4.0, || f.status().ended), "{:?}", f.status());
        println!("jump: '{}'", f.status().text);
        assert!(f.status().text.contains("jumped"));
    }

    #[test]
    #[ignore = "needs a simulator"]
    fn live_follow_mode() {
        let hub = Hub::new();
        let v = fly(&hub);
        v.set_param("FOLL_ENABLE", 1.0).unwrap();
        v.set_param("FOLL_SYSID", 255.0).unwrap();
        v.set_mode("GUIDED").unwrap();
        let s = v.state().unwrap();
        let start_at = LatLon::new(s.lat.unwrap(), s.lon.unwrap());
        let walker = Arc::new(Mutex::new(Walker::default()));
        let port = serve(walker.clone(), start_at.lat, start_at.lon);
        v.set_mode("FOLLOW").unwrap();
        let f = start(v.clone(), format!("tcp:127.0.0.1:{port}").parse().unwrap(), Settings { height_m: 15.0, ..Default::default() }).unwrap();
        assert!(wait(10.0, || f.status().sending), "{:?}", f.status());
        std::thread::sleep(Duration::from_secs(20));
        let s = v.state().unwrap();
        let moved = haversine(start_at, LatLon::new(s.lat.unwrap(), s.lon.unwrap()));
        println!("FOLLOW: vehicle moved {moved:.0} m while the target walked {:.0} m, height {:.1}, '{}'", walker.lock().unwrap().north, s.alt_rel.unwrap(), f.status().text);
        assert!(moved > 25.0 && s.lat.unwrap() > start_at.lat && (s.alt_rel.unwrap() - 15.0).abs() < 8.0);
        v.set_mode("LOITER").unwrap();
        assert!(wait(3.0, || f.status().ended), "{:?}", f.status());
    }
}
#[cfg(test)]
mod reach_tests {
    use super::*;
    /// A bad fix after a long gap passes the jump filter, which allows for the time that passed.
    #[test]
    fn gap_does_not_allow_a_far_target() {
        let mut s = VehicleState::new(crate::VehicleId { sys: 1, comp: 1 }); let t = Instant::now(); let mut f = Filter::default();
        assert_eq!(reach(&s, LatLon::new(47.0, 8.0)), None);
        (s.lat, s.lon) = (Some(47.0), Some(8.0));
        assert_eq!(f.check(&Fix::at(47.0, 8.0), t), Verdict::Good);
        let bad = Fix::at(47.015, 8.0);
        assert_eq!(f.check(&bad, t + Duration::from_secs(29)), Verdict::Good);
        assert!(reach(&s, bad.pos()).unwrap() > MAX_REACH);
    }
}
