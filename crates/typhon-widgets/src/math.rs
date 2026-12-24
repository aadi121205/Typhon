//! Pure helpers: angle wrapping, tape ticks, axis ticks, easing, number formatting.

/// What an unknown value looks like.
pub const DASH: &str = "\u{2014}";

/// Wraps to [-180, 180).
pub fn wrap_180(deg: f64) -> f64 {
    (deg + 180.0).rem_euclid(360.0) - 180.0
}

/// Wraps to [0, 360).
pub fn wrap_360(deg: f64) -> f64 {
    let w = deg.rem_euclid(360.0);
    // rem_euclid can round up to the modulus for tiny negative inputs.
    if w >= 360.0 {
        0.0
    } else {
        w
    }
}

/// Drops NaN and infinities so that a bad sample is shown as unknown.
pub fn finite(v: Option<f64>) -> Option<f64> {
    v.filter(|v| v.is_finite())
}

/// Rounds to a multiple of `step`, used to ignore changes too small to see.
pub fn quantise(v: Option<f64>, step: f64) -> Option<f64> {
    finite(v).map(|v| (v / step).round() * step)
}

/// Fixed-decimals text, or a dash. Never prints a negative zero.
pub fn fmt(v: Option<f64>, decimals: usize) -> String {
    match finite(v) {
        None => DASH.to_owned(),
        Some(v) => {
            let s = format!("{v:.decimals$}");
            match s.strip_prefix('-') {
                Some(rest) if rest.bytes().all(|b| b == b'0' || b == b'.') => rest.to_owned(),
                _ => s,
            }
        }
    }
}

/// Text for a tape readout of about five characters: one decimal below 1000, then whole numbers, then thousands.
pub fn fmt_readout(v: Option<f64>) -> String {
    match finite(v) {
        Some(x) if x.abs() >= 99_999.5 => format!("{:.0}k", x / 1000.0),
        Some(x) if x.abs() >= 999.95 => fmt(v, 0),
        _ => fmt(v, 1),
    }
}

/// The smallest of 1, 2 or 5 times a power of ten that is at least `min_step`.
pub fn nice_step(min_step: f64) -> f64 {
    if !(min_step.is_finite() && min_step > 0.0) {
        return 1.0;
    }
    let base = 10f64.powf(min_step.log10().floor());
    for m in [1.0, 2.0, 5.0] {
        if base * m >= min_step * (1.0 - 1e-9) {
            return base * m;
        }
    }
    base * 10.0
}

/// Decimals needed to tell apart multiples of `step`.
pub fn step_decimals(step: f64) -> usize {
    if !(step.is_finite() && step > 0.0) {
        return 0;
    }
    (-(step.log10() + 1e-9).floor()).clamp(0.0, 9.0) as usize
}

/// Multiples of `step` within [lo, hi], at most `MAX_TICKS`.
pub fn ticks(lo: f64, hi: f64, step: f64) -> Vec<f64> {
    const MAX_TICKS: f64 = 400.0;
    if !(lo.is_finite() && hi.is_finite() && step.is_finite() && step > 0.0) || hi < lo {
        return Vec::new();
    }
    let first = (lo / step - 1e-9).ceil();
    let last = (hi / step + 1e-9).floor();
    let n = last - first;
    if !(0.0..=MAX_TICKS).contains(&n) {
        return Vec::new();
    }
    (0..=n as i64).map(|i| (first + i as f64) * step).collect()
}

/// One mark on a moving tape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TapeTick {
    pub value: f64,
    /// Offset in pixels from the centre of the tape; positive is towards larger values.
    pub offset: f64,
    /// Major ticks carry a label.
    pub major: bool,
}

/// Ticks visible on a tape of half-length `half_px` centred on `value`.
pub fn tape_ticks(
    value: f64,
    half_px: f64,
    px_per_unit: f64,
    minor: f64,
    per_major: i64,
) -> Vec<TapeTick> {
    if !(value.is_finite() && px_per_unit > 0.0 && minor > 0.0 && per_major > 0) {
        return Vec::new();
    }
    let span = half_px / px_per_unit;
    ticks(value - span, value + span, minor)
        .into_iter()
        .map(|v| TapeTick {
            value: v,
            offset: (v - value) * px_per_unit,
            major: ((v / minor).round() as i64).rem_euclid(per_major) == 0,
        })
        .collect()
}

/// Minor step and minors per major so that labels are at least `label_px` apart.
pub fn tape_steps(px_per_unit: f64, label_px: f64) -> (f64, i64) {
    let major = nice_step(label_px / px_per_unit);
    // 2 divides into four halves; 1 and 5 into five.
    let lead = major / 10f64.powf((major.log10() + 1e-9).floor());
    let n = if (lead - 2.0).abs() < 0.1 { 4 } else { 5 };
    (major / n as f64, n)
}

/// Compass label for a heading tape: cardinals as letters, others as degrees.
pub fn heading_label(deg: f64) -> String {
    match wrap_360(deg.round()) as i32 {
        0 => "N".into(),
        45 => "NE".into(),
        90 => "E".into(),
        135 => "SE".into(),
        180 => "S".into(),
        225 => "SW".into(),
        270 => "W".into(),
        315 => "NW".into(),
        d => format!("{d:03}"),
    }
}

/// Three-digit heading readout, 360 shown as 000.
pub fn fmt_heading(deg: Option<f64>) -> String {
    match finite(deg) {
        None => DASH.to_owned(),
        Some(d) => format!("{:03}\u{b0}", wrap_360(d.round()) as i32),
    }
}

/// A value that glides to its latest sample. It never overshoots and never invents a value while unknown.
#[derive(Clone, Copy, Debug)]
pub struct Eased {
    shown: Option<f64>,
    target: Option<f64>,
    angular: bool,
    epsilon: f64,
}

impl Eased {
    /// `epsilon` is the distance at which the glide snaps to the target and stops asking for frames.
    pub const fn new(angular: bool, epsilon: f64) -> Self {
        Self {
            shown: None,
            target: None,
            angular,
            epsilon,
        }
    }

    fn error(&self) -> Option<f64> {
        let (s, t) = (self.shown?, self.target?);
        Some(if self.angular { wrap_180(t - s) } else { t - s })
    }

    /// Sets a new target. Appearing and disappearing are immediate.
    pub fn set(&mut self, v: Option<f64>) {
        self.target = finite(v);
        if self.shown.is_none() || self.target.is_none() {
            self.shown = self.target;
        }
        self.settle();
    }

    fn settle(&mut self) {
        if self.error().is_some_and(|e| e.abs() <= self.epsilon) {
            self.shown = self.target;
        }
    }

    /// Jumps to the target.
    pub fn snap(&mut self) {
        self.shown = self.target;
    }

    /// Advances by `dt` seconds with time constant `tau`. Returns true while still moving.
    pub fn step(&mut self, dt: f64, tau: f64) -> bool {
        if let (Some(e), Some(s)) = (self.error(), self.shown) {
            let k = if tau > 0.0 {
                1.0 - (-dt.max(0.0) / tau).exp()
            } else {
                1.0
            };
            let next = s + e * k;
            self.shown = Some(if self.angular { wrap_180(next) } else { next });
            self.settle();
        }
        self.moving()
    }

    pub fn moving(&self) -> bool {
        self.shown != self.target
    }

    pub fn get(&self) -> Option<f64> {
        self.shown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapping() {
        assert_eq!(wrap_180(190.0), -170.0);
        assert_eq!(wrap_180(-190.0), 170.0);
        assert_eq!(wrap_180(180.0), -180.0);
        assert_eq!(wrap_360(-10.0), 350.0);
        assert_eq!(wrap_360(720.0), 0.0);
        assert!(wrap_360(-1e-20) < 360.0);
    }

    #[test]
    fn unknown_is_a_dash_and_zero_has_no_sign() {
        assert_eq!(fmt(None, 1), DASH);
        assert_eq!(fmt(Some(f64::NAN), 1), DASH);
        assert_eq!(fmt(Some(-0.04), 1), "0.0");
        assert_eq!(fmt(Some(-0.06), 1), "-0.1");
        assert_eq!(fmt_readout(Some(999.96)), "1000");
        assert_eq!(fmt_readout(Some(123.44)), "123.4");
        assert_eq!(fmt_readout(Some(123_456.0)), "123k");
        assert_eq!(fmt_heading(Some(359.7)), "000\u{b0}");
        assert_eq!(fmt_heading(Some(-1.0)), "359\u{b0}");
    }

    #[test]
    fn steps() {
        assert_eq!(nice_step(0.7), 1.0);
        assert_eq!(nice_step(1.0), 1.0);
        assert_eq!(nice_step(3.0), 5.0);
        assert_eq!(nice_step(70.0), 100.0);
        assert_eq!(nice_step(f64::NAN), 1.0);
        assert_eq!(step_decimals(0.05), 2);
        assert_eq!(step_decimals(0.1), 1);
        assert_eq!(step_decimals(20.0), 0);
        assert_eq!(tape_steps(4.0, 36.0), (2.0, 5));
        assert_eq!(tape_steps(2.0, 36.0), (5.0, 4));
    }

    #[test]
    fn tick_lists_are_bounded() {
        assert_eq!(ticks(-1.0, 1.0, 0.5), vec![-1.0, -0.5, 0.0, 0.5, 1.0]);
        assert!(ticks(0.0, 1e12, 1.0).is_empty());
        assert!(ticks(1.0, 0.0, 1.0).is_empty());
        assert!(ticks(0.0, 1.0, 0.0).is_empty());
    }

    #[test]
    fn tape() {
        let t = tape_ticks(12.0, 40.0, 10.0, 1.0, 5);
        assert_eq!(t.first().unwrap().value, 8.0);
        assert_eq!(t.last().unwrap().value, 16.0);
        let majors: Vec<_> = t.iter().filter(|t| t.major).collect();
        assert_eq!(majors.len(), 2);
        assert_eq!((majors[0].value, majors[0].offset), (10.0, -20.0));
        // Majors stay on multiples below zero too.
        assert!(tape_ticks(-3.0, 40.0, 10.0, 1.0, 5)
            .iter()
            .any(|t| t.major && t.value == -5.0));
    }

    #[test]
    fn headings() {
        assert_eq!(heading_label(360.0), "N");
        assert_eq!(heading_label(-45.0), "NW");
        assert_eq!(heading_label(15.0), "015");
    }

    #[test]
    fn easing_takes_the_short_way_round_and_settles() {
        let mut e = Eased::new(true, 0.05);
        e.set(Some(170.0));
        assert_eq!(e.get(), Some(170.0));
        e.set(Some(-170.0));
        assert!(e.step(0.016, 0.05));
        assert!(e.get().unwrap() > 170.0);
        let mut frames = 0;
        while e.step(0.016, 0.05) {
            frames += 1;
            assert!(frames < 100);
        }
        assert_eq!(e.get(), Some(-170.0));
        e.set(None);
        assert_eq!(e.get(), None);
        assert!(!e.moving());
    }
}
