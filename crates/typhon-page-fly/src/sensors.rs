//! Obstacle radar and ESC telemetry. Both show only when the vehicle sends the data.
use gtk::prelude::*;
use gtk4 as gtk;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};
use typhon_core::state::Esc;
use typhon_core::{VehicleId, VehicleState};
use typhon_ui::{ui, Ctx};
use typhon_widgets::{Radar, RadarData, RadarPoint};

/// Older readings are not shown.
const FRESH: Duration = Duration::from_secs(3);
/// DISTANCE_SENSOR and the first ESC telemetry group, with the rate asked for in Hz.
const WANTED: [(u32, f32); 2] = [(132, 4.0), (11030, 2.0)];
/// MAV_SENSOR_ROTATION_PITCH_90.
const UP: u8 = 24;

pub fn radar_data(s: &VehicleState, now: Instant) -> Option<RadarData> {
    let fresh = |t: Instant| now.saturating_duration_since(t) <= FRESH;
    let mut points = vec![];
    let (mut any, mut max) = (false, 0.0f32);
    for d in s.proximity.sensors.iter().filter(|d| d.orientation < 8 && fresh(d.seen)) {
        any = true; max = max.max(d.max_m);
        // At or beyond its range a sensor sees nothing.
        if d.distance_m < d.max_m { points.push(RadarPoint { bearing_deg: d.orientation as f32 * 45.0, width_deg: 45.0, distance_m: d.distance_m }); }
    }
    if let Some(o) = s.proximity.obstacles.as_ref().filter(|o| fresh(o.seen)) {
        any = true; max = max.max(o.max_m);
        let turn = if o.north_frame { s.yaw.or(s.heading).unwrap_or(0.0) } else { 0.0 };
        points.extend(o.points.iter().map(|(a, d)| RadarPoint { bearing_deg: (a - turn).rem_euclid(360.0), width_deg: o.step_deg, distance_m: *d }));
    }
    if !any { return None; }
    let up_m = s.proximity.sensors.iter().find(|d| d.orientation == UP && fresh(d.seen) && d.distance_m < d.max_m).map(|d| d.distance_m);
    Some(RadarData { range_m: RadarData::fit_range(&points, max), points, up_m })
}

/// What stands out among motors that should work alike. None while they look even, or are not turning.
pub fn imbalance(escs: &[&Esc]) -> Option<String> {
    let odd = |what: &str, get: fn(&Esc) -> Option<f32>, floor: f32, limit: f32| -> Option<String> {
        let v: Vec<(u8, f32)> = escs.iter().filter_map(|e| Some((e.index, get(e)?))).filter(|(_, v)| *v >= floor).collect();
        if v.len() < 3 { return None; }
        let mean = v.iter().map(|x| x.1).sum::<f32>() / v.len() as f32;
        let (i, x) = v.iter().copied().max_by(|a, b| (a.1 - mean).abs().total_cmp(&(b.1 - mean).abs()))?;
        let off = (x - mean) / mean;
        (off.abs() > limit).then(|| format!("ESC {} {what} {:.0}% {} than the average. Check its motor and propeller.", i + 1, off.abs() * 100.0, if off > 0.0 { "more" } else { "less" }))
    };
    if let Some(e) = escs.iter().find(|e| e.temperature_c.is_some_and(|t| t >= 90.0)) { return Some(format!("ESC {} is hot: {:.0} °C.", e.index + 1, e.temperature_c.unwrap_or(0.0))); }
    // Turning and twisting make motors differ for a moment; only large differences are worth a remark.
    odd("draws", |e| e.current, 2.0, 0.4).or_else(|| odd("turns", |e| e.rpm, 800.0, 0.25))
}

pub struct Sensors {
    ctx: Rc<Ctx>,
    pub radar: Radar,
    /// The ESC table, at the top of the Servos tab.
    pub escs: gtk::Box,
    grid: gtk::Grid, hint: gtk::Label, rows: RefCell<Vec<(u8, [gtk::Label; 4])>>,
    asked: RefCell<Vec<(VehicleId, Instant)>>, at: Cell<Option<Instant>>,
}

impl Sensors {
    pub fn new(ctx: &Rc<Ctx>) -> Rc<Self> {
        let radar = Radar::new(); radar.widget().set_visible(false); radar.widget().set_widget_name("fly-radar"); radar.widget().set_halign(gtk::Align::Start); radar.widget().set_valign(gtk::Align::End); radar.widget().set_can_target(false);
        let escs = ui::vbox(4); escs.set_visible(false); escs.set_widget_name("fly-escs"); escs.append(&ui::label("Speed controllers", &["heading"]));
        let grid = gtk::Grid::builder().column_spacing(10).row_spacing(2).column_homogeneous(false).build(); escs.append(&grid);
        let hint = ui::wrapped("", &["warn", "caption"]); hint.set_widget_name("fly-esc-hint"); hint.set_max_width_chars(34); escs.append(&hint);
        Rc::new(Self { ctx: ctx.clone(), radar, escs, grid, hint, rows: Default::default(), asked: Default::default(), at: Cell::new(None) })
    }
    /// Ask live vehicles for the messages, now and then: they are not sent otherwise, and a reboot forgets.
    pub fn ask(&self, ids: &[VehicleId]) {
        if crate::replay::is_replay(&self.ctx) { return; }
        let mut asked = self.asked.borrow_mut(); asked.retain(|(i, t)| ids.contains(i) && t.elapsed().as_secs() < 30);
        for id in ids.iter().filter(|i| !asked.iter().any(|a| a.0 == **i)).copied().collect::<Vec<_>>() {
            if self.ctx.hub.snapshot(id).is_none_or(|s| s.link_lost() || s.version.is_none()) { continue; }
            asked.push((id, Instant::now())); let v = self.ctx.hub.vehicle(id);
            std::thread::spawn(move || for (m, hz) in WANTED { let _ = v.message_interval(m, hz); });
        }
    }
    pub fn update(&self, st: Option<&VehicleState>) {
        if self.at.get().is_some_and(|t| t.elapsed().as_millis() < 100) { return; } self.at.set(Some(Instant::now()));
        let now = Instant::now();
        let radar = st.filter(|s| !s.link_lost()).and_then(|s| radar_data(s, now));
        if self.radar.widget().is_visible() != radar.is_some() { self.radar.widget().set_visible(radar.is_some()); }
        if let Some(r) = radar { self.radar.set_data(r); }
        let escs: Vec<&Esc> = st.map(|s| s.escs.iter().filter(|e| now.saturating_duration_since(e.seen) <= FRESH).collect()).unwrap_or_default();
        if self.escs.is_visible() == escs.is_empty() { self.escs.set_visible(!escs.is_empty()); }
        if escs.is_empty() { return; }
        let mut rows = self.rows.borrow_mut();
        if rows.iter().map(|r| r.0).ne(escs.iter().map(|e| e.index)) {
            while let Some(w) = self.grid.first_child() { self.grid.remove(&w); }
            for (i, h) in ["ESC", "rpm", "A", "V", "°C"].iter().enumerate() { let l = ui::label(h, &["dim", "caption"]); l.set_xalign(1.0); l.set_hexpand(i > 0); self.grid.attach(&l, i as i32, 0, 1, 1); }
            *rows = escs.iter().enumerate().map(|(n, e)| {
                let l = ui::label(&format!("{}", e.index + 1), &["heading"]); l.set_xalign(1.0); self.grid.attach(&l, 0, n as i32 + 1, 1, 1);
                (e.index, std::array::from_fn(|c| { let l = ui::label("–", &["numeric"]); l.set_xalign(1.0); l.set_width_chars(if c == 0 { 6 } else { 4 }); self.grid.attach(&l, c as i32 + 1, n as i32 + 1, 1, 1); l }))
            }).collect();
        }
        for ((_, l), e) in rows.iter().zip(&escs) { for (l, t) in l.iter().zip([ui::num(e.rpm, 0), ui::num(e.current, 1), ui::num(e.voltage, 1), ui::num(e.temperature_c, 0)]) { ui::set_text(l, &t); } }
        let h = imbalance(&escs); ui::set_text(&self.hint, h.as_deref().unwrap_or("")); if self.hint.is_visible() != h.is_some() { self.hint.set_visible(h.is_some()); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use typhon_core::state::{DistanceSensor, Obstacles};
    fn esc(index: u8, rpm: f32, current: f32) -> Esc { Esc { index, rpm: Some(rpm), voltage: Some(12.0), current: Some(current), temperature_c: Some(40.0), seen: Instant::now() } }
    #[test]
    fn imbalance_needs_a_clear_outlier_among_turning_motors() {
        let check = |v: &[Esc]| imbalance(&v.iter().collect::<Vec<_>>());
        assert_eq!(check(&[esc(0, 0.0, 0.0), esc(1, 0.0, 0.0), esc(2, 0.0, 0.0), esc(3, 0.0, 0.0)]), None);
        assert_eq!(check(&[esc(0, 5000.0, 8.0), esc(1, 5200.0, 9.0), esc(2, 4900.0, 8.5), esc(3, 5100.0, 8.2)]), None);
        assert!(check(&[esc(0, 5000.0, 8.0), esc(1, 5000.0, 8.0), esc(2, 5000.0, 16.0), esc(3, 5000.0, 8.0)]).unwrap().starts_with("ESC 3 draws 60% more"));
        assert!(check(&[esc(0, 5000.0, 0.0), esc(1, 2500.0, 0.0), esc(2, 5000.0, 0.0), esc(3, 5000.0, 0.0)]).unwrap().starts_with("ESC 2 turns"));
        let mut hot = esc(1, 0.0, 0.0); hot.temperature_c = Some(95.0);
        assert!(check(&[hot]).unwrap().contains("hot"));
    }
    #[test]
    fn radar_only_with_horizontal_data() {
        let mut s = VehicleState::new(VehicleId { sys: 1, comp: 1 }); let now = Instant::now();
        assert!(radar_data(&s, now).is_none());
        let d = |orientation, distance_m| DistanceSensor { id: orientation, orientation, distance_m, min_m: 0.2, max_m: 40.0, seen: now };
        s.proximity.sensors = vec![d(25, 3.0)];
        assert!(radar_data(&s, now).is_none(), "a downward rangefinder alone is not a radar");
        s.proximity.sensors = vec![d(2, 5.0), d(4, 40.0), d(24, 2.0)];
        let r = radar_data(&s, now).unwrap();
        assert_eq!((r.points.len(), r.points[0].bearing_deg, r.up_m, r.range_m), (1, 90.0, Some(2.0), 10.0));
        assert!(radar_data(&s, now + Duration::from_secs(4)).is_none());
        s.proximity.obstacles = Some(Obstacles { points: vec![(10.0, 4.0)], step_deg: 5.0, max_m: 20.0, north_frame: true, seen: now }); s.yaw = Some(30.0);
        assert_eq!(radar_data(&s, now).unwrap().points[1].bearing_deg, 340.0);
    }
}
