use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use typhon_plan::terrain::*;
use typhon_plan::LatLon;

const SIZE: usize = 1201;
const TILE: TileId = TileId { lat: -36, lon: 149 };

fn hgt(f: impl Fn(usize, usize) -> i16) -> Vec<u8> {
    (0..SIZE * SIZE).flat_map(|i| f(i / SIZE, i % SIZE).to_be_bytes()).collect()
}

/// Position of a (fractional) row and column.
fn at(row: f64, col: f64) -> LatLon {
    LatLon::new(-35.0 - row / 1200.0, 149.0 + col / 1200.0)
}

fn near(a: Option<f64>, b: f64) {
    assert!((a.unwrap() - b).abs() < 1e-6, "{a:?} is not {b}");
}

struct Fake {
    bytes: Option<Vec<u8>>,
    calls: Arc<AtomicUsize>,
}
impl TileSource for Fake {
    fn fetch(&self, _: TileId) -> Result<Option<Vec<u8>>, TerrainError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.bytes.clone())
    }
}

struct TempDir(PathBuf);
impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("typhon-plan-{name}-{}", std::process::id()));
        _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn tile_names() {
    let name = |lat, lon| TileId::containing(LatLon::new(lat, lon)).map(|t| t.to_string());
    assert_eq!(name(28.6, 77.2).as_deref(), Some("N28E077"));
    assert_eq!(name(-35.36, 149.16).as_deref(), Some("S36E149"));
    assert_eq!(name(0.5, -0.5).as_deref(), Some("N00W001"));
    assert_eq!(name(-1.0, -180.0).as_deref(), Some("S01W180"));
    assert_eq!(name(90.0, 180.0).as_deref(), Some("N89E179"));
    assert_eq!(name(91.0, 0.0), None);
    assert_eq!(name(f64::NAN, 0.0), None);
}

#[test]
fn interpolation() {
    // A plane is reproduced exactly, including at tile edges.
    let t = Tile::from_hgt(TILE, hgt(|r, c| (r * 2 + c) as i16)).unwrap();
    for (r, c) in [(0.0, 0.0), (0.0, 1200.0), (1200.0, 0.0), (1200.0, 1200.0), (10.25, 20.75), (1199.5, 0.5)] {
        near(t.elevation(at(r, c)), r * 2.0 + c);
    }
    assert_eq!(t.elevation(LatLon::new(-34.9, 149.5)), None);
    assert_eq!(t.sample(SIZE, 0), None);
    // Negative heights.
    let t = Tile::from_hgt(TILE, hgt(|_, _| -28)).unwrap();
    near(t.elevation(at(5.5, 5.5)), -28.0);
}

#[test]
fn voids() {
    let t = Tile::from_hgt(TILE, hgt(|r, c| match (r, c) {
        (10, 10) => -32768,
        (20..=21, 20..=21) => -32768,
        _ => 100 + (c % 2) as i16 * 10,
    })).unwrap();
    assert_eq!(t.elevation(at(10.0, 10.0)), None, "exactly on a void");
    // Between a void and three good corners (110, 100, 110): only those count.
    near(t.elevation(at(10.5, 10.5)), (110.0 + 100.0 + 110.0) / 3.0);
    assert_eq!(t.elevation(at(20.5, 20.5)), None, "inside a void");
}

#[test]
fn cache() {
    let dir = TempDir::new("cache");
    let calls = Arc::new(AtomicUsize::new(0));
    let new = |bytes| Terrain::new(&dir.0, Fake { bytes, calls: calls.clone() });
    let t = new(Some(hgt(|_, _| 584)));
    let p = at(100.0, 100.0);
    // Without a download the height is unknown, and nothing is fetched behind the caller's back.
    assert_eq!((t.elevation(p), t.is_cached(p), calls.load(Ordering::SeqCst)), (None, false, 0));
    assert_eq!(t.lookup(p).unwrap(), Some(584.0));
    assert_eq!(t.lookup(at(200.0, 7.0)).unwrap(), Some(584.0));
    assert_eq!((t.elevation(p), calls.load(Ordering::SeqCst)), (Some(584.0), 1));
    // A new instance reads the disk.
    let t = new(None);
    assert!(t.is_cached(p));
    assert_eq!((t.elevation(p), calls.load(Ordering::SeqCst)), (Some(584.0), 1));
    // A damaged file is replaced.
    std::fs::write(dir.0.join("S36E149.hgt"), b"short").unwrap();
    assert_eq!(new(Some(hgt(|_, _| 7))).lookup(p).unwrap(), Some(7.0));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    // Missing tiles are remembered.
    let sea = LatLon::new(10.5, -30.5);
    assert_eq!(new(None).lookup(sea).unwrap(), None);
    assert_eq!(new(None).lookup(sea).unwrap(), None);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    // Bad downloads are reported and not kept.
    let other = LatLon::new(50.5, 8.5);
    assert!(matches!(new(Some(vec![1, 2, 3])).lookup(other), Err(TerrainError::TileSize(3))));
    assert!(matches!(new(Some(b"PK\x03\x04nonsense".to_vec())).lookup(other), Err(TerrainError::Archive(_))));
    assert!(!new(None).is_cached(other));
    assert!(Terrain::new(&dir.0, Offline).lookup(other).is_err());
}

#[test]
fn zipped_tiles_and_prefetch() {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("S36E149.hgt", zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(&hgt(|_, _| 321)).unwrap();
    let bytes = zip.finish().unwrap().into_inner();
    let dir = TempDir::new("zip");
    let calls = Arc::new(AtomicUsize::new(0));
    let t = Terrain::new(&dir.0, Fake { bytes: Some(bytes), calls: calls.clone() });
    // From one tile through a second into a third.
    assert_eq!(t.prefetch(&[LatLon::new(-35.5, 148.9), LatLon::new(-35.5, 150.1)]).unwrap(), 3);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert!(dir.0.join("S36E149.hgt.zip").exists());
    assert_eq!(Terrain::new(&dir.0, Offline).elevation(at(1.0, 1.0)), Some(321.0));
}

/// Downloads about 11 MB. Heights were read from the same tiles by a separate Python script. Run with
/// `cargo test -- --ignored`.
#[test]
#[ignore = "needs the network"]
fn ardupilot_server() {
    for (resolution, expected) in [
        (Resolution::Srtm1, [587.0, 573.16, 1153.18, 661.3168]),
        (Resolution::Srtm3, [586.394289, 570.32, 1153.191712, 661.0]),
    ] {
        let dir = TempDir::new(&format!("{resolution:?}"));
        let t = Terrain::new(&dir.0, HttpSource::new(resolution));
        let places = [(-35.363262, 149.165237), (-35.2809, 149.1300), (-35.99999, 149.00001), (-35.5123, 149.7654)];
        for ((lat, lon), e) in places.into_iter().zip(expected) {
            let h = t.lookup(LatLon::new(lat, lon)).unwrap().unwrap();
            assert!((h - e).abs() < 1e-3, "{resolution:?} {lat}, {lon}: {h} is not {e}");
        }
        // Mid-Atlantic: no tile.
        assert_eq!(t.lookup(LatLon::new(30.5, -40.5)).unwrap(), None);
        assert!(t.is_cached(LatLon::new(30.5, -40.5)));
    }
}
