//! What can be drawn on top of the map, as plain data. No GTK.

use crate::geo::LatLon;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    /// From `0xRRGGBB`.
    pub const fn hex(rgb: u32) -> Self {
        Self {
            r: ((rgb >> 16) & 0xff) as f32 / 255.0,
            g: ((rgb >> 8) & 0xff) as f32 / 255.0,
            b: (rgb & 0xff) as f32 / 255.0,
            a: 1.0,
        }
    }
    pub const fn alpha(self, a: f32) -> Self {
        Self { a, ..self }
    }
}

pub const BG: Color = Color::hex(0x14171a);
pub const PANEL: Color = Color::hex(0x1c2024);
pub const LINE: Color = Color::hex(0x363d44);
pub const TEXT: Color = Color::hex(0xeceff1);
pub const DIM: Color = Color::hex(0xa4adb5);
pub const ACCENT: Color = Color::hex(0x4aa3ff);
pub const OK: Color = Color::hex(0x4cc38a);
pub const WARN: Color = Color::hex(0xf2b33d);
pub const DANGER: Color = Color::hex(0xff6b61);
pub const PATH: Color = Color::hex(0xffd447);
pub const GUIDED: Color = Color::hex(0xd68cff);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum VehicleKind {
    #[default]
    Copter,
    Plane,
    Rover,
    Sub,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Vehicle {
    /// Chosen by the application, for example link and system id combined.
    pub id: u32,
    pub pos: LatLon,
    pub kind: VehicleKind,
    /// `None` draws a symbol without a direction.
    pub heading_deg: Option<f64>,
    pub label: String,
    pub color: Color,
    pub selected: bool,
    /// No recent data; drawn faded.
    pub stale: bool,
    /// North and east ground speed in m/s.
    pub velocity_ne: Option<(f64, f64)>,
}

impl Vehicle {
    pub fn new(id: u32, pos: LatLon, kind: VehicleKind) -> Self {
        Self {
            id,
            pos,
            kind,
            heading_deg: None,
            label: String::new(),
            color: ACCENT,
            selected: false,
            stale: false,
            velocity_ne: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum WaypointKind {
    #[default]
    Nav,
    Takeoff,
    Land,
    /// Circles around the point; `radius_m` is `None` when the vehicle's default applies.
    Loiter {
        radius_m: Option<f64>,
        clockwise: bool,
    },
    /// A region of interest: shown, but not part of the path.
    Roi,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Waypoint {
    pub pos: LatLon,
    /// Usually the mission sequence number.
    pub label: String,
    pub kind: WaypointKind,
    pub selected: bool,
}

impl Waypoint {
    pub fn new(pos: LatLon, label: impl Into<String>) -> Self {
        Self { pos, label: label.into(), kind: WaypointKind::Nav, selected: false }
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Mission {
    pub waypoints: Vec<Waypoint>,
    /// Index into `waypoints` of the one the vehicle is flying to.
    pub current: Option<usize>,
    /// Draw a thin line from home to the first waypoint.
    pub link_home: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FenceShape {
    Polygon(Vec<LatLon>),
    Circle { center: LatLon, radius_m: f64 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fence {
    pub shape: FenceShape,
    /// `true`: stay inside. `false`: stay out.
    pub inclusion: bool,
    pub selected: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RallyPoint {
    pub pos: LatLon,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Survey {
    pub polygon: Vec<LatLon>,
    /// Flight lines of the grid.
    pub lines: Vec<Vec<LatLon>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TrafficThreat {
    #[default]
    None,
    Near,
    Danger,
}

/// An ADS-B target.
#[derive(Clone, Debug, PartialEq)]
pub struct Traffic {
    /// ICAO address.
    pub id: u32,
    pub pos: LatLon,
    pub heading_deg: Option<f64>,
    /// For example callsign and altitude.
    pub label: String,
    pub threat: TrafficThreat,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UserPoint {
    pub id: u64,
    pub pos: LatLon,
    pub label: String,
    pub color: Color,
    pub selected: bool,
}

/// Something on the map that the pointer can hit. Indices refer to the lists that the application set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MapItem {
    Vehicle(u32),
    Home,
    Guided,
    Waypoint(usize),
    /// The path leading to this waypoint (index of the end point).
    MissionLeg(usize),
    FenceVertex {
        fence: usize,
        vertex: usize,
    },
    /// Handle halfway between vertex `after` and the next one.
    FenceMidpoint {
        fence: usize,
        after: usize,
    },
    FenceCenter(usize),
    FenceRadius(usize),
    Rally(usize),
    SurveyVertex(usize),
    SurveyMidpoint(usize),
    MeasurePoint(usize),
    Traffic(u32),
    UserPoint(u64),
}

/// Which layers react to dragging and show their handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Editable {
    pub mission: bool,
    pub fence: bool,
    pub rally: bool,
    pub survey: bool,
    pub home: bool,
    pub guided: bool,
    pub measure: bool,
    pub user_points: bool,
}

/// All overlays except for the trails.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overlays {
    pub vehicles: Vec<Vehicle>,
    pub home: Option<LatLon>,
    pub guided: Option<LatLon>,
    pub mission: Mission,
    pub fences: Vec<Fence>,
    pub rally: Vec<RallyPoint>,
    pub survey: Option<Survey>,
    pub traffic: Vec<Traffic>,
    pub measure: Vec<LatLon>,
    pub points: Vec<UserPoint>,
}

pub fn midpoint(a: LatLon, b: LatLon) -> LatLon {
    let (wa, wb) = (a.to_world(), b.to_world());
    let wb = wb.nearest_to(wa.x);
    crate::geo::World { x: (wa.x + wb.x) / 2.0, y: (wa.y + wb.y) / 2.0 }.to_latlon()
}

impl Overlays {
    /// The position of an item, `None` if it does not exist (any more).
    pub fn position(&self, item: MapItem) -> Option<LatLon> {
        let ring = |r: &[LatLon], after: usize| {
            let next = (after + 1) % r.len().max(1);
            Some(midpoint(*r.get(after)?, *r.get(next)?))
        };
        match item {
            MapItem::Vehicle(id) => self.vehicles.iter().find(|v| v.id == id).map(|v| v.pos),
            MapItem::Home => self.home,
            MapItem::Guided => self.guided,
            MapItem::Waypoint(i) | MapItem::MissionLeg(i) => self.mission.waypoints.get(i).map(|w| w.pos),
            MapItem::FenceVertex { fence, vertex } => match &self.fences.get(fence)?.shape {
                FenceShape::Polygon(p) => p.get(vertex).copied(),
                FenceShape::Circle { .. } => None,
            },
            MapItem::FenceMidpoint { fence, after } => match &self.fences.get(fence)?.shape {
                FenceShape::Polygon(p) => ring(p, after),
                FenceShape::Circle { .. } => None,
            },
            MapItem::FenceCenter(i) => match self.fences.get(i)?.shape {
                FenceShape::Circle { center, .. } => Some(center),
                FenceShape::Polygon(_) => None,
            },
            MapItem::FenceRadius(i) => match self.fences.get(i)?.shape {
                FenceShape::Circle { center, radius_m } => Some(center.offset(90.0, radius_m)),
                FenceShape::Polygon(_) => None,
            },
            MapItem::Rally(i) => self.rally.get(i).map(|r| r.pos),
            MapItem::SurveyVertex(i) => self.survey.as_ref()?.polygon.get(i).copied(),
            MapItem::SurveyMidpoint(i) => ring(&self.survey.as_ref()?.polygon, i),
            MapItem::MeasurePoint(i) => self.measure.get(i).copied(),
            MapItem::Traffic(id) => self.traffic.iter().find(|t| t.id == id).map(|t| t.pos),
            MapItem::UserPoint(id) => self.points.iter().find(|p| p.id == id).map(|p| p.pos),
        }
    }

    pub fn is_draggable(item: MapItem, e: &Editable) -> bool {
        match item {
            MapItem::Home => e.home,
            MapItem::Guided => e.guided,
            MapItem::Waypoint(_) => e.mission,
            MapItem::FenceVertex { .. }
            | MapItem::FenceMidpoint { .. }
            | MapItem::FenceCenter(_)
            | MapItem::FenceRadius(_) => e.fence,
            MapItem::Rally(_) => e.rally,
            MapItem::SurveyVertex(_) | MapItem::SurveyMidpoint(_) => e.survey,
            MapItem::MeasurePoint(_) => e.measure,
            MapItem::UserPoint(_) => e.user_points,
            MapItem::Vehicle(_) | MapItem::MissionLeg(_) | MapItem::Traffic(_) => false,
        }
    }

    fn is_selected(&self, item: MapItem) -> bool {
        match item {
            MapItem::Waypoint(i) => self.mission.waypoints.get(i).is_some_and(|w| w.selected),
            MapItem::Rally(i) => self.rally.get(i).is_some_and(|r| r.selected),
            MapItem::UserPoint(id) => self.points.iter().any(|p| p.id == id && p.selected),
            _ => false,
        }
    }

    /// The items that move when `grabbed` is dragged to `to`: itself first, then the rest of the selection if it is
    /// selected.
    pub fn drag_moves(&self, grabbed: MapItem, to: LatLon, e: &Editable) -> Vec<(MapItem, LatLon)> {
        let mut out = vec![(grabbed, to)];
        let Some(from) = self.position(grabbed).filter(|_| self.is_selected(grabbed)) else { return out };
        let (a, b) = (from.to_world(), to.to_world());
        let waypoints = (0..self.mission.waypoints.len()).map(MapItem::Waypoint);
        let rally = (0..self.rally.len()).map(MapItem::Rally);
        let points = self.points.iter().map(|p| MapItem::UserPoint(p.id));
        for item in waypoints.chain(rally).chain(points) {
            if item == grabbed || !self.is_selected(item) || !Self::is_draggable(item, e) {
                continue;
            }
            if let Some(p) = self.position(item) {
                let w = p.to_world();
                let moved = crate::geo::World { x: w.x + b.x - a.x, y: (w.y + b.y - a.y).clamp(0.0, 1.0) };
                out.push((item, moved.to_latlon()));
            }
        }
        out
    }

    /// Applies one move: used for the preview while dragging, and usable by applications on their own copy.
    pub fn apply_move(&mut self, item: MapItem, to: LatLon) {
        match item {
            MapItem::Home => self.home = Some(to),
            MapItem::Guided => self.guided = Some(to),
            MapItem::Waypoint(i) => {
                if let Some(w) = self.mission.waypoints.get_mut(i) {
                    w.pos = to;
                }
            }
            MapItem::Rally(i) => {
                if let Some(r) = self.rally.get_mut(i) {
                    r.pos = to;
                }
            }
            MapItem::SurveyVertex(i) => {
                if let Some(p) = self.survey.as_mut().and_then(|s| s.polygon.get_mut(i)) {
                    *p = to;
                }
            }
            MapItem::SurveyMidpoint(i) => {
                if let Some(s) = self.survey.as_mut().filter(|s| i < s.polygon.len()) {
                    s.polygon.insert(i + 1, to);
                }
            }
            MapItem::MeasurePoint(i) => {
                if let Some(p) = self.measure.get_mut(i) {
                    *p = to;
                }
            }
            MapItem::UserPoint(id) => {
                if let Some(p) = self.points.iter_mut().find(|p| p.id == id) {
                    p.pos = to;
                }
            }
            MapItem::FenceVertex { fence, .. }
            | MapItem::FenceMidpoint { fence, .. }
            | MapItem::FenceCenter(fence)
            | MapItem::FenceRadius(fence) => {
                let Some(f) = self.fences.get_mut(fence) else { return };
                match (&mut f.shape, item) {
                    (FenceShape::Polygon(p), MapItem::FenceVertex { vertex, .. }) => {
                        if let Some(v) = p.get_mut(vertex) {
                            *v = to;
                        }
                    }
                    (FenceShape::Polygon(p), MapItem::FenceMidpoint { after, .. }) if after < p.len() => {
                        p.insert(after + 1, to);
                    }
                    (FenceShape::Circle { center, .. }, MapItem::FenceCenter(_)) => *center = to,
                    (FenceShape::Circle { center, radius_m }, MapItem::FenceRadius(_)) => {
                        *radius_m = center.distance_m(to).max(1.0);
                    }
                    _ => {}
                }
            }
            MapItem::Vehicle(_) | MapItem::MissionLeg(_) | MapItem::Traffic(_) => {}
        }
    }

    /// Every valid position, for fitting the view.
    pub fn positions(&self) -> Vec<LatLon> {
        let mut out: Vec<LatLon> = self.vehicles.iter().map(|v| v.pos).collect();
        out.extend(self.home);
        out.extend(self.guided);
        out.extend(self.mission.waypoints.iter().map(|w| w.pos));
        for f in &self.fences {
            match &f.shape {
                FenceShape::Polygon(p) => out.extend(p),
                FenceShape::Circle { center, radius_m } => {
                    out.extend([0.0, 90.0, 180.0, 270.0].map(|b| center.offset(b, *radius_m)));
                }
            }
        }
        out.extend(self.rally.iter().map(|r| r.pos));
        out.extend(self.survey.iter().flat_map(|s| s.polygon.iter().copied()));
        out.extend(self.points.iter().map(|p| p.pos));
        out.retain(LatLon::is_valid);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square() -> Vec<LatLon> {
        vec![LatLon::new(0.0, 0.0), LatLon::new(0.0, 1.0), LatLon::new(1.0, 1.0), LatLon::new(1.0, 0.0)]
    }

    #[test]
    fn midpoint_insert_goes_after_the_vertex() {
        let fence = Fence { shape: FenceShape::Polygon(square()), inclusion: true, selected: false };
        let mut o = Overlays { fences: vec![fence], ..Default::default() };
        let last = MapItem::FenceMidpoint { fence: 0, after: 3 };
        let m = o.position(last).unwrap();
        assert!((m.lat - 0.5).abs() < 1e-3 && m.lon.abs() < 1e-9);
        o.apply_move(last, LatLon::new(0.5, -0.2));
        let FenceShape::Polygon(p) = &o.fences[0].shape else { panic!() };
        assert_eq!((p.len(), p[4]), (5, LatLon::new(0.5, -0.2)));
        // Stale indices are ignored.
        o.apply_move(MapItem::FenceVertex { fence: 3, vertex: 9 }, m);
        assert_eq!(o.position(MapItem::FenceVertex { fence: 0, vertex: 99 }), None);
    }

    #[test]
    fn circle_radius() {
        let c = LatLon::new(-35.0, 149.0);
        let shape = FenceShape::Circle { center: c, radius_m: 100.0 };
        let mut o = Overlays { fences: vec![Fence { shape, inclusion: false, selected: false }], ..Default::default() };
        o.apply_move(MapItem::FenceRadius(0), c.offset(10.0, 250.0));
        let FenceShape::Circle { radius_m, .. } = o.fences[0].shape else { panic!() };
        assert!((radius_m - 250.0).abs() < 1e-3);
    }

    #[test]
    fn selection_moves_together() {
        let mut o = Overlays::default();
        for i in 0..3 {
            let mut w = Waypoint::new(LatLon::new(0.0, f64::from(i) * 0.01), i.to_string());
            w.selected = i != 1;
            o.mission.waypoints.push(w);
        }
        let e = Editable { mission: true, ..Default::default() };
        let m = o.drag_moves(MapItem::Waypoint(0), LatLon::new(0.0, 0.005), &e);
        assert_eq!(m.len(), 2);
        assert!(m[1].0 == MapItem::Waypoint(2) && (m[1].1.lon - 0.025).abs() < 1e-9);
        assert_eq!(o.drag_moves(MapItem::Waypoint(1), LatLon::new(0.0, 0.0), &e).len(), 1);
    }
}
