//! Survey, corridor, orbit and structure patterns: settings, and what they generate. No GTK.
use crate::model::{new_item, Defaults};
use serde::{Deserialize, Serialize};
use typhon_plan::commands::{AltitudeFrame, DO_CHANGE_SPEED, NAV_RETURN_TO_LAUNCH, NAV_TAKEOFF};
use typhon_plan::survey::{Camera, LineExtent, Orbit, Orientation, Start, Structure, StructureScan, Survey, SurveyPlan, Trigger, CAMERAS};
use typhon_plan::{renumber, LatLon, MissionItem};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pattern {
    Area,
    Corridor,
    Orbit,
    Tower,
    Building,
}
impl Pattern {
    pub const ALL: [(Pattern, &'static str); 5] = [
        (Pattern::Area, "Area survey"), (Pattern::Corridor, "Corridor along a path"), (Pattern::Orbit, "Orbit or helix"),
        (Pattern::Tower, "Structure: tower"), (Pattern::Building, "Structure: building"),
    ];
    /// What the user has to draw.
    pub fn hint(self) -> &'static str {
        match self {
            Pattern::Area => "Click the corners of the area on the map",
            Pattern::Corridor => "Click along the centre line on the map",
            Pattern::Orbit => "Click the centre on the map",
            Pattern::Tower => "Click the tower on the map",
            Pattern::Building => "Click the corners of the building on the map",
        }
    }
    pub fn is_centre(self) -> bool {
        matches!(self, Pattern::Orbit | Pattern::Tower)
    }
    /// The points form a closed outline.
    pub fn is_ring(self) -> bool {
        matches!(self, Pattern::Area | Pattern::Building)
    }
    pub fn points_needed(self) -> usize {
        match self {
            Pattern::Area | Pattern::Building => 3,
            Pattern::Corridor => 2,
            Pattern::Orbit | Pattern::Tower => 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CameraChoice {
    Named(String),
    Custom,
    /// Spacing is typed in and no pictures are triggered.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Corner {
    NearestHome,
    SouthWest,
    SouthEast,
    NorthWest,
    NorthEast,
}
impl Corner {
    pub const ALL: [(Corner, &'static str); 5] = [
        (Corner::NearestHome, "Nearest to home"), (Corner::SouthWest, "South-west"), (Corner::SouthEast, "South-east"),
        (Corner::NorthWest, "North-west"), (Corner::NorthEast, "North-east"),
    ];
}

/// Lengths in metres, angles in degrees, overlaps in percent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub pattern: Pattern,
    pub camera: CameraChoice,
    pub custom: Camera,
    pub portrait: bool,
    pub altitude: f64,
    pub frame: AltitudeFrame,
    /// Altitude follows from the ground resolution.
    pub use_gsd: bool,
    pub gsd_cm: f64,
    pub front_overlap: f64,
    pub side_overlap: f64,
    pub spacing: f64,
    pub auto_angle: bool,
    pub angle: f64,
    pub lead_in: f64,
    pub overshoot: f64,
    pub margin: f64,
    pub crosshatch: bool,
    pub start: Corner,
    pub full_coverage: bool,
    pub lane_skip: u32,
    pub continuous: bool,
    pub speed: f64,
    pub set_speed: bool,
    pub corridor_width: f64,
    pub radius: f64,
    pub end_altitude: f64,
    pub turns: f64,
    pub points: u32,
    pub clockwise: bool,
    pub spline: bool,
    pub look_at_centre: bool,
    pub look_altitude: f64,
    pub structure_radius: f64,
    pub distance: f64,
    pub bottom: f64,
    pub top: f64,
    pub from_top: bool,
    /// Adds a takeoff and a return when the mission is empty.
    pub complete: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            pattern: Pattern::Area,
            camera: CameraChoice::Named("DJI Phantom 4 Pro".into()),
            custom: Camera { sensor_width_mm: 13.2, sensor_height_mm: 8.8, focal_length_mm: 8.8, image_width_px: 5472, image_height_px: 3648 },
            portrait: false, altitude: 60.0, frame: AltitudeFrame::Relative, use_gsd: false, gsd_cm: 2.0,
            front_overlap: 75.0, side_overlap: 65.0, spacing: 30.0, auto_angle: true, angle: 0.0, lead_in: 0.0, overshoot: 10.0,
            margin: 0.0, crosshatch: false, start: Corner::NearestHome, full_coverage: false, lane_skip: 0, continuous: false,
            speed: 8.0, set_speed: true, corridor_width: 60.0, radius: 40.0, end_altitude: 60.0, turns: 1.0, points: 16,
            clockwise: true, spline: false, look_at_centre: true, look_altitude: 0.0, structure_radius: 5.0, distance: 12.0,
            bottom: 5.0, top: 35.0, from_top: false, complete: true,
        }
    }
}

impl Settings {
    pub fn camera(&self) -> Option<Camera> {
        match &self.camera {
            CameraChoice::Named(n) => CAMERAS.iter().find(|c| c.0 == n).map(|c| c.1),
            CameraChoice::Custom => Some(self.custom),
            CameraChoice::None => None,
        }
    }
    /// The altitude in use, whether typed or computed.
    pub fn altitude(&self) -> f64 {
        match self.camera().filter(|_| self.use_gsd && matches!(self.pattern, Pattern::Area | Pattern::Corridor)) {
            Some(c) => c.height_for_gsd(self.gsd_cm),
            None => self.altitude,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Generated {
    /// Numbered from 0, without home.
    pub items: Vec<MissionItem>,
    /// For drawing.
    pub lines: Vec<Vec<LatLon>>,
    /// Name and value, for display.
    pub stats: Vec<(&'static str, String)>,
    pub warnings: Vec<String>,
}

pub fn meters(m: f64) -> String {
    if m.abs() >= 9_999.5 { format!("{:.1} km", m / 1000.0) } else if m.abs() >= 1000.0 { format!("{:.2} km", m / 1000.0) } else { format!("{m:.0} m") }
}
pub fn minutes(s: f64) -> String {
    let s = s.round().max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}
fn area(m2: f64) -> String {
    if m2 >= 1e6 { format!("{:.2} km²", m2 / 1e6) } else if m2 >= 1e4 { format!("{:.2} ha", m2 / 1e4) } else { format!("{m2:.0} m²") }
}

fn length(items: &[MissionItem]) -> f64 {
    let p: Vec<LatLon> = items.iter().filter(|i| typhon_plan::commands::is_nav(i.command)).filter_map(|i| i.location()).collect();
    p.windows(2).map(|w| w[0].distance_to(w[1])).sum()
}

/// Seconds that a turn between two lines costs.
const TURN_S: f64 = 4.0;

/// Can take a while for areas with thousands of corners: run it off the main thread.
pub fn generate(s: &Settings, points: &[LatLon], home: Option<LatLon>) -> Result<Generated, String> {
    if points.len() < s.pattern.points_needed() {
        return Err(s.pattern.hint().into());
    }
    if s.speed.is_nan() || s.speed <= 0.0 {
        return Err("The speed must be above 0".into());
    }
    let mut out = match s.pattern {
        Pattern::Area | Pattern::Corridor => grid(s, points, home)?,
        Pattern::Orbit => orbit(s, points[0])?,
        Pattern::Tower => structure(s, Structure::Tower { center: points[0], radius_m: s.structure_radius })?,
        Pattern::Building => structure(s, Structure::Building(points.to_vec()))?,
    };
    if s.set_speed {
        out.items.insert(0, MissionItem::command(DO_CHANGE_SPEED, [1.0, s.speed as f32, 0.0, 0.0]));
    }
    renumber(&mut out.items, 0);
    out.stats.push(("Mission items", out.items.len().to_string()));
    if out.items.len() > 700 {
        out.warnings.push(format!("{} items: many flight controllers store about 700", out.items.len()));
    }
    Ok(out)
}

fn grid(s: &Settings, points: &[LatLon], home: Option<LatLon>) -> Result<Generated, String> {
    let e = |e: typhon_plan::survey::SurveyError| {
        let mut t = e.to_string();
        t[..1].make_ascii_uppercase();
        t
    };
    let altitude = s.altitude();
    let camera = s.camera();
    let mut survey = match &camera {
        Some(c) => {
            let side = if s.portrait { Orientation::Portrait } else { Orientation::Landscape };
            Survey::from_camera(c, side, altitude, s.front_overlap / 100.0, s.side_overlap / 100.0).map_err(e)?
        }
        None => Survey { altitude_m: altitude, line_spacing_m: s.spacing, trigger: Trigger::None, ..Default::default() },
    };
    survey.frame = s.frame;
    (survey.angle_deg, survey.lead_in_m, survey.overshoot_m, survey.margin_m) = (s.angle, s.lead_in, s.overshoot, s.margin);
    (survey.crosshatch, survey.lane_skip) = (s.crosshatch, s.lane_skip);
    survey.extent = if s.full_coverage { LineExtent::FullCoverage } else { LineExtent::Inside };
    if s.continuous && camera.is_some() {
        survey.trigger = Trigger::Continuous;
    }
    survey.start = match s.start {
        Corner::NearestHome => home.map_or(Start::SouthWest, Start::Nearest),
        Corner::SouthWest => Start::SouthWest,
        Corner::SouthEast => Start::SouthEast,
        Corner::NorthWest => Start::NorthWest,
        Corner::NorthEast => Start::NorthEast,
    };
    let plan: SurveyPlan = if s.pattern == Pattern::Corridor {
        survey.corridor(points, s.corridor_width).map_err(e)?
    } else {
        if s.auto_angle {
            survey.angle_deg = survey.optimal_angle(points).map_err(e)?;
        }
        survey.grid(points).map_err(e)?
    };
    let st = plan.stats(s.speed, TURN_S);
    let mut out = Generated { items: plan.items(), lines: vec![plan.path()], ..Default::default() };
    if let Some(c) = &camera {
        out.stats.push(("Photos", st.photos.to_string()));
        out.stats.push(("Resolution", format!("{:.1} cm/px", c.gsd_cm(altitude))));
        if let Some(t) = st.photo_interval_s {
            out.stats.push(("Photo every", format!("{t:.1} s, {:.1} m", survey.trigger_distance_m)));
            if t < 1.0 {
                out.warnings.push(format!("A photo every {t:.1} s is too fast for many cameras: fly slower or higher"));
            }
        }
    }
    out.stats.extend([
        ("Area", area(st.area_m2)), ("Distance", meters(st.distance_m)), ("Time", minutes(st.time_s)),
        ("Lines", format!("{}, {:.1} m apart", st.lines, survey.line_spacing_m)),
        ("Altitude", format!("{altitude:.1} m")),
    ]);
    if s.pattern == Pattern::Area {
        out.stats.push(("Line direction", format!("{:.0}°", survey.angle_deg.rem_euclid(180.0))));
    }
    Ok(out)
}

fn orbit(s: &Settings, center: LatLon) -> Result<Generated, String> {
    let o = Orbit {
        center, radius_m: s.radius, start_altitude_m: s.altitude, end_altitude_m: s.end_altitude, frame: s.frame, turns: s.turns,
        points_per_turn: s.points, clockwise: s.clockwise, start_bearing_deg: s.angle, spline: s.spline,
        look_at_altitude_m: s.look_at_centre.then_some(s.look_altitude),
    };
    let items = o.items().map_err(|e| e.to_string())?;
    let line = items.iter().filter(|i| typhon_plan::commands::is_nav(i.command)).filter_map(|i| i.location()).collect();
    let d = length(&items);
    let climb = (s.end_altitude - s.altitude).abs();
    let stats = vec![("Distance", meters(d)), ("Time", minutes(d.hypot(climb) / s.speed)), ("Climb per turn", format!("{:.1} m", (s.end_altitude - s.altitude) / s.turns))];
    Ok(Generated { items, lines: vec![line], stats, warnings: vec![] })
}

fn structure(s: &Settings, structure: Structure) -> Result<Generated, String> {
    let e = |e: typhon_plan::survey::SurveyError| e.to_string();
    let mut scan = StructureScan {
        structure, distance_m: s.distance, bottom_m: s.bottom, top_m: s.top, frame: s.frame, layer_spacing_m: s.spacing,
        trigger_distance_m: s.spacing, clockwise: s.clockwise, start_at_top: s.from_top,
    };
    let camera = s.camera();
    if let Some(c) = &camera {
        let side = if s.portrait { Orientation::Portrait } else { Orientation::Landscape };
        scan.set_camera(c, side, s.side_overlap / 100.0, s.front_overlap / 100.0).map_err(e)?;
    }
    let mut items = scan.items().map_err(e)?;
    if camera.is_none() {
        items.retain(|i| i.command != typhon_plan::commands::DO_SET_CAM_TRIGG_DIST);
    }
    let (ring, _) = scan.ring().map_err(e)?;
    let layers = scan.layers().map_err(e)?;
    let d = length(&items);
    let mut out = Generated { items, lines: vec![ring.iter().chain(ring.first()).copied().collect()], ..Default::default() };
    if let Some(c) = &camera {
        out.stats.push(("Photos", format!("about {:.0}", d / scan.trigger_distance_m)));
        out.stats.push(("Resolution", format!("{:.1} cm/px", c.gsd_cm(s.distance))));
    }
    let gap = if layers.len() > 1 { format!(", {:.1} m apart", (layers[1] - layers[0]).abs()) } else { String::new() };
    out.stats.extend([("Distance", meters(d)), ("Time", minutes(d / s.speed)), ("Rings", format!("{}{gap}", layers.len()))]);
    if layers.iter().any(|l| *l < 3.0) {
        out.warnings.push("The lowest ring is less than 3 m high".into());
    }
    Ok(out)
}

/// The generated items as a block for the mission. An empty mission also gets a takeoff and a return.
pub fn block(g: &Generated, s: &Settings, mission_is_empty: bool, flies: bool) -> Vec<MissionItem> {
    let mut items = g.items.clone();
    if s.complete && mission_is_empty {
        let altitude = items.iter().find(|i| typhon_plan::commands::is_nav(i.command)).map_or(s.altitude() as f32, |i| i.z);
        let d = Defaults { altitude, frame: AltitudeFrame::Relative };
        if flies {
            items.insert(0, new_item(NAV_TAKEOFF, None, d));
        }
        items.push(new_item(NAV_RETURN_TO_LAUNCH, None, d));
    }
    renumber(&mut items, 0);
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use typhon_plan::commands::{NAV_SPLINE_WAYPOINT, NAV_WAYPOINT};

    fn square(m: f64) -> Vec<LatLon> {
        let a = LatLon::new(-35.36, 149.16);
        let b = a.destination(90.0, m);
        vec![a, b, b.destination(0.0, m), a.destination(0.0, m)]
    }

    #[test]
    fn every_pattern_generates() {
        for (pattern, name) in Pattern::ALL {
            let s = Settings { pattern, ..Default::default() };
            assert_eq!(generate(&s, &[], None).unwrap_err(), pattern.hint());
            let g = generate(&s, &square(200.0), None).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(g.items.len() > 5 && !g.lines.is_empty() && !g.stats.is_empty(), "{name}");
            assert!(g.items.iter().enumerate().all(|(i, m)| m.seq as usize == i));
            let b = block(&g, &s, true, true);
            assert_eq!((b[0].command, b.last().unwrap().command), (NAV_TAKEOFF, NAV_RETURN_TO_LAUNCH));
            assert_eq!(block(&g, &s, false, true).len(), g.items.len());
            let text = serde_json::to_string(&s).unwrap();
            assert_eq!(serde_json::from_str::<Settings>(&text).unwrap(), s);
        }
    }

    #[test]
    fn target_resolution_sets_the_altitude() {
        let s = Settings { use_gsd: true, gsd_cm: 2.0, ..Default::default() };
        let g = generate(&s, &square(300.0), None).unwrap();
        let wp = g.items.iter().find(|i| i.command == NAV_WAYPOINT).unwrap();
        assert!((s.camera().unwrap().gsd_cm(wp.z as f64) - 2.0).abs() < 0.01);
    }

    #[test]
    fn no_camera_means_no_trigger() {
        let s = Settings { camera: CameraChoice::None, spacing: 50.0, set_speed: false, overshoot: 0.0, ..Default::default() };
        let g = generate(&s, &square(200.0), None).unwrap();
        assert!(g.items.iter().all(|i| i.command == NAV_WAYPOINT));
        let s = Settings { pattern: Pattern::Orbit, spline: true, look_at_centre: false, set_speed: false, ..Default::default() };
        assert!(generate(&s, &square(200.0), None).unwrap().items.iter().all(|i| i.command == NAV_SPLINE_WAYPOINT));
    }

    #[test]
    fn bad_values_are_reported() {
        for s in [Settings { front_overlap: 100.0, ..Default::default() }, Settings { altitude: 0.0, ..Default::default() }, Settings { speed: 0.0, ..Default::default() }] {
            assert!(generate(&s, &square(200.0), None).is_err());
        }
    }
}
