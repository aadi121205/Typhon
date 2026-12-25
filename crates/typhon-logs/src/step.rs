//! Step response of the rate loops, estimated from ordinary flight by Wiener deconvolution of actual rate against
//! wanted rate, after the method of PID-Analyzer.

use rustfft::num_complex::Complex;
use rustfft::FftPlanner;

use crate::dataflash::DataflashLog;
use crate::series::{interpolate, Sample};

/// Seconds per analysis window and of response shown.
const WINDOW: f64 = 2.0;
const RESPONSE: f64 = 0.5;
/// Seconds before time zero that still count towards the response.
const EARLY: f64 = 0.05;
/// Frequencies above this are not trusted: there is no input there to learn from.
const CUTOFF_HZ: f64 = 25.0;
/// A window counts only if the wanted rate reaches this, deg/s.
const MIN_INPUT: f64 = 20.0;
const MAX_WINDOWS: usize = 600;

#[derive(Debug, Clone, serde::Serialize)]
pub struct StepResponse {
    pub axis: &'static str,
    /// Windows with enough stick or controller input.
    pub windows: usize,
    pub sample_rate_hz: f64,
    /// Time after the step and response to a unit step.
    #[serde(skip)]
    pub response: Vec<Sample>,
    /// Peak above the final value, percent.
    pub overshoot_percent: f64,
    /// 10% to 90% of the final value.
    pub rise_time_s: Option<f64>,
    /// Time to half of the final value.
    pub delay_s: Option<f64>,
    pub final_value: f64,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct StepAnalysis {
    pub axes: Vec<StepResponse>,
    /// Axes without a result, and why.
    pub missing: Vec<(&'static str, String)>,
}

/// First time the response reaches `level`, between samples.
fn crossing(r: &[Sample], level: f64) -> Option<f64> {
    let i = r.iter().position(|s| s.1 >= level)?;
    if i == 0 {
        return Some(r[0].0);
    }
    let (a, b) = (r[i - 1], r[i]);
    Some(a.0 + (b.0 - a.0) * (level - a.1) / (b.1 - a.1).max(1e-12))
}

/// Median step response of `output` to `input`, both sampled at `rate`.
fn deconvolve(input: &[f64], output: &[f64], starts: &[usize], rate: f64) -> (usize, Vec<Sample>) {
    let length = (WINDOW * rate) as usize;
    let response = (RESPONSE * rate) as usize;
    let size = (length * 2).next_power_of_two();
    let mut planner = FftPlanner::new();
    let (forward, inverse) = (
        planner.plan_fft_forward(size),
        planner.plan_fft_inverse(size),
    );
    let taper: Vec<f64> = (0..length)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / length as f64).cos())
        .collect();
    let mut steps: Vec<Vec<f64>> = Vec::new();
    for &from in starts {
        let (Some(x), Some(y)) = (
            input.get(from..from + length),
            output.get(from..from + length),
        ) else {
            continue;
        };
        if x.iter().all(|v| v.abs() < MIN_INPUT) {
            continue;
        }
        let spectrum = |part: &[f64]| {
            let mut b = vec![Complex::default(); size];
            for ((b, v), w) in b.iter_mut().zip(part).zip(&taper) {
                *b = Complex::new(v * w, 0.0);
            }
            forward.process(&mut b);
            b
        };
        let (fx, fy) = (spectrum(x), spectrum(y));
        let mut h: Vec<Complex<f64>> = fx
            .iter()
            .zip(&fy)
            .enumerate()
            .map(|(k, (x, y))| {
                let hz = k.min(size - k) as f64 * rate / size as f64;
                // Negligible below the cut-off, overwhelming well above it.
                let noise =
                    0.1 * 10f64.powf(((hz - CUTOFF_HZ) / CUTOFF_HZ * 10.0).clamp(0.0, 11.0));
                y * x.conj() / (x.norm_sqr() + noise)
            })
            .collect();
        inverse.process(&mut h);
        // The band limit spreads a little of the response to before time zero, which wraps round to the end.
        let early = (EARLY * rate) as usize;
        let mut sum: f64 = h[size - early.min(size)..]
            .iter()
            .map(|v| v.re / size as f64)
            .sum();
        steps.push(
            h.iter()
                .take(response)
                .map(|v| {
                    sum += v.re / size as f64;
                    sum
                })
                .collect(),
        );
    }
    let count = steps.len();
    if count == 0 {
        return (0, Vec::new());
    }
    let median = (0..response)
        .map(|i| {
            let mut at: Vec<f64> = steps.iter().map(|s| s[i]).collect();
            at.sort_by(f64::total_cmp);
            ((i + 1) as f64 / rate, at[count / 2])
        })
        .collect();
    (count, median)
}

/// Rate, input, output and window starts.
type Resampled = (f64, Vec<f64>, Vec<f64>, Vec<usize>);

/// Resample onto a fixed step, cut where the log has gaps; returns the values and where windows may start.
fn resample(wanted: &[Sample], actual: &[Sample]) -> Option<Resampled> {
    let mut steps: Vec<f64> = wanted
        .windows(2)
        .map(|w| w[1].0 - w[0].0)
        .filter(|d| *d > 0.0)
        .collect();
    if steps.len() < 100 {
        return None;
    }
    steps.sort_by(f64::total_cmp);
    let dt = steps[steps.len() / 2].max(1.0 / 4000.0);
    let length = (WINDOW / dt) as usize;
    let (mut x, mut y, mut starts) = (Vec::new(), Vec::new(), Vec::new());
    for run in wanted.chunk_by(|a, b| b.0 > a.0 && b.0 - a.0 < (5.0 * dt).max(0.05)) {
        let (t0, t1) = (run.first()?.0, run.last()?.0);
        let n = ((t1 - t0) / dt) as usize;
        if n < length || x.len() + n > 8_000_000 {
            continue;
        }
        let base = x.len();
        for i in 0..n {
            let t = t0 + i as f64 * dt;
            x.push(interpolate(run, t).unwrap_or(0.0));
            y.push(interpolate(actual, t).unwrap_or(0.0));
        }
        starts.extend(
            (0..=n - length)
                .step_by((length / 8).max(1))
                .map(|i| base + i),
        );
    }
    Some((1.0 / dt, x, y, starts))
}

impl DataflashLog {
    /// Step response of roll, pitch and yaw rate from the `RATE` messages. `progress` returns false to stop.
    pub fn step_response(&self, progress: &dyn Fn(f64) -> bool) -> Result<StepAnalysis, String> {
        if !self.has_message("RATE") {
            return Err(
                "The log has no RATE messages; enable attitude logging in LOG_BITMASK".into(),
            );
        }
        let mut out = StepAnalysis::default();
        for (i, (axis, wanted, actual)) in [
            ("Roll", "RDes", "R"),
            ("Pitch", "PDes", "P"),
            ("Yaw", "YDes", "Y"),
        ]
        .into_iter()
        .enumerate()
        {
            if !progress(i as f64 / 3.0) {
                return Err("Cancelled".into());
            }
            let series = |f| self.series("RATE", None, f).map_err(|e| e.to_string());
            let (wanted, actual) = (series(wanted)?, series(actual)?);
            let Some((rate, x, y, mut starts)) = resample(&wanted, &actual) else {
                out.missing.push((axis, "too few samples".into()));
                continue;
            };
            if rate < 80.0 {
                out.missing.push((
                    axis,
                    format!(
                        "RATE is logged at {rate:.0} Hz; a step response needs 100 Hz or more (set the fast attitude \
                         bit in LOG_BITMASK)"
                    ),
                ));
                continue;
            }
            // Only windows with input, spread over the flight if there are very many.
            let length = (WINDOW * rate) as usize;
            starts.retain(|&s| x[s..s + length].iter().any(|v| v.abs() >= MIN_INPUT));
            let thin = starts.len().div_ceil(MAX_WINDOWS).max(1);
            let starts: Vec<usize> = starts.into_iter().step_by(thin).collect();
            let (windows, response) = deconvolve(&x, &y, &starts, rate);
            if windows < 5 {
                out.missing.push((
                    axis,
                    format!(
                        "not enough input: fly quick stick movements of more than {MIN_INPUT:.0} deg/s on this axis"
                    ),
                ));
                continue;
            }
            let late: Vec<f64> = response
                .iter()
                .filter(|s| s.0 > 0.6 * RESPONSE)
                .map(|s| s.1)
                .collect();
            let settled = late.iter().sum::<f64>() / late.len().max(1) as f64;
            if !(0.3..=2.0).contains(&settled) {
                out.missing.push((
                    axis,
                    "the response does not settle: too little or too noisy input".into(),
                ));
                continue;
            }
            // No controller answers within a few milliseconds: this is desired rate computed from the measured one,
            // and the two cannot be told apart.
            if response.first().is_some_and(|s| s.1 > 0.3 * settled) {
                out.missing.push((
                    axis,
                    "no estimate: the desired rate follows the measured one, so the response starts before the input. \
                     Use quick stick steps on this axis"
                        .into(),
                ));
                continue;
            }
            let peak = response.iter().map(|s| s.1).fold(0.0, f64::max);
            out.axes.push(StepResponse {
                axis,
                windows,
                sample_rate_hz: rate,
                overshoot_percent: ((peak / settled - 1.0) * 100.0).max(0.0),
                rise_time_s: crossing(&response, 0.9 * settled)
                    .zip(crossing(&response, 0.1 * settled))
                    .map(|(b, a)| b - a),
                delay_s: crossing(&response, 0.5 * settled),
                final_value: settled,
                response,
            });
        }
        progress(1.0);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A second order system with known natural frequency and damping, driven by random steps.
    fn log(rate: f64, wanted_max: f64) -> DataflashLog {
        let mut s = String::from(
            "FMT, 128, 89, FMT, BBnNZ, Type,Length,Name,Format,Columns\n\
             FMT, 1, 35, RATE, Qffffff, TimeUS,RDes,R,PDes,P,YDes,Y\n",
        );
        let (wn, zeta) = (30.0, 0.5);
        let (mut y, mut v, mut x) = (0.0f64, 0.0f64, 0.0f64);
        let mut seed = 3;
        let dt = 1.0 / rate;
        for i in 0..(60.0 * rate) as usize {
            if i % (0.3 * rate) as usize == 0 {
                x = crate::magfit::tests::noise(&mut seed) * 2.0 * wanted_max;
            }
            for _ in 0..20 {
                v += (wn * wn * (x - y) - 2.0 * zeta * wn * v) * dt / 20.0;
                y += v * dt / 20.0;
            }
            s += &format!(
                "RATE, {}, {x}, {y}, {x}, {y}, 0, 0\n",
                ((i + 1) as f64 * dt * 1e6) as u64
            );
        }
        DataflashLog::from_bytes(s.into_bytes()).unwrap()
    }

    #[test]
    fn second_order_response_is_recovered() {
        let a = log(400.0, 100.0).step_response(&|_| true).unwrap();
        let roll = &a.axes[0];
        // Theory: overshoot exp(-pi zeta / sqrt(1 - zeta^2)) = 16.3 %, 10-90 % rise time 1.64 / wn = 55 ms.
        assert!(
            (roll.overshoot_percent - 16.3).abs() < 4.0,
            "{}",
            roll.overshoot_percent
        );
        assert!(
            (roll.rise_time_s.unwrap() - 0.055).abs() < 0.008,
            "{:?}",
            roll.rise_time_s
        );
        assert!((roll.final_value - 1.0).abs() < 0.05);
        // Yaw had no input.
        assert!(a.missing.iter().any(|m| m.0 == "Yaw"), "{:?}", a.missing);
    }

    #[test]
    fn slow_logging_and_gentle_flight_are_explained() {
        let a = log(25.0, 100.0).step_response(&|_| true).unwrap();
        assert!(
            a.axes.is_empty() && a.missing[0].1.contains("100 Hz"),
            "{:?}",
            a.missing
        );
        let a = log(400.0, 5.0).step_response(&|_| true).unwrap();
        assert!(
            a.axes.is_empty() && a.missing[0].1.contains("not enough input"),
            "{:?}",
            a.missing
        );
    }
}
