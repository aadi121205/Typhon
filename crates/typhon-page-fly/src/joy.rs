//! Flying with a joystick or gamepad. Everything that matters happens on one worker thread: it reads the device, mixes
//! and sends RC overrides at 20 Hz, and however it ends, its last act is to release every channel it held.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

pub const PERIOD: Duration = Duration::from_millis(50);
pub const CHANNELS: usize = 18;
/// Values of `Vehicle::rc_override`.
pub const RELEASE: u16 = 0;
pub const LEAVE: u16 = u16::MAX;
/// How long an arm or disarm button has to be held.
const ARM_HOLD: Duration = Duration::from_millis(1000);

// Codes from linux/input-event-codes.h.
pub const ABS_X: u16 = 0; pub const ABS_Y: u16 = 1; pub const ABS_Z: u16 = 2; pub const ABS_RX: u16 = 3; pub const ABS_RY: u16 = 4; pub const ABS_RZ: u16 = 5; pub const ABS_THROTTLE: u16 = 6; pub const ABS_HAT0X: u16 = 16;
pub fn axis_name(a: u16) -> String { match a { ABS_X => "X".into(), ABS_Y => "Y".into(), ABS_Z => "Z".into(), ABS_RX => "RX".into(), ABS_RY => "RY".into(), ABS_RZ => "RZ".into(), ABS_THROTTLE => "Throttle".into(), 7 => "Rudder".into(), 8 => "Wheel".into(), 9 => "Gas".into(), 10 => "Brake".into(), 16..=23 => format!("Hat {} {}", (a - 16) / 2 + 1, if a.is_multiple_of(2) { "X" } else { "Y" }), a => format!("Axis {a}") } }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AxisMap { /// 1 to 18.
    pub channel: u8, pub axis: Option<u16>, #[serde(default)] pub reverse: bool, /// 0 is linear, 1 is softest around the centre.
    #[serde(default)] pub expo: f32, #[serde(default)] pub deadzone: f32 }
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Do { Mode(String), Arm, Disarm, Camera, Grab, Release, /// The channel is high while the button is down, low otherwise.
    Channel(u8) }
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Profile { pub axes: Vec<AxisMap>, #[serde(default)] pub buttons: BTreeMap<u16, Do> }
impl Profile {
    /// A guess from the axes the device has: channels 1 to 4 are roll, pitch, throttle and yaw.
    pub fn guess(axes: &[u16]) -> Self {
        let has = |a: u16| axes.contains(&a); let first = |l: &[u16]| l.iter().copied().find(|a| has(*a));
        // Two sticks: right one is roll and pitch, left one throttle and yaw. Otherwise a joystick with a throttle lever.
        let (roll, pitch, thr, yaw) = if has(ABS_RX) && has(ABS_RY) { (Some(ABS_RX), Some(ABS_RY), first(&[ABS_Y]), first(&[ABS_X])) } else { (first(&[ABS_X]), first(&[ABS_Y]), first(&[ABS_THROTTLE, ABS_Z]), first(&[ABS_RZ, 7])) };
        // Stick axes grow towards the pilot, but throttle has to grow away from him.
        let m = |channel, axis, reverse| AxisMap { channel, axis, reverse, expo: 0.0, deadzone: 0.05 };
        Self { axes: vec![m(1, roll, false), m(2, pitch, false), AxisMap { deadzone: 0.0, ..m(3, thr, true) }, m(4, yaw, false)], buttons: Default::default() }
    }
}

/// End points of one channel, from RCn_MIN, RCn_TRIM and RCn_MAX.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ends { pub min: u16, pub trim: u16, pub max: u16 }
impl Default for Ends { fn default() -> Self { Self { min: 1000, trim: 1500, max: 2000 } } }
impl Ends {
    pub fn new(min: f32, trim: f32, max: f32, centred: bool) -> Self {
        let ok = |v: f32| (800.0..=2200.0).contains(&v); if !ok(min) || !ok(max) || max - min < 200.0 { return Self::default(); }
        let mid = (min + max) / 2.0; let trim = if centred && trim > min && trim < max { trim } else { mid };
        Self { min: min as u16, trim: trim as u16, max: max as u16 }
    }
    fn at(self, v: f32) -> u16 { let v = v.clamp(-1.0, 1.0); let (t, e) = (self.trim as f32, if v < 0.0 { self.min } else { self.max } as f32); (t + (e - t) * v.abs()).round() as u16 }
}

#[derive(Debug, Clone, Default)]
pub struct Sticks { /// -1 to 1.
    pub axes: HashMap<u16, f32>, pub buttons: HashMap<u16, bool> }

pub fn shape(v: f32, m: &AxisMap) -> f32 {
    let v = if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 }; let d = m.deadzone.clamp(0.0, 0.9); let e = m.expo.clamp(0.0, 1.0);
    let v = if v.abs() <= d { 0.0 } else { (v.abs() - d) / (1.0 - d) * v.signum() }; let v = v * (1.0 - e) + v * v * v * e; if m.reverse { -v } else { v }
}
/// The whole mix. Channels without a mapping are left alone.
pub fn mix(p: &Profile, s: &Sticks, ends: &[Ends; CHANNELS]) -> [u16; CHANNELS] {
    let mut out = [LEAVE; CHANNELS]; let slot = |c: u8| (1..=CHANNELS).contains(&(c as usize)).then(|| c as usize - 1);
    for m in &p.axes { if let (Some(i), Some(v)) = (slot(m.channel), m.axis.and_then(|a| s.axes.get(&a))) { out[i] = ends[i].at(shape(*v, m)); } }
    for (b, d) in &p.buttons { if let Do::Channel(c) = d { if let Some(i) = slot(*c) { out[i] = ends[i].at(if s.buttons.get(b) == Some(&true) { 1.0 } else { -1.0 }); } } }
    out
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Input { Axis(u16, f32), Button(u16, bool) }
/// Where stick movements come from: a device, or a test.
pub trait Source: Send {
    /// Waits at most `timeout`. An error means that the device is gone.
    fn poll(&mut self, timeout: Duration) -> std::io::Result<Vec<Input>>;
}
/// Where the overrides go: a vehicle, or a test.
pub trait Sink: Send { fn send(&self, ch: &[u16; CHANNELS]); fn act(&self, d: &Do); /// False when the vehicle has been disconnected.
    fn alive(&self) -> bool; }

#[derive(Debug, Clone, PartialEq)]
pub enum Ended { Unplugged, VehicleGone, Failed }
struct Target { sink: Box<dyn Sink>, ends: [Ends; CHANNELS] }
pub struct Shared { profile: Mutex<Profile>, target: Mutex<Option<Target>>, pub on: AtomicBool, stop: AtomicBool, done: AtomicBool, pub live: Mutex<(Sticks, [u16; CHANNELS])>, pub ended: Mutex<Option<Ended>>, ends: Mutex<[Ends; CHANNELS]>, sent: std::sync::atomic::AtomicU64 }
impl Shared { pub fn is_done(&self) -> bool { self.done.load(SeqCst) } }
/// A panic elsewhere must not stop the release.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> { m.lock().unwrap_or_else(|e| e.into_inner()) }

pub struct Joystick { pub shared: Arc<Shared> }
static RUNNING: Mutex<Vec<Weak<Shared>>> = Mutex::new(Vec::new());

impl Joystick {
    pub fn start(source: Box<dyn Source>, profile: Profile) -> Self {
        let shared = Arc::new(Shared { profile: Mutex::new(profile), target: Mutex::new(None), on: AtomicBool::new(false), stop: AtomicBool::new(false), done: AtomicBool::new(false), live: Mutex::new((Sticks::default(), [LEAVE; CHANNELS])), ended: Mutex::new(None), ends: Mutex::new([Ends::default(); CHANNELS]), sent: Default::default() });
        { let mut r = lock(&RUNNING); r.retain(|w| w.strong_count() > 0); r.push(Arc::downgrade(&shared)); } install_hook();
        let s = shared.clone(); if std::thread::Builder::new().name("joystick".into()).spawn(move || run(s, source)).is_err() { shared.done.store(true, SeqCst); *lock(&shared.ended) = Some(Ended::Failed); }
        Self { shared }
    }
    pub fn set_profile(&self, p: Profile) { *lock(&self.shared.profile) = p; }
    /// Starts to override. The caller has asked the user first.
    pub fn enable(&self, sink: Box<dyn Sink>, ends: [Ends; CHANNELS]) {
        // The vehicle flown before has to be let go first.
        let end = Instant::now() + PERIOD * 6; while lock(&self.shared.target).is_some() && Instant::now() < end { std::thread::sleep(Duration::from_millis(5)); }
        *lock(&self.shared.ends) = ends; let mut t = lock(&self.shared.target); *t = Some(Target { sink, ends }); self.shared.on.store(true, SeqCst);
    }
    /// The worker releases the channels within one period.
    pub fn disable(&self) { self.shared.on.store(false, SeqCst); }
    pub fn enabled(&self) -> bool { self.shared.on.load(SeqCst) && !self.shared.done.load(SeqCst) }
    pub fn live(&self) -> (Sticks, [u16; CHANNELS]) { lock(&self.shared.live).clone() }
    pub fn take_ended(&self) -> Option<Ended> { lock(&self.shared.ended).take() }
    pub fn frames(&self) -> u64 { self.shared.sent.load(SeqCst) }
}
impl Drop for Joystick { fn drop(&mut self) { self.shared.stop.store(true, SeqCst); } }

/// Ends all joystick control and waits, briefly, until the channels are released. For exits and panics.
pub fn release_all() {
    let v: Vec<_> = match RUNNING.try_lock() { Ok(r) => r.iter().filter_map(Weak::upgrade).collect(), Err(_) => return };
    let was_on = v.iter().any(|s| s.on.load(SeqCst)); for s in &v { s.stop.store(true, SeqCst); }
    let end = Instant::now() + Duration::from_millis(500); while v.iter().any(|s| !s.done.load(SeqCst)) && Instant::now() < end { std::thread::sleep(Duration::from_millis(5)); }
    // The frames are queued; give the link's writer thread time to put them on the wire.
    if was_on { std::thread::sleep(Duration::from_millis(120)); }
}
fn install_hook() {
    static ONCE: OnceLock<()> = OnceLock::new();
    // GTK callbacks cannot unwind, so a panic there ends the process: this is the last chance to let go.
    ONCE.get_or_init(|| { let old = std::panic::take_hook(); std::panic::set_hook(Box::new(move |i| { old(i); if std::thread::current().name() != Some("joystick") { release_all(); } })); });
}

/// Releases on every way out of the worker, a panic included.
struct Letting<'a> { s: &'a Shared, held: [bool; CHANNELS] }
impl Letting<'_> {
    fn go(&mut self, t: Option<Target>) {
        if let Some(t) = t { if self.held.contains(&true) { let f = self.held.map(|h| if h { RELEASE } else { LEAVE }); /* Repeated, because a radio link may lose one. */ for i in 0..3 { if i > 0 { std::thread::sleep(Duration::from_millis(20)); } t.sink.send(&f); } } }
        self.held = [false; CHANNELS];
    }
}
impl Drop for Letting<'_> { fn drop(&mut self) { let t = lock(&self.s.target).take(); self.go(t); self.s.on.store(false, SeqCst); self.s.done.store(true, SeqCst); } }

fn run(s: Arc<Shared>, mut source: Box<dyn Source>) {
    let mut out = Letting { s: &s, held: [false; CHANNELS] }; let mut sticks = Sticks::default(); let mut next = Instant::now(); let mut held: HashMap<u16, (Instant, bool)> = HashMap::new();
    while !s.stop.load(SeqCst) {
        let events = match source.poll(next.saturating_duration_since(Instant::now()).min(PERIOD)) { Ok(e) => e, Err(_) => { *lock(&s.ended) = Some(Ended::Unplugged); break; } };
        let on = s.on.load(SeqCst); let mut fire = vec![];
        for e in events { match e {
            Input::Axis(a, v) => { sticks.axes.insert(a, v); }
            Input::Button(b, d) => { let was = sticks.buttons.insert(b, d) == Some(true); if d && !was { held.insert(b, (Instant::now(), false)); fire.push(b); } else if !d { held.remove(&b); } }
        } }
        let profile = lock(&s.profile).clone(); let ends = *lock(&s.ends); let ch = mix(&profile, &sticks, &ends); *lock(&s.live) = (sticks.clone(), ch);
        if !on { held.clear(); let t = { let mut g = lock(&s.target); if s.on.load(SeqCst) { None } else { g.take() } }; out.go(t); if Instant::now() >= next { next = Instant::now() + PERIOD; } continue; }
        // Arming must not follow from brushing against a button.
        for (b, (t, done)) in held.iter_mut() { if !*done && t.elapsed() >= ARM_HOLD { *done = true; if matches!(profile.buttons.get(b), Some(Do::Arm | Do::Disarm)) { if let Some(t) = &*lock(&s.target) { t.sink.act(&profile.buttons[b]); } } } }
        for b in fire { match profile.buttons.get(&b) { None | Some(Do::Arm | Do::Disarm | Do::Channel(_)) => {} Some(d) => if let Some(t) = &*lock(&s.target) { t.sink.act(d); } } }
        if Instant::now() < next { continue; }
        // Keep the rhythm, but do not catch up after a stall.
        next = (next + PERIOD).max(Instant::now());
        let g = lock(&s.target); let Some(t) = &*g else { continue };
        if !t.sink.alive() { *lock(&s.ended) = Some(Ended::VehicleGone); drop(g); break; }
        let mut f = mix(&profile, &sticks, &t.ends);
        // A channel that lost its mapping is let go, not frozen at its last value.
        for (f, held) in f.iter_mut().zip(out.held.iter_mut()) { if *f == LEAVE && *held { *f = RELEASE; } else if *f != LEAVE { *held = true; } }
        t.sink.send(&f); s.sent.fetch_add(1, SeqCst);
    }
}

// Devices -------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Device { pub path: PathBuf, pub name: String, pub axes: Vec<u16>, pub buttons: Vec<u16> }
/// Bits of a sysfs capability file: hexadecimal words, highest first, of the machine's word size.
fn bits(t: &str) -> Vec<u16> { let w: Vec<u64> = t.split_whitespace().rev().map(|x| u64::from_str_radix(x, 16).unwrap_or(0)).collect(); w.iter().enumerate().flat_map(|(i, w)| (0..usize::BITS as usize).filter(move |b| w >> b & 1 == 1).map(move |b| (i * usize::BITS as usize + b) as u16)).collect() }
/// Joystick and gamepad button codes; mice, keyboards and touchpads have none of them.
fn is_stick(axes: &[u16], keys: &[u16]) -> bool { axes.contains(&ABS_X) && axes.contains(&ABS_Y) && keys.iter().any(|k| (0x120..=0x13f).contains(k)) }
/// Joysticks and gamepads. Reads sysfs only, so no device is opened before the user picks it.
pub fn devices() -> Vec<Device> {
    let read = |p: PathBuf| std::fs::read_to_string(p).unwrap_or_default(); let mut v = vec![];
    for e in std::fs::read_dir("/sys/class/input").into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned(); if !n.starts_with("event") { continue; } let d = e.path().join("device"); let axes = bits(&read(d.join("capabilities/abs"))); let buttons = bits(&read(d.join("capabilities/key")));
        if is_stick(&axes, &buttons) { v.push(Device { path: PathBuf::from("/dev/input").join(n), name: read(d.join("name")).trim().to_string(), axes, buttons: buttons.into_iter().filter(|b| *b >= 0x120).collect() }); }
    }
    v.sort_by(|a, b| a.path.cmp(&b.path)); v
}

pub struct Evdev { dev: evdev::Device, range: HashMap<u16, (i32, i32)>, first: Vec<Input> }
fn scale(v: i32, r: (i32, i32)) -> f32 { if r.1 <= r.0 { 0.0 } else { ((v as f64 - r.0 as f64) / (r.1 as f64 - r.0 as f64) * 2.0 - 1.0).clamp(-1.0, 1.0) as f32 } }
impl Evdev {
    pub fn open(p: &std::path::Path) -> std::io::Result<Self> {
        let dev = evdev::Device::open(p)?; dev.set_nonblocking(true)?; let mut s = Self { dev, range: HashMap::new(), first: vec![] }; s.resync()?; Ok(s)
    }
    /// Reads where everything is now: at the start, and after the kernel dropped events.
    fn resync(&mut self) -> std::io::Result<()> {
        let a: Vec<_> = self.dev.get_absinfo()?.map(|(c, i)| (c.0, i.value(), (i.minimum(), i.maximum()))).collect(); for (c, v, r) in a { self.range.insert(c, r); self.first.push(Input::Axis(c, scale(v, r))); }
        let k = self.dev.get_key_state()?; if let Some(all) = self.dev.supported_keys() { for b in all.iter() { self.first.push(Input::Button(b.code(), k.contains(b))); } } Ok(())
    }
}
impl Source for Evdev {
    fn poll(&mut self, timeout: Duration) -> std::io::Result<Vec<Input>> {
        use std::os::fd::AsRawFd;
        if !self.first.is_empty() { return Ok(std::mem::take(&mut self.first)); }
        let mut p = libc::pollfd { fd: self.dev.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one valid pollfd that lives through the call.
        let n = unsafe { libc::poll(&mut p, 1, timeout.as_millis() as i32) }; if n < 0 { let e = std::io::Error::last_os_error(); return if e.kind() == std::io::ErrorKind::Interrupted { Ok(vec![]) } else { Err(e) }; }
        if p.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 { return Err(std::io::ErrorKind::NotConnected.into()); }
        if n == 0 { return Ok(vec![]); }
        let ev: Vec<_> = match self.dev.fetch_events() { Ok(e) => e.collect(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(vec![]), Err(e) => return Err(e) };
        Ok(ev.into_iter().filter_map(|e| match e.destructure() { evdev::EventSummary::AbsoluteAxis(_, c, v) => Some(Input::Axis(c.0, scale(v, *self.range.get(&c.0)?))), evdev::EventSummary::Key(_, k, v) if v < 2 => Some(Input::Button(k.code(), v == 1)), _ => None }).collect())
    }
}

/// Overrides for a real vehicle.
pub struct ToVehicle { pub v: typhon_core::Vehicle, pub say: std::sync::mpsc::Sender<String> }
impl Sink for ToVehicle {
    fn send(&self, ch: &[u16; CHANNELS]) { self.v.rc_override(ch); }
    fn alive(&self) -> bool { self.v.hub.vehicle_ids().contains(&self.v.id) }
    fn act(&self, d: &Do) {
        let (v, d, say) = (self.v.clone(), d.clone(), self.say.clone());
        // Commands wait for an answer; the sticks must not.
        std::thread::spawn(move || { let r = match &d { Do::Mode(m) if m == "HOLD" && !v.modes().iter().any(|x| x.1 == "HOLD") => crate::procedures::hold(&v), Do::Mode(m) => v.set_mode(m), Do::Arm => v.arm(false), Do::Disarm => v.disarm(false), Do::Camera => crate::procedures::camera_trigger(&v), Do::Grab => crate::procedures::gripper(&v, true), Do::Release => crate::procedures::gripper(&v, false), Do::Channel(_) => Ok(()) }; if let Err(e) = r { let _ = say.send(e.to_string()); } });
    }
}
/// Reads the channel ends the vehicle was calibrated with. Blocks; unknown ones get 1000, 1500, 2000.
pub fn read_ends(v: &typhon_core::Vehicle, channels: &[u8]) -> [Ends; CHANNELS] {
    let get = |n: String| v.param(&n).or_else(|| v.read_param(&n).ok()).map(|p| p.value); let mut e = [Ends::default(); CHANNELS]; let throttle = get("RCMAP_THROTTLE".into()).unwrap_or(3.0) as u8;
    // A rover's throttle has reverse below its centre; the others start at the bottom, with hover in the middle.
    let rover = v.state().is_ok_and(|s| s.class == typhon_core::VehicleClass::Rover);
    for c in channels.iter().copied().filter(|c| (1..=16).contains(c)) { if let (Some(a), Some(t), Some(b)) = (get(format!("RC{c}_MIN")), get(format!("RC{c}_TRIM")), get(format!("RC{c}_MAX"))) { e[c as usize - 1] = Ends::new(a, t, b, c != throttle || rover); } } e
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{channel, Receiver, Sender};
    struct Fake(Receiver<Input>);
    impl Source for Fake { fn poll(&mut self, t: Duration) -> std::io::Result<Vec<Input>> { use std::sync::mpsc::RecvTimeoutError as E; match self.0.recv_timeout(t) { Ok(i) => { let mut v = vec![i]; v.extend(self.0.try_iter()); Ok(v) } Err(E::Timeout) => Ok(vec![]), Err(E::Disconnected) => Err(std::io::ErrorKind::NotConnected.into()) } } }
    struct Rec { f: Sender<[u16; CHANNELS]>, a: Sender<Do>, alive: Arc<AtomicBool>, bomb: bool }
    impl Sink for Rec { fn send(&self, c: &[u16; CHANNELS]) { let _ = self.f.send(*c); if self.bomb && c[0] == 2000 { panic!("page error"); } } fn act(&self, d: &Do) { let _ = self.a.send(d.clone()); } fn alive(&self) -> bool { self.alive.load(SeqCst) } }
    struct Rig { j: Joystick, tx: Option<Sender<Input>>, f: Receiver<[u16; CHANNELS]>, a: Receiver<Do>, alive: Arc<AtomicBool> }
    fn rig(bomb: bool) -> Rig {
        let (tx, rx) = channel(); let (ft, f) = channel(); let (at, a) = channel(); let alive = Arc::new(AtomicBool::new(true)); let mut p = Profile::guess(&[ABS_X, ABS_Y, ABS_RX, ABS_RY]); p.buttons.insert(0x130, Do::Mode("RTL".into())); p.buttons.insert(0x131, Do::Arm); p.buttons.insert(0x132, Do::Channel(9));
        let j = Joystick::start(Box::new(Fake(rx)), p); for a in [ABS_X, ABS_Y, ABS_RX, ABS_RY] { tx.send(Input::Axis(a, 0.0)).unwrap(); }
        assert!(!j.enabled()); std::thread::sleep(Duration::from_millis(150)); assert!(f.try_recv().is_err(), "sent before it was enabled");
        j.enable(Box::new(Rec { f: ft, a: at, alive: alive.clone(), bomb }), [Ends::default(); CHANNELS]); Rig { j, tx: Some(tx), f, a, alive }
    }
    const T: Duration = Duration::from_secs(1);
    fn released(f: &Receiver<[u16; CHANNELS]>) { let mut last = None; while let Ok(x) = f.recv_timeout(Duration::from_millis(300)) { last = Some(x); } let l = last.expect("no frames"); for c in [0, 1, 2, 3, 8] { assert_eq!(l[c], RELEASE, "channel {}", c + 1); } assert_eq!(l[5], LEAVE); }

    #[test]
    fn sends_at_20_hz_and_releases_when_disabled() {
        let r = rig(false); let f = r.f.recv_timeout(T).unwrap(); assert_eq!((f[0], f[2], f[4], f[8]), (1500, 1500, LEAVE, 1000)); let t = Instant::now(); for _ in 0..20 { r.f.recv_timeout(T).unwrap(); } let e = t.elapsed().as_secs_f32(); assert!((0.85..1.25).contains(&e), "{e}");
        r.tx.as_ref().unwrap().send(Input::Axis(ABS_RX, 1.0)).unwrap(); while r.f.recv_timeout(T).unwrap()[0] != 2000 {}
        r.j.disable(); released(&r.f); assert!(!r.j.enabled());
    }
    #[test]
    fn releases_when_unplugged() { let mut r = rig(false); r.f.recv_timeout(T).unwrap(); r.tx = None; released(&r.f); assert_eq!(*lock(&r.j.shared.ended), Some(Ended::Unplugged)); assert!(!r.j.enabled()); }
    #[test]
    fn releases_when_dropped() { let r = rig(false); r.f.recv_timeout(T).unwrap(); let Rig { j, f, tx: _tx, a: _a, alive: _l } = r; drop(j); released(&f); }
    #[test]
    fn releases_when_the_worker_panics() { let r = rig(true); r.f.recv_timeout(T).unwrap(); r.tx.as_ref().unwrap().send(Input::Axis(ABS_RX, 1.0)).unwrap(); let mut l = [LEAVE; CHANNELS]; while let Ok(x) = r.f.recv_timeout(Duration::from_millis(400)) { l = x; } assert_eq!(l[0], RELEASE); assert!(!r.j.enabled()); }
    #[test]
    fn stops_when_the_vehicle_is_gone() { let r = rig(false); r.f.recv_timeout(T).unwrap(); r.alive.store(false, SeqCst); released(&r.f); assert_eq!(*lock(&r.j.shared.ended), Some(Ended::VehicleGone)); }
    #[test]
    fn an_unmapped_channel_is_let_go() { let r = rig(false); r.f.recv_timeout(T).unwrap(); let mut p = lock(&r.j.shared.profile).clone(); p.axes.remove(0); r.j.set_profile(p); std::thread::sleep(Duration::from_millis(120)); let l = r.f.try_iter().last().unwrap(); assert_eq!((l[0], l[1]), (RELEASE, 1500)); }
    #[test]
    fn arming_needs_a_long_press_and_modes_do_not() {
        let r = rig(false); let t = r.tx.as_ref().unwrap(); t.send(Input::Button(0x130, true)).unwrap(); assert_eq!(r.a.recv_timeout(T), Ok(Do::Mode("RTL".into())));
        t.send(Input::Button(0x131, true)).unwrap(); std::thread::sleep(Duration::from_millis(300)); t.send(Input::Button(0x131, false)).unwrap(); assert!(r.a.recv_timeout(Duration::from_millis(1000)).is_err());
        t.send(Input::Button(0x131, true)).unwrap(); assert_eq!(r.a.recv_timeout(Duration::from_millis(1500)), Ok(Do::Arm)); assert!(r.a.recv_timeout(Duration::from_millis(200)).is_err());
    }
    #[test]
    fn curve() {
        let m = |reverse, expo, deadzone| AxisMap { channel: 1, axis: Some(0), reverse, expo, deadzone };
        assert_eq!(shape(0.5, &m(false, 0.0, 0.0)), 0.5); assert_eq!(shape(0.5, &m(true, 0.0, 0.0)), -0.5); assert_eq!(shape(0.05, &m(false, 0.0, 0.1)), 0.0);
        for e in [0.0, 0.5, 1.0] { assert!((shape(1.0, &m(false, e, 0.1)) - 1.0).abs() < 1e-6); } assert!((shape(0.5, &m(false, 1.0, 0.0)) - 0.125).abs() < 1e-6); assert_eq!(shape(f32::NAN, &m(false, 0.0, 0.0)), 0.0);
    }
    #[test]
    fn ends() { let e = Ends::new(1100.0, 1520.0, 1900.0, true); assert_eq!((e.at(-1.0), e.at(0.0), e.at(1.0)), (1100, 1520, 1900)); assert_eq!(Ends::new(1100.0, 1100.0, 1900.0, false).at(0.0), 1500); assert_eq!(Ends::new(0.0, 0.0, 0.0, true), Ends::default()); }
    #[test]
    fn sysfs_bits() { assert_eq!(bits("30000 0 3"), if usize::BITS == 64 { vec![0, 1, 144, 145] } else { vec![0, 1, 80, 81] }); assert!(is_stick(&[0, 1], &[0x130]) && !is_stick(&[0, 1], &[0x14a]) && !is_stick(&[], &[0x130])); }
    #[test]
    fn guesses() { let p = Profile::guess(&[0, 1, 2, 3, 4, 5]); assert_eq!(p.axes[2], AxisMap { channel: 3, axis: Some(ABS_Y), reverse: true, expo: 0.0, deadzone: 0.0 }); let p = Profile::guess(&[0, 1, 5, 6]); assert_eq!((p.axes[0].axis, p.axes[2].axis, p.axes[3].axis), (Some(0), Some(6), Some(5))); assert_eq!(Profile::guess(&[]).axes[0].axis, None); }
}
