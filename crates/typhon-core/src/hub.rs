//! The hub owns all links and vehicles. Every link feeds `ingest`; operations listen through taps.
use crate::frame::{self, Decoder, Frame, Signer};
use crate::link::{Conn, LinkSpec};
use crate::state::{VehicleClass, VehicleId, VehicleState};
use crate::vehicle::Vehicle;
use crate::{modes, now_us};
use mavlink::dialects::ardupilotmega::MavMessage;
use mavlink::Message;
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq)]
pub enum LinkState { Connecting, Up, Down(String), Closed }

#[derive(Debug, Clone)]
pub struct LinkInfo { pub id: u32, pub spec: LinkSpec, pub state: LinkState, pub forward: bool, pub rx_bytes: u64, pub tx_bytes: u64, pub bad_bytes: u64, pub systems: Vec<u8> }

#[derive(Debug, Clone)]
pub enum Event {
    Link(LinkInfo),
    VehicleFound(VehicleId),
    Text { vehicle: VehicleId, severity: u8, text: String },
    ParamsChanged(VehicleId),
    MissionChanged(VehicleId),
}

/// Message statistics for the inspector.
#[derive(Debug, Clone)]
pub struct MsgStat { pub sys: u8, pub comp: u8, pub msgid: u32, pub name: &'static str, pub count: u64, pub hz: f32, pub last: Arc<Frame> }

struct Link { id: u32, spec: LinkSpec, forward: bool, state: Mutex<LinkState>, stop: AtomicBool, tx: SyncSender<(Vec<u8>, u8)>, rx_bytes: AtomicU64, tx_bytes: AtomicU64, bad: AtomicU64, systems: Mutex<Vec<u8>>, replay: Option<Arc<Replay>> }
impl Link {
    fn info(&self) -> LinkInfo { LinkInfo { id: self.id, spec: self.spec.clone(), state: self.state.lock().unwrap().clone(), forward: self.forward, rx_bytes: self.rx_bytes.load(Relaxed), tx_bytes: self.tx_bytes.load(Relaxed), bad_bytes: self.bad.load(Relaxed), systems: self.systems.lock().unwrap().clone() } }
}

/// Playback control for a `.tlog` replay link.
pub struct Replay { pub paused: AtomicBool, pub speed_pct: AtomicU32, pub position_us: AtomicU64, pub duration_us: AtomicU64, seek: Mutex<Option<u64>> }
impl Replay { pub fn seek(&self, us: u64) { *self.seek.lock().unwrap() = Some(us); } }

/// Frames a tap holds for a reader that has fallen behind; more are dropped, so a reader that stops cannot use up the memory.
pub const TAP_LIMIT: usize = 50_000;
struct Tap { ids: Vec<u32>, sys: Option<u8>, tx: Sender<Arc<Frame>>, queued: Arc<AtomicUsize> }
impl Tap {
    /// False when the reader is gone.
    fn offer(&self, f: &Arc<Frame>) -> bool {
        if Arc::strong_count(&self.queued) == 1 { return false; }
        if self.sys.is_some_and(|s| s != f.sys) || !(self.ids.is_empty() || self.ids.contains(&f.msgid)) || self.queued.load(Relaxed) >= TAP_LIMIT { return true; }
        self.queued.fetch_add(1, Relaxed); self.tx.send(f.clone()).is_ok()
    }
}
/// The reading end of [`Hub::tap`]. Dropping it ends the tap.
pub struct Frames { rx: Receiver<Arc<Frame>>, queued: Arc<AtomicUsize> }
impl Frames {
    fn took<E>(&self, r: Result<Arc<Frame>, E>) -> Result<Arc<Frame>, E> { if r.is_ok() { self.queued.fetch_sub(1, Relaxed); } r }
    pub fn recv_timeout(&self, t: Duration) -> Result<Arc<Frame>, RecvTimeoutError> { self.took(self.rx.recv_timeout(t)) }
    pub fn try_recv(&self) -> Result<Arc<Frame>, TryRecvError> { self.took(self.rx.try_recv()) }
    pub fn try_iter(&self) -> impl Iterator<Item = Arc<Frame>> + '_ { std::iter::from_fn(|| self.try_recv().ok()) }
}
pub(crate) struct Entry {
    pub state: VehicleState, pub link: u32, pub link_seen: Instant,
    pub params: BTreeMap<String, crate::params::Param>, pub param_count: u16,
    pub modes: BTreeMap<u32, String>, pub mode_total: u8, pub hidden_modes: std::collections::BTreeSet<u32>,
    chunks: HashMap<u16, (Instant, u8, BTreeMap<u8, String>)>,
    seqs: HashMap<(u32, u8), u8>, window: (Instant, u64, u64),
    rates_asked: Option<Instant>, rates_tries: u8, home_asked: Option<Instant>,
}

pub(crate) struct Inner {
    links: RwLock<Vec<Arc<Link>>>, next_link: AtomicU32,
    pub vehicles: RwLock<BTreeMap<VehicleId, Entry>>,
    taps: Mutex<Vec<Tap>>, subs: Mutex<Vec<Sender<Event>>>,
    stats: Mutex<BTreeMap<(u8, u8, u32), MsgStat>>, stat_window: Mutex<HashMap<(u8, u8, u32), (Instant, u32)>>,
    seq: AtomicU8, pub gcs_sys: AtomicU8, signer: Mutex<Option<Signer>>,
    tlog_dir: Mutex<Option<PathBuf>>, tlog: Mutex<Option<std::io::BufWriter<std::fs::File>>>,
    rate_scale_pct: AtomicU32, quiet: AtomicBool, stop: AtomicBool,
    /// Bumps on every ingested frame; a UI can skip redraws when it has not moved.
    generation: AtomicU64,
}

#[derive(Clone)]
pub struct Hub { pub(crate) inner: Arc<Inner>, pub(crate) _guard: Arc<Guard> }
pub(crate) struct Guard(Arc<Inner>);
impl Drop for Guard { fn drop(&mut self) { self.0.stop.store(true, Relaxed); for l in self.0.links.read().unwrap().iter() { l.stop.store(true, Relaxed); } if let Some(w) = self.0.tlog.lock().unwrap().as_mut() { let _ = w.flush(); } } }

pub const GCS_COMP: u8 = 190;
impl Default for Hub { fn default() -> Self { Self::new() } }

impl Hub {
    pub fn new() -> Self {
        let inner = Arc::new(Inner { links: Default::default(), next_link: AtomicU32::new(1), vehicles: Default::default(), taps: Default::default(), subs: Default::default(), stats: Default::default(), stat_window: Default::default(), seq: AtomicU8::new(0), gcs_sys: AtomicU8::new(255), signer: Mutex::new(None), tlog_dir: Mutex::new(None), tlog: Mutex::new(None), rate_scale_pct: AtomicU32::new(100), quiet: AtomicBool::new(false), stop: AtomicBool::new(false), generation: AtomicU64::new(0) });
        let i = inner.clone();
        std::thread::Builder::new().name("hub-tick".into()).spawn(move || while !i.stop.load(Relaxed) { i.tick(); std::thread::sleep(Duration::from_millis(250)); }).expect("spawn thread");
        Hub { _guard: Arc::new(Guard(inner.clone())), inner }
    }
    /// Record everything to `<dir>/<date>.tlog`, starting with the first vehicle heartbeat.
    pub fn set_tlog_dir(&self, d: Option<PathBuf>) { *self.inner.tlog_dir.lock().unwrap() = d; }
    pub fn set_gcs_sysid(&self, id: u8) { self.inner.gcs_sys.store(id, Relaxed); }
    pub fn set_signing_key(&self, key: Option<[u8; 32]>) { *self.inner.signer.lock().unwrap() = key.map(Signer::new); }
    /// 100 = normal telemetry rates; lower it for slow radios. Applies to vehicles again at once.
    pub fn set_rate_scale(&self, pct: u32) { self.inner.rate_scale_pct.store(pct.clamp(5, 400), Relaxed); for e in self.inner.vehicles.write().unwrap().values_mut() { e.rates_asked = None; e.rates_tries = 0; } }
    /// Passive mode: send nothing on our own (no heartbeat, no rate requests).
    pub fn set_quiet(&self, q: bool) { self.inner.quiet.store(q, Relaxed); }

    pub fn connect(&self, spec: LinkSpec) -> u32 { self.add(spec, false) }
    /// Mirror vehicle traffic to another ground station and accept its commands.
    pub fn forward(&self, spec: LinkSpec) -> u32 { self.add(spec, true) }
    fn add(&self, spec: LinkSpec, forward: bool) -> u32 {
        let id = self.inner.next_link.fetch_add(1, Relaxed);
        let (tx, rx) = sync_channel(512);
        let replay = matches!(spec, LinkSpec::Replay { .. }).then(|| Arc::new(Replay { paused: AtomicBool::new(false), speed_pct: AtomicU32::new(100), position_us: AtomicU64::new(0), duration_us: AtomicU64::new(0), seek: Mutex::new(None) }));
        let l = Arc::new(Link { id, spec, forward, state: Mutex::new(LinkState::Connecting), stop: AtomicBool::new(false), tx, rx_bytes: AtomicU64::new(0), tx_bytes: AtomicU64::new(0), bad: AtomicU64::new(0), systems: Default::default(), replay });
        self.inner.links.write().unwrap().push(l.clone());
        let i = self.inner.clone();
        std::thread::Builder::new().name(format!("link-{id}")).spawn(move || if l.replay.is_some() { i.run_replay(&l) } else { i.run_link(&l, rx) }).expect("spawn thread");
        id
    }
    pub fn disconnect(&self, id: u32) {
        let l = { let mut v = self.inner.links.write().unwrap(); v.iter().position(|l| l.id == id).map(|p| v.remove(p)) };
        if let Some(l) = l { l.stop.store(true, Relaxed); *l.state.lock().unwrap() = LinkState::Closed; self.inner.emit(Event::Link(l.info())); }
        self.inner.vehicles.write().unwrap().retain(|_, e| e.link != id);
        if self.inner.links.read().unwrap().iter().all(|l| l.forward) { *self.inner.tlog.lock().unwrap() = None; }
    }
    pub fn links(&self) -> Vec<LinkInfo> { self.inner.links.read().unwrap().iter().map(|l| l.info()).collect() }
    pub fn replay(&self, id: u32) -> Option<Arc<Replay>> { self.inner.links.read().unwrap().iter().find(|l| l.id == id)?.replay.clone() }
    pub fn vehicle_ids(&self) -> Vec<VehicleId> { self.inner.vehicles.read().unwrap().keys().copied().collect() }
    pub fn vehicle(&self, id: VehicleId) -> Vehicle { Vehicle { hub: self.clone(), id } }
    pub fn snapshot(&self, id: VehicleId) -> Option<VehicleState> {
        let g = self.inner.vehicles.read().unwrap(); let e = g.get(&id)?; let mut s = e.state.clone();
        s.heartbeat_age = s.last_heartbeat.elapsed().as_secs_f32();
        if let Some(t) = s.armed_since { s.armed_seconds += t.elapsed().as_secs_f64(); }
        Some(s)
    }
    pub fn generation(&self) -> u64 { self.inner.generation.load(Relaxed) }
    pub fn subscribe(&self) -> Receiver<Event> { let (t, r) = channel(); self.inner.subs.lock().unwrap().push(t); r }
    pub fn wait_vehicle(&self, sys: Option<u8>, timeout: Duration) -> Option<Vehicle> {
        let end = Instant::now() + timeout;
        loop {
            if let Some(id) = self.vehicle_ids().into_iter().find(|v| sys.is_none_or(|s| s == v.sys)) { return Some(self.vehicle(id)); }
            if Instant::now() > end { return None; }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    pub fn message_stats(&self) -> Vec<MsgStat> { self.inner.stats.lock().unwrap().values().cloned().collect() }
    /// Receive matching frames; empty `ids` means all. Dropping the receiver ends the tap.
    pub fn tap(&self, sys: Option<u8>, ids: &[u32]) -> Frames { let (tx, rx) = channel(); let queued = Arc::new(AtomicUsize::new(0)); self.inner.taps.lock().unwrap().push(Tap { ids: ids.to_vec(), sys, tx, queued: queued.clone() }); Frames { rx, queued } }
    pub fn send(&self, target: u8, m: &MavMessage) { let mut b = [0u8; 280]; let n = m.ser(mavlink::MavlinkVersion::V2, &mut b); self.inner.send_raw(Some(target), m.message_id(), &b[..n]); }
    pub fn send_raw(&self, target: u8, msgid: u32, payload: &[u8]) { self.inner.send_raw(Some(target), msgid, payload); }
}

/// (message id, Hz) requested from each vehicle.
const RATES: &[(u32, f32)] = &[(30, 20.0), (33, 10.0), (74, 10.0), (1, 2.0), (147, 1.0), (24, 2.0), (124, 1.0), (193, 2.0), (241, 1.0), (168, 1.0), (62, 4.0), (42, 2.0), (87, 2.0), (65, 5.0), (36, 5.0), (245, 2.0), (162, 1.0), (173, 2.0), (136, 1.0), (242, 0.2)];

impl Inner {
    pub fn emit(&self, e: Event) { self.subs.lock().unwrap().retain(|s| s.send(e.clone()).is_ok()); }
    fn set_state(&self, l: &Link, s: LinkState) { let ch = { let mut g = l.state.lock().unwrap(); let c = *g != s; if c { *g = s; } c }; if ch && !l.stop.load(Relaxed) { self.emit(Event::Link(l.info())); } }

    pub fn send_raw(&self, target: Option<u8>, msgid: u32, payload: &[u8]) {
        let raw = { let mut s = self.signer.lock().unwrap(); frame::encode(self.seq.fetch_add(1, Relaxed), self.gcs_sys.load(Relaxed), GCS_COMP, msgid, payload, s.as_mut()) };
        let route = target.and_then(|t| self.vehicles.read().unwrap().iter().find(|(k, _)| k.sys == t).map(|(_, e)| e.link));
        for l in self.links.read().unwrap().iter() {
            if l.forward || route.is_some_and(|r| r != l.id) || *l.state.lock().unwrap() != LinkState::Up { continue; }
            let _ = l.tx.try_send((raw.clone(), target.unwrap_or(0)));
        }
        self.record(now_us(), &raw);
    }
    fn record(&self, t: u64, raw: &[u8]) {
        if let Some(w) = self.tlog.lock().unwrap().as_mut() { let _ = w.write_all(&t.to_be_bytes()).and_then(|_| w.write_all(raw)); }
    }

    fn run_link(self: Arc<Self>, l: &Arc<Link>, rx: Receiver<(Vec<u8>, u8)>) {
        let rx = Arc::new(Mutex::new(rx));
        while !l.stop.load(Relaxed) {
            let conn = match Conn::open(&l.spec) { Ok(c) => Arc::new(c), Err(e) => { self.set_state(l, LinkState::Down(e.to_string())); for _ in 0..10 { if l.stop.load(Relaxed) { return; } std::thread::sleep(Duration::from_millis(100)); } continue; } };
            let alive = Arc::new(AtomicBool::new(true));
            { let r = rx.lock().unwrap(); while r.try_recv().is_ok() {} }
            let w = { let (c, a, l, rx) = (conn.clone(), alive.clone(), l.clone(), rx.clone()); std::thread::spawn(move || { let r = rx.lock().unwrap(); while a.load(Relaxed) && !l.stop.load(Relaxed) { if let Ok((d, t)) = r.recv_timeout(Duration::from_millis(100)) { if c.write(&d, t).is_ok() { l.tx_bytes.fetch_add(d.len() as u64, Relaxed); } } } }) };
            self.set_state(l, LinkState::Up);
            let mut dec = Decoder::default(); let mut buf = [0u8; 8192];
            let err = loop {
                if l.stop.load(Relaxed) { break None; }
                match conn.read(&mut buf, 100) {
                    Ok(None) => {}
                    Ok(Some((n, from))) => {
                        l.rx_bytes.fetch_add(n as u64, Relaxed); dec.push(&buf[..n]);
                        while let Some(f) = dec.next(l.id, now_us()) {
                            if let Some(a) = from { conn.learn(f.sys, a); }
                            { let mut s = l.systems.lock().unwrap(); if !s.contains(&f.sys) { s.push(f.sys); } }
                            self.route(l, f);
                        }
                        l.bad.store(dec.bad_bytes, Relaxed);
                    }
                    Err(e) => break Some(e),
                }
            };
            alive.store(false, Relaxed); let _ = w.join();
            if let Some(e) = err { self.set_state(l, LinkState::Down(e.to_string())); std::thread::sleep(Duration::from_millis(500)); }
        }
    }
    fn route(&self, from: &Link, f: Frame) {
        for l in self.links.read().unwrap().iter() {
            if l.id != from.id && l.forward != from.forward && *l.state.lock().unwrap() == LinkState::Up { let _ = l.tx.try_send((f.raw.clone(), if from.forward { target_of(&f) } else { 0 })); }
        }
        if !from.forward { self.record(f.time_us, &f.raw); self.ingest(f); }
    }

    fn run_replay(&self, l: &Arc<Link>) {
        let LinkSpec::Replay { path } = &l.spec else { return }; let ctl = l.replay.as_ref().expect("replay link");
        let data = match std::fs::read(path) { Ok(d) => d, Err(e) => return self.set_state(l, LinkState::Down(e.to_string())) };
        let recs = index_tlog(&data);
        let (Some(first), Some(last)) = (recs.first().map(|r| r.0), recs.last().map(|r| r.0)) else { return self.set_state(l, LinkState::Down("no MAVLink records in this file".into())) };
        ctl.duration_us.store(last.saturating_sub(first), Relaxed); self.set_state(l, LinkState::Up);
        let (mut i, mut pos, mut wall) = (0, 0u64, Instant::now()); let mut dec = Decoder::default();
        while !l.stop.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(10));
            let dt = wall.elapsed().as_micros() as u64; wall = Instant::now();
            if let Some(s) = ctl.seek.lock().unwrap().take() { pos = s; i = recs.partition_point(|r| r.0.saturating_sub(first) < s); }
            else if !ctl.paused.load(Relaxed) { pos += dt * ctl.speed_pct.load(Relaxed) as u64 / 100; }
            pos = pos.min(last.saturating_sub(first)); ctl.position_us.store(pos, Relaxed);
            while i < recs.len() && recs[i].0.saturating_sub(first) <= pos {
                dec.push(&data[recs[i].1..recs[i].2]);
                while let Some(f) = dec.next(l.id, recs[i].0) { if f.sys != self.gcs_sys.load(Relaxed) { self.ingest(f); } }
                i += 1;
            }
        }
    }

    fn ingest(&self, f: Frame) {
        self.generation.fetch_add(1, Relaxed);
        let f = Arc::new(f); let now = Instant::now(); let key = (f.sys, f.comp, f.msgid);
        {
            let mut st = self.stats.lock().unwrap(); let mut w = self.stat_window.lock().unwrap();
            let s = st.entry(key).or_insert_with(|| MsgStat { sys: f.sys, comp: f.comp, msgid: f.msgid, name: f.name(), count: 0, hz: 0.0, last: f.clone() });
            s.count += 1; s.last = f.clone();
            let e = w.entry(key).or_insert((now, 0)); e.1 += 1; let t = now.duration_since(e.0).as_secs_f32();
            if t >= 1.0 { s.hz = if s.hz == 0.0 { e.1 as f32 / t } else { s.hz * 0.4 + 0.6 * e.1 as f32 / t }; *e = (now, 0); }
        }
        let id = VehicleId { sys: f.sys, comp: f.comp }; let mut events = vec![];
        {
            let mut g = self.vehicles.write().unwrap();
            // HEARTBEAT: custom_mode u32, type, autopilot, base_mode, status. Only autopilots become vehicles.
            if f.msgid == 0 {
                let (ty, ap) = (f.u8(4), f.u8(5));
                // A frame still being handled when its link was closed must not bring the vehicle back.
                let known = g.contains_key(&id) || self.links.read().unwrap().iter().any(|l| l.id == f.link);
                if known && ap != 8 && ty != 6 && f.sys != 0 && f.sys != self.gcs_sys.load(Relaxed) {
                    let e = g.entry(id).or_insert_with(|| { events.push(Event::VehicleFound(id)); Entry { state: VehicleState::new(id), link: f.link, link_seen: now, params: Default::default(), param_count: 0, modes: Default::default(), mode_total: 0, hidden_modes: Default::default(), chunks: Default::default(), seqs: Default::default(), window: (now, 0, 0), rates_asked: None, rates_tries: 0, home_asked: None } });
                    let s = &mut e.state; s.mav_type = ty; s.class = VehicleClass::from_mav_type(ty); s.last_heartbeat = now; s.system_status = f.u8(7);
                    // A second link carrying the same vehicle takes over only when the first goes quiet.
                    if f.link == e.link { e.link_seen = now; } else if now.duration_since(e.link_seen) > Duration::from_secs(3) { e.link = f.link; e.link_seen = now; }
                    let armed = f.u8(6) & 0x80 != 0;
                    if armed && !s.armed { s.armed_since = Some(now); s.armed_seconds = 0.0; } else if !armed && s.armed { if let Some(t) = s.armed_since.take() { s.armed_seconds = t.elapsed().as_secs_f64(); } }
                    s.armed = armed; s.custom_mode = f.u32(0);
                    s.mode = modes::table(s.class).iter().find(|m| m.0 == s.custom_mode).map(|m| m.1.to_string()).or_else(|| e.modes.get(&s.custom_mode).cloned()).unwrap_or_else(|| format!("Mode {}", s.custom_mode));
                    if self.tlog.lock().unwrap().is_none() { self.open_tlog(f.link); }
                }
            }
            if let Some(e) = g.get_mut(&id) {
                let s = &mut e.state; s.rx_frames += 1;
                if let Some(p) = e.seqs.insert((f.link, f.comp), f.seq) { let gap = f.seq.wrapping_sub(p).wrapping_sub(1); if gap < 128 { s.lost_frames += gap as u64; } }
                let w = &mut e.window; if now.duration_since(w.0).as_secs() >= 3 { let (r, l) = (s.rx_frames - w.1, s.lost_frames - w.2); s.link_quality = Some(100.0 * r as f32 / (r + l).max(1) as f32); *w = (now, s.rx_frames, s.lost_frames); }
                match f.msgid {
                    253 => {
                        let (sev, text, tid, ch) = (f.u8(0), f.str(1, 50), f.u16(51), f.u8(53));
                        let full = if tid == 0 { Some(text) } else {
                            e.chunks.retain(|_, c| now.duration_since(c.0) < Duration::from_secs(5));
                            let last = f.payload.get(1..51).is_none_or(|b| b.contains(&0));
                            let c = e.chunks.entry(tid).or_insert((now, sev, BTreeMap::new())); c.2.insert(ch, text);
                            if last { e.chunks.remove(&tid).map(|c| c.2.into_values().collect()) } else { None }
                        };
                        if let Some(t) = full { e.state.push_text(f.time_us, sev, t.clone()); events.push(Event::Text { vehicle: id, severity: sev, text: t }); }
                    }
                    22 => {
                        let name = f.str(8, 16); let (count, idx) = (f.u16(4), f.u16(6)); if count > 0 { e.param_count = count; }
                        if !name.is_empty() { let p = e.params.entry(name).or_insert_with(|| crate::params::Param { value: 0.0, default: None, ty: f.u8(24), index: None }); let ch = p.value != f.f32(0); p.value = f.f32(0); p.ty = f.u8(24); if idx != u16::MAX { p.index = Some(idx); } if ch { events.push(Event::ParamsChanged(id)); } }
                    }
                    435 => { let n = f.str(11, 35); if !n.is_empty() { /* bit 1: not user selectable */ if f.u32(4) & 2 != 0 { e.hidden_modes.insert(f.u32(0)); } e.modes.insert(f.u32(0), n); e.mode_total = f.u8(8); } }
                    _ => if let Some(m) = f.decode() { e.state.apply(&f, &m); }
                }
            } else if f.msgid == 109 || f.msgid == 166 {
                // SiK radios report from their own system id; attach to vehicles on the same link.
                if let Some(m) = f.decode() { for e in g.values_mut().filter(|e| e.link == f.link) { e.state.apply(&f, &m); } }
            }
        }
        self.taps.lock().unwrap().retain(|t| t.offer(&f));
        for e in events { self.emit(e); }
    }

    fn open_tlog(&self, link: u32) {
        let Some(d) = self.tlog_dir.lock().unwrap().clone() else { return };
        if self.links.read().unwrap().iter().any(|l| l.id == link && l.replay.is_some()) { return; }
        let _ = std::fs::create_dir_all(&d);
        let mut p = d.join(format!("{}.tlog", stamp(now_us() / 1_000_000))); let mut n = 1;
        while p.exists() { p = d.join(format!("{}-{n}.tlog", stamp(now_us() / 1_000_000))); n += 1; }
        if let Ok(f) = std::fs::File::create(&p) { *self.tlog.lock().unwrap() = Some(std::io::BufWriter::new(f)); }
    }

    fn tick(&self) {
        thread_local!(static N: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });
        let n = N.with(|c| { c.set(c.get().wrapping_add(1)); c.get() });
        if n % 20 == 0 { if let Some(w) = self.tlog.lock().unwrap().as_mut() { let _ = w.flush(); } }
        if self.quiet.load(Relaxed) { return; }
        if n % 4 == 0 { self.send_raw(None, 0, &[0, 0, 0, 0, 6, 8, 0, 4, 3]); }
        let scale = self.rate_scale_pct.load(Relaxed) as f32 / 100.0; let mut ask = vec![];
        for (id, e) in self.vehicles.write().unwrap().iter_mut() {
            if e.state.last_heartbeat.elapsed().as_secs() > 5 { e.rates_tries = 0; e.rates_asked = None; continue; }
            let missing = e.state.roll.is_none() || e.state.version.is_none();
            let due = match e.rates_asked { None => true, Some(t) => missing && e.rates_tries < 10 && t.elapsed().as_secs() >= 3 };
            if due { e.rates_asked = Some(Instant::now()); e.rates_tries += 1; ask.push((*id, true)); }
            else if e.state.home.is_none() && e.home_asked.is_none_or(|t| t.elapsed().as_secs() >= 5) { e.home_asked = Some(Instant::now()); ask.push((*id, false)); }
        }
        for (id, full) in ask {
            if full {
                for (m, hz) in RATES { self.send_raw(Some(id.sys), 76, &command_long(id, 511, [*m as f32, 1e6 / (hz * scale), 0.0, 0.0, 0.0, 0.0, 0.0], 0)); }
                for m in [148.0, 435.0] { self.send_raw(Some(id.sys), 76, &command_long(id, 512, [m, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 0)); }
            }
            self.send_raw(Some(id.sys), 76, &command_long(id, 512, [242.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 0));
        }
    }
}

pub(crate) fn command_long(id: VehicleId, cmd: u16, p: [f32; 7], confirmation: u8) -> [u8; 33] {
    let mut b = [0u8; 33];
    for (i, v) in p.iter().enumerate() { b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes()); }
    b[28..30].copy_from_slice(&cmd.to_le_bytes()); b[30] = id.sys; b[31] = id.comp; b[32] = confirmation; b
}
fn target_of(f: &Frame) -> u8 { f.decode().and_then(|m| m.target_system_id()).unwrap_or(0) }

/// (time, start, end) of each record's frame.
fn index_tlog(d: &[u8]) -> Vec<(u64, usize, usize)> {
    let mut v = vec![]; let mut i = 0;
    while i + 10 <= d.len() {
        let m = &d[i + 8..]; let n = match m[0] { 0xFE => 8 + m[1] as usize, 0xFD if m.len() > 2 => 12 + m[1] as usize + if m[2] & 1 != 0 { 13 } else { 0 }, _ => { i += 1; continue } };
        if n > m.len() { break; }
        v.push((u64::from_be_bytes(d[i..i + 8].try_into().unwrap()), i + 8, i + 8 + n)); i += 8 + n;
    }
    v
}

/// Local time as YYYY-MM-DD_HH-MM-SS.
pub fn stamp(secs: u64) -> String {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() }; let t = secs as libc::time_t;
    unsafe { libc::localtime_r(&t, &mut tm) };
    format!("{:04}-{:02}-{:02}_{:02}-{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
}
pub fn default_tlog_dir() -> PathBuf { std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| Path::new(&std::env::var_os("HOME").unwrap_or_default()).join(".local/share")).join("typhon/tlogs") }

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(sys: u8, msgid: u32, payload: &[u8]) -> Frame { let mut d = Decoder::default(); d.push(&frame::encode(0, sys, 1, msgid, payload, None)); d.next(0, 0).unwrap() }
    fn threads(prefix: &str) -> usize { std::fs::read_dir("/proc/self/task").unwrap().filter_map(|t| std::fs::read_to_string(t.ok()?.path().join("comm")).ok()).filter(|n| n.starts_with(prefix)).count() }

    #[test]
    fn a_dropped_tap_goes_away_without_a_matching_frame() {
        let hub = Hub::new();
        for _ in 0..100 { drop(hub.tap(Some(9), &[77])); }
        let live = hub.tap(None, &[30]);
        hub.inner.ingest(frame(1, 30, &[1; 28]));
        assert_eq!(hub.inner.taps.lock().unwrap().len(), 1);
        assert!(live.try_recv().is_ok());
    }

    #[test]
    fn a_tap_nobody_reads_is_bounded_and_recovers() {
        let hub = Hub::new(); let rx = hub.tap(None, &[30]);
        for _ in 0..TAP_LIMIT + 500 { hub.inner.ingest(frame(1, 30, &[1; 28])); }
        assert_eq!(rx.try_iter().count(), TAP_LIMIT);
        hub.inner.ingest(frame(1, 30, &[1; 28]));
        assert_eq!(rx.try_iter().count(), 1);
    }

    /// Connecting again and again, then letting go of the hub, leaves no thread and frees everything.
    #[test]
    fn links_and_hub_leave_nothing_behind() {
        let hub = Hub::new(); let gone = Arc::downgrade(&hub.inner);
        for _ in 0..20 { let id = hub.connect("udp:127.0.0.1:0".parse().unwrap()); std::thread::sleep(Duration::from_millis(10)); hub.disconnect(id); }
        hub.connect("udp:127.0.0.1:0".parse().unwrap()); drop(hub);
        let end = Instant::now() + Duration::from_secs(5);
        while gone.strong_count() > 0 && Instant::now() < end { std::thread::sleep(Duration::from_millis(20)); }
        assert_eq!((gone.strong_count(), threads("link-")), (0, 0));
    }
}
