//! What the Params page knows, without any widgets: rows, documentation, staged edits, filtering, files.
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use typhon_core::{params::format_value, Param, Vehicle, VehicleClass, VehicleId, VehicleState};
use typhon_firmware::manifest::Vehicle as Kind;
use typhon_firmware::pdef::{ParamDb, ParamMeta};

pub struct Docs { pub db: ParamDb, pub kind: Kind, /// Which text this is, for the user.
    pub note: String }

#[derive(Debug, Clone, PartialEq)]
pub enum Origin { Vehicle(VehicleId), File(PathBuf) }
#[derive(Debug, Clone, PartialEq)]
pub struct Row { pub name: String, pub value: f32, pub default: Option<f32> }
#[derive(Debug, Clone, PartialEq)]
pub struct Staged { pub value: f32, /// Why the last attempt to write it failed.
    pub error: Option<String> }
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Filter { pub query: String, pub group: Option<String>, pub changed: bool, pub staged: bool, pub favourites: bool }


pub struct Model { pub origin: Origin, pub rows: Vec<Row>, pub docs: Option<Rc<Docs>>, pub staged: BTreeMap<String, Staged>, /// Written, but used only after a restart.
    pub reboot: BTreeSet<String>, /// Appeared since the first download.
    pub fresh: BTreeSet<String> }

/// Equal within what the 32-bit wire format and text files can express.
pub fn same(a: f32, b: f32) -> bool { a == b || (a - b).abs() <= (a.abs().max(b.abs()) * 1e-6) }
/// f32 to the f64 with the same short decimal text: 0.1 and not 0.10000000149.
pub fn short(v: f32) -> f64 { v.to_string().parse().unwrap_or(v as f64) }

impl Model {
    pub fn new(origin: Origin) -> Self { Self { origin, rows: vec![], docs: None, staged: Default::default(), reboot: Default::default(), fresh: Default::default() } }
    /// Take new values. Names that were not there before are remembered as fresh, except on the first load.
    pub fn set_params(&mut self, p: &BTreeMap<String, Param>) {
        if !self.rows.is_empty() { let old: HashSet<&str> = self.rows.iter().map(|r| r.name.as_str()).collect(); let new: Vec<String> = p.keys().filter(|k| !old.contains(k.as_str())).cloned().collect(); drop(old); self.fresh.extend(new); }
        self.rows = p.iter().map(|(k, v)| Row { name: k.clone(), value: v.value, default: v.default }).collect(); self.drop_done();
    }
    pub fn set_file(&mut self, v: &BTreeMap<String, f64>) { self.rows = v.iter().map(|(k, v)| Row { name: k.clone(), value: *v as f32, default: None }).collect(); }
    /// Staged values the vehicle already has are not changes.
    fn drop_done(&mut self) { let rows = std::mem::take(&mut self.rows); self.staged.retain(|n, s| s.error.is_some() || !rows.binary_search_by(|r| r.name.as_str().cmp(n)).is_ok_and(|i| same(rows[i].value, s.value))); self.rows = rows; }
    pub fn find(&self, name: &str) -> Option<usize> { self.rows.binary_search_by(|r| r.name.as_str().cmp(name)).ok() }
    pub fn row(&self, name: &str) -> Option<&Row> { self.find(name).map(|i| &self.rows[i]) }
    pub fn meta(&self, name: &str) -> Option<&ParamMeta> { self.docs.as_ref()?.db.get(name) }
    /// The staged value if there is one, else the current one.
    pub fn shown(&self, name: &str) -> Option<f32> { self.staged.get(name).map(|s| s.value).or_else(|| self.row(name).map(|r| r.value)) }
    /// Stage a value; staging the current value takes the edit back.
    pub fn stage(&mut self, name: &str, value: f32) { if self.row(name).is_some_and(|r| same(r.value, value)) { self.staged.remove(name); } else { self.staged.insert(name.into(), Staged { value, error: None }); } }
    pub fn changed(r: &Row) -> bool { r.default.is_some_and(|d| !same(d, r.value)) }
    /// Rows to show, in order. With a search the best match comes first.
    pub fn view(&self, f: &Filter, favourites: &BTreeSet<String>) -> Vec<usize> {
        let keep = |i: &usize| { let r = &self.rows[*i]; (!f.changed || Self::changed(r)) && (!f.staged || self.staged.contains_key(&r.name)) && (!f.favourites || favourites.contains(&r.name)) && f.group.as_ref().is_none_or(|g| in_group(&r.name, g)) };
        let q = f.query.trim(); if q.is_empty() { return (0..self.rows.len()).filter(keep).collect(); }
        let up = q.to_uppercase().replace([' ', '-'], "_"); let mut seen = HashSet::new(); let mut out = vec![];
        if q.contains('*') { return (0..self.rows.len()).filter(|i| glob(&up, &self.rows[*i].name)).filter(keep).collect(); }
        let mut add = |i: usize| if seen.insert(i) { out.push(i) };
        // Names first: that is what people type. Then the documentation.
        for (i, r) in self.rows.iter().enumerate() { if r.name.starts_with(&up) { add(i); } }
        for (i, r) in self.rows.iter().enumerate() { if r.name.contains(&up) { add(i); } }
        if q.len() > 1 { if let Some(d) = &self.docs { for m in d.db.search(q, usize::MAX) { if let Some(i) = self.find(&m.name) { add(i); } } } }
        out.into_iter().filter(keep).collect()
    }
    /// Values for a file. Staged edits are part of an offline file but not of a vehicle.
    pub fn values(&self, with_staged: bool) -> BTreeMap<String, f64> {
        let mut m: BTreeMap<String, f64> = self.rows.iter().map(|r| (r.name.clone(), short(r.value))).collect();
        if with_staged { m.extend(self.staged.iter().map(|(k, s)| (k.clone(), short(s.value)))); } m
    }
    /// Differences to a file, and why a value should not be copied, if so.
    pub fn compare(&self, file: &BTreeMap<String, f64>) -> Vec<Diff> {
        typhon_plan::files::diff_params(&self.values(false), file).into_iter().map(|d| {
            let m = self.meta(&d.name);
            let skip = match m { Some(m) if m.read_only => Some("read-only"), Some(m) if m.calibration => Some("sensor calibration"), Some(m) if m.volatile => Some("changes by itself"), None if self.docs.is_none() => Some("no documentation"), _ => None };
            Diff { name: d.name, here: d.left, file: d.right, skip }
        }).collect()
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct Diff { pub name: String, pub here: Option<f64>, pub file: Option<f64>, pub skip: Option<&'static str> }
impl Diff { /// Whether loading the file changes this one.
    pub fn loads(&self, all: bool) -> bool { self.file.is_some() && (all || self.skip.is_none()) } }

fn glob(p: &str, t: &str) -> bool { let mut parts = p.split('*'); let first = parts.next().unwrap_or(""); let Some(mut r) = t.strip_prefix(first) else { return false }; let v: Vec<_> = parts.collect(); for (i, q) in v.iter().enumerate() { if i + 1 == v.len() { return r.ends_with(q); } match r.find(q) { Some(x) => r = &r[x + q.len()..], None => return false } } true }

/// `SERVO1_MIN` belongs to `SERVO` and there to `SERVO1`; `ATC_RAT_RLL_P` to `ATC` and `ATC_RAT`.
pub fn group_of(name: &str) -> (String, String) {
    let mut t = name.split('_'); let a = t.next().unwrap_or(name); let b = t.next(); let c = t.next(); let base = a.trim_end_matches(|c: char| c.is_ascii_digit());
    let top = if base.is_empty() { a } else { base }; let sub = if top != a { a.to_string() } else if let (Some(b), Some(_)) = (b, c) { format!("{a}_{b}") } else { a.to_string() }; (top.into(), sub)
}
fn in_group(name: &str, g: &str) -> bool { let (t, s) = group_of(name); match g.split_once('/') { Some((a, b)) => a == t && b == s, None => g == t } }
#[allow(clippy::type_complexity)]
/// Groups with their subgroups and sizes.
pub fn groups<'a>(names: impl Iterator<Item = &'a str>) -> Vec<(String, usize, Vec<(String, usize)>)> {
    let mut m: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new(); for n in names { let (a, b) = group_of(n); *m.entry(a).or_default().entry(b).or_default() += 1; }
    m.into_iter().map(|(k, s)| { let n = s.values().sum(); let mut kids: Vec<_> = if n > 8 { s.into_iter().filter(|(_, c)| *c > 1).collect() } else { vec![] }; if kids.len() < 2 { kids.clear(); }
        kids.sort_by_key(|(k, _)| { let d = k.trim_start_matches(|c: char| !c.is_ascii_digit()); (d.parse::<u32>().unwrap_or(0), k.clone()) }); (k, n, kids) }).collect()
}
/// A number as people type it: decimal or 0x hexadecimal.
pub fn parse_value(t: &str) -> Result<f32, String> {
    let t = t.trim(); let v = if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) { u32::from_str_radix(h, 16).ok().map(|v| v as f32) } else { t.parse::<f32>().ok() };
    v.filter(|v| v.is_finite()).ok_or_else(|| if t.is_empty() { "enter a number".into() } else { format!("'{t}' is not a number") })
}
/// Meaning of a value: the name of an option, or the bits that are set.
pub fn meaning(m: &ParamMeta, v: f32) -> String {
    if !m.bitmask.is_empty() && (m.value_name(v as f64).is_none() || v > 0.0) { let b = m.bit_names(v as f64); return if b.is_empty() { "none".into() } else { b.join(", ") }; }
    m.value_name(v as f64).unwrap_or("").to_string()
}
pub fn set_bit(v: f32, bit: u8, on: bool) -> f32 { let b = 1i64 << bit.min(62); let i = v as i64; (if on { i | b } else { i & !b }) as f32 }
pub fn doubts(m: &ParamMeta, v: f32) -> String { m.validate(short(v)).iter().map(|i| i.to_string()).collect::<Vec<_>>().join("; ") }

pub fn docs_kind(s: &VehicleState) -> Option<Kind> { Some(match s.class { VehicleClass::Copter if s.mav_type == 4 => Kind::Heli, VehicleClass::Copter => Kind::Copter, VehicleClass::Plane => Kind::Plane, VehicleClass::Rover => Kind::Rover, VehicleClass::Sub => Kind::Sub, VehicleClass::Tracker => Kind::Tracker, VehicleClass::Unknown => return None }) }
/// Guess the vehicle type of a parameter file from names only one firmware has.
pub fn guess_kind<'a>(names: impl Iterator<Item = &'a str>) -> Kind {
    let mut k = Kind::Copter; for n in names { match n { "H_RSC_MODE" | "H_SW_TYPE" => return Kind::Heli, "TRIM_ARSPD_CM" | "AIRSPEED_CRUISE" | "RLL2SRV_TCONST" | "Q_ENABLE" => k = Kind::Plane, "CRUISE_SPEED" | "ATC_STR_RAT_P" => k = Kind::Rover, "JS_GAIN_DEFAULT" => k = Kind::Sub, "YAW2SRV_P" => k = Kind::Tracker, _ => {} } } k
}

pub struct Written { pub done: Vec<(String, f32)>, pub failed: Vec<(String, String)>, pub params: BTreeMap<String, Param>, pub appeared: usize }
/// Write values one by one, each read back. Switches that make other parameters appear go first, then the list is
/// fetched again, so values that belong to a feature being enabled are written too. Blocking.
pub fn write_all(v: &Vehicle, mut todo: Vec<(String, f32)>, stop: &AtomicBool, progress: &dyn Fn(usize, usize)) -> Written {
    let total = todo.len(); let before = v.params(); let mut known = before.clone(); let (mut done, mut failed) = (vec![], vec![]); let mut lost = 0;
    let enables = |n: &str| ["_ENABLE", "_ENABLED", "_EN", "_TYPE", "_MONITOR", "_PROTOCOL"].iter().any(|s| n.ends_with(s));
    todo.sort_by_key(|(n, _)| (!enables(n), n.clone()));
    loop {
        let (now, later): (Vec<_>, Vec<_>) = todo.into_iter().partition(|(n, _)| known.is_empty() || known.contains_key(n)); let had = now.len();
        for (n, x) in now {
            if stop.load(Relaxed) { failed.push((n, "not sent: stopped".to_string())); continue; }
            // A dead link would cost seconds per value.
            if lost >= 2 { failed.push((n, "not sent: the vehicle stopped answering".to_string())); continue; }
            match v.set_param(&n, x) { Ok(y) => { lost = 0; done.push((n, y)) } Err(e) => { lost = if matches!(e, typhon_core::Error::Timeout(_)) { lost + 1 } else { 0 }; failed.push((n, e.to_string())) } } progress(done.len() + failed.len(), total);
        }
        todo = later; if had > 0 && lost < 2 { if let Ok(p) = v.fetch_params(&mut |_, _| true) { known = p; } }
        if todo.is_empty() || had == 0 || stop.load(Relaxed) { break; }
    }
    for (n, _) in todo { failed.push((n, "this vehicle has no such parameter; it may appear after a reboot".into())); }
    let appeared = known.keys().filter(|k| !before.contains_key(*k)).count(); Written { done, failed, params: known, appeared }
}
pub fn text(v: Option<f64>) -> String { v.map(|v| format_value(v as f32)).unwrap_or_else(|| "–".into()) }

#[cfg(test)]
mod tests {
    use super::*;
    fn model(v: &[(&str, f32, f32)]) -> Model { let mut m = Model::new(Origin::File("x".into())); m.set_params(&v.iter().map(|(n, a, d)| (n.to_string(), Param { value: *a, default: Some(*d), ty: 9, index: None })).collect()); m }
    const XML: &str = r#"<?xml version="1.0"?><paramfile><vehicles><parameters name="ArduCopter">
<param humanName="Throttle failsafe" name="ArduCopter:FS_THR_ENABLE" documentation="What to do on radio loss" user="Standard"><values><value code="0">Off</value><value code="1">RTL</value></values></param>
<param humanName="Compass offset" name="ArduCopter:COMPASS_OFS_X" documentation="Offset" user="Advanced"><field name="Calibration">1</field></param>
</parameters></vehicles><libraries></libraries></paramfile>"#;
    fn docs() -> Rc<Docs> { Rc::new(Docs { db: ParamDb::parse(XML).unwrap(), kind: Kind::Copter, note: String::new() }) }
    #[test] fn filter_and_search() {
        let mut m = model(&[("ATC_RAT_RLL_P", 0.2, 0.1), ("FS_THR_ENABLE", 1.0, 1.0), ("SERVO1_MIN", 1000.0, 1000.0)]); m.docs = Some(docs()); let fav = ["SERVO1_MIN".to_string()].into(); let names = |f: Filter| m.view(&f, &fav).iter().map(|i| m.rows[*i].name.as_str()).collect::<Vec<_>>();
        assert_eq!(names(Filter { changed: true, ..Default::default() }), ["ATC_RAT_RLL_P"]); assert_eq!(names(Filter { favourites: true, ..Default::default() }), ["SERVO1_MIN"]);
        assert_eq!(names(Filter { query: "radio loss".into(), ..Default::default() }), ["FS_THR_ENABLE"]); assert_eq!(names(Filter { query: "atc rat".into(), ..Default::default() }), ["ATC_RAT_RLL_P"]); assert_eq!(names(Filter { query: "S*MIN".into(), ..Default::default() }), ["SERVO1_MIN"]);
        assert_eq!(names(Filter { group: Some("SERVO/SERVO1".into()), ..Default::default() }), ["SERVO1_MIN"]); assert!(names(Filter { query: "zzz".into(), ..Default::default() }).is_empty());
    }
    #[test] fn staging() {
        let mut m = model(&[("A", 1.0, 1.0), ("B", 2.0, 2.0)]); m.stage("A", 5.0); m.stage("B", 2.0); assert_eq!(m.staged.len(), 1); assert_eq!(m.shown("A"), Some(5.0)); m.stage("A", 1.0); assert!(m.staged.is_empty());
        m.stage("A", 7.0); let mut p: BTreeMap<String, Param> = [("A".to_string(), Param { value: 7.0, default: None, ty: 9, index: None })].into(); p.insert("C".into(), Param { value: 0.0, default: None, ty: 9, index: None }); m.set_params(&p); assert!(m.staged.is_empty()); assert_eq!(m.fresh.iter().collect::<Vec<_>>(), ["C"]);
    }
    #[test] fn compare_skips_calibration() {
        let mut m = model(&[("COMPASS_OFS_X", 1.0, 0.0), ("FS_THR_ENABLE", 1.0, 1.0)]); m.docs = Some(docs()); let d = m.compare(&[("COMPASS_OFS_X".to_string(), 9.0), ("FS_THR_ENABLE".to_string(), 0.0), ("NEW".to_string(), 1.0)].into());
        let l = |all| d.iter().filter(|d| d.loads(all)).map(|d| d.name.as_str()).collect::<Vec<_>>(); assert_eq!(l(false), ["FS_THR_ENABLE", "NEW"]); assert_eq!(l(true).len(), 3);
    }
    #[test] fn grouping() { assert_eq!(group_of("SERVO12_MIN"), ("SERVO".into(), "SERVO12".into())); assert_eq!(group_of("ATC_RAT_RLL_P"), ("ATC".into(), "ATC_RAT".into())); assert_eq!(group_of("RTL_ALT"), ("RTL".into(), "RTL".into()));
        let n: Vec<String> = (1..=10).flat_map(|i| [format!("SERVO{i}_MIN"), format!("SERVO{i}_MAX")]).collect(); let g = groups(n.iter().map(|s| s.as_str())); assert_eq!((g.len(), g[0].1), (1, 20)); assert_eq!((g[0].2[0].0.as_str(), g[0].2[9].0.as_str()), ("SERVO1", "SERVO10")); }
    #[test] fn values() { assert_eq!(parse_value(" 0x10 "), Ok(16.0)); assert!(parse_value("nan").is_err()); assert!(parse_value("1,5").is_err()); assert_eq!(set_bit(5.0, 1, true), 7.0); assert_eq!(set_bit(5.0, 0, false), 4.0); assert_eq!(short(0.1), 0.1); }
}
