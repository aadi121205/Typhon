//! Drawing shared by the live and the log plot.

use crate::draw::{rect, Canvas, Font};
use crate::math;
use crate::palette::{alpha, SeriesStyle};
use crate::plotdata::Runs;
use gtk4::{gdk::RGBA, gsk, prelude::*};

/// Room for tick labels beside and below the plot.
pub const LEFT: f32 = 68.0;
pub const RIGHT: f32 = 52.0;
pub const BOTTOM: f32 = 20.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Area {
    pub fn y_of(&self, v: f64, range: (f64, f64)) -> f32 {
        let f = (v - range.0) / (range.1 - range.0);
        // Far outside values are clipped anyway; keep the path within sane coordinates.
        (self.h as f64 * (1.0 - f)).clamp(-20_000.0, 20_000.0) as f32
    }
}

fn tick_font() -> Font {
    Font::mono(11.0)
}

/// Grid lines and labels for a value axis. `grid` is off for the second axis.
pub fn value_axis(c: &Canvas, a: Area, range: (f64, f64), unit: &str, left: bool, grid: bool) {
    let step = math::nice_step((range.1 - range.0) / (a.h as f64 / 34.0).max(1.0));
    let decimals = math::step_decimals(step);
    let (x, ax) = if left {
        (a.x - 6.0, 1.0)
    } else {
        (a.x + a.w + 6.0, 0.0)
    };
    for v in math::ticks(range.0, range.1, step) {
        let y = a.y + a.y_of(v, range);
        if grid {
            let ink = if v == 0.0 {
                c.pal.dim
            } else {
                alpha(c.pal.line, 0.7)
            };
            c.fill(a.x, y.round(), a.w, 1.0, ink);
        } else {
            c.fill(a.x + a.w, y.round(), 4.0, 1.0, c.pal.dim);
        }
        if y > a.y + 18.0 || unit.is_empty() {
            c.text_fit(
                tick_font(),
                &tick_label(v, step, decimals),
                x,
                y,
                ax,
                0.5,
                LEFT - 8.0,
                c.pal.dim,
            );
        }
    }
    if !unit.is_empty() {
        c.text_fit(
            tick_font(),
            unit,
            x,
            a.y + 6.0,
            ax,
            0.5,
            LEFT - 8.0,
            c.pal.text,
        );
    }
}

fn tick_label(v: f64, step: f64, decimals: usize) -> String {
    if v.abs() >= 1e6 || (step < 1e-4 && v != 0.0) {
        format!("{v:.2e}")
    } else {
        math::fmt(Some(v), decimals)
    }
}

/// Seconds as text; minutes once the axis is long enough to need them.
pub fn fmt_time(t: f64, decimals: usize, minutes: bool) -> String {
    if !minutes {
        return math::fmt(Some(t), decimals);
    }
    let unit = 10f64.powi(decimals as i32);
    let ticks = (t.abs() * unit).round() / unit;
    let sign = if t < 0.0 && ticks > 0.0 { "-" } else { "" };
    let (m, s) = ((ticks / 60.0).floor(), ticks % 60.0);
    let width = if decimals > 0 { decimals + 3 } else { 2 };
    let (h, mm) = ((m / 60.0).floor(), m % 60.0);
    if h > 0.0 {
        format!("{sign}{h}:{mm:02}:{s:0width$.decimals$}")
    } else {
        format!("{sign}{m}:{s:0width$.decimals$}")
    }
}

/// Step for a time axis: decimal below ten seconds, then fractions of minutes and hours.
pub fn time_step(min_step: f64) -> f64 {
    if min_step <= 10.0 {
        return math::nice_step(min_step);
    }
    [
        15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 900.0, 1800.0, 3600.0, 7200.0, 14400.0,
    ]
    .into_iter()
    .find(|s| *s >= min_step)
    .unwrap_or_else(|| math::nice_step(min_step / 3600.0) * 3600.0)
}

/// Labels and grid for the time axis. `origin` is subtracted from the labels.
pub fn time_axis(c: &Canvas, a: Area, t0: f64, t1: f64, origin: f64, suffix: &str) {
    let k = a.w as f64 / (t1 - t0);
    let step = time_step(76.0 / k);
    let decimals = math::step_decimals(step);
    let minutes = (t0 - origin).abs().max((t1 - origin).abs()) >= 120.0;
    for t in math::ticks(t0 - origin, t1 - origin, step) {
        let x = a.x + ((t + origin - t0) * k) as f32;
        c.fill(x.round(), a.y, 1.0, a.h, alpha(c.pal.line, 0.7));
        let label = fmt_time(t, decimals, minutes) + if minutes { "" } else { suffix };
        let w = c.measure(tick_font(), &label).0;
        let tx = x.clamp(
            a.x + w / 2.0 - LEFT / 2.0,
            (a.x + a.w - w / 2.0).max(a.x + w / 2.0),
        );
        c.text(
            tick_font(),
            &label,
            tx,
            a.y + a.h + 4.0,
            0.5,
            0.0,
            c.pal.dim,
        );
    }
    c.frame(a.x, a.y, a.w, a.h, 1.0, c.pal.line);
}

/// Strokes the runs of one series, which are relative to the top left of `a`.
pub fn series(c: &Canvas, a: Area, runs: &Runs, style: SeriesStyle, width: f32) {
    let b = gsk::PathBuilder::new();
    let mut any = false;
    for run in runs {
        let Some((first, rest)) = run.split_first() else {
            continue;
        };
        b.move_to(first.0, first.1);
        if rest.is_empty() {
            // A lone sample between gaps still shows as a dot.
            b.line_to(first.0 + 1.0, first.1);
        }
        for p in rest {
            b.line_to(p.0, p.1);
        }
        any = true;
    }
    if !any {
        return;
    }
    let stroke = gsk::Stroke::builder(width)
        .line_join(gsk::LineJoin::Bevel)
        .dash(style.dash)
        .build();
    c.s.push_clip(&rect(a.x, a.y, a.w, a.h));
    c.s.save();
    c.s.translate(&crate::draw::pt(a.x, a.y));
    c.s.append_stroke(&b.to_path(), &stroke, &style.color);
    c.s.restore();
    c.s.pop();
}

/// Fills outlines from [`crate::plotdata::LogSeries::outlines`].
pub fn dense_series(c: &Canvas, a: Area, outlines: &Runs, color: RGBA) {
    c.s.push_clip(&rect(a.x, a.y, a.w, a.h));
    c.s.save();
    c.s.translate(&crate::draw::pt(a.x, a.y));
    for o in outlines {
        c.polygon(o, color);
    }
    c.s.restore();
    c.s.pop();
}

pub struct ReadoutRow {
    pub style: SeriesStyle,
    pub name: String,
    pub value: String,
}

/// Crosshair line and a box listing the values under it, kept clear of the pointer.
pub fn readout(c: &Canvas, a: Area, x: f32, title: &str, rows: &[ReadoutRow]) {
    c.fill(x.round(), a.y, 1.0, a.h, c.pal.text);
    let font = Font::mono(12.0);
    let row_h = 16.0;
    let fit = (((a.h - 12.0) / row_h) as usize).saturating_sub(1).max(1);
    let shown = if rows.len() > fit {
        fit - 1
    } else {
        rows.len()
    };
    let mut lines: Vec<(Option<SeriesStyle>, &str, &str)> = vec![(None, title, "")];
    lines.extend(
        rows[..shown]
            .iter()
            .map(|r| (Some(r.style), r.name.as_str(), r.value.as_str())),
    );
    let more = format!("+{} more", rows.len() - shown);
    if shown < rows.len() {
        lines.push((None, &more, ""));
    }
    let key = 20.0;
    let name_w = lines
        .iter()
        .map(|l| c.measure(font, l.1).0)
        .fold(0.0, f32::max)
        .min(a.w * 0.3);
    let value_w = lines
        .iter()
        .map(|l| c.measure(font, l.2).0)
        .fold(0.0, f32::max);
    let w = key + name_w + 10.0 + value_w + 8.0;
    let h = lines.len() as f32 * row_h + 8.0;
    let left = if x + 12.0 + w <= a.x + a.w {
        x + 12.0
    } else {
        (x - 12.0 - w).max(a.x)
    };
    let top = a.y + 4.0;
    c.panel(left, top, w, h, alpha(c.pal.raised, 0.96), c.pal.line);
    for (i, (style, name, value)) in lines.iter().enumerate() {
        let y = top + 4.0 + (i as f32 + 0.5) * row_h;
        if let Some(s) = style {
            swatch(c, left + 4.0, y, 12.0, *s);
        }
        let ink = if style.is_some() {
            c.pal.text
        } else {
            c.pal.dim
        };
        let nx = if style.is_some() {
            left + key
        } else {
            left + 6.0
        };
        c.text_fit(
            font,
            name,
            nx,
            y,
            0.0,
            0.5,
            if style.is_some() { name_w } else { w - 12.0 },
            ink,
        );
        c.text(font, value, left + w - 6.0, y, 1.0, 0.5, c.pal.text);
    }
}

/// A short sample of a series' line, vertically centred on `y`.
pub fn swatch(c: &Canvas, x: f32, y: f32, w: f32, style: SeriesStyle) {
    if style.dash.is_empty() {
        c.fill(x, y - 1.5, w, 3.0, style.color);
        return;
    }
    let (on, off) = (style.dash[0].min(5.0), style.dash[1].min(3.0));
    let mut at = 0.0;
    while at < w {
        c.fill(x + at, y - 1.5, on.min(w - at), 3.0, style.color);
        at += on + off;
    }
}

/// Notes such as "PAUSED" in the corner of a plot.
pub fn badge(c: &Canvas, x: f32, y: f32, text: &str, fill: RGBA) {
    let font = Font::mono(11.0);
    let (w, h) = c.measure(font, text);
    c.fill(x - w - 10.0, y, w + 10.0, h + 4.0, fill);
    c.text(font, text, x - 5.0, y + 2.0, 1.0, 0.0, c.pal.on_fill);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(fmt_time(5.25, 1, false), "5.2");
        assert_eq!(fmt_time(65.0, 0, true), "1:05");
        assert_eq!(fmt_time(59.96, 1, true), "1:00.0");
        assert_eq!(fmt_time(3725.5, 1, true), "1:02:05.5");
        assert_eq!(fmt_time(-65.0, 0, true), "-1:05");
        assert_eq!(time_step(0.3), 0.5);
        assert_eq!(time_step(12.0), 15.0);
        assert_eq!(time_step(20_000.0), 36_000.0);
    }

    #[test]
    fn area_maps_values_and_stays_finite() {
        let a = Area {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
        };
        assert_eq!(a.y_of(0.0, (0.0, 10.0)), 100.0);
        assert_eq!(a.y_of(10.0, (0.0, 10.0)), 0.0);
        assert_eq!(a.y_of(1e300, (0.0, 10.0)), -20_000.0);
    }
}
