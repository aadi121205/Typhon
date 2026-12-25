//! A flight summary as one self-contained HTML page (no external resources) or as plain text.

use std::fmt::Write;

use crate::analysis::Status;
use crate::compare::Summary;
use crate::dataflash::DataflashLog;
use crate::kml::{escape, iso_time};
use crate::series::{decimate_min_max, Sample};

#[derive(Debug, Clone, serde::Serialize)]
pub struct Battery {
    pub start_volt: f64,
    pub min_volt: f64,
    pub end_volt: f64,
    pub max_current: Option<f64>,
    pub used_mah: Option<f64>,
    pub used_wh: Option<f64>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct FlightSummary {
    pub vehicle: Option<String>,
    pub firmware: Option<String>,
    pub start_utc: Option<String>,
    pub log_seconds: f64,
    pub armed_seconds: Option<f64>,
    pub flight_seconds: Option<f64>,
    pub distance_m: Option<f64>,
    /// Above home.
    pub max_height_m: Option<f64>,
    pub max_ground_speed: Option<f64>,
    pub max_distance_from_start_m: Option<f64>,
    pub battery: Option<Battery>,
    /// Mode name and seconds in it.
    pub modes: Vec<(String, f64)>,
    pub errors: Vec<String>,
    /// Automatic checks that did not pass: (`warn` or `fail`, check, message).
    pub warnings: Vec<(String, String, String)>,
    pub passed_checks: Vec<String>,
}

fn metres(a: (f64, f64), b: (f64, f64)) -> f64 {
    let north = (b.0 - a.0) * 111_195.0;
    let east = (b.1 - a.1) * 111_195.0 * ((a.0 + b.0) / 2.0).to_radians().cos();
    north.hypot(east)
}

fn duration(s: f64) -> String {
    let s = s.round() as u64;
    if s >= 3600 {
        format!("{} h {} min {} s", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{} min {} s", s / 60, s % 60)
    }
}

impl DataflashLog {
    pub fn flight_summary(&self) -> FlightSummary {
        let range = self.time_range().unwrap_or_default();
        let total = |p: Option<Vec<(f64, f64)>>| p.map(|p| p.iter().map(|x| x.1 - x.0).sum());
        let flights = self.flight_periods();
        let in_flight = |t: f64| {
            flights
                .as_ref()
                .is_none_or(|f| f.iter().any(|p| (p.0..=p.1).contains(&t)))
        };
        let path = self.path();
        let flown: Vec<_> = path.iter().filter(|p| in_flight(p.time)).collect();
        // Half a metre of steps, so that position noise while hovering does not add up.
        let mut distance = 0.0;
        let mut last: Option<(f64, f64)> = None;
        for p in &flown {
            match last {
                Some(l) if metres(l, (p.lat, p.lon)) < 0.5 => {}
                _ => {
                    distance += last.map_or(0.0, |l| metres(l, (p.lat, p.lon)));
                    last = Some((p.lat, p.lon));
                }
            }
        }
        let max = |s: &[Sample]| Summary::of(s).map(|s| s.max);
        let speed = self.series("GPS", self.instances("GPS").first().map(|i| i.0), "Spd");
        let first_bat = self.instances("BAT").first().map(|i| i.0);
        let bat = |f: &str| self.series("BAT", first_bat, f).unwrap_or_default();
        let volt = bat("Volt");
        let used = |s: Vec<Sample>| Some(s.last()?.1 - s.first()?.1).filter(|v| *v > 0.0);
        let battery = Summary::of(&volt).filter(|s| s.max > 1.0).map(|s| Battery {
            start_volt: volt.first().map_or(0.0, |v| v.1),
            min_volt: s.min,
            end_volt: volt.last().map_or(0.0, |v| v.1),
            max_current: max(&bat("Curr")),
            // Logged with a unit of Ah by firmware that describes its units, plain mAh before that.
            used_mah: used(bat("CurrTot")).map(|v| {
                v * if self.unit("BAT", "CurrTot") == Some("Ah") {
                    1000.0
                } else {
                    1.0
                }
            }),
            used_wh: used(bat("EnrgTot")),
        });
        let changes = self.modes();
        let armed = self.armed_periods();
        let mut modes: Vec<(String, f64)> = Vec::new();
        for (i, m) in changes.iter().enumerate() {
            let from = m.time.unwrap_or(range.0);
            let to = changes.get(i + 1).and_then(|n| n.time).unwrap_or(range.1);
            // Only the time armed counts, where the log says when that was.
            let seconds = match &armed {
                Some(a) => a
                    .iter()
                    .map(|p| (to.min(p.1) - from.max(p.0)).max(0.0))
                    .sum(),
                None => to - from,
            };
            if seconds <= 0.0 {
                continue;
            }
            match modes.iter_mut().find(|x| x.0 == m.name) {
                Some(x) => x.1 += seconds,
                None => modes.push((m.name.clone(), seconds)),
            }
        }
        let checks = self.analyze();
        FlightSummary {
            vehicle: self.vehicle().map(|v| format!("{v:?}")),
            firmware: self.firmware(),
            start_utc: self.start_utc().map(iso_time),
            log_seconds: range.1 - range.0,
            armed_seconds: total(armed),
            flight_seconds: total(flights.clone()),
            distance_m: (!flown.is_empty()).then_some(distance),
            max_height_m: self.altitude().as_deref().and_then(max),
            max_ground_speed: speed.ok().as_deref().and_then(max),
            max_distance_from_start_m: flown.first().map(|s| {
                flown
                    .iter()
                    .map(|p| metres((s.lat, s.lon), (p.lat, p.lon)))
                    .fold(0.0, f64::max)
            }),
            battery,
            modes,
            errors: self
                .errors()
                .into_iter()
                .filter(|e| !e.resolved)
                .map(|e| format!("{}: {}", e.subsystem_name, e.description))
                .collect(),
            warnings: checks
                .iter()
                .filter_map(|c| {
                    let level = match c.status {
                        Status::Warn => "warn",
                        Status::Fail => "fail",
                        _ => return None,
                    };
                    Some((level.to_string(), c.name.to_string(), c.message.clone()))
                })
                .collect(),
            passed_checks: checks
                .iter()
                .filter(|c| matches!(c.status, Status::Pass))
                .map(|c| c.name.to_string())
                .collect(),
        }
    }
}

impl FlightSummary {
    /// Label and value of the main figures; unknown ones are dashes.
    pub fn facts(&self) -> Vec<(&'static str, String)> {
        let dash = || "–".to_string();
        let time = |v: Option<f64>| v.map(duration).unwrap_or_else(dash);
        let num = |v: Option<f64>, unit: &str, d: usize| {
            v.map(|v| format!("{v:.d$} {unit}")).unwrap_or_else(dash)
        };
        let b = self.battery.as_ref();
        vec![
            ("Vehicle", self.vehicle.clone().unwrap_or_else(dash)),
            ("Firmware", self.firmware.clone().unwrap_or_else(dash)),
            ("Started (UTC)", self.start_utc.clone().unwrap_or_else(dash)),
            ("Log length", duration(self.log_seconds)),
            ("Armed", time(self.armed_seconds)),
            ("In flight", time(self.flight_seconds)),
            ("Distance flown", num(self.distance_m, "m", 0)),
            (
                "Farthest from take-off",
                num(self.max_distance_from_start_m, "m", 0),
            ),
            ("Highest above home", num(self.max_height_m, "m", 1)),
            ("Top ground speed", num(self.max_ground_speed, "m/s", 1)),
            (
                "Battery voltage",
                b.map(|b| {
                    format!(
                        "{:.2} V → {:.2} V (lowest {:.2} V)",
                        b.start_volt, b.end_volt, b.min_volt
                    )
                })
                .unwrap_or_else(dash),
            ),
            (
                "Highest current",
                num(b.and_then(|b| b.max_current), "A", 1),
            ),
            ("Charge used", num(b.and_then(|b| b.used_mah), "mAh", 0)),
            ("Energy used", num(b.and_then(|b| b.used_wh), "Wh", 1)),
        ]
    }

    pub fn text(&self) -> String {
        let mut o = String::from("Flight summary\n\n");
        for (k, v) in self.facts() {
            _ = writeln!(o, "{k:<24}{v}");
        }
        o.push_str("\nModes\n");
        for (m, s) in &self.modes {
            _ = writeln!(o, "  {m:<16}{}", duration(*s));
        }
        if !self.errors.is_empty() {
            o.push_str("\nErrors\n");
            for e in &self.errors {
                _ = writeln!(o, "  {e}");
            }
        }
        o.push_str("\nWarnings\n");
        for (level, name, message) in &self.warnings {
            _ = writeln!(o, "  {level:<5}{name}: {message}");
        }
        if self.warnings.is_empty() {
            o.push_str("  none\n");
        }
        o
    }
}

const WIDTH: f64 = 900.0;
const HEIGHT: f64 = 200.0;
const LEFT: f64 = 52.0;

/// A line chart as SVG. All series share the time axis (seconds from `zero`) and one value axis.
fn chart(title: &str, unit: &str, zero: f64, series: &[(&str, Vec<Sample>)]) -> String {
    let series: Vec<(&str, Vec<Sample>)> = series
        .iter()
        .map(|(n, s)| {
            let finite: Vec<Sample> = s
                .iter()
                .copied()
                .filter(|s| s.0.is_finite() && s.1.is_finite())
                .collect();
            (*n, decimate_min_max(&finite, 450))
        })
        .filter(|s| s.1.len() > 1)
        .collect();
    let all = || series.iter().flat_map(|s| s.1.iter());
    if series.is_empty() {
        return String::new();
    }
    let (t0, t1) = all().fold((f64::INFINITY, f64::NEG_INFINITY), |a, s| {
        (a.0.min(s.0), a.1.max(s.0))
    });
    let (mut lo, mut hi) = all().fold((f64::INFINITY, f64::NEG_INFINITY), |a, s| {
        (a.0.min(s.1), a.1.max(s.1))
    });
    if hi - lo < 1e-9 {
        (lo, hi) = (lo - 1.0, hi + 1.0);
    }
    let x = |t: f64| LEFT + (t - t0) / (t1 - t0).max(1e-9) * (WIDTH - LEFT - 8.0);
    let y = |v: f64| 8.0 + (hi - v) / (hi - lo) * (HEIGHT - 34.0);
    let mut o = format!("<figure><figcaption>{} ({})", escape(title), escape(unit));
    for (i, (name, _)) in series.iter().enumerate() {
        _ = write!(o, " <span class=\"s{i}\">— {}</span>", escape(name));
    }
    _ = write!(
        o,
        "</figcaption><svg viewBox=\"0 0 {WIDTH} {HEIGHT}\" role=\"img\">"
    );
    for k in 0..=4 {
        let v = lo + (hi - lo) * k as f64 / 4.0;
        let t = t0 + (t1 - t0) * k as f64 / 4.0;
        _ = write!(o, "<line class=\"g\" x1=\"{LEFT}\" x2=\"{}\" y1=\"{:.1}\" y2=\"{:.1}\"/><text x=\"{}\" y=\"{:.1}\" text-anchor=\"end\">{}</text>", WIDTH - 8.0, y(v), y(v), LEFT - 6.0, y(v) + 4.0, tick(v, hi - lo));
        _ = write!(
            o,
            "<text x=\"{:.1}\" y=\"{}\" text-anchor=\"{}\">{:.0} s</text>",
            x(t),
            HEIGHT - 6.0,
            if k == 4 { "end" } else { "middle" },
            t - zero
        );
    }
    for (i, (_, s)) in series.iter().enumerate() {
        _ = write!(o, "<polyline class=\"l{i}\" points=\"");
        for p in s {
            _ = write!(o, "{:.1},{:.1} ", x(p.0), y(p.1));
        }
        o.push_str("\"/>");
    }
    o.push_str("</svg></figure>\n");
    o
}

fn tick(v: f64, span: f64) -> String {
    let d = if span >= 40.0 {
        0
    } else if span >= 4.0 {
        1
    } else {
        2
    };
    // Rounding can leave "-0".
    let text = format!("{v:.d$}");
    match text.strip_prefix('-') {
        Some(rest) if rest.bytes().all(|b| b == b'0' || b == b'.') => rest.to_string(),
        _ => text,
    }
}

/// The ground track seen from above, north up.
fn track(points: &[(f64, f64)]) -> String {
    let Some(&(lat0, lon0)) = points.first() else {
        return String::new();
    };
    let scale = lat0.to_radians().cos();
    let local: Vec<(f64, f64)> = points
        .iter()
        .map(|p| ((p.1 - lon0) * 111_195.0 * scale, (p.0 - lat0) * 111_195.0))
        .collect();
    let (mut x0, mut x1, mut y0, mut y1) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for (x, y) in &local {
        (x0, x1, y0, y1) = (x0.min(*x), x1.max(*x), y0.min(*y), y1.max(*y));
    }
    let span = (x1 - x0).max(y1 - y0).max(10.0);
    let size = 420.0;
    let k = (size - 40.0) / span;
    let px = |x: f64| size / 2.0 + (x - (x0 + x1) / 2.0) * k;
    let py = |y: f64| size / 2.0 - (y - (y0 + y1) / 2.0) * k;
    let mut o = format!("<figure class=\"track\"><figcaption>Ground track, north up ({span:.0} m across)</figcaption><svg viewBox=\"0 0 {size} {size}\" role=\"img\"><polyline class=\"l0\" points=\"");
    for (x, y) in local.iter().step_by(local.len().div_ceil(3000).max(1)) {
        _ = write!(o, "{:.1},{:.1} ", px(*x), py(*y));
    }
    _ = writeln!(
        o,
        "\"/><circle class=\"home\" cx=\"{:.1}\" cy=\"{:.1}\" r=\"5\"/></svg></figure>",
        px(0.0),
        py(0.0)
    );
    o
}

const STYLE: &str = ":root{--bg:#f4f5f6;--panel:#fff;--line:#c6ccd1;--text:#14171a;--dim:#525c65;--c0:#0b63c4;--c1:#b3261e;--c2:#13733f;--warn:#8a5a00;--fail:#b3261e}\
@media(prefers-color-scheme:dark){:root{--bg:#14171a;--panel:#1c2024;--line:#363d44;--text:#eceff1;--dim:#a4adb5;--c0:#4aa3ff;--c1:#ff6b61;--c2:#4cc38a;--warn:#f2b33d;--fail:#ff6b61}}\
body{background:var(--bg);color:var(--text);font:14px/1.45 system-ui,sans-serif;max-width:940px;margin:0 auto;padding:16px}\
h1{font-size:22px}h2{font-size:16px;margin-top:24px}table{border-collapse:collapse}td{padding:2px 16px 2px 0;vertical-align:top}td:first-child{color:var(--dim)}\
figure{margin:12px 0;background:var(--panel);border:1px solid var(--line);border-radius:8px;padding:8px}figure.track{max-width:440px}svg{width:100%;height:auto}\
text{fill:var(--dim);font-size:11px}.g{stroke:var(--line);stroke-width:1}polyline{fill:none;stroke-width:1.2;stroke-linejoin:round}\
.l0{stroke:var(--c0)}.l1{stroke:var(--c1)}.l2{stroke:var(--c2)}.s0{color:var(--c0)}.s1{color:var(--c1)}.s2{color:var(--c2)}.home{fill:var(--c2)}.warn{color:var(--warn)}.fail{color:var(--fail)}";

impl DataflashLog {
    /// The report page. `name` is shown as the title.
    pub fn report_html(&self, name: &str) -> String {
        let s = self.flight_summary();
        let mut o = String::from("<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">");
        // Nothing may be loaded from anywhere.
        o.push_str("<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">");
        _ = write!(o, "<title>Flight report: {0}</title><style>{STYLE}</style></head><body><h1>Flight report: {0}</h1>\n<table>", escape(name));
        for (k, v) in s.facts() {
            _ = write!(o, "<tr><td>{k}</td><td>{}</td></tr>", escape(&v));
        }
        o.push_str("</table>\n<h2>Warnings</h2>\n<table>");
        for (level, check, message) in &s.warnings {
            _ = write!(
                o,
                "<tr><td class=\"{level}\">{}</td><td>{}: {}</td></tr>",
                level.to_uppercase(),
                escape(check),
                escape(message)
            );
        }
        for e in &s.errors {
            _ = write!(
                o,
                "<tr><td class=\"fail\">ERROR</td><td>{}</td></tr>",
                escape(e)
            );
        }
        if s.warnings.is_empty() && s.errors.is_empty() {
            o.push_str("<tr><td>None</td><td>The automatic checks found nothing</td></tr>");
        }
        o.push_str("</table>\n");
        if !s.passed_checks.is_empty() {
            _ = writeln!(o, "<p>Passed: {}</p>", escape(&s.passed_checks.join(", ")));
        }
        o.push_str("<h2>Flight modes while armed</h2>\n<table>");
        for (m, t) in &s.modes {
            _ = write!(
                o,
                "<tr><td>{}</td><td>{}</td></tr>",
                escape(m),
                duration(*t)
            );
        }
        o.push_str("</table>\n<h2>Plots</h2>\n");
        let zero = self.time_range().map_or(0.0, |r| r.0);
        // From arming to disarming, where the log says when that was.
        let armed = self.armed_periods().unwrap_or_default();
        let window = armed
            .first()
            .zip(armed.last())
            .map(|(a, b)| (a.0 - 2.0, b.1 + 2.0));
        let cut = |s: Vec<Sample>| -> Vec<Sample> {
            s.into_iter()
                .filter(|p| window.is_none_or(|w| p.0 >= w.0 && p.0 <= w.1))
                .collect()
        };
        let first = |m: &str| self.instances(m).first().map(|i| i.0);
        let get = |m: &str, f: &str| cut(self.series(m, first(m), f).unwrap_or_default());
        let zero = window.map_or(zero, |w| w.0 + 2.0);
        let path: Vec<(f64, f64)> = self
            .path()
            .iter()
            .filter(|p| window.is_none_or(|w| p.time >= w.0 && p.time <= w.1))
            .map(|p| (p.lat, p.lon))
            .collect();
        o.push_str(&track(&path));
        o.push_str(&chart(
            "Height above home",
            "m",
            zero,
            &[("height", cut(self.altitude().unwrap_or_default()))],
        ));
        o.push_str(&chart(
            "Ground speed",
            "m/s",
            zero,
            &[("GPS", get("GPS", "Spd"))],
        ));
        o.push_str(&chart(
            "Roll",
            "deg",
            zero,
            &[
                ("wanted", get("ATT", "DesRoll")),
                ("actual", get("ATT", "Roll")),
            ],
        ));
        o.push_str(&chart(
            "Pitch",
            "deg",
            zero,
            &[
                ("wanted", get("ATT", "DesPitch")),
                ("actual", get("ATT", "Pitch")),
            ],
        ));
        o.push_str(&chart(
            "Battery voltage",
            "V",
            zero,
            &[("voltage", get("BAT", "Volt"))],
        ));
        o.push_str(&chart(
            "Battery current",
            "A",
            zero,
            &[("current", get("BAT", "Curr"))],
        ));
        o.push_str(&chart(
            "Vibration",
            "m/s²",
            zero,
            &[
                ("X", get("VIBE", "VibeX")),
                ("Y", get("VIBE", "VibeY")),
                ("Z", get("VIBE", "VibeZ")),
            ],
        ));
        o.push_str("<p>Made with Typhon</p>\n</body></html>\n");
        o
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_is_self_contained_and_escaped() {
        let mut s = String::from(
            "FMT, 128, 89, FMT, BBnNZ, Type,Length,Name,Format,Columns\n\
             FMT, 1, 23, POS, QLLf, TimeUS,Lat,Lng,Alt\n\
             FMT, 2, 20, BAT, Qfff, TimeUS,Volt,Curr,CurrTot\n\
             FMT, 3, 75, MSG, QZ, TimeUS,Message\n\
             MSG, 1000000, ArduCopter V4.6.0 <script>\n",
        );
        for i in 1..=100 {
            s += &format!(
                "POS, {}, {}, 149.0, 600\n",
                i * 1_000_000,
                -35.0 + i as f64 * 1e-5
            );
            s += &format!(
                "BAT, {}, {}, 10, {}\n",
                i * 1_000_000,
                12.6 - i as f64 * 0.01,
                i * 3
            );
        }
        let log = DataflashLog::from_bytes(s.into_bytes()).unwrap();
        let summary = log.flight_summary();
        // 99 steps of 1.11 m.
        assert!(
            (summary.distance_m.unwrap() - 110.0).abs() < 2.0,
            "{:?}",
            summary.distance_m
        );
        let b = summary.battery.clone().unwrap();
        assert_eq!(b.used_mah, Some(297.0));
        let html = log.report_html("<x>");
        assert!(html.contains("&lt;script&gt;") && !html.contains("<script"));
        assert!(!html.contains("http://") && !html.contains("https://"));
        assert!(html.contains("<svg") && html.contains("Battery voltage"));
        assert!(summary.text().contains("Charge used"));
    }
}
