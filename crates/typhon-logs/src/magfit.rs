//! Compass calibration from a flight log, after the method of MAVProxy's `magfit`.
//!
//! The calibration that was active while the log was recorded is taken off each sample to get the raw field. Offsets,
//! scale, diagonals, off-diagonals and motor compensation are then fitted so that the corrected field, levelled with
//! the roll and pitch of the autopilot, has the horizontal and vertical strength the earth field has at that place.
//! Heading is not used, so the answer does not depend on the old compass calibration.

use std::collections::HashMap;

use crate::dataflash::{DataflashLog, Row};
use crate::geomag::{earth_field, EarthField};
use crate::solve;

/// Samples used for fitting; the errors reported are over all of them.
const FIT_SAMPLES: usize = 3000;
const MAX_OFFSET: f64 = 1500.0;
const MAX_CMOT: f64 = 10.0;
/// Heading sectors of 10 degrees that must have been visited.
const MIN_HEADING_SECTORS: u32 = 27;

#[derive(Debug, Clone, Default)]
pub struct MagFitOptions {
    /// Use this earth field instead of the one for the position in the log.
    pub field: Option<EarthField>,
    /// Do not fit diagonals and off-diagonals.
    pub no_elliptical: bool,
    /// Do not fit motor compensation.
    pub no_motor: bool,
    /// Use only this part of the log, seconds since boot.
    pub time_range: Option<(f64, f64)>,
}

/// One compass calibration, as ArduPilot applies it: `field = M * scale * (raw + offsets) + motor * current`.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct Calibration {
    pub offsets: [f64; 3],
    pub scale: f64,
    pub diagonals: [f64; 3],
    pub off_diagonals: [f64; 3],
    /// Milligauss per amp (or per unit of throttle for `COMPASS_MOTCT` 1).
    pub motor: [f64; 3],
}

impl Default for Calibration {
    fn default() -> Self {
        Calibration {
            offsets: [0.0; 3],
            scale: 1.0,
            diagonals: [1.0; 3],
            off_diagonals: [0.0; 3],
            motor: [0.0; 3],
        }
    }
}

type M3 = [[f64; 3]; 3];
type V3 = [f64; 3];

fn matrix(diagonals: V3, off: V3) -> M3 {
    [
        [diagonals[0], off[0], off[1]],
        [off[0], diagonals[1], off[2]],
        [off[1], off[2], diagonals[2]],
    ]
}

fn mul(m: &M3, v: V3) -> V3 {
    std::array::from_fn(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2])
}

fn invert(m: &M3) -> Option<M3> {
    let c = |r: usize, k: usize| {
        m[(r + 1) % 3][(k + 1) % 3] * m[(r + 2) % 3][(k + 2) % 3]
            - m[(r + 1) % 3][(k + 2) % 3] * m[(r + 2) % 3][(k + 1) % 3]
    };
    let det = m[0][0] * c(0, 0) + m[0][1] * c(0, 1) + m[0][2] * c(0, 2);
    (det.abs() > 1e-9).then(|| std::array::from_fn(|i| std::array::from_fn(|j| c(j, i) / det)))
}

impl Calibration {
    /// The corrected field from a raw one. `motor_field` is added as it is (`None`: `motor * current`).
    pub fn apply(&self, raw: V3, current: f64, motor_field: Option<V3>) -> V3 {
        let v = std::array::from_fn(|i| self.scale * (raw[i] + self.offsets[i]));
        let v = mul(&matrix(self.diagonals, self.off_diagonals), v);
        std::array::from_fn(|i| v[i] + motor_field.map_or(self.motor[i] * current, |m| m[i]))
    }

    /// The raw field that gave `logged`.
    fn remove(&self, logged: V3, motor_field: V3) -> Option<V3> {
        let inverse = invert(&matrix(self.diagonals, self.off_diagonals))?;
        let v = mul(
            &inverse,
            std::array::from_fn(|i| logged[i] - motor_field[i]),
        );
        Some(std::array::from_fn(|i| v[i] / self.scale - self.offsets[i]))
    }
}

/// How well a calibration explains the log, milligauss.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct FieldError {
    pub mean: f64,
    pub rms: f64,
    /// 95th percentile.
    pub p95: f64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct CompassFitResult {
    /// 0 for the first compass.
    pub instance: i64,
    pub samples: usize,
    pub old: Calibration,
    pub new: Calibration,
    pub before: FieldError,
    pub after: FieldError,
    /// Diagonals and off-diagonals were fitted (the vehicle was tilted enough).
    pub elliptical_fitted: bool,
    pub motor_fitted: bool,
    /// Heading sectors covered, degrees of 360.
    pub heading_coverage_deg: u32,
    pub notes: Vec<String>,
    /// `NAME`, value: what to write to the vehicle.
    pub params: Vec<(String, f64)>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct MagFit {
    pub earth: EarthField,
    /// Position the field was taken from.
    pub position: Option<(f64, f64)>,
    pub attitude_source: String,
    pub compasses: Vec<CompassFitResult>,
    /// Compasses that could not be fitted, with the reason.
    pub rejected: Vec<(i64, String)>,
}

impl MagFit {
    /// The parameter file for all fitted compasses, `NAME value` per line.
    pub fn param_text(&self) -> String {
        let mut out = String::new();
        for (name, value) in self.params() {
            out.push_str(&format!("{name} {value}\n"));
        }
        out
    }

    pub fn params(&self) -> Vec<(String, f64)> {
        let mut out: Vec<(String, f64)> = Vec::new();
        for p in self.compasses.iter().flat_map(|c| &c.params) {
            if !out.iter().any(|o| o.0 == p.0) {
                out.push(p.clone());
            }
        }
        out
    }
}

/// Least spread of field directions (see [`spread`]) for which diagonals are tried.
const MIN_SPREAD: f64 = 0.004;

/// One compass reading with what is needed to redo its correction.
#[derive(Clone, Copy)]
struct Sample {
    time: f64,
    logged: V3,
    offsets: V3,
    motor_field: Option<V3>,
    roll: f64,
    pitch: f64,
    yaw: f64,
    current: f64,
    throttle: f64,
}

/// Parameter values as the log goes by.
type Params = HashMap<String, f64>;

fn param_name(kind: &str, instance: i64, params: &Params) -> String {
    let n = instance + 1;
    // Development firmware numbers from the front: COMPASS1_OFS.
    if params.contains_key("COMPASS1_OFS_X") {
        format!("COMPASS{n}_{kind}")
    } else if n == 1 {
        format!("COMPASS_{kind}")
    } else {
        format!("COMPASS_{kind}{n}")
    }
}

fn read_calibration(params: &Params, instance: i64) -> Calibration {
    let vector = |kind: &str, default: f64| -> V3 {
        std::array::from_fn(|i| {
            let name = format!(
                "{}_{}",
                param_name(kind, instance, params),
                ["X", "Y", "Z"][i]
            );
            params.get(&name).copied().unwrap_or(default)
        })
    };
    let mut c = Calibration {
        offsets: vector("OFS", 0.0),
        diagonals: vector("DIA", 1.0),
        off_diagonals: vector("ODI", 0.0),
        motor: vector("MOT", 0.0),
        scale: params
            .get(&param_name("SCALE", instance, params))
            .copied()
            .filter(|s| (0.5..=1.5).contains(s))
            .unwrap_or(1.0),
    };
    if c.diagonals == [0.0; 3] {
        c.diagonals = [1.0; 3];
        c.off_diagonals = [0.0; 3];
    }
    c
}

/// Attitude and current over time.
struct Series(Vec<(f64, [f64; 4])>);

impl Series {
    /// Linear in time (angles the short way); `None` further than `gap` seconds from any value.
    fn at(&self, t: f64, gap: f64, angles: usize) -> Option<[f64; 4]> {
        let i = self.0.partition_point(|s| s.0 < t);
        let after = self.0.get(i);
        let before = i.checked_sub(1).and_then(|i| self.0.get(i));
        match (before, after) {
            (Some(a), Some(b)) if b.0 - a.0 <= 2.0 * gap => {
                let f = ((t - a.0) / (b.0 - a.0).max(1e-9)).clamp(0.0, 1.0);
                Some(std::array::from_fn(|k| {
                    let mut d = b.1[k] - a.1[k];
                    if k < angles {
                        d = (d + 180.0).rem_euclid(360.0) - 180.0;
                    }
                    a.1[k] + d * f
                }))
            }
            _ => [before, after]
                .into_iter()
                .flatten()
                .find(|s| (s.0 - t).abs() <= gap)
                .map(|s| s.1),
        }
    }
}

fn triple(r: &Row, names: [&str; 3]) -> Option<V3> {
    Some([r.num(names[0])?, r.num(names[1])?, r.num(names[2])?])
}

impl DataflashLog {
    /// Where the vehicle flew: the EKF origin, or the first good GPS fix.
    pub fn position(&self) -> Option<(f64, f64)> {
        let origin = self.rows("ORGN", None).find_map(|r| {
            let (lat, lon) = (r.num("Lat")?, r.num("Lng")?);
            (lat != 0.0 || lon != 0.0).then_some((lat, lon))
        });
        origin.or_else(|| self.gps_track(None).first().map(|p| (p.lat, p.lon)))
    }

    /// `ATT` roll, pitch and yaw in degrees.
    fn attitude_series(&self) -> Series {
        Series(
            self.rows("ATT", None)
                .filter_map(|r| {
                    let v = triple(&r, ["Roll", "Pitch", "Yaw"])?;
                    Some((r.time()?, [v[0], v[1], v[2], 0.0]))
                })
                .collect(),
        )
    }

    fn param_timeline(&self) -> Vec<(f64, String, f64)> {
        self.rows("PARM", None)
            .filter_map(|r| {
                let name = r.text("Name")?;
                (name.starts_with("COMPASS") || name.starts_with("AHRS_TRIM")).then_some((
                    r.time().unwrap_or(0.0),
                    name,
                    r.num("Value")?,
                ))
            })
            .collect()
    }

    /// Fit every compass in the log. `progress` gets 0 to 1; returning false from it stops the work.
    pub fn magfit(
        &self,
        options: &MagFitOptions,
        progress: &dyn Fn(f64) -> bool,
    ) -> Result<MagFit, String> {
        let position = self.position();
        let earth = match options.field {
            Some(f) => f,
            None => {
                let (lat, lon) = position.ok_or(
                    "The log has no position (no ORGN and no GPS fix), so the earth field there is unknown",
                )?;
                earth_field(lat, lon).ok_or("The position in the log is not on earth")?
            }
        };
        let attitude = self.attitude_series();
        if attitude.0.len() < 50 {
            return Err("The log has no attitude (ATT messages)".into());
        }
        let battery = Series(
            self.rows("BAT", self.instances("BAT").first().map(|i| i.0))
                .filter_map(|r| Some((r.time()?, [r.num("Curr")?, 0.0, 0.0, 0.0])))
                .collect(),
        );
        let throttle = Series(
            self.rows("CTUN", None)
                .filter_map(|r| Some((r.time()?, [r.num("ThO")?, 0.0, 0.0, 0.0])))
                .collect(),
        );
        // Newer logs number the compass in field I, older ones use MAG, MAG2 and MAG3.
        let mut sources: Vec<(i64, &str, Option<i64>)> = self
            .instances("MAG")
            .into_iter()
            .map(|(i, _)| (i, "MAG", Some(i)))
            .collect();
        if sources.is_empty() {
            sources = ["MAG", "MAG2", "MAG3"]
                .into_iter()
                .enumerate()
                .filter(|(_, m)| self.has_message(m))
                .map(|(i, m)| (i as i64, m, None))
                .collect();
        }
        if sources.is_empty() {
            return Err("The log has no compass data (MAG messages)".into());
        }
        let timeline = self.param_timeline();
        let mut fit = MagFit {
            earth,
            position,
            attitude_source: "ATT".into(),
            compasses: Vec::new(),
            rejected: Vec::new(),
        };
        let count = sources.len();
        // ArduPilot logs the field in milligauss with a unit of gauss; bring both to milligauss.
        let to_milli = match self.unit("MAG", "MagX") {
            Some("Gauss" | "gauss" | "G") => 1000.0,
            _ => 1.0,
        };
        let vector = |r: &Row, names: [&str; 3]| triple(r, names).map(|v| v.map(|v| v * to_milli));
        for (done, (instance, message, i)) in sources.into_iter().enumerate() {
            let step = |f: f64| progress((done as f64 + f) / count as f64);
            if !step(0.0) {
                return Err("Cancelled".into());
            }
            // Parameters in order of time, so that each sample is undone with what was active then.
            let mut params: Params = Params::new();
            let mut next = 0;
            // The first dump of parameters may be stamped after the first samples.
            for (_, name, value) in &timeline {
                params.entry(name.clone()).or_insert(*value);
            }
            let mut samples: Vec<Sample> = Vec::new();
            let mut old = read_calibration(&params, instance);
            let mut motct = 0.0;
            let mut changed = true;
            for r in self.rows(message, i) {
                let Some(t) = r.time() else { continue };
                while next < timeline.len() && timeline[next].0 <= t {
                    params.insert(timeline[next].1.clone(), timeline[next].2);
                    next += 1;
                    changed = true;
                }
                if std::mem::take(&mut changed) {
                    old = read_calibration(&params, instance);
                    motct = params.get("COMPASS_MOTCT").copied().unwrap_or(0.0);
                }
                if options.time_range.is_some_and(|(a, b)| t < a || t > b)
                    || r.raw("Health") == Some(0.0)
                {
                    continue;
                }
                let (Some(logged), Some(att)) = (
                    vector(&r, ["MagX", "MagY", "MagZ"]),
                    attitude.at(t, 0.25, 3),
                ) else {
                    continue;
                };
                let current = battery.at(t, 1.0, 0).map_or(0.0, |v| v[0]);
                let tho = throttle.at(t, 1.0, 0).map_or(0.0, |v| v[0]);
                let offsets = vector(&r, ["OfsX", "OfsY", "OfsZ"]).unwrap_or(old.offsets);
                // What was added for the motors; logged, or worked out from the parameters.
                let motor_field = vector(&r, ["MOX", "MOY", "MOZ"]).unwrap_or_else(|| {
                    let level = match motct as i64 {
                        1 => tho,
                        2 => current,
                        _ => 0.0,
                    };
                    old.motor.map(|m| m * level)
                });
                // The EKF works in the frame of the IMU, which is the trimmed attitude.
                let trim = |n: &str| params.get(n).copied().unwrap_or(0.0).to_degrees();
                samples.push(Sample {
                    time: t,
                    logged,
                    offsets,
                    motor_field: Some(motor_field),
                    roll: att[0] + trim("AHRS_TRIM_X"),
                    pitch: att[1] + trim("AHRS_TRIM_Y"),
                    yaw: att[2] + trim("AHRS_TRIM_Z"),
                    current,
                    throttle: tho,
                });
            }
            let throttle_comp = motct as i64 == 1;
            match fit_compass(
                instance,
                &samples,
                old,
                &params,
                &earth,
                options,
                throttle_comp,
                &step,
            ) {
                Ok(Some(c)) => fit.compasses.push(c),
                Ok(None) => return Err("Cancelled".into()),
                Err(why) => fit.rejected.push((instance, why)),
            }
        }
        if fit.compasses.is_empty() {
            let why: Vec<String> = fit
                .rejected
                .iter()
                .map(|(i, w)| format!("compass {}: {w}", i + 1))
                .collect();
            return Err(why.join("; "));
        }
        progress(1.0);
        Ok(fit)
    }
}

/// Difference of horizontal and vertical strength from the earth's, after levelling.
fn residual(field: V3, sin_cos: &[f64; 4], earth_h: f64, earth_z: f64) -> [f64; 2] {
    let [sr, cr, sp, cp] = *sin_cos;
    let [x, y, z] = field;
    let north = cp * x + sp * sr * y + sp * cr * z;
    let east = cr * y - sr * z;
    let down = -sp * x + cp * sr * y + cp * cr * z;
    [north.hypot(east) - earth_h, down - earth_z]
}

fn errors(values: &mut [f64]) -> FieldError {
    let n = values.len().max(1) as f64;
    values.sort_by(f64::total_cmp);
    FieldError {
        mean: values.iter().sum::<f64>() / n,
        rms: (values.iter().map(|v| v * v).sum::<f64>() / n).sqrt(),
        p95: values
            .get((values.len().saturating_sub(1)) * 95 / 100)
            .copied()
            .unwrap_or(0.0),
    }
}

/// Smallest eigenvalue of the covariance of the field directions seen by the vehicle: 0 if they lie on a plane, 1/3 if
/// they cover the sphere evenly.
fn spread(samples: &[Sample], earth: &EarthField) -> f64 {
    let mut mean = [0.0; 3];
    let mut square = [[0.0; 3]; 3];
    let n = samples.len().max(1) as f64;
    for s in samples {
        let (sr, cr) = s.roll.to_radians().sin_cos();
        let (sp, cp) = s.pitch.to_radians().sin_cos();
        let (sy, cy) = (s.yaw.to_radians() - earth.declination_deg.to_radians()).sin_cos();
        let (si, ci) = earth.inclination_deg.to_radians().sin_cos();
        // Earth to body, with x to magnetic north.
        let (x, y, z) = (cy * ci, -sy * ci, si);
        let v = [
            cp * x - sp * z,
            sr * sp * x + cr * y + sr * cp * z,
            cr * sp * x - sr * y + cr * cp * z,
        ];
        for i in 0..3 {
            mean[i] += v[i] / n;
            for j in 0..3 {
                square[i][j] += v[i] * v[j] / n;
            }
        }
    }
    let c: M3 = std::array::from_fn(|i| std::array::from_fn(|j| square[i][j] - mean[i] * mean[j]));
    smallest_eigenvalue(&c)
}

fn smallest_eigenvalue(m: &M3) -> f64 {
    let q = (m[0][0] + m[1][1] + m[2][2]) / 3.0;
    let p1 = m[0][1].powi(2) + m[0][2].powi(2) + m[1][2].powi(2);
    let p2 = (0..3).map(|i| (m[i][i] - q).powi(2)).sum::<f64>() + 2.0 * p1;
    let p = (p2 / 6.0).sqrt();
    if p < 1e-12 {
        return q;
    }
    let b: M3 = std::array::from_fn(|i| {
        std::array::from_fn(|j| (m[i][j] - if i == j { q } else { 0.0 }) / p)
    });
    let det = b[0][0] * (b[1][1] * b[2][2] - b[1][2] * b[2][1])
        - b[0][1] * (b[1][0] * b[2][2] - b[1][2] * b[2][0])
        + b[0][2] * (b[1][0] * b[2][1] - b[1][1] * b[2][0]);
    let phi = (det / 2.0).clamp(-1.0, 1.0).acos() / 3.0;
    (q + 2.0 * p * (phi + 2.0 * std::f64::consts::PI / 3.0).cos()).max(0.0)
}

/// Offsets of the sphere through the raw samples, a second starting point for the fit.
fn sphere_offsets(raw: &[V3]) -> Option<V3> {
    let mut a = [0.0; 16];
    let mut b = [0.0; 4];
    for v in raw {
        let row = [2.0 * v[0], 2.0 * v[1], 2.0 * v[2], 1.0];
        let target = -(v[0] * v[0] + v[1] * v[1] + v[2] * v[2]);
        for i in 0..4 {
            b[i] += row[i] * target;
            for j in 0..4 {
                a[i * 4 + j] += row[i] * row[j];
            }
        }
    }
    solve::cholesky_solve(&mut a, &mut b).then(|| [b[0], b[1], b[2]])
}

#[allow(clippy::too_many_arguments)]
fn fit_compass(
    instance: i64,
    samples: &[Sample],
    old: Calibration,
    params: &Params,
    earth: &EarthField,
    options: &MagFitOptions,
    throttle_comp: bool,
    progress: &dyn Fn(f64) -> bool,
) -> Result<Option<CompassFitResult>, String> {
    if samples.len() < 100 {
        return Err(format!(
            "only {} usable samples; a flight of a minute or more is needed",
            samples.len()
        ));
    }
    let mut sectors = [0u32; 36];
    for s in samples {
        sectors[(s.yaw.rem_euclid(360.0) / 10.0) as usize % 36] += 1;
    }
    let covered = sectors.iter().filter(|n| **n >= 3).count() as u32;
    if covered < MIN_HEADING_SECTORS {
        return Err(format!(
            "not enough rotation: the vehicle pointed in only {} of 360 degrees. Fly at least one full turn, \
             with some banking in several directions",
            covered * 10
        ));
    }
    let spread = spread(samples, earth);
    let mut elliptical = !options.no_elliptical && spread >= MIN_SPREAD;
    let mut notes = Vec::new();
    let too_flat = "Too little tilt to fit diagonals and off-diagonals; only offsets were fitted. Bank and pitch \
                    30 degrees or more in all directions for a full fit";
    if !options.no_elliptical && !elliptical {
        notes.push(too_flat.to_string());
    }
    // Two halves of the flight, in alternating blocks of 20 s. A full fit is only trusted if both agree on it.
    let blocks: [Vec<usize>; 2] = std::array::from_fn(|half| {
        (0..samples.len())
            .filter(|i| ((samples[*i].time / 20.0) as usize) % 2 == half)
            .collect()
    });
    if elliptical && blocks.iter().all(|b| b.len() >= 100) {
        let fits: Vec<Option<CompassFitResult>> = blocks
            .iter()
            .enumerate()
            .map(|(k, b)| {
                let part: Vec<Sample> = b.iter().map(|&i| samples[i]).collect();
                let step = |f: f64| progress(0.25 * (k as f64 + f));
                solve_compass(
                    instance,
                    &part,
                    old,
                    params,
                    earth,
                    options,
                    throttle_comp,
                    true,
                    &step,
                )
            })
            .collect::<Result<_, _>>()?;
        let [Some(a), Some(b)] = &fits[..] else {
            return Ok(None);
        };
        let shape = |c: &Calibration| {
            let d = c.diagonals.map(|v| v * c.scale);
            let o = c.off_diagonals.map(|v| v * c.scale);
            [d[0], d[1], d[2], o[0], o[1], o[2]]
        };
        let apart = shape(&a.new)
            .iter()
            .zip(shape(&b.new))
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f64::max);
        if apart > 0.05 {
            elliptical = false;
            notes.push(format!(
                "Diagonals and off-diagonals could not be trusted (the two halves of the log give values {apart:.2} \
                 apart), so only offsets were fitted. Bank and pitch 30 degrees or more in all directions"
            ));
        }
    }
    let progress = |f: f64| progress(0.5 + 0.5 * f);
    let result = solve_compass(
        instance,
        samples,
        old,
        params,
        earth,
        options,
        throttle_comp,
        elliptical,
        &progress,
    )?;
    Ok(result.map(|mut r| {
        notes.append(&mut r.notes);
        r.notes = notes;
        r.heading_coverage_deg = covered * 10;
        r
    }))
}

#[allow(clippy::too_many_arguments)]
fn solve_compass(
    instance: i64,
    samples: &[Sample],
    old: Calibration,
    params: &Params,
    earth: &EarthField,
    options: &MagFitOptions,
    throttle_comp: bool,
    elliptical: bool,
    progress: &dyn Fn(f64) -> bool,
) -> Result<Option<CompassFitResult>, String> {
    let mut notes = Vec::new();
    let level = |s: &Sample| {
        if throttle_comp {
            s.throttle
        } else {
            s.current
        }
    };
    let mean_level = samples.iter().map(level).sum::<f64>() / samples.len() as f64;
    let deviation = (samples
        .iter()
        .map(|s| (level(s) - mean_level).powi(2))
        .sum::<f64>()
        / samples.len() as f64)
        .sqrt();
    let motor = !options.no_motor && deviation >= if throttle_comp { 0.05 } else { 2.0 };
    if !options.no_motor && !motor {
        notes.push(
            "Motor compensation not fitted: the log has no current that varies enough".to_string(),
        );
    }

    // The raw field, with the calibration of the time taken off.
    let raw: Vec<V3> = samples
        .iter()
        .map(|s| {
            Calibration {
                offsets: s.offsets,
                ..old
            }
            .remove(s.logged, s.motor_field.unwrap_or_default())
        })
        .collect::<Option<_>>()
        .ok_or("the old diagonals and off-diagonals cannot be inverted")?;
    let trig: Vec<[f64; 4]> = samples
        .iter()
        .map(|s| {
            let (sr, cr) = s.roll.to_radians().sin_cos();
            let (sp, cp) = s.pitch.to_radians().sin_cos();
            [sr, cr, sp, cp]
        })
        .collect();
    let (h, z) = (earth.ned[0].hypot(earth.ned[1]), earth.ned[2]);
    let stride = samples.len().div_ceil(FIT_SAMPLES);
    let used: Vec<usize> = (0..samples.len()).step_by(stride).collect();

    // Parameters: offsets, then the symmetric matrix (scale folded in), then motor compensation.
    let unpack = |x: &[f64]| {
        let mut c = Calibration {
            offsets: [x[0], x[1], x[2]],
            ..Calibration::default()
        };
        let mut k = 3;
        if elliptical {
            c.diagonals = [x[3], x[4], x[5]];
            c.off_diagonals = [x[6], x[7], x[8]];
            k = 9;
        } else {
            // Keep the shape that was there.
            c.scale = old.scale;
            c.diagonals = old.diagonals;
            c.off_diagonals = old.off_diagonals;
        }
        if motor {
            c.motor = [x[k], x[k + 1], x[k + 2]];
        }
        c
    };
    let field = |c: &Calibration, i: usize| {
        let s = &samples[i];
        // Unfitted motor compensation stays as it was.
        c.apply(raw[i], level(s), if motor { None } else { s.motor_field })
    };
    let eval = |x: &[f64], r: &mut [f64]| {
        let c = unpack(x);
        for (out, &i) in r.chunks_mut(2).zip(&used) {
            out.copy_from_slice(&residual(field(&c, i), &trig[i], h, z));
        }
    };
    let mut bounds = vec![(-MAX_OFFSET, MAX_OFFSET); 3];
    if elliptical {
        bounds.extend([(0.6, 1.5); 3]);
        bounds.extend([(-0.2, 0.2); 3]);
    }
    if motor {
        let limit = if throttle_comp { 1000.0 } else { MAX_CMOT };
        bounds.extend([(-limit, limit); 3]);
    }
    let start = |offsets: V3| {
        let mut x = offsets.to_vec();
        if elliptical {
            x.extend([1.0, 1.0, 1.0, 0.0, 0.0, 0.0]);
        }
        if motor {
            x.extend([0.0; 3]);
        }
        x
    };
    let used_raw: Vec<V3> = used.iter().map(|&i| raw[i]).collect();
    let starts: Vec<V3> = [Some(old.offsets), sphere_offsets(&used_raw), Some([0.0; 3])]
        .into_iter()
        .flatten()
        .collect();
    let mut best: Option<(f64, Vec<f64>)> = None;
    for (k, offsets) in starts.iter().enumerate() {
        let mut x = start(*offsets);
        let cancelled = || !progress((k as f64 + 0.5) / starts.len() as f64);
        let Some(cost) = solve::fit(&mut x, &bounds, 2, used.len() * 2, eval, &cancelled) else {
            return Ok(None);
        };
        if best.as_ref().is_none_or(|b| cost < b.0) {
            best = Some((cost, x));
        }
    }
    let (_, x) = best.ok_or("the fit did not converge")?;
    if x.iter()
        .zip(&bounds)
        .any(|(v, b)| (v - b.0).abs() < 1e-6 || (v - b.1).abs() < 1e-6)
    {
        notes.push(
            "A value is at its limit: the compass may be turned (check COMPASS_ORIENT) or close to iron or wiring"
                .to_string(),
        );
    }
    let mut new = unpack(&x);
    if elliptical {
        // ArduPilot keeps the overall size in the scale factor, with diagonals around 1.
        let has_scale = params.contains_key(&param_name("SCALE", instance, params));
        if has_scale {
            let size = (new.diagonals.iter().sum::<f64>() / 3.0).clamp(0.6, 1.5);
            new.scale = size;
            new.diagonals = new.diagonals.map(|v| v / size);
            new.off_diagonals = new.off_diagonals.map(|v| v / size);
        }
    }
    if !motor {
        new.motor = old.motor;
    }

    let size = |r: [f64; 2]| r[0].hypot(r[1]);
    let mut before: Vec<f64> = samples
        .iter()
        .zip(&trig)
        .map(|(s, t)| size(residual(s.logged, t, h, z)))
        .collect();
    let mut after: Vec<f64> = (0..samples.len())
        .map(|i| size(residual(field(&new, i), &trig[i], h, z)))
        .collect();
    let (before, after) = (errors(&mut before), errors(&mut after));
    if after.mean > before.mean {
        notes.push(
            "The fit is no better than the calibration in use: keep what you have".to_string(),
        );
    } else if after.mean > 0.1 * earth.strength {
        notes.push(format!(
            "{:.0} mG of error remains, which is large. Interference that changes in flight, a wrong \
             COMPASS_ORIENT or a bad attitude estimate can cause this",
            after.mean
        ));
    }

    let mut out = Vec::new();
    let mut vector = |kind: &str, v: V3, decimals: i32| {
        for (axis, v) in ["X", "Y", "Z"].iter().zip(v) {
            let name = format!("{}_{axis}", param_name(kind, instance, params));
            out.push((name, round(v, decimals)));
        }
    };
    vector("OFS", new.offsets, 0);
    if elliptical {
        vector("DIA", new.diagonals, 4);
        vector("ODI", new.off_diagonals, 4);
    }
    if motor {
        vector("MOT", new.motor, 3);
    }
    let scale = param_name("SCALE", instance, params);
    if elliptical && params.contains_key(&scale) {
        out.push((scale, round(new.scale, 4)));
    }
    if motor && !throttle_comp {
        out.push(("COMPASS_MOTCT".into(), 2.0));
        if old.motor != [0.0; 3] && params.get("COMPASS_MOTCT") != Some(&2.0) {
            notes.push("COMPASS_MOTCT is set to 2 (current) for all compasses".to_string());
        }
    } else if motor {
        out.push(("COMPASS_MOTCT".into(), 1.0));
    }
    Ok(Some(CompassFitResult {
        instance,
        samples: samples.len(),
        old,
        new,
        before,
        after,
        elliptical_fitted: elliptical,
        motor_fitted: motor,
        heading_coverage_deg: 0,
        notes,
        params: out,
    }))
}

fn round(v: f64, decimals: i32) -> f64 {
    let p = 10f64.powi(decimals);
    let r = (v * p).round() / p;
    // No minus zero in parameter files.
    r + 0.0
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const HEAD: &str = "FMT, 128, 89, FMT, BBnNZ, Type,Length,Name,Format,Columns\n\
        FMT, 1, 31, PARM, QNf, TimeUS,Name,Value\n\
        FMT, 2, 17, ATT, Qfff, TimeUS,Roll,Pitch,Yaw\n\
        FMT, 3, 40, MAG, QBfffffffff, TimeUS,I,MagX,MagY,MagZ,OfsX,OfsY,OfsZ,MOX,MOY,MOZ\n\
        FMT, 4, 16, BAT, QBf, TimeUS,Inst,Curr\n\
        FMT, 5, 20, ORGN, QLL, TimeUS,Lat,Lng\n";

    /// A small pseudo random generator, so that tests are repeatable.
    pub(crate) fn noise(seed: &mut u64) -> f64 {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (*seed >> 11) as f64 / (1u64 << 53) as f64 - 0.5
    }

    /// A flight recorded with `logged` calibration while the true one is `truth`. `tilt` is the bank amplitude,
    /// `turns` how much of the heading circle is flown.
    fn flight(truth: &Calibration, logged: &Calibration, tilt: f64, turns: f64) -> DataflashLog {
        let earth = earth_field(-35.363, 149.165).unwrap();
        let mut s = HEAD.to_string();
        s += "ORGN, 1000, -35.363, 149.165\n";
        for (kind, v) in [
            ("OFS", logged.offsets),
            ("DIA", logged.diagonals),
            ("ODI", logged.off_diagonals),
            ("MOT", logged.motor),
        ] {
            for (axis, v) in ["X", "Y", "Z"].iter().zip(v) {
                s += &format!("PARM, 1000, COMPASS_{kind}_{axis}, {v}\n");
            }
        }
        s += "PARM, 1000, COMPASS_SCALE, 1\nPARM, 1000, COMPASS_MOTCT, 2\n";
        let mut seed = 7;
        for i in 0..1500 {
            let t = i as f64 * 0.1;
            let us = 2000 + (t * 1e6) as u64;
            let roll = tilt * (t * 0.73).sin();
            let pitch = tilt * (t * 0.41).cos();
            let yaw = (t * turns * 360.0 / 150.0 * 1.0) % 360.0;
            let current = 12.0 + 10.0 * (t * 0.19).sin();
            let (sr, cr) = roll.to_radians().sin_cos();
            let (sp, cp) = pitch.to_radians().sin_cos();
            let (sy, cy) = yaw.to_radians().sin_cos();
            let [n, e, d] = earth.ned;
            // Earth to body (yaw, pitch, roll).
            let (x, y, z) = (cy * n + sy * e, -sy * n + cy * e, d);
            let body = [
                cp * x - sp * z,
                sr * sp * x + cr * y + sr * cp * z,
                cr * sp * x - sr * y + cr * cp * z,
            ];
            // What the sensor reads before any correction.
            let inverse = invert(&matrix(truth.diagonals, truth.off_diagonals)).unwrap();
            let v = mul(
                &inverse,
                std::array::from_fn(|k| body[k] - truth.motor[k] * current),
            );
            let raw: V3 = std::array::from_fn(|k| {
                v[k] / truth.scale - truth.offsets[k] + 4.0 * noise(&mut seed)
            });
            let out = logged.apply(raw, current, None);
            let mo = logged.motor.map(|m| m * current);
            s += &format!("ATT, {us}, {roll}, {pitch}, {yaw}\nBAT, {us}, 0, {current}\n");
            s += &format!(
                "MAG, {us}, 0, {}, {}, {}, {}, {}, {}, {}, {}, {}\n",
                out[0],
                out[1],
                out[2],
                logged.offsets[0],
                logged.offsets[1],
                logged.offsets[2],
                mo[0],
                mo[1],
                mo[2]
            );
        }
        DataflashLog::from_bytes(s.into_bytes()).unwrap()
    }

    fn truth() -> Calibration {
        Calibration {
            offsets: [120.0, -85.0, 60.0],
            scale: 1.0,
            diagonals: [1.08, 0.94, 0.99],
            off_diagonals: [0.05, -0.03, 0.02],
            motor: [1.5, -1.0, 0.8],
        }
    }

    fn wrong() -> Calibration {
        Calibration {
            offsets: [-30.0, 40.0, 10.0],
            diagonals: [0.96, 1.03, 1.0],
            off_diagonals: [-0.02, 0.01, 0.0],
            motor: [-0.5, 0.3, 0.0],
            ..Calibration::default()
        }
    }

    fn close(a: [f64; 3], b: [f64; 3], by: f64) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() <= by)
    }

    #[test]
    fn known_calibration_is_recovered() {
        let fit = flight(&truth(), &wrong(), 35.0, 4.0)
            .magfit(&MagFitOptions::default(), &|_| true)
            .unwrap();
        let c = &fit.compasses[0];
        assert!(c.elliptical_fitted && c.motor_fitted, "{:?}", c.notes);
        // The overall size is split off into the scale.
        let matrix_of = |c: &Calibration| c.diagonals.map(|d| d * c.scale);
        assert!(close(c.new.offsets, truth().offsets, 4.0), "{:?}", c.new);
        assert!(
            close(matrix_of(&c.new), truth().diagonals, 0.012),
            "{:?}",
            c.new
        );
        assert!(
            close(
                c.new.off_diagonals.map(|v| v * c.new.scale),
                truth().off_diagonals,
                0.012
            ),
            "{:?}",
            c.new
        );
        assert!(close(c.new.motor, truth().motor, 0.15), "{:?}", c.new);
        assert!(
            c.before.mean > 60.0 && c.after.mean < 3.0,
            "{:?} {:?}",
            c.before,
            c.after
        );
        assert!(
            fit.param_text().contains("COMPASS_OFS_X 1")
                && fit.param_text().contains("COMPASS_MOTCT 2")
        );
    }

    #[test]
    fn level_flight_gives_offsets_only() {
        let mut t = truth();
        (t.diagonals, t.off_diagonals, t.motor) = ([1.0; 3], [0.0; 3], [0.0; 3]);
        let log = flight(&t, &Calibration::default(), 3.0, 4.0);
        let fit = log
            .magfit(
                &MagFitOptions {
                    no_motor: true,
                    ..Default::default()
                },
                &|_| true,
            )
            .unwrap();
        let c = &fit.compasses[0];
        assert!(!c.elliptical_fitted && !c.notes.is_empty());
        assert!(close(c.new.offsets, t.offsets, 4.0), "{:?}", c.new);
        assert!(!fit.param_text().contains("DIA"));
    }

    #[test]
    fn too_little_rotation_is_refused_with_the_reason() {
        let log = flight(&truth(), &wrong(), 35.0, 0.3);
        let why = log
            .magfit(&MagFitOptions::default(), &|_| true)
            .unwrap_err();
        assert!(why.contains("not enough rotation"), "{why}");
    }

    #[test]
    fn logs_without_data_and_cancelling() {
        let log = flight(&truth(), &wrong(), 35.0, 4.0);
        assert_eq!(
            log.magfit(&MagFitOptions::default(), &|_| false)
                .unwrap_err(),
            "Cancelled"
        );
        let empty =
            DataflashLog::from_bytes(format!("{HEAD}ATT, 1, 0, 0, 0\n").into_bytes()).unwrap();
        assert!(empty
            .magfit(&MagFitOptions::default(), &|_| true)
            .unwrap_err()
            .contains("position"));
        // Nonsense numbers must not panic.
        let bad = format!("{HEAD}ORGN, 1, 999, 999\nMAG, 1, 0, nan, inf, 1e300, 0,0,0,0,0,0\n");
        assert!(DataflashLog::from_bytes(bad.into_bytes())
            .unwrap()
            .magfit(&MagFitOptions::default(), &|_| true)
            .is_err());
    }
}
