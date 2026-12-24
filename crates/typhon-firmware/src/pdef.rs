//! Parameter documentation (`apm.pdef.xml`): names, units, ranges, values, validation and search.

use crate::http::{Cached, Client, DownloadProgress, AUTOTEST_HOST};
use crate::manifest::{Vehicle, Version};
use crate::{CancelToken, Error, Result};
use memchr::memmem;
use quick_xml::events::{BytesStart, Event};
use quick_xml::XmlVersion;
use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

/// Ask the server again after this long. Documentation of a stable version practically never changes.
pub const DEFAULT_MAX_AGE: Duration = Duration::from_secs(24 * 3600);
const MAX_XML: u64 = 64 << 20;
const MAX_LISTING: u64 = 4 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UserLevel {
    Standard,
    Advanced,
}

/// Documentation of one parameter.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParamMeta {
    /// Name as used on the vehicle.
    pub name: String,
    pub display_name: String,
    pub description: String,
    /// Short unit, such as "m/s".
    pub units: Option<String>,
    /// Unit in words, such as "meters per second".
    pub units_text: Option<String>,
    /// Recommended lowest and highest value.
    pub range: Option<(f64, f64)>,
    pub increment: Option<f64>,
    /// Named values. Empty when any number is meaningful.
    pub values: Vec<(f64, String)>,
    /// Bit numbers and names. Empty when the parameter is not a bitmask.
    pub bitmask: Vec<(u8, String)>,
    pub reboot_required: bool,
    pub read_only: bool,
    /// Changes by itself and should not be saved or compared.
    pub volatile: bool,
    /// Holds a sensor calibration of this particular vehicle.
    pub calibration: bool,
    pub level: Option<UserLevel>,
    /// Section of the documentation, such as "ARSPD", or the vehicle name for its own parameters.
    pub group: String,
}

/// A doubt about a value. ArduPilot itself accepts any number, so these are warnings, not errors.
#[derive(Clone, Debug, PartialEq)]
pub enum ValueIssue {
    NotFinite,
    ReadOnly,
    OutOfRange {
        min: f64,
        max: f64,
    },
    /// Not one of the documented values.
    NotListed,
    /// Bits without a documented meaning are set.
    UnknownBits(Vec<u8>),
    /// A bitmask must be a whole number that fits 32 bits.
    NotABitmask,
}

impl fmt::Display for ValueIssue {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            ValueIssue::NotFinite => f.write_str("not a number"),
            ValueIssue::ReadOnly => f.write_str("this parameter is read-only"),
            ValueIssue::OutOfRange { min, max } => {
                write!(f, "outside the recommended range {min} to {max}")
            }
            ValueIssue::NotListed => f.write_str("not one of the documented values"),
            ValueIssue::UnknownBits(bits) => {
                let bits: Vec<_> = bits.iter().map(u8::to_string).collect();
                write!(f, "undocumented bits set: {}", bits.join(", "))
            }
            ValueIssue::NotABitmask => f.write_str("not a whole number, as a bitmask must be"),
        }
    }
}

/// Equal within the precision of the 32-bit floats that parameters travel as.
fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= a.abs().max(b.abs()) * 1e-6
}

impl ParamMeta {
    /// Check a value against the documentation. Empty means nothing to object to.
    pub fn validate(&self, value: f64) -> Vec<ValueIssue> {
        let mut issues = Vec::new();
        if self.read_only {
            issues.push(ValueIssue::ReadOnly);
        }
        if !value.is_finite() {
            issues.push(ValueIssue::NotFinite);
            return issues;
        }
        // A named value is fine even outside the range; -1 for "disabled" is common.
        if self.value_name(value).is_some() {
            return issues;
        }
        if !self.bitmask.is_empty() {
            match bits(value) {
                None => issues.push(ValueIssue::NotABitmask),
                Some(set) => {
                    let known = self.bitmask.iter().fold(0u32, |m, (b, _)| {
                        m | 1u32.checked_shl((*b).into()).unwrap_or(0)
                    });
                    let unknown: Vec<u8> =
                        (0..32u8).filter(|b| (set & !known) >> b & 1 == 1).collect();
                    if !unknown.is_empty() {
                        issues.push(ValueIssue::UnknownBits(unknown));
                    }
                }
            }
        } else if let Some((min, max)) = self.range {
            if (value < min && !close(value, min)) || (value > max && !close(value, max)) {
                issues.push(ValueIssue::OutOfRange { min, max });
            }
        } else if !self.values.is_empty() {
            issues.push(ValueIssue::NotListed);
        }
        issues
    }

    /// Name of a documented value.
    pub fn value_name(&self, value: f64) -> Option<&str> {
        self.values
            .iter()
            .find(|(v, _)| close(*v, value))
            .map(|(_, name)| name.as_str())
    }

    /// Names of the documented bits set in `value`.
    pub fn bit_names(&self, value: f64) -> Vec<&str> {
        let set = bits(value).unwrap_or(0);
        self.bitmask
            .iter()
            .filter(|(b, _)| *b < 32 && set >> b & 1 == 1)
            .map(|(_, n)| n.as_str())
            .collect()
    }
}

/// Bits of a bitmask value; negative numbers are two's complement.
fn bits(value: f64) -> Option<u32> {
    let whole =
        value.fract() == 0.0 && value >= f64::from(i32::MIN) && value <= f64::from(u32::MAX);
    whole.then_some(value as i64 as u32)
}

/// Lower-case text prepared for searching.
struct Indexed {
    name: String,
    display: String,
    description: String,
}

/// Documentation of all parameters of a vehicle.
pub struct ParamDb {
    params: Vec<ParamMeta>,
    by_name: HashMap<String, usize>,
    index: Vec<Indexed>,
}

impl fmt::Debug for ParamDb {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("ParamDb")
            .field("params", &self.params.len())
            .finish()
    }
}

/// Which documentation was used.
#[derive(Clone, Debug)]
pub struct Source {
    /// Stable version the text belongs to; `None` is the development version.
    pub version: Option<Version>,
    /// Whether that is the version asked for. If not, some parameters may be missing or different.
    pub exact: bool,
    pub cached: Cached,
}

/// Directory names under `Parameters/` and `Parameters/versioned/`.
fn directories(vehicle: Vehicle) -> (&'static str, Option<&'static str>) {
    match vehicle {
        Vehicle::Copter | Vehicle::Heli => ("ArduCopter", Some("Copter")),
        Vehicle::Plane => ("ArduPlane", Some("Plane")),
        Vehicle::Rover => ("Rover", Some("Rover")),
        Vehicle::Sub => ("ArduSub", Some("Sub")),
        Vehicle::Tracker => ("AntennaTracker", Some("Tracker")),
        Vehicle::Blimp => ("Blimp", None),
        Vehicle::Periph => ("AP_Periph", None),
    }
}

/// Address of the documentation for a stable version, or of the development version.
pub fn url(vehicle: Vehicle, version: Option<Version>) -> Option<String> {
    let (latest, versioned) = directories(vehicle);
    Some(match version {
        None => format!("https://{AUTOTEST_HOST}/Parameters/{latest}/apm.pdef.xml"),
        Some(v) => format!(
            "https://{AUTOTEST_HOST}/Parameters/versioned/{}/stable-{v}/apm.pdef.xml",
            versioned?
        ),
    })
}

/// The stable version whose documentation fits best: the same, else the nearest patch of the same minor
/// version. Other minor versions differ too much; the development version serves better then.
fn best_version(wanted: Version, available: &[Version]) -> Option<Version> {
    available
        .iter()
        .copied()
        .filter(|v| (v.major, v.minor) == (wanted.major, wanted.minor))
        .min_by_key(|v| (v.patch.abs_diff(wanted.patch), std::cmp::Reverse(v.patch)))
}

/// Versions named in a web server directory listing.
fn listed_versions(html: &str) -> Vec<Version> {
    html.split("href=\"stable-")
        .skip(1)
        .filter_map(|s| s.split(['/', '"']).next()?.parse().ok())
        .collect()
}

impl ParamDb {
    /// Documentation for `vehicle`, from the cache or the server.
    ///
    /// With a version, that stable version is preferred, then the nearest one with the same major and minor
    /// number, then the development version. [`Source`] says which it was and how old the copy is.
    pub fn fetch(
        client: &Client,
        vehicle: Vehicle,
        version: Option<Version>,
        max_age: Duration,
        progress: DownloadProgress,
        cancel: &CancelToken,
    ) -> Result<(Self, Source)> {
        if let (Some(wanted), Some(directory)) = (version, directories(vehicle).1) {
            match Self::fetch_url(client, url(vehicle, version), max_age, progress, cancel) {
                Ok((db, cached)) => {
                    return Ok((
                        db,
                        Source {
                            version,
                            exact: true,
                            cached,
                        },
                    ))
                }
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(_) => {}
            }
            let listing = format!("https://{AUTOTEST_HOST}/Parameters/versioned/{directory}/");
            let versions = client
                .fetch(&listing, max_age, MAX_LISTING, &mut |_, _| {}, cancel)
                .and_then(|c| Ok(std::fs::read(c.path)?))
                .map(|html| listed_versions(&String::from_utf8_lossy(&html)))
                .unwrap_or_default();
            if let Some(near) = best_version(wanted, &versions).filter(|v| *v != wanted) {
                match Self::fetch_url(client, url(vehicle, Some(near)), max_age, progress, cancel) {
                    Ok((db, cached)) => {
                        return Ok((
                            db,
                            Source {
                                version: Some(near),
                                exact: false,
                                cached,
                            },
                        ))
                    }
                    Err(Error::Cancelled) => return Err(Error::Cancelled),
                    Err(_) => {}
                }
            }
        }
        let (db, cached) = Self::fetch_url(client, url(vehicle, None), max_age, progress, cancel)?;
        Ok((
            db,
            Source {
                version: None,
                exact: version.is_none(),
                cached,
            },
        ))
    }

    fn fetch_url(
        client: &Client,
        url: Option<String>,
        max_age: Duration,
        progress: DownloadProgress,
        cancel: &CancelToken,
    ) -> Result<(Self, Cached)> {
        let url = url.ok_or_else(|| Error::NotFound("versioned parameter documentation".into()))?;
        let cached = client.fetch(&url, max_age, MAX_XML, progress, cancel)?;
        match Self::parse(&String::from_utf8_lossy(&std::fs::read(&cached.path)?)) {
            Ok(db) => Ok((db, cached)),
            Err(e) => {
                client.forget(&url);
                Err(e)
            }
        }
    }

    pub fn parse(xml: &str) -> Result<Self> {
        let params = parse(xml)?;
        if params.is_empty() {
            return Err(Error::parse(WHAT, "it lists no parameters"));
        }
        let mut db = Self {
            params: Vec::with_capacity(params.len()),
            by_name: HashMap::new(),
            index: Vec::new(),
        };
        for param in params {
            // The vehicle's own section comes first and wins over a library entry of the same name.
            if db.by_name.contains_key(&param.name) {
                continue;
            }
            db.by_name.insert(param.name.clone(), db.params.len());
            db.index.push(Indexed {
                name: param.name.to_lowercase(),
                display: param.display_name.to_lowercase(),
                description: param.description.to_lowercase(),
            });
            db.params.push(param);
        }
        Ok(db)
    }

    /// Look up by exact name, ignoring case.
    pub fn get(&self, name: &str) -> Option<&ParamMeta> {
        let i = self
            .by_name
            .get(name)
            .or_else(|| self.by_name.get(&name.to_ascii_uppercase()))?;
        self.params.get(*i)
    }

    pub fn all(&self) -> &[ParamMeta] {
        &self.params
    }

    pub fn len(&self) -> usize {
        self.params.len()
    }
    pub fn is_empty(&self) -> bool {
        self.params.is_empty()
    }

    /// Parameters matching the words of `query` in name, title or description, best first.
    ///
    /// Parameters matching every word come first. If there are none, those matching most words are returned.
    pub fn search(&self, query: &str, limit: usize) -> Vec<&ParamMeta> {
        let query = query.trim().to_lowercase();
        // "arspd use", "ARSPD_USE" and "arspd-use" all mean the same.
        let words: Vec<&str> = query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .take(8)
            .collect();
        if words.is_empty() {
            return Vec::new();
        }
        let joined = words.join("_");
        let finders: Vec<_> = words.iter().map(memmem::Finder::new).collect();
        let phrase = words.join(" ");
        let phrase = (words.len() > 1).then(|| memmem::Finder::new(&phrase));
        let mut hits: Vec<(usize, i32, usize)> = Vec::new();
        for (i, entry) in self.index.iter().enumerate() {
            let mut score = 0;
            let mut matched = 0;
            for (word, finder) in words.iter().zip(&finders) {
                let s = word_score(entry, word, finder);
                matched += usize::from(s > 0);
                score += s;
            }
            if matched == 0 {
                continue;
            }
            if entry.name == joined {
                score += 1000;
            } else if entry.name.starts_with(&joined) {
                score += 200;
            }
            if let Some(phrase) = &phrase {
                if phrase.find(entry.display.as_bytes()).is_some() {
                    score += 60;
                } else if phrase.find(entry.description.as_bytes()).is_some() {
                    score += 25;
                }
            }
            hits.push((matched, score, i));
        }
        let best = hits.iter().map(|h| h.0).max().unwrap_or(0);
        hits.retain(|h| h.0 == best);
        hits.sort_by_cached_key(|&(_, score, i)| {
            let name = &self.index[i].name;
            // On equal terms the first instance goes before numbered copies such as BATT2_, short before long.
            let digits = name.bytes().filter(u8::is_ascii_digit).count();
            (std::cmp::Reverse(score), digits, name.len(), i)
        });
        hits.into_iter()
            .take(limit)
            .filter_map(|h| self.params.get(h.2))
            .collect()
    }
}

/// How well one word matches, by the place it was found.
fn word_score(entry: &Indexed, word: &str, finder: &memmem::Finder) -> i32 {
    let mut score = 0;
    // Names abbreviate: "voltage" should find BATT_LOW_VOLT and "radius" WP_LOITER_RAD.
    if word.len() > 3
        && entry
            .name
            .split('_')
            .any(|part| part.len() >= 3 && word.starts_with(part))
    {
        score = 45;
    }
    if finder.find(entry.name.as_bytes()).is_some() {
        score = score.max(40);
        for part in entry.name.split('_') {
            if part == word {
                score = score.max(100);
            } else if part.starts_with(word) {
                // Longer beginnings are better evidence.
                score = score.max(55 + (25 * word.len() / part.len()) as i32);
            }
        }
    }
    score += match quality(&entry.display, finder, word.len()) {
        Some(Quality::Word) => 50,
        Some(Quality::Prefix) => 35,
        Some(Quality::Inside) => 8,
        None => 0,
    };
    score
        + match quality(&entry.description, finder, word.len()) {
            Some(Quality::Word) => 12,
            Some(Quality::Prefix) => 8,
            Some(Quality::Inside) => 2,
            None => 0,
        }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Quality {
    Inside,
    Prefix,
    Word,
}

fn quality(text: &str, finder: &memmem::Finder, len: usize) -> Option<Quality> {
    let bytes = text.as_bytes();
    let letter = |i: Option<usize>| {
        i.and_then(|i| bytes.get(i))
            .is_some_and(|b| b.is_ascii_alphanumeric())
    };
    finder
        .find_iter(bytes)
        .take(8)
        .map(
            |at| match (letter(at.checked_sub(1)), letter(Some(at + len))) {
                (true, _) => Quality::Inside,
                (false, true) => Quality::Prefix,
                (false, false) => Quality::Word,
            },
        )
        .max()
}

const WHAT: &str = "parameter documentation";

fn attribute(tag: &BytesStart, name: &str) -> Result<Option<String>> {
    let attribute = tag
        .try_get_attribute(name)
        .map_err(|e| Error::parse(WHAT, e))?;
    attribute
        .map(|a| {
            a.normalized_value(XmlVersion::Implicit1_0)
                .map(|v| v.trim().to_string())
        })
        .transpose()
        .map_err(|e| Error::parse(WHAT, e))
}

fn number(text: &str) -> Option<f64> {
    text.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

fn parse(xml: &str) -> Result<Vec<ParamMeta>> {
    /// Element whose text is being collected.
    enum Field {
        Named(String),
        Value(String),
        Bit(String),
    }
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut params = Vec::new();
    let mut group = String::new();
    let mut current: Option<ParamMeta> = None;
    let mut field: Option<Field> = None;
    let mut text = String::new();
    loop {
        let event = reader.read_event().map_err(|e| Error::parse(WHAT, e))?;
        let empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(tag) | Event::Empty(tag) => match tag.name().as_ref() {
                "parameters" => {
                    group = attribute(&tag, "name")?
                        .unwrap_or_default()
                        .trim_end_matches('_')
                        .to_string();
                }
                "param" => {
                    let name = attribute(&tag, "name")?.unwrap_or_default();
                    // The vehicle's own parameters are written as "ArduPlane:NAME".
                    let name = name.rsplit(':').next().unwrap_or_default().to_string();
                    let param = ParamMeta {
                        display_name: attribute(&tag, "humanName")?.unwrap_or_default(),
                        description: attribute(&tag, "documentation")?.unwrap_or_default(),
                        level: match attribute(&tag, "user")?.as_deref() {
                            Some("Standard") => Some(UserLevel::Standard),
                            Some("Advanced") => Some(UserLevel::Advanced),
                            _ => None,
                        },
                        calibration: attribute(&tag, "calibration")?.as_deref() == Some("1"),
                        group: group.clone(),
                        name,
                        ..Default::default()
                    };
                    if empty {
                        params.push(param);
                    } else {
                        current = Some(param);
                    }
                }
                name @ ("field" | "value" | "bit") if !empty => {
                    text.clear();
                    let key = attribute(&tag, if name == "field" { "name" } else { "code" })?
                        .unwrap_or_default();
                    field = Some(match name {
                        "field" => Field::Named(key),
                        "value" => Field::Value(key),
                        _ => Field::Bit(key),
                    });
                }
                _ => {}
            },
            Event::Text(t) if field.is_some() => text.push_str(&t.xml10_content()),
            Event::CData(t) if field.is_some() => text.push_str(&t.xml10_content()),
            Event::GeneralRef(r) if field.is_some() => match r.resolve_char_ref() {
                Ok(Some(c)) => text.push(c),
                _ => text.push_str(quick_xml::escape::resolve_xml_entity(&r).unwrap_or_default()),
            },
            Event::End(tag) => match tag.name().as_ref() {
                "param" => params.extend(current.take().filter(|p| !p.name.is_empty())),
                "field" | "value" | "bit" => {
                    let (Some(param), Some(field)) = (current.as_mut(), field.take()) else {
                        continue;
                    };
                    let text = text.trim();
                    match field {
                        Field::Value(code) => param
                            .values
                            .extend(number(&code).map(|v| (v, text.to_string()))),
                        Field::Bit(code) => {
                            param.bitmask.extend(
                                code.trim().parse().ok().map(|b: u8| (b, text.to_string())),
                            );
                        }
                        Field::Named(name) => set_field(param, &name, text),
                    }
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(params)
}

fn set_field(param: &mut ParamMeta, name: &str, text: &str) {
    let yes = || matches!(text.to_ascii_lowercase().as_str(), "true" | "1" | "yes");
    let some = || (!text.is_empty()).then(|| text.to_string());
    match name {
        "Range" => {
            let mut numbers = text.split([' ', ',']).filter(|s| !s.is_empty()).map(number);
            if let (Some(Some(a)), Some(Some(b)), None) =
                (numbers.next(), numbers.next(), numbers.next())
            {
                param.range = Some((a.min(b), a.max(b)));
            }
        }
        "Increment" => param.increment = number(text).filter(|v| *v > 0.0),
        "Units" => param.units = some(),
        "UnitText" => param.units_text = some(),
        "RebootRequired" => param.reboot_required = yes(),
        "ReadOnly" => param.read_only = yes(),
        "Volatile" => param.volatile = yes(),
        "Calibration" => param.calibration |= yes(),
        // Files from before 4.1 have the bits only in this form: "0:Roll,1:Pitch".
        "Bitmask" if param.bitmask.is_empty() => {
            param.bitmask = text
                .split(',')
                .filter_map(|item| item.split_once(':'))
                .filter_map(|(bit, name)| Some((bit.trim().parse().ok()?, name.trim().to_string())))
                .collect();
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> ParamDb {
        ParamDb::parse(include_str!("../tests/fixtures/pdef.xml")).unwrap()
    }

    #[test]
    fn reads_every_field() {
        let db = db();
        let p = db.get("arspd_type").unwrap();
        assert_eq!((p.name.as_str(), p.group.as_str()), ("ARSPD_TYPE", "ARSPD"));
        assert!(p.reboot_required && !p.read_only);
        assert_eq!(p.value_name(0.0), Some("None"));
        let p = db.get("AUTOTUNE_LEVEL").unwrap();
        assert_eq!(
            (p.range, p.increment, p.level),
            (Some((0.0, 10.0)), Some(1.0), Some(UserLevel::Standard))
        );
        assert_eq!(p.group, "ArduPlane");
        assert!(p.description.contains("'softer'"));
        let p = db.get("TEST_ALL").unwrap();
        assert!(p.read_only && p.volatile && p.calibration && !p.reboot_required);
        assert_eq!(p.range, Some((-0.1745, 0.1745)));
        assert_eq!(
            (p.units.as_deref(), p.units_text.as_deref()),
            (Some("m/s"), Some("meters per second"))
        );
        assert_eq!(
            p.values,
            [(-1.0, "A < B & C é".to_string()), (0.5, "Half".to_string())]
        );
        assert_eq!(p.display_name, "Quoted \"name\"");
        assert_eq!(
            db.get("OLD_MASK").unwrap().bitmask,
            [(0, "Roll".to_string()), (2, "Yaw".to_string())]
        );
        assert!(db.get("NOPE").is_none());
    }

    #[test]
    fn validates() {
        let db = db();
        let check = |name: &str, v: f64| db.get(name).unwrap().validate(v);
        assert!(check("AUTOTUNE_LEVEL", 10.0).is_empty());
        assert_eq!(
            check("AUTOTUNE_LEVEL", 11.0),
            [ValueIssue::OutOfRange {
                min: 0.0,
                max: 10.0
            }]
        );
        assert_eq!(check("AUTOTUNE_LEVEL", f64::NAN), [ValueIssue::NotFinite]);
        assert_eq!(check("ARSPD_TYPE", 999.0), [ValueIssue::NotListed]);
        // Limits survive the trip through 32-bit floats.
        assert_eq!(
            check("TEST_ALL", f64::from(0.1745f32)),
            [ValueIssue::ReadOnly]
        );
        assert_eq!(
            check("TEST_ALL", -1.0),
            [ValueIssue::ReadOnly],
            "a named value may be out of range"
        );
        assert!(check("GCS_PID_MASK", 63.0).is_empty());
        assert_eq!(
            check("GCS_PID_MASK", 65.0),
            [ValueIssue::UnknownBits(vec![6])]
        );
        assert_eq!(check("GCS_PID_MASK", 1.5), [ValueIssue::NotABitmask]);
        assert_eq!(check("GCS_PID_MASK", 1e20), [ValueIssue::NotABitmask]);
        assert_eq!(
            db.get("GCS_PID_MASK").unwrap().bit_names(3.0),
            ["Roll", "Pitch"]
        );
        assert_eq!(bits(-1.0), Some(u32::MAX));
    }

    #[test]
    fn searches() {
        let db = db();
        let find = |q: &str| {
            db.search(q, 10)
                .into_iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(find("arspd_type")[0], "ARSPD_TYPE");
        assert_eq!(find("arspd type")[0], "ARSPD_TYPE");
        assert_eq!(
            find("airspeed type")[0],
            "ARSPD_TYPE",
            "words from the title"
        );
        assert_eq!(
            find("softer tune")[0],
            "AUTOTUNE_LEVEL",
            "words from the description"
        );
        assert!(
            find("autotune zzz")[0].starts_with("AUTOTUNE_"),
            "partial match when nothing has every word"
        );
        assert!(find("zzzz").is_empty() && find(" _ ").is_empty() && find("").is_empty());
        assert_eq!(db.search("a", 2).len(), 2);
    }

    #[test]
    fn hostile_input() {
        for text in [
            "",
            "<a/>",
            "<paramfile><param",
            "<param name='X'></field>",
            "not xml",
        ] {
            assert!(ParamDb::parse(text).is_err(), "{text}");
        }
        let odd =
            "<p><param name='A'><field name='Range'>1</field><field name='Bitmask'>300:x,z</field>\
                   <value code='x'>v</value></param></p>";
        let db = ParamDb::parse(odd).unwrap();
        let a = db.get("A").unwrap();
        assert!(a.range.is_none() && a.bitmask.is_empty() && a.values.is_empty());
    }

    #[test]
    fn picks_versions() {
        let html = "<a href=\"stable-4.5.7/\">x</a><a href=\"stable-4.6.1/\"><a href=\"stable-4.6.3/\"><a href=\"stable-x/\">";
        let versions = listed_versions(html);
        assert_eq!(versions.len(), 3);
        let best = |a, b, c| best_version(Version::new(a, b, c), &versions);
        assert_eq!(best(4, 6, 3), Some(Version::new(4, 6, 3)));
        assert_eq!(best(4, 6, 2), Some(Version::new(4, 6, 3)));
        assert_eq!(best(4, 8, 0), None);
        assert_eq!(
            url(Vehicle::Heli, Some(Version::new(4, 6, 3))).unwrap(),
            "https://autotest.ardupilot.org/Parameters/versioned/Copter/stable-4.6.3/apm.pdef.xml"
        );
        assert!(url(Vehicle::Blimp, Some(Version::new(4, 6, 3))).is_none());
    }
}
