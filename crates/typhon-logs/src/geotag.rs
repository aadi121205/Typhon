//! Put the position of each camera trigger into the photos, in copies.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::dataflash::DataflashLog;
use crate::exif::{self, Position};

/// Largest photo read, bytes.
const MAX_PHOTO: u64 = 200 << 20;
const MAX_PHOTOS: usize = 100_000;
/// How far a photo may be from its trigger after the clock offset, seconds. Cameras often keep whole seconds.
const TOLERANCE: f64 = 1.5;

/// One camera trigger, or feedback from the camera.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct CameraEvent {
    /// Seconds since boot.
    pub time: f64,
    /// UTC, seconds since 1970.
    pub utc: Option<f64>,
    pub lat: f64,
    pub lon: f64,
    /// Metres above mean sea level.
    pub alt: Option<f64>,
    /// Metres above home.
    pub rel_alt: Option<f64>,
    pub roll: Option<f64>,
    pub pitch: Option<f64>,
    pub yaw: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Serialize)]
pub enum Matching {
    /// By order when the numbers agree, otherwise by time.
    #[default]
    Auto,
    /// First photo to first trigger, and so on.
    Order,
    /// Camera clock minus UTC, seconds.
    Offset(f64),
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Tagged {
    pub photo: PathBuf,
    /// Index into the camera events, or `None` for a position taken from the GPS track.
    pub event: Option<usize>,
    pub at: CameraEvent,
    /// Photo time minus trigger time after the offset, seconds.
    pub residual: Option<f64>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct GeotagPlan {
    pub photos: usize,
    pub events: usize,
    /// `CAM`, `TRIG` or `GPS`.
    pub source: &'static str,
    /// How the photos were matched, in words.
    pub method: String,
    /// Camera clock minus UTC.
    pub offset: Option<f64>,
    pub tagged: Vec<Tagged>,
    pub unmatched_photos: Vec<PathBuf>,
    /// Indices of triggers without a photo.
    pub unused_events: Vec<usize>,
    pub notes: Vec<String>,
}

impl DataflashLog {
    /// `CAM` messages (the camera's own feedback) or else `TRIG`.
    pub fn camera_events(&self) -> (&'static str, Vec<CameraEvent>) {
        for name in ["CAM", "TRIG"] {
            let out: Vec<CameraEvent> = self
                .rows(name, None)
                .filter_map(|r| {
                    let (lat, lon) = (r.num("Lat")?, r.num("Lng")?);
                    if (lat == 0.0 && lon == 0.0) || lat.abs() > 90.0 || lon.abs() > 180.0 {
                        return None;
                    }
                    let week = r.raw("GPSWeek").filter(|w| *w > 0.0);
                    // GPS time runs 18 seconds ahead of UTC.
                    let utc = week
                        .zip(r.raw("GPSTime"))
                        .map(|(w, ms)| 315_964_800.0 + w * 604_800.0 + ms / 1000.0 - 18.0);
                    Some(CameraEvent {
                        time: r.time()?,
                        utc,
                        lat,
                        lon,
                        alt: r.num("Alt").or_else(|| r.num("GPSAlt")),
                        rel_alt: r.num("RelAlt"),
                        roll: r.num("R"),
                        pitch: r.num("P"),
                        yaw: r.num("Y"),
                    })
                })
                .collect();
            if !out.is_empty() {
                return (name, out);
            }
        }
        ("CAM", Vec::new())
    }
}

struct Photo {
    path: PathBuf,
    time: Option<f64>,
}

/// JPEG files directly in `folder`, in the order they were taken.
fn photos(folder: &Path, notes: &mut Vec<String>) -> Result<Vec<Photo>, String> {
    let fail = |e| format!("{}: {e}", folder.display());
    let mut out = Vec::new();
    for entry in fs::read_dir(folder).map_err(fail)? {
        let path = entry.map_err(fail)?.path();
        let jpeg = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"));
        if !jpeg || !path.is_file() {
            continue;
        }
        if out.len() >= MAX_PHOTOS {
            return Err("more than 100000 photos in one folder".into());
        }
        match read_photo(&path).and_then(|d| exif::capture_time(&d)) {
            Ok(time) => out.push(Photo { path, time }),
            Err(e) => notes.push(format!("{}: {e}", name_of(&path))),
        }
    }
    if out.is_empty() {
        return Err(format!("no JPEG photos in {}", folder.display()));
    }
    out.sort_by(|a, b| {
        a.time
            .unwrap_or(f64::INFINITY)
            .total_cmp(&b.time.unwrap_or(f64::INFINITY))
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(out)
}

fn read_photo(path: &Path) -> Result<Vec<u8>, String> {
    let len = fs::metadata(path).map_err(|e| e.to_string())?.len();
    if len > MAX_PHOTO {
        return Err("larger than 200 MB".into());
    }
    fs::read(path).map_err(|e| e.to_string())
}

fn name_of(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Pairs (photo, event, residual) for one offset: each event takes at most one photo, both in time order.
fn pair(photo_times: &[Option<f64>], events: &[f64], offset: f64) -> Vec<(usize, usize, f64)> {
    let mut out = Vec::new();
    let mut next = 0;
    for (p, t) in photo_times.iter().enumerate() {
        let Some(t) = t.map(|t| t - offset) else {
            continue;
        };
        // The nearest of the triggers not yet used.
        while next + 1 < events.len() && (events[next + 1] - t).abs() < (events[next] - t).abs() {
            next += 1;
        }
        if let Some(e) = events.get(next) {
            if (t - e).abs() <= TOLERANCE {
                out.push((p, next, t - e));
                next += 1;
            }
        }
    }
    out
}

/// The clock offset that matches the most photos, how many that is, and whether another offset does as well.
fn find_offset(photo_times: &[Option<f64>], events: &[f64]) -> Option<(f64, usize, bool)> {
    let timed: Vec<f64> = photo_times.iter().flatten().copied().collect();
    if timed.is_empty() || events.is_empty() {
        return None;
    }
    // Some photos, spread over the flight, each against every trigger.
    let picks: Vec<f64> = (0..timed.len())
        .step_by((timed.len() / 8).max(1))
        .map(|i| timed[i])
        .collect();
    let step = (events.len() / 2000).max(1);
    let mut scored: Vec<(usize, f64, f64)> = Vec::new();
    for p in &picks {
        for e in events.iter().step_by(step) {
            let rough = p - e;
            let found = pair(photo_times, events, rough);
            if found.is_empty() {
                continue;
            }
            // Centre the offset on what matched.
            let mut r: Vec<f64> = found.iter().map(|f| f.2).collect();
            r.sort_by(f64::total_cmp);
            let offset = rough + r[r.len() / 2];
            let found = pair(photo_times, events, offset);
            let spread = found.iter().map(|f| f.2.abs()).sum::<f64>() / found.len().max(1) as f64;
            scored.push((found.len(), spread, offset));
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.total_cmp(&b.1)));
    let best = *scored.first()?;
    let ambiguous = scored.iter().any(|s| {
        s.0 == best.0 && (s.2 - best.2).abs() > 2.0 * TOLERANCE && s.1 <= best.1 * 1.5 + 0.2
    });
    Some((best.2, best.0, ambiguous))
}

impl DataflashLog {
    /// Match the JPEG photos of a folder to the camera triggers of the log.
    pub fn geotag_plan(&self, folder: &Path, matching: Matching) -> Result<GeotagPlan, String> {
        let mut notes = Vec::new();
        let photos = photos(folder, &mut notes)?;
        let (source, events) = self.camera_events();
        let times: Vec<Option<f64>> = photos.iter().map(|p| p.time).collect();
        if events.is_empty() {
            return self.geotag_from_track(photos, matching, notes);
        }
        let utc: Option<Vec<f64>> = events.iter().map(|e| e.utc).collect();
        let order = || -> Vec<(usize, usize)> {
            (0..photos.len().min(events.len()))
                .map(|i| (i, i))
                .collect()
        };
        let offsets_by_order = |pairs: &[(usize, usize)]| -> Vec<f64> {
            let mut d: Vec<f64> = pairs
                .iter()
                .filter_map(|&(p, e)| Some(times[p]? - events[e].utc?))
                .collect();
            d.sort_by(f64::total_cmp);
            d
        };
        let by_time = |offset: f64| -> Vec<(usize, usize)> {
            utc.as_deref()
                .map(|u| pair(&times, u, offset))
                .unwrap_or_default()
                .into_iter()
                .map(|(p, e, _)| (p, e))
                .collect()
        };
        let (method, offset, pairs) = match matching {
            Matching::Offset(o) => {
                if utc.is_none() {
                    return Err(
                        "The camera messages carry no GPS time: match by order instead".into(),
                    );
                }
                (
                    format!("by time, camera clock {o:+.1} s from UTC"),
                    Some(o),
                    by_time(o),
                )
            }
            Matching::Order => {
                let pairs = order();
                let d = offsets_by_order(&pairs);
                ("by order".to_string(), d.get(d.len() / 2).copied(), pairs)
            }
            Matching::Auto if photos.len() == events.len() => {
                let pairs = order();
                let d = offsets_by_order(&pairs);
                if let (Some(a), Some(b)) = (d.first(), d.last()) {
                    if b - a > 2.0 * TOLERANCE {
                        notes.push(format!(
                            "Matched by order, but the gaps between photos differ from the gaps between \
                             triggers by up to {:.0} s: check a few, a missed and an extra photo would cancel out",
                            b - a
                        ));
                    }
                }
                (
                    "by order (as many photos as triggers)".to_string(),
                    d.get(d.len() / 2).copied(),
                    pairs,
                )
            }
            Matching::Auto => {
                let found = utc.as_deref().and_then(|u| find_offset(&times, u));
                let Some((offset, matched, ambiguous)) = found else {
                    return Err(format!(
                        "{} photos for {} triggers, and no capture times to match them by: \
                         match by order if you know the first ones belong together",
                        photos.len(),
                        events.len()
                    ));
                };
                if ambiguous {
                    notes.push(
                        "More than one clock offset fits equally well (evenly spaced photos): check the result \
                         or give the offset yourself"
                            .to_string(),
                    );
                }
                if matched < 3 {
                    notes.push("Very few photos fit: the offset is a guess".to_string());
                }
                (
                    format!("by time, camera clock found to be {offset:+.1} s from UTC"),
                    Some(offset),
                    by_time(offset),
                )
            }
        };
        if photos.len() != events.len() {
            notes.push(format!(
                "{} photos for {} camera triggers",
                photos.len(),
                events.len()
            ));
        }
        let tagged: Vec<Tagged> = pairs
            .iter()
            .map(|&(p, e)| Tagged {
                photo: photos[p].path.clone(),
                event: Some(e),
                at: events[e],
                residual: offset.and_then(|o| Some(times[p]? - o - events[e].utc?)),
            })
            .collect();
        let unmatched_photos = (0..photos.len())
            .filter(|i| pairs.iter().all(|p| p.0 != *i))
            .map(|i| photos[i].path.clone())
            .collect();
        let unused_events = (0..events.len())
            .filter(|i| pairs.iter().all(|p| p.1 != *i))
            .collect();
        Ok(GeotagPlan {
            photos: photos.len(),
            events: events.len(),
            source,
            method,
            offset,
            tagged,
            unmatched_photos,
            unused_events,
            notes,
        })
    }

    /// Without camera messages: the GPS position at the time each photo was taken.
    fn geotag_from_track(
        &self,
        photos: Vec<Photo>,
        matching: Matching,
        mut notes: Vec<String>,
    ) -> Result<GeotagPlan, String> {
        let boot = self
            .boot_utc()
            .ok_or("The log has no camera messages and no GPS time")?;
        let Matching::Offset(offset) = matching else {
            return Err(
                "The log has no camera messages (CAM or TRIG). Positions can come from the GPS track if you give \
                 the camera clock's offset from UTC in seconds"
                    .into(),
            );
        };
        let track = self.gps_track(None);
        let mut tagged = Vec::new();
        let mut unmatched_photos = Vec::new();
        for p in &photos {
            let at = p.time.map(|t| t - offset - boot);
            let found = at.and_then(|t| {
                let i = track.partition_point(|q| q.time < t);
                let (a, b) = (track.get(i.checked_sub(1)?)?, track.get(i)?);
                (b.time - a.time <= 2.0).then(|| {
                    let f = (t - a.time) / (b.time - a.time).max(1e-9);
                    CameraEvent {
                        time: t,
                        utc: Some(boot + t),
                        lat: a.lat + (b.lat - a.lat) * f,
                        lon: a.lon + (b.lon - a.lon) * f,
                        alt: a.alt.zip(b.alt).map(|(a, b)| a + (b - a) * f),
                        rel_alt: None,
                        roll: None,
                        pitch: None,
                        yaw: None,
                    }
                })
            });
            match found {
                Some(at) => tagged.push(Tagged {
                    photo: p.path.clone(),
                    event: None,
                    at,
                    residual: None,
                }),
                None => unmatched_photos.push(p.path.clone()),
            }
        }
        notes.push("No camera messages: positions are read off the GPS track".to_string());
        Ok(GeotagPlan {
            photos: photos.len(),
            events: 0,
            source: "GPS",
            method: format!("GPS track, camera clock {offset:+.1} s from UTC"),
            offset: Some(offset),
            tagged,
            unmatched_photos,
            unused_events: Vec::new(),
            notes,
        })
    }
}

/// Create a file that must not exist yet, so nothing is ever written over.
fn create_new(path: &Path, data: &[u8]) -> Result<(), String> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .and_then(|mut f| f.write_all(data))
        .map_err(|e| format!("{}: {e}", path.display()))
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Geotagged {
    pub written: usize,
    pub failed: Vec<(PathBuf, String)>,
}

impl GeotagPlan {
    /// Write tagged copies, `positions.csv` and `positions.kml` into `out`, which must not be the photo folder.
    /// Existing files are never replaced. `progress` gets (done, total); returning false stops.
    pub fn write(
        &self,
        out: &Path,
        progress: &dyn Fn(usize, usize) -> bool,
    ) -> Result<Geotagged, String> {
        if self.tagged.is_empty() {
            return Err("No photo has a position: nothing to write".into());
        }
        let fail = |e: std::io::Error| format!("{}: {e}", out.display());
        fs::create_dir_all(out).map_err(fail)?;
        let target = out.canonicalize().map_err(fail)?;
        for t in &self.tagged {
            let source = t.photo.parent().map(|p| {
                if p.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    p
                }
            });
            if source.and_then(|p| p.canonicalize().ok()).as_ref() == Some(&target) {
                return Err("The output folder is the photo folder: choose another one, the originals stay untouched".into());
            }
        }
        let existing: Vec<String> = self
            .tagged
            .iter()
            .map(|t| name_of(&t.photo))
            .chain(["positions.csv".into(), "positions.kml".into()])
            .filter(|n| target.join(n).symlink_metadata().is_ok())
            .collect();
        if let Some(first) = existing.first() {
            return Err(format!(
                "{} already exists in the output folder ({} files in all): choose an empty folder",
                first,
                existing.len()
            ));
        }
        let mut done = Geotagged {
            written: 0,
            failed: Vec::new(),
        };
        for (i, t) in self.tagged.iter().enumerate() {
            if !progress(i, self.tagged.len()) {
                return Err(format!("Cancelled after {} photos", done.written));
            }
            let position = Position {
                lat: t.at.lat,
                lon: t.at.lon,
                alt: t.at.alt,
                heading: t.at.yaw,
                utc: t.at.utc,
            };
            let result = read_photo(&t.photo)
                .and_then(|d| exif::with_gps(&d, &position))
                .and_then(|d| create_new(&target.join(name_of(&t.photo)), &d));
            match result {
                Ok(()) => done.written += 1,
                Err(e) => done.failed.push((t.photo.clone(), e)),
            }
        }
        create_new(&target.join("positions.csv"), self.csv().as_bytes())?;
        create_new(&target.join("positions.kml"), self.kml().as_bytes())?;
        progress(self.tagged.len(), self.tagged.len());
        Ok(done)
    }

    pub fn csv(&self) -> String {
        let n = |v: Option<f64>, d: usize| v.map(|v| format!("{v:.d$}")).unwrap_or_default();
        let mut out = String::from(
            "photo,time_utc_s,latitude,longitude,altitude_amsl_m,altitude_rel_m,roll_deg,pitch_deg,yaw_deg,residual_s\n",
        );
        for t in &self.tagged {
            let name = name_of(&t.photo).replace('"', "\"\"");
            // A name starting like a formula must stay text in a spreadsheet.
            let guard = if name.starts_with(['=', '+', '-', '@']) {
                "'"
            } else {
                ""
            };
            out.push_str(&format!(
                "\"{guard}{name}\",{},{:.7},{:.7},{},{},{},{},{},{}\n",
                n(t.at.utc, 3),
                t.at.lat,
                t.at.lon,
                n(t.at.alt, 2),
                n(t.at.rel_alt, 2),
                n(t.at.roll, 2),
                n(t.at.pitch, 2),
                n(t.at.yaw, 2),
                n(t.residual, 2),
            ));
        }
        out
    }

    /// Camera positions, each with an arrow along the heading and the attitude in its description.
    pub fn kml(&self) -> String {
        let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<kml xmlns=\"http://www.opengis.net/kml/2.2\">\n<Document>\n<name>Photos</name>\n");
        for t in &self.tagged {
            let a = &t.at;
            let n = |v: Option<f64>| v.map(|v| format!("{v:.1}")).unwrap_or_else(|| "-".into());
            out.push_str(&format!(
                "<Placemark><name>{}</name><description>roll {} pitch {} yaw {}</description><Style><IconStyle><heading>{:.0}</heading><Icon><href>http://maps.google.com/mapfiles/kml/shapes/arrow.png</href></Icon></IconStyle></Style><Point><altitudeMode>{}</altitudeMode><coordinates>{:.7},{:.7},{:.2}</coordinates></Point></Placemark>\n",
                crate::kml::escape(&name_of(&t.photo)),
                n(a.roll),
                n(a.pitch),
                n(a.yaw),
                // The arrow icon points south by itself.
                (a.yaw.unwrap_or(0.0) + 180.0).rem_euclid(360.0),
                if a.alt.is_some() { "absolute" } else { "clampToGround" },
                a.lon,
                a.lat,
                a.alt.unwrap_or(0.0),
            ));
        }
        out.push_str("</Document>\n</kml>\n");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exif::tests::photo;

    const BOOT_WEEK: f64 = 2400.0;

    fn log(count: usize) -> DataflashLog {
        let mut s = String::from(
            "FMT, 128, 89, FMT, BBnNZ, Type,Length,Name,Format,Columns\n\
             FMT, 1, 48, CAM, QBHIHffffffff, TimeUS,I,Img,GPSTime,GPSWeek,Lat,Lng,Alt,RelAlt,GPSAlt,R,P,Y\n",
        );
        // Uneven gaps, so that only one clock offset fits.
        let mut t = 100.0;
        for i in 0..count {
            t += 4.0 + (i * i % 7) as f64;
            s += &format!(
                "CAM, {}, 0, {i}, {}, {BOOT_WEEK}, {}, 149.0, 600, 30, 600, 1, 2, 90\n",
                (t * 1e6) as u64,
                (t * 1000.0) as u64,
                -35.0 - i as f64 * 1e-4,
            );
        }
        DataflashLog::from_bytes(s.into_bytes()).unwrap()
    }

    fn stamp(utc: f64) -> String {
        let (y, m, d) = crate::exif::civil_from_days((utc as i64).div_euclid(86400));
        let s = (utc as i64).rem_euclid(86400);
        format!(
            "{y:04}:{m:02}:{d:02} {:02}:{:02}:{:02}",
            s / 3600,
            s / 60 % 60,
            s % 60
        )
    }

    fn folder(name: &str, times: &[f64]) -> PathBuf {
        let d = std::env::temp_dir().join(format!("typhon-geotag-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        for (i, t) in times.iter().enumerate() {
            fs::write(d.join(format!("IMG_{i:03}.JPG")), photo(&stamp(*t))).unwrap();
        }
        d
    }

    #[test]
    fn offset_is_found_and_originals_stay() {
        let log = log(12);
        let utc: Vec<f64> = log
            .camera_events()
            .1
            .iter()
            .map(|e| e.utc.unwrap())
            .collect();
        // Camera clock an hour and 7 s ahead; the third photo is missing and one is extra.
        let mut times: Vec<f64> = utc.iter().map(|t| t + 3607.0).collect();
        times.remove(2);
        times.push(times[10] + 500.0);
        times.push(times[10] + 600.0);
        let dir = folder("a", &times);
        let plan = log.geotag_plan(&dir, Matching::Auto).unwrap();
        assert!((plan.offset.unwrap() - 3607.0).abs() < 1.0, "{plan:?}");
        assert_eq!(
            (
                plan.tagged.len(),
                plan.unmatched_photos.len(),
                plan.unused_events.clone()
            ),
            (11, 2, vec![2])
        );
        assert_eq!(plan.tagged[2].event, Some(3));
        assert!(plan
            .write(&dir, &|_, _| true)
            .unwrap_err()
            .contains("originals"));
        let before = fs::read(dir.join("IMG_000.JPG")).unwrap();
        let out = dir.join("tagged");
        let done = plan.write(&out, &|_, _| true).unwrap();
        assert_eq!((done.written, done.failed.len()), (11, 0));
        assert_eq!(fs::read(dir.join("IMG_000.JPG")).unwrap(), before);
        assert!(fs::read(out.join("IMG_000.JPG")).unwrap().len() > before.len());
        assert_eq!(
            fs::read_to_string(out.join("positions.csv"))
                .unwrap()
                .lines()
                .count(),
            12
        );
        // A second run does not replace anything.
        assert!(plan
            .write(&out, &|_, _| true)
            .unwrap_err()
            .contains("already exists"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn order_and_given_offset() {
        let log = log(5);
        let utc: Vec<f64> = log
            .camera_events()
            .1
            .iter()
            .map(|e| e.utc.unwrap())
            .collect();
        // A camera set to nonsense.
        let dir = folder("b", &utc.iter().map(|t| t - 86400.0).collect::<Vec<_>>());
        let plan = log.geotag_plan(&dir, Matching::Auto).unwrap();
        assert_eq!(plan.tagged.len(), 5);
        assert!(plan.method.contains("order"));
        let plan = log.geotag_plan(&dir, Matching::Offset(-86400.0)).unwrap();
        assert_eq!(plan.tagged.len(), 5);
        assert_eq!(
            log.geotag_plan(&dir, Matching::Offset(0.0))
                .unwrap()
                .tagged
                .len(),
            0
        );
        fs::write(dir.join("broken.jpg"), b"not a picture").unwrap();
        assert!(log
            .geotag_plan(&dir, Matching::Auto)
            .unwrap()
            .notes
            .iter()
            .any(|n| n.contains("broken")));
        fs::remove_dir_all(dir).unwrap();
    }
}
