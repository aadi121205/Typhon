//! Plain vehicle state, updated from telemetry. `None` means the vehicle has not told us.
use crate::frame::Frame;
use mavlink::dialects::ardupilotmega::{EkfStatusFlags, MavMessage, MavSysStatusSensor};
use serde::Serialize;
use std::collections::VecDeque;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct VehicleId { pub sys: u8, pub comp: u8 }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
pub enum VehicleClass { Copter, Plane, Rover, Sub, Tracker, #[default] Unknown }
impl VehicleClass {
    pub fn from_mav_type(t: u8) -> Self {
        match t {
            2 | 3 | 4 | 13 | 14 | 15 | 29 | 35 => Self::Copter,
            1 | 7 | 8 | 16 | 19..=25 | 28 => Self::Plane,
            10 | 11 => Self::Rover,
            12 => Self::Sub,
            5 => Self::Tracker,
            _ => Self::Unknown,
        }
    }
    /// Name used for firmware and parameter documentation.
    pub fn firmware_name(self) -> &'static str {
        match self { Self::Copter => "ArduCopter", Self::Plane => "ArduPlane", Self::Rover => "Rover", Self::Sub => "ArduSub", Self::Tracker => "AntennaTracker", Self::Unknown => "ArduCopter" }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Battery { pub id: u8, pub voltage: Option<f32>, pub current: Option<f32>, pub remaining_pct: Option<u8>, pub consumed_mah: Option<i32>, pub cells: Vec<f32>, pub temperature_c: Option<f32> }
impl Battery {
    /// The monitor works but measures almost nothing: no pack is connected, as on USB power. The vehicle still counts a charge down from full, which means nothing then.
    pub fn no_pack(&self) -> bool { self.voltage.is_some_and(|v| v < 1.0) }
}
#[derive(Debug, Clone, Default, Serialize)]
pub struct Gps { pub fix: u8, pub sats: Option<u8>, pub hdop: Option<f32>, pub lat: f64, pub lon: f64, pub alt_msl: f32, pub h_acc_m: Option<f32> }
impl Gps {
    pub fn fix_name(&self) -> &'static str { ["No GPS", "No fix", "2D", "3D", "DGPS", "RTK float", "RTK fixed", "Static", "PPP"].get(self.fix as usize).copied().unwrap_or("?") }
}
#[derive(Debug, Clone, Default, Serialize)]
pub struct Ekf { pub velocity: f32, pub pos_horiz: f32, pub pos_vert: f32, pub compass: f32, pub terrain: f32, pub flags: u16 }
impl Ekf {
    pub fn worst(&self) -> f32 { [self.velocity, self.pos_horiz, self.pos_vert, self.compass].into_iter().fold(0.0, f32::max) }
    /// Attitude good, and a horizontal position (absolute or relative) available.
    pub fn has_position(&self) -> bool {
        let f = EkfStatusFlags::from_bits_retain(self.flags);
        f.contains(EkfStatusFlags::EKF_ATTITUDE) && f.intersects(EkfStatusFlags::EKF_POS_HORIZ_ABS | EkfStatusFlags::EKF_POS_HORIZ_REL)
    }
}
#[derive(Debug, Clone, Default, Serialize)]
pub struct Vibration { pub x: f32, pub y: f32, pub z: f32, pub clips: [u32; 3] }
#[derive(Debug, Clone, Serialize)]
pub struct StatusText { pub time_us: u64, pub severity: u8, pub text: String }
#[derive(Debug, Clone, Serialize)]
pub struct MagCal { pub compass: u8, pub status: u8, pub pct: u8, pub mask: [u8; 10], pub fitness: Option<f32>, pub offsets: Option<[f32; 3]>, pub autosaved: bool }
impl MagCal {
    pub fn status_name(&self) -> &'static str { ["Not started", "Waiting to start", "Collecting (step 1)", "Collecting (step 2)", "Success", "Failed", "Bad orientation", "Bad radius"].get(self.status as usize).copied().unwrap_or("?") }
    pub fn done(&self) -> bool { self.status >= 4 }
}
#[derive(Debug, Clone, Serialize)]
pub struct Traffic { pub icao: u32, pub lat: f64, pub lon: f64, pub alt_m: f32, pub heading: f32, pub speed: f32, pub climb: f32, pub callsign: String, pub time_us: u64 }
#[derive(Debug, Clone, Default, Serialize)]
pub struct Version { pub flight: String, pub git: String, pub board_id: u32, pub uid: String, pub vendor: u16, pub product: u16, pub capabilities: u64 }
#[derive(Debug, Clone, Default, Serialize)]
pub struct RadioLink { pub rssi: u8, pub remote_rssi: u8, pub noise: u8, pub remote_noise: u8, pub rx_errors: u16, pub fixed: u16 }
#[derive(Debug, Clone, Default, Serialize)]
pub struct Pid { pub axis: u8, pub desired: f32, pub achieved: f32, pub ff: f32, pub p: f32, pub i: f32, pub d: f32 }

/// One DISTANCE_SENSOR: a rangefinder or one direction of a proximity sensor.
#[derive(Debug, Clone, Serialize)]
pub struct DistanceSensor { pub id: u8, /// MAV_SENSOR_ORIENTATION: 0-7 are yaw in 45 degree steps from the nose, 24 up, 25 down.
    pub orientation: u8, pub distance_m: f32, pub min_m: f32, pub max_m: f32, #[serde(skip)] pub seen: Instant }
/// OBSTACLE_DISTANCE: distances around the vehicle.
#[derive(Debug, Clone, Serialize)]
pub struct Obstacles { /// (degrees clockwise, metres); only directions with something in range.
    pub points: Vec<(f32, f32)>, pub step_deg: f32, pub max_m: f32, /// Angles are from north rather than from the nose.
    pub north_frame: bool, #[serde(skip)] pub seen: Instant }
#[derive(Debug, Clone, Default, Serialize)]
pub struct Proximity { pub sensors: Vec<DistanceSensor>, pub obstacles: Option<Obstacles> }
/// Telemetry of one speed controller, numbered from 0.
#[derive(Debug, Clone, Serialize)]
pub struct Esc { pub index: u8, pub rpm: Option<f32>, pub voltage: Option<f32>, pub current: Option<f32>, pub temperature_c: Option<f32>, #[serde(skip)] pub seen: Instant }

#[derive(Debug, Clone, Serialize)]
pub struct VehicleState {
    pub id: VehicleId,
    pub class: VehicleClass,
    pub mav_type: u8,
    pub armed: bool,
    pub custom_mode: u32,
    pub mode: String,
    pub system_status: u8,
    pub roll: Option<f32>, pub pitch: Option<f32>, pub yaw: Option<f32>,
    pub lat: Option<f64>, pub lon: Option<f64>, pub alt_msl: Option<f32>, pub alt_rel: Option<f32>,
    /// North, east, down, m/s.
    pub velocity: Option<[f32; 3]>,
    pub heading: Option<f32>,
    pub airspeed: Option<f32>, pub groundspeed: Option<f32>, pub climb: Option<f32>, pub throttle: Option<u16>,
    pub batteries: Vec<Battery>,
    pub gps: Option<Gps>, pub gps2: Option<Gps>,
    pub ekf: Option<Ekf>, pub vibration: Option<Vibration>,
    pub home: Option<(f64, f64, f32)>,
    pub wind: Option<(f32, f32)>,
    pub wp_current: Option<u16>, pub wp_total: Option<u16>, pub wp_dist: Option<f32>, pub target_bearing: Option<f32>, pub alt_error: Option<f32>, pub xtrack: Option<f32>,
    pub nav_target: Option<(f64, f64, f32)>,
    pub rc: Vec<u16>, pub rc_rssi: Option<u8>, pub servos: Vec<u16>,
    pub load_pct: Option<f32>,
    /// None until SYS_STATUS says whether the pre-arm check is enabled.
    pub prearm_ok: Option<bool>,
    pub sensors_present: u32, pub sensors_enabled: u32, pub sensors_health: u32,
    pub landed: Option<u8>,
    pub fence_breached: Option<bool>,
    pub rangefinder: Option<f32>, pub terrain_alt: Option<f32>,
    pub proximity: Proximity,
    pub escs: Vec<Esc>,
    pub radio: Option<RadioLink>,
    pub version: Option<Version>,
    pub mag_cal: Vec<MagCal>,
    pub pids: Vec<Pid>,
    pub traffic: Vec<Traffic>,
    pub messages: VecDeque<StatusText>,
    /// Increases with every message; lets a UI find new entries in the bounded queue.
    pub message_serial: u64,
    pub armed_seconds: f64,
    pub rx_frames: u64, pub lost_frames: u64,
    /// Percent of frames received over the last few seconds.
    pub link_quality: Option<f32>,
    pub heartbeat_age: f32,
    #[serde(skip)] pub last_heartbeat: Instant,
    #[serde(skip)] pub(crate) armed_since: Option<Instant>,
}

fn dash<T: PartialEq, U>(v: T, unknown: T, f: impl Fn(T) -> U) -> Option<U> { if v == unknown { None } else { Some(f(v)) } }

impl VehicleState {
    pub fn new(id: VehicleId) -> Self {
        Self { id, class: VehicleClass::Unknown, mav_type: 0, armed: false, custom_mode: u32::MAX, mode: String::new(), system_status: 0, roll: None, pitch: None, yaw: None, lat: None, lon: None, alt_msl: None, alt_rel: None, velocity: None, heading: None, airspeed: None, groundspeed: None, climb: None, throttle: None, batteries: vec![], gps: None, gps2: None, ekf: None, vibration: None, home: None, wind: None, wp_current: None, wp_total: None, wp_dist: None, target_bearing: None, alt_error: None, xtrack: None, nav_target: None, rc: vec![], rc_rssi: None, servos: vec![], load_pct: None, prearm_ok: None, sensors_present: 0, sensors_enabled: 0, sensors_health: 0, landed: None, fence_breached: None, rangefinder: None, terrain_alt: None, proximity: Default::default(), escs: vec![], radio: None, version: None, mag_cal: vec![], pids: vec![], traffic: vec![], messages: VecDeque::new(), message_serial: 0, armed_seconds: 0.0, rx_frames: 0, lost_frames: 0, link_quality: None, heartbeat_age: 0.0, last_heartbeat: Instant::now(), armed_since: None }
    }
    pub fn link_lost(&self) -> bool { self.heartbeat_age > 3.0 }
    pub fn battery(&self) -> Option<&Battery> { self.batteries.first() }
    /// Best knowledge of being airborne: landed state if reported, otherwise armed and moving or climbing.
    pub fn airborne(&self) -> bool {
        match self.landed { Some(1) => false, Some(2..=4) => self.armed, _ => self.armed && !matches!(self.class, VehicleClass::Rover) && (self.alt_rel.unwrap_or(0.0) > 1.0 || self.groundspeed.unwrap_or(0.0) > 3.0) }
    }
    pub fn distance_home(&self) -> Option<f64> {
        let (h, la, lo) = (self.home?, self.lat?, self.lon?);
        let (p1, p2) = (h.0.to_radians(), la.to_radians());
        let a = ((p2 - p1) / 2.0).sin().powi(2) + p1.cos() * p2.cos() * ((lo - h.1).to_radians() / 2.0).sin().powi(2);
        Some(2.0 * 6_371_008.8 * a.sqrt().min(1.0).asin())
    }
    /// Names of sensors that are enabled but unhealthy.
    pub fn unhealthy(&self) -> Vec<String> {
        let bad = MavSysStatusSensor::from_bits_retain(self.sensors_present & self.sensors_enabled & !self.sensors_health) - MavSysStatusSensor::MAV_SYS_STATUS_PREARM_CHECK;
        bad.iter_names().map(|(n, _)| n.trim_start_matches("MAV_SYS_STATUS_").trim_start_matches("SENSOR_").replace('_', " ").to_lowercase()).collect()
    }
    pub(crate) fn push_text(&mut self, time_us: u64, severity: u8, text: String) {
        if self.messages.len() >= 500 { self.messages.pop_front(); }
        self.message_serial += 1;
        self.messages.push_back(StatusText { time_us, severity, text });
    }
    fn battery_mut(&mut self, id: u8) -> &mut Battery {
        let i = match self.batteries.iter().position(|b| b.id == id) { Some(i) => i, None => { self.batteries.push(Battery { id, ..Default::default() }); self.batteries.sort_by_key(|b| b.id); self.batteries.iter().position(|b| b.id == id).unwrap() } };
        &mut self.batteries[i]
    }

    pub(crate) fn apply(&mut self, f: &Frame, m: &MavMessage) {
        use MavMessage as M;
        let deg = |r: f32| r.to_degrees();
        let fin = |v: f32| if v.is_finite() { Some(v) } else { None };
        match m {
            M::ATTITUDE(a) => { self.roll = fin(deg(a.roll)); self.pitch = fin(deg(a.pitch)); self.yaw = fin(deg(a.yaw).rem_euclid(360.0)); }
            M::GLOBAL_POSITION_INT(p) => {
                if p.lat != 0 || p.lon != 0 { self.lat = Some(p.lat as f64 / 1e7); self.lon = Some(p.lon as f64 / 1e7); }
                self.alt_msl = Some(p.alt as f32 / 1000.0); self.alt_rel = Some(p.relative_alt as f32 / 1000.0);
                self.velocity = Some([p.vx as f32 / 100.0, p.vy as f32 / 100.0, p.vz as f32 / 100.0]);
                self.heading = dash(p.hdg, u16::MAX, |h| h as f32 / 100.0);
            }
            M::VFR_HUD(v) => { self.airspeed = fin(v.airspeed); self.groundspeed = fin(v.groundspeed); self.climb = fin(v.climb); self.throttle = Some(v.throttle); if self.alt_msl.is_none() { self.alt_msl = fin(v.alt); } if self.heading.is_none() { self.heading = Some(v.heading as f32); } }
            M::SYS_STATUS(s) => {
                self.load_pct = Some(s.load as f32 / 10.0);
                let (p, e, h) = (s.onboard_control_sensors_present, s.onboard_control_sensors_enabled, s.onboard_control_sensors_health);
                (self.sensors_present, self.sensors_enabled, self.sensors_health) = (p.bits(), e.bits(), h.bits());
                let k = MavSysStatusSensor::MAV_SYS_STATUS_PREARM_CHECK;
                self.prearm_ok = if p.contains(k) && e.contains(k) { Some(h.contains(k)) } else { None };
                let b = self.battery_mut(0);
                b.voltage = match s.voltage_battery { 0 | u16::MAX => None, v => Some(v as f32 / 1000.0) };
                b.current = dash(s.current_battery, -1, |c| c as f32 / 100.0);
                b.remaining_pct = if (0..=100).contains(&s.battery_remaining) && !b.no_pack() { Some(s.battery_remaining as u8) } else { None };
            }
            M::BATTERY_STATUS(s) => {
                let b = self.battery_mut(s.id);
                b.cells = s.voltages.iter().take_while(|v| **v != u16::MAX && **v != 0).map(|v| *v as f32 / 1000.0).collect();
                if !b.cells.is_empty() { b.voltage = Some(b.cells.iter().sum()); }
                b.current = dash(s.current_battery, -1, |c| c as f32 / 100.0);
                b.consumed_mah = dash(s.current_consumed, -1, |c| c);
                b.remaining_pct = if (0..=100).contains(&s.battery_remaining) && !b.no_pack() { Some(s.battery_remaining as u8) } else { None };
                b.temperature_c = dash(s.temperature, i16::MAX, |t| t as f32 / 100.0);
            }
            M::GPS_RAW_INT(g) => self.gps = Some(Gps { fix: g.fix_type as u8, sats: dash(g.satellites_visible, u8::MAX, |s| s), hdop: dash(g.eph, u16::MAX, |e| e as f32 / 100.0), lat: g.lat as f64 / 1e7, lon: g.lon as f64 / 1e7, alt_msl: g.alt as f32 / 1000.0, h_acc_m: dash(g.h_acc, 0, |h| h as f32 / 1000.0) }),
            M::GPS2_RAW(g) => self.gps2 = Some(Gps { fix: g.fix_type as u8, sats: dash(g.satellites_visible, u8::MAX, |s| s), hdop: dash(g.eph, u16::MAX, |e| e as f32 / 100.0), lat: g.lat as f64 / 1e7, lon: g.lon as f64 / 1e7, alt_msl: g.alt as f32 / 1000.0, h_acc_m: dash(g.h_acc, 0, |h| h as f32 / 1000.0) }),
            M::EKF_STATUS_REPORT(e) => self.ekf = Some(Ekf { velocity: e.velocity_variance, pos_horiz: e.pos_horiz_variance, pos_vert: e.pos_vert_variance, compass: e.compass_variance, terrain: e.terrain_alt_variance, flags: e.flags.bits() }),
            M::VIBRATION(v) => self.vibration = Some(Vibration { x: v.vibration_x, y: v.vibration_y, z: v.vibration_z, clips: [v.clipping_0, v.clipping_1, v.clipping_2] }),
            M::HOME_POSITION(h) => self.home = Some((h.latitude as f64 / 1e7, h.longitude as f64 / 1e7, h.altitude as f32 / 1000.0)),
            M::WIND(w) => self.wind = Some((w.direction, w.speed)),
            M::NAV_CONTROLLER_OUTPUT(n) => { self.wp_dist = Some(n.wp_dist as f32); self.target_bearing = Some((n.target_bearing as f32).rem_euclid(360.0)); self.alt_error = fin(n.alt_error); self.xtrack = fin(n.xtrack_error); }
            M::MISSION_CURRENT(c) => { self.wp_current = Some(c.seq); self.wp_total = match c.total { 0 | u16::MAX => None, n => Some(n) }; }
            M::POSITION_TARGET_GLOBAL_INT(t) => self.nav_target = if t.lat_int == 0 && t.lon_int == 0 { None } else { Some((t.lat_int as f64 / 1e7, t.lon_int as f64 / 1e7, t.alt)) },
            M::RC_CHANNELS(r) => {
                let c = [r.chan1_raw, r.chan2_raw, r.chan3_raw, r.chan4_raw, r.chan5_raw, r.chan6_raw, r.chan7_raw, r.chan8_raw, r.chan9_raw, r.chan10_raw, r.chan11_raw, r.chan12_raw, r.chan13_raw, r.chan14_raw, r.chan15_raw, r.chan16_raw, r.chan17_raw, r.chan18_raw];
                self.rc = c.iter().take(r.chancount.min(18) as usize).map(|v| if *v == u16::MAX { 0 } else { *v }).collect();
                self.rc_rssi = dash(r.rssi, u8::MAX, |v| (v as u32 * 100 / 254) as u8);
            }
            M::SERVO_OUTPUT_RAW(s) => {
                let base = s.port as usize * 16; if base > 16 { return; }
                if self.servos.len() < base + 16 { self.servos.resize(base + 16, 0); }
                self.servos[base..base + 16].copy_from_slice(&[s.servo1_raw, s.servo2_raw, s.servo3_raw, s.servo4_raw, s.servo5_raw, s.servo6_raw, s.servo7_raw, s.servo8_raw, s.servo9_raw, s.servo10_raw, s.servo11_raw, s.servo12_raw, s.servo13_raw, s.servo14_raw, s.servo15_raw, s.servo16_raw]);
            }
            M::EXTENDED_SYS_STATE(e) => self.landed = match e.landed_state as u8 { 0 => None, v => Some(v) },
            M::FENCE_STATUS(s) => self.fence_breached = Some(s.breach_status != 0),
            M::RANGEFINDER(r) => self.rangefinder = fin(r.distance),
            M::DISTANCE_SENSOR(d) => {
                let s = DistanceSensor { id: d.id, orientation: d.orientation as u8, distance_m: d.current_distance as f32 / 100.0, min_m: d.min_distance as f32 / 100.0, max_m: d.max_distance as f32 / 100.0, seen: Instant::now() };
                let v = &mut self.proximity.sensors;
                match v.iter().position(|x| x.id == s.id && x.orientation == s.orientation) { Some(i) => v[i] = s, None if v.len() < 32 => v.push(s), None => {} }
            }
            M::OBSTACLE_DISTANCE(o) => {
                let step = if o.increment_f > 0.0 && o.increment_f.is_finite() { o.increment_f } else { o.increment as f32 };
                let off = if o.angle_offset.is_finite() { o.angle_offset } else { 0.0 };
                // Above max_distance means nothing there, 65535 means unknown.
                let points = o.distances.iter().enumerate().take(if step.abs() > 0.0 { (360.0 / step.abs()).ceil() as usize } else { 0 }).filter(|(_, d)| **d != u16::MAX && **d <= o.max_distance && **d >= o.min_distance).map(|(i, d)| ((off + i as f32 * step).rem_euclid(360.0), *d as f32 / 100.0)).collect();
                // MAV_FRAME_BODY_FRD is 12; MAV_FRAME_GLOBAL (0) means from north.
                self.proximity.obstacles = Some(Obstacles { points, step_deg: step.abs(), max_m: o.max_distance as f32 / 100.0, north_frame: o.frame as u8 == 0, seen: Instant::now() });
            }
            M::ESC_TELEMETRY_1_TO_4(e) => self.esc_group(0, &e.temperature, &e.voltage, &e.current, &e.rpm, &e.count),
            M::ESC_TELEMETRY_5_TO_8(e) => self.esc_group(4, &e.temperature, &e.voltage, &e.current, &e.rpm, &e.count),
            M::ESC_TELEMETRY_9_TO_12(e) => self.esc_group(8, &e.temperature, &e.voltage, &e.current, &e.rpm, &e.count),
            M::ESC_TELEMETRY_13_TO_16(e) => self.esc_group(12, &e.temperature, &e.voltage, &e.current, &e.rpm, &e.count),
            M::ESC_STATUS(e) => for i in 0..4u8 {
                let k = i as usize;
                if e.rpm[k] == 0 && e.voltage[k] == 0.0 && e.current[k] == 0.0 { continue; }
                let t = self.escs.iter().find(|x| x.index == e.index.saturating_add(i)).and_then(|x| x.temperature_c);
                self.esc(Esc { index: e.index.saturating_add(i), rpm: Some(e.rpm[k] as f32), voltage: fin(e.voltage[k]), current: fin(e.current[k]), temperature_c: t, seen: Instant::now() });
            },
            M::TERRAIN_REPORT(t) => self.terrain_alt = fin(t.current_height),
            M::RADIO_STATUS(r) => self.radio = Some(RadioLink { rssi: r.rssi, remote_rssi: r.remrssi, noise: r.noise, remote_noise: r.remnoise, rx_errors: r.rxerrors, fixed: r.fixed }),
            M::AUTOPILOT_VERSION(v) => {
                let s = v.flight_sw_version; let kind = match s & 0xff { 0 => "-dev", 64 => "-alpha", 128 => "-beta", 192 => "-rc", _ => "" };
                let git: String = v.flight_custom_version.iter().take_while(|b| b.is_ascii_graphic()).map(|b| *b as char).collect();
                let uid = if v.uid2.iter().any(|b| *b != 0) { v.uid2.iter().map(|b| format!("{b:02x}")).collect() } else { format!("{:016x}", v.uid) };
                self.version = Some(Version { flight: format!("{}.{}.{}{kind}", s >> 24, (s >> 16) & 0xff, (s >> 8) & 0xff), git, board_id: v.board_version >> 16, uid, vendor: v.vendor_id, product: v.product_id, capabilities: v.capabilities.bits() });
            }
            M::MAG_CAL_PROGRESS(c) => self.mag(MagCal { compass: c.compass_id, status: c.cal_status as u8, pct: c.completion_pct.min(100), mask: c.completion_mask, fitness: None, offsets: None, autosaved: false }),
            M::MAG_CAL_REPORT(c) => { let mask = self.mag_cal.iter().find(|m| m.compass == c.compass_id).map(|m| m.mask).unwrap_or([0; 10]); self.mag(MagCal { compass: c.compass_id, status: c.cal_status as u8, pct: 100, mask, fitness: Some(c.fitness), offsets: Some([c.ofs_x, c.ofs_y, c.ofs_z]), autosaved: c.autosaved != 0 }) }
            M::PID_TUNING(p) => { let n = Pid { axis: p.axis as u8, desired: p.desired, achieved: p.achieved, ff: p.FF, p: p.P, i: p.I, d: p.D }; match self.pids.iter_mut().find(|q| q.axis == n.axis) { Some(q) => *q = n, None => self.pids.push(n) } }
            M::ADSB_VEHICLE(a) => {
                self.traffic.retain(|t| t.icao != a.ICAO_address && f.time_us.saturating_sub(t.time_us) < 30_000_000);
                if self.traffic.len() < 200 { self.traffic.push(Traffic { icao: a.ICAO_address, lat: a.lat as f64 / 1e7, lon: a.lon as f64 / 1e7, alt_m: a.altitude as f32 / 1000.0, heading: a.heading as f32 / 100.0, speed: a.hor_velocity as f32 / 100.0, climb: a.ver_velocity as f32 / 100.0, callsign: a.callsign.to_str().unwrap_or("").trim().to_string(), time_us: f.time_us }); }
            }
            _ => {}
        }
    }
    fn esc_group(&mut self, first: u8, temperature: &[u8; 4], voltage: &[u16; 4], current: &[u16; 4], rpm: &[u16; 4], count: &[u16; 4]) {
        for i in 0..4 {
            // A place without an ESC is all zeros.
            if count[i] == 0 && rpm[i] == 0 && voltage[i] == 0 && temperature[i] == 0 { continue; }
            self.esc(Esc { index: first + i as u8, rpm: Some(rpm[i] as f32), voltage: (voltage[i] > 0).then(|| voltage[i] as f32 / 100.0), current: Some(current[i] as f32 / 100.0), temperature_c: (temperature[i] > 0).then_some(temperature[i] as f32), seen: Instant::now() });
        }
    }
    fn esc(&mut self, e: Esc) {
        match self.escs.binary_search_by_key(&e.index, |x| x.index) { Ok(i) => self.escs[i] = e, Err(i) => if self.escs.len() < 32 { self.escs.insert(i, e) } }
    }
    fn mag(&mut self, c: MagCal) { match self.mag_cal.iter_mut().find(|m| m.compass == c.compass) { Some(m) => *m = c, None => { self.mag_cal.push(c); self.mag_cal.sort_by_key(|m| m.compass); } } }
}
#[cfg(test)]
mod battery_tests {
    use super::*;
    #[test] fn no_pack_has_no_charge() {
        use mavlink::dialects::ardupilotmega::SYS_STATUS_DATA; let mut s = VehicleState::new(VehicleId { sys: 1, comp: 1 });
        let mut at = |mv: u16| { let m = MavMessage::SYS_STATUS(SYS_STATUS_DATA { voltage_battery: mv, battery_remaining: 59, ..Default::default() }); let mut d = crate::frame::Decoder::default(); d.push(&crate::frame::encode_message(0, 1, 1, &m, None)); s.apply(&d.next(0, 0).unwrap(), &m); let b = s.battery().unwrap(); (b.no_pack(), b.remaining_pct) };
        assert_eq!((at(8), at(11_100)), ((true, None), (false, Some(59))));
    }
}
#[cfg(test)]
mod sensor_tests {
    use super::*;
    fn apply(s: &mut VehicleState, m: MavMessage) { let mut d = crate::frame::Decoder::default(); d.push(&crate::frame::encode_message(0, 1, 1, &m, None)); let f = d.next(0, 0).unwrap(); s.apply(&f, &f.decode().unwrap()); }
    #[test]
    fn obstacles_and_escs() {
        use mavlink::dialects::ardupilotmega::{ESC_TELEMETRY_5_TO_8_DATA, MavFrame, OBSTACLE_DISTANCE_DATA};
        let mut s = VehicleState::new(VehicleId { sys: 1, comp: 1 });
        let mut d = [u16::MAX; 72]; d[0] = 250; d[1] = 1001; d[18] = 400;
        apply(&mut s, MavMessage::OBSTACLE_DISTANCE(OBSTACLE_DISTANCE_DATA { distances: d, increment: 5, min_distance: 20, max_distance: 1000, frame: MavFrame::MAV_FRAME_BODY_FRD, ..Default::default() }));
        let o = s.proximity.obstacles.clone().unwrap();
        assert_eq!((o.points, o.north_frame, o.max_m), (vec![(0.0, 2.5), (90.0, 4.0)], false, 10.0));
        apply(&mut s, MavMessage::ESC_TELEMETRY_5_TO_8(ESC_TELEMETRY_5_TO_8_DATA { rpm: [3000, 0, 0, 0], voltage: [1260, 0, 0, 0], current: [520, 0, 0, 0], temperature: [41, 0, 0, 0], count: [9, 0, 0, 0], ..Default::default() }));
        assert_eq!(s.escs.len(), 1);
        let e = &s.escs[0];
        assert_eq!((e.index, e.rpm, e.voltage, e.current, e.temperature_c), (4, Some(3000.0), Some(12.6), Some(5.2), Some(41.0)));
    }
}
