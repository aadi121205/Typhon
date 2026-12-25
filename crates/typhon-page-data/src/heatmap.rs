//! Spectrogram as a heat map: time across, frequency up, with throttle or motor speed drawn over it.
use crate::common::clock;
use crate::fftplot::step;
use gtk::{cairo, prelude::*};
use gtk4 as gtk;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use typhon_logs::Spectrogram;
use typhon_widgets::Palette;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Overlay {
    #[default]
    Throttle,
    Rpm,
    Nothing,
}

#[derive(Default)]
pub struct Data {
    pub spectrogram: Option<Rc<Spectrogram>>,
    pub axis: usize,
    /// Highest frequency shown; `None` for all.
    pub max_hz: Option<f64>,
    pub overlay: Overlay,
    pub throttle: Vec<(f64, f64)>,
    pub motor_hz: Vec<(f64, f64)>,
    /// Time shown as zero.
    pub zero: f64,
}

type Key = (i32, i32, usize, u64, usize);

#[derive(Clone)]
pub struct HeatMap {
    pub area: gtk::DrawingArea,
    pub data: Rc<RefCell<Data>>,
    pointer: Rc<Cell<Option<(f64, f64)>>>,
    image: Rc<RefCell<Option<(Key, cairo::ImageSurface)>>>,
}

const L: f64 = 48.0;
const R: f64 = 44.0;
const T: f64 = 22.0;
const B: f64 = 30.0;

/// Dark blue through purple and orange to pale yellow: brightness rises with the value, on either theme.
pub fn colour(v: f64) -> [u8; 3] {
    const STOPS: [[f64; 3]; 6] = [
        [6.0, 6.0, 28.0],
        [56.0, 15.0, 110.0],
        [140.0, 41.0, 129.0],
        [222.0, 73.0, 104.0],
        [254.0, 159.0, 90.0],
        [252.0, 253.0, 191.0],
    ];
    let x = if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    } * 5.0;
    let i = (x as usize).min(4);
    let f = x - i as f64;
    std::array::from_fn(|k| (STOPS[i][k] + (STOPS[i + 1][k] - STOPS[i][k]) * f) as u8)
}

/// Pauses up to this long are filled: batch sampling records in bursts.
const FILL_S: f64 = 12.0;

/// The slice that covers a time, if any.
fn slice_at(times: &[(f64, f64)], t: f64) -> Option<usize> {
    let i = times.partition_point(|s| s.0 <= t).checked_sub(1)?;
    let end = match times.get(i + 1) {
        Some(next) if next.0 - times[i].1 <= FILL_S => next.0,
        _ => times[i].1,
    };
    (t <= end).then_some(i)
}

fn render(
    s: &Spectrogram,
    axis: usize,
    top_hz: f64,
    w: i32,
    h: i32,
) -> Option<cairo::ImageSurface> {
    let mut image = cairo::ImageSurface::create(cairo::Format::Rgb24, w, h).ok()?;
    let stride = image.stride() as usize;
    let (t0, t1) = (s.times.first()?.0, s.times.last()?.1);
    let (low, high) = s.level_range();
    {
        let mut data = image.data().ok()?;
        for x in 0..w as usize {
            let t = t0 + (x as f64 + 0.5) / w as f64 * (t1 - t0);
            let column = slice_at(&s.times, t).map(|i| s.column(axis, i));
            for y in 0..h as usize {
                // The strongest bin under this pixel, so that narrow lines do not vanish.
                let bin = |y: f64| (y / h as f64 * top_hz / s.bin_hz).max(0.0) as usize;
                let from = bin((h as usize - 1 - y) as f64);
                let to = bin((h as usize - y) as f64).max(from + 1);
                let value = column.and_then(|c| {
                    c.get(from..to.min(c.len()))?
                        .iter()
                        .copied()
                        .reduce(f32::max)
                });
                let rgb = match value {
                    Some(v) => colour(((v - low) / (high - low)) as f64),
                    None => [40, 40, 44],
                };
                let at = y * stride + x * 4;
                data[at..at + 4].copy_from_slice(
                    &u32::from_be_bytes([0, rgb[0], rgb[1], rgb[2]]).to_ne_bytes(),
                );
            }
        }
    }
    Some(image)
}

fn set(c: &cairo::Context, k: gtk::gdk::RGBA, a: f64) {
    c.set_source_rgba(k.red() as f64, k.green() as f64, k.blue() as f64, a);
}

impl HeatMap {
    pub fn new() -> Self {
        let area = gtk::DrawingArea::builder()
            .hexpand(true)
            .vexpand(true)
            .content_height(200)
            .content_width(300)
            .build();
        let m = HeatMap {
            area,
            data: Default::default(),
            pointer: Default::default(),
            image: Default::default(),
        };
        let map = m.clone();
        m.area
            .set_draw_func(move |_, c, w, h| map.draw(c, w as f64, h as f64));
        let motion = gtk::EventControllerMotion::new();
        let map = m.clone();
        motion.connect_motion(move |_, x, y| {
            map.pointer.set(Some((x, y)));
            map.area.queue_draw();
        });
        let map = m.clone();
        motion.connect_leave(move |_| {
            map.pointer.set(None);
            map.area.queue_draw();
        });
        m.area.add_controller(motion);
        m
    }

    pub fn update(&self, f: impl FnOnce(&mut Data)) {
        f(&mut self.data.borrow_mut());
        self.area.queue_draw();
    }

    fn draw(&self, c: &cairo::Context, w: f64, h: f64) {
        let p = Palette::current();
        set(c, p.panel, 1.0);
        let _ = c.paint();
        let d = self.data.borrow();
        let Some(s) = d.spectrogram.as_deref() else {
            return;
        };
        let (pw, ph) = ((w - L - R).floor(), (h - T - B).floor());
        let (Some(first), Some(last)) = (s.times.first(), s.times.last()) else {
            return;
        };
        if pw < 20.0 || ph < 20.0 {
            return;
        }
        let (t0, t1) = (first.0, last.1);
        let top = d
            .max_hz
            .unwrap_or(f64::INFINITY)
            .min(s.sample_rate_hz / 2.0);
        let key = (
            pw as i32,
            ph as i32,
            d.axis,
            top.to_bits(),
            Rc::as_ptr(d.spectrogram.as_ref().expect("checked")) as usize,
        );
        let mut image = self.image.borrow_mut();
        if image.as_ref().is_none_or(|i| i.0 != key) {
            *image = render(s, d.axis, top, pw as i32, ph as i32).map(|i| (key, i));
        }
        if let Some((_, i)) = image.as_ref() {
            let _ = c.set_source_surface(i, L, T);
            c.rectangle(L, T, pw, ph);
            let _ = c.fill();
        }
        let x = |t: f64| L + (t - t0) / (t1 - t0).max(1e-9) * pw;
        let y = |hz: f64| T + ph - hz / top * ph;
        c.select_font_face(
            "sans-serif",
            cairo::FontSlant::Normal,
            cairo::FontWeight::Normal,
        );
        c.set_font_size(11.0);
        let text = |t: &str, x: f64, y: f64, right: bool| {
            let e = c.text_extents(t).map(|e| e.x_advance()).unwrap_or(0.0);
            c.move_to(if right { x - e } else { x }, y);
            let _ = c.show_text(t);
        };
        set(c, p.dim, 1.0);
        let st = step(top, ph / 40.0);
        let mut f = 0.0;
        while f <= top {
            text(&format!("{f:.0}"), L - 6.0, y(f) + 4.0, true);
            f += st;
        }
        let st = step(t1 - t0, pw / 90.0);
        let mut t = 0.0;
        while d.zero + t <= t1 {
            if d.zero + t >= t0 {
                text(&clock(t), x(d.zero + t) - 14.0, h - B + 14.0, false);
            }
            t += st;
        }
        text("Hz", 6.0, T - 8.0, false);
        // Overlay, thinned to the width of the plot, with a dark edge so it shows on every colour.
        let (series, scale, label): (&[(f64, f64)], f64, &str) = match d.overlay {
            Overlay::Throttle => (&d.throttle, top, "Throttle (right)"),
            Overlay::Rpm => (&d.motor_hz, 1.0, "Motor rpm / 60 (Hz)"),
            Overlay::Nothing => (&[], 1.0, ""),
        };
        if !series.is_empty() {
            let shown = typhon_logs::decimate_min_max(series, (pw / 3.0) as usize);
            let _ = c.save();
            c.rectangle(L, T, pw, ph);
            c.clip();
            for (width, k) in [(3.0, 0.0), (1.2, 1.0)] {
                c.set_source_rgba(k, k, k, 0.9);
                c.set_line_width(width);
                let mut last = f64::NEG_INFINITY;
                for &(t, v) in &shown {
                    let (px, py) = (x(t), y(v * scale));
                    if t - last > FILL_S {
                        c.move_to(px, py);
                    } else {
                        c.line_to(px, py);
                    }
                    last = t;
                }
                let _ = c.stroke();
            }
            let _ = c.restore();
        }
        set(c, p.text, 1.0);
        if !series.is_empty() {
            text(label, w - R, T - 8.0, true);
        }
        if d.overlay == Overlay::Throttle {
            set(c, p.dim, 1.0);
            for k in 0..=4 {
                let v = k as f64 / 4.0;
                text(
                    &format!("{:.0}%", v * 100.0),
                    w - R + 4.0,
                    y(v * top) + 4.0,
                    false,
                );
            }
        }
        if let Some((px, py)) = self
            .pointer
            .get()
            .filter(|q| q.0 >= L && q.0 <= L + pw && q.1 >= T && q.1 <= T + ph)
        {
            let t = t0 + (px - L) / pw * (t1 - t0);
            let hz = (T + ph - py) / ph * top;
            let level = slice_at(&s.times, t)
                .and_then(|i| s.column(d.axis, i).get((hz / s.bin_hz) as usize).copied());
            let text_ = format!(
                "{}   {hz:.0} Hz   {}",
                clock(t - d.zero),
                level
                    .map(|v| format!("{v:.0} dB"))
                    .unwrap_or_else(|| "no data".into())
            );
            set(c, p.text, 1.0);
            text(&text_, L + 24.0, T - 8.0, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_and_slices() {
        assert_eq!(colour(0.0), [6, 6, 28]);
        assert_eq!(colour(1.0), [252, 253, 191]);
        assert_eq!(colour(f64::NAN), colour(0.0));
        let t = [(0.0, 1.0), (50.0, 51.0)];
        assert_eq!(slice_at(&t, 0.5), Some(0));
        assert_eq!(slice_at(&t, 3.0), None);
        assert_eq!(slice_at(&t, 50.5), Some(1));
        assert_eq!(slice_at(&[(0.0, 1.0), (5.0, 6.0)], 3.0), Some(0));
        assert_eq!(slice_at(&t, -1.0), None);
    }
}
