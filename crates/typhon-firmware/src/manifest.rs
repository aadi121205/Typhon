//! The list of published ArduPilot builds.
//!
//! The manifest holds over 100,000 entries in about 90 MB of JSON. It is parsed as a stream and kept with
//! shared strings, so that only a few megabytes stay in memory.

use crate::http::{Cached, Client, DownloadProgress, FIRMWARE_HOST};
use crate::{CancelToken, Error, Result};
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::io::{BufReader, Read};
use std::str::FromStr;
use std::time::Duration;

/// Ask the server again after this long.
pub const DEFAULT_MAX_AGE: Duration = Duration::from_secs(6 * 3600);
const MAX_COMPRESSED: u64 = 64 << 20;
const MAX_JSON: u64 = 1 << 30;
const MAX_ENTRIES: usize = 2_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Vehicle {
    Copter,
    Heli,
    Plane,
    Rover,
    Sub,
    Tracker,
    Blimp,
    Periph,
}

impl Vehicle {
    pub const ALL: [Vehicle; 8] = [
        Vehicle::Copter,
        Vehicle::Heli,
        Vehicle::Plane,
        Vehicle::Rover,
        Vehicle::Sub,
        Vehicle::Tracker,
        Vehicle::Blimp,
        Vehicle::Periph,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Vehicle::Copter => "Copter",
            Vehicle::Heli => "Heli",
            Vehicle::Plane => "Plane",
            Vehicle::Rover => "Rover",
            Vehicle::Sub => "Sub",
            Vehicle::Tracker => "Tracker",
            Vehicle::Blimp => "Blimp",
            Vehicle::Periph => "Periph",
        }
    }
    /// Helicopter builds are listed as Copter with a different MAVLink type.
    fn from_manifest(vehicle: &str, mav_type: &str) -> Option<Self> {
        Some(match vehicle {
            "Copter" if mav_type == "HELICOPTER" => Vehicle::Heli,
            other => other.parse().ok()?,
        })
    }
}

impl fmt::Display for Vehicle {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.pad(self.name())
    }
}

impl FromStr for Vehicle {
    type Err = Error;
    /// Accepts the names used by the manifest, the parameter documentation and the command line.
    fn from_str(s: &str) -> Result<Self> {
        let lower = s.to_ascii_lowercase();
        Ok(match lower.strip_prefix("ardu").unwrap_or(&lower) {
            "copter" => Vehicle::Copter,
            "heli" | "helicopter" => Vehicle::Heli,
            "plane" => Vehicle::Plane,
            "rover" | "apmrover2" | "boat" => Vehicle::Rover,
            "sub" => Vehicle::Sub,
            "tracker" | "antennatracker" => Vehicle::Tracker,
            "blimp" => Vehicle::Blimp,
            "periph" | "ap_periph" => Vehicle::Periph,
            _ => return Err(Error::NotFound(format!("vehicle type {s:?}"))),
        })
    }
}

/// Which stream a build belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Release {
    /// The current stable release.
    Official,
    Beta,
    /// Built from the development branch.
    Dev,
    /// An entry for one particular stable version, including old ones.
    Stable,
}

impl fmt::Display for Release {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.pad(match self {
            Release::Official => "OFFICIAL",
            Release::Beta => "BETA",
            Release::Dev => "DEV",
            Release::Stable => "STABLE",
        })
    }
}

impl FromStr for Release {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        Ok(match s.to_ascii_uppercase().as_str() {
            "OFFICIAL" => Release::Official,
            "BETA" => Release::Beta,
            "DEV" | "LATEST" | "MASTER" => Release::Dev,
            s if s == "STABLE" || s.starts_with("STABLE-") => Release::Stable,
            _ => return Err(Error::NotFound(format!("release type {s:?}"))),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Format {
    /// Uploaded over the serial bootloader.
    Apj,
    /// Older name for the same kind of file.
    Px4,
    /// Intel hex, usually with the bootloader included, for DFU or a debug probe.
    Hex,
    Elf,
    /// For updating from an SD card.
    Abin,
    Bin,
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.pad(match self {
            Format::Apj => "apj",
            Format::Px4 => "px4",
            Format::Hex => "hex",
            Format::Elf => "elf",
            Format::Abin => "abin",
            Format::Bin => "bin",
        })
    }
}

impl FromStr for Format {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        Ok(match s.to_ascii_lowercase().as_str() {
            "apj" => Format::Apj,
            "px4" => Format::Px4,
            "hex" => Format::Hex,
            "elf" => Format::Elf,
            "abin" => Format::Abin,
            "bin" => Format::Bin,
            _ => return Err(Error::NotFound(format!("file format {s:?}"))),
        })
    }
}

/// `major.minor.patch`. Suffixes such as `-beta1` are ignored when parsing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Version {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
}

impl Version {
    pub const fn new(major: u16, minor: u16, patch: u16) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.pad(&format!("{}.{}.{}", self.major, self.minor, self.patch))
    }
}

impl FromStr for Version {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        let bad = || Error::parse("version", format!("{s:?} is not like 4.6.3"));
        let core = s.trim().trim_start_matches(['V', 'v']);
        let core = core.split(['-', ' ']).next().unwrap_or_default();
        let mut parts = core.split('.').map(|p| p.parse::<u16>().map_err(|_| bad()));
        let v = Version {
            major: parts.next().ok_or_else(bad)??,
            minor: parts.next().ok_or_else(bad)??,
            patch: parts.next().unwrap_or(Ok(0))?,
        };
        if parts.next().is_some() {
            return Err(bad());
        }
        Ok(v)
    }
}

/// USB vendor and product id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct UsbId {
    pub vid: u16,
    pub pid: u16,
}

impl fmt::Display for UsbId {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:04x}:{:04x}", self.vid, self.pid)
    }
}

impl FromStr for UsbId {
    type Err = Error;
    /// Accepts `0x1209/0x5741` and `1209:5741`.
    fn from_str(s: &str) -> Result<Self> {
        let hex = |p: &str| {
            let p = p.trim();
            u16::from_str_radix(
                p.strip_prefix("0x").or(p.strip_prefix("0X")).unwrap_or(p),
                16,
            )
            .ok()
        };
        s.split_once(['/', ':'])
            .and_then(|(v, p)| {
                Some(UsbId {
                    vid: hex(v)?,
                    pid: hex(p)?,
                })
            })
            .ok_or_else(|| Error::parse("USB id", format!("{s:?} is not like 1209:5741")))
    }
}

/// One downloadable build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Firmware {
    pub vehicle: Vehicle,
    /// Build target, such as "CubeOrange".
    pub platform: String,
    pub release: Release,
    pub version: Version,
    /// Version as published, such as "V4.7.4-beta1".
    pub version_str: String,
    pub format: Format,
    pub url: String,
    pub git_sha: String,
    /// The fields below are published for uploadable formats only.
    pub board_id: Option<u32>,
    pub image_size: Option<u64>,
    pub usb_ids: Vec<UsbId>,
    pub bootloaders: Vec<String>,
    pub brand_name: Option<String>,
    pub manufacturer: Option<String>,
}

/// A board for which firmware exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Board {
    pub platform: String,
    pub board_id: Option<u32>,
    pub brand_name: Option<String>,
    pub manufacturer: Option<String>,
}

/// What to look for. Fields left at `None` match everything.
#[derive(Clone, Debug, Default)]
pub struct Query {
    pub vehicle: Option<Vehicle>,
    /// Exact platform name, ignoring case.
    pub platform: Option<String>,
    /// Part of the platform, brand or manufacturer name, ignoring case.
    pub text: Option<String>,
    pub release: Option<Release>,
    pub version: Option<Version>,
    pub format: Option<Format>,
    pub usb: Option<UsbId>,
    /// Product string of the bootloader, such as "CubeOrange-BL".
    pub bootloader: Option<String>,
    pub board_id: Option<u32>,
}

/// Index into the string table. 0 is the empty string and also stands for "absent".
type Sym = u32;

struct Entry {
    url_dir: Sym,
    url_file: Sym,
    platform: Sym,
    version_str: Sym,
    git_sha: Sym,
    brand: Sym,
    manufacturer: Sym,
    usb: Sym,
    bootloaders: Sym,
    board_id: Option<u32>,
    image_size: Option<u32>,
    version: Version,
    vehicle: Vehicle,
    release: Release,
    format: Format,
}

/// Parsed manifest.
pub struct Manifest {
    strings: Vec<Box<str>>,
    entries: Vec<Entry>,
    /// Entries that could not be understood, for example a new vehicle type.
    pub skipped: usize,
}

impl fmt::Debug for Manifest {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Manifest")
            .field("entries", &self.entries.len())
            .field("skipped", &self.skipped)
            .finish()
    }
}

#[derive(Default)]
struct Builder {
    symbols: HashMap<Box<str>, Sym>,
    entries: Vec<Entry>,
    skipped: usize,
}

#[derive(Deserialize)]
struct Raw {
    #[serde(default)]
    vehicletype: String,
    #[serde(default)]
    platform: String,
    #[serde(default, rename = "git-sha")]
    git_sha: String,
    #[serde(default)]
    url: String,
    #[serde(default, rename = "mav-type")]
    mav_type: String,
    #[serde(default, rename = "mav-firmware-version-type")]
    release: String,
    #[serde(default, rename = "mav-firmware-version-str")]
    version_str: String,
    #[serde(default, rename = "mav-firmware-version")]
    version: String,
    #[serde(default)]
    format: String,
    board_id: Option<u32>,
    image_size: Option<u32>,
    #[serde(default, rename = "USBID")]
    usb: Vec<String>,
    #[serde(default)]
    bootloader_str: Vec<String>,
    brand_name: Option<String>,
    manufacturer: Option<String>,
}

impl Builder {
    fn intern(&mut self, s: &str) -> Sym {
        if s.is_empty() {
            return 0;
        }
        if let Some(&sym) = self.symbols.get(s) {
            return sym;
        }
        let sym = self.symbols.len() as Sym + 1;
        self.symbols.insert(s.into(), sym);
        sym
    }

    fn add(&mut self, raw: Raw) {
        let entry = (|| {
            let vehicle = Vehicle::from_manifest(&raw.vehicletype, &raw.mav_type)?;
            let (dir, file) = raw.url.rsplit_once('/')?;
            Some(Entry {
                vehicle,
                release: raw.release.parse().ok()?,
                format: raw.format.parse().ok()?,
                version: raw.version.parse().ok()?,
                url_dir: self.intern(dir),
                url_file: self.intern(file),
                platform: self.intern(&raw.platform),
                version_str: self.intern(&raw.version_str),
                git_sha: self.intern(&raw.git_sha),
                brand: self.intern(raw.brand_name.as_deref().unwrap_or_default()),
                manufacturer: self.intern(raw.manufacturer.as_deref().unwrap_or_default()),
                usb: self.intern(&raw.usb.join("\n")),
                bootloaders: self.intern(&raw.bootloader_str.join("\n")),
                board_id: raw.board_id,
                image_size: raw.image_size,
            })
        })();
        match entry {
            Some(entry) => self.entries.push(entry),
            None => self.skipped += 1,
        }
    }
}

impl<'de> DeserializeSeed<'de> for &mut Builder {
    type Value = ();
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for &mut Builder {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a firmware manifest")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
        let mut found = false;
        while let Some(key) = map.next_key::<String>()? {
            if key == "firmware" {
                map.next_value_seed(List(self))?;
                found = true;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        if found {
            Ok(())
        } else {
            Err(serde::de::Error::missing_field("firmware"))
        }
    }
}

struct List<'a>(&'a mut Builder);

impl<'de> DeserializeSeed<'de> for List<'_> {
    type Value = ();
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for List<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list of firmware builds")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<(), A::Error> {
        while let Some(raw) = seq.next_element::<Raw>()? {
            self.0.add(raw);
            if self.0.entries.len() > MAX_ENTRIES {
                return Err(serde::de::Error::custom("too many entries"));
            }
        }
        Ok(())
    }
}

impl Manifest {
    pub fn url() -> String {
        format!("https://{FIRMWARE_HOST}/manifest.json.gz")
    }

    /// Get the manifest, from the cache when it is younger than `max_age` or the server is unreachable.
    /// The returned [`Cached`] says how old the data is.
    pub fn fetch(
        client: &Client,
        max_age: Duration,
        progress: DownloadProgress,
        cancel: &CancelToken,
    ) -> Result<(Self, Cached)> {
        let url = Self::url();
        let cached = client.fetch(&url, max_age, MAX_COMPRESSED, progress, cancel)?;
        match Self::from_gz(std::fs::File::open(&cached.path)?) {
            Ok(manifest) => Ok((manifest, cached)),
            Err(e) => {
                client.forget(&url);
                Err(e)
            }
        }
    }

    pub fn from_gz(reader: impl Read) -> Result<Self> {
        Self::from_json(flate2::read::GzDecoder::new(BufReader::new(reader)))
    }

    pub fn from_json(reader: impl Read) -> Result<Self> {
        let mut builder = Builder::default();
        let mut de = serde_json::Deserializer::from_reader(BufReader::with_capacity(
            64 * 1024,
            reader.take(MAX_JSON),
        ));
        (&mut builder)
            .deserialize(&mut de)
            .and_then(|()| de.end())
            .map_err(|e| Error::parse("firmware manifest", e))?;
        let mut strings = vec![Box::<str>::default(); builder.symbols.len() + 1];
        for (s, sym) in builder.symbols {
            strings[sym as usize] = s;
        }
        builder.entries.shrink_to_fit();
        Ok(Self {
            strings,
            entries: builder.entries,
            skipped: builder.skipped,
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn str(&self, sym: Sym) -> &str {
        self.strings.get(sym as usize).map_or("", |s| s)
    }

    fn opt(&self, sym: Sym) -> Option<String> {
        (sym != 0).then(|| self.str(sym).to_string())
    }

    fn matching<'a>(&'a self, q: &'a Query) -> impl Iterator<Item = &'a Entry> + 'a {
        let text = q.text.as_ref().map(|t| t.to_lowercase());
        // Text tests run once per distinct string, not once per entry.
        let mut platform_ok: HashMap<Sym, bool> = HashMap::new();
        let mut text_ok: HashMap<(Sym, Sym, Sym), bool> = HashMap::new();
        self.entries.iter().filter(move |e| {
            q.vehicle.is_none_or(|v| v == e.vehicle)
                && q.release.is_none_or(|r| r == e.release)
                && q.format.is_none_or(|f| f == e.format)
                && q.version.is_none_or(|v| v == e.version)
                && q.board_id.is_none_or(|b| Some(b) == e.board_id)
                && q.platform.as_ref().is_none_or(|p| {
                    *platform_ok
                        .entry(e.platform)
                        .or_insert_with(|| self.str(e.platform).eq_ignore_ascii_case(p))
                })
                && q.bootloader
                    .as_ref()
                    .is_none_or(|b| self.str(e.bootloaders).lines().any(|l| l == b))
                && q.usb.is_none_or(|u| {
                    self.str(e.usb)
                        .lines()
                        .any(|l| l.parse::<UsbId>().is_ok_and(|x| x == u))
                })
                && text.as_ref().is_none_or(|t| {
                    let key = (e.platform, e.brand, e.manufacturer);
                    *text_ok.entry(key).or_insert_with(|| {
                        [key.0, key.1, key.2]
                            .iter()
                            .any(|&s| self.str(s).to_lowercase().contains(t))
                    })
                })
        })
    }

    /// Matching builds, newest version first, then by platform.
    pub fn query(&self, q: &Query) -> Vec<Firmware> {
        let mut found: Vec<&Entry> = self.matching(q).collect();
        found.sort_by(|a, b| {
            b.version
                .cmp(&a.version)
                .then(a.release.cmp(&b.release))
                .then_with(|| self.str(a.platform).cmp(self.str(b.platform)))
                .then(a.vehicle.cmp(&b.vehicle))
                .then(a.format.cmp(&b.format))
        });
        found.into_iter().map(|e| self.firmware(e)).collect()
    }

    /// Boards with at least one matching build, by name.
    pub fn boards(&self, q: &Query) -> Vec<Board> {
        let mut boards: BTreeMap<&str, Board> = BTreeMap::new();
        for e in self.matching(q) {
            let board = boards
                .entry(self.str(e.platform))
                .or_insert_with_key(|name| Board {
                    platform: name.to_string(),
                    board_id: None,
                    brand_name: None,
                    manufacturer: None,
                });
            // Only some entries of a board carry these.
            board.board_id = board.board_id.or(e.board_id);
            if board.brand_name.is_none() {
                board.brand_name = self.opt(e.brand);
            }
            if board.manufacturer.is_none() {
                board.manufacturer = self.opt(e.manufacturer);
            }
        }
        boards.into_values().collect()
    }

    /// Versions with at least one matching build, newest first.
    pub fn versions(&self, q: &Query) -> Vec<Version> {
        let mut v: Vec<Version> = self.matching(q).map(|e| e.version).collect();
        v.sort_unstable_by(|a, b| b.cmp(a));
        v.dedup();
        v
    }

    fn firmware(&self, e: &Entry) -> Firmware {
        Firmware {
            vehicle: e.vehicle,
            platform: self.str(e.platform).to_string(),
            release: e.release,
            version: e.version,
            version_str: self.str(e.version_str).to_string(),
            format: e.format,
            url: format!("{}/{}", self.str(e.url_dir), self.str(e.url_file)),
            git_sha: self.str(e.git_sha).to_string(),
            board_id: e.board_id,
            image_size: e.image_size.map(u64::from),
            usb_ids: self
                .str(e.usb)
                .lines()
                .filter_map(|l| l.parse().ok())
                .collect(),
            bootloaders: self
                .str(e.bootloaders)
                .lines()
                .map(str::to_string)
                .collect(),
            brand_name: self.opt(e.brand),
            manufacturer: self.opt(e.manufacturer),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Manifest {
        Manifest::from_json(&include_bytes!("../tests/fixtures/manifest.json")[..]).unwrap()
    }

    #[test]
    fn queries() {
        let m = fixture();
        assert_eq!(
            m.skipped, 1,
            "the fixture has one entry of an unknown vehicle type"
        );
        let q = Query {
            vehicle: Some(Vehicle::Copter),
            platform: Some("cubeorange".into()),
            format: Some(Format::Apj),
            ..Default::default()
        };
        let all = m.query(&q);
        assert!(all.len() >= 3);
        assert!(all.windows(2).all(|w| w[0].version >= w[1].version));
        let official = m.query(&Query {
            release: Some(Release::Official),
            ..q.clone()
        });
        let [fw] = official.as_slice() else {
            panic!("{official:?}")
        };
        assert_eq!(
            fw.url,
            "https://firmware.ardupilot.org/Copter/stable/CubeOrange/arducopter.apj"
        );
        assert_eq!(
            (fw.board_id, fw.usb_ids.as_slice()),
            (
                Some(140),
                &[UsbId {
                    vid: 0x2dae,
                    pid: 0x1016
                }][..]
            )
        );
        assert!(fw.image_size.is_some() && fw.git_sha.len() == 40);

        let heli = m.query(&Query {
            vehicle: Some(Vehicle::Heli),
            ..Default::default()
        });
        assert!(!heli.is_empty() && heli.iter().all(|f| f.url.contains("heli")));
    }

    #[test]
    fn finds_boards_by_usb_and_bootloader() {
        let m = fixture();
        let by = |q: Query| {
            m.boards(&q)
                .into_iter()
                .map(|b| b.platform)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            by(Query {
                usb: Some("2DAE:1016".parse().unwrap()),
                ..Default::default()
            }),
            ["CubeOrange"]
        );
        assert_eq!(
            by(Query {
                bootloader: Some("SPEDIXF405-BL".into()),
                ..Default::default()
            }),
            ["SPEDIXF405"]
        );
        assert_eq!(
            by(Query {
                text: Some("cubeor".into()),
                ..Default::default()
            }),
            ["CubeOrange"]
        );
        assert!(by(Query {
            board_id: Some(1),
            ..Default::default()
        })
        .is_empty());
    }

    #[test]
    fn versions_and_ids() {
        assert_eq!(
            "V4.7.4-beta1".parse::<Version>().unwrap(),
            Version::new(4, 7, 4)
        );
        assert_eq!("4.6".parse::<Version>().unwrap(), Version::new(4, 6, 0));
        for bad in ["", "4", "a.b", "1.2.3.4", "99999.1"] {
            assert!(bad.parse::<Version>().is_err(), "{bad}");
        }
        assert_eq!(
            "0x26AC/0x0011".parse::<UsbId>().unwrap().to_string(),
            "26ac:0011"
        );
        assert!("0x26AC".parse::<UsbId>().is_err());
        assert_eq!("ArduPlane".parse::<Vehicle>().unwrap(), Vehicle::Plane);
    }

    #[test]
    fn hostile_input() {
        for text in [
            "",
            "{}",
            "[]",
            "{\"firmware\":3}",
            "{\"firmware\":[{\"board_id\":1}",
            "{\"firmware\":[]} x",
        ] {
            assert!(Manifest::from_json(text.as_bytes()).is_err(), "{text}");
        }
        let m = Manifest::from_json(&b"{\"firmware\":[{}]}"[..]).unwrap();
        assert!(m.is_empty() && m.skipped == 1);
        assert!(Manifest::from_gz(&b"not gzip"[..]).is_err());
    }
}
