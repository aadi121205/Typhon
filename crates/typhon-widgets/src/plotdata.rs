//! Plot data without any drawing: ring buffers for live series, a min/max pyramid for logs, and decimation to pixels.

use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;

/// Longest history a live series can keep.
pub const MAX_RING: usize = 1_000_000;

/// Time-ordered samples with a fixed capacity; the oldest are dropped. `None` values mark gaps.
#[derive(Clone, Debug)]
pub struct Ring {
    samples: VecDeque<(f64, Option<f64>)>,
    capacity: usize,
}

impl Ring {
    pub fn new(capacity: usize) -> Self {
        Self {
            samples: VecDeque::new(),
            capacity: capacity.clamp(2, MAX_RING),
        }
    }

    /// Adds a sample. A clock that jumps back (a rebooted autopilot) clears the history; a slightly late sample is
    /// dropped. Returns false if the sample was not stored.
    pub fn push(&mut self, t: f64, v: Option<f64>) -> bool {
        if !t.is_finite() {
            return false;
        }
        if let Some(&(last, _)) = self.samples.back() {
            if t < last - 1.0 {
                self.samples.clear();
            } else if t < last {
                return false;
            }
        }
        while self.samples.len() >= self.capacity {
            self.samples.pop_front();
        }
        self.samples.push_back((t, v.filter(|v| v.is_finite())));
        true
    }

    pub fn set_capacity(&mut self, capacity: usize) {
        self.capacity = capacity.clamp(2, MAX_RING);
        while self.samples.len() > self.capacity {
            self.samples.pop_front();
        }
    }

    pub fn clear(&mut self) {
        self.samples.clear();
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub fn last(&self) -> Option<(f64, Option<f64>)> {
        self.samples.back().copied()
    }

    /// Samples from `t0` to `t1`, plus one on each side so that lines reach the edges.
    pub fn window(&self, t0: f64, t1: f64) -> impl Iterator<Item = (f64, Option<f64>)> + '_ {
        let a = self.samples.partition_point(|s| s.0 < t0).saturating_sub(1);
        let b = (self.samples.partition_point(|s| s.0 <= t1) + 1).min(self.samples.len());
        self.samples.range(a.min(b)..b).copied()
    }

    /// Smallest and largest value from `t0` to `t1`.
    pub fn min_max(&self, t0: f64, t1: f64) -> Option<(f64, f64)> {
        self.window(t0, t1)
            .filter(|s| s.0 >= t0 && s.0 <= t1)
            .filter_map(|s| s.1)
            .fold(None, |acc, v| match acc {
                None => Some((v, v)),
                Some((a, b)) => Some((a.min(v), b.max(v))),
            })
    }

    /// The value nearest to `t`, if there is a sample within `within` seconds.
    pub fn nearest(&self, t: f64, within: f64) -> Option<(f64, f64)> {
        let i = self.samples.partition_point(|s| s.0 < t);
        [i.checked_sub(1), Some(i)]
            .into_iter()
            .flatten()
            .filter_map(|i| self.samples.get(i))
            .filter(|s| (s.0 - t).abs() <= within)
            .min_by(|a, b| (a.0 - t).abs().total_cmp(&(b.0 - t).abs()))
            .and_then(|s| Some((s.0, s.1?)))
    }
}

/// Runs of connected points in pixels, ready to stroke.
pub type Runs = Vec<Vec<(f32, f32)>>;

/// Turns samples into pixel runs, collapsing each pixel column to its first, lowest, highest and last value. The result
/// covers the same pixels as drawing every sample.
pub fn decimate(
    samples: impl Iterator<Item = (f64, Option<f64>)>,
    x_of: impl Fn(f64) -> f32,
    y_of: impl Fn(f64) -> f32,
) -> Runs {
    struct Column {
        x: i64,
        n: usize,
        first: (f32, f32),
        low: (f32, f32),
        high: (f32, f32),
        last: (f32, f32),
    }
    fn flush(c: Option<Column>, run: &mut Vec<(f32, f32)>) {
        let Some(c) = c else { return };
        let mut pts = [c.first, c.low, c.high, c.last];
        if c.high.0 < c.low.0 {
            pts.swap(1, 2);
        }
        for p in pts.into_iter().take(if c.n == 1 { 1 } else { 4 }) {
            if run.last() != Some(&p) {
                run.push(p);
            }
        }
    }
    let mut runs = Runs::new();
    let mut run = Vec::new();
    let mut col: Option<Column> = None;
    for (t, v) in samples {
        let Some(v) = v.filter(|v| v.is_finite()) else {
            flush(col.take(), &mut run);
            if !run.is_empty() {
                runs.push(std::mem::take(&mut run));
            }
            continue;
        };
        let p = (x_of(t), y_of(v));
        let x = p.0.floor() as i64;
        match &mut col {
            Some(c) if c.x == x => {
                c.n += 1;
                if p.1 < c.low.1 {
                    c.low = p;
                }
                if p.1 > c.high.1 {
                    c.high = p;
                }
                c.last = p;
            }
            _ => {
                flush(col.take(), &mut run);
                col = Some(Column {
                    x,
                    n: 1,
                    first: p,
                    low: p,
                    high: p,
                    last: p,
                });
            }
        }
    }
    flush(col, &mut run);
    if !run.is_empty() {
        runs.push(run);
    }
    runs
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SeriesError {
    /// Times and values have different lengths.
    LengthMismatch,
    /// The time at this index is not finite or is earlier than the one before it.
    UnorderedTime(usize),
}

impl fmt::Display for SeriesError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::LengthMismatch => write!(f, "times and values differ in length"),
            Self::UnorderedTime(i) => write!(f, "time at sample {i} is not in order"),
        }
    }
}

impl std::error::Error for SeriesError {}

const FANOUT: usize = 32;
type MinMax = (f64, f64);
const EMPTY: MinMax = (f64::INFINITY, f64::NEG_INFINITY);

fn join(a: MinMax, b: MinMax) -> MinMax {
    (a.0.min(b.0), a.1.max(b.1))
}

/// An immutable log series with a min/max pyramid, so any zoom level draws in time proportional to the width in pixels.
///
/// Construction visits every sample; build it off the main thread (it is `Send` and cheap to clone).
#[derive(Clone, Debug)]
pub struct LogSeries {
    name: Arc<str>,
    unit: Arc<str>,
    times: Arc<[f64]>,
    values: Arc<[f64]>,
    /// levels[k] summarises blocks of FANOUT^(k+1) values.
    levels: Arc<[Vec<MinMax>]>,
}

impl LogSeries {
    /// `times` in seconds, not decreasing. NaN values are gaps.
    pub fn new(
        name: &str,
        unit: &str,
        times: impl Into<Arc<[f64]>>,
        values: impl Into<Arc<[f64]>>,
    ) -> Result<Self, SeriesError> {
        let (times, values) = (times.into(), values.into());
        if times.len() != values.len() {
            return Err(SeriesError::LengthMismatch);
        }
        let mut last = f64::NEG_INFINITY;
        for (i, &t) in times.iter().enumerate() {
            if !t.is_finite() || t < last {
                return Err(SeriesError::UnorderedTime(i));
            }
            last = t;
        }
        let mut levels: Vec<Vec<MinMax>> = Vec::new();
        if values.len() > FANOUT {
            levels.push(values.chunks(FANOUT).map(scan).collect());
            while levels.last().is_some_and(|l| l.len() > FANOUT) {
                let next = levels[levels.len() - 1]
                    .chunks(FANOUT)
                    .map(|c| c.iter().copied().fold(EMPTY, join))
                    .collect();
                levels.push(next);
            }
        }
        Ok(Self {
            name: name.into(),
            unit: unit.into(),
            times,
            values,
            levels: levels.into(),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn unit(&self) -> &str {
        &self.unit
    }

    pub fn len(&self) -> usize {
        self.times.len()
    }

    pub fn is_empty(&self) -> bool {
        self.times.is_empty()
    }

    /// First and last time.
    pub fn span(&self) -> Option<(f64, f64)> {
        Some((*self.times.first()?, *self.times.last()?))
    }

    fn block_min_max(&self, a: usize, b: usize) -> MinMax {
        let mut out = EMPTY;
        let (mut a, mut b) = (a, b.min(self.values.len()));
        if a >= b {
            return out;
        }
        // Raw samples up to block boundaries, then climb.
        let raw = |a: usize, b: usize| self.values.get(a..b).map_or(EMPTY, scan);
        if b - a < 2 * FANOUT || self.levels.is_empty() {
            return raw(a, b);
        }
        let (ia, ib) = (a.div_ceil(FANOUT), b / FANOUT);
        out = join(out, join(raw(a, ia * FANOUT), raw(ib * FANOUT, b)));
        (a, b) = (ia, ib);
        for (k, level) in self.levels.iter().enumerate() {
            let part = |a: usize, b: usize| {
                level
                    .get(a..b)
                    .map_or(EMPTY, |s| s.iter().copied().fold(EMPTY, join))
            };
            if b - a < 2 * FANOUT || k + 1 == self.levels.len() {
                return join(out, part(a, b));
            }
            let (ia, ib) = (a.div_ceil(FANOUT), b / FANOUT);
            out = join(out, join(part(a, ia * FANOUT), part(ib * FANOUT, b)));
            (a, b) = (ia, ib);
        }
        out
    }

    /// Smallest and largest value from `t0` to `t1`.
    pub fn min_max(&self, t0: f64, t1: f64) -> Option<(f64, f64)> {
        let a = self.times.partition_point(|&t| t < t0);
        let b = self.times.partition_point(|&t| t <= t1);
        let m = self.block_min_max(a, b);
        (m.0 <= m.1).then_some(m)
    }

    /// The sample nearest to `t`; `None` in a gap or if the nearest is further than `within` seconds.
    pub fn nearest(&self, t: f64, within: f64) -> Option<(f64, f64)> {
        let i = self.times.partition_point(|&x| x < t);
        let i = [i.checked_sub(1), Some(i)]
            .into_iter()
            .flatten()
            .filter(|&i| i < self.len())
            .min_by(|&a, &b| {
                (self.times[a] - t)
                    .abs()
                    .total_cmp(&(self.times[b] - t).abs())
            })?;
        let (time, v) = (self.times[i], self.values[i]);
        ((time - t).abs() <= within && v.is_finite()).then_some((time, v))
    }

    /// Lowest and highest pixel of every column, split at gaps, when the view holds many samples per column.
    /// `None` when there are few enough to draw one by one.
    fn columns(
        &self,
        t0: f64,
        t1: f64,
        width: f32,
        y_of: &impl Fn(f64) -> f32,
    ) -> Option<Vec<Vec<Column>>> {
        let cols = width.ceil() as usize;
        let start = self.times.partition_point(|&t| t < t0);
        let end = self.times.partition_point(|&t| t <= t1);
        if end - start <= cols * 6 {
            return None;
        }
        let k = width as f64 / (t1 - t0);
        let mut runs = Vec::new();
        let mut run = Vec::with_capacity(cols);
        let mut i = start;
        let mut guess = 0;
        for c in 0..cols {
            let j = first_at_or_after(&self.times, i, t0 + (c + 1) as f64 / k, guess);
            guess = j - i;
            // An empty column between samples is bridged, as the raw line would be.
            if j == i {
                continue;
            }
            let (lo, hi) = self.block_min_max(i, j);
            i = j;
            if lo <= hi {
                let (a, b) = (y_of(lo), y_of(hi));
                run.push(Column {
                    x: c as f32 + 0.5,
                    top: a.min(b),
                    bottom: a.max(b),
                });
            } else if !run.is_empty() {
                // Nothing but NaN breaks the line.
                runs.push(std::mem::take(&mut run));
            }
        }
        if !run.is_empty() {
            runs.push(run);
        }
        Some(runs)
    }

    /// Pixel runs for the view `t0..t1` across `width` pixels, to be stroked.
    pub fn runs(&self, t0: f64, t1: f64, width: f32, y_of: impl Fn(f64) -> f32) -> Runs {
        if !(t1 > t0 && width >= 1.0) || self.is_empty() {
            return Runs::new();
        }
        if let Some(columns) = self.columns(t0, t1, width, &y_of) {
            return columns.iter().map(|run| zigzag(run)).collect();
        }
        let a = self.times.partition_point(|&t| t < t0).saturating_sub(1);
        let b = (self.times.partition_point(|&t| t <= t1) + 1).min(self.len());
        let k = width as f64 / (t1 - t0);
        let it = self.times[a..b]
            .iter()
            .zip(&self.values[a..b])
            .map(|(&t, &v)| (t, Some(v)));
        decimate(it, |t| ((t - t0) * k) as f32, y_of)
    }

    /// Outlines to be filled that look like the stroked runs but rasterise much faster, for dense views. `None` when
    /// the view is not dense; stroke [`LogSeries::runs`] then.
    pub fn outlines(
        &self,
        t0: f64,
        t1: f64,
        width: f32,
        line: f32,
        y_of: impl Fn(f64) -> f32,
    ) -> Option<Runs> {
        if !(t1 > t0 && width >= 1.0) {
            return None;
        }
        Some(
            self.columns(t0, t1, width, &y_of)?
                .into_iter()
                .map(|run| outline(run, line / 2.0))
                .collect(),
        )
    }
}

#[derive(Clone, Copy, Debug)]
struct Column {
    x: f32,
    top: f32,
    bottom: f32,
}

/// Two points per column, entering each at the end nearer to where the line was.
fn zigzag(columns: &[Column]) -> Vec<(f32, f32)> {
    let mut run: Vec<(f32, f32)> = Vec::with_capacity(columns.len() * 2);
    for c in columns {
        let flip = run
            .last()
            .is_some_and(|p| (p.1 - c.bottom).abs() < (p.1 - c.top).abs());
        let (p, q) = if flip {
            (c.bottom, c.top)
        } else {
            (c.top, c.bottom)
        };
        run.push((c.x, p));
        if p != q {
            run.push((c.x, q));
        }
    }
    run
}

/// Closed outline around the columns, `half` pixels wider all round.
fn outline(mut columns: Vec<Column>, half: f32) -> Vec<(f32, f32)> {
    // Where one column ends below or above the next, reach over to it, or a jump would be drawn as a hairline.
    for i in 1..columns.len() {
        let next = columns[i];
        let c = &mut columns[i - 1];
        if next.top > c.bottom {
            c.bottom = next.top;
        } else if next.bottom < c.top {
            c.top = next.bottom;
        }
    }
    let (Some(first), Some(last)) = (columns.first().copied(), columns.last().copied()) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(columns.len() * 2 + 4);
    out.push((first.x - half, first.top - half));
    out.extend(columns.iter().map(|c| (c.x, c.top - half)));
    out.push((last.x + half, last.top - half));
    out.push((last.x + half, last.bottom + half));
    out.extend(columns.iter().rev().map(|c| (c.x, c.bottom + half)));
    out.push((first.x - half, first.bottom + half));
    out
}

/// Index of the first time not before `t`, searching outwards from `from + guess`. Columns of a steadily sampled log
/// hold nearly equal numbers of samples, so this touches far less memory than a binary search over the whole log.
fn first_at_or_after(times: &[f64], from: usize, t: f64, guess: usize) -> usize {
    let before = |i: usize| times.get(i).is_some_and(|&x| x < t);
    let (mut lo, mut hi) = (from, from.saturating_add(guess).min(times.len()));
    let mut step = 8;
    if before(hi) {
        while before(hi) {
            lo = hi + 1;
            hi = hi.saturating_add(step).min(times.len());
            step *= 2;
        }
    } else {
        while hi > from + step && !before(hi - step) {
            hi -= step;
            step *= 2;
        }
        if hi > from + step {
            lo = hi - step + 1;
        }
    }
    let lo = lo.min(hi);
    lo + times[lo..hi].partition_point(|&x| x < t)
}

fn scan(values: &[f64]) -> MinMax {
    // f64::min ignores NaN; infinities are treated as gaps.
    values
        .iter()
        .copied()
        .filter(|v| !v.is_infinite())
        .fold(EMPTY, |a, v| (a.0.min(v), a.1.max(v)))
}

/// Pads a data range so that lines do not touch the frame, and opens up a flat one.
pub fn pad_range(lo: f64, hi: f64) -> (f64, f64) {
    let span = hi - lo;
    let pad = if span > lo.abs().max(hi.abs()) * 1e-9 && span > 1e-12 {
        span * 0.06
    } else {
        (lo.abs() * 0.05).max(0.5)
    };
    (lo - pad, hi + pad)
}

/// Zooms `view` by `factor` (below 1 zooms in) about `centre`, staying within `bounds`.
pub fn zoom(view: (f64, f64), centre: f64, factor: f64, bounds: (f64, f64)) -> (f64, f64) {
    let min = ((bounds.1 - bounds.0) * 1e-9).max(1e-4);
    let span = ((view.1 - view.0) * factor).max(min);
    let f = ((centre - view.0) / (view.1 - view.0)).clamp(0.0, 1.0);
    let lo = centre - span * f;
    clamp_view((lo, lo + span), bounds)
}

/// Moves `view` inside `bounds`, keeping its span where possible.
pub fn clamp_view(view: (f64, f64), bounds: (f64, f64)) -> (f64, f64) {
    let span = view.1 - view.0;
    if span >= bounds.1 - bounds.0 {
        return bounds;
    }
    let lo = view.0.clamp(bounds.0, bounds.1 - span);
    (lo, lo + span)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_drops_oldest_and_handles_clock_jumps() {
        let mut r = Ring::new(3);
        for i in 0..5 {
            assert!(r.push(i as f64, Some(i as f64)));
        }
        assert_eq!(r.len(), 3);
        assert_eq!(r.min_max(0.0, 10.0), Some((2.0, 4.0)));
        assert!(!r.push(3.5, Some(9.0)));
        assert!(!r.push(f64::NAN, Some(9.0)));
        assert!(r.push(0.5, Some(9.0)));
        assert_eq!(r.len(), 1);
        r.push(1.0, Some(f64::INFINITY));
        assert_eq!(r.last(), Some((1.0, None)));
    }

    #[test]
    fn ring_window_includes_neighbours() {
        let mut r = Ring::new(100);
        for i in 0..10 {
            r.push(i as f64, Some(0.0));
        }
        let t: Vec<_> = r.window(3.5, 5.5).map(|s| s.0).collect();
        assert_eq!(t, [3.0, 4.0, 5.0, 6.0]);
        assert_eq!(r.window(50.0, 60.0).count(), 1);
        assert_eq!(r.nearest(4.4, 0.5).unwrap().0, 4.0);
        assert_eq!(r.nearest(40.0, 0.5), None);
    }

    #[test]
    fn decimation_keeps_spikes_and_gaps() {
        let mut samples: Vec<_> = (0..10_000)
            .map(|i| (i as f64, Some((i % 7) as f64)))
            .collect();
        samples[4321].1 = Some(1000.0);
        samples[7000].1 = None;
        let runs = decimate(samples.into_iter(), |t| (t / 100.0) as f32, |v| v as f32);
        assert_eq!(runs.len(), 2);
        assert!(runs.iter().flatten().any(|p| p.1 == 1000.0));
        assert!(runs.iter().flatten().count() <= 101 * 4);
    }

    #[test]
    fn sparse_points_are_kept_exactly() {
        let runs = decimate(
            [(0.0, Some(1.0)), (10.0, Some(2.0))].into_iter(),
            |t| t as f32,
            |v| v as f32,
        );
        assert_eq!(runs, vec![vec![(0.0, 1.0), (10.0, 2.0)]]);
    }

    fn wavy(n: usize) -> (Vec<f64>, Vec<f64>) {
        let t: Vec<f64> = (0..n).map(|i| i as f64 * 0.01).collect();
        let v = (0..n).map(|i| ((i * 7919) % 1013) as f64).collect();
        (t, v)
    }

    #[test]
    fn pyramid_matches_a_plain_scan() {
        let (t, mut v) = wavy(100_000);
        v[500] = f64::NAN;
        v[70_000] = -5.0;
        let s = LogSeries::new("a", "", t, v.clone()).unwrap();
        for (a, b) in [
            (0, 100_000),
            (1, 99_999),
            (31, 33),
            (500, 501),
            (12_345, 80_001),
            (64, 4096),
            (99_990, 100_000),
        ] {
            assert_eq!(s.block_min_max(a, b), scan(&v[a..b]), "{a}..{b}");
        }
        assert_eq!(s.min_max(600.0, 800.0).unwrap().0, -5.0);
        assert_eq!(s.min_max(1e6, 2e6), None);
    }

    #[test]
    fn log_runs_are_bounded_by_width_and_keep_extremes() {
        let (t, mut v) = wavy(200_000);
        v[123_456] = 1e6;
        for x in &mut v[50_000..60_000] {
            *x = f64::NAN;
        }
        let s = LogSeries::new("a", "", t, v).unwrap();
        let runs = s.runs(0.0, 2000.0, 800.0, |v| v as f32);
        assert_eq!(runs.len(), 2);
        assert!(runs.iter().flatten().count() <= 1600);
        assert!(runs.iter().flatten().any(|p| p.1 == 1e6));
        // Zoomed in far enough, the raw samples are used.
        assert!(s.runs(10.0, 10.1, 800.0, |v| v as f32)[0].len() >= 10);
    }

    #[test]
    fn outlines_enclose_the_runs() {
        let (t, mut v) = wavy(100_000);
        for x in &mut v[50_000..] {
            *x += 5000.0;
        }
        let s = LogSeries::new("a", "", t, v).unwrap();
        let o = s.outlines(0.0, 1000.0, 500.0, 1.5, |v| v as f32).unwrap();
        assert_eq!(o.len(), 1);
        assert_eq!(o[0].len(), 1004);
        let ys = |r: &Runs| {
            r[0].iter()
                .map(|p| p.1)
                .fold((f32::MAX, f32::MIN), |a, y| (a.0.min(y), a.1.max(y)))
        };
        let (a, b) = (ys(&o), ys(&s.runs(0.0, 1000.0, 500.0, |v| v as f32)));
        assert_eq!(a, (b.0 - 0.75, b.1 + 0.75));
        // The jump is covered within one column.
        let jump = outline(
            vec![
                Column {
                    x: 0.5,
                    top: 0.0,
                    bottom: 1.0,
                },
                Column {
                    x: 1.5,
                    top: 90.0,
                    bottom: 91.0,
                },
            ],
            0.75,
        );
        assert!(jump.contains(&(0.5, 90.75)));
        assert!(s.outlines(10.0, 10.1, 500.0, 1.5, |v| v as f32).is_none());
    }

    #[test]
    fn guided_search_equals_binary_search() {
        let times: Vec<f64> = (0..5000).map(|i| (i / 3) as f64).collect();
        for from in [0, 1, 700, 4990, 5000] {
            for t in [-1.0, 0.0, 0.5, 233.0, 900.2, 1666.0, 9999.0] {
                for guess in [0, 1, 9, 300, 6000] {
                    let want = from + times[from..].partition_point(|&x| x < t);
                    assert_eq!(
                        first_at_or_after(&times, from, t, guess),
                        want,
                        "{from} {t} {guess}"
                    );
                }
            }
        }
    }

    #[test]
    fn bad_series_are_refused() {
        assert_eq!(
            LogSeries::new("a", "", vec![0.0], vec![]).unwrap_err(),
            SeriesError::LengthMismatch
        );
        assert_eq!(
            LogSeries::new("a", "", vec![1.0, 0.0], vec![0.0; 2]).unwrap_err(),
            SeriesError::UnorderedTime(1)
        );
        let empty = LogSeries::new("a", "", vec![], vec![]).unwrap();
        assert!(empty.runs(0.0, 1.0, 100.0, |v| v as f32).is_empty());
        assert_eq!(empty.nearest(0.0, 1.0), None);
    }

    #[test]
    fn zoom_and_pan_stay_in_bounds() {
        let b = (0.0, 100.0);
        assert_eq!(zoom((0.0, 100.0), 50.0, 0.5, b), (25.0, 75.0));
        assert_eq!(zoom((25.0, 75.0), 25.0, 10.0, b), b);
        assert_eq!(clamp_view((-10.0, 10.0), b), (0.0, 20.0));
        assert_eq!(clamp_view((95.0, 115.0), b), (80.0, 100.0));
        let (a, z) = zoom((50.0, 50.001), 50.0005, 0.0, b);
        assert!(z > a);
    }

    #[test]
    fn padding() {
        assert_eq!(pad_range(0.0, 100.0), (-6.0, 106.0));
        assert_eq!(pad_range(0.0, 0.0), (-0.5, 0.5));
        let (a, b) = pad_range(1e6, 1e6);
        assert!(a < 1e6 && b > 1e6);
    }
}
