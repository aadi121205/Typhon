//! Two logs side by side: the same signals on a common clock, and what differs in the parameters.

use crate::dataflash::DataflashLog;
use crate::series::Sample;

/// The moment that is zero in both logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
pub enum Align {
    #[default]
    Arming,
    Takeoff,
    /// First message of the log.
    Start,
}

impl Align {
    pub fn name(self) -> &'static str {
        match self {
            Align::Arming => "arming",
            Align::Takeoff => "take-off",
            Align::Start => "the start of the log",
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ParamDifference {
    pub name: String,
    pub first: Option<f64>,
    pub second: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct Summary {
    pub samples: usize,
    pub mean: f64,
    /// Root mean square.
    pub rms: f64,
    pub min: f64,
    pub max: f64,
}

impl Summary {
    pub fn of(series: &[Sample]) -> Option<Summary> {
        let values = || series.iter().map(|s| s.1).filter(|v| v.is_finite());
        let n = values().count();
        (n > 0).then(|| Summary {
            samples: n,
            mean: values().sum::<f64>() / n as f64,
            rms: (values().map(|v| v * v).sum::<f64>() / n as f64).sqrt(),
            min: values().fold(f64::INFINITY, f64::min),
            max: values().fold(f64::NEG_INFINITY, f64::max),
        })
    }
}

/// Parameters that differ, or exist in one log only. Counters the autopilot changes by itself are left out.
pub fn param_differences(first: &DataflashLog, second: &DataflashLog) -> Vec<ParamDifference> {
    use std::collections::BTreeMap;
    let mut all: BTreeMap<String, (Option<f64>, Option<f64>)> = BTreeMap::new();
    for p in first.params() {
        all.entry(p.name).or_default().0 = Some(p.value);
    }
    for p in second.params() {
        all.entry(p.name).or_default().1 = Some(p.value);
    }
    all.into_iter()
        .filter(|(name, _)| !name.starts_with("STAT_"))
        .filter(|(_, (a, b))| match (a, b) {
            (Some(a), Some(b)) => (a - b).abs() > a.abs().max(b.abs()) * 1e-6,
            _ => true,
        })
        .map(|(name, (first, second))| ParamDifference {
            name,
            first,
            second,
        })
        .collect()
}

impl DataflashLog {
    /// Seconds since boot of the moment used to align this log; `None` if the log does not show it.
    pub fn alignment(&self, align: Align) -> Option<f64> {
        match align {
            Align::Arming => self.armed_periods()?.first().map(|p| p.0),
            Align::Takeoff => self.flight_periods()?.first().map(|p| p.0),
            Align::Start => self.time_range().map(|r| r.0),
        }
    }

    /// An expression with time counted from the alignment moment.
    pub fn aligned_series(&self, expression: &str, align: Align) -> Result<Vec<Sample>, String> {
        let zero = self
            .alignment(align)
            .ok_or_else(|| format!("the log does not show when {} happened", align.name()))?;
        let series = self.eval(expression).map_err(|e| e.to_string())?;
        Ok(series.into_iter().map(|(t, v)| (t - zero, v)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(arm: u64, p: f64, extra: &str) -> DataflashLog {
        let s = format!(
            "FMT, 128, 89, FMT, BBnNZ, Type,Length,Name,Format,Columns\n\
             FMT, 1, 31, PARM, QNf, TimeUS,Name,Value\n\
             FMT, 2, 12, ARM, QB, TimeUS,ArmState\n\
             FMT, 3, 15, ATT, Qf, TimeUS,Roll\n\
             PARM, 1000000, ATC_RAT_RLL_P, {p}\nPARM, 1000000, STAT_BOOTCNT, {p}\nPARM, 1000000, SAME, 1\n{extra}\
             ARM, {arm}, 1\nATT, {}, 3\nATT, {}, 5\n",
            arm + 1_000_000,
            arm + 2_000_000
        );
        DataflashLog::from_bytes(s.into_bytes()).unwrap()
    }

    #[test]
    fn aligned_and_compared() {
        let a = log(5_000_000, 0.1, "");
        let b = log(60_000_000, 0.2, "PARM, 1000000, NEW, 3\n");
        let (x, y) = (
            a.aligned_series("ATT.Roll", Align::Arming).unwrap(),
            b.aligned_series("ATT.Roll", Align::Arming).unwrap(),
        );
        assert_eq!(x, y);
        assert_eq!(x[0], (1.0, 3.0));
        let s = Summary::of(&x).unwrap();
        assert_eq!((s.mean, s.min, s.max), (4.0, 3.0, 5.0));
        let d = param_differences(&a, &b);
        let names: Vec<&str> = d.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["ATC_RAT_RLL_P", "NEW"]);
        assert_eq!((d[1].first, d[1].second), (None, Some(3.0)));
        assert!(a.aligned_series("ATT.Nope", Align::Arming).is_err());
        assert!(a.aligned_series("ATT.Roll", Align::Takeoff).is_err());
    }
}
