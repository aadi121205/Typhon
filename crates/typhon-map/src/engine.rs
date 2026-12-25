//! Worker threads for tiles: disk, network, decoding. Finished textures are collected for the main thread.

use crate::cache::{self, DiskEntry};
use crate::geo::Bounds;
use crate::sched::{DiskOutcome, NetOutcome, Scheduler, TileKey, Want};
use crate::source::{PrefetchPolicy, TileSource};
use crate::tiles::{count_tiles, tiles_in_bounds, TileId};
use gtk4::{gdk, glib, prelude::*};
use std::collections::{HashMap, VecDeque};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};
use ureq::http::StatusCode;

pub const DEFAULT_USER_AGENT: &str = "Typhon/0.1 (+https://github.com/aadi121205/Typhon)";
const NET_THREADS: usize = 8;
const DISK_THREADS: usize = 3;

pub(crate) enum Loaded {
    Texture { key: TileKey, texture: gdk::Texture, fresh: bool },
    /// The server confirmed the copy that is already on screen.
    Confirmed(TileKey),
}

/// State of tile loading, for a status display.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TileStatus {
    /// Tiles of the current view that are still missing.
    pub pending: usize,
    pub offline: bool,
    /// The last problem, without credentials. Cleared by the next success.
    pub error: Option<String>,
}

struct Active {
    source: Arc<TileSource>,
    hidpi: bool,
    serial: u32,
}

struct State {
    sched: Scheduler,
    active: Option<Active>,
    serials: HashMap<String, u32>,
    agent: ureq::Agent,
    error: Option<String>,
    stop: bool,
}

struct Shared {
    state: Mutex<State>,
    disk_cv: Condvar,
    net_cv: Condvar,
    ready: Mutex<VecDeque<Loaded>>,
    notified: AtomicBool,
    notify: Box<dyn Fn() + Send + Sync>,
    cache_dir: PathBuf,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) struct Engine {
    shared: Arc<Shared>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        lock(&self.shared.state).stop = true;
        self.shared.disk_cv.notify_all();
        self.shared.net_cv.notify_all();
    }
}

fn make_agent(user_agent: &str) -> ureq::Agent {
    // A header value must not contain control characters.
    let ua: String = user_agent.chars().filter(|c| c.is_ascii() && !c.is_ascii_control()).collect();
    ureq::Agent::config_builder()
        .user_agent(if ua.is_empty() { DEFAULT_USER_AGENT.to_owned() } else { ua })
        .accept("image/png,image/jpeg,image/*;q=0.8")
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(8)))
        .timeout_global(Some(Duration::from_secs(20)))
        .max_idle_connections_per_host(NET_THREADS)
        .build()
        .new_agent()
}

impl Engine {
    /// `notify` is called on a worker thread when results are waiting.
    pub fn new(cache_dir: PathBuf, user_agent: &str, notify: impl Fn() + Send + Sync + 'static) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                sched: Scheduler::default(),
                active: None,
                serials: HashMap::new(),
                agent: make_agent(user_agent),
                error: None,
                stop: false,
            }),
            disk_cv: Condvar::new(),
            net_cv: Condvar::new(),
            ready: Mutex::new(VecDeque::new()),
            notified: AtomicBool::new(false),
            notify: Box::new(notify),
            cache_dir,
        });
        let spawn = |name: &str, f: fn(&Shared)| {
            let shared = shared.clone();
            let thread = std::thread::Builder::new().name(name.into()).spawn(move || f(&shared));
            if let Err(e) = thread {
                eprintln!("typhon-map: cannot start a tile thread: {e}");
            }
        };
        (0..DISK_THREADS).for_each(|_| spawn("tile-disk", disk_worker));
        (0..NET_THREADS).for_each(|_| spawn("tile-net", net_worker));
        Self { shared }
    }

    /// Selects the source for the following requests and returns its number for [`TileKey`].
    pub fn set_source(&self, source: Arc<TileSource>, hidpi: bool) -> u32 {
        let mut st = lock(&self.shared.state);
        let next = st.serials.len() as u32 + 1;
        let serial = *st.serials.entry(source.cache_dir_name(hidpi)).or_insert(next);
        st.sched.set_host(source.host(), source.max_connections());
        st.active = Some(Active { source, hidpi, serial });
        st.error = None;
        serial
    }

    pub fn set_user_agent(&self, ua: &str) {
        lock(&self.shared.state).agent = make_agent(ua);
    }

    pub fn set_offline(&self, offline: bool) {
        let mut st = lock(&self.shared.state);
        st.sched.set_offline(offline);
        st.error = None;
        drop(st);
        self.shared.net_cv.notify_all();
    }

    pub fn request(&self, wants: Vec<Want>) {
        lock(&self.shared.state).sched.set_wanted(wants, Instant::now());
        self.shared.disk_cv.notify_all();
        self.shared.net_cv.notify_all();
    }

    pub fn status(&self) -> TileStatus {
        let st = lock(&self.shared.state);
        TileStatus { pending: st.sched.pending(), offline: st.sched.is_offline(), error: st.error.clone() }
    }

    /// Takes finished tiles up to a pixel budget, so that the uploads of one frame stay short. The flag tells whether
    /// more are waiting.
    pub fn collect(&self, max_pixels: i64) -> (Vec<Loaded>, bool) {
        self.shared.notified.store(false, Ordering::Release);
        let mut q = lock(&self.shared.ready);
        let mut out = Vec::new();
        let mut pixels = 0;
        while pixels < max_pixels {
            let Some(item) = q.pop_front() else { break };
            if let Loaded::Texture { texture, .. } = &item {
                pixels += i64::from(texture.width()) * i64::from(texture.height());
            }
            out.push(item);
        }
        (out, !q.is_empty())
    }

    /// Shrinks the disk cache on a separate thread.
    pub fn prune(&self, max_bytes: u64) {
        let dir = self.shared.cache_dir.clone();
        let _ = std::thread::Builder::new().name("tile-prune".into()).spawn(move || cache::prune(&dir, max_bytes));
    }

    pub fn prefetch(
        &self,
        source: Arc<TileSource>,
        hidpi: bool,
        bounds: Bounds,
        zooms: RangeInclusive<u8>,
        progress: impl Fn(PrefetchProgress) + Send + Sync + 'static,
        cancel: Arc<AtomicBool>,
    ) -> Result<u64, PrefetchError> {
        let total = check_prefetch(&source, &bounds, &zooms)?;
        let agent = lock(&self.shared.state).agent.clone();
        let dir = self.shared.cache_dir.clone();
        std::thread::Builder::new()
            .name("tile-prefetch".into())
            .spawn(move || run_prefetch(&source, hidpi, &dir, &agent, bounds, zooms, &progress, &cancel))
            .map_err(|e| PrefetchError::Thread(e.to_string()))?;
        Ok(total)
    }
}

impl Shared {
    fn push(&self, item: Loaded) {
        lock(&self.ready).push_back(item);
        self.wake_main();
    }

    fn wake_main(&self) {
        if !self.notified.swap(true, Ordering::AcqRel) {
            (self.notify)();
        }
    }
}

/// Decodes into a format that renderers upload without a conversion on the main thread.
fn decode(bytes: Vec<u8>) -> Option<gdk::Texture> {
    if !cache::is_plausible_tile(&bytes) {
        return None;
    }
    let tex = gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)).ok()?;
    let opaque = matches!(tex.format(), gdk::MemoryFormat::R8g8b8 | gdk::MemoryFormat::B8g8r8);
    let format = if opaque { gdk::MemoryFormat::R8g8b8x8 } else { gdk::MemoryFormat::R8g8b8a8Premultiplied };
    let mut dl = gdk::TextureDownloader::new(&tex);
    dl.set_format(format);
    let (data, stride) = dl.download_bytes();
    Some(gdk::MemoryTexture::new(tex.width(), tex.height(), format, &data, stride).upcast())
}

fn disk_worker(sh: &Shared) {
    loop {
        let (key, source, hidpi) = {
            let mut st = lock(&sh.state);
            loop {
                if st.stop {
                    return;
                }
                if let Some(key) = st.sched.take_disk() {
                    if let Some(a) = st.active.as_ref().filter(|a| a.serial == key.source) {
                        break (key, a.source.clone(), a.hidpi);
                    }
                    st.sched.finish_disk(key, DiskOutcome::Miss, Instant::now());
                }
                st = sh.disk_cv.wait(st).unwrap_or_else(PoisonError::into_inner);
            }
        };
        let path = key.id.cache_path(&sh.cache_dir, &source.cache_dir_name(hidpi));
        let entry = if source.is_local() {
            source
                .local_files(key.id)
                .iter()
                .map(|p| cache::read_tile(p, Duration::MAX))
                .find(|e| matches!(e, DiskEntry::Data { .. }))
                .unwrap_or(DiskEntry::Absent)
        } else {
            cache::read_tile(&path, source.max_age())
        };
        let outcome = match entry {
            DiskEntry::Absent => DiskOutcome::Miss,
            DiskEntry::KnownMissing => DiskOutcome::KnownMissing,
            DiskEntry::Data { bytes, fresh } => match decode(bytes) {
                Some(texture) => {
                    sh.push(Loaded::Texture { key, texture, fresh });
                    if fresh { DiskOutcome::Fresh } else { DiskOutcome::Stale }
                }
                None => {
                    if !source.is_local() {
                        // A damaged cache file: fetch it again.
                        let _ = std::fs::remove_file(&path);
                    }
                    DiskOutcome::Miss
                }
            },
        };
        let mut st = lock(&sh.state);
        st.sched.finish_disk(key, outcome, Instant::now());
        let settled = st.sched.pending() == 0;
        drop(st);
        sh.net_cv.notify_one();
        if settled {
            sh.wake_main();
        }
    }
}

enum Fetched {
    Body(Vec<u8>),
    NotModified,
}

/// Downloads one tile. The error text never contains the token.
fn fetch(
    agent: &ureq::Agent,
    source: &TileSource,
    id: TileId,
    hidpi: bool,
    modified_since: Option<SystemTime>,
) -> Result<Fetched, (NetOutcome, String)> {
    let Some(url) = source.url(id, hidpi) else { return Err((NetOutcome::Missing, String::new())) };
    let mut req = agent.get(&url);
    if let Some(t) = modified_since {
        req = req.header("If-Modified-Since", cache::http_date(t));
    }
    let transport = |e: ureq::Error| (NetOutcome::Unreachable, source.redact(&format!("{}: {e}", source.host())));
    let mut resp = req.call().map_err(transport)?;
    let status = resp.status();
    let fail = |outcome| Err((outcome, format!("{}: HTTP {}", source.host(), status.as_u16())));
    match status {
        StatusCode::OK => {
            let body = resp.body_mut().with_config().limit(cache::MAX_TILE_BYTES).read_to_vec().map_err(transport)?;
            if cache::is_plausible_tile(&body) {
                Ok(Fetched::Body(body))
            } else {
                Err((NetOutcome::Failed, format!("{}: the answer is not a map tile", source.host())))
            }
        }
        StatusCode::NOT_MODIFIED => Ok(Fetched::NotModified),
        StatusCode::NO_CONTENT | StatusCode::NOT_FOUND | StatusCode::GONE => fail(NetOutcome::Missing),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => fail(NetOutcome::Rejected),
        StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => {
            let wait = resp.headers().get("retry-after").and_then(|v| v.to_str().ok()?.trim().parse().ok());
            fail(NetOutcome::Throttled(wait.map(Duration::from_secs)))
        }
        _ => fail(NetOutcome::Failed),
    }
}

fn net_worker(sh: &Shared) {
    loop {
        let (key, source, hidpi, agent) = {
            let mut st = lock(&sh.state);
            loop {
                if st.stop {
                    return;
                }
                let now = Instant::now();
                st = match st.sched.take_net(now) {
                    Ok(key) => {
                        if let Some(a) = st.active.as_ref().filter(|a| a.serial == key.source) {
                            break (key, a.source.clone(), a.hidpi, st.agent.clone());
                        }
                        let host = st.active.as_ref().map(|a| a.source.host().to_owned()).unwrap_or_default();
                        st.sched.finish_net(key, &host, NetOutcome::Ok, now);
                        st
                    }
                    Err(None) => sh.net_cv.wait(st).unwrap_or_else(PoisonError::into_inner),
                    Err(Some(until)) => {
                        let wait = until.saturating_duration_since(now) + Duration::from_millis(5);
                        sh.net_cv.wait_timeout(st, wait).unwrap_or_else(PoisonError::into_inner).0
                    }
                };
            }
        };
        let path = key.id.cache_path(&sh.cache_dir, &source.cache_dir_name(hidpi));
        let modified = std::fs::metadata(&path).ok().filter(|m| m.len() > 0).and_then(|m| m.modified().ok());
        let mut error = None;
        let outcome = match fetch(&agent, &source, key.id, hidpi, modified) {
            Ok(Fetched::Body(body)) => {
                let _ = cache::write_tile(&path, &body);
                // The view may have moved on while the download ran: keep the file, skip the decoding.
                let wanted = lock(&sh.state).sched.is_wanted(key);
                match wanted.then(|| decode(body)) {
                    Some(Some(texture)) => {
                        sh.push(Loaded::Texture { key, texture, fresh: true });
                        NetOutcome::Ok
                    }
                    Some(None) => {
                        let _ = std::fs::remove_file(&path);
                        error = Some(format!("{}: damaged tile", source.host()));
                        NetOutcome::Failed
                    }
                    None => NetOutcome::Ok,
                }
            }
            Ok(Fetched::NotModified) => {
                let _ = cache::touch(&path);
                sh.push(Loaded::Confirmed(key));
                NetOutcome::Ok
            }
            Err((outcome, text)) => {
                if outcome == NetOutcome::Missing {
                    let _ = cache::write_tile(&path, b"");
                } else {
                    error = Some(text);
                }
                outcome
            }
        };
        let mut st = lock(&sh.state);
        st.sched.finish_net(key, source.host(), outcome, Instant::now());
        let changed = st.error != error || st.sched.pending() == 0;
        st.error = error;
        drop(st);
        sh.net_cv.notify_all();
        if changed {
            sh.wake_main();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrefetchError {
    /// The provider does not allow it; the text says why.
    Forbidden(&'static str),
    TooMany {
        tiles: u64,
        limit: u64,
    },
    NoSource,
    Thread(String),
}

impl std::fmt::Display for PrefetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Forbidden(why) => write!(f, "prefetch is not available: {why}"),
            Self::TooMany { tiles, limit } => write!(f, "{tiles} tiles are too many (limit {limit})"),
            Self::NoSource => f.write_str("no tile source is set"),
            Self::Thread(e) => write!(f, "cannot start the download: {e}"),
        }
    }
}

impl std::error::Error for PrefetchError {}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PrefetchProgress {
    pub total: u64,
    /// Tiles handled so far, including failed ones and ones that were already cached.
    pub done: u64,
    pub failed: u64,
    /// The last report. `done < total` then means that it was cancelled.
    pub finished: bool,
}

/// Checks the source's policy and returns the number of tiles.
pub(crate) fn check_prefetch(
    source: &TileSource,
    bounds: &Bounds,
    zooms: &RangeInclusive<u8>,
) -> Result<u64, PrefetchError> {
    let limit = match source.prefetch_policy() {
        PrefetchPolicy::Forbidden(why) => return Err(PrefetchError::Forbidden(why)),
        PrefetchPolicy::Allowed { max_tiles } => max_tiles,
    };
    let zooms = clip_zooms(source, zooms);
    let tiles = count_tiles(bounds, &zooms);
    if tiles > limit {
        return Err(PrefetchError::TooMany { tiles, limit });
    }
    Ok(tiles)
}

fn clip_zooms(source: &TileSource, zooms: &RangeInclusive<u8>) -> RangeInclusive<u8> {
    let own = source.zooms();
    *zooms.start().max(own.start())..=*zooms.end().min(own.end())
}

#[allow(clippy::too_many_arguments)]
fn run_prefetch(
    source: &TileSource,
    hidpi: bool,
    dir: &Path,
    agent: &ureq::Agent,
    bounds: Bounds,
    zooms: RangeInclusive<u8>,
    progress: &(dyn Fn(PrefetchProgress) + Send + Sync),
    cancel: &AtomicBool,
) {
    let zooms = clip_zooms(source, &zooms);
    let total = count_tiles(&bounds, &zooms);
    let tiles = Mutex::new(tiles_in_bounds(bounds, zooms));
    let (done, failed) = (AtomicU64::new(0), AtomicU64::new(0));
    let name = source.cache_dir_name(hidpi);
    let report = |finished| {
        progress(PrefetchProgress {
            total,
            done: done.load(Ordering::Relaxed),
            failed: failed.load(Ordering::Relaxed),
            finished,
        });
    };
    std::thread::scope(|scope| {
        for _ in 0..source.max_connections().min(4) {
            scope.spawn(|| loop {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let Some(id) = lock(&tiles).next() else { return };
                if !prefetch_one(source, hidpi, &id.cache_path(dir, &name), agent, id, cancel) {
                    failed.fetch_add(1, Ordering::Relaxed);
                }
                let n = done.fetch_add(1, Ordering::Relaxed) + 1;
                if n % 16 == 0 {
                    report(false);
                }
            });
        }
    });
    report(true);
}

fn prefetch_one(
    source: &TileSource,
    hidpi: bool,
    path: &Path,
    agent: &ureq::Agent,
    id: TileId,
    cancel: &AtomicBool,
) -> bool {
    if matches!(cache::read_tile(path, source.max_age()), DiskEntry::KnownMissing | DiskEntry::Data { fresh: true, .. }) {
        return true;
    }
    for attempt in 0..3u32 {
        let wait = match fetch(agent, source, id, hidpi, None) {
            Ok(Fetched::Body(b)) => return cache::write_tile(path, &b).is_ok(),
            Ok(Fetched::NotModified) => return true,
            Err((NetOutcome::Missing, _)) => return cache::write_tile(path, b"").is_ok(),
            Err((NetOutcome::Rejected, _)) => {
                // Refused credentials will not get better with more requests.
                cancel.store(true, Ordering::Relaxed);
                return false;
            }
            Err((NetOutcome::Throttled(Some(wait)), _)) => wait.min(Duration::from_secs(60)),
            Err(_) => Duration::from_secs(1 << attempt),
        };
        let until = Instant::now() + wait;
        while Instant::now() < until {
            if cancel.load(Ordering::Relaxed) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;

    // 1x1 PNG.
    const PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 31, 21,
        196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 248, 47, 160, 240, 31, 0, 5, 112, 2, 47, 154, 75, 245,
        10, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];

    struct Server {
        port: u16,
        hits: Arc<AtomicUsize>,
        peak: Arc<AtomicUsize>,
        requests: Arc<Mutex<Vec<String>>>,
    }

    /// A tiny HTTP server: x = 404 is missing, x = 500 fails once, x = 403 is refused; the rest is an image.
    fn serve() -> Server {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let s = Server {
            port: l.local_addr().unwrap().port(),
            hits: Arc::default(),
            peak: Arc::default(),
            requests: Arc::default(),
        };
        let (hits, peak, requests) = (s.hits.clone(), s.peak.clone(), s.requests.clone());
        let active = Arc::new(AtomicUsize::new(0));
        let failed_once = Arc::new(AtomicBool::new(false));
        std::thread::spawn(move || {
            for mut c in l.incoming().flatten() {
                let (hits, peak, requests) = (hits.clone(), peak.clone(), requests.clone());
                let (active, failed_once) = (active.clone(), failed_once.clone());
                std::thread::spawn(move || {
                    let mut buf = [0; 2048];
                    let n = c.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                    hits.fetch_add(1, Ordering::SeqCst);
                    peak.fetch_max(active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(30));
                    let (status, body): (&str, &[u8]) = if req.contains("/404/") {
                        ("404 Not Found", b"")
                    } else if req.contains("/403/") {
                        ("403 Forbidden", b"")
                    } else if req.contains("/500/") && !failed_once.swap(true, Ordering::SeqCst) {
                        ("500 Oops", b"")
                    } else if req.to_ascii_lowercase().contains("if-modified-since") {
                        ("304 Not Modified", b"")
                    } else {
                        ("200 OK", PNG)
                    };
                    requests.lock().unwrap().push(req);
                    active.fetch_sub(1, Ordering::SeqCst);
                    let _ = write!(c, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = c.write_all(body);
                });
            }
        });
        s
    }

    struct Fixture {
        dir: PathBuf,
        server: Server,
        source: Arc<TileSource>,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn fixture(name: &str, connections: usize) -> Fixture {
        let dir = std::env::temp_dir().join(format!("typhon-map-engine-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let server = serve();
        let url = format!("http://127.0.0.1:{}/{{z}}/{{x}}/{{y}}?key=hunter2", server.port);
        let source = TileSource::xyz("test", &url, "").unwrap().with_max_connections(connections);
        Fixture { dir, server, source: Arc::new(source) }
    }

    fn want(source: u32, x: u32) -> Want {
        Want { key: TileKey { source, id: TileId::new(12, x, 7) }, priority: x.into(), disk_only: false, have_stale: false }
    }

    fn wait(e: &Engine, mut done: impl FnMut(Vec<Loaded>, &TileStatus) -> bool) {
        let end = Instant::now() + Duration::from_secs(8);
        while Instant::now() < end {
            let (items, _) = e.collect(i64::MAX);
            if done(items, &e.status()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timeout, status {:?}", e.status());
    }

    #[test]
    fn downloads_caches_and_retries_within_the_connection_limit() {
        let f = fixture("flow", 2);
        let e = Engine::new(f.dir.clone(), "agent-x/1", || ());
        let s = e.set_source(f.source.clone(), false);
        e.request([1, 2, 3, 4, 5, 6, 404, 500].map(|x| want(s, x)).to_vec());
        let mut got = 0;
        wait(&e, |items, st| {
            got += items.len();
            st.pending == 0 && got == 7
        });
        assert!(f.server.peak.load(Ordering::SeqCst) <= 2);
        assert_eq!(f.server.hits.load(Ordering::SeqCst), 9);
        assert!(f.server.requests.lock().unwrap().iter().all(|r| r.to_lowercase().contains("user-agent: agent-x/1")));
        drop(e);

        // A second engine works from the disk only, also for the missing tile, even offline.
        let e = Engine::new(f.dir.clone(), "", || ());
        e.set_offline(true);
        let s = e.set_source(f.source.clone(), false);
        e.request(vec![want(s, 1), want(s, 404), want(s, 9)]);
        let mut got = 0;
        wait(&e, |items, st| {
            got += items.len();
            got == 1 && st.pending == 1
        });
        assert_eq!(f.server.hits.load(Ordering::SeqCst), 9);
        e.set_offline(false);
        wait(&e, |items, st| !items.is_empty() && st.pending == 0);
    }

    #[test]
    fn stale_tile_is_shown_then_confirmed() {
        let f = fixture("stale", 2);
        let p = TileId::new(12, 1, 7).cache_path(&f.dir, f.source.id());
        cache::write_tile(&p, PNG).unwrap();
        let old = SystemTime::now() - Duration::from_secs(90 * 86_400);
        std::fs::File::options().append(true).open(&p).unwrap().set_modified(old).unwrap();
        let e = Engine::new(f.dir.clone(), "", || ());
        let s = e.set_source(f.source.clone(), false);
        e.request(vec![want(s, 1)]);
        let mut seen = Vec::new();
        wait(&e, |items, _| {
            seen.extend(items.iter().map(|i| matches!(i, Loaded::Texture { fresh: false, .. })));
            seen.len() == 2
        });
        assert_eq!(seen, [true, false]);
        assert!(matches!(cache::read_tile(&p, Duration::from_secs(60)), DiskEntry::Data { fresh: true, .. }));
    }

    #[test]
    fn refused_credentials_stop_requests_and_hide_the_key() {
        let f = fixture("refused", 1);
        let e = Engine::new(f.dir.clone(), "", || ());
        let s = e.set_source(f.source.clone(), false);
        // Alone first: disk lookups run in parallel, so three at once may reach the network in any order.
        e.request(vec![want(s, 403)]);
        wait(&e, |_, st| st.error.is_some());
        e.request(vec![want(s, 403), want(s, 1), want(s, 2)]);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(f.server.hits.load(Ordering::SeqCst), 1);
        assert!(!e.status().error.unwrap().contains("hunter2"));
    }

    #[test]
    fn prefetch_fills_the_cache_and_respects_policies() {
        let f = fixture("prefetch", 4);
        let e = Engine::new(f.dir.clone(), "", || ());
        let b = Bounds::new(-35.38, 149.14, -35.35, 149.18);
        let (tx, rx) = std::sync::mpsc::channel();
        let run = |src: TileSource, zooms, tx: std::sync::mpsc::Sender<PrefetchProgress>| {
            e.prefetch(Arc::new(src), false, b, zooms, move |p| tx.send(p).unwrap_or(()), Arc::default())
        };
        let n = run((*f.source).clone(), 10..=14, tx.clone()).unwrap();
        let last = rx.iter().find(|p| p.finished).unwrap();
        assert_eq!((last.total, last.done, last.failed), (n, n, 0));
        assert_eq!(f.server.hits.load(Ordering::SeqCst) as u64, n);
        assert!(matches!(run(TileSource::openstreetmap(), 1..=2, tx.clone()), Err(PrefetchError::Forbidden(_))));
        let small = (*f.source).clone().with_prefetch(PrefetchPolicy::Allowed { max_tiles: 3 });
        assert!(matches!(run(small, 10..=16, tx), Err(PrefetchError::TooMany { limit: 3, .. })));
    }
}
