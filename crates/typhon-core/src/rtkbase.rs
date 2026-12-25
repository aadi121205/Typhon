//! RTK base station from a u-blox receiver (ZED-F9P or NEO-M8P): set it up, watch the survey, pass its RTCM 3
//! corrections to the vehicle's GPS.
//!
//! Message layouts and configuration keys are those of the u-blox interface descriptions (as listed by pyubx2).
//! Settings go to the receiver's RAM and are gone after a power cycle unless the user asks to store them.
use crate::link::{Conn, LinkSpec};
use crate::Hub;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub mod sim;

/// Longest UBX payload we accept; NAV messages and MON-VER are far below this.
const UBX_MAX: usize = 4096;

/// One thing found in a receiver's byte stream.
#[derive(Debug, Clone, PartialEq)]
pub enum Packet {
    Ubx { class: u8, id: u8, payload: Vec<u8> },
    /// A whole RTCM 3 frame with a good CRC-24Q.
    Rtcm(Vec<u8>),
    /// A sentence starting with `$`, without the line end. Its checksum is not yet checked.
    Nmea(String),
}

/// Splits a receiver's output, which can mix UBX, RTCM 3 and NMEA.
#[derive(Default)]
pub struct Demux { buf: Vec<u8> }

impl Demux {
    pub fn push(&mut self, data: &[u8]) -> Vec<Packet> {
        self.buf.extend_from_slice(data);
        let (mut i, mut out) = (0, vec![]);
        while i < self.buf.len() {
            match one(&self.buf[i..]) {
                Scan::Found(p, n) => { out.push(p); i += n; }
                Scan::Skip => i += 1,
                Scan::More => break,
            }
        }
        self.buf.drain(..i);
        out
    }
}

enum Scan { Found(Packet, usize), Skip, More }

fn one(b: &[u8]) -> Scan {
    match b[0] {
        0xB5 => {
            if b.len() < 2 { return Scan::More; }
            if b[1] != 0x62 { return Scan::Skip; }
            if b.len() < 6 { return Scan::More; }
            let n = u16::from_le_bytes([b[4], b[5]]) as usize;
            if n > UBX_MAX { return Scan::Skip; }
            if b.len() < n + 8 { return Scan::More; }
            if checksum(&b[2..n + 6]) != [b[n + 6], b[n + 7]] { return Scan::Skip; }
            Scan::Found(Packet::Ubx { class: b[2], id: b[3], payload: b[6..n + 6].to_vec() }, n + 8)
        }
        0xD3 => {
            if b.len() < 3 { return Scan::More; }
            if b[1] & 0xFC != 0 { return Scan::Skip; }
            let n = 6 + (((b[1] & 3) as usize) << 8 | b[2] as usize);
            if b.len() < n { return Scan::More; }
            match crate::ntrip::take_rtcm(&mut b[..n].to_vec()).pop() { Some(f) if f.len() == n => Scan::Found(Packet::Rtcm(f), n), _ => Scan::Skip }
        }
        b'$' => match b.iter().take(120).position(|c| *c == b'\n') {
            Some(e) => match std::str::from_utf8(&b[..e]) { Ok(s) if s.is_ascii() => Scan::Found(Packet::Nmea(s.trim_end().to_string()), e + 1), _ => Scan::Skip },
            None if b.len() < 120 => Scan::More,
            None => Scan::Skip,
        },
        _ => Scan::Skip,
    }
}

fn checksum(d: &[u8]) -> [u8; 2] { d.iter().fold([0u8; 2], |c, x| { let a = c[0].wrapping_add(*x); [a, c[1].wrapping_add(a)] }) }

/// A UBX frame.
pub fn ubx(class: u8, id: u8, payload: &[u8]) -> Vec<u8> {
    let mut v = vec![0xB5, 0x62, class, id];
    v.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    v.extend_from_slice(payload);
    let c = checksum(&v[2..]);
    v.extend_from_slice(&c);
    v
}

/// Which way the receiver is configured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chip {
    /// Generation 9, configured with CFG-VALSET.
    F9,
    /// NEO-M8P, configured with CFG-TMODE3.
    M8P,
}

/// What MON-VER says about the receiver.
#[derive(Debug, Clone, PartialEq)]
pub struct Info {
    pub module: String,
    pub firmware: String,
    pub chip: Chip,
}

/// Reads a MON-VER payload. An error names a receiver that cannot be a base.
pub fn parse_version(p: &[u8]) -> Result<Info, String> {
    if p.len() < 40 { return Err("the receiver's version answer is too short".into()); }
    let text = |b: &[u8]| String::from_utf8_lossy(b).trim_end_matches('\0').trim().to_string();
    let (mut module, mut protver, mut firmware) = (String::new(), 0.0f32, text(&p[..30]));
    for e in p[40..].chunks_exact(30).map(text) {
        if let Some(m) = e.strip_prefix("MOD=") { module = m.to_string(); }
        if let Some(v) = e.strip_prefix("PROTVER=").or_else(|| e.strip_prefix("PROTVER ")) { protver = v.trim().parse().unwrap_or(0.0); }
        if let Some(v) = e.strip_prefix("FWVER=") { firmware = v.to_string(); }
    }
    let chip = if module.contains("M8P") { Chip::M8P } else if protver >= 27.0 && module.contains("F9") { Chip::F9 } else {
        let what = if module.is_empty() { "This u-blox receiver" } else { &module };
        return Err(format!("{what} cannot be an RTK base; a ZED-F9P or NEO-M8P can"));
    };
    Ok(Info { module, firmware, chip })
}

/// A position of the base antenna.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Position {
    #[serde(default)]
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    /// Metres above the WGS84 ellipsoid, not above sea level.
    pub height: f64,
}

impl Position {
    pub fn check(&self) -> Result<(), String> {
        if !(self.lat.is_finite() && self.lat.abs() <= 90.0) { return Err("latitude is from -90 to 90".into()); }
        if !(self.lon.is_finite() && self.lon.abs() <= 180.0) { return Err("longitude is from -180 to 180".into()); }
        if !(self.height.is_finite() && (-1000.0..=20_000.0).contains(&self.height)) { return Err("height is from -1000 to 20000 m".into()); }
        Ok(())
    }
}

/// Key of the stored positions in `Config::extra` (JSON).
pub const POSITIONS: &str = "rtk.positions";

/// The stored positions; broken or impossible entries are left out.
pub fn positions(c: &crate::config::Config) -> Vec<Position> {
    let v: Vec<Position> = c.extra.get(POSITIONS).and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
    v.into_iter().filter(|p| p.check().is_ok()).collect()
}

/// Adds a position, replacing one with the same name.
pub fn store_position(c: &mut crate::config::Config, p: Position) {
    let mut v = positions(c);
    v.retain(|x| x.name != p.name);
    v.push(p);
    c.extra.insert(POSITIONS.into(), serde_json::to_string(&v).unwrap_or_default());
}

pub fn remove_position(c: &mut crate::config::Config, name: &str) -> bool {
    let mut v = positions(c);
    let n = v.len();
    v.retain(|x| x.name != name);
    c.extra.insert(POSITIONS.into(), serde_json::to_string(&v).unwrap_or_default());
    v.len() != n
}

/// How the base learns where it is.
#[derive(Debug, Clone, PartialEq)]
pub enum Where {
    /// Average its own position until both limits are met.
    SurveyIn { min_s: u32, accuracy_m: f64 },
    /// A known position, believed to be this accurate.
    Fixed { position: Position, accuracy_m: f64 },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub place: Where,
    /// Keep the settings in the receiver over a power cycle.
    pub store: bool,
}

impl Settings {
    pub fn check(&self) -> Result<(), String> {
        let acc = match &self.place {
            Where::SurveyIn { min_s, accuracy_m } => { if !(1..=86_400).contains(min_s) { return Err("the survey time is from 1 to 86400 s".into()); } *accuracy_m }
            Where::Fixed { position, accuracy_m } => { position.check()?; *accuracy_m }
        };
        if !(acc.is_finite() && (0.001..=100.0).contains(&acc)) { return Err("the accuracy is from 0.001 to 100 m".into()); }
        Ok(())
    }
}

/// RTCM messages switched on: type, M8 UBX message id (class 0xF5), F9 UART1 and USB keys, epochs between messages.
const RTCM: [(u16, u8, u32, u32, u8); 6] = [
    (1005, 0x05, 0x209102be, 0x209102c0, 5),
    (1074, 0x4a, 0x2091035f, 0x20910361, 1),
    (1084, 0x54, 0x20910364, 0x20910366, 1),
    (1094, 0, 0x20910369, 0x2091036b, 1), // Galileo: not on the M8P
    (1124, 0x7c, 0x2091036e, 0x20910370, 1),
    (1230, 0xe6, 0x20910304, 0x20910306, 5),
];

/// The value of a configuration item takes as many bytes as its key says.
fn value_len(key: u32) -> usize { match key >> 28 & 7 { 3 => 2, 4 => 4, 5 => 8, _ => 1 } }

fn valset(layers: u8, items: &[(u32, i64)]) -> Vec<u8> {
    let mut p = vec![0, layers, 0, 0];
    for (k, v) in items { p.extend(k.to_le_bytes()); p.extend(&v.to_le_bytes()[..value_len(*k)]); }
    ubx(0x06, 0x8a, &p)
}

/// Latitude, longitude (1e-7 degrees) and height (cm), each with its high precision remainder.
fn split(p: &Position) -> [(i32, i8); 3] {
    let f = |v: f64| { let v = v.round() as i64; ((v / 100) as i32, (v % 100) as i8) };
    [f(p.lat * 1e9), f(p.lon * 1e9), f(p.height * 1e4)]
}

/// The messages that configure a receiver, each to be acknowledged. The first one ends any earlier survey.
pub fn setup(chip: Chip, set: &Settings) -> Vec<Vec<u8>> {
    let tenth_mm = |m: f64| (m * 1e4).round() as i64;
    let (mode, pos, acc, min_s, limit) = match &set.place {
        Where::SurveyIn { min_s, accuracy_m } => (1u8, [(0, 0); 3], 0, *min_s as i64, tenth_mm(*accuracy_m)),
        Where::Fixed { position, accuracy_m } => (2, split(position), tenth_mm(*accuracy_m), 0, 0),
    };
    match chip {
        Chip::F9 => {
            let layers = if set.store { 7 } else { 1 };
            // UBX and RTCM 3 out of UART1 and USB, whichever we are on. NAV-PVT and NAV-SVIN once a second.
            let mut a = vec![(0x10740001, 1), (0x10740004, 1), (0x10780001, 1), (0x10780004, 1), (0x30210001, 1000), (0x20910007, 1), (0x20910009, 1), (0x20910089, 1), (0x2091008b, 1)];
            for (_, _, uart, usb, every) in RTCM { a.push((uart, every as i64)); a.push((usb, every as i64)); }
            let mut t = vec![(0x20030001, mode as i64)];
            if mode == 1 { t.extend([(0x40030010, min_s), (0x40030011, limit)]); } else {
                t.extend([(0x20030002, 1), (0x40030009, pos[0].0 as i64), (0x4003000a, pos[1].0 as i64), (0x4003000b, pos[2].0 as i64),
                    (0x2003000c, pos[0].1 as i64), (0x2003000d, pos[1].1 as i64), (0x2003000e, pos[2].1 as i64), (0x4003000f, acc)]);
            }
            vec![valset(1, &[(0x20030001, 0)]), valset(layers, &a), valset(layers, &t)]
        }
        Chip::M8P => {
            let tmode = |mode: u8| {
                let mut p = vec![0u8; 40];
                p[2..4].copy_from_slice(&(mode as u16 | if mode == 2 { 0x100 } else { 0 }).to_le_bytes());
                if mode == 2 { for (i, (v, hp)) in pos.iter().enumerate() { p[4 + 4 * i..8 + 4 * i].copy_from_slice(&v.to_le_bytes()); p[16 + i] = *hp as u8; } }
                if mode != 0 { p[20..24].copy_from_slice(&(acc as u32).to_le_bytes()); p[24..28].copy_from_slice(&(min_s as u32).to_le_bytes()); p[28..32].copy_from_slice(&(limit as u32).to_le_bytes()); }
                ubx(0x06, 0x71, &p)
            };
            let mut v = vec![tmode(0), ubx(0x06, 0x01, &[0x01, 0x07, 1]), ubx(0x06, 0x01, &[0x01, 0x3b, 1])];
            v.extend(RTCM.iter().filter(|r| r.1 != 0).map(|r| ubx(0x06, 0x01, &[0xf5, r.1, r.4])));
            v.push(tmode(mode));
            // Save everything to battery-backed RAM and flash.
            if set.store { v.push(ubx(0x06, 0x09, &[0, 0, 0, 0, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0x17])); }
            v
        }
    }
}

/// WGS84 latitude, longitude (degrees) and ellipsoid height from earth-centred metres.
pub fn ecef_to_llh(x: f64, y: f64, z: f64) -> (f64, f64, f64) {
    let (a, f) = (6_378_137.0_f64, 1.0 / 298.257223563);
    let e2 = f * (2.0 - f);
    let p = x.hypot(y);
    let mut lat = z.atan2(p * (1.0 - e2));
    let mut h = 0.0;
    for _ in 0..6 {
        let n = a / (1.0 - e2 * lat.sin().powi(2)).sqrt();
        h = if lat.cos().abs() > 0.01 { p / lat.cos() - n } else { z.abs() / lat.sin().abs() - n * (1.0 - e2) };
        lat = z.atan2(p * (1.0 - e2 * n / (n + h)));
    }
    (lat.to_degrees(), y.atan2(x).to_degrees(), h)
}

/// Progress of a survey-in (NAV-SVIN).
#[derive(Debug, Clone, PartialEq)]
pub struct Survey {
    pub seconds: u32,
    /// The position is good enough and in use.
    pub valid: bool,
    pub active: bool,
    pub accuracy_m: f64,
    pub observations: u32,
    pub position: Option<Position>,
}

pub fn nav_svin(p: &[u8]) -> Option<Survey> {
    if p.len() < 40 { return None; }
    let u = |i: usize| u32::from_le_bytes([p[i], p[i + 1], p[i + 2], p[i + 3]]);
    let axis = |i: usize, hp: usize| (u(i) as i32 as f64) * 0.01 + (p[hp] as i8 as f64) * 0.0001;
    let (x, y, z) = (axis(12, 24), axis(16, 25), axis(20, 26));
    let position = (x.hypot(y).hypot(z) > 6e6).then(|| { let (lat, lon, height) = ecef_to_llh(x, y, z); Position { name: String::new(), lat, lon, height } });
    Some(Survey { seconds: u(8), valid: p[36] != 0, active: p[37] != 0, accuracy_m: u(28) as f64 * 1e-4, observations: u(32), position })
}

/// Message number of an RTCM 3 frame.
pub fn rtcm_type(f: &[u8]) -> Option<u16> { (f.len() >= 8).then(|| (f[3] as u16) << 4 | (f[4] >> 4) as u16) }

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Count { pub frames: u64, pub bytes: u64 }

#[derive(Debug, Clone, Default)]
pub struct Status {
    pub text: String,
    /// It stopped by itself; `text` says why.
    pub failed: bool,
    pub info: Option<Info>,
    pub survey: Option<Survey>,
    /// Satellites the receiver uses.
    pub sats: Option<u8>,
    pub rtcm: BTreeMap<u16, Count>,
    pub bytes: u64,
    /// The base knows its position and has sent it (message 1005) lately.
    pub sending: bool,
}

/// A running base. Dropping it stops it.
pub struct Base { stop: Arc<AtomicBool>, status: Arc<Mutex<Status>>, thread: Option<std::thread::JoinHandle<()>> }

impl Base {
    pub fn status(&self) -> Status { lock(&self.status).clone() }
    /// Stops and waits until the port is closed.
    pub fn stop(mut self) { self.stop.store(true, Relaxed); if let Some(t) = self.thread.take() { let _ = t.join(); } }
}
impl Drop for Base { fn drop(&mut self) { self.stop.store(true, Relaxed); } }

fn lock(m: &Mutex<Status>) -> std::sync::MutexGuard<'_, Status> { m.lock().unwrap_or_else(|e| e.into_inner()) }

/// Configure the receiver and hand every RTCM frame to `send`.
pub fn start(spec: LinkSpec, set: Settings, send: Box<dyn Fn(&[u8]) + Send>) -> Result<Base, String> {
    set.check()?;
    if !matches!(spec, LinkSpec::Serial { .. } | LinkSpec::Tcp { .. }) { return Err("the receiver is on a serial port or tcp:HOST:PORT".into()); }
    let stop = Arc::new(AtomicBool::new(false));
    let status = Arc::new(Mutex::new(Status { text: format!("Opening {spec}"), ..Default::default() }));
    let (s2, st2) = (stop.clone(), status.clone());
    let thread = std::thread::Builder::new().name("rtk-base".into()).spawn(move || {
        while !s2.load(Relaxed) {
            match session(&spec, &set, &send, &s2, &st2) {
                Ok(()) => break,
                Err(Fail::Refused(why)) => { let mut s = lock(&st2); (s.text, s.failed, s.sending) = (why, true, false); break; }
                Err(Fail::Link(why)) => {
                    { let mut s = lock(&st2); (s.text, s.sending) = (format!("{why}. Trying again"), false); }
                    for _ in 0..20 { if s2.load(Relaxed) { break; } std::thread::sleep(Duration::from_millis(100)); }
                }
            }
        }
    }).map_err(|e| e.to_string())?;
    Ok(Base { stop, status, thread: Some(thread) })
}

impl Hub {
    /// An RTK base whose corrections go to the vehicles on this hub.
    pub fn start_rtk_base(&self, spec: LinkSpec, set: Settings) -> Result<Base, String> {
        let hub = std::sync::Arc::downgrade(&self._guard);
        let (inner, seq) = (self.inner.clone(), AtomicU8::new(0));
        start(spec, set, Box::new(move |m| if hub.strong_count() > 0 { for p in crate::ntrip::rtcm_payloads(m, seq.fetch_add(1, Relaxed)) { inner.send_raw(None, 233, &p); } }))
    }
}

/// Lost connections are retried; a receiver that refuses is not.
enum Fail { Link(String), Refused(String) }

fn session(spec: &LinkSpec, set: &Settings, send: &(dyn Fn(&[u8]) + Send), stop: &AtomicBool, status: &Mutex<Status>) -> Result<(), Fail> {
    let link = |e: std::io::Error| Fail::Link(format!("Receiver: {e}"));
    let conn = Conn::open(spec).map_err(|e| Fail::Link(format!("Cannot open {spec}: {e}")))?;
    let mut demux = Demux::default();
    let mut buf = [0u8; 4096];
    let mut read = |demux: &mut Demux| -> Result<Vec<Packet>, Fail> { Ok(match conn.read(&mut buf, 50).map_err(link)? { Some((n, _)) => demux.push(&buf[..n]), None => vec![] }) };

    lock(status).text = "Asking the receiver what it is".into();
    let (began, mut asked) = (Instant::now(), None::<Instant>);
    let info = 'found: loop {
        if stop.load(Relaxed) { return Ok(()); }
        if began.elapsed() > Duration::from_secs(5) { return Err(Fail::Link("No answer from a u-blox receiver (check the port and speed)".into())); }
        if asked.is_none_or(|t| t.elapsed() > Duration::from_secs(1)) { conn.write(&ubx(0x0a, 0x04, &[]), 0).map_err(link)?; asked = Some(Instant::now()); }
        for p in read(&mut demux)? {
            if let Packet::Ubx { class: 0x0a, id: 0x04, payload } = p { break 'found parse_version(&payload).map_err(Fail::Refused)?; }
        }
    };
    { let mut s = lock(status); (s.info, s.text, s.survey) = (Some(info.clone()), format!("Setting up the {}", info.module), None); }

    for msg in setup(info.chip, set) {
        conn.write(&msg, 0).map_err(link)?;
        let sent = Instant::now();
        'ack: loop {
            if stop.load(Relaxed) { return Ok(()); }
            if sent.elapsed() > Duration::from_secs(3) { return Err(Fail::Link("The receiver did not acknowledge a setting".into())); }
            for p in read(&mut demux)? {
                if let Packet::Ubx { class: 0x05, id, payload } = p {
                    if payload.get(..2) != Some(&msg[2..4]) { continue; }
                    if id == 0 { return Err(Fail::Refused(format!("The {} refused a setting (message {:02x} {:02x}). Its firmware may be too old", info.module, msg[2], msg[3]))); }
                    break 'ack;
                }
            }
        }
    }

    let fixed = matches!(set.place, Where::Fixed { .. });
    let (mut heard, mut position_at) = (Instant::now(), None::<Instant>);
    while !stop.load(Relaxed) {
        let got = read(&mut demux)?;
        if !got.is_empty() { heard = Instant::now(); }
        if heard.elapsed() > Duration::from_secs(5) { return Err(Fail::Link("The receiver went silent".into())); }
        for p in got {
            match p {
                Packet::Ubx { class: 0x01, id: 0x3b, payload } => lock(status).survey = nav_svin(&payload),
                Packet::Ubx { class: 0x01, id: 0x07, payload } if payload.len() >= 92 => lock(status).sats = Some(payload[23]),
                Packet::Rtcm(f) => {
                    send(&f);
                    let t = rtcm_type(&f).unwrap_or(0);
                    if t == 1005 { position_at = Some(Instant::now()); }
                    let mut s = lock(status);
                    let c = s.rtcm.entry(t).or_default();
                    c.frames += 1;
                    c.bytes += f.len() as u64;
                    s.bytes += f.len() as u64;
                }
                _ => {}
            }
        }
        let mut s = lock(status);
        s.sending = position_at.is_some_and(|t| t.elapsed() < Duration::from_secs(12));
        s.text = if s.sending { "Sending corrections".into() } else if fixed { "Waiting for corrections from the receiver".into() } else {
            match &s.survey { Some(v) if v.valid => "Survey done; waiting for corrections".into(), Some(v) if v.active => format!("Surveying: {} s, {:.2} m", v.seconds, v.accuracy_m), _ => "Waiting for the survey to start".into() }
        };
    }
    Ok(())
}

#[cfg(test)]
mod tests;
