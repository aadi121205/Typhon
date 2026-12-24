//! Terrain and planned altitude along the mission.
use gtk::cairo;
use gtk::gdk::RGBA;
use gtk::prelude::*;
use gtk4 as gtk;
use std::cell::RefCell;
use std::rc::Rc;
use typhon_plan::terrain::ProfileSample;
use typhon_widgets::Palette;

#[derive(Default)]
struct State {
    samples: Vec<ProfileSample>,
    marks: Vec<(f64, usize)>,
    selected: Option<usize>,
    min_clearance: f64,
    note: String,
    hover: Option<f64>,
}

#[derive(Clone)]
pub struct Profile {
    pub area: gtk::DrawingArea,
    state: Rc<RefCell<State>>,
}

const LEFT: f64 = 48.0;
const RIGHT: f64 = 14.0;
const TOP: f64 = 22.0;
const BOTTOM: f64 = 20.0;

/// One value per pixel column: lowest and highest of the samples that fall there.
struct Column {
    x: f64,
    terrain: Option<f64>,
    altitude: Option<(f64, f64)>,
    clearance: Option<f64>,
}

fn columns(s: &[ProfileSample], width: f64) -> Vec<Column> {
    let total = s.last().map_or(0.0, |l| l.distance_m).max(1.0);
    let mut out: Vec<Column> = Vec::with_capacity(width as usize + 2);
    for p in s {
        let x = (p.distance_m / total * width).floor();
        if out.last().is_none_or(|c| c.x != x) {
            out.push(Column { x, terrain: None, altitude: None, clearance: None });
        }
        let Some(c) = out.last_mut() else { continue };
        if let Some(t) = p.terrain_amsl {
            c.terrain = Some(c.terrain.map_or(t, |o| o.max(t)));
        }
        if let Some(a) = p.altitude_amsl {
            c.altitude = Some(c.altitude.map_or((a, a), |(l, h)| (l.min(a), h.max(a))));
        }
        if let Some(v) = p.clearance_m {
            c.clearance = Some(c.clearance.map_or(v, |o| o.min(v)));
        }
    }
    out
}

/// A round step that divides `span` into at most `n` parts.
fn step(span: f64, n: f64) -> f64 {
    let raw = (span / n.max(1.0)).max(1e-3);
    let p = 10f64.powf(raw.log10().floor());
    [1.0, 2.0, 5.0, 10.0].into_iter().map(|k| k * p).find(|s| *s >= raw).unwrap_or(10.0 * p)
}

impl Profile {
    /// `pick` reports the mission item that a click is nearest to.
    pub fn new(pick: impl Fn(usize) + 'static) -> Self {
        let area = gtk::DrawingArea::builder().hexpand(true).content_height(120).css_classes(["plan-profile"]).build();
        area.update_property(&[gtk::accessible::Property::Label("Elevation profile")]);
        let state: Rc<RefCell<State>> = Rc::default();
        let s = state.clone();
        area.set_draw_func(move |w, c, width, height| {
            if let Err(e) = draw(w, c, f64::from(width), f64::from(height), &s.borrow()) {
                eprintln!("typhon: elevation profile: {e}");
            }
        });
        let motion = gtk::EventControllerMotion::new();
        let hover = {
            let (s, a) = (state.clone(), area.clone());
            move |x: Option<f64>| {
                s.borrow_mut().hover = x;
                a.queue_draw();
            }
        };
        let h = hover.clone();
        motion.connect_motion(move |_, x, _| h(Some(x)));
        motion.connect_leave(move |_| hover(None));
        area.add_controller(motion);
        let click = gtk::GestureClick::new();
        let (s, a) = (state.clone(), area.clone());
        click.connect_released(move |_, _, x, _| {
            let s2 = s.borrow();
            let total = s2.samples.last().map_or(0.0, |l| l.distance_m);
            let d = (x - LEFT) / (f64::from(a.width()) - LEFT - RIGHT).max(1.0) * total;
            let near = s2.marks.iter().min_by(|a, b| (a.0 - d).abs().total_cmp(&(b.0 - d).abs())).map(|m| m.1);
            drop(s2);
            if let Some(i) = near {
                pick(i);
            }
        });
        area.add_controller(click);
        let a = area.downgrade();
        libadwaita::StyleManager::default().connect_dark_notify(move |_| if let Some(a) = a.upgrade() { a.queue_draw() });
        Self { area, state }
    }
    pub fn set(&self, samples: Vec<ProfileSample>, marks: Vec<(f64, usize)>, min_clearance: f64, note: String) {
        let mut s = self.state.borrow_mut();
        (s.samples, s.marks, s.min_clearance, s.note) = (samples, marks, min_clearance, note);
        self.area.queue_draw();
    }
    pub fn set_selected(&self, item: Option<usize>) {
        let mut s = self.state.borrow_mut();
        if s.selected != item {
            s.selected = item;
            self.area.queue_draw();
        }
    }
}

fn color(c: &cairo::Context, v: RGBA, a: f64) {
    c.set_source_rgba(v.red().into(), v.green().into(), v.blue().into(), a);
}

fn draw(w: &gtk::DrawingArea, c: &cairo::Context, width: f64, height: f64, s: &State) -> Result<(), cairo::Error> {
    let p = Palette::current();
    color(c, p.panel, 1.0);
    c.paint()?;
    let text = |t: &str, x: f64, y: f64, ax: f64, col: RGBA, back: bool| -> Result<(), cairo::Error> {
        let l = w.create_pango_layout(Some(t));
        l.set_font_description(Some(&gtk::pango::FontDescription::from_string("Adwaita Sans, Cantarell, Sans 8.5")));
        let (tw, th) = l.pixel_size();
        let (x, y) = ((x - ax * f64::from(tw)).clamp(2.0, (width - f64::from(tw) - 2.0).max(2.0)), y - f64::from(th) / 2.0);
        if back {
            color(c, p.panel, 0.88);
            c.rectangle(x - 3.0, y, f64::from(tw) + 6.0, f64::from(th));
            c.fill()?;
        }
        color(c, col, 1.0);
        c.move_to(x, y);
        pangocairo_show(c, &l);
        Ok(())
    };
    let (pw, ph) = (width - LEFT - RIGHT, height - TOP - BOTTOM);
    let total = s.samples.last().map_or(0.0, |l| l.distance_m);
    if total < 1.0 || pw < 40.0 || ph < 20.0 {
        return text("The elevation profile appears when the mission has two or more places", width / 2.0, height / 2.0, 0.5, p.dim, false);
    }
    let cols = columns(&s.samples, pw);
    let values = cols.iter().flat_map(|c| [c.terrain, c.altitude.map(|a| a.0), c.altitude.map(|a| a.1)]).flatten();
    let (lo, hi) = values.fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), v| (l.min(v), h.max(v)));
    if !lo.is_finite() {
        return text(if s.note.is_empty() { "Altitudes are unknown: set the home position" } else { &s.note }, width / 2.0, height / 2.0, 0.5, p.dim, false);
    }
    let room = ((hi - lo) * 0.08).max(3.0);
    let (lo, hi) = (lo - room, hi + room);
    let y = |v: f64| TOP + ph - (v - lo) / (hi - lo) * ph;
    let x = |d: f64| LEFT + d / total * pw;

    c.set_line_width(1.0);
    let dy = step(hi - lo, ph / 26.0);
    let mut v = (lo / dy).ceil() * dy;
    while v < hi {
        color(c, p.line, 0.7);
        c.move_to(LEFT, y(v).round() + 0.5);
        c.line_to(LEFT + pw, y(v).round() + 0.5);
        c.stroke()?;
        text(&format!("{v:.0}"), LEFT - 6.0, y(v), 1.0, p.dim, false)?;
        v += dy;
    }
    let dx = step(total, pw / 90.0);
    let mut d = 0.0;
    while d <= total {
        text(&crate::pattern::meters(d), x(d), height - BOTTOM / 2.0, if d == 0.0 { 0.0 } else { 0.5 }, p.dim, false)?;
        d += dx;
    }

    // Ground
    let ground: Vec<(f64, f64)> = cols.iter().filter_map(|c| Some((LEFT + c.x, y(c.terrain?)))).collect();
    if let (Some(a), Some(b)) = (ground.first(), ground.last()) {
        c.move_to(a.0, TOP + ph);
        ground.iter().for_each(|g| c.line_to(g.0, g.1));
        c.line_to(b.0, TOP + ph);
        c.close_path();
        color(c, p.ground, if p.dark { 1.0 } else { 0.65 });
        c.fill_preserve()?;
        color(c, p.dim, 0.9);
        c.stroke()?;
    }
    // Path, coloured by clearance
    let bad = |c: &Column| c.clearance.is_some_and(|v| v < 0.0);
    let low = |c: &Column| c.clearance.is_some_and(|v| v < s.min_clearance);
    let pts: Vec<(f64, f64, usize)> = cols.iter().filter_map(|k| {
        let (l, h) = k.altitude?;
        Some((LEFT + k.x, y((l + h) / 2.0), if bad(k) { 2 } else if low(k) { 1 } else { 0 }))
    }).collect();
    let line = if p.dark { p.path } else { p.accent };
    for w in pts.windows(2) {
        let level = w[0].2.max(w[1].2);
        color(c, [line, p.warn, p.danger][level], 1.0);
        c.set_line_width(if level > 0 { 3.0 } else { 2.0 });
        c.move_to(w[0].0, w[0].1);
        c.line_to(w[1].0, w[1].1);
        c.stroke()?;
    }
    // Climbs on the spot
    c.set_line_width(2.0);
    color(c, line, 1.0);
    for k in &cols {
        if let Some((l, h)) = k.altitude.filter(|(l, h)| h - l > 0.5) {
            c.move_to(LEFT + k.x, y(l));
            c.line_to(LEFT + k.x, y(h));
            c.stroke()?;
        }
    }
    // Item numbers, as many as fit
    let mut free = f64::NEG_INFINITY;
    let selected = s.marks.iter().find(|m| Some(m.1) == s.selected);
    for (d, i) in &s.marks {
        let px = x(*d);
        color(c, p.dim, 0.35);
        c.set_line_width(1.0);
        if s.marks.len() < 200 {
            c.move_to(px.round() + 0.5, TOP);
            c.line_to(px.round() + 0.5, TOP + ph);
            c.stroke()?;
        }
        let near_selected = selected.is_some_and(|s| (x(s.0) - px).abs() < 24.0);
        if px >= free && !near_selected {
            text(&i.to_string(), px, TOP / 2.0, 0.5, p.dim, false)?;
            free = px + 24.0;
        }
    }
    if let Some((d, i)) = selected {
        color(c, p.accent, 1.0);
        c.set_line_width(2.0);
        c.move_to(x(*d), TOP - 2.0);
        c.line_to(x(*d), TOP + ph);
        c.stroke()?;
        text(&i.to_string(), x(*d), TOP / 2.0, 0.5, p.accent, true)?;
    }
    if !s.note.is_empty() {
        text(&s.note, LEFT + pw, TOP + 9.0, 1.0, p.warn, true)?;
    }
    if let Some(h) = s.hover.filter(|h| (LEFT..=LEFT + pw).contains(h)) {
        let d = (h - LEFT) / pw * total;
        let i = s.samples.partition_point(|q| q.distance_m < d).min(s.samples.len() - 1);
        let q = &s.samples[i];
        color(c, p.text, 0.8);
        c.set_line_width(1.0);
        c.move_to(h.round() + 0.5, TOP);
        c.line_to(h.round() + 0.5, TOP + ph);
        c.stroke()?;
        let n = |v: Option<f64>| v.map_or("–".into(), |v| format!("{v:.0} m"));
        let t = format!("{} · altitude {} · ground {} · clearance {}", crate::pattern::meters(d), n(q.altitude_amsl), n(q.terrain_amsl), n(q.clearance_m));
        text(&t, h, TOP + ph - 9.0, if h > width / 2.0 { 1.02 } else { -0.02 }, p.text, true)?;
    }
    Ok(())
}

fn pangocairo_show(c: &cairo::Context, l: &gtk::pango::Layout) {
    pangocairo::functions::show_layout(c, l);
}

#[cfg(test)]
mod tests {
    use super::*;
    use typhon_plan::LatLon;

    #[test]
    fn columns_keep_the_worst() {
        let s = |d: f64, t: f64, a: f64| ProfileSample {
            distance_m: d, position: LatLon::new(0.0, 0.0), from_item: 0, item: 1, leg_fraction: 0.0, terrain_amsl: Some(t), altitude_amsl: Some(a), clearance_m: Some(a - t),
        };
        let c = columns(&[s(0.0, 10.0, 50.0), s(0.1, 45.0, 50.0), s(100.0, 10.0, 60.0)], 100.0);
        assert_eq!((c.len(), c[0].terrain, c[0].clearance, c[1].x), (2, Some(45.0), Some(5.0), 100.0));
        assert!(columns(&[], 100.0).is_empty());
        assert_eq!((step(100.0, 5.0), step(7.0, 3.0)), (20.0, 5.0));
    }
}
