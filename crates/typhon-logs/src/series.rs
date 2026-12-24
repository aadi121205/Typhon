//! Helpers for (time, value) series.

/// Seconds and value.
pub type Sample = (f64, f64);

/// Reduce a series for plotting: the time span is cut into `buckets` equal parts and each keeps its lowest and highest
/// sample, in time order, so spikes survive. The first and last samples are kept too. The result has at most
/// `2 * buckets + 2` samples; a series no longer than that is returned as it is.
pub fn decimate_min_max(series: &[Sample], buckets: usize) -> Vec<Sample> {
    let buckets = buckets.max(1);
    if series.len() <= buckets.saturating_mul(2).saturating_add(2) {
        return series.to_vec();
    }
    let (t0, t1) = series
        .iter()
        .filter(|s| s.0.is_finite())
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), s| {
            (a.min(s.0), b.max(s.0))
        });
    let per_second = if t1 > t0 {
        buckets as f64 / (t1 - t0)
    } else {
        0.0
    };
    // Indices of the lowest and highest sample of each bucket.
    let mut extremes: Vec<Option<(usize, usize)>> = vec![None; buckets];
    for (i, (t, v)) in series.iter().enumerate() {
        if !t.is_finite() || !v.is_finite() {
            continue;
        }
        let slot = &mut extremes[(((t - t0) * per_second) as usize).min(buckets - 1)];
        *slot = Some(match *slot {
            None => (i, i),
            Some((lo, hi)) => (
                if *v < series[lo].1 { i } else { lo },
                if *v > series[hi].1 { i } else { hi },
            ),
        });
    }
    let mut keep: Vec<usize> = vec![0, series.len() - 1];
    keep.extend(extremes.into_iter().flatten().flat_map(|(a, b)| [a, b]));
    keep.sort_unstable();
    keep.dedup();
    keep.into_iter().map(|i| series[i]).collect()
}

/// [`decimate_min_max`] of the part of a time-ordered series visible between `t0` and `t1`, plus one sample beyond each
/// side so that lines run to the edge of the plot.
pub fn decimate_range(series: &[Sample], t0: f64, t1: f64, buckets: usize) -> Vec<Sample> {
    let from = series.partition_point(|s| s.0 < t0).saturating_sub(1);
    let to = (series.partition_point(|s| s.0 <= t1) + 1).min(series.len());
    decimate_min_max(series.get(from..to).unwrap_or_default(), buckets)
}

/// Linear interpolation in a time-ordered series; `None` outside its time span.
pub fn interpolate(series: &[Sample], t: f64) -> Option<f64> {
    interpolate_with(series, t, |a, b, f| a + (b - a) * f)
}

/// The same for headings in degrees, taking the short way across 0/360.
pub(crate) fn interpolate_heading(series: &[Sample], t: f64) -> Option<f64> {
    interpolate_with(series, t, |a, b, f| {
        let step = (b - a + 180.0).rem_euclid(360.0) - 180.0;
        if (b - a).abs() <= 180.0 {
            a + (b - a) * f
        } else {
            (a + step * f).rem_euclid(360.0)
        }
    })
}

fn interpolate_with(series: &[Sample], t: f64, mix: impl Fn(f64, f64, f64) -> f64) -> Option<f64> {
    let i = series.partition_point(|s| s.0 < t);
    let after = series.get(i)?;
    if after.0 == t {
        return Some(after.1);
    }
    let before = series.get(i.checked_sub(1)?)?;
    let f = (t - before.0) / (after.0 - before.0);
    f.is_finite().then(|| mix(before.1, after.1, f))
}

/// Sort by time if needed (logs that span a reboot).
pub(crate) fn sort_by_time(series: &mut [Sample]) {
    if !series.is_sorted_by(|a, b| a.0 <= b.0) {
        series.sort_by(|a, b| a.0.total_cmp(&b.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimation_keeps_spikes_and_ends() {
        let mut s: Vec<Sample> = (0..100_000)
            .map(|i| (i as f64 * 0.01, (i as f64 * 0.001).sin()))
            .collect();
        s[54_321].1 = 50.0;
        s[77_777].1 = -40.0;
        let d = decimate_min_max(&s, 500);
        assert!(d.len() <= 1002);
        assert!(d.contains(&s[54_321]) && d.contains(&s[77_777]));
        assert_eq!((d[0], d[d.len() - 1]), (s[0], s[99_999]));
        assert!(d.is_sorted_by(|a, b| a.0 <= b.0));
    }

    #[test]
    fn decimation_odd_input() {
        assert!(decimate_min_max(&[], 10).is_empty());
        let same_time = vec![(1.0, 2.0); 100];
        assert!(!decimate_min_max(&same_time, 0).is_empty());
        let nan: Vec<Sample> = (0..100).map(|_| (f64::NAN, f64::NAN)).collect();
        decimate_min_max(&nan, 3);
        let s: Vec<Sample> = (0..1000).map(|i| (i as f64, 0.0)).collect();
        let d = decimate_range(&s, 100.5, 110.5, 100);
        assert_eq!((d[0].0, d[d.len() - 1].0), (100.0, 111.0));
        assert!(decimate_range(&s, 5.0, -5.0, 10).len() < 3);
    }

    #[test]
    fn interpolation() {
        let s = [(0.0, 0.0), (2.0, 10.0)];
        assert_eq!(interpolate(&s, 1.0), Some(5.0));
        assert_eq!(interpolate(&s, 2.0), Some(10.0));
        assert_eq!(interpolate(&s, 2.1), None);
        assert_eq!(interpolate(&s, -0.1), None);
        assert_eq!(
            interpolate_heading(&[(0.0, 350.0), (1.0, 20.0)], 0.5),
            Some(5.0)
        );
        assert_eq!(
            interpolate_heading(&[(0.0, 10.0), (1.0, 350.0)], 0.25),
            Some(5.0)
        );
    }
}
