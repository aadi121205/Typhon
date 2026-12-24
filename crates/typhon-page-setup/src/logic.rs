//! Rules and arithmetic behind the setup and tuning pages, without any widgets.
use std::collections::BTreeMap;
use typhon_core::{Param, VehicleClass, VehicleState};
use typhon_widgets::Level;

pub type Params = BTreeMap<String, Param>;

/// What the status dots are derived from.
pub struct Facts<'a> { pub class: VehicleClass, pub params: &'a Params, pub state: Option<&'a VehicleState> }
impl Facts<'_> {
    pub fn get(&self, name: &str) -> Option<f32> { self.params.get(name).map(|p| p.value) }
    pub fn first(&self, names: &[&str]) -> Option<f32> { names.iter().find_map(|n| self.get(n)) }
    pub fn has(&self, name: &str) -> bool { self.params.contains_key(name) }
    pub fn copter(&self) -> bool { self.class == VehicleClass::Copter }
    pub fn plane(&self) -> bool { self.class == VehicleClass::Plane }
    pub fn rover(&self) -> bool { self.class == VehicleClass::Rover }
    /// A plane with vertical lift motors.
    pub fn quadplane(&self) -> bool { self.plane() && self.get("Q_ENABLE").is_some_and(|v| v > 0.0) && self.has("Q_FRAME_CLASS") }
}

/// Switch position (0 to 5) for a pulse width, with ArduPilot's limits. None while there is no valid signal.
pub fn mode_slot(pwm: u16) -> Option<usize> {
    match pwm { 0..=900 | 2200.. => None, 901..=1230 => Some(0), 1231..=1360 => Some(1), 1361..=1490 => Some(2), 1491..=1620 => Some(3), 1621..=1749 => Some(4), _ => Some(5) }
}
pub const SLOT_RANGES: [&str; 6] = ["up to 1230", "1231–1360", "1361–1490", "1491–1620", "1621–1749", "1750 and up"];

/// Names of the six mode parameters and of the channel parameter.
pub fn mode_params(class: VehicleClass) -> (&'static str, &'static str) { if class == VehicleClass::Rover { ("MODE", "MODE_CH") } else { ("FLTMODE", "FLTMODE_CH") } }

// ---- Radio calibration

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChanCal { pub min: u16, pub max: u16, pub trim: u16 }
/// Extremes seen on each channel while the pilot moves everything.
#[derive(Clone, Debug, Default)]
pub struct RadioCapture { pub seen: Vec<Option<(u16, u16)>>, pub last: Vec<u16> }
/// Movement below this is noise or an untouched control.
pub const MOVED: u16 = 200;
impl RadioCapture {
    pub fn feed(&mut self, rc: &[u16]) {
        if self.seen.len() < rc.len() { self.seen.resize(rc.len(), None); }
        for (s, v) in self.seen.iter_mut().zip(rc).filter(|(_, v)| (800..=2200).contains(*v)) { *s = Some(s.map_or((*v, *v), |(a, b)| (a.min(*v), b.max(*v)))); }
        self.last = rc.to_vec();
    }
    pub fn moved(&self, i: usize) -> bool { self.seen.get(i).copied().flatten().is_some_and(|(a, b)| b - a >= MOVED) }
    /// Result per channel; None for channels that did not move and are left alone. `low_rest` is the throttle channel
    /// (from 0) of vehicles whose throttle rests at the bottom.
    pub fn result(&self, low_rest: Option<usize>) -> Vec<Option<ChanCal>> {
        (0..self.seen.len()).map(|i| { if !self.moved(i) { return None; } let (min, max) = self.seen[i]?; let trim = if low_rest == Some(i) { min } else { self.last.get(i).copied().unwrap_or(1500).clamp(min, max) }; Some(ChanCal { min, max, trim }) }).collect()
    }
    /// Problems in words. `sticks` are (name, channel from 0).
    pub fn problems(&self, sticks: &[(&str, usize)], low_rest: Option<usize>) -> Vec<String> {
        let mut v = vec![];
        for (name, i) in sticks {
            let Some((a, b)) = self.seen.get(*i).copied().flatten() else { v.push(format!("{name}: no signal on channel {}.", i + 1)); continue };
            if !self.moved(*i) { v.push(format!("{name}: channel {} did not move. Move the stick to both ends, or check the channel order.", i + 1)); continue; }
            if a > 1300 || b < 1700 { v.push(format!("{name}: only reached {a} to {b}. ArduPilot wants at least 1300 to 1700; raise the end points in the transmitter.")); }
            let rest = self.last.get(*i).copied().unwrap_or(0);
            if low_rest == Some(*i) { if rest > a + (b - a) / 10 { v.push(format!("{name}: is not at the bottom (now {rest}).")); } } else if (rest as i32 - (a as i32 + b as i32) / 2).abs() > (b - a) as i32 / 5 { v.push(format!("{name}: does not rest near the middle (now {rest}).")); }
        }
        v
    }
}
/// Stick position from -1 to 1 as the vehicle understands it.
pub fn stick(v: u16, min: f32, trim: f32, max: f32, reversed: bool) -> Option<f32> {
    if !(800..=2200).contains(&v) || max <= min { return None; }
    let v = v as f32; let x = if v >= trim { (v - trim) / (max - trim).max(1.0) } else { (v - trim) / (trim - min).max(1.0) }; Some(x.clamp(-1.0, 1.0) * if reversed { -1.0 } else { 1.0 })
}

// ---- Battery

/// New scale so that the shown value becomes the measured one. None when the result cannot be right.
pub fn recalibrate(old: f32, shown: f32, measured: f32) -> Option<f32> {
    if !(shown.is_finite() && measured.is_finite()) || shown <= 0.0 || measured <= 0.0 || old <= 0.0 { return None; }
    let k = measured / shown; if (0.1..=10.0).contains(&k) { Some((old * k * 1e4).round() / 1e4) } else { None }
}

// ---- Compass

/// Kind and bus of a compass from its device id.
pub fn compass_name(id: u32) -> String {
    let (bus, n, kind) = (id & 7, (id >> 3) & 31, (id >> 16) & 0xff);
    let k = match kind { 1 | 7 => "HMC5883", 2 => "LSM303D", 4 => "AK8963", 5 => "BMM150", 6 => "LSM9DS1", 8 => "LIS3MDL", 9 => "AK09916", 10 => "IST8310", 11 => "ICM20948", 12 => "MMC3416", 13 => "QMC5883L", 14 => "MAG3110", 15 => "Simulated", 16 => "IST8308", 17 | 18 => "RM3100", 19 => "MMC5983", 20 => "AK09918", 21 => "AK09915", 22 => "QMC5883P", 23 => "BMM350", 24 => "IIS2MDC", 25 => "LIS2MDL", _ => "" };
    match bus { 1 => format!("{} on I2C {n}", or(k, "Compass")), 2 => format!("{} on SPI {n}", or(k, "Compass")), 3 => format!("DroneCAN compass on CAN {}", n + 1), 4 => format!("Simulated compass {:x}", id >> 8), 5 => "MSP compass".into(), _ => format!("{} ({id})", or(k, "Compass")) }
}
fn or<'a>(a: &'a str, b: &'a str) -> &'a str { if a.is_empty() { b } else { a } }

/// Move entry `i` of a priority list up or down.
pub fn reorder(ids: &[u32], i: usize, up: bool) -> Vec<u32> { let mut v = ids.to_vec(); let j = if up { i.wrapping_sub(1) } else { i + 1 }; if i < v.len() && j < v.len() { v.swap(i, j); } v }

// ---- Motor layouts

/// Motors for a frame, or None for frames that are not drawn (helicopters, scripted frames ...).
pub fn layout(class: u8, kind: u8) -> Option<&'static [crate::frames_data::M]> {
    use crate::frames_data::LAYOUTS;
    LAYOUTS.iter().find(|l| l.0 == class && l.1 == kind).or_else(|| LAYOUTS.iter().find(|l| l.0 == class && l.1 == 255)).map(|l| l.2)
}
/// Letter used for a place in the test order.
pub fn motor_letter(order: u8) -> char { (b'A' + order.saturating_sub(1).min(25)) as char }

// ---- First tuning values

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Chemistry { LiPo, LiPoHv, LiIon }
impl Chemistry {
    pub const ALL: [Chemistry; 3] = [Chemistry::LiPo, Chemistry::LiPoHv, Chemistry::LiIon];
    pub fn name(self) -> &'static str { match self { Self::LiPo => "LiPo (4.2 V full, 3.3 V empty)", Self::LiPoHv => "LiPo HV (4.35 V full, 3.3 V empty)", Self::LiIon => "Li-ion (4.1 V full, 2.8 V empty)" } }
    /// Volts per cell when full and when empty.
    pub fn volts(self) -> (f64, f64) { match self { Self::LiPo => (4.2, 3.3), Self::LiPoHv => (4.35, 3.3), Self::LiIon => (4.1, 2.8) } }
}
/// Starting values for a multicopter from propeller diameter (inches) and battery, by the formulas of the "Setting the
/// aircraft up for tuning" page of the ArduPilot wiki and its spreadsheet. Only parameters the vehicle has are returned.
pub fn initial_params(prop: f64, cells: u32, chem: Chemistry, have: &dyn Fn(&str) -> bool) -> Vec<(String, f32, &'static str)> {
    let hundreds = |v: f64| v - v % 100.0; let gyro = (289.22 * prop.powf(-0.838)).round().max(20.0); let half = (gyro / 2.0).max(10.0);
    let acc_rp = hundreds(-2.613267 * prop.powi(3) + 343.39216 * prop.powi(2) - 15083.7121 * prop + 235771.0).max(10000.0); let acc_y = hundreds(-900.0 * prop + 36000.0).max(8000.0);
    let expo = ((0.15686 * prop.ln() + 0.23693) * 100.0).round() / 100.0; let (full, empty) = chem.volts(); let n = cells as f64;
    let q = if have("Q_A_RAT_RLL_P") { "Q_" } else { "" }; let (a, m) = if q.is_empty() { ("ATC", "MOT") } else { ("Q_A", "Q_M") };
    let mut v: Vec<(String, f64, &'static str)> = vec![];
    v.push(("INS_GYRO_FILTER".into(), gyro, "Bigger propellers vibrate at lower frequencies, so the filter goes lower")); v.push(("INS_ACCEL_FILTER".into(), 10.0, "Accelerometer filter for multicopters"));
    for ax in ["RLL", "PIT"] { v.push((format!("{a}_RAT_{ax}_FLTD"), half, "Half of the gyro filter")); v.push((format!("{a}_RAT_{ax}_FLTT"), half, "Half of the gyro filter")); v.push((format!("{a}_RAT_{ax}_FLTE"), 0.0, "Not used on roll and pitch")); }
    v.push((format!("{a}_RAT_YAW_FLTD"), 0.0, "Yaw normally has no D term")); v.push((format!("{a}_RAT_YAW_FLTE"), 2.0, "Yaw error filter")); v.push((format!("{a}_RAT_YAW_FLTT"), half, "Half of the gyro filter"));
    for (ax, x) in [("R", acc_rp), ("P", acc_rp), ("Y", acc_y)] { let old = format!("{a}_ACCEL_{ax}_MAX"); let why = "Bigger propellers change speed more slowly"; if have(&old) { v.push((old, x, why)); } else { v.push((format!("{a}_ACC_{ax}_MAX"), x / 100.0, why)); } }
    v.push((format!("{a}_THR_MIX_MAN"), 0.1, "Safe start value; raise it after tuning")); v.push((format!("{m}_THST_EXPO"), expo.min(0.8), "Thrust curve for this propeller size")); v.push((format!("{m}_THST_HOVER"), 0.2, "Low start value; the vehicle learns the real one in flight"));
    v.push((format!("{m}_BAT_VOLT_MAX"), full * n, "Full battery")); v.push((format!("{m}_BAT_VOLT_MIN"), empty * n, "Empty battery"));
    v.push(("BATT_ARM_VOLT".into(), (n - 1.0) * 0.1 + (empty + 0.3) * n, "Do not arm below this")); v.push(("BATT_LOW_VOLT".into(), (empty + 0.3) * n, "Low battery failsafe")); v.push(("BATT_CRT_VOLT".into(), (empty + 0.2) * n, "Critical battery failsafe"));
    v.into_iter().filter(|(k, _, _)| have(k)).map(|(k, x, w)| (k, ((x * 1000.0).round() / 1000.0) as f32, w)).collect()
}

// ---- Tuning

/// True for a change so large that it deserves a question: more than half up or down, or switching a gain on or off.
pub fn big_change(old: f32, new: f32) -> bool { if old == new { false } else if old == 0.0 { true } else { ((new - old) / old).abs() > 0.5 + 1e-4 } }
/// Step for the plus and minus buttons: about 5 % of the value, as a round number.
pub fn nice_step(value: f32, increment: Option<f64>) -> f32 {
    let x = (value.abs() as f64 * 0.05).max(increment.filter(|i| *i > 0.0).unwrap_or(0.0)); if x <= 0.0 { return 0.01; }
    let p = 10f64.powf(x.log10().floor()); let m = x / p; (if m < 1.5 { 1.0 } else if m < 3.5 { 2.0 } else if m < 7.5 { 5.0 } else { 10.0 } * p) as f32
}
/// `v + k * step`, rounded to the decimals of the step so that repeated steps do not collect errors.
pub fn stepped(v: f32, step: f32, k: f32) -> f32 { let d = (-(step.abs().max(1e-6) as f64).log10().floor()).max(0.0) as i32 + 2; let p = 10f64.powi(d.min(9)); (((v as f64 + k as f64 * step as f64) * p).round() / p) as f32 }

/// One sample of PID_TUNING.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PidSample { pub axis: u8, pub desired: f32, pub achieved: f32, pub ff: f32, pub p: f32, pub i: f32, pub d: f32 }
impl PidSample { pub fn parse(f: &typhon_core::Frame) -> Self { Self { desired: f.f32(0), achieved: f.f32(4), ff: f.f32(8), p: f.f32(12), i: f.f32(16), d: f.f32(20), axis: f.u8(24) } } }

/// Text of a parameter file with these values, one `NAME,VALUE` per line, as Mission Planner writes it.
pub fn param_text(p: &[(String, f32)]) -> String { p.iter().map(|(n, v)| format!("{n},{}\n", typhon_core::params::format_value(*v))).collect() }
pub fn parse_param_text(t: &str) -> Vec<(String, f32)> {
    t.lines().filter_map(|l| { let l = l.trim(); if l.starts_with('#') { return None; } let mut w = l.split([',', ' ', '\t', '=']).filter(|s| !s.is_empty()); let (n, v) = (w.next()?, w.next()?.parse::<f32>().ok()?); (v.is_finite() && n.len() <= 16 && n.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')).then(|| (n.to_string(), v)) }).take(5000).collect()
}
/// Parameters that belong to a tune.
pub fn is_tuning(name: &str) -> bool {
    const P: &[&str] = &["ATC_", "PSC_", "Q_A_", "Q_P_", "RLL_RATE", "PTCH_RATE", "YAW_RATE", "RLL2SRV", "PTCH2SRV", "YAW2SRV", "STEER2SRV", "TECS_", "NAVL1_", "KFF_", "INS_HNTC", "ACRO_", "WP_ACC", "WPNAV_ACC", "LOIT_", "TKOFF_THR"];
    const N: &[&str] = &["INS_GYRO_FILTER", "INS_ACCEL_FILTER", "MOT_THST_EXPO", "MOT_THST_HOVER", "MOT_SPIN_MIN", "MOT_SPIN_ARM", "MOT_SPIN_MAX", "MOT_BAT_VOLT_MAX", "MOT_BAT_VOLT_MIN", "Q_M_THST_EXPO", "Q_M_THST_HOVER", "CRUISE_SPEED", "CRUISE_THROTTLE", "TRIM_THROTTLE", "AIRSPEED_CRUISE", "PILOT_Y_RATE", "PILOT_Y_EXPO", "TURN_RADIUS"];
    P.iter().any(|p| name.starts_with(p)) || N.contains(&name)
}

// ---- Status of each section

type St = (Level, String);
fn ok(t: impl Into<String>) -> St { (Level::Ok, t.into()) }
fn warn(t: impl Into<String>) -> St { (Level::Warn, t.into()) }
fn dim(t: impl Into<String>) -> St { (Level::Unknown, t.into()) }

pub fn st_frame(f: &Facts) -> St {
    if f.plane() { return if f.quadplane() { if f.get("Q_FRAME_CLASS") == Some(0.0) { warn("The lift motor layout is not chosen") } else { ok("Lift motor layout is chosen") } } else { ok("Fixed wing without lift motors") }; }
    match f.get("FRAME_CLASS") { Some(0.0) => warn("The frame is not chosen; the vehicle will not arm"), Some(_) => ok("The frame is chosen"), None => dim("This vehicle has no frame setting") }
}
pub fn st_accel(f: &Facts) -> St {
    let zero = |p: &str| { let v: Vec<_> = ["X", "Y", "Z"].iter().filter_map(|a| f.get(&format!("{p}_{a}"))).collect(); !v.is_empty() && v.iter().all(|x| *x == 0.0) };
    if !f.has("INS_ACCOFFS_X") { dim("No accelerometer values reported") } else if zero("INS_ACCOFFS") { warn("The accelerometer is not calibrated") } else if f.get("INS_ACC2_ID").is_some_and(|v| v != 0.0) && f.get("INS_USE2") != Some(0.0) && zero("INS_ACC2OFFS") { warn("The second accelerometer is not calibrated") } else { ok("Accelerometers are calibrated") }
}
pub fn st_compass(f: &Facts) -> St {
    if f.get("COMPASS_ENABLE") == Some(0.0) { return dim("Compasses are switched off"); }
    let (mut n, mut bad) = (0, 0);
    for s in ["", "2", "3"] {
        let used = f.get(&format!("COMPASS_USE{s}")).is_some_and(|v| v > 0.0) && f.get(&format!("COMPASS_DEV_ID{s}")).is_some_and(|v| v != 0.0); if !used { continue; }
        n += 1; if ["X", "Y", "Z"].iter().all(|a| f.get(&format!("COMPASS_OFS{s}_{a}")) == Some(0.0)) { bad += 1; }
    }
    if n == 0 { warn("No compass is in use") } else if bad > 0 { warn(format!("{bad} of {n} compasses not calibrated")) } else { ok(format!("{n} calibrated compass{}", if n == 1 { "" } else { "es" })) }
}
pub fn st_radio(f: &Facts) -> St {
    let none = f.state.is_some_and(|s| s.rc.iter().all(|v| *v == 0)); let raw = (1..=4).all(|i| f.get(&format!("RC{i}_MIN")) == Some(1100.0) && f.get(&format!("RC{i}_MAX")) == Some(1900.0));
    if !f.has("RC1_MIN") { dim("No radio settings reported") } else if raw { warn("The radio still has the factory range; calibrate it") } else if none { warn("Calibrated, but no receiver signal now") } else { ok("The radio is calibrated") }
}
pub fn st_modes(f: &Facts) -> St {
    let (p, ch) = mode_params(f.class); let v: Vec<_> = (1..=6).filter_map(|i| f.get(&format!("{p}{i}"))).collect();
    if v.len() < 6 { dim("No mode settings reported") } else if f.get(ch) == Some(0.0) { warn("No channel selects the flight mode") } else if v.iter().all(|x| *x == v[0]) { warn("All six positions select the same mode") } else { ok("Modes are assigned") }
}
pub fn st_failsafe(f: &Facts) -> St {
    let mut off = vec![]; if f.first(&["FS_THR_ENABLE", "THR_FAILSAFE"]).is_some_and(|v| v == 0.0) { off.push("radio"); }
    if f.get("BATT_MONITOR").is_some_and(|v| v > 0.0) && f.get("BATT_FS_LOW_ACT") == Some(0.0) && f.get("BATT_FS_CRT_ACT").unwrap_or(0.0) == 0.0 { off.push("battery"); }
    if off.is_empty() { ok("Radio and battery failsafes act") } else { warn(format!("No action for: {}", off.join(", "))) }
}
pub fn st_battery(f: &Facts) -> St {
    match f.get("BATT_MONITOR") { None => dim("No battery settings reported"), Some(0.0) => warn("The battery is not measured"), Some(_) if f.state.is_some_and(|s| s.battery().and_then(|b| b.voltage).is_none()) => warn("Monitor is on, but no voltage is reported"), Some(_) if f.get("BATT_CAPACITY") == Some(3300.0) => dim("Measuring; check that the capacity (3300 mAh) is yours"), Some(_) => ok("The battery is measured") }
}
pub fn st_outputs(f: &Facts) -> St { let n = (1..=32).filter(|i| f.get(&format!("SERVO{i}_FUNCTION")).is_some_and(|v| v != 0.0)).count(); if n == 0 { warn("No output has a function") } else { ok(format!("{n} outputs have a function")) } }
pub fn st_arming(f: &Facts) -> St {
    let skipped = f.get("ARMING_SKIPCHK").map(|v| v != 0.0).or_else(|| f.get("ARMING_CHECK").map(|v| v as i64 & 1 == 0));
    match skipped { Some(true) => warn("Some arming checks are skipped"), Some(false) => ok("All arming checks are on"), None => dim("No arming settings reported") }
}
/// Optional device: configured when any of its type parameters is not zero.
pub fn st_device(f: &Facts, names: &[&str]) -> St { let v: Vec<f32> = names.iter().filter_map(|n| f.get(n)).collect(); if v.is_empty() { dim("Not in this firmware") } else if v.iter().any(|x| *x > 0.0) { ok("Configured") } else { dim("Not used") } }
pub fn st_gps(f: &Facts) -> St {
    if f.first(&["GPS1_TYPE", "GPS_TYPE"]) == Some(0.0) { return dim("GPS is switched off"); }
    match f.state.and_then(|s| s.gps.as_ref()) { Some(g) if g.fix >= 3 => ok(format!("{}, {} satellites", g.fix_name(), g.sats.map_or("–".into(), |n| n.to_string()))), Some(g) => warn(g.fix_name().to_string()), None => dim("No GPS data yet") }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn params(v: &[(&str, f32)]) -> Params { v.iter().map(|(n, x)| (n.to_string(), Param { value: *x, default: None, ty: 9, index: None })).collect() }
    fn facts(c: VehicleClass, p: &Params) -> Facts<'_> { Facts { class: c, params: p, state: None } }

    #[test] fn slots() {
        assert_eq!([0, 900, 901, 1230, 1231, 1360, 1361, 1490, 1491, 1620, 1621, 1749, 1750, 2199, 2200].map(mode_slot), [None, None, Some(0), Some(0), Some(1), Some(1), Some(2), Some(2), Some(3), Some(3), Some(4), Some(4), Some(5), Some(5), None]);
        assert_eq!(mode_params(VehicleClass::Rover), ("MODE", "MODE_CH")); assert_eq!(mode_params(VehicleClass::Plane).0, "FLTMODE");
    }
    #[test] fn radio() {
        let mut c = RadioCapture::default(); for v in [[1500, 1500, 1000, 1500, 1000, 0], [1000, 1050, 2000, 1500, 1000, 0], [2000, 1950, 1000, 1500, 1800, 0], [1510, 1490, 1000, 1500, 1000, 0]] { c.feed(&v); }
        let r = c.result(Some(2)); assert_eq!(r[0], Some(ChanCal { min: 1000, max: 2000, trim: 1510 })); assert_eq!(r[2], Some(ChanCal { min: 1000, max: 2000, trim: 1000 })); assert_eq!((r[3], r[5]), (None, None)); assert!(r[4].is_some());
        let p = c.problems(&[("Roll", 0), ("Throttle", 2), ("Yaw", 3), ("Lost", 5)], Some(2)); assert_eq!(p.len(), 2, "{p:?}"); assert!(p[0].starts_with("Yaw") && p[1].starts_with("Lost"));
        c.feed(&[1900, 1490, 1500]); let p = c.problems(&[("Roll", 0), ("Throttle", 2)], Some(2)); assert_eq!(p.len(), 2, "{p:?}");
    }
    #[test] fn sticks() { assert_eq!(stick(2000, 1000.0, 1500.0, 2000.0, true), Some(-1.0)); assert_eq!(stick(1250, 1000.0, 1500.0, 2000.0, false), Some(-0.5)); assert_eq!(stick(0, 1000.0, 1500.0, 2000.0, false), None); assert_eq!(stick(1500, 1000.0, 1000.0, 2000.0, false), Some(0.5)); }
    #[test] fn battery() { assert_eq!(recalibrate(10.0, 12.0, 12.6), Some(10.5)); assert_eq!(recalibrate(10.0, 0.0, 12.6), None); assert_eq!(recalibrate(10.0, 0.5, 12.6), None); assert_eq!(recalibrate(10.0, f32::NAN, 1.0), None); }
    #[test] fn layouts_complete() {
        for (c, t, m) in crate::frames_data::LAYOUTS { let mut o: Vec<_> = m.iter().map(|m| m.4).collect(); o.sort(); assert_eq!(o, (1..=m.len() as u8).collect::<Vec<_>>(), "{c}/{t}"); }
        // Quad X: motor 1 front right, counter-clockwise, tested first.
        let q = layout(1, 1).unwrap(); assert!(q[0].1 > 0.0 && q[0].2 > 0.0 && q[0].3 == 1 && q[0].4 == 1); assert!(layout(1, 40).is_none()); assert!(layout(5, 0).is_some()); assert!(layout(6, 0).is_none()); assert_eq!(motor_letter(3), 'C');
    }
    #[test] fn initial() {
        let new = initial_params(9.0, 4, Chemistry::LiPo, &|n| !n.contains("ACCEL_R_MAX") && !n.contains("ACCEL_P_MAX") && !n.contains("ACCEL_Y_MAX") && !n.starts_with("Q_")); let get = |v: &[(String, f32, &str)], n: &str| v.iter().find(|x| x.0 == n).map(|x| x.1);
        // Known values for the 9 inch, 4 cell example of the calculator in Mission Planner.
        assert_eq!(get(&new, "INS_GYRO_FILTER"), Some(46.0)); assert_eq!(get(&new, "ATC_RAT_RLL_FLTD"), Some(23.0)); assert_eq!(get(&new, "MOT_THST_EXPO"), Some(0.58)); assert_eq!(get(&new, "MOT_BAT_VOLT_MAX"), Some(16.8)); assert_eq!(get(&new, "MOT_BAT_VOLT_MIN"), Some(13.2)); assert_eq!(get(&new, "BATT_LOW_VOLT"), Some(14.4)); assert_eq!(get(&new, "BATT_CRT_VOLT"), Some(14.0)); assert_eq!(get(&new, "BATT_ARM_VOLT"), Some(14.7));
        assert_eq!(get(&new, "ATC_ACC_Y_MAX"), Some(279.0)); assert_eq!(get(&new, "ATC_ACC_R_MAX"), Some(1259.0));
        let old = initial_params(9.0, 4, Chemistry::LiPo, &|n| !n.starts_with("Q_")); assert_eq!(get(&old, "ATC_ACCEL_Y_MAX"), Some(27900.0)); assert!(initial_params(30.0, 12, Chemistry::LiIon, &|n| !n.starts_with("Q_")).iter().all(|x| x.1.is_finite() && x.1 >= 0.0));
    }
    #[test] fn changes() { assert!(!big_change(0.1, 0.15)); assert!(big_change(0.1, 0.16)); assert!(big_change(0.1, 0.04)); assert!(big_change(0.0, 0.1)); assert!(!big_change(0.0, 0.0)); }
    #[test] fn steps() { assert_eq!(nice_step(0.135, Some(0.005)), 0.005); assert_eq!(nice_step(20.0, None), 1.0); assert_eq!(nice_step(0.0, None), 0.01); let mut v = 0.1f32; for _ in 0..10 { v = stepped(v, 0.01, 1.0); } assert_eq!(v, 0.2); assert_eq!(stepped(0.0036, 0.0002, -1.0), 0.0034); }
    #[test] fn files() { let v = vec![("ATC_RAT_RLL_P".to_string(), 0.135f32), ("X".to_string(), 3.0)]; assert_eq!(parse_param_text(&param_text(&v)), v); assert_eq!(parse_param_text("# c\nA 1.5\nbad name 3\nB\tnan\n\nC=2"), [("A".into(), 1.5), ("C".into(), 2.0)]); }
    #[test] fn compass() { assert_eq!(compass_name(97539), "DroneCAN compass on CAN 1"); assert_eq!(compass_name(97540), "Simulated compass 17d"); assert!(compass_name(0x0d << 16 | 1).starts_with("QMC5883L on I2C")); assert_eq!(reorder(&[1, 2, 3], 2, true), [1, 3, 2]); assert_eq!(reorder(&[1, 2, 3], 0, true), [1, 2, 3]); assert_eq!(reorder(&[1, 2, 3], 2, false), [1, 2, 3]); }
    #[test] fn status() {
        let p = params(&[("FRAME_CLASS", 0.0), ("FS_THR_ENABLE", 0.0), ("BATT_MONITOR", 4.0), ("BATT_FS_LOW_ACT", 0.0), ("ARMING_CHECK", 1.0), ("COMPASS_USE", 1.0), ("COMPASS_DEV_ID", 5.0), ("COMPASS_OFS_X", 0.0), ("COMPASS_OFS_Y", 0.0), ("COMPASS_OFS_Z", 0.0)]); let f = facts(VehicleClass::Copter, &p);
        assert_eq!(st_frame(&f).0, Level::Warn); assert_eq!(st_failsafe(&f).1, "No action for: radio, battery"); assert_eq!(st_arming(&f).0, Level::Ok); assert_eq!(st_compass(&f).0, Level::Warn); assert_eq!(st_accel(&f).0, Level::Unknown);
        let p = params(&[("ARMING_SKIPCHK", 4.0), ("THR_FAILSAFE", 1.0), ("Q_ENABLE", 1.0), ("Q_FRAME_CLASS", 1.0)]); let f = facts(VehicleClass::Plane, &p); assert_eq!(st_arming(&f).0, Level::Warn); assert_eq!(st_failsafe(&f).0, Level::Ok); assert!(f.quadplane());
    }
    #[test] fn tuning_names() { assert!(is_tuning("ATC_RAT_RLL_P") && is_tuning("TECS_CLMB_MAX") && is_tuning("INS_HNTCH_FREQ")); assert!(!is_tuning("COMPASS_OFS_X") && !is_tuning("INS_GYROFFS_X") && !is_tuning("SERIAL1_BAUD")); }
}
