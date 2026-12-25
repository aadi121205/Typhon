//! Frequency against time, and a harmonic notch suggestion from it.

use rustfft::num_complex::Complex;
use rustfft::FftPlanner;

use crate::dataflash::DataflashLog;
use crate::error::{Error, Result};
use crate::fft::{GyroSource, Sensor, SpectrumOptions};
use crate::series::{interpolate, Sample};

/// Time slices kept; longer logs are averaged down to this.
const MAX_COLUMNS: usize = 800;

#[derive(Debug, Clone, serde::Serialize)]
pub struct Spectrogram {
    pub sensor: Sensor,
    pub source: GyroSource,
    pub instance: i64,
    pub sample_rate_hz: f64,
    pub window: usize,
    /// Start and end of each slice, seconds since boot. Gaps between slices mean no data was logged.
    pub times: Vec<(f64, f64)>,
    pub bin_hz: f64,
    /// Power spectral density in dB for roll, pitch and yaw (or X, Y, Z): `times.len()` rows of `bins()` values.
    #[serde(skip)]
    pub axes: [Vec<f32>; 3],
}

impl Spectrogram {
    pub fn bins(&self) -> usize {
        self.window / 2 + 1
    }

    /// One slice of an axis (0 = X).
    pub fn column(&self, axis: usize, i: usize) -> &[f32] {
        self.axes
            .get(axis)
            .and_then(|a| a.get(i * self.bins()..(i + 1) * self.bins()))
            .unwrap_or_default()
    }

    /// Lowest and highest value worth showing, dB.
    pub fn level_range(&self) -> (f32, f32) {
        let mut all: Vec<f32> = self.axes.iter().flatten().copied().collect();
        if all.is_empty() {
            return (0.0, 1.0);
        }
        let at = |all: &mut [f32], q: usize| {
            let k = (all.len() - 1) * q / 1000;
            *all.select_nth_unstable_by(k, f32::total_cmp).1
        };
        let (low, high) = (at(&mut all, 100), at(&mut all, 999));
        (low, high.max(low + 10.0))
    }

    /// The strongest narrow peak above `min_hz` in roll and pitch together, and how far above its surroundings it
    /// stands (dB). Broad low frequency content from manoeuvring has no such peak.
    fn peak(&self, i: usize, min_hz: f64) -> Option<(f64, f64)> {
        let (roll, pitch) = (self.column(0, i), self.column(1, i));
        let power: Vec<f64> = roll
            .iter()
            .zip(pitch)
            .map(|(a, b)| 10f64.powf(*a as f64 / 10.0) + 10f64.powf(*b as f64 / 10.0))
            .collect();
        let first = ((min_hz / self.bin_hz).ceil() as usize).max(1);
        // The surroundings: 40 Hz to each side.
        let reach = ((40.0 / self.bin_hz) as usize).max(4);
        let mut best: Option<(usize, f64)> = None;
        let mut around = Vec::new();
        for k in first..power.len().saturating_sub(1) {
            if !(power[k] > power[k - 1] && power[k] >= power[k + 1])
                || best.is_some_and(|b| power[b.0] >= power[k])
            {
                continue;
            }
            around.clear();
            around.extend_from_slice(
                &power[k.saturating_sub(reach)..(k + reach + 1).min(power.len())],
            );
            around.sort_by(f64::total_cmp);
            let above = 10.0 * (power[k] / around[around.len() / 2].max(1e-30)).log10();
            if above >= 8.0 {
                best = Some((k, above));
            }
        }
        let (k, above) = best?;
        // Refine between bins with a parabola through the neighbours.
        let [a, b, c] = [power[k - 1], power[k], power[k + 1]].map(|p| p.max(1e-30).ln());
        let d = a - 2.0 * b + c;
        let shift = if d.abs() > 1e-12 {
            (0.5 * (a - c) / d).clamp(-0.5, 0.5)
        } else {
            0.0
        };
        Some(((k as f64 + shift) * self.bin_hz, above))
    }

    /// Power in roll and pitch around a frequency, relative to the typical level, dB.
    fn prominence(&self, i: usize, hz: f64) -> Option<f64> {
        let k = (hz / self.bin_hz).round() as usize;
        let mut all: Vec<f32> = self.column(0, i).to_vec();
        let near = all
            .get(k.saturating_sub(2)..(k + 3).min(all.len()))?
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max);
        all.sort_by(f32::total_cmp);
        Some((near - all.get(all.len() / 2)?) as f64)
    }
}

/// What to set for the harmonic notch, and why.
#[derive(Debug, Clone, serde::Serialize)]
pub struct NotchSuggestion {
    pub params: Vec<(String, f64)>,
    pub reasons: Vec<String>,
}

impl DataflashLog {
    /// Throttle output, 0 to 1.
    pub fn throttle_series(&self) -> Vec<Sample> {
        self.series("CTUN", None, "ThO").unwrap_or_default()
    }

    /// Mean motor frequency (rpm / 60) over the ESCs that report it.
    pub fn motor_hz_series(&self) -> Vec<Sample> {
        let mut all: Vec<Sample> = self
            .rows("ESC", None)
            .filter_map(|r| Some((r.time()?, r.num("RPM").filter(|v| *v > 0.0)? / 60.0)))
            .collect();
        crate::series::sort_by_time(&mut all);
        // One value per 50 ms.
        all.chunk_by(|a, b| (a.0 / 0.05).floor() == (b.0 / 0.05).floor())
            .map(|g| {
                let n = g.len() as f64;
                (g[0].0, g.iter().map(|s| s.1).sum::<f64>() / n)
            })
            .collect()
    }

    /// Spectrogram of every gyro or accelerometer, from the best source in the log. `progress` gets 0 to 1 and returns
    /// false to stop.
    pub fn spectrogram(
        &self,
        sensor: Sensor,
        window: usize,
        progress: &dyn Fn(f64) -> bool,
    ) -> Result<Vec<Spectrogram>> {
        let options = SpectrumOptions::default();
        for source in [GyroSource::Batch, GyroSource::Raw, GyroSource::Imu] {
            let runs = self.sensor_runs(sensor, source, &options);
            let count = runs.len();
            let mut out = Vec::new();
            for (done, (instance, runs)) in runs.into_iter().enumerate() {
                let Some(longest) = runs.iter().map(|r| r.axes[0].len()).max() else {
                    continue;
                };
                let window = window.min(longest).clamp(32, 4096);
                let window = 1usize << window.ilog2();
                let rates: Vec<f64> = runs
                    .iter()
                    .filter(|r| r.axes[0].len() >= window && r.rate_hz > 0.0)
                    .map(|r| r.rate_hz)
                    .collect();
                if rates.is_empty() {
                    continue;
                }
                let rate = rates.iter().sum::<f64>() / rates.len() as f64;
                if !rate.is_finite() {
                    continue;
                }
                // Where the windows start, then which of them share a slice.
                let places: Vec<(usize, usize)> = runs
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.axes[0].len() >= window)
                    .flat_map(|(k, r)| {
                        (0..=(r.axes[0].len() - window) / (window / 2))
                            .map(move |i| (k, i * window / 2))
                    })
                    .collect();
                let per_column = places.len().div_ceil(MAX_COLUMNS).max(1);
                let hann: Vec<f64> = (0..window)
                    .map(|i| {
                        0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / window as f64).cos()
                    })
                    .collect();
                let norm = 1.0 / (rate * hann.iter().map(|w| w * w).sum::<f64>());
                let fft = FftPlanner::new().plan_fft_forward(window);
                let bins = window / 2 + 1;
                let mut times = Vec::new();
                let mut axes: [Vec<f32>; 3] = Default::default();
                let mut buffer = vec![Complex::default(); window];
                for (c, group) in places.chunks(per_column).enumerate() {
                    if c % 32 == 0
                        && !progress(
                            (done as f64 + (c * per_column) as f64 / places.len() as f64)
                                / count as f64,
                        )
                    {
                        return Ok(Vec::new());
                    }
                    for (a, out) in axes.iter_mut().enumerate() {
                        let mut power = vec![0.0; bins];
                        for &(k, from) in group {
                            let part = &runs[k].axes[a][from..from + window];
                            let mean = part.iter().sum::<f64>() / window as f64;
                            for ((b, v), w) in buffer.iter_mut().zip(part).zip(&hann) {
                                *b = Complex::new((v - mean) * sensor.scale() * w, 0.0);
                            }
                            fft.process(&mut buffer);
                            for (i, (p, b)) in power.iter_mut().zip(&buffer).enumerate() {
                                let sides = if i == 0 || i == window / 2 { 1.0 } else { 2.0 };
                                *p += b.norm_sqr() * norm * sides;
                            }
                        }
                        out.extend(
                            power.iter().map(|p| {
                                (10.0 * (p / group.len() as f64).max(1e-12).log10()) as f32
                            }),
                        );
                    }
                    let time = |&(k, from): &(usize, usize), add: usize| {
                        runs[k].start + (from + add) as f64 / runs[k].rate_hz
                    };
                    if let (Some(first), Some(last)) = (group.first(), group.last()) {
                        times.push((time(first, 0), time(last, window)));
                    }
                }
                out.push(Spectrogram {
                    sensor,
                    source,
                    instance,
                    sample_rate_hz: rate,
                    window,
                    times,
                    bin_hz: rate / window as f64,
                    axes,
                });
            }
            if !out.is_empty() {
                return Ok(out);
            }
        }
        Err(Error::NoGyroData)
    }

    /// Harmonic notch settings suggested by a gyro spectrogram.
    pub fn notch_suggestion(&self, s: &Spectrogram) -> NotchSuggestion {
        let mut reasons = Vec::new();
        let none = |why: &str| NotchSuggestion {
            params: Vec::new(),
            reasons: vec![why.to_string()],
        };
        if s.sensor != Sensor::Gyro {
            return none("Notch settings come from the gyro, not the accelerometer");
        }
        if s.source == GyroSource::Imu {
            return none(
                "Only the slow IMU messages are logged: motor noise folds into false frequencies there. Set \
                 INS_LOG_BAT_MASK=1 (batch sampling), fly a hover and try again",
            );
        }
        let throttle = self.throttle_series();
        let rpm = self.motor_hz_series();
        let flying = self.flight_periods().or_else(|| self.armed_periods());
        let min_hz = 35.0;
        // Clear peaks while flying.
        let mut found: Vec<(usize, f64, Option<f64>, Option<f64>)> = Vec::new();
        for (i, (a, b)) in s.times.iter().enumerate() {
            let t = (a + b) / 2.0;
            if flying
                .as_ref()
                .is_some_and(|f| !f.iter().any(|p| (p.0..=p.1).contains(&t)))
            {
                continue;
            }
            if let Some((hz, above)) = s.peak(i, min_hz) {
                if above >= 10.0 {
                    let motor = interpolate(&rpm, t);
                    // The strongest line can be a harmonic: take the fundamental if it shows as well.
                    let half = hz / 2.0;
                    let hz = if half >= min_hz && s.prominence(i, half).is_some_and(|p| p >= 15.0) {
                        half
                    } else {
                        hz
                    };
                    found.push((i, hz, interpolate(&throttle, t), motor));
                }
            }
        }
        if found.len() < 3 {
            return none(
                "No clear noise peak stands out in flight: the vehicle may not need a harmonic notch",
            );
        }
        let median = |mut v: Vec<f64>| {
            v.sort_by(f64::total_cmp);
            v.get(v.len() / 2).copied()
        };
        let peak = median(found.iter().map(|f| f.1).collect()).unwrap_or_default();
        // How the peak relates to the measured motor speed.
        let ratios: Vec<f64> = found
            .iter()
            .filter_map(|f| Some(f.1 / f.3.filter(|r| *r > 10.0)?))
            .collect();
        let harmonic = median(ratios.clone()).filter(|_| ratios.len() * 2 >= found.len());
        let follows_rpm = harmonic.and_then(|h| {
            let n = h.round();
            let close = ratios.iter().filter(|r| (*r - n).abs() < 0.12 * n).count();
            ((1.0..=4.0).contains(&n) && close * 10 >= ratios.len() * 6).then_some(n)
        });
        let hover = median(
            found
                .iter()
                .filter_map(|f| f.2)
                .filter(|t| *t > 0.05)
                .collect(),
        );
        let set =
            |p: &mut Vec<(String, f64)>, n: &str, v: f64| p.push((format!("INS_HNTCH_{n}"), v));
        let mut params = Vec::new();
        set(&mut params, "ENABLE", 1.0);
        let base;
        if let Some(n) = follows_rpm {
            base = peak / n;
            let lowest = median(found.iter().filter_map(|f| f.3).collect())
                .map_or(base, |m| (m * 0.7).min(base));
            set(&mut params, "MODE", 3.0);
            set(&mut params, "REF", 1.0);
            set(&mut params, "FREQ", lowest.round());
            set(&mut params, "BW", (lowest / 2.0).round());
            reasons.push(format!(
                "The noise peak ({peak:.0} Hz) stays at {n:.0} times the motor speed reported by the ESCs, so \
                 the notch can follow ESC telemetry (mode 3). FREQ is the lowest frequency it may go to"
            ));
        } else if let Some(t) = hover {
            base = peak;
            set(&mut params, "MODE", 1.0);
            set(&mut params, "REF", (t * 1000.0).round() / 1000.0);
            set(&mut params, "FREQ", peak.round());
            set(&mut params, "BW", (peak / 2.0).round());
            reasons.push(format!(
                "The noise peaks at {peak:.0} Hz at a typical throttle of {:.0}%: the notch can scale with \
                 throttle (mode 1) with that point as reference",
                t * 100.0
            ));
        } else {
            base = peak;
            set(&mut params, "MODE", 0.0);
            set(&mut params, "FREQ", peak.round());
            set(&mut params, "BW", (peak / 2.0).round());
            reasons.push(format!(
                "The noise peaks at {peak:.0} Hz; without throttle or rpm in the log only a fixed notch (mode 0) \
                 can be suggested"
            ));
        }
        // Which multiples of the base frequency are visible too.
        let mut mask = 0u32;
        for h in 1..=3u32 {
            let strong = found
                .iter()
                .filter(|f| {
                    let motor = follows_rpm.map_or(f.1, |n| f.1 / n);
                    let hz = motor * h as f64;
                    hz < s.sample_rate_hz / 2.0 && s.prominence(f.0, hz).is_some_and(|p| p >= 10.0)
                })
                .count();
            if strong * 3 >= found.len() {
                mask |= 1 << (h - 1);
            }
        }
        if mask == 0 {
            mask = 1;
        }
        set(&mut params, "HMNCS", mask as f64);
        set(&mut params, "ATT", 40.0);
        let list: Vec<String> = (1..=3)
            .filter(|h| mask & (1 << (h - 1)) != 0)
            .map(|h| format!("{:.0} Hz", base * h as f64))
            .collect();
        reasons.push(format!(
            "Harmonics with a clear peak: {} (HMNCS {mask}). ATT 40 dB is the usual depth",
            list.join(", ")
        ));
        reasons.push(
            "Check with a new log: set INS_LOG_BAT_OPT=4 to record both before and after the filter"
                .to_string(),
        );
        NotchSuggestion { params, reasons }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Batches whose tone is at twice the motor speed, which rises with the throttle.
    fn log() -> DataflashLog {
        let mut s = String::from(
            "FMT, 128, 89, FMT, BBnNZ, Type,Length,Name,Format,Columns\n\
             FMT, 1, 33, ISBH, QHBBHHQf, TimeUS,N,type,instance,mul,smp_cnt,SampleUS,smp_rate\n\
             FMT, 2, 205, ISBD, QHHaaa, TimeUS,N,seqno,x,y,z\n\
             FMT, 3, 15, CTUN, Qf, TimeUS,ThO\n\
             FMT, 4, 16, ESC, QBf, TimeUS,Instance,RPM\n",
        );
        let rate = 1000.0;
        for n in 0..40 {
            let t = 10.0 + n as f64;
            let motor = 50.0 + n as f64 * 0.5;
            let us = (t * 1e6) as u64;
            s += &format!(
                "CTUN, {us}, {}\nESC, {us}, 0, {}\n",
                motor / 200.0,
                motor * 60.0
            );
            s += &format!("ISBH, {us}, {n}, 1, 0, 1000, 512, {us}, {rate}\n");
            for seq in 0..16 {
                let values: Vec<String> = (0..32)
                    .map(|i| {
                        let time = (seq * 32 + i) as f64 / rate;
                        let tone = (2.0 * std::f64::consts::PI * 2.0 * motor * time).sin();
                        ((tone * 0.5 + 0.001 * ((i * 7 % 5) as f64)) * 1000.0)
                            .round()
                            .to_string()
                    })
                    .collect();
                let a = format!("[{}]", values.join(" "));
                s += &format!("ISBD, {us}, {n}, {seq}, {a}, {a}, {a}\n");
            }
        }
        DataflashLog::from_bytes(s.into_bytes()).unwrap()
    }

    #[test]
    fn tone_is_where_it_should_be_and_the_notch_follows_rpm() {
        let log = log();
        let s = &log.spectrogram(Sensor::Gyro, 512, &|_| true).unwrap()[0];
        assert_eq!(s.times.len(), 40);
        assert!((s.sample_rate_hz - 1000.0).abs() < 1e-6);
        let first = s.peak(0, 25.0).unwrap().0;
        let last = s.peak(39, 25.0).unwrap().0;
        assert!(
            (first - 100.0).abs() < 2.0 && (last - 139.0).abs() < 2.0,
            "{first} {last}"
        );
        let n = log.notch_suggestion(s);
        let get = |name: &str| n.params.iter().find(|p| p.0 == name).map(|p| p.1);
        assert_eq!(get("INS_HNTCH_MODE"), Some(3.0), "{n:?}");
        assert!(get("INS_HNTCH_FREQ").unwrap() <= 60.0, "{n:?}");
        assert!(log.spectrogram(Sensor::Accel, 512, &|_| true).is_err());
        assert!(log
            .spectrogram(Sensor::Gyro, 512, &|_| false)
            .unwrap()
            .is_empty());
    }
}
