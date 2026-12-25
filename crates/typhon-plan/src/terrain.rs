//! Ground elevation from SRTM tiles, cached on disk and fetched from ArduPilot's terrain server.
//!
//! The server holds 1 arc-second tiles worldwide (`SRTM1/N28E077.hgt.zip`, about 9 MB each) and 3 arc-second ones
//! sorted into continents (`SRTM3/Eurasia/N28E077.hgt.zip`, about 1.5 MB). Tiles that are entirely sea do not exist.
use crate::geo::{haversine, interpolate, wrap_lon, LatLon};
use crate::path::PathPoint;
use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use thiserror::Error;

/// Anything that knows ground elevation in metres above sea level. `None` when unknown.
pub trait Elevation {
    fn elevation(&self, p: LatLon) -> Option<f64>;
}

const VOID: i16 = -32768;
const SRTM1_BYTES: usize = 3601 * 3601 * 2;
const SRTM3_BYTES: usize = 1201 * 1201 * 2;

#[derive(Debug, Error)]
pub enum TerrainError {
    #[error("{0} bytes is not the size of an SRTM1 or SRTM3 tile")]
    TileSize(usize),
    #[error("unreadable tile archive: {0}")]
    Archive(String),
    #[error("terrain download failed: {0}")]
    Download(String),
    #[error("terrain cache: {0}")]
    Io(#[from] io::Error),
}

/// One-degree tile, named after its south-west corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileId {
    pub lat: i8,
    pub lon: i16,
}

impl TileId {
    pub fn containing(p: LatLon) -> Option<Self> {
        if !p.is_valid() {
            return None;
        }
        // The outermost edges belong to the last tile.
        Some(Self { lat: p.lat.floor().min(89.0) as i8, lon: p.lon.floor().min(179.0) as i16 })
    }
}

impl fmt::Display for TileId {
    /// `N28E077`
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let (ns, ew) = (if self.lat < 0 { 'S' } else { 'N' }, if self.lon < 0 { 'W' } else { 'E' });
        write!(f, "{ns}{:02}{ew}{:03}", self.lat.unsigned_abs(), self.lon.unsigned_abs())
    }
}

#[derive(Clone)]
pub struct Tile {
    id: TileId,
    /// Samples per side, 1201 or 3601.
    size: usize,
    /// Big-endian heights, rows from the north, columns from the west.
    data: Vec<u8>,
}

impl fmt::Debug for Tile {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "Tile({}, {})", self.id, self.size)
    }
}

impl Tile {
    /// Parses the contents of a `.hgt` file.
    pub fn from_hgt(id: TileId, data: Vec<u8>) -> Result<Self, TerrainError> {
        let size = match data.len() {
            SRTM1_BYTES => 3601,
            SRTM3_BYTES => 1201,
            n => return Err(TerrainError::TileSize(n)),
        };
        Ok(Self { id, size, data })
    }

    /// Parses a `.hgt` file or a zip archive holding one.
    pub fn from_bytes(id: TileId, bytes: Vec<u8>) -> Result<Self, TerrainError> {
        if !bytes.starts_with(b"PK") {
            return Self::from_hgt(id, bytes);
        }
        let data = crate::archive::unzip_first(&bytes, SRTM1_BYTES as u64, |n| n.ends_with(".hgt"))
            .map_err(TerrainError::Archive)?
            .ok_or_else(|| TerrainError::Archive("no .hgt file inside".into()))?;
        Self::from_hgt(id, data)
    }

    pub fn samples_per_side(&self) -> usize {
        self.size
    }

    /// Sample by row from the north and column from the west; `None` for voids.
    pub fn sample(&self, row: usize, col: usize) -> Option<i16> {
        if row >= self.size || col >= self.size {
            return None;
        }
        let i = (row * self.size + col) * 2;
        let v = i16::from_be_bytes([*self.data.get(i)?, *self.data.get(i + 1)?]);
        (v != VOID).then_some(v)
    }

    /// Bilinear interpolation. Void corners are left out and the rest reweighted; `None` when all corners that
    /// matter are void or the point is outside the tile.
    pub fn elevation(&self, p: LatLon) -> Option<f64> {
        let n = (self.size - 1) as f64;
        let y = (self.id.lat as f64 + 1.0 - p.lat) * n;
        let x = (p.lon - self.id.lon as f64) * n;
        if !(0.0..=n).contains(&y) || !(0.0..=n).contains(&x) {
            return None;
        }
        let (row, col) = (y.floor().min(n - 1.0), x.floor().min(n - 1.0));
        let (fy, fx) = (y - row, x - col);
        let (row, col) = (row as usize, col as usize);
        let corners = [(0, 0, (1.0 - fy) * (1.0 - fx)), (0, 1, (1.0 - fy) * fx), (1, 0, fy * (1.0 - fx)), (1, 1, fy * fx)];
        let (mut sum, mut weight) = (0.0, 0.0);
        for (dr, dc, w) in corners {
            if let Some(h) = self.sample(row + dr, col + dc) {
                sum += h as f64 * w;
                weight += w;
            }
        }
        (weight > 1e-9).then(|| sum / weight)
    }
}

/// Where missing tiles come from. Returns `.hgt` or `.hgt.zip` bytes, or `None` when the tile does not exist.
pub trait TileSource: Send + Sync {
    fn fetch(&self, id: TileId) -> Result<Option<Vec<u8>>, TerrainError>;
}

/// Never fetches anything.
pub struct Offline;
impl TileSource for Offline {
    fn fetch(&self, id: TileId) -> Result<Option<Vec<u8>>, TerrainError> {
        Err(TerrainError::Download(format!("offline, {id} is not cached")))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// About 30 m between samples.
    Srtm1,
    /// About 90 m between samples, a fifth of the download.
    Srtm3,
}

/// ArduPilot's terrain server.
pub struct HttpSource {
    agent: ureq::Agent,
    base_url: String,
    resolution: Resolution,
}

impl HttpSource {
    pub fn new(resolution: Resolution) -> Self {
        Self::with_options("https://terrain.ardupilot.org", crate::USER_AGENT, resolution)
    }
    pub fn with_options(base_url: &str, user_agent: &str, resolution: Resolution) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_global(Some(Duration::from_secs(120)))
            .user_agent(user_agent)
            .build()
            .into();
        Self { agent, base_url: base_url.trim_end_matches('/').to_string(), resolution }
    }
    fn get(&self, path: &str) -> Result<Option<Vec<u8>>, TerrainError> {
        match self.agent.get(format!("{}/{path}", self.base_url)).call() {
            Ok(mut r) => r.body_mut().with_config().limit(32 << 20).read_to_vec().map(Some)
                .map_err(|e| TerrainError::Download(e.to_string())),
            Err(ureq::Error::StatusCode(404)) => Ok(None),
            Err(e) => Err(TerrainError::Download(e.to_string())),
        }
    }
}

impl TileSource for HttpSource {
    fn fetch(&self, id: TileId) -> Result<Option<Vec<u8>>, TerrainError> {
        if self.resolution == Resolution::Srtm3 {
            for dir in continents(id) {
                if let Some(b) = self.get(&format!("SRTM3/{dir}/{id}.hgt.zip"))? {
                    return Ok(Some(b));
                }
            }
        }
        // SRTM1 covers more land than SRTM3 does.
        self.get(&format!("SRTM1/{id}.hgt.zip"))
    }
}

/// The server's SRTM3 directories, likeliest first.
fn continents(id: TileId) -> Vec<&'static str> {
    let guess = match (id.lat, id.lon) {
        (15.., -170..=-50) => "North_America",
        (_, -95..=-30) => "South_America",
        (..=34, -20..=51) => "Africa",
        (..=-11, 110..) => "Australia",
        _ => "Eurasia",
    };
    let rest = ["Eurasia", "Africa", "North_America", "South_America", "Australia", "Islands", "Misc"];
    std::iter::once(guess).chain(rest.into_iter().filter(|d| *d != guess)).collect()
}

/// `$XDG_CACHE_HOME/typhon/terrain`, by default `~/.cache/typhon/terrain`.
pub fn default_cache_dir() -> Option<PathBuf> {
    let absolute = |v: &str| std::env::var_os(v).map(PathBuf::from).filter(|p| p.is_absolute());
    let cache = absolute("XDG_CACHE_HOME").or_else(|| Some(absolute("HOME")?.join(".cache")))?;
    Some(cache.join("typhon").join("terrain"))
}

/// `None` in a slot means the tile does not exist.
type Loaded = Option<Arc<Tile>>;

/// Tiles from memory, then disk, then a [`TileSource`]. Shareable between threads.
///
/// The cache directory holds `N28E077.hgt.zip` or `N28E077.hgt` files, and empty `N28E077.none` markers for tiles
/// the source does not have.
pub struct Terrain {
    dir: PathBuf,
    source: Box<dyn TileSource>,
    /// Most recently used last.
    memory: Mutex<VecDeque<(TileId, Loaded)>>,
    /// Held while loading, so that a tile is fetched only once.
    loading: Mutex<()>,
}

/// Tiles kept in memory; an SRTM1 tile takes 26 MB.
const MEMORY_TILES: usize = 6;

impl Terrain {
    pub fn new(cache_dir: impl Into<PathBuf>, source: impl TileSource + 'static) -> Self {
        Self { dir: cache_dir.into(), source: Box::new(source), memory: Mutex::default(), loading: Mutex::default() }
    }

    /// The default cache directory backed by ArduPilot's server. `None` without a home directory.
    pub fn online(resolution: Resolution) -> Option<Self> {
        Some(Self::new(default_cache_dir()?, HttpSource::new(resolution)))
    }

    /// Elevation above sea level, downloading the tile if needed: this can block for a long time. `Ok(None)` when
    /// the data has a void here or the tile does not exist (open sea).
    pub fn lookup(&self, p: LatLon) -> Result<Option<f64>, TerrainError> {
        let Some(id) = TileId::containing(p) else { return Ok(None) };
        Ok(self.tile(id, true)?.and_then(|t| t.elevation(p)))
    }

    /// Like [`Self::lookup`] but never downloads.
    pub fn lookup_cached(&self, p: LatLon) -> Option<f64> {
        self.tile(TileId::containing(p)?, false).ok()??.elevation(p)
    }

    /// Whether the tile holding `p` is cached or known not to exist.
    pub fn is_cached(&self, p: LatLon) -> bool {
        let Some(id) = TileId::containing(p) else { return false };
        self.memory().iter().any(|(i, _)| *i == id) || ["hgt.zip", "hgt", "none"].iter().any(|e| self.file(id, e).exists())
    }

    /// Downloads every tile the points and the lines between them touch. Returns the number of tiles.
    pub fn prefetch(&self, points: &[LatLon]) -> Result<usize, TerrainError> {
        let mut ids: std::collections::BTreeSet<TileId> = points.iter().filter_map(|p| TileId::containing(*p)).collect();
        for w in points.windows(2) {
            // Half a kilometre between samples; long lines are capped.
            let n = (haversine(w[0], w[1]) / 500.0).ceil().clamp(1.0, 10_000.0) as usize;
            ids.extend((0..n).filter_map(|i| TileId::containing(interpolate(w[0], w[1], i as f64 / n as f64))));
        }
        for id in &ids {
            self.tile(*id, true)?;
        }
        Ok(ids.len())
    }

    fn file(&self, id: TileId, ext: &str) -> PathBuf {
        self.dir.join(format!("{id}.{ext}"))
    }

    fn memory(&self) -> MutexGuard<'_, VecDeque<(TileId, Loaded)>> {
        self.memory.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn in_memory(&self, id: TileId) -> Option<Loaded> {
        let mut m = self.memory();
        let i = m.iter().position(|(t, _)| *t == id)?;
        let entry = m.remove(i)?;
        let tile = entry.1.clone();
        m.push_back(entry);
        Some(tile)
    }

    fn tile(&self, id: TileId, download: bool) -> Result<Loaded, TerrainError> {
        if let Some(t) = self.in_memory(id) {
            return Ok(t);
        }
        let _guard = if download {
            self.loading.lock().unwrap_or_else(|e| e.into_inner())
        } else {
            // Do not wait behind a running download.
            match self.loading.try_lock() {
                Ok(g) => g,
                Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => return Err(TerrainError::Download("busy".into())),
            }
        };
        if let Some(t) = self.in_memory(id) {
            return Ok(t);
        }
        let tile = match self.read_disk(id)? {
            Some(t) => t,
            None if !download => return Err(TerrainError::Download("not cached".into())),
            None => self.download(id)?,
        };
        let mut m = self.memory();
        m.push_back((id, tile.clone()));
        while m.len() > MEMORY_TILES {
            m.pop_front();
        }
        Ok(tile)
    }

    /// Outer `None`: not on disk. Damaged files are deleted so that they get fetched again.
    fn read_disk(&self, id: TileId) -> Result<Option<Loaded>, TerrainError> {
        for ext in ["hgt.zip", "hgt"] {
            let path = self.file(id, ext);
            let bytes = match std::fs::File::open(&path) {
                Ok(f) => {
                    let mut b = Vec::new();
                    f.take(SRTM1_BYTES as u64 * 2).read_to_end(&mut b)?;
                    b
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            match Tile::from_bytes(id, bytes) {
                Ok(t) => return Ok(Some(Some(Arc::new(t)))),
                Err(_) => std::fs::remove_file(&path)?,
            }
        }
        Ok(self.file(id, "none").exists().then_some(None))
    }

    fn download(&self, id: TileId) -> Result<Loaded, TerrainError> {
        std::fs::create_dir_all(&self.dir)?;
        let Some(bytes) = self.source.fetch(id)? else {
            write_atomic(&self.file(id, "none"), &[])?;
            return Ok(None);
        };
        let ext = if bytes.starts_with(b"PK") { "hgt.zip" } else { "hgt" };
        let tile = Tile::from_bytes(id, bytes.clone())?;
        write_atomic(&self.file(id, ext), &bytes)?;
        Ok(Some(Arc::new(tile)))
    }
}

/// Uses only cached tiles, so it never blocks on the network. Call [`Terrain::prefetch`] first.
impl Elevation for Terrain {
    fn elevation(&self, p: LatLon) -> Option<f64> {
        self.lookup_cached(p)
    }
}

/// Writes next to `path`, then renames, so that readers never see half a file.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.tmp", std::process::id()));
    let tmp = path.with_file_name(name);
    let write = || {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    };
    write().inspect_err(|_| _ = std::fs::remove_file(&tmp))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProfileSample {
    /// Horizontal distance from the start of the path.
    pub distance_m: f64,
    pub position: LatLon,
    /// Item the leg starts from.
    pub from_item: usize,
    /// Item the leg leads to.
    pub item: usize,
    /// 0 at the start of the leg, 1 at its end.
    pub leg_fraction: f64,
    pub terrain_amsl: Option<f64>,
    pub altitude_amsl: Option<f64>,
    /// Height above the terrain.
    pub clearance_m: Option<f64>,
}

const MAX_SAMPLES: f64 = 100_000.0;

/// Terrain and planned altitude along a path, at least every `step_m` metres and at both ends of each leg. Paths
/// that would need more than 100 000 samples get a larger step.
pub fn elevation_profile(points: &[PathPoint], terrain: &dyn Elevation, step_m: f64) -> Vec<ProfileSample> {
    let total: f64 = points.windows(2).map(|w| haversine(w[0].position, w[1].position)).sum();
    let step = if step_m.is_finite() { step_m.max(0.1) } else { 100.0 }.max(total / MAX_SAMPLES);
    let mut out = Vec::new();
    let mut before = 0.0;
    for w in points.windows(2) {
        let (a, b) = (w[0], w[1]);
        let length = haversine(a.position, b.position);
        // Offset from the ground at the start of a leg that follows the terrain.
        let start_offset = a.terrain_offset
            .or_else(|| Some(a.altitude_amsl? - terrain.elevation(a.position)?));
        let n = (length / step).ceil().max(1.0) as usize;
        for i in 0..=n {
            let f = i as f64 / n as f64;
            let position = interpolate(a.position, b.position, f);
            let ground = terrain.elevation(position);
            let mix = |a: f64, b: f64| a + (b - a) * f;
            let altitude = match (b.terrain_offset, start_offset) {
                (Some(end), Some(start)) => ground.map(|g| g + mix(start, end)),
                (Some(_), None) => None,
                _ => a.altitude_amsl.zip(b.altitude_amsl).map(|(a, b)| mix(a, b)),
            };
            out.push(ProfileSample {
                distance_m: before + length * f,
                position: LatLon::new(position.lat, wrap_lon(position.lon)),
                from_item: a.item,
                item: b.item,
                leg_fraction: f,
                terrain_amsl: ground,
                altitude_amsl: altitude,
                clearance_m: altitude.zip(ground).map(|(a, g)| a - g),
            });
        }
        before += length;
    }
    out
}
