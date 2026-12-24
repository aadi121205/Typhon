//! Memory LRU, disk cache and image header checks. No GTK.

use std::collections::HashMap;
use std::fs;
use std::hash::Hash;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

/// A least-recently-used map with a byte limit.
#[derive(Debug)]
pub struct Lru<K, V> {
    map: HashMap<K, Entry<V>>,
    clock: u64,
    bytes: usize,
    limit: usize,
}

#[derive(Debug)]
struct Entry<V> {
    value: V,
    size: usize,
    used: u64,
}

impl<K: Eq + Hash + Clone, V> Lru<K, V> {
    pub fn new(limit: usize) -> Self {
        Self { map: HashMap::new(), clock: 1, bytes: 0, limit }
    }

    /// Starts a new use period. Entries used since the last call are never evicted.
    pub fn tick(&mut self) {
        self.clock += 1;
    }

    /// Looks an entry up and marks it as used.
    pub fn get(&mut self, key: &K) -> Option<&V> {
        let clock = self.clock;
        self.map.get_mut(key).map(|e| {
            e.used = clock;
            &e.value
        })
    }

    pub fn peek_mut(&mut self, key: &K) -> Option<&mut V> {
        self.map.get_mut(key).map(|e| &mut e.value)
    }

    pub fn contains(&self, key: &K) -> bool {
        self.map.contains_key(key)
    }

    pub fn insert(&mut self, key: K, value: V, size: usize) {
        if let Some(old) = self.map.insert(key, Entry { value, size, used: self.clock }) {
            self.bytes -= old.size;
        }
        self.bytes += size;
        self.evict();
    }

    pub fn set_limit(&mut self, bytes: usize) {
        self.limit = bytes;
        self.evict();
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.bytes = 0;
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    fn evict(&mut self) {
        if self.bytes <= self.limit {
            return;
        }
        let mut old: Vec<(u64, K)> =
            self.map.iter().filter(|(_, e)| e.used < self.clock).map(|(k, e)| (e.used, k.clone())).collect();
        old.sort_by_key(|(used, _)| *used);
        // Go a little below the limit, so that the sort does not run for every insertion.
        let goal = self.limit - self.limit / 16;
        for (_, k) in old {
            if self.bytes <= goal {
                break;
            }
            if let Some(e) = self.map.remove(&k) {
                self.bytes -= e.size;
            }
        }
    }
}

/// What the disk cache knows about a tile.
#[derive(Debug, PartialEq, Eq)]
pub enum DiskEntry {
    Absent,
    /// The server said recently that this tile does not exist.
    KnownMissing,
    Data { bytes: Vec<u8>, fresh: bool },
}

pub const MAX_TILE_BYTES: u64 = 8 * 1024 * 1024;
const MISSING_AGE: Duration = Duration::from_secs(86_400);

/// Reads a cached tile. An empty file marks a tile that the server does not have.
pub fn read_tile(path: &Path, max_age: Duration) -> DiskEntry {
    let Ok(meta) = fs::metadata(path) else { return DiskEntry::Absent };
    if !meta.is_file() || meta.len() > MAX_TILE_BYTES {
        return DiskEntry::Absent;
    }
    // A modification time in the future (clock change) counts as new.
    let age = meta.modified().ok().and_then(|m| SystemTime::now().duration_since(m).ok()).unwrap_or_default();
    if meta.len() == 0 {
        return if age < MISSING_AGE { DiskEntry::KnownMissing } else { DiskEntry::Absent };
    }
    match fs::read(path) {
        Ok(bytes) => DiskEntry::Data { bytes, fresh: age < max_age },
        Err(_) => DiskEntry::Absent,
    }
}

/// Writes atomically: readers see the old file or the complete new one.
pub fn write_tile(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".tmp-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed)));
    let result = fs::write(&tmp, bytes).and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Marks a cached tile as confirmed by the server just now.
pub fn touch(path: &Path) -> io::Result<()> {
    fs::File::options().append(true).open(path)?.set_modified(SystemTime::now())
}

/// Deletes the oldest files under `root` until at most `max_bytes` remain. Returns the bytes left.
pub fn prune(root: &Path, max_bytes: u64) -> io::Result<u64> {
    let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    let mut dirs = vec![root.to_owned()];
    while let Some(d) = dirs.pop() {
        let Ok(entries) = fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            // `file_type` does not follow symbolic links, so the walk stays inside of the cache.
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() {
                dirs.push(e.path());
            } else if t.is_file() {
                if let Ok(m) = e.metadata() {
                    files.push((m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len(), e.path()));
                }
            }
        }
    }
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    if total > max_bytes {
        files.sort_by_key(|f| f.0);
        for (_, len, path) in files {
            if total <= max_bytes {
                break;
            }
            if fs::remove_file(path).is_ok() {
                total -= len;
            }
        }
    }
    Ok(total)
}

/// `$XDG_CACHE_HOME/typhon/tiles` or `~/.cache/typhon/tiles`.
pub fn default_cache_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("typhon").join("tiles")
}

/// Pixel size from a PNG, JPEG or WebP header; `None` for anything else. Checked before decoding, so that a hostile
/// file cannot make the decoder allocate a huge image.
pub fn image_size(b: &[u8]) -> Option<(u32, u32)> {
    let be16 = |i: usize| Some(u32::from(u16::from_be_bytes(b.get(i..i + 2)?.try_into().ok()?)));
    let be32 = |i: usize| Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?));
    let le24 = |i: usize| b.get(i..i + 3).map(|s| u32::from(s[0]) | u32::from(s[1]) << 8 | u32::from(s[2]) << 16);
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some((be32(16)?, be32(20)?));
    }
    if b.starts_with(&[0xff, 0xd8]) {
        let mut i = 2;
        loop {
            if *b.get(i)? != 0xff {
                return None;
            }
            match *b.get(i + 1)? {
                0xff => i += 1,
                0x01 | 0xd0..=0xd7 => i += 2,
                0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => return Some((be16(i + 7)?, be16(i + 5)?)),
                0xd9 | 0xda => return None,
                _ => i += 2 + (be16(i + 2)? as usize).max(2),
            }
        }
    }
    if b.starts_with(b"RIFF") && b.get(8..12)? == b"WEBP" {
        return match b.get(12..16)? {
            b"VP8X" => Some((le24(24)? + 1, le24(27)? + 1)),
            b"VP8 " => Some((le24(26)? & 0x3fff, (le24(27)? >> 8) & 0x3fff)),
            b"VP8L" => {
                let v = u32::from_le_bytes(b.get(21..25)?.try_into().ok()?);
                Some(((v & 0x3fff) + 1, ((v >> 14) & 0x3fff) + 1))
            }
            _ => None,
        };
    }
    None
}

/// Whether the bytes look like an image of a plausible tile size.
pub fn is_plausible_tile(b: &[u8]) -> bool {
    image_size(b).is_some_and(|(w, h)| (1..=4096).contains(&w) && (1..=4096).contains(&h))
}

/// Formats a time for `If-Modified-Since`.
pub fn http_date(t: SystemTime) -> String {
    let secs = t.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs();
    let (days, sod) = (secs / 86_400, secs % 86_400);
    // Civil date from days since 1970 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + u64::from(m <= 2);
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!(
        "{}, {d:02} {} {y} {:02}:{:02}:{:02} GMT",
        DAYS[(days % 7) as usize],
        MONTHS[(m - 1) as usize],
        sod / 3600,
        sod / 60 % 60,
        sod % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!("typhon-map-test-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn lru_evicts_oldest_but_not_current() {
        let mut l = Lru::new(100);
        for i in 0..10 {
            l.insert(i, i, 10);
            l.tick();
        }
        l.get(&0);
        l.insert(10, 10, 10);
        assert!(l.contains(&0) && !l.contains(&1) && l.bytes() <= 100);
        // Everything in use in this period: over the limit rather than flickering.
        l.tick();
        for i in 20..40 {
            l.insert(i, i, 10);
        }
        assert_eq!((l.len(), l.bytes()), (20, 200));
        l.insert(20, 0, 5);
        assert_eq!(l.bytes(), 195);
    }

    #[test]
    fn disk_round_trip_age_and_negative() {
        let d = TempDir::new("disk");
        let p = d.0.join("osm/3/5/2");
        let hour = Duration::from_secs(3600);
        assert_eq!(read_tile(&p, hour), DiskEntry::Absent);
        write_tile(&p, b"abc").unwrap();
        assert_eq!(read_tile(&p, hour), DiskEntry::Data { bytes: b"abc".to_vec(), fresh: true });
        fs::File::options().append(true).open(&p).unwrap().set_modified(SystemTime::now() - 2 * hour).unwrap();
        assert_eq!(read_tile(&p, hour), DiskEntry::Data { bytes: b"abc".to_vec(), fresh: false });
        touch(&p).unwrap();
        assert!(matches!(read_tile(&p, hour), DiskEntry::Data { fresh: true, .. }));
        write_tile(&p, b"").unwrap();
        assert_eq!(read_tile(&p, hour), DiskEntry::KnownMissing);
    }

    #[test]
    fn prune_removes_oldest() {
        let d = TempDir::new("prune");
        for i in 0..5u64 {
            let p = d.0.join(format!("s/1/0/{i}"));
            write_tile(&p, &[0; 100]).unwrap();
            let t = SystemTime::now() - Duration::from_secs(1000 - i);
            fs::File::options().append(true).open(&p).unwrap().set_modified(t).unwrap();
        }
        assert_eq!(prune(&d.0, 250).unwrap(), 200);
        assert!(!d.0.join("s/1/0/0").exists() && d.0.join("s/1/0/4").exists());
    }

    #[test]
    fn image_headers() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend([0, 0, 1, 0, 0, 0, 2, 0]);
        assert_eq!(image_size(&png), Some((256, 512)));
        let jpg = [0xff, 0xd8, 0xff, 0xe0, 0, 4, 1, 2, 0xff, 0xc0, 0, 17, 8, 1, 0, 2, 0, 3];
        assert_eq!(image_size(&jpg), Some((512, 256)));
        // Truncated or hostile input must not panic.
        for data in [&png[..], &jpg[..], b"RIFF\0\0\0\0WEBPVP8 ", b"<html>"] {
            for n in 0..data.len() {
                let _ = image_size(&data[..n]);
            }
        }
        png[16] = 0xff;
        assert!(!is_plausible_tile(&png) && !is_plausible_tile(b"<html>"));
    }

    #[test]
    fn dates() {
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(784_111_777);
        assert_eq!(http_date(t), "Sun, 06 Nov 1994 08:49:37 GMT");
        let leap = SystemTime::UNIX_EPOCH + Duration::from_secs(1_709_164_800);
        assert_eq!(http_date(leap), "Thu, 29 Feb 2024 00:00:00 GMT");
    }
}
