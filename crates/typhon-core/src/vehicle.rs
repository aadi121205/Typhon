//! Commands to one vehicle. All methods block until the vehicle answers; call them off the UI thread.
use crate::hub::{command_long, Entry};
use crate::{modes, Error, Frames, Hub, Result, VehicleClass, VehicleId, VehicleState};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct Vehicle { pub hub: Hub, pub id: VehicleId }

pub const FORCE_ARM_MAGIC: f32 = 2989.0;
pub const FORCE_DISARM_MAGIC: f32 = 21196.0;
const ACCELCAL_POS: u16 = 42429;

fn result_name(r: u8) -> &'static str { ["accepted", "try again later", "denied", "not supported", "failed", "in progress", "cancelled", "needs COMMAND_LONG", "needs COMMAND_INT", "unsupported frame"].get(r as usize).copied().unwrap_or("refused") }

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AccelStep { Level, Left, Right, NoseDown, NoseUp, Back }
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AccelEvent { Place(AccelStep), Success, Failed }
/// Running accelerometer calibration. Call `next` for what to do, place the vehicle, then `confirm`.
pub struct AccelCal { v: Vehicle, rx: Frames, step: Option<AccelStep> }
impl AccelCal {
    pub fn next(&mut self, timeout: Duration) -> Option<AccelEvent> {
        let end = Instant::now() + timeout;
        while let Ok(f) = self.rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            if f.u16(28) != ACCELCAL_POS { continue; }
            use AccelStep::*;
            let s = match f.f32(0) as u32 { 1 => Level, 2 => Left, 3 => Right, 4 => NoseDown, 5 => NoseUp, 6 => Back, 16777215 => return Some(AccelEvent::Success), 16777216 => return Some(AccelEvent::Failed), _ => continue };
            // The vehicle repeats the request until it is confirmed.
            if self.step != Some(s) { self.step = Some(s); return Some(AccelEvent::Place(s)); }
        }
        None
    }
    pub fn confirm(&self) { if let Some(s) = self.step { self.v.hub.send_raw(self.v.id.sys, 76, &command_long(self.v.id, ACCELCAL_POS, [s as u8 as f32 + 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 0)); } }
}

impl Vehicle {
    pub fn state(&self) -> Result<VehicleState> { self.hub.snapshot(self.id).ok_or_else(|| Error::Invalid("vehicle is not connected".into())) }
    pub(crate) fn with_entry<T>(&self, f: impl FnOnce(&Entry) -> T) -> Option<T> { self.hub.inner.vehicles.read().unwrap().get(&self.id).map(f) }
    pub(crate) fn with_entry_mut<T>(&self, f: impl FnOnce(&mut Entry) -> T) -> Option<T> { self.hub.inner.vehicles.write().unwrap().get_mut(&self.id).map(f) }

    pub fn command(&self, what: &str, cmd: u16, p: [f32; 7]) -> Result<()> { self.command_wait(what, cmd, p, Duration::from_secs(3)) }
    /// COMMAND_LONG with retries. `timeout` applies after the vehicle says "in progress".
    pub fn command_wait(&self, what: &str, cmd: u16, p: [f32; 7], timeout: Duration) -> Result<()> { self.transact(what, cmd, timeout, |try_no| (76, command_long(self.id, cmd, p, try_no).to_vec())) }
    /// COMMAND_INT with a full-precision position.
    pub fn command_int(&self, what: &str, cmd: u16, frame: u8, p: [f32; 4], lat: f64, lon: f64, z: f32) -> Result<()> {
        let mut b = [0u8; 35]; for (i, v) in p.iter().enumerate() { b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes()); }
        b[16..20].copy_from_slice(&((lat * 1e7).round() as i32).to_le_bytes()); b[20..24].copy_from_slice(&((lon * 1e7).round() as i32).to_le_bytes()); b[24..28].copy_from_slice(&z.to_le_bytes());
        b[28..30].copy_from_slice(&cmd.to_le_bytes()); b[30] = self.id.sys; b[31] = self.id.comp; b[32] = frame;
        self.transact(what, cmd, Duration::from_secs(3), |_| (75, b.to_vec()))
    }
    fn transact(&self, what: &str, cmd: u16, long: Duration, mk: impl Fn(u8) -> (u32, Vec<u8>)) -> Result<()> {
        let serial = self.state()?.message_serial; let rx = self.hub.tap(Some(self.id.sys), &[77]);
        for t in 0..4u8 {
            let (id, b) = mk(t); self.hub.send_raw(self.id.sys, id, &b); let mut end = Instant::now() + Duration::from_millis(1000);
            while let Ok(f) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                if f.u16(0) != cmd || f.comp != self.id.comp { continue; }
                match f.u8(2) {
                    0 => return Ok(()),
                    5 => { end = Instant::now() + long; }
                    r => {
                        // The reason ArduPilot gives arrives as text just before or after the refusal.
                        std::thread::sleep(Duration::from_millis(150));
                        let reason = self.state().map(|s| { /* It restarts at 0 when the vehicle was connected again meanwhile. */ let new = s.message_serial.checked_sub(serial).unwrap_or(s.message_serial) as usize; s.messages.iter().rev().take(new).filter(|m| m.severity <= 5).map(|m| m.text.clone()).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("; ") }).unwrap_or_default();
                        return Err(Error::Rejected { what: what.into(), result: result_name(r), reason });
                    }
                }
            }
        }
        Err(Error::Timeout(what.into()))
    }
    fn until(&self, what: &str, secs: f32, f: impl Fn(&VehicleState) -> bool) -> Result<()> {
        let end = Instant::now() + Duration::from_secs_f32(secs);
        loop { if f(&self.state()?) { return Ok(()); } if Instant::now() > end { return Err(Error::Timeout(what.into())); } std::thread::sleep(Duration::from_millis(30)); }
    }

    /// Modes this vehicle offers: its own list once complete, otherwise the built-in table.
    pub fn modes(&self) -> Vec<(u32, String)> {
        let class = self.state().map(|s| s.class).unwrap_or_default(); let t = modes::table(class);
        let own = self.with_entry(|e| if e.mode_total > 0 && e.modes.len() >= e.mode_total as usize { e.modes.iter().filter(|(k, _)| !e.hidden_modes.contains(k)).map(|(k, v)| (*k, v.clone())).collect::<std::collections::BTreeMap<_, _>>() } else { Default::default() }).unwrap_or_default();
        if own.is_empty() { t.iter().map(|(n, s)| (*n, s.to_string())).collect() } else { own.into_iter().map(|(n, s)| (n, t.iter().find(|m| m.0 == n).map(|m| m.1.to_string()).unwrap_or(s))).collect() }
    }
    pub fn set_mode(&self, name: &str) -> Result<()> {
        let all = self.modes(); let n = all.iter().find(|m| modes::same(&m.1, name)).map(|m| m.0).or_else(|| name.parse().ok())
            .ok_or_else(|| Error::Invalid(format!("no mode called '{name}'; this vehicle has {}", all.iter().map(|m| m.1.as_str()).collect::<Vec<_>>().join(", "))))?;
        self.command(&format!("mode {name}"), 176, [1.0, n as f32, 0.0, 0.0, 0.0, 0.0, 0.0])?;
        self.until(&format!("mode {name}"), 3.0, |s| s.custom_mode == n)
    }
    pub fn arm(&self, force: bool) -> Result<()> { self.command_wait("arm", 400, [1.0, if force { FORCE_ARM_MAGIC } else { 0.0 }, 0.0, 0.0, 0.0, 0.0, 0.0], Duration::from_secs(5))?; self.until("arm", 3.0, |s| s.armed) }
    /// `force` stops the motors even in flight.
    pub fn disarm(&self, force: bool) -> Result<()> { self.command("disarm", 400, [0.0, if force { FORCE_DISARM_MAGIC } else { 0.0 }, 0.0, 0.0, 0.0, 0.0, 0.0])?; self.until("disarm", 3.0, |s| !s.armed) }
    /// Copter: GUIDED + takeoff command. Plane: TAKEOFF mode at the given altitude. The vehicle must already be armed for a copter.
    pub fn takeoff(&self, alt: f32) -> Result<()> {
        if !(0.5..=5000.0).contains(&alt) { return Err(Error::Invalid(format!("takeoff altitude {alt} m is out of range"))); }
        match self.state()?.class {
            VehicleClass::Copter => { if self.state()?.mode != "GUIDED" { self.set_mode("GUIDED")?; } self.command("takeoff", 22, [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, alt]) }
            VehicleClass::Plane => { self.set_param("TKOFF_ALT", alt)?; self.set_mode("TAKEOFF") }
            _ => Err(Error::Invalid("this vehicle cannot take off".into())),
        }
    }
    /// Fly or drive to a point in GUIDED. `alt` is metres above home; None keeps the current height.
    pub fn goto(&self, lat: f64, lon: f64, alt: Option<f32>) -> Result<()> {
        if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) { return Err(Error::Invalid("position is out of range".into())); }
        let s = self.state()?; let z = match (alt, s.class) { (Some(a), _) => a, (None, VehicleClass::Rover) => 0.0, (None, _) => s.alt_rel.ok_or_else(|| Error::Invalid("altitude unknown; give one".into()))? };
        self.command_int("go to", 192, 6, [-1.0, 1.0, 0.0, f32::NAN], lat, lon, z)
    }
    pub fn change_altitude(&self, alt: f32) -> Result<()> { let s = self.state()?; match (s.lat, s.lon) { (Some(a), Some(o)) => { let t = if s.mode == "GUIDED" { s.nav_target.map(|t| (t.0, t.1)) } else { None }.unwrap_or((a, o)); self.goto(t.0, t.1, Some(alt)) } _ => Err(Error::Invalid("position unknown".into())) } }
    pub fn change_speed(&self, ms: f32) -> Result<()> { let k = if self.state()?.class == VehicleClass::Plane { 0.0 } else { 1.0 }; self.command("change speed", 178, [k, ms, -1.0, 0.0, 0.0, 0.0, 0.0]) }
    pub fn mission_start(&self) -> Result<()> { self.command("start mission", 300, [0.0; 7]) }
    pub fn set_current(&self, seq: u16) -> Result<()> { self.command("set waypoint", 224, [seq as f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]) }
    pub fn set_home_here(&self) -> Result<()> { self.command("set home", 179, [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]) }
    pub fn set_home(&self, lat: f64, lon: f64, alt_msl: f32) -> Result<()> { self.command_int("set home", 179, 0, [0.0; 4], lat, lon, alt_msl) }
    pub fn set_roi(&self, lat: f64, lon: f64, alt_rel: f32) -> Result<()> { self.command_int("point at", 195, 6, [0.0; 4], lat, lon, alt_rel) }
    pub fn fence_enable(&self, on: bool) -> Result<()> { self.command("fence", 207, [on as u8 as f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]) }
    pub fn set_servo(&self, ch: u8, pwm: u16) -> Result<()> { self.command("servo", 183, [ch as f32, pwm as f32, 0.0, 0.0, 0.0, 0.0, 0.0]) }
    pub fn set_relay(&self, n: u8, on: bool) -> Result<()> { self.command("relay", 181, [n as f32, on as u8 as f32, 0.0, 0.0, 0.0, 0.0, 0.0]) }
    /// Spins one motor. Order is ArduPilot's test order (A, B, C ...), starting at 1.
    pub fn motor_test(&self, motor: u8, throttle_pct: f32, secs: f32) -> Result<()> { if !(0.0..=100.0).contains(&throttle_pct) || !(0.0..=30.0).contains(&secs) { return Err(Error::Invalid("motor test: throttle must be 0-100 % and time at most 30 s".into())); } self.command("motor test", 209, [motor as f32, 0.0, throttle_pct, secs, 1.0, 0.0, 0.0]) }
    pub fn reboot(&self, bootloader: bool) -> Result<()> { if self.state()?.armed { return Err(Error::Invalid("disarm before rebooting".into())); } self.command("reboot", 246, [if bootloader { 3.0 } else { 1.0 }, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]) }
    pub fn prearm_checks(&self) -> Result<()> { self.command("pre-arm checks", 401, [0.0; 7]) }

    pub fn calibrate_gyro(&self) -> Result<()> { self.command_wait("gyro calibration", 241, [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], Duration::from_secs(30)) }
    pub fn calibrate_baro(&self) -> Result<()> { self.command_wait("barometer calibration", 241, [0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0], Duration::from_secs(30)) }
    pub fn calibrate_level(&self) -> Result<()> { self.command_wait("level calibration", 241, [0.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0], Duration::from_secs(30)) }
    pub fn calibrate_accel_simple(&self) -> Result<()> { self.command_wait("accelerometer calibration", 241, [0.0, 0.0, 0.0, 0.0, 4.0, 0.0, 0.0], Duration::from_secs(30)) }
    pub fn calibrate_accel(&self) -> Result<AccelCal> { let rx = self.hub.tap(Some(self.id.sys), &[76]); self.command("accelerometer calibration", 241, [0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0])?; Ok(AccelCal { v: self.clone(), rx, step: None }) }
    /// Progress appears in `VehicleState::mag_cal`.
    pub fn compass_start(&self) -> Result<()> { self.with_entry_mut(|e| e.state.mag_cal.clear());
        // Not every telemetry profile streams calibration progress.
        for m in [191, 192] { let _ = self.message_interval(m, 5.0); }
        self.command("compass calibration", 42424, [0.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0]) }
    pub fn compass_accept(&self) -> Result<()> { self.command("accept compass calibration", 42425, [0.0; 7]) }
    pub fn compass_cancel(&self) -> Result<()> { self.command("cancel compass calibration", 42426, [0.0; 7]) }
    /// Set compass offsets from a known heading, for vehicles too large to rotate.
    pub fn compass_large_vehicle(&self, heading_deg: f32) -> Result<()> { self.command_wait("compass calibration", 42006, [heading_deg, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], Duration::from_secs(10)) }
    pub fn message_interval(&self, msgid: u32, hz: f32) -> Result<()> { self.command("message rate", 511, [msgid as f32, if hz <= 0.0 { -1.0 } else { 1e6 / hz }, 0.0, 0.0, 0.0, 0.0, 0.0]) }
    /// RC override for joystick control; 0 releases a channel, u16::MAX leaves it alone. Must be repeated at about 10-20 Hz.
    pub fn rc_override(&self, ch: &[u16; 18]) {
        let mut b = [0u8; 38]; for i in 0..8 { b[i * 2..i * 2 + 2].copy_from_slice(&ch[i].to_le_bytes()); } b[16] = self.id.sys; b[17] = self.id.comp;
        // Channels 9-18 use the opposite convention: 0 or MAX = ignore, MAX-1 = release.
        for i in 8..18 { let v = match ch[i] { 0 => u16::MAX - 1, u16::MAX => 0, v => v }; b[2 + i * 2..4 + i * 2].copy_from_slice(&v.to_le_bytes()); }
        self.hub.send_raw(self.id.sys, 70, &b);
    }
    /// Teach the vehicle a signing key (SETUP_SIGNING). Send only over a trusted link such as USB.
    pub fn setup_signing(&self, key: &[u8; 32]) { let mut b = [0u8; 42]; let t = crate::now_us().saturating_sub(1_420_070_400_000_000) / 10; b[..8].copy_from_slice(&t.to_le_bytes()); b[8] = self.id.sys; b[9] = self.id.comp; b[10..].copy_from_slice(key); for _ in 0..2 { self.hub.send_raw(self.id.sys, 256, &b); } }
}
