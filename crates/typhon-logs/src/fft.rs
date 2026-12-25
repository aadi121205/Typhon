//! Gyro power spectra for notch filter tuning.

use std::sync::Arc;

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

use crate::dataflash::DataflashLog;
use crate::error::{Error, Result};
use crate::format::Value;

/// Where the samples came from, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum GyroSource {
    /// `ISBH`/`ISBD` batch sampling (`INS_LOG_BAT_MASK`).
    Batch,
    /// `GYR` raw logging (`INS_RAW_LOG_OPT`).
    Raw,
    /// The ordinary `IMU` message. Its rate is far below the motor frequencies, which fold back as aliases: do not
    /// place notches from it.
    Imu,
}

#[derive(Debug, Clone, Copy)]
pub struct SpectrumOptions {
    /// Samples per FFT, rounded down to a power of two (32 to 65536). Shorter if the data does not have that many
    /// samples in a row.
    pub window: usize,
    /// Use only this part of the log, seconds since boot.
    pub time_range: Option<(f64, f64)>,
}

impl Default for SpectrumOptions {
    fn default() -> Self {
        SpectrumOptions {
            window: 1024,
            time_range: None,
        }
    }
}

/// Averaged spectrum of one gyro.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Spectrum {
    pub source: GyroSource,
    pub instance: i64,
    pub sample_rate_hz: f64,
    pub window: usize,
    /// Number of windows averaged.
    pub windows: usize,
    pub frequencies_hz: Vec<f64>,
    /// One-sided power spectral density of the X, Y and Z axes, (deg/s)^2/Hz.
    pub psd: [Vec<f64>; 3],
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct Peak {
    pub frequency_hz: f64,
    /// (deg/s)^2/Hz
    pub psd: f64,
}

type Axes = [Vec<f64>; 3];

/// Which sensor to analyse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
pub enum Sensor {
    #[default]
    Gyro,
    Accel,
}

impl Sensor {
    /// From the stored value to the unit of the spectrum: deg/s for gyros, m/s^2 for accelerometers.
    pub(crate) fn scale(self) -> f64 {
        match self {
            Sensor::Gyro => 180.0 / std::f64::consts::PI,
            Sensor::Accel => 1.0,
        }
    }
}

/// Evenly sampled stretch, rad/s or m/s^2.
pub(crate) struct Run {
    /// Time of the first sample, seconds since boot.
    pub(crate) start: f64,
    pub(crate) rate_hz: f64,
    pub(crate) axes: Axes,
}

impl Spectrum {
    /// Highest local maxima of an axis (0 = X) at or above `min_hz`, strongest first.
    pub fn peaks(&self, axis: usize, min_hz: f64, count: usize) -> Vec<Peak> {
        let Some(psd) = self.psd.get(axis) else {
            return Vec::new();
        };
        let mut peaks: Vec<Peak> = psd
            .windows(3)
            .zip(self.frequencies_hz.iter().skip(1))
            .filter(|(w, f)| **f >= min_hz && w[1] > w[0] && w[1] >= w[2])
            .map(|(w, f)| Peak {
                frequency_hz: *f,
                psd: w[1],
            })
            .collect();
        peaks.sort_by(|a, b| b.psd.total_cmp(&a.psd));
        peaks.truncate(count);
        peaks
    }
}

impl DataflashLog {
    /// Power spectrum of every gyro, from the best source in the log.
    pub fn gyro_spectrum(&self, options: &SpectrumOptions) -> Result<Vec<Spectrum>> {
        for source in [GyroSource::Batch, GyroSource::Raw, GyroSource::Imu] {
            let spectra = self.gyro_spectrum_from(source, options);
            if !spectra.is_empty() {
                return Ok(spectra);
            }
        }
        Err(Error::NoGyroData)
    }

    /// The same from a given source; empty if the log lacks it.
    pub fn gyro_spectrum_from(
        &self,
        source: GyroSource,
        options: &SpectrumOptions,
    ) -> Vec<Spectrum> {
        self.sensor_runs(Sensor::Gyro, source, options)
            .into_iter()
            .filter_map(|(instance, runs)| average(source, instance, &runs, options.window))
            .collect()
    }

    /// Continuous stretches of samples by instance.
    pub(crate) fn sensor_runs(
        &self,
        sensor: Sensor,
        source: GyroSource,
        options: &SpectrumOptions,
    ) -> Vec<(i64, Vec<Run>)> {
        match (source, sensor) {
            (GyroSource::Batch, _) => self.batch_runs(sensor, options),
            (GyroSource::Raw, Sensor::Gyro) => {
                self.message_runs("GYR", "SampleUS", ["GyrX", "GyrY", "GyrZ"], options)
            }
            (GyroSource::Raw, Sensor::Accel) => {
                self.message_runs("ACC", "SampleUS", ["AccX", "AccY", "AccZ"], options)
            }
            (GyroSource::Imu, Sensor::Gyro) => {
                self.message_runs("IMU", "TimeUS", ["GyrX", "GyrY", "GyrZ"], options)
            }
            (GyroSource::Imu, Sensor::Accel) => {
                self.message_runs("IMU", "TimeUS", ["AccX", "AccY", "AccZ"], options)
            }
        }
    }

    /// Batches of 16-bit samples: a header, then blocks of 32 samples per axis with the same batch number.
    fn batch_runs(&self, sensor: Sensor, options: &SpectrumOptions) -> Vec<(i64, Vec<Run>)> {
        // IMU_SENSOR_TYPE
        let wanted: i64 = match sensor {
            Sensor::Accel => 0,
            Sensor::Gyro => 1,
        };
        struct Batch {
            number: i64,
            instance: i64,
            multiplier: f64,
            rate_hz: f64,
            samples: usize,
            start: f64,
            axes: Axes,
        }
        let mut gyros: Vec<(i64, Vec<Run>)> = Vec::new();
        let mut finish = |batch: Option<Batch>| {
            // A batch with a hole would smear the spectrum.
            if let Some(mut b) = batch.filter(|b| b.axes.iter().all(|a| a.len() >= b.samples)) {
                b.axes.iter_mut().for_each(|a| a.truncate(b.samples));
                push_run(
                    &mut gyros,
                    b.instance,
                    Run {
                        start: b.start,
                        rate_hz: b.rate_hz,
                        axes: b.axes,
                    },
                );
            }
        };
        let mut rows: Vec<_> = self
            .rows("ISBH", None)
            .chain(self.rows("ISBD", None))
            .collect();
        rows.sort_by_key(|r| r.offset);
        let mut current: Option<Batch> = None;
        for r in rows {
            let Some(number) = r.int("N") else { continue };
            if r.name() == "ISBH" {
                finish(current.take());
                let in_range = options
                    .time_range
                    .is_none_or(|(a, b)| r.time().is_some_and(|t| t >= a && t <= b));
                if r.int("type") != Some(wanted) || !in_range {
                    continue;
                }
                let fields = (
                    r.int("instance"),
                    r.raw("mul"),
                    r.raw("smp_rate"),
                    r.int("smp_cnt"),
                );
                let (Some(instance), Some(multiplier), Some(rate_hz), Some(samples)) = fields
                else {
                    continue;
                };
                let samples = samples.clamp(0, u16::MAX as i64) as usize;
                if multiplier > 0.0 && rate_hz > 0.0 && samples >= 32 {
                    current = Some(Batch {
                        number,
                        instance,
                        multiplier,
                        rate_hz,
                        samples,
                        start: r
                            .raw("SampleUS")
                            .map(|v| v * 1e-6)
                            .or_else(|| r.time())
                            .unwrap_or_default(),
                        axes: Default::default(),
                    });
                }
            } else if let Some(b) = current.as_mut().filter(|b| b.number == number) {
                // Blocks come in order; the batch stays incomplete if one is missing.
                if r.int("seqno") != Some((b.axes[0].len() / 32) as i64) {
                    continue;
                }
                for (axis, name) in b.axes.iter_mut().zip(["x", "y", "z"]) {
                    if let Some(Value::Array(values)) =
                        r.fmt.field_index(name).and_then(|i| r.raw_value(i))
                    {
                        axis.extend(values.into_iter().map(|v| v as f64 / b.multiplier));
                    }
                }
            }
        }
        finish(current);
        gyros
    }

    /// One sample per message, cut where samples are missing.
    fn message_runs(
        &self,
        message: &str,
        time_field: &str,
        names: [&str; 3],
        options: &SpectrumOptions,
    ) -> Vec<(i64, Vec<Run>)> {
        let mut instances: Vec<Option<i64>> = self
            .instances(message)
            .into_iter()
            .map(|(i, _)| Some(i))
            .collect();
        if instances.is_empty() {
            instances.push(None);
        }
        let mut gyros = Vec::new();
        for instance in instances {
            let samples: Vec<(f64, [f64; 3])> = self
                .rows(message, instance)
                .filter(|r| {
                    options
                        .time_range
                        .is_none_or(|(a, b)| r.time().is_some_and(|t| t >= a && t <= b))
                })
                .filter_map(|r| {
                    Some((
                        r.raw(time_field)? * 1e-6,
                        [r.raw(names[0])?, r.raw(names[1])?, r.raw(names[2])?],
                    ))
                })
                .collect();
            let mut steps: Vec<f64> = samples
                .windows(2)
                .map(|w| w[1].0 - w[0].0)
                .filter(|d| *d > 0.0)
                .collect();
            if steps.len() < 32 {
                continue;
            }
            let middle = steps.len() / 2;
            let step = *steps.select_nth_unstable_by(middle, f64::total_cmp).1;
            let continuous = |a: &(f64, [f64; 3]), b: &(f64, [f64; 3])| {
                b.0 - a.0 > 0.0 && b.0 - a.0 < 2.5 * step
            };
            for run in samples.chunk_by(continuous).filter(|r| r.len() >= 32) {
                let rate_hz = (run.len() - 1) as f64 / (run[run.len() - 1].0 - run[0].0);
                let axes = std::array::from_fn(|a| run.iter().map(|s| s.1[a]).collect());
                let start = run[0].0;
                push_run(
                    &mut gyros,
                    instance.unwrap_or(0),
                    Run {
                        start,
                        rate_hz,
                        axes,
                    },
                );
            }
        }
        gyros
    }
}

fn push_run(gyros: &mut Vec<(i64, Vec<Run>)>, instance: i64, run: Run) {
    match gyros.iter_mut().find(|g| g.0 == instance) {
        Some(g) => g.1.push(run),
        None => gyros.push((instance, vec![run])),
    }
}

/// Welch's method: Hann windows overlapping by half, mean removed, power averaged over all windows.
fn average(source: GyroSource, instance: i64, runs: &[Run], window: usize) -> Option<Spectrum> {
    let longest = runs.iter().map(|r| r.axes[0].len()).max()?;
    let window = window.min(longest).clamp(32, 65536);
    let window = 1usize << window.ilog2();
    let runs = || {
        runs.iter()
            .filter(|r| r.axes[0].len() >= window && r.rate_hz.is_finite() && r.rate_hz > 0.0)
    };
    let samples: usize = runs().map(|r| r.axes[0].len()).sum();
    let rate = runs()
        .map(|r| r.rate_hz * r.axes[0].len() as f64)
        .sum::<f64>()
        / samples as f64;
    if !rate.is_finite() {
        return None;
    }
    let hann: Vec<f64> = (0..window)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / window as f64).cos())
        .collect();
    let norm = 1.0 / (rate * hann.iter().map(|w| w * w).sum::<f64>());
    let fft: Arc<dyn Fft<f64>> = FftPlanner::new().plan_fft_forward(window);
    let mut scratch = vec![Complex::default(); fft.get_inplace_scratch_len()];
    let mut buffer = vec![Complex::default(); window];
    let bins = window / 2 + 1;
    let mut psd: Axes = std::array::from_fn(|_| vec![0.0; bins]);
    let mut windows = 0;
    for run in runs() {
        let mut start = 0;
        while start + window <= run.axes[0].len() {
            for (axis, power) in run.axes.iter().zip(psd.iter_mut()) {
                let part = &axis[start..start + window];
                let mean = part.iter().sum::<f64>() / window as f64;
                for ((b, v), w) in buffer.iter_mut().zip(part).zip(&hann) {
                    *b = Complex::new((v - mean).to_degrees() * w, 0.0);
                }
                fft.process_with_scratch(&mut buffer, &mut scratch);
                for (i, (p, b)) in power.iter_mut().zip(&buffer).enumerate() {
                    // One-sided: everything but DC and the Nyquist bin stands for two bins.
                    let sides = if i == 0 || i == window / 2 { 1.0 } else { 2.0 };
                    *p += b.norm_sqr() * norm * sides;
                }
            }
            windows += 1;
            start += window / 2;
        }
    }
    for p in psd.iter_mut().flatten() {
        *p /= windows as f64;
    }
    let frequencies_hz = (0..bins).map(|i| i as f64 * rate / window as f64).collect();
    Some(Spectrum {
        source,
        instance,
        sample_rate_hz: rate,
        window,
        windows,
        frequencies_hz,
        psd,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sine_gives_its_frequency_and_power() {
        let rate = 1000.0;
        let amplitude = 10f64.to_radians();
        let sine = |hz: f64| {
            (0..8192)
                .map(|i| amplitude * (2.0 * std::f64::consts::PI * hz * i as f64 / rate).sin())
                .collect()
        };
        let run = Run {
            start: 0.0,
            rate_hz: rate,
            axes: [sine(80.0), sine(200.0), vec![0.3; 8192]],
        };
        let s = average(GyroSource::Raw, 0, &[run], 1024).unwrap();
        assert_eq!(
            (s.window, s.windows, s.frequencies_hz.len()),
            (1024, 15, 513)
        );
        let bin = rate / 1024.0;
        assert!((s.peaks(0, 5.0, 1)[0].frequency_hz - 80.0).abs() <= bin);
        assert!((s.peaks(1, 5.0, 1)[0].frequency_hz - 200.0).abs() <= bin);
        // Parseval: the integral is the variance of the sine, amplitude^2 / 2.
        let power: f64 = s.psd[0].iter().sum::<f64>() * bin;
        assert!((power - 50.0).abs() < 0.5, "{power}");
        assert!(s.psd[2].iter().all(|p| *p < 1e-20));
        assert!(s.peaks(7, 0.0, 3).is_empty());
    }
}
