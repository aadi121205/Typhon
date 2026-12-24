//! Automatic log checks in the manner of Mission Planner's log analyzer.
//!
//! Sources of the thresholds:
//! * DIAG: <https://ardupilot.org/copter/docs/common-diagnosing-problems-using-logs.html>
//! * VIBE: <https://ardupilot.org/copter/docs/common-measuring-vibration.html>
//! * MAG: <https://ardupilot.org/copter/docs/common-compass-setup-advanced.html>
//! * LA: `Tools/LogAnalyzer/tests` in the ArduPilot tree, present up to 4.5; the analyzer Mission Planner runs
//! * FW: constants in the firmware, named where used
//!
//! Limits marked "own" are choices made here because no published figure exists.

use crate::dataflash::{DataflashLog, Row};
use crate::info::within;
use crate::names::Vehicle;
use crate::series::{interpolate, Sample};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
pub enum Status {
    /// The log lacks the data, or the check makes no sense for this vehicle.
    NotApplicable,
    Pass,
    Warn,
    Fail,
}

/// A number behind a verdict.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Evidence {
    pub label: String,
    pub value: f64,
    pub unit: &'static str,
    /// Where to look in the log, seconds since boot.
    pub time: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct CheckResult {
    pub name: &'static str,
    pub status: Status,
    pub message: String,
    pub evidence: Vec<Evidence>,
}

struct Check {
    name: &'static str,
    status: Status,
    findings: Vec<String>,
    evidence: Vec<Evidence>,
}

impl Check {
    fn new(name: &'static str) -> Check {
        Check {
            name,
            status: Status::Pass,
            findings: Vec::new(),
            evidence: Vec::new(),
        }
    }
    fn finding(&mut self, status: Status, text: impl Into<String>) {
        self.status = self.status.max(status);
        self.findings.push(text.into());
    }
    fn value(
        &mut self,
        label: impl Into<String>,
        value: f64,
        unit: &'static str,
        time: Option<f64>,
    ) {
        if value.is_finite() {
            self.evidence.push(Evidence {
                label: label.into(),
                value,
                unit,
                time,
            });
        }
    }
    fn done(self, pass: impl Into<String>) -> CheckResult {
        let message = if self.findings.is_empty() {
            pass.into()
        } else {
            self.findings.join("; ")
        };
        CheckResult {
            name: self.name,
            status: self.status,
            message,
            evidence: self.evidence,
        }
    }
    fn not_applicable(self, why: &str) -> CheckResult {
        CheckResult {
            name: self.name,
            status: Status::NotApplicable,
            message: why.into(),
            evidence: self.evidence,
        }
    }
}

/// What the checks share.
struct Context<'a> {
    log: &'a DataflashLog,
    vehicle: Option<Vehicle>,
    end: f64,
    armed: Option<Vec<(f64, f64)>>,
    /// `None` if unknown or if the vehicle never flew.
    flight: Option<Vec<(f64, f64)>>,
    /// The part worth judging: in flight, else armed, else everything.
    window: Vec<(f64, f64)>,
}

fn fold_max(s: &[Sample]) -> Option<Sample> {
    s.iter().copied().max_by(|a, b| a.1.total_cmp(&b.1))
}
fn fold_min(s: &[Sample]) -> Option<Sample> {
    s.iter().copied().min_by(|a, b| a.1.total_cmp(&b.1))
}
fn mean(s: &[Sample]) -> f64 {
    s.iter().map(|v| v.1).sum::<f64>() / s.len() as f64
}
fn percentile(s: &[Sample], p: f64) -> Option<f64> {
    let mut v: Vec<f64> = s.iter().map(|s| s.1).collect();
    let i = ((v.len().checked_sub(1)?) as f64 * p).round() as usize;
    Some(*v.select_nth_unstable_by(i, f64::total_cmp).1)
}
/// Share of samples (0 to 1) that satisfy a condition.
fn share(s: &[Sample], bad: impl Fn(f64) -> bool) -> f64 {
    s.iter().filter(|v| bad(v.1)).count() as f64 / s.len().max(1) as f64
}
/// Longest uninterrupted time a condition holds: start and seconds. A gap over a second in the data ends the run.
fn longest_run(s: &[Sample], bad: impl Fn(f64) -> bool) -> (f64, f64) {
    let mut best = (0.0, 0.0);
    for run in s.chunk_by(|a, b| bad(a.1) == bad(b.1) && (0.0..1.0).contains(&(b.0 - a.0))) {
        let length = run[run.len() - 1].0 - run[0].0;
        if bad(run[0].1) && (length > best.1 || best == (0.0, 0.0)) {
            best = (run[0].0, length);
        }
    }
    best
}
/// Sum of the increases of a counter that may restart from zero.
fn increase(s: &[Sample]) -> f64 {
    s.windows(2).map(|w| (w[1].1 - w[0].1).max(0.0)).sum()
}

impl Context<'_> {
    /// Series cut to the window; empty if the log lacks it.
    fn series(&self, message: &str, instance: Option<i64>, field: &str) -> Vec<Sample> {
        let mut s = self
            .log
            .series(message, instance, field)
            .unwrap_or_default();
        s.retain(|v| within(&self.window, v.0));
        s
    }

    fn rows(
        &self,
        message: &str,
        instance: Option<i64>,
        get: impl Fn(&Row) -> Option<f64>,
    ) -> Vec<Sample> {
        let rows = self.log.rows(message, instance);
        rows.filter_map(|r| Some((r.time()?, get(&r)?)))
            .filter(|s| within(&self.window, s.0))
            .collect()
    }

    fn instances(&self, message: &str) -> Vec<Option<i64>> {
        let all: Vec<_> = self
            .log
            .instances(message)
            .into_iter()
            .map(|(i, _)| Some(i))
            .collect();
        if all.is_empty() && self.log.has_message(message) {
            return vec![None];
        }
        all
    }

    /// Throttle output, 0 to 1.
    fn throttle(&self) -> Vec<Sample> {
        for (message, field) in [("CTUN", "ThO"), ("CTUN", "ThrOut"), ("THR", "ThrOut")] {
            let mut s = self.series(message, None, field);
            if let Some((_, max)) = fold_max(&s) {
                // Percent on planes, rovers and old copters; per mille on the oldest.
                let full = if max > 110.0 {
                    1000.0
                } else if max > 1.5 {
                    100.0
                } else {
                    1.0
                };
                s.iter_mut().for_each(|v| v.1 /= full);
                return s;
            }
        }
        Vec::new()
    }

    fn vibration(&self) -> CheckResult {
        let mut c = Check::new("Vibration");
        let mut any = false;
        for imu in self.instances("VIBE") {
            let n = imu.unwrap_or(0);
            let mut worst: Option<(Sample, f64, f64)> = None;
            for axis in ["VibeX", "VibeY", "VibeZ"] {
                let s = self.series("VIBE", imu, axis);
                let Some(max) = fold_max(&s) else { continue };
                any = true;
                let (over30, over60) = (share(&s, |v| v > 30.0), share(&s, |v| v > 60.0));
                c.value(format!("IMU{n} {axis} mean"), mean(&s), "m/s/s", None);
                c.value(format!("IMU{n} {axis} max"), max.1, "m/s/s", Some(max.0));
                if worst.is_none_or(|w| over30 > w.1 || (over30 == w.1 && max.1 > w.0 .1)) {
                    worst = Some((max, over30, over60));
                }
            }
            // VIBE: "below 30 m/s/s are normally acceptable", "above 60 nearly always have problems", and levels should
            // be "mostly below 30". What counts as mostly is ours (own): 5 % of the time above 30, 1 % above 60.
            if let Some((max, over30, over60)) = worst {
                let text = format!(
                    "IMU{n} up to {:.0} m/s/s, above 30 for {:.0} % of the time",
                    max.1,
                    over30 * 100.0
                );
                if over60 > 0.01 {
                    c.finding(Status::Fail, text);
                } else if over30 > 0.05 || max.1 > 60.0 {
                    c.finding(Status::Warn, text);
                }
            }
            // VIBE: clipping should be zero, "low numbers (<100) are likely ok". Before 4.1 one message had a counter
            // for each accelerometer.
            for field in ["Clip", "Clip0", "Clip1", "Clip2"] {
                let s = self.series("VIBE", imu, field);
                if s.is_empty() {
                    continue;
                }
                let clips = increase(&s);
                let label = if field == "Clip" {
                    format!("IMU{n} clipping")
                } else {
                    field.to_string()
                };
                c.value(&label, clips, "", None);
                if clips >= 100.0 {
                    c.finding(
                        Status::Warn,
                        format!("{label}: {clips:.0} accelerometer clips"),
                    );
                }
            }
        }
        if !any {
            return c.not_applicable("No VIBE data");
        }
        c.done("Vibration levels are normal")
    }

    fn compass(&self) -> CheckResult {
        let mut c = Check::new("Compass");
        let throttle = self.throttle();
        let offset_limit = self
            .log
            .param("COMPASS_OFFS_MAX")
            .filter(|v| *v > 0.0)
            .unwrap_or(1800.0);
        let mut any = false;
        for mag in self.instances("MAG") {
            let n = mag.unwrap_or(0);
            // Raw values are milligauss in all versions.
            let length = |r: &Row, f: [&str; 3]| {
                Some((r.raw(f[0])?.powi(2) + r.raw(f[1])?.powi(2) + r.raw(f[2])?.powi(2)).sqrt())
            };
            let field: Vec<Sample> = self.rows("MAG", mag, |r| {
                length(r, ["MagX", "MagY", "MagZ"]).filter(|v| *v > 0.0)
            });
            let (Some(median), Some(low), Some(high)) = (
                percentile(&field, 0.5),
                percentile(&field, 0.01),
                percentile(&field, 0.99),
            ) else {
                continue;
            };
            any = true;
            c.value(format!("MAG{n} field strength"), median, "mGauss", None);
            // DIAG: "The length of the mag_field can be anywhere from 120 ~ 550". FW: AP_Arming refuses to arm outside
            // 185 to 875 (AP_ARMING_COMPASS_MAGFIELD_MIN and _MAX). The natural field reaches 650 near the magnetic
            // poles and 580 in Canberra, so 550 would warn about healthy compasses.
            if !(120.0..=875.0).contains(&median) {
                c.finding(
                    Status::Fail,
                    format!("MAG{n} field strength {median:.0} mGauss is implausible"),
                );
            } else if !(185.0..=650.0).contains(&median) {
                c.finding(Status::Warn, format!("MAG{n} field strength {median:.0} mGauss is unusual (Earth has 250 to 650)"));
            }
            // LA TestCompass: warns at 25 % and fails at 35 % between extremes. Without the outer 1 % at each end, and
            // only as a warning, because turning a vehicle with imperfect calibration does this as well.
            let variation = (high - low) / median * 100.0;
            c.value(format!("MAG{n} field variation"), variation, "%", None);
            if variation > 35.0 {
                c.finding(
                    Status::Warn,
                    format!("MAG{n} field strength varies by {variation:.0} %"),
                );
            }
            // MAG, DIAG: interference below 30 % acceptable, 30 to 60 % grey zone, above bad. Measured as the change of
            // the median field between the lowest and highest quarter of the throttle values.
            if let (Some(t25), Some(t75)) =
                (percentile(&throttle, 0.25), percentile(&throttle, 0.75))
            {
                let mut at_low = Vec::new();
                let mut at_high = Vec::new();
                for s in &field {
                    match interpolate(&throttle, s.0) {
                        Some(t) if t <= t25 => at_low.push(*s),
                        Some(t) if t >= t75 => at_high.push(*s),
                        _ => {}
                    }
                }
                if let (true, Some(a), Some(b)) = (
                    t75 - t25 > 0.05,
                    percentile(&at_low, 0.5),
                    percentile(&at_high, 0.5),
                ) {
                    let interference = (b - a).abs() / a * 100.0;
                    c.value(
                        format!("MAG{n} change with throttle"),
                        interference,
                        "%",
                        None,
                    );
                    let text = format!("MAG{n} field changes by {interference:.0} % with throttle");
                    if interference > 60.0 {
                        c.finding(Status::Fail, text);
                    } else if interference > 30.0 {
                        c.finding(Status::Warn, text);
                    }
                }
            }
            // MAG: offsets above 600 suggest interference. FW: arming needs them within COMPASS_OFFS_MAX (1800).
            let offsets = self.rows("MAG", mag, |r| length(r, ["OfsX", "OfsY", "OfsZ"]));
            if let Some((t, offset)) = fold_max(&offsets) {
                c.value(format!("MAG{n} offset"), offset, "mGauss", Some(t));
                let text = format!("MAG{n} offsets are large ({offset:.0} mGauss)");
                if offset > offset_limit {
                    c.finding(Status::Fail, text);
                } else if offset > 600.0 {
                    c.finding(Status::Warn, text);
                }
            }
        }
        if !any {
            return c.not_applicable("No compass data");
        }
        c.done("Compass field and offsets are normal")
    }

    fn gps(&self) -> CheckResult {
        let mut c = Check::new("GPS");
        let mut any = false;
        for gps in self.instances("GPS") {
            let n = gps.unwrap_or(0);
            let status = self.rows("GPS", gps, |r| r.raw("Status"));
            if status.is_empty() {
                continue;
            }
            any = true;
            let first_fix = status.iter().find(|s| s.1 >= 3.0).map(|s| s.0);
            let Some(first_fix) = first_fix else {
                c.finding(Status::Warn, format!("GPS{n} never had a 3D fix"));
                continue;
            };
            let after: Vec<Sample> = status.into_iter().filter(|s| s.0 >= first_fix).collect();
            let (t, lost) = longest_run(&after, |s| s < 3.0);
            if share(&after, |s| s < 3.0) > 0.0 {
                c.value(
                    format!("GPS{n} longest time without 3D fix"),
                    lost,
                    "s",
                    Some(t),
                );
                c.finding(Status::Fail, format!("GPS{n} lost its 3D fix at {t:.0} s"));
            }
            let fixed = |s: Vec<Sample>| {
                s.into_iter()
                    .filter(|v| v.0 >= first_fix)
                    .collect::<Vec<_>>()
            };
            // DIAG: HDop above 2 "could indicate the GPS positions are not good", fewer than 12 satellites "is also
            // bad". LA TestGPSGlitch fails at HDop above 10 or fewer than 5 satellites. Short dips pass (own: 1 %).
            let hdop = fixed(self.series("GPS", gps, "HDop"));
            if let Some((t, max)) = fold_max(&hdop) {
                c.value(format!("GPS{n} max HDop"), max, "", Some(t));
                if max > 10.0 {
                    c.finding(Status::Fail, format!("GPS{n} HDop reached {max:.1}"));
                } else if share(&hdop, |v| v > 2.0) > 0.01 {
                    c.finding(
                        Status::Warn,
                        format!("GPS{n} HDop up to {max:.1}, should stay below 2"),
                    );
                }
            }
            let sats = fixed(self.series("GPS", gps, "NSats"));
            if let Some((t, min)) = fold_min(&sats) {
                c.value(format!("GPS{n} min satellites"), min, "", Some(t));
                if min < 5.0 {
                    c.finding(Status::Fail, format!("GPS{n} down to {min:.0} satellites"));
                } else if share(&sats, |v| v < 12.0) > 0.01 {
                    c.finding(
                        Status::Warn,
                        format!("GPS{n} down to {min:.0} satellites, 12 or more are good"),
                    );
                }
            }
            if let Some((t, metres)) = self.position_jump(gps) {
                c.value(format!("GPS{n} position jump"), metres, "m", Some(t));
                c.finding(
                    Status::Warn,
                    format!("GPS{n} position jumped {metres:.0} m at {t:.0} s"),
                );
            }
        }
        if !any {
            return c.not_applicable("No GPS data");
        }
        // FW: LogErrorSubsystem::GPS = 11, LogErrorCode::GPS_GLITCH = 2.
        let glitches: Vec<_> = self
            .log
            .errors()
            .into_iter()
            .filter(|e| e.subsystem == 11 && e.code == 2)
            .collect();
        if let Some(first) = glitches.first() {
            c.value(
                "GPS glitches reported",
                glitches.len() as f64,
                "",
                first.time,
            );
            c.finding(
                Status::Fail,
                format!("GPS glitches reported by the autopilot: {}", glitches.len()),
            );
        }
        c.done("GPS quality is good")
    }

    /// Largest step between fixes that the reported speed does not explain (own: by more than 10 m).
    fn position_jump(&self, gps: Option<i64>) -> Option<Sample> {
        let speed = self.series("GPS", gps, "Spd");
        let track = self.log.gps_track(gps);
        let mut worst: Option<Sample> = None;
        for w in track
            .windows(2)
            .filter(|w| within(&self.window, w[0].time) && within(&self.window, w[1].time))
        {
            let dt = w[1].time - w[0].time;
            // After a longer gap the vehicle may be anywhere.
            if !(0.0..=1.0).contains(&dt) {
                continue;
            }
            let north = (w[1].lat - w[0].lat) * 111_320.0;
            let east = ((w[1].lon - w[0].lon + 180.0).rem_euclid(360.0) - 180.0)
                * 111_320.0
                * w[0].lat.to_radians().cos();
            let v = interpolate(&speed, w[0].time)
                .unwrap_or(0.0)
                .max(interpolate(&speed, w[1].time).unwrap_or(0.0));
            let excess = north.hypot(east) - v * dt;
            if excess > 10.0 && worst.is_none_or(|w| excess > w.1) {
                worst = Some((w[1].time, excess));
            }
        }
        worst
    }

    fn battery(&self) -> CheckResult {
        let mut c = Check::new("Battery");
        let mut any = false;
        let message = if self.log.has_message("BAT") {
            "BAT"
        } else {
            "CURR"
        };
        for battery in self.instances(message) {
            let n = battery.unwrap_or(0);
            let volts = self.series(message, battery, "Volt");
            let (Some((_, max)), Some((t, min))) = (fold_max(&volts), fold_min(&volts)) else {
                continue;
            };
            // A monitor that is configured but not connected reads next to nothing.
            if max < 2.0 {
                continue;
            }
            any = true;
            c.value(format!("Battery {} max", n + 1), max, "V", None);
            c.value(format!("Battery {} min", n + 1), min, "V", Some(t));
            if let Some((t, amps)) = fold_max(&self.series(message, battery, "Curr")) {
                c.value(format!("Battery {} max current", n + 1), amps, "A", Some(t));
            }
            // VoltR is the resting voltage the autopilot estimates, so the difference is the sag under load.
            let resting = self.series(message, battery, "VoltR");
            let sag: Vec<Sample> = volts
                .iter()
                .filter_map(|v| Some((v.0, (1.0 - v.1 / interpolate(&resting, v.0)?) * 100.0)))
                .collect();
            if let Some((t, sag)) = fold_max(&sag) {
                c.value(format!("Battery {} max sag", n + 1), sag, "%", Some(t));
                // Own: a healthy pack loses about a tenth under full load.
                if sag > 15.0 {
                    c.finding(
                        Status::Warn,
                        format!("Battery {} sags by {sag:.0} % under load", n + 1),
                    );
                }
            }
            // The limits the owner set. FW: the failsafe needs BATT_LOW_TIMER (10 s by default) below the limit.
            let prefix = if n == 0 {
                "BATT".to_string()
            } else {
                format!("BATT{}", n + 1)
            };
            let limit = |name: &str| {
                self.log
                    .param(&format!("{prefix}_{name}"))
                    .filter(|v| *v > 0.0)
            };
            for (name, status) in [("CRT_VOLT", Status::Fail), ("LOW_VOLT", Status::Warn)] {
                let Some(limit) = limit(name) else { continue };
                let (t, seconds) = longest_run(&volts, |v| v < limit);
                if seconds > 1.0 {
                    c.value(
                        format!("Battery {} time below {name}", n + 1),
                        seconds,
                        "s",
                        Some(t),
                    );
                    let text = format!(
                        "Battery {} below {prefix}_{name} ({limit:.1} V) for {seconds:.0} s",
                        n + 1
                    );
                    c.finding(status, text);
                    break;
                }
            }
        }
        let vcc = {
            let s = self.series("POWR", None, "Vcc");
            if s.is_empty() {
                self.series("CURR", None, "Vcc")
            } else {
                s
            }
        };
        // Old logs have millivolts. A board that cannot measure it logs zero.
        if let (Some((_, max)), Some((t, min))) = (fold_max(&vcc), fold_min(&vcc)) {
            let unit = if max > 100.0 { 1000.0 } else { 1.0 };
            let (min, max) = (min / unit, max / unit);
            if max > 1.0 {
                any = true;
                c.value("Board voltage min", min, "V", Some(t));
                c.value("Board voltage variation", max - min, "V", None);
                // FW: BRD_VBUS_MIN defaults to 4.3 V. LA TestVCC: variation should stay below 0.3 V; DIAG calls 0.10 to
                // 0.15 V normal.
                let limit = self
                    .log
                    .param("BRD_VBUS_MIN")
                    .filter(|v| *v > 0.0)
                    .unwrap_or(4.3);
                if min < limit {
                    c.finding(Status::Fail, format!("Board voltage fell to {min:.2} V"));
                } else if max - min > 0.3 {
                    c.finding(
                        Status::Warn,
                        format!("Board voltage varies by {:.2} V", max - min),
                    );
                }
            }
        }
        if !any {
            return c.not_applicable("No battery or board voltage data");
        }
        c.done("Voltages are normal")
    }

    /// DIAG: brownouts "can normally be recognised by the logs suddenly ending while the vehicle is still in the air".
    fn log_end(&self) -> CheckResult {
        let mut c = Check::new("Log end");
        let Some(armed) = &self.armed else {
            return c.not_applicable("No arming information");
        };
        if armed.is_empty() {
            return c.not_applicable("Never armed");
        }
        let still = |p: &Option<Vec<(f64, f64)>>| {
            p.as_ref()
                .and_then(|p| p.last())
                .is_some_and(|p| p.1 >= self.end)
        };
        let altitude = self.log.altitude().and_then(|a| a.last().copied());
        if let Some((t, alt)) = altitude {
            c.value("Last altitude", alt, "m", Some(t));
        }
        // LA TestBrownout: armed and higher than 3 m.
        let high = altitude.filter(|a| a.1 > 3.0);
        let damaged = self
            .log
            .skipped_ranges()
            .last()
            .is_some_and(|r| r.offset + r.len >= self.log.size());
        if still(&self.armed) {
            c.value("Log end", self.end, "s", Some(self.end));
            let place = high
                .map(|a| format!(" at {:.0} m", a.1))
                .unwrap_or_default();
            if damaged {
                c.finding(Status::Warn, format!("The end of the file is damaged; the last data is from an armed vehicle{place}"));
            } else if still(&self.flight) || (high.is_some() && self.flight.is_none()) {
                c.finding(
                    Status::Fail,
                    format!("Log ends in flight{place}: power loss, crash or lost log?"),
                );
            } else {
                c.finding(Status::Warn, "Log ends while still armed on the ground");
            }
        }
        c.done("Vehicle was disarmed before the log ended")
    }

    fn ekf(&self) -> CheckResult {
        let mut c = Check::new("EKF");
        let Some(message) = ["XKF4", "NKF4"]
            .into_iter()
            .find(|m| self.log.has_message(m))
        else {
            return c.not_applicable("No EKF data");
        };
        // FW: Copter's EKF failsafe acts on variances above FS_EKF_THRESH (0.8) that last a second
        // (EKF_CHECK_ITERATIONS_MAX). At 1.0 the EKF rejects the measurement (LogStructure.h of AP_NavEKF3).
        let limit = self
            .log
            .param("FS_EKF_THRESH")
            .filter(|v| *v > 0.0)
            .unwrap_or(0.8)
            .min(1.0);
        let mut any = false;
        for core in self.instances(message) {
            let n = core.unwrap_or(0);
            let core_name = format!(
                "{} core {n}",
                if message == "XKF4" { "EKF3" } else { "EKF2" }
            );
            for (field, what) in [
                ("SV", "velocity"),
                ("SP", "position"),
                ("SH", "height"),
                ("SM", "compass"),
                ("SVT", "airspeed"),
            ] {
                let s = self.series(message, core, field);
                let Some((t, max)) = fold_max(&s) else {
                    continue;
                };
                any = true;
                c.value(format!("{core_name} {what} max"), max, "", Some(t));
                // Judge a core only while it was in use; idle ones may do as they like.
                let used = self.rows(message, core, |r| {
                    let primary = r.int("PI").is_none_or(|p| p == n);
                    r.num(field).filter(|_| primary)
                });
                let (rejected_at, rejected) = longest_run(&used, |v| v >= 1.0);
                let (high_at, high) = longest_run(&used, |v| v > limit);
                if rejected >= 1.0 {
                    c.finding(Status::Fail, format!("{core_name} rejected {what} data for {rejected:.1} s at {rejected_at:.0} s"));
                } else if high >= 1.0 {
                    c.finding(Status::Warn, format!("{core_name} {what} variance above {limit:.1} for {high:.1} s at {high_at:.0} s"));
                }
            }
        }
        if !any {
            return c.not_applicable("No EKF data for this part of the log");
        }
        // FW: subsystems EKFCHECK = 16 and FAILSAFE_EKFINAV = 17. They also trip on a lost position estimate, which does
        // not show in the variances.
        let errors = self.log.errors();
        let mut errors = errors.iter().filter(|e| {
            matches!(e.subsystem, 16 | 17)
                && !e.resolved
                && e.time.is_some_and(|t| within(&self.window, t))
        });
        if let Some(e) = errors.next() {
            let t = e.time.unwrap_or_default();
            c.value(
                "EKF errors reported",
                1.0 + errors.count() as f64,
                "",
                Some(t),
            );
            c.finding(
                Status::Fail,
                format!("Autopilot declared the EKF unhealthy at {t:.0} s"),
            );
        }
        c.done("EKF innovations are within limits")
    }

    /// RCOU channel numbers of the motors.
    fn motor_channels(&self) -> Vec<usize> {
        // FW: SRV_Channel functions k_motor1..8 = 33..40, k_motor9..12 = 82..85.
        let motors: Vec<usize> = (1..=16)
            .filter(|i| {
                let function = self.log.param(&format!("SERVO{i}_FUNCTION")).unwrap_or(0.0) as i64;
                (33..=40).contains(&function) || (82..=85).contains(&function)
            })
            .collect();
        if !motors.is_empty()
            || self.log.has_message("PARM") && self.log.param("SERVO1_FUNCTION").is_some()
        {
            return motors;
        }
        // FW: AP_Motors_Class.h motor_frame_class.
        let count = match self.log.param("FRAME_CLASS").unwrap_or(1.0) as i64 {
            2 | 5 => 6,
            3 | 4 => 8,
            0 | 1 => 4,
            _ => 0,
        };
        (1..=count).collect()
    }

    fn motor_balance(&self) -> CheckResult {
        let mut c = Check::new("Motor balance");
        if self.vehicle != Some(Vehicle::Copter) {
            return c.not_applicable("Only for multirotors");
        }
        if self.flight.is_none() {
            return c.not_applicable("No flight in this log");
        }
        // FW: frame class 7 is a tricopter, whose motors never run equally.
        if self.log.param("FRAME_CLASS") == Some(7.0) {
            return c.not_applicable("Not for tricopters");
        }
        let mut averages = Vec::new();
        for channel in self.motor_channels() {
            let message = if channel <= 14 { "RCOU" } else { "RCO2" };
            let s = [
                format!("C{channel}"),
                format!("Ch{channel}"),
                format!("Chan{channel}"),
            ]
            .iter()
            .map(|f| self.series(message, None, f))
            .find(|s| !s.is_empty());
            let Some(s) = s else { continue };
            let average = mean(&s);
            c.value(format!("Output {channel} average"), average, "us", None);
            averages.push((channel, average));
        }
        if averages.len() < 3 {
            return c.not_applicable("No motor output data");
        }
        let high = averages
            .iter()
            .copied()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap_or_default();
        let low = averages
            .iter()
            .copied()
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap_or_default();
        let spread = high.1 - low.1;
        c.value("Difference", spread, "us", None);
        let text = format!(
            "Output {} averages {spread:.0} us more than output {}: weight, twisted or weak motor?",
            high.0, low.0
        );
        // LA TestMotorBalance: warn above 75, fail above 150.
        if spread > 150.0 {
            c.finding(Status::Fail, text);
        } else if spread > 75.0 {
            c.finding(Status::Warn, text);
        }
        c.done("Motors work equally hard")
    }

    fn attitude(&self) -> CheckResult {
        let mut c = Check::new("Attitude tracking");
        if self
            .vehicle
            .is_some_and(|v| matches!(v, Vehicle::Rover | Vehicle::Tracker))
        {
            return c.not_applicable("Not for this vehicle type");
        }
        if self.flight.is_none() && self.vehicle != Some(Vehicle::Sub) {
            return c.not_applicable("No flight in this log");
        }
        let mut any = false;
        for (axis, desired, actual) in [("Roll", "DesRoll", "Roll"), ("Pitch", "DesPitch", "Pitch")]
        {
            let error = self.rows("ATT", None, |r| {
                Some(f64::abs(
                    (r.num(actual)? - r.num(desired)? + 180.0).rem_euclid(360.0) - 180.0,
                ))
            });
            let Some((t, max)) = fold_max(&error) else {
                continue;
            };
            any = true;
            let rms = (error.iter().map(|e| e.1 * e.1).sum::<f64>() / error.len() as f64).sqrt();
            c.value(format!("{axis} error RMS"), rms, "deg", None);
            c.value(format!("{axis} error max"), max, "deg", Some(t));
            // DIAG: mechanical failures show as "a sudden divergence in the desired roll and pitch vs the vehicle's
            // actual roll and pitch". FW: crash_check.cpp treats 30 degrees (CRASH_CHECK_ANGLE_DEVIATION_DEG) as out of
            // control. The durations and the lower limits are ours (own).
            let (t30, s30) = longest_run(&error, |e| e > 30.0);
            let (t15, s15) = longest_run(&error, |e| e > 15.0);
            if s30 >= 0.5 {
                c.finding(
                    Status::Fail,
                    format!("{axis} off by more than 30 deg for {s30:.1} s at {t30:.0} s"),
                );
            } else if s15 >= 0.5 {
                c.finding(
                    Status::Warn,
                    format!("{axis} off by more than 15 deg for {s15:.1} s at {t15:.0} s"),
                );
            } else if rms > 5.0 {
                c.finding(
                    Status::Warn,
                    format!("{axis} follows poorly, RMS error {rms:.1} deg"),
                );
            }
        }
        if !any {
            return c.not_applicable("No attitude data");
        }
        c.done("Roll and pitch follow the demand")
    }

    /// DIAG: look for `ERR` messages.
    fn failsafes(&self) -> CheckResult {
        let mut c = Check::new("Failsafes and errors");
        let mut counts: Vec<(String, Status, usize, Option<f64>)> = Vec::new();
        for e in self.log.errors().into_iter().filter(|e| !e.resolved) {
            // Failsafes, crash, thrust loss, internal error; anything else is a nuisance or a symptom.
            let status = match (e.subsystem, e.code) {
                (5..=9 | 12 | 16 | 17 | 23 | 25..=27 | 29..=31, _) => Status::Fail,
                _ => Status::Warn,
            };
            let text = format!("{}: {}", e.subsystem_name, e.description);
            match counts.iter_mut().find(|c| c.0 == text) {
                Some(c) => c.2 += 1,
                None => counts.push((text, status, 1, e.time)),
            }
        }
        for (text, status, count, time) in counts {
            c.value(&text, count as f64, "", time);
            let times = if count > 1 {
                format!(" ({count} times)")
            } else {
                String::new()
            };
            c.finding(status, text + &times);
        }
        c.done("No errors logged")
    }

    fn pre_arm(&self) -> CheckResult {
        let mut c = Check::new("Pre-arm checks");
        if !self.log.has_message("MSG") {
            return c.not_applicable("No text messages");
        }
        let mut counts: Vec<(String, usize, Option<f64>)> = Vec::new();
        for m in self.log.messages() {
            // FW: AP_Arming::check_failed() prefixes "PreArm: " or, on an arming attempt, "Arm: ".
            let Some(reason) = m
                .text
                .strip_prefix("PreArm: ")
                .or_else(|| m.text.strip_prefix("Arm: "))
            else {
                continue;
            };
            match counts.iter_mut().find(|c| c.0 == reason) {
                Some(c) => c.1 += 1,
                None => counts.push((reason.to_string(), 1, m.time)),
            }
        }
        for (reason, count, time) in counts {
            c.value(&reason, count as f64, "", time);
            c.finding(Status::Warn, reason);
        }
        c.done("No failures logged")
    }

    fn dropouts(&self) -> CheckResult {
        let mut c = Check::new("Log dropouts");
        let total = self.log.message_count() as f64;
        let dropped = increase(&self.log.series("DSF", None, "Dp").unwrap_or_default());
        c.value("Messages dropped", dropped, "", None);
        if dropped > 0.0 {
            // Own: a few lost messages do not harm, one in a hundred makes the log doubtful.
            let status = if dropped > total * 0.01 {
                Status::Fail
            } else {
                Status::Warn
            };
            c.finding(
                status,
                format!("{dropped:.0} messages were dropped while logging"),
            );
        }
        let skipped = self.log.skipped_bytes();
        c.value("Unreadable bytes", skipped as f64, "B", None);
        if skipped > 0 {
            let status = if skipped as f64 > self.log.size() as f64 * 0.01 {
                Status::Fail
            } else {
                Status::Warn
            };
            c.finding(status, format!("{skipped} bytes of the file are damaged"));
        }
        // Gaps in a message that is logged steadily (own: over half a second).
        let steady = ["IMU", "ATT"]
            .iter()
            .map(|m| self.log.series(m, None, "TimeUS").unwrap_or_default())
            .find(|s| !s.is_empty());
        if let Some(s) = steady {
            let gaps = s
                .windows(2)
                .map(|w| (w[0].0, w[1].0 - w[0].0))
                .filter(|g| g.1 > 0.5 && self.in_one_log(g));
            let gaps: Vec<Sample> = gaps.collect();
            if let Some((t, seconds)) = fold_max(&gaps) {
                c.value("Longest gap", seconds, "s", Some(t));
                c.finding(
                    Status::Warn,
                    format!(
                        "Gaps in the data: {}, the longest {seconds:.1} s",
                        gaps.len()
                    ),
                );
            }
        }
        // LA TestPerformance: over 6 % slow loops is suspicious, over 10 % bad.
        let slow = self.rows("PM", None, |r| {
            let loops = r
                .raw("NL")
                .or_else(|| r.raw("NLoop"))
                .filter(|n| *n > 0.0)?;
            Some(r.raw("NLon")? / loops * 100.0)
        });
        if let Some((t, max)) = fold_max(&slow) {
            c.value("Slow main loops", max, "%", Some(t));
            if max > 6.0 {
                c.finding(
                    Status::Warn,
                    format!("Up to {max:.0} % of the main loops ran late"),
                );
            }
        }
        if self.log.time_reversals() > 0 {
            c.value(
                "Time jumps back",
                self.log.time_reversals() as f64,
                "",
                None,
            );
            c.finding(
                Status::Warn,
                "Time runs backwards: the file mixes several logs",
            );
        }
        c.done("No data lost")
    }

    /// Logging stops while disarmed unless LOG_DISARMED is set, so only gaps while armed count.
    fn in_one_log(&self, gap: &Sample) -> bool {
        self.armed
            .as_ref()
            .is_none_or(|armed| armed.iter().any(|p| gap.0 >= p.0 && gap.0 + gap.1 <= p.1))
    }
}

impl DataflashLog {
    /// Run all checks. Vibration, compass, GPS, battery and EKF are judged in flight if the log shows a flight, else
    /// while armed, else over the whole log.
    pub fn analyze(&self) -> Vec<CheckResult> {
        let (start, end) = self.time_range().unwrap_or_default();
        let armed = self.armed_periods();
        let flight = self.flight_periods().filter(|p| !p.is_empty());
        let window = flight
            .clone()
            .or_else(|| armed.clone().filter(|p| !p.is_empty()))
            .unwrap_or_else(|| vec![(start, end)]);
        let c = Context {
            log: self,
            vehicle: self.vehicle(),
            end,
            armed,
            flight,
            window,
        };
        vec![
            c.vibration(),
            c.compass(),
            c.gps(),
            c.battery(),
            c.log_end(),
            c.ekf(),
            c.motor_balance(),
            c.attitude(),
            c.failsafes(),
            c.pre_arm(),
            c.dropouts(),
        ]
    }
}
