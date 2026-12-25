//! Terrain server: answers the vehicle's TERRAIN_REQUEST with TERRAIN_DATA, and notes its TERRAIN_REPORT.
//!
//! Geometry follows ArduPilot's AP_Terrain: a request names the south-west corner of a block of 28 (north) by 32 (east)
//! points `spacing` metres apart, sent back as 7 x 8 tiles of 4 x 4 heights. Bit `n` is the tile `n / 8` north and
//! `n % 8` east, and `data[x * 4 + y]` is `x` points north and `y` points east within it.
use crate::Hub;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use typhon_plan::terrain::{default_cache_dir, HttpSource, Offline, Resolution, Terrain, TileId, TileSource};
use typhon_plan::LatLon;

const REQUEST: u32 = 133;
const DATA: u32 = 134;
const REPORT: u32 = 136;
/// ArduPilot's LOCATION_SCALING_FACTOR_INV: 1e-7 degrees of latitude per metre.
const E7_PER_METRE: f32 = 89.832_05;
/// 56 tiles of 4 x 4 points in a block.
const TILES: u8 = 56;
/// Time between two answers at the normal telemetry rate: about 3 kB/s, which a 57600 baud radio can carry.
const PACE: Duration = Duration::from_millis(20);
/// A tile that could not be downloaded is left alone this long.
const RETRY: Duration = Duration::from_secs(60);
const QUEUE: usize = 1000;
/// How often a vehicle is asked again to send its requests; it may have rebooted.
const ASK: Duration = Duration::from_secs(30);

/// ArduPilot's `Location::offset`, in its single precision.
pub fn offset(lat: i32, lon: i32, north_m: f32, east_m: f32) -> (i32, i32) {
    let dlat = (north_m * E7_PER_METRE) as i32;
    let scale = ((lat.saturating_add(dlat / 2)) as f64 * 1e-7).to_radians().cos().max(0.01) as f32;
    let dlon = ((east_m * E7_PER_METRE) / scale) as i64;
    let mut o = lon as i64 + dlon;
    if o > 1_800_000_000 { o -= 3_600_000_000; } else if o < -1_800_000_000 { o += 3_600_000_000; }
    (lat.saturating_add(dlat).clamp(-900_000_000, 900_000_000), o as i32)
}

/// Positions of the 16 points of tile `bit`, in the order of `TERRAIN_DATA.data`.
pub fn tile_points(lat: i32, lon: i32, spacing: u16, bit: u8) -> [(i32, i32); 16] {
    let (x0, y0) = ((bit / 8) as u16 * 4, (bit % 8) as u16 * 4);
    std::array::from_fn(|i| {
        let (x, y) = (x0 + i as u16 / 4, y0 + i as u16 % 4);
        offset(lat, lon, x as f32 * spacing as f32, y as f32 * spacing as f32)
    })
}

/// Heights of one tile in metres above sea level. `None` when any of them is unknown: a made-up 0 would be flown into.
pub fn tile_heights(lat: i32, lon: i32, spacing: u16, bit: u8, height: &mut dyn FnMut(LatLon) -> Option<f64>) -> Option<[i16; 16]> {
    let mut out = [0i16; 16];
    for (o, (a, b)) in out.iter_mut().zip(tile_points(lat, lon, spacing, bit)) {
        let h = height(LatLon::new(a as f64 / 1e7, b as f64 / 1e7))?;
        if !(-1000.0..=10_000.0).contains(&h) { return None; }
        *o = h.round() as i16;
    }
    Some(out)
}

fn data_payload(lat: i32, lon: i32, spacing: u16, bit: u8, h: &[i16; 16]) -> [u8; 43] {
    let mut p = [0u8; 43];
    p[0..4].copy_from_slice(&lat.to_le_bytes()); p[4..8].copy_from_slice(&lon.to_le_bytes()); p[8..10].copy_from_slice(&spacing.to_le_bytes());
    for (i, v) in h.iter().enumerate() { p[10 + i * 2..12 + i * 2].copy_from_slice(&v.to_le_bytes()); }
    p[42] = bit; p
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Want { sys: u8, lat: i32, lon: i32, spacing: u16, bit: u8 }

/// Adds the tiles of a request that are not waiting already.
fn queue(q: &mut VecDeque<Want>, sys: u8, lat: i32, lon: i32, spacing: u16, mask: u64) {
    // ArduPilot allows any positive spacing; these are the ones that make sense.
    if !(5..=2000).contains(&spacing) || !(-900_000_000..=900_000_000).contains(&lat) || !(-1_800_000_000..=1_800_000_000).contains(&lon) { return; }
    for bit in 0..TILES {
        let w = Want { sys, lat, lon, spacing, bit };
        if mask & (1 << bit) != 0 && q.len() < QUEUE && !q.contains(&w) { q.push_back(w); }
    }
}

/// What a vehicle last said about its terrain data.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Report { pub pending: u16, pub loaded: u16, pub spacing: u16, pub terrain_height: f32, pub current_height: f32, pub at: Instant }

/// Downloads through ArduPilot's server unless the user chose to work offline.
struct Switched { offline: Arc<AtomicBool>, online: HttpSource }
impl TileSource for Switched {
    fn fetch(&self, id: TileId) -> Result<Option<Vec<u8>>, typhon_plan::terrain::TerrainError> {
        if self.offline.load(Relaxed) { Offline.fetch(id) } else { self.online.fetch(id) }
    }
}

/// A running terrain server. Dropping it stops it. It asks each live vehicle to send its requests, so do not start
/// one in a passive (`set_quiet`) program.
pub struct TerrainServer {
    stop: Arc<AtomicBool>,
    enabled: Arc<AtomicBool>,
    offline: Arc<AtomicBool>,
    sent: Arc<AtomicU64>,
    reports: Arc<Mutex<BTreeMap<u8, Report>>>,
}
impl Drop for TerrainServer { fn drop(&mut self) { self.stop.store(true, Relaxed); } }
impl TerrainServer {
    pub fn set_enabled(&self, on: bool) { self.enabled.store(on, Relaxed); }
    pub fn enabled(&self) -> bool { self.enabled.load(Relaxed) }
    /// Offline serves what is on disk and downloads nothing.
    pub fn set_offline(&self, on: bool) { self.offline.store(on, Relaxed); }
    /// Tiles of 4 x 4 heights sent so far.
    pub fn sent(&self) -> u64 { self.sent.load(Relaxed) }
    pub fn report(&self, sys: u8) -> Option<Report> { self.reports.lock().unwrap_or_else(|e| e.into_inner()).get(&sys).copied() }
}

impl Hub {
    /// Serve terrain to every vehicle that asks, from the shared disk cache and ArduPilot's terrain server.
    /// `None` when there is no home directory to cache in.
    pub fn serve_terrain(&self, user_agent: &str, offline: bool, rate_percent: u32) -> Option<TerrainServer> {
        let offline = Arc::new(AtomicBool::new(offline));
        let source = Switched { offline: offline.clone(), online: HttpSource::with_options("https://terrain.ardupilot.org", user_agent, Resolution::Srtm3) };
        let terrain = Terrain::new(default_cache_dir()?, source);
        Some(self.serve_terrain_from(terrain, offline, rate_percent))
    }

    pub fn serve_terrain_from(&self, terrain: Terrain, offline: Arc<AtomicBool>, rate_percent: u32) -> TerrainServer {
        let s = TerrainServer { stop: Default::default(), enabled: Arc::new(AtomicBool::new(true)), offline, sent: Default::default(), reports: Default::default() };
        let (stop, enabled, sent, reports) = (s.stop.clone(), s.enabled.clone(), s.sent.clone(), s.reports.clone());
        let rx = self.tap(None, &[REQUEST, REPORT]);
        // Holding the hub itself would keep it alive after the program let go of it.
        let (inner, guard) = (self.inner.clone(), Arc::downgrade(&self._guard));
        let pace = PACE * 100 / rate_percent.clamp(5, 400);
        std::thread::Builder::new().name("terrain".into()).spawn(move || {
            let mut q: VecDeque<Want> = VecDeque::new();
            let mut failed: HashMap<TileId, Instant> = HashMap::new();
            let mut last = Instant::now();
            let mut asked: HashMap<u8, Instant> = HashMap::new();
            while !stop.load(Relaxed) {
                let Some(guard) = guard.upgrade() else { break };
                let hub = Hub { inner: inner.clone(), _guard: guard };
                let wait = if q.is_empty() { Duration::from_millis(200) } else { pace.saturating_sub(last.elapsed()) };
                let mut next = rx.recv_timeout(wait).ok();
                while let Some(f) = next {
                    // A recording must never be answered.
                    if hub.replay(f.link).is_none() {
                        if f.msgid == REPORT {
                            reports.lock().unwrap_or_else(|e| e.into_inner()).insert(f.sys, Report { pending: f.u16(18), loaded: f.u16(20), spacing: f.u16(16), terrain_height: f.f32(8), current_height: f.f32(12), at: Instant::now() });
                        } else if enabled.load(Relaxed) {
                            let mask = f.u32(0) as u64 | (f.u32(4) as u64) << 32;
                            queue(&mut q, f.sys, f.i32(8), f.i32(12), f.u16(16), mask);
                        }
                    }
                    next = rx.try_recv().ok();
                }
                if !enabled.load(Relaxed) { q.clear(); asked.clear(); continue; }
                // ArduPilot sends TERRAIN_REQUEST only in a stream that is off unless somebody asks for it.
                for id in hub.vehicle_ids() {
                    let link = hub.inner.vehicles.read().unwrap_or_else(|e| e.into_inner()).get(&id).map(|e| e.link);
                    let live = hub.snapshot(id).is_some_and(|s| !s.link_lost()) && link.is_some_and(|l| hub.replay(l).is_none());
                    if live && asked.get(&id.sys).is_none_or(|t| t.elapsed() >= ASK) {
                        asked.insert(id.sys, Instant::now());
                        hub.send_raw(id.sys, 76, &crate::hub::command_long(id, 511, [REQUEST as f32, 1e6, 0.0, 0.0, 0.0, 0.0, 0.0], 0));
                    }
                }
                if last.elapsed() < pace { continue; }
                let Some(w) = q.pop_front() else { continue };
                if !hub.vehicle_ids().iter().any(|v| v.sys == w.sys) { continue; }
                let mut height = |p: LatLon| {
                    let id = TileId::containing(p)?;
                    if failed.get(&id).is_some_and(|t| t.elapsed() < RETRY) { return None; }
                    match terrain.lookup(p) { Ok(h) => h, Err(_) => { if failed.len() < 1000 { failed.insert(id, Instant::now()); } None } }
                };
                if let Some(h) = tile_heights(w.lat, w.lon, w.spacing, w.bit, &mut height) {
                    hub.send_raw(w.sys, DATA, &data_payload(w.lat, w.lon, w.spacing, w.bit, &h));
                    sent.fetch_add(1, Relaxed);
                    last = Instant::now();
                }
            }
        }).expect("spawn thread");
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reverse of AP_Terrain::calculate_grid_info: the same point must come out at the same array indices.
    #[test]
    fn points_lie_where_ardupilot_reads_them() {
        let (lat, lon) = offset(-360_000_000, 1_490_000_000, 100.0 * 24.0 * 3.0, 100.0 * 28.0 * 2.0);
        let p = tile_points(lat, lon, 100, 0);
        assert_eq!(p[0], (lat, lon));
        // data[1] is one point east, data[4] one point north.
        assert!(p[1].1 > lon && p[1].0 == lat && p[4].0 > lat && p[4].1 == lon);
        assert_eq!(p[4].0 - lat, 8983);
        // Tile 9 is one tile north and one east.
        let q = tile_points(lat, lon, 100, 9)[0];
        assert_eq!(q, offset(lat, lon, 400.0, 400.0));
        // The far corner of the block: 27 points north and 31 east.
        let far = tile_points(lat, lon, 100, 55)[15];
        assert_eq!(far, offset(lat, lon, 2700.0, 3100.0));
        assert_eq!(far.0 - lat, (2700.0f32 * E7_PER_METRE) as i32);
    }

    #[test]
    fn one_unknown_height_holds_the_whole_tile_back() {
        let mut n = 0;
        assert!(tile_heights(0, 0, 100, 0, &mut |_| { n += 1; (n != 16).then_some(5.0) }).is_none());
        let h = tile_heights(-353_000_000, 1_491_000_000, 100, 3, &mut |p| Some(p.lon * 10.0)).unwrap();
        assert_eq!(h[0], 1491);
        assert!(tile_heights(0, 0, 100, 0, &mut |_| Some(f64::NAN)).is_none());
    }

    #[test]
    fn payload_layout() {
        let p = data_payload(-1, 2, 100, 55, &std::array::from_fn(|i| i as i16 - 3));
        let m = crate::frame::encode(0, 1, 1, DATA, &p, None);
        let mut d = crate::frame::Decoder::default(); d.push(&m);
        let f = d.next(0, 0).unwrap();
        let Some(crate::dialect::MavMessage::TERRAIN_DATA(t)) = f.decode() else { panic!("not terrain data") };
        assert_eq!((t.lat, t.lon, t.grid_spacing, t.gridbit, t.data[0], t.data[15]), (-1, 2, 100, 55, -3, 12));
    }

    #[test]
    fn requests_are_not_queued_twice() {
        let mut q = VecDeque::new();
        queue(&mut q, 1, 0, 0, 100, 0b101 | 1 << 55 | 1 << 63);
        queue(&mut q, 1, 0, 0, 100, 0b111);
        assert_eq!(q.iter().map(|w| w.bit).collect::<Vec<_>>(), [0, 2, 55, 1]);
        queue(&mut q, 1, 0, 0, 0, u64::MAX);
        queue(&mut q, 1, i32::MIN, 0, 100, u64::MAX);
        assert_eq!(q.len(), 4);
    }
}

/// Against a simulator: TYPHON_SITL=tcp:127.0.0.1:6100 TYPHON_TERRAIN_DIR=dir cargo test -p typhon-core live_terrain -- --ignored --nocapture
#[cfg(test)]
mod live {
    use super::*;
    #[test]
    #[ignore = "needs a simulator with TERRAIN_ENABLE=1 and an empty terrain folder"]
    fn live_terrain() {
        let spec = std::env::var("TYPHON_SITL").expect("TYPHON_SITL");
        let dir = std::env::var("TYPHON_TERRAIN_DIR").expect("TYPHON_TERRAIN_DIR");
        let hub = Hub::new();
        let make = || Terrain::new(&dir, HttpSource::new(Resolution::Srtm3));
        let server = hub.serve_terrain_from(make(), Default::default(), 100);
        hub.connect(spec.parse().unwrap());
        let v = hub.wait_vehicle(None, Duration::from_secs(30)).expect("vehicle");
        let sys = v.id.sys;
        let start = Instant::now();
        let mut settled = 0;
        while start.elapsed() < Duration::from_secs(50) && settled < 5 {
            std::thread::sleep(Duration::from_secs(1));
            let r = server.report(sys);
            println!("{:>2} s: sent {} report {:?}", start.elapsed().as_secs(), server.sent(), r.map(|r| (r.pending, r.loaded, r.spacing, r.terrain_height, r.current_height)));
            settled = if r.is_some_and(|r| r.pending == 0 && r.loaded > 0) && server.sent() > 0 { settled + 1 } else { 0 };
        }
        // Ask the vehicle for its own height at places around it and compare with ours.
        let s = v.state().unwrap();
        let (lat, lon) = ((s.lat.expect("position") * 1e7) as i32, (s.lon.unwrap() * 1e7) as i32);
        let rx = hub.tap(Some(sys), &[REPORT]);
        let ours = make();
        let mut worst = 0.0f64;
        for (n, e) in [(0.0, 0.0), (230.0, 0.0), (0.0, 410.0), (-650.0, -300.0), (900.0, 700.0), (-120.0, 80.0)] {
            let (a, o) = offset(lat, lon, n, e);
            let mut p = [0u8; 8]; p[..4].copy_from_slice(&a.to_le_bytes()); p[4..].copy_from_slice(&o.to_le_bytes());
            let mut got = None;
            for _ in 0..10 {
                hub.send_raw(sys, 135, &p);
                while let Ok(f) = rx.recv_timeout(Duration::from_millis(600)) { if f.i32(0) == a && f.i32(4) == o && f.u16(16) != 0 { got = Some(f.f32(8) as f64); break; } }
                if got.is_some() { break; }
            }
            let mine = ours.lookup(LatLon::new(a as f64 / 1e7, o as f64 / 1e7)).unwrap().expect("height");
            println!("{n:>6} m N {e:>6} m E: vehicle {got:?}, Typhon {mine:.2}");
            worst = worst.max((got.expect("the vehicle has this height") - mine).abs());
        }
        println!("largest difference {worst:.2} m");
        assert!(worst < 3.0, "{worst}");
    }
}
