//! What the Logs page computes away from the main thread: opened logs, plot signals with statistics, exports.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use typhon_logs::{DataflashLog, Expression, MessageInfo, Param, ParamChange, Tlog, TrackPoint};
use typhon_widgets::{Axis, EventMarker, Level, LogSeries, ModeBand};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind { Mode, Error, Event, Text, Param }
/// One line of the event list.
#[derive(Debug, Clone)]
pub struct Moment { pub time: Option<f64>, pub kind: Kind, pub text: String, pub level: Level }

pub struct Open {
    pub path: PathBuf, pub log: Arc<DataflashLog>, /// First and last time, seconds since boot.
    pub range: (f64, f64), pub messages: Vec<MessageInfo>, pub bands: Vec<ModeBand>, pub markers: Vec<EventMarker>, pub moments: Vec<Moment>, pub track: Vec<TrackPoint>, pub params: Vec<Param>, pub changes: Vec<ParamChange>, pub firmware: Option<String>, pub start_utc: Option<f64>,
}
impl Open {
    pub fn load(path: &Path) -> Result<Self, String> {
        let log = DataflashLog::open(path).map_err(|e| e.to_string())?; let range = log.time_range().filter(|r| r.1 > r.0).ok_or("this file has no log messages with a time")?;
        let modes = log.modes(); let mut bands: Vec<ModeBand> = vec![]; let mut moments = vec![]; let mut markers = vec![];
        for m in &modes { moments.push(Moment { time: m.time, kind: Kind::Mode, text: match m.reason { Some(r) => format!("{} ({r})", m.name), None => m.name.clone() }, level: Level::Unknown }); let Some(t) = m.time else { continue }; if let Some(b) = bands.last_mut() { b.end = t; } bands.push(ModeBand { start: t, end: range.1, label: m.name.clone(), color_index: m.number.unwrap_or(0).clamp(0, 1000) as usize }); }
        for e in log.errors() { let l = if e.resolved { Level::Ok } else { Level::Danger }; let text = format!("{}: {}", e.subsystem_name, e.description); if let Some(time) = e.time { markers.push(EventMarker { time, label: text.clone(), level: l }); } moments.push(Moment { time: e.time, kind: Kind::Error, text, level: l }); }
        for e in log.events() { if let Some(time) = e.time { if markers.len() < 2000 { markers.push(EventMarker { time, label: e.name.clone(), level: Level::Unknown }); } } moments.push(Moment { time: e.time, kind: Kind::Event, text: e.name, level: Level::Unknown }); }
        for m in log.messages() { moments.push(Moment { time: m.time, kind: Kind::Text, text: m.text.chars().filter(|c| !c.is_control()).collect(), level: Level::Unknown }); }
        let changes = log.param_changes(); for c in &changes { moments.push(Moment { time: c.time, kind: Kind::Param, text: format!("{} {} → {}", c.name, c.old, c.new), level: Level::Unknown }); }
        moments.sort_by(|a, b| a.time.unwrap_or(f64::NEG_INFINITY).total_cmp(&b.time.unwrap_or(f64::NEG_INFINITY)));
        let messages = log.message_types().into_iter().filter(|m| m.count > 0).collect(); let track = log.gps_track(None);
        Ok(Self { path: path.into(), range, messages, bands, markers, moments, track, params: log.params(), changes, firmware: log.firmware(), start_utc: log.start_utc(), log: Arc::new(log) })
    }
}

/// Mean and deviation of any span at once, from running sums.
pub struct Sums { t: Vec<f64>, base: f64, sum: Vec<f64>, square: Vec<f64> }
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stats { pub n: usize, pub mean: f64, pub std: f64 }
impl Sums {
    fn new(d: &[(f64, f64)]) -> Self {
        // Taking the overall mean off first keeps the difference of two large sums accurate.
        let base = if d.is_empty() { 0.0 } else { d.iter().map(|x| x.1).sum::<f64>() / d.len() as f64 }; let (mut a, mut b) = (0.0, 0.0); let (mut sum, mut square) = (Vec::with_capacity(d.len() + 1), Vec::with_capacity(d.len() + 1)); sum.push(0.0); square.push(0.0);
        for (_, v) in d { let v = v - base; a += v; b += v * v; sum.push(a); square.push(b); } Self { t: d.iter().map(|x| x.0).collect(), base, sum, square }
    }
    pub fn over(&self, t0: f64, t1: f64) -> Option<Stats> { let a = self.t.partition_point(|t| *t < t0); let b = self.t.partition_point(|t| *t <= t1); if b <= a { return None; } let n = (b - a) as f64; let m = (self.sum[b] - self.sum[a]) / n; let v = ((self.square[b] - self.square[a]) / n - m * m).max(0.0); Some(Stats { n: b - a, mean: m + self.base, std: v.sqrt() }) }
}
/// A plotted signal.
pub struct Signal { pub expr: String, pub unit: String, pub series: LogSeries, pub sums: Sums }
impl Signal {
    pub fn build(log: &DataflashLog, range: (f64, f64), expr: &str) -> Result<Self, String> {
        let expr = expr.trim(); let e = Expression::parse(expr).map_err(|e| e.to_string())?; let d = e.eval(log).map_err(|e| e.to_string())?; if d.is_empty() { return Err(format!("{expr} has no values in this log")); }
        let unit = unit_of(expr, &e, log); let sums = Sums::new(&d);
        // Empty samples at both ends of the log give every plot the same time axis.
        let (mut t, mut v) = (Vec::with_capacity(d.len() + 2), Vec::with_capacity(d.len() + 2)); if d[0].0 > range.0 { t.push(range.0); v.push(f64::NAN); } for (a, b) in &d { t.push(*a); v.push(*b); } if d[d.len() - 1].0 < range.1 { t.push(range.1); v.push(f64::NAN); }
        let series = LogSeries::new(expr, &unit, t, v).map_err(|e| format!("{expr}: {e}"))?; Ok(Self { expr: expr.into(), unit, series, sums })
    }
}
/// The unit is known for one field, and for sums and differences of equal units.
fn unit_of(src: &str, e: &Expression, log: &DataflashLog) -> String {
    let u: Vec<_> = e.signals().map(|(m, _, f)| log.unit(m, f).unwrap_or("")).collect(); let plain = u.len() == 1 && !src.contains(['(', '*', '/', '^', '%']); let linear = !src.contains(['*', '/', '^', '%']) && (!src.contains('(') || src.starts_with("abs(") || src.starts_with("wrap"));
    let t = if plain || (linear && u.windows(2).all(|w| w[0] == w[1])) { u.first().copied().unwrap_or("") } else { "" }; match t { "degheading" => "deg".into(), t => t.into() }
}
/// Whether every field an expression needs is in the log.
pub fn available(log: &DataflashLog, expr: &str) -> bool { Expression::parse(expr).is_ok_and(|e| e.signals().all(|(m, i, f)| log.message_info(m).is_some_and(|x| x.count > 0 && x.fields.iter().any(|g| g.name == f && g.numeric) && i.is_none_or(|i| x.instances.iter().any(|n| n.0 == i))))) }

pub struct Preset { pub name: &'static str, /// Plots from top to bottom; each entry lists names from different firmware versions, first match wins.
    pub panes: &'static [&'static [&'static [&'static str]]] }
pub const PRESETS: &[Preset] = &[
    Preset { name: "Attitude tracking", panes: &[&[&["ATT.DesRoll"], &["ATT.Roll"]], &[&["ATT.DesPitch"], &["ATT.Pitch"]], &[&["ATT.DesYaw", "ATT.NavYaw"], &["ATT.Yaw"]]] },
    Preset { name: "Rate tracking", panes: &[&[&["RATE.RDes"], &["RATE.R"]], &[&["RATE.PDes"], &["RATE.P"]], &[&["RATE.YDes"], &["RATE.Y"]]] },
    Preset { name: "Vibration", panes: &[&[&["VIBE.VibeX"], &["VIBE.VibeY"], &["VIBE.VibeZ"]], &[&["VIBE.Clip", "VIBE.Clip0"], &["VIBE.Clip1"], &["VIBE.Clip2"]]] },
    Preset { name: "Battery", panes: &[&[&["BAT.Volt", "CURR.Volt"], &["BAT.Curr", "CURR.Curr"]], &[&["BAT.CurrTot", "CURR.CurrTot"], &["BAT.RemPct"]], &[&["POWR.Vcc"]]] },
    Preset { name: "Altitude", panes: &[&[&["CTUN.DAlt", "TECS.hdem"], &["CTUN.Alt", "TECS.h"], &["BARO.Alt"], &["RFND.Dist"]], &[&["CTUN.DCRt", "TECS.dhdem"], &["CTUN.CRt", "TECS.dh"], &["CTUN.ThO", "CTUN.ThrOut"]]] },
    Preset { name: "EKF", panes: &[&[&["XKF4.SV", "NKF4.SV"], &["XKF4.SP", "NKF4.SP"], &["XKF4.SH", "NKF4.SH"], &["XKF4.SM", "NKF4.SM"]], &[&["XKF3.IVN", "NKF3.IVN"], &["XKF3.IVE", "NKF3.IVE"], &["XKF3.IVD", "NKF3.IVD"]]] },
    Preset { name: "Compass", panes: &[&[&["MAG.MagX"], &["MAG.MagY"], &["MAG.MagZ"]], &[&["sqrt(MAG.MagX^2+MAG.MagY^2+MAG.MagZ^2)"], &["CTUN.ThO", "CTUN.ThrOut", "BAT.Curr"]]] },
    Preset { name: "GPS", panes: &[&[&["GPS.NSats"], &["GPS.HDop"]], &[&["GPS.Spd"], &["GPA.HAcc"]]] },
    Preset { name: "RC input", panes: &[&[&["RCIN.C1"], &["RCIN.C2"], &["RCIN.C3"], &["RCIN.C4"]], &[&["RCIN.C5"], &["RCIN.C6"], &["RCIN.C7"], &["RCIN.C8"]]] },
    Preset { name: "Motor outputs", panes: &[&[&["RCOU.C1"], &["RCOU.C2"], &["RCOU.C3"], &["RCOU.C4"]], &[&["RCOU.C5"], &["RCOU.C6"], &["RCOU.C7"], &["RCOU.C8"]]] },
];
impl Preset { /// The plots this log can fill.
    pub fn resolve(&self, log: &DataflashLog) -> Vec<Vec<&'static str>> { self.panes.iter().map(|p| p.iter().filter_map(|a| a.iter().copied().find(|e| available(log, e))).collect::<Vec<_>>()).filter(|p| !p.is_empty()).collect() } }
/// The preset that shows what an automatic check looked at.
pub fn preset_for(check: &str) -> Option<&'static Preset> { let n = match check { "Vibration" => "Vibration", "Compass" => "Compass", "GPS" => "GPS", "Battery" => "Battery", "EKF" => "EKF", "Motor balance" => "Motor outputs", "Attitude tracking" => "Attitude tracking", "Log end" => "Altitude", _ => return None }; PRESETS.iter().find(|p| p.name == n) }
/// Left for the first unit, right for a second one.
pub fn pick_axis(have: &[(String, Axis)], unit: &str) -> Axis { match have.iter().find(|h| h.0 == unit) { Some(h) => h.1, None if have.is_empty() || have.iter().any(|h| h.1 == Axis::Right) => Axis::Left, None => Axis::Right } }

pub fn plotted_csv(s: &[Arc<Signal>], t0: f64, t1: f64) -> String {
    // The densest signal gives the lines; the others hold the value nearest in time.
    let Some(base) = s.iter().max_by_key(|s| s.sums.t.len()) else { return String::new() }; let mut o = String::from("time_s"); for x in s { o += &format!(",\"{}\"", x.expr); } o.push('\n');
    for t in base.sums.t.iter().filter(|t| **t >= t0 && **t <= t1) { o += &format!("{t:.6}"); for x in s { o.push(','); if let Some((_, v)) = x.series.nearest(*t, 1.0) { o += &v.to_string(); } } o.push('\n'); } o
}
fn stamp(u: f64) -> String { let s = u as i64; let (d, r) = (s.div_euclid(86400), s.rem_euclid(86400)); let z = d + 719468; let era = z.div_euclid(146097); let doe = z.rem_euclid(146097); let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); let mp = (5 * doy + 2) / 153; let (day, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 }); let y = yoe + era * 400 + (m <= 2) as i64; format!("{y:04}-{m:02}-{day:02}T{:02}:{:02}:{:06.3}Z", r / 3600, r / 60 % 60, (r % 60) as f64 + u.fract()) }
pub fn track_kml(name: &str, t: &[TrackPoint]) -> String { let c: String = t.iter().map(|p| format!("{:.7},{:.7},{:.2} ", p.lon, p.lat, p.alt.unwrap_or(0.0))).collect(); format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<kml xmlns=\"http://www.opengis.net/kml/2.2\"><Document><name>{0}</name><Style id=\"t\"><LineStyle><color>ff47d4ff</color><width>3</width></LineStyle></Style><Placemark><name>{0}</name><styleUrl>#t</styleUrl><LineString><altitudeMode>absolute</altitudeMode><coordinates>{c}</coordinates></LineString></Placemark></Document></kml>\n", escape(name)) }
/// `boot`: UTC of boot, if the log knows it.
pub fn track_gpx(name: &str, t: &[TrackPoint], boot: Option<f64>) -> String { let c: String = t.iter().map(|p| format!("<trkpt lat=\"{:.7}\" lon=\"{:.7}\">{}{}</trkpt>\n", p.lat, p.lon, p.alt.map(|a| format!("<ele>{a:.2}</ele>")).unwrap_or_default(), boot.map(|b| format!("<time>{}</time>", stamp(b + p.time))).unwrap_or_default())).collect(); format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<gpx version=\"1.1\" creator=\"Typhon\" xmlns=\"http://www.topografix.com/GPX/1/1\"><trk><name>{}</name><trkseg>\n{c}</trkseg></trk></gpx>\n", escape(name)) }
fn escape(s: &str) -> String { s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;") }

pub struct Counted { pub path: PathBuf, pub rows: Vec<(u8, u8, u32, usize)>, pub seconds: f64, pub start_us: u64, pub skipped: u64 }
pub fn count_tlog(path: &Path) -> Result<Counted, String> {
    let l = Tlog::open(path).map_err(|e| e.to_string())?; let mut n: BTreeMap<(u8, u8, u32), usize> = BTreeMap::new(); let (mut a, mut b) = (u64::MAX, 0); let mut it = l.iter(); for r in it.by_ref() { *n.entry((r.sysid, r.compid, r.msgid)).or_default() += 1; a = a.min(r.time_us); b = b.max(r.time_us); }
    if n.is_empty() { return Err("no MAVLink messages in this file".into()); } Ok(Counted { path: path.into(), rows: n.into_iter().map(|((s, c, m), n)| (s, c, m, n)).collect(), seconds: (b - a) as f64 / 1e6, start_us: a, skipped: it.skipped_bytes() })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn log() -> DataflashLog { let mut s = String::from("FMT, 128, 89, FMT, BBnNZ, Type,Length,Name,Format,Columns\nFMT, 1, 19, ATT, Qff, TimeUS,DesRoll,Roll\n"); for i in 0..1000 { s += &format!("ATT, {}, {}, {}\n", 1_000_000 + i * 10_000, i as f64, 5.0); } DataflashLog::from_bytes(s.into_bytes()).unwrap() }
    #[test] fn signal_statistics() { let l = log(); let s = Signal::build(&l, (0.0, 20.0), "ATT.DesRoll").unwrap(); assert_eq!(s.series.span(), Some((0.0, 20.0))); let x = s.sums.over(1.0, 1.02).unwrap(); assert_eq!(x.n, 3); assert!((x.mean - 1.0).abs() < 1e-9 && (x.std - (2.0f64 / 3.0).sqrt()).abs() < 1e-6); assert!(s.sums.over(15.0, 16.0).is_none()); assert!(Signal::build(&l, (0.0, 20.0), "ATT.Nope").is_err()); assert!(Signal::build(&l, (0.0, 20.0), "ATT.").is_err()); let c = plotted_csv(&[Arc::new(s)], 1.0, 1.02); assert_eq!(c.lines().count(), 4); }
    #[test] fn presets_need_their_fields() { let l = log(); assert_eq!(PRESETS[0].resolve(&l), vec![vec!["ATT.DesRoll", "ATT.Roll"]]); assert!(PRESETS[2].resolve(&l).is_empty()); for p in PRESETS { for e in p.panes.iter().flat_map(|p| p.iter()).flat_map(|a| a.iter()) { assert!(Expression::parse(e).is_ok(), "{e}"); } } }
    #[test] fn axes() { assert_eq!(pick_axis(&[], "V"), Axis::Left); let h = [("V".to_string(), Axis::Left)]; assert_eq!(pick_axis(&h, "A"), Axis::Right); assert_eq!(pick_axis(&h, "V"), Axis::Left); }
    #[test] fn exports() { let t = [TrackPoint { time: 1.0, lat: -35.0, lon: 149.0, alt: Some(600.0) }]; assert!(track_kml("a&b", &t).contains("149.0000000,-35.0000000,600.00")); assert!(track_gpx("x", &t, Some(1_000_000_000.0)).contains("2001-09-09T01:46:41.000Z")); }
}
