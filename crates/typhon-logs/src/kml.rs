//! Flight export for Google Earth: the path in 3D coloured by flight mode, events, the mission, and time stamps.

use std::fmt::Write;

use crate::dataflash::DataflashLog;
use crate::exif::civil_from_days;

/// Points drawn in the path; longer flights are thinned.
const MAX_POINTS: usize = 20_000;
/// `aabbggrr`.
const COLORS: [&str; 10] = [
    "ffffa34a", "ff8bc34c", "ff3db3f2", "ff616bff", "ffff8cd6", "ff47d4ff", "ffc9c94a", "ff5080ff",
    "ffb0b0b0", "ff40e0a0",
];

pub(crate) fn escape(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// ISO 8601 with milliseconds.
pub(crate) fn iso_time(utc: f64) -> String {
    let ms = (utc * 1000.0).round() as i64;
    let (days, ms) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Point {
    pub time: f64,
    pub lat: f64,
    pub lon: f64,
    /// Above mean sea level.
    pub alt: f64,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct MissionPoint {
    pub number: i64,
    pub command: i64,
    pub lat: f64,
    pub lon: f64,
    pub alt: f64,
    /// MAVLink frame: 0 is above sea level, 3 above home, 10 above terrain.
    pub frame: i64,
}

impl DataflashLog {
    /// The estimated position (`POS`), or the GPS track where there is none.
    pub(crate) fn path(&self) -> Vec<Point> {
        let pos: Vec<Point> = self
            .rows("POS", None)
            .filter_map(|r| {
                let p = Point {
                    time: r.time()?,
                    lat: r.num("Lat")?,
                    lon: r.num("Lng")?,
                    alt: r.num("Alt")?,
                };
                ((p.lat != 0.0 || p.lon != 0.0) && p.lat.abs() <= 90.0 && p.lon.abs() <= 180.0)
                    .then_some(p)
            })
            .collect();
        if !pos.is_empty() {
            return pos;
        }
        self.gps_track(None)
            .into_iter()
            .map(|p| Point {
                time: p.time,
                lat: p.lat,
                lon: p.lon,
                alt: p.alt.unwrap_or(0.0),
            })
            .collect()
    }

    /// Mission items with a position, as last logged.
    pub fn mission(&self) -> Vec<MissionPoint> {
        let mut items = std::collections::BTreeMap::new();
        for r in self.rows("CMD", None) {
            let (Some(number), Some(command)) = (r.int("CNum"), r.int("CId")) else {
                continue;
            };
            let (lat, lon) = (r.num("Lat"), r.num("Lng"));
            match (lat, lon) {
                (Some(lat), Some(lon))
                    if (lat != 0.0 || lon != 0.0) && lat.abs() <= 90.0 && lon.abs() <= 180.0 =>
                {
                    items.insert(
                        number,
                        MissionPoint {
                            number,
                            command,
                            lat,
                            lon,
                            alt: r.num("Alt").unwrap_or(0.0),
                            frame: r.int("Frame").unwrap_or(3),
                        },
                    );
                }
                _ => {
                    items.remove(&number);
                }
            }
        }
        items.into_values().collect()
    }

    /// The flight as a KML document.
    pub fn flight_kml(&self, name: &str) -> Result<String, String> {
        let path = self.path();
        if path.is_empty() {
            return Err("the log has no position to draw".into());
        }
        let boot = self.boot_utc();
        let when = |t: f64| boot.map(|b| iso_time(b + t));
        let step = path.len().div_ceil(MAX_POINTS).max(1);
        let thin: Vec<Point> = path.iter().copied().step_by(step).collect();
        let at = |t: f64| {
            let i = path.partition_point(|p| p.time < t);
            path.get(i).or(path.last()).copied()
        };
        let mut o = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<kml xmlns=\"http://www.opengis.net/kml/2.2\" xmlns:gx=\"http://www.google.com/kml/ext/2.2\">\n<Document>\n");
        _ = writeln!(o, "<name>{}</name>", escape(name));
        for (i, c) in COLORS.iter().enumerate() {
            _ = writeln!(o, "<Style id=\"m{i}\"><LineStyle><color>{c}</color><width>3</width></LineStyle><PolyStyle><color>40{}</color></PolyStyle></Style>", &c[2..]);
        }
        // One line per stretch in a mode.
        let modes = self.modes();
        let mut segments: Vec<(f64, f64, String, i64)> = Vec::new();
        let end = thin.last().map_or(0.0, |p| p.time);
        let start = thin.first().map_or(0.0, |p| p.time);
        if modes.first().and_then(|m| m.time).is_none_or(|t| t > start) {
            segments.push((start, end, "Track".into(), 8));
        }
        for m in &modes {
            let Some(t) = m.time else { continue };
            if let Some(last) = segments.last_mut() {
                last.1 = t;
            }
            segments.push((t, end, m.name.clone(), m.number.unwrap_or(0)));
        }
        o.push_str("<Folder><name>Path by flight mode</name>\n");
        for (from, to, mode, number) in &segments {
            let a = thin.partition_point(|p| p.time < *from);
            // One point beyond, so that the stretches join.
            let b = (thin.partition_point(|p| p.time <= *to) + 1).min(thin.len());
            if b <= a + 1 {
                continue;
            }
            _ = write!(o, "<Placemark><name>{}</name>", escape(mode));
            if let (Some(a), Some(b)) = (when(*from), when(*to)) {
                _ = write!(o, "<TimeSpan><begin>{a}</begin><end>{b}</end></TimeSpan>");
            }
            _ = write!(o, "<styleUrl>#m{}</styleUrl><LineString><extrude>1</extrude><altitudeMode>absolute</altitudeMode><coordinates>", number.rem_euclid(COLORS.len() as i64));
            for p in &thin[a..b] {
                _ = write!(o, "{:.7},{:.7},{:.2} ", p.lon, p.lat, p.alt);
            }
            o.push_str("</coordinates></LineString></Placemark>\n");
        }
        o.push_str("</Folder>\n");
        if boot.is_some() {
            o.push_str("<Placemark><name>Playback</name><visibility>0</visibility><gx:Track><altitudeMode>absolute</altitudeMode>\n");
            let playback: Vec<&Point> = thin
                .iter()
                .step_by(thin.len().div_ceil(5000).max(1))
                .collect();
            for p in &playback {
                _ = writeln!(o, "<when>{}</when>", when(p.time).unwrap_or_default());
            }
            for p in &playback {
                _ = writeln!(
                    o,
                    "<gx:coord>{:.7} {:.7} {:.2}</gx:coord>",
                    p.lon, p.lat, p.alt
                );
            }
            o.push_str("</gx:Track></Placemark>\n");
        }
        o.push_str("<Folder><name>Events</name>\n");
        let mut moments: Vec<(f64, String)> = Vec::new();
        moments.extend(
            modes
                .iter()
                .filter_map(|m| Some((m.time?, format!("Mode {}", m.name)))),
        );
        moments.extend(
            self.events()
                .into_iter()
                .filter_map(|e| Some((e.time?, e.name))),
        );
        moments.extend(
            self.errors().into_iter().filter_map(|e| {
                Some((e.time?, format!("{}: {}", e.subsystem_name, e.description)))
            }),
        );
        moments.extend(
            self.messages()
                .into_iter()
                .filter_map(|m| Some((m.time?, m.text))),
        );
        moments.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (t, text) in moments
            .iter()
            .filter(|m| m.0 >= start - 2.0 && m.0 <= end + 2.0)
            .take(1000)
        {
            let Some(p) = at(*t) else { continue };
            _ = write!(o, "<Placemark><name>{}</name>", escape(text));
            if let Some(w) = when(*t) {
                _ = write!(o, "<TimeStamp><when>{w}</when></TimeStamp>");
            }
            _ = writeln!(o, "<Style><LabelStyle><scale>0.7</scale></LabelStyle><IconStyle><scale>0.6</scale></IconStyle></Style><Point><altitudeMode>absolute</altitudeMode><coordinates>{:.7},{:.7},{:.2}</coordinates></Point></Placemark>", p.lon, p.lat, p.alt);
        }
        o.push_str("</Folder>\n");
        let mission = self.mission();
        if !mission.is_empty() {
            o.push_str("<Folder><name>Mission</name>\n");
            // Item 0 is home, above sea level; heights above home become heights above sea level with it.
            let home = mission
                .iter()
                .find(|m| m.number == 0 && m.frame == 0)
                .map(|m| m.alt);
            let place = |m: &MissionPoint| match (m.frame, home) {
                (0 | 5, _) => ("absolute", m.alt),
                (3 | 6, Some(h)) => ("absolute", h + m.alt),
                _ => ("relativeToGround", m.alt),
            };
            let line: Vec<&MissionPoint> = mission.iter().filter(|m| m.number > 0).collect();
            if let Some(first) = line.first() {
                let mode = place(first).0;
                _ = write!(o, "<Placemark><name>Mission path</name><Style><LineStyle><color>ffffffff</color><width>1.5</width></LineStyle></Style><LineString><altitudeMode>{mode}</altitudeMode><coordinates>");
                for m in &line {
                    _ = write!(o, "{:.7},{:.7},{:.2} ", m.lon, m.lat, place(m).1);
                }
                o.push_str("</coordinates></LineString></Placemark>\n");
            }
            for m in &mission {
                let (mode, alt) = place(m);
                let label = if m.number == 0 {
                    "Home".to_string()
                } else {
                    format!("WP {}", m.number)
                };
                _ = writeln!(o, "<Placemark><name>{label}</name><description>command {}</description><Point><altitudeMode>{mode}</altitudeMode><coordinates>{:.7},{:.7},{alt:.2}</coordinates></Point></Placemark>", m.command, m.lon, m.lat);
            }
            o.push_str("</Folder>\n");
        }
        o.push_str("</Document>\n</kml>\n");
        Ok(o)
    }
}

fn crc32(data: &[u8]) -> u32 {
    let table: [u32; 256] = std::array::from_fn(|i| {
        (0..8).fold(i as u32, |c, _| {
            if c & 1 == 1 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            }
        })
    });
    !data.iter().fold(!0u32, |c, b| {
        table[((c ^ u32::from(*b)) & 0xFF) as usize] ^ (c >> 8)
    })
}

/// A KMZ: a zip archive holding the document as `doc.kml`, stored without compression.
pub fn kmz(kml: &str) -> Result<Vec<u8>, String> {
    const NAME: &[u8] = b"doc.kml";
    let data = kml.as_bytes();
    let size = u32::try_from(data.len()).map_err(|_| "the document is too large for a zip")?;
    let crc = crc32(data);
    // Version 2.0, no flags, stored, 1 January 1980.
    let fields = |o: &mut Vec<u8>| {
        o.extend([20, 0, 0, 0, 0, 0, 0, 0, 0x21, 0]);
        o.extend(crc.to_le_bytes());
        o.extend(size.to_le_bytes());
        o.extend(size.to_le_bytes());
        o.extend((NAME.len() as u16).to_le_bytes());
        o.extend([0, 0]);
    };
    let mut o = b"PK\x03\x04".to_vec();
    fields(&mut o);
    o.extend(NAME);
    o.extend(data);
    let directory = o.len();
    o.extend(b"PK\x01\x02");
    o.extend([20, 0]);
    fields(&mut o);
    // Comment, disk, attributes, offset of the local header.
    o.extend([0; 14]);
    o.extend(NAME);
    let length = o.len() - directory;
    o.extend(b"PK\x05\x06");
    o.extend([0, 0, 0, 0, 1, 0, 1, 0]);
    o.extend((length as u32).to_le_bytes());
    o.extend((directory as u32).to_le_bytes());
    o.extend([0, 0]);
    Ok(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_modes_mission_and_zip() {
        let mut s = String::from(
            "FMT, 128, 89, FMT, BBnNZ, Type,Length,Name,Format,Columns\n\
             FMT, 1, 23, POS, QLLf, TimeUS,Lat,Lng,Alt\n\
             FMT, 2, 13, MODE, QBB, TimeUS,Mode,ModeNum\n\
             FMT, 3, 30, CMD, QHHLLfB, TimeUS,CNum,CId,Lat,Lng,Alt,Frame\n\
             FMT, 4, 75, MSG, QZ, TimeUS,Message\n\
             MSG, 1000000, ArduCopter V4.6.0 <x>\n\
             CMD, 1000000, 0, 16, -35, 149, 600, 0\n\
             CMD, 1000000, 1, 16, -35.001, 149, 30, 3\n\
             MODE, 1000000, 0, 0\nMODE, 3000000, 5, 5\n",
        );
        for i in 1..=5 {
            s += &format!(
                "POS, {}, -35.0, {}, 600\n",
                i * 1_000_000,
                149.0 + i as f64 * 1e-4
            );
        }
        let log = DataflashLog::from_bytes(s.into_bytes()).unwrap();
        let kml = log.flight_kml("a & b").unwrap();
        assert!(kml.contains("<name>a &amp; b</name>"));
        assert!(kml.contains("STABILIZE") && kml.contains("LOITER"));
        assert!(
            kml.contains("149.0000000,-35.0010000,630.00"),
            "home altitude added"
        );
        assert!(kml.contains("ArduCopter V4.6.0 &lt;x&gt;"));
        assert!(!kml.contains("<when>"), "no GPS time, no time stamps");
        assert_eq!(iso_time(1_000_000_000.25), "2001-09-09T01:46:40.250Z");
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let z = kmz(&kml).unwrap();
        assert!(z.starts_with(b"PK\x03\x04") && z.len() > kml.len());
        let empty = DataflashLog::from_bytes(
            b"FMT, 128, 89, FMT, BBnNZ, Type,Length,Name,Format,Columns\n".to_vec(),
        )
        .unwrap();
        assert!(empty.flight_kml("x").is_err());
    }
}
