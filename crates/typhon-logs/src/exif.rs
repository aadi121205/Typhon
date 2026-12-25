//! Just enough JPEG and EXIF to read when a photo was taken and to add GPS tags to a copy of it.
//!
//! Nothing that is already in the file moves: the new GPS block is appended to the EXIF data and only pointers are
//! changed, so maker notes and other data with absolute offsets stay valid. All input is hostile.

/// Longest EXIF block a JPEG segment can hold, without the `Exif\0\0` header.
const MAX_TIFF: usize = 65535 - 2 - 6;
const MAX_ENTRIES: usize = 1000;

const TAG_EXIF_IFD: u16 = 0x8769;
const TAG_GPS_IFD: u16 = 0x8825;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position {
    pub lat: f64,
    pub lon: f64,
    /// Metres above mean sea level.
    pub alt: Option<f64>,
    /// Direction the top of the picture or the vehicle's nose faced, degrees from true north.
    pub heading: Option<f64>,
    /// UTC, seconds since 1970.
    pub utc: Option<f64>,
}

/// Where the EXIF segment is in a JPEG.
struct Layout {
    /// Offset of the APP1 marker and of the end of that segment.
    exif: Option<(usize, usize)>,
    /// Where to insert one: after SOI and any APP0 (JFIF).
    insert_at: usize,
}

fn layout(jpeg: &[u8]) -> Result<Layout, String> {
    if jpeg.get(..2) != Some(&[0xFF, 0xD8]) {
        return Err("not a JPEG file".into());
    }
    let mut at = 2;
    let mut insert_at = 2;
    let mut exif = None;
    loop {
        let (Some(&0xFF), Some(&marker)) = (jpeg.get(at), jpeg.get(at + 1)) else {
            return Err("damaged JPEG: a segment is broken".into());
        };
        if marker == 0xFF {
            at += 1;
            continue;
        }
        // Start of the picture data, or end of image.
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        let len = jpeg
            .get(at + 2..at + 4)
            .map(|b| u16::from_be_bytes([b[0], b[1]]) as usize)
            .filter(|l| *l >= 2 && at + 2 + l <= jpeg.len())
            .ok_or("damaged JPEG: a segment runs past the end of the file")?;
        let end = at + 2 + len;
        if marker == 0xE1 && exif.is_none() && jpeg[at + 4..end].starts_with(b"Exif\0\0") {
            exif = Some((at, end));
        }
        if marker == 0xE0 && at == insert_at {
            insert_at = end;
        }
        at = end;
    }
    Ok(Layout { exif, insert_at })
}

#[derive(Clone, Copy)]
struct Entry {
    /// Offset of the 12 bytes in the TIFF data.
    at: usize,
    tag: u16,
    kind: u16,
    count: u32,
    value: [u8; 4],
}

struct Tiff<'a> {
    data: &'a [u8],
    big: bool,
}

impl<'a> Tiff<'a> {
    fn new(data: &'a [u8]) -> Option<Self> {
        let big = match data.get(..4)? {
            b"II*\0" => false,
            b"MM\0*" => true,
            _ => return None,
        };
        Some(Tiff { data, big })
    }

    fn u16(&self, at: usize) -> Option<u16> {
        let b: [u8; 2] = self.data.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if self.big {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        })
    }

    fn u32_of(&self, b: [u8; 4]) -> u32 {
        if self.big {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        }
    }

    fn u32(&self, at: usize) -> Option<u32> {
        let b: [u8; 4] = self.data.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(self.u32_of(b))
    }

    /// Entries and next-IFD offset.
    fn ifd(&self, at: usize) -> Option<(Vec<Entry>, u32)> {
        let count = self.u16(at)? as usize;
        if at < 8 || count > MAX_ENTRIES {
            return None;
        }
        let entries = (0..count)
            .map(|i| {
                let at = at + 2 + 12 * i;
                Some(Entry {
                    at,
                    tag: self.u16(at)?,
                    kind: self.u16(at + 2)?,
                    count: self.u32(at + 4)?,
                    value: self.data.get(at + 8..at + 12)?.try_into().ok()?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some((entries, self.u32(at + 2 + 12 * count).unwrap_or(0)))
    }

    fn root(&self) -> Option<(usize, Vec<Entry>, u32)> {
        let at = self.u32(4)? as usize;
        let (entries, next) = self.ifd(at)?;
        Some((at, entries, next))
    }

    fn sub_ifd(&self, entries: &[Entry], tag: u16) -> Option<Vec<Entry>> {
        let e = entries.iter().find(|e| e.tag == tag)?;
        Some(self.ifd(self.u32_of(e.value) as usize)?.0)
    }

    fn ascii(&self, entries: &[Entry], tag: u16) -> Option<String> {
        let e = entries.iter().find(|e| e.tag == tag && e.kind == 2)?;
        let n = (e.count as usize).min(64);
        let bytes = if e.count <= 4 {
            e.value.get(..n)?
        } else {
            let at = self.u32_of(e.value) as usize;
            self.data.get(at..at.checked_add(n)?)?
        };
        let text = std::str::from_utf8(bytes).ok()?;
        Some(text.trim_end_matches(['\0', ' ']).to_string())
    }
}

/// Days since 1970 of a date in the Gregorian calendar.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
}

/// Year, month, day.
pub(crate) fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// `2026:01:31 12:34:56` as seconds since 1970, as if it were UTC.
fn parse_date_time(s: &str) -> Option<f64> {
    let n: Vec<i64> = s
        .split([':', ' ', '-', 'T'])
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    let [y, mo, d, h, mi, sec] = n[..] else {
        return None;
    };
    ((1980..=2200).contains(&y)
        && (1..=12).contains(&mo)
        && (1..=31).contains(&d)
        && (0..24).contains(&h)
        && (0..60).contains(&mi)
        && (0..61).contains(&sec))
    .then(|| (days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + sec) as f64)
}

/// When the photo was taken by the camera's clock, seconds since 1970 (UTC if the camera recorded its time zone,
/// otherwise local time). `Err` only if this is not a JPEG.
pub fn capture_time(jpeg: &[u8]) -> Result<Option<f64>, String> {
    let layout = layout(jpeg)?;
    let time = || {
        let (at, end) = layout.exif?;
        let t = Tiff::new(jpeg.get(at + 10..end)?)?;
        let (_, root, _) = t.root()?;
        let exif = t.sub_ifd(&root, TAG_EXIF_IFD)?;
        let mut time =
            parse_date_time(&t.ascii(&exif, 0x9003).or_else(|| t.ascii(&exif, 0x9004))?)?;
        if let Some(sub) = t.ascii(&exif, 0x9291) {
            if !sub.is_empty() && sub.len() <= 9 && sub.bytes().all(|b| b.is_ascii_digit()) {
                time += sub.parse::<f64>().ok()? / 10f64.powi(sub.len() as i32);
            }
        }
        // "+05:30"
        if let Some(zone) = t.ascii(&exif, 0x9011) {
            let sign = match zone.as_bytes().first() {
                Some(b'+') => 1.0,
                Some(b'-') => -1.0,
                _ => 0.0,
            };
            if let Some((h, m)) = zone.get(1..).and_then(|z| z.split_once(':')) {
                if let (Ok(h), Ok(m)) = (h.parse::<u8>(), m.parse::<u8>()) {
                    time -= sign * (f64::from(h) * 3600.0 + f64::from(m) * 60.0);
                }
            }
        }
        Some(time)
    };
    Ok(time())
}

/// Builds an IFD with its out-of-line values, to be placed at a known offset.
struct Ifd {
    big: bool,
    /// tag, type, count, value bytes.
    entries: Vec<(u16, u16, u32, Vec<u8>)>,
}

impl Ifd {
    fn u16(&self, v: u16) -> [u8; 2] {
        if self.big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    }

    fn u32(&self, v: u32) -> [u8; 4] {
        if self.big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    }

    fn ascii(&mut self, tag: u16, text: &str) {
        let mut v = text.as_bytes().to_vec();
        v.push(0);
        self.entries.push((tag, 2, v.len() as u32, v));
    }

    fn rationals(&mut self, tag: u16, values: &[(u32, u32)]) {
        let v = values
            .iter()
            .flat_map(|(a, b)| [self.u32(*a), self.u32(*b)].concat())
            .collect();
        self.entries.push((tag, 5, values.len() as u32, v));
    }

    /// Entries with values already in their four bytes (which may be offsets into the old data).
    fn build(mut self, at: usize) -> Vec<u8> {
        self.entries.sort_by_key(|e| e.0);
        let mut data_at = at + 2 + 12 * self.entries.len() + 4;
        let mut head = self.u16(self.entries.len() as u16).to_vec();
        let mut tail = Vec::new();
        for (tag, kind, count, value) in &self.entries {
            head.extend(self.u16(*tag));
            head.extend(self.u16(*kind));
            head.extend(self.u32(*count));
            if value.len() <= 4 {
                let mut v = [0; 4];
                v[..value.len()].copy_from_slice(value);
                head.extend(v);
            } else {
                head.extend(self.u32(data_at as u32));
                tail.extend(value);
                if value.len() % 2 == 1 {
                    tail.push(0);
                }
                data_at += value.len() + value.len() % 2;
            }
        }
        head.extend(self.u32(0));
        head.extend(tail);
        head
    }
}

fn degrees_minutes_seconds(v: f64) -> [(u32, u32); 3] {
    // In units of 1/10000 second, about 3 mm.
    let total = (v.abs() * 3600.0 * 10000.0).round() as u64;
    [
        ((total / 36_000_000) as u32, 1),
        ((total / 600_000 % 60) as u32, 1),
        ((total % 600_000) as u32, 10000),
    ]
}

fn gps_ifd(big: bool, p: &Position, keep: &[Entry]) -> Ifd {
    let mut d = Ifd {
        big,
        entries: Vec::new(),
    };
    d.entries.push((0, 1, 4, vec![2, 3, 0, 0]));
    d.ascii(1, if p.lat < 0.0 { "S" } else { "N" });
    d.rationals(2, &degrees_minutes_seconds(p.lat));
    d.ascii(3, if p.lon < 0.0 { "W" } else { "E" });
    d.rationals(4, &degrees_minutes_seconds(p.lon));
    if let Some(alt) = p.alt.filter(|a| a.is_finite() && a.abs() < 1e6) {
        d.entries.push((5, 1, 1, vec![u8::from(alt < 0.0)]));
        d.rationals(6, &[((alt.abs() * 100.0).round() as u32, 100)]);
    }
    if let Some(utc) = p.utc.filter(|t| *t > 0.0 && *t < 1e11) {
        let seconds = utc.floor() as i64;
        let (y, m, day) = civil_from_days(seconds.div_euclid(86400));
        let s = seconds.rem_euclid(86400) as u32;
        let ms = ((utc - utc.floor()) * 1000.0) as u32;
        d.rationals(
            7,
            &[(s / 3600, 1), (s / 60 % 60, 1), (s % 60 * 1000 + ms, 1000)],
        );
        d.ascii(29, &format!("{y:04}:{m:02}:{day:02}"));
    }
    if let Some(h) = p.heading.filter(|h| h.is_finite()) {
        d.ascii(16, "T");
        d.rationals(17, &[((h.rem_euclid(360.0) * 100.0).round() as u32, 100)]);
    }
    // Other GPS tags the camera wrote stay: their values, wherever they are, do not move.
    for e in keep {
        if d.entries.iter().all(|n| n.0 != e.tag) {
            let inline = e.value.to_vec();
            d.entries.push((e.tag, e.kind, e.count, inline));
        }
    }
    d
}

/// The TIFF data with the GPS block added.
fn tag_tiff(tiff: &[u8], p: &Position) -> Result<Vec<u8>, String> {
    let t = Tiff::new(tiff).ok_or("the EXIF data is damaged")?;
    let (_, root, next) = t.root().ok_or("the EXIF data is damaged")?;
    let keep = t.sub_ifd(&root, TAG_GPS_IFD).unwrap_or_default();
    let big = t.big;
    let pointer = root.iter().find(|e| e.tag == TAG_GPS_IFD).map(|e| e.at);
    let mut out = tiff.to_vec();
    if out.len() % 2 == 1 {
        out.push(0);
    }
    let gps_at = out.len();
    let block = gps_ifd(big, p, &keep).build(gps_at);
    out.extend(block);
    let word = |v: u32| {
        Ifd {
            big,
            entries: Vec::new(),
        }
        .u32(v)
    };
    match pointer {
        Some(at) => {
            let short = Ifd {
                big,
                entries: Vec::new(),
            };
            out[at + 2..at + 4].copy_from_slice(&short.u16(4));
            out[at + 4..at + 8].copy_from_slice(&word(1));
            out[at + 8..at + 12].copy_from_slice(&word(gps_at as u32));
        }
        None => {
            // A new first directory with the old entries and the pointer.
            let mut d = Ifd {
                big,
                entries: root
                    .iter()
                    .map(|e| (e.tag, e.kind, e.count, e.value.to_vec()))
                    .collect(),
            };
            d.entries
                .push((TAG_GPS_IFD, 4, 1, word(gps_at as u32).to_vec()));
            if out.len() % 2 == 1 {
                out.push(0);
            }
            let root_at = out.len();
            let mut block = d.build(root_at);
            // Keep the link to the thumbnail directory: the four bytes after the entries.
            let count = root.len() + 1;
            let link = 2 + 12 * count;
            block[link..link + 4].copy_from_slice(&word(next));
            out.extend(block);
            out[4..8].copy_from_slice(&word(root_at as u32));
        }
    }
    Ok(out)
}

/// A copy of the JPEG with GPS tags for `p`. Everything else stays as it was.
pub fn with_gps(jpeg: &[u8], p: &Position) -> Result<Vec<u8>, String> {
    if !((-90.0..=90.0).contains(&p.lat) && (-180.0..=180.0).contains(&p.lon)) {
        return Err("the position is not on earth".into());
    }
    let layout = layout(jpeg)?;
    let (from, to, tiff) = match layout.exif {
        Some((at, end)) => (
            at,
            end,
            tag_tiff(jpeg.get(at + 10..end).ok_or("damaged EXIF")?, p)?,
        ),
        None => {
            // An empty first directory to start from.
            let empty = [&b"II*\0"[..], &8u32.to_le_bytes(), &[0; 6]].concat();
            (layout.insert_at, layout.insert_at, tag_tiff(&empty, p)?)
        }
    };
    if tiff.len() > MAX_TIFF {
        return Err("the EXIF block is full (64 kB): no room for the position".into());
    }
    let mut out = Vec::with_capacity(jpeg.len() + 512);
    out.extend_from_slice(&jpeg[..from]);
    out.extend([0xFF, 0xE1]);
    out.extend(((tiff.len() + 8) as u16).to_be_bytes());
    out.extend_from_slice(b"Exif\0\0");
    out.extend(tiff);
    out.extend_from_slice(&jpeg[to..]);
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A tiny JPEG with a capture time, built by hand.
    pub(crate) fn photo(time: &str) -> Vec<u8> {
        let mut d = Ifd {
            big: true,
            entries: Vec::new(),
        };
        d.ascii(0x9003, time);
        let exif_at = 8 + 2 + 12 + 4;
        let mut root = Ifd {
            big: true,
            entries: Vec::new(),
        };
        let pointer = root.u32(exif_at as u32).to_vec();
        root.entries.push((TAG_EXIF_IFD, 4, 1, pointer));
        let mut tiff = [&b"MM\0*"[..], &8u32.to_be_bytes()].concat();
        tiff.extend(root.build(8));
        tiff.extend(d.build(exif_at));
        let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
        out.extend(((tiff.len() + 8) as u16).to_be_bytes());
        out.extend_from_slice(b"Exif\0\0");
        out.extend(tiff);
        out.extend([0xFF, 0xDA, 0, 2, 1, 2, 3, 0xFF, 0xD9]);
        out
    }

    fn place() -> Position {
        Position {
            lat: -35.3632621,
            lon: 149.1652375,
            alt: Some(612.5),
            heading: Some(-10.0),
            utc: Some(1_800_000_000.5),
        }
    }

    fn gps_of(jpeg: &[u8]) -> (f64, f64, String) {
        let l = layout(jpeg).unwrap();
        let (at, end) = l.exif.unwrap();
        let t = Tiff::new(&jpeg[at + 10..end]).unwrap();
        let root = t.root().unwrap().1;
        let gps = t.sub_ifd(&root, TAG_GPS_IFD).unwrap();
        let angle = |tag: u16| {
            let e = gps.iter().find(|e| e.tag == tag).unwrap();
            let at = t.u32_of(e.value) as usize;
            (0..3)
                .map(|i| {
                    t.u32(at + 8 * i).unwrap() as f64
                        / t.u32(at + 8 * i + 4).unwrap() as f64
                        / 60f64.powi(i as i32)
                })
                .sum::<f64>()
        };
        (angle(2), angle(4), t.ascii(&gps, 29).unwrap())
    }

    #[test]
    fn time_is_read_and_gps_added_without_moving_anything() {
        let original = photo("2026:12:25 10:11:12");
        let time = capture_time(&original).unwrap().unwrap();
        assert_eq!(time, parse_date_time("2026:12:25 10:11:12").unwrap());
        let tagged = with_gps(&original, &place()).unwrap();
        let (lat, lon, date) = gps_of(&tagged);
        assert!((lat - 35.3632621).abs() < 1e-7 && (lon - 149.1652375).abs() < 1e-7);
        assert_eq!(date, "2027:01:15");
        assert_eq!(capture_time(&tagged).unwrap(), Some(time));
        // The picture data is untouched.
        assert_eq!(tagged[tagged.len() - 9..], original[original.len() - 9..]);
        // Tagging again replaces the position.
        let again = with_gps(
            &tagged,
            &Position {
                lat: 1.0,
                ..place()
            },
        )
        .unwrap();
        assert!((gps_of(&again).0 - 1.0).abs() < 1e-7);
        // A JPEG without EXIF gets one.
        let bare = [0xFF, 0xD8, 0xFF, 0xDA, 0, 2, 0xFF, 0xD9];
        assert_eq!(capture_time(&bare).unwrap(), None);
        assert!(gps_of(&with_gps(&bare, &place()).unwrap()).0 > 35.0);
    }

    #[test]
    fn hostile_input_does_not_panic() {
        let good = photo("2026:12:25 10:11:12");
        for n in 0..good.len() {
            let _ = capture_time(&good[..n]);
            let _ = with_gps(&good[..n], &place());
        }
        let mut seed = 1u64;
        for _ in 0..4000 {
            let mut bad = good.clone();
            for _ in 0..6 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let at = (seed >> 33) as usize % bad.len();
                bad[at] = (seed >> 7) as u8;
            }
            let _ = capture_time(&bad);
            let _ = with_gps(&bad, &place());
        }
        assert!(capture_time(b"PNG").is_err());
        assert!(with_gps(
            &good,
            &Position {
                lat: f64::NAN,
                ..place()
            }
        )
        .is_err());
    }
}
