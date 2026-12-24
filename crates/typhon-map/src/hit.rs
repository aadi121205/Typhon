//! Finding what is under the pointer or in a selection box. No GTK.

use crate::geo::{LatLon, Px, PxRect, Viewport};
use crate::geom::segment_distance;
use crate::overlay::{Editable, FenceShape, MapItem, Overlays, WaypointKind};

/// Midpoint handles appear only on edges at least this long.
pub const MIN_EDGE_FOR_MIDPOINT_PX: f64 = 44.0;

/// Indices of the waypoints that form the flown path.
pub fn path_indices(o: &Overlays) -> impl Iterator<Item = usize> + '_ {
    let flown = |w: &crate::overlay::Waypoint| w.kind != WaypointKind::Roi && w.pos.is_valid();
    o.mission.waypoints.iter().enumerate().filter(move |(_, w)| flown(w)).map(|(i, _)| i)
}

/// Pixel positions of the midpoint handles of a closed ring: `(index of the vertex before, position)`.
pub fn midpoint_handles(ring: &[LatLon], v: &Viewport) -> Vec<(usize, Px)> {
    if ring.len() < 2 {
        return Vec::new();
    }
    let closed = ring.len() > 2;
    let mut px = v.project_path(ring.iter().copied().chain(ring.first().copied()));
    if !closed {
        px.pop();
    }
    px.windows(2)
        .enumerate()
        .filter(|(_, w)| w[0].distance(w[1]) >= MIN_EDGE_FOR_MIDPOINT_PX)
        .map(|(i, w)| (i, w[0].lerp(w[1], 0.5)))
        .collect()
}

struct Search {
    at: Px,
    best: Option<(f64, MapItem)>,
}

impl Search {
    /// Items offered earlier win over later ones at the same distance.
    fn offer(&mut self, p: Px, radius: f64, item: MapItem) {
        let d = p.distance(self.at);
        if d <= radius && self.best.is_none_or(|(b, _)| d < b) {
            self.best = Some((d, item));
        }
    }
}

/// The topmost item near `at`. Editing handles come first, then points, then vehicles and traffic, then path legs.
pub fn hit_test(o: &Overlays, e: &Editable, v: &Viewport, at: Px) -> Option<MapItem> {
    let mut s = Search { at, best: None };

    if e.survey {
        if let Some(survey) = &o.survey {
            for (i, p) in survey.polygon.iter().enumerate() {
                s.offer(v.project(*p), 11.0, MapItem::SurveyVertex(i));
            }
        }
    }
    if e.fence {
        for (fence, f) in o.fences.iter().enumerate() {
            match &f.shape {
                FenceShape::Polygon(ring) => {
                    for (vertex, p) in ring.iter().enumerate() {
                        s.offer(v.project(*p), 11.0, MapItem::FenceVertex { fence, vertex });
                    }
                }
                FenceShape::Circle { center, radius_m } => {
                    s.offer(v.project(center.offset(90.0, *radius_m)), 11.0, MapItem::FenceRadius(fence));
                    s.offer(v.project(*center), 11.0, MapItem::FenceCenter(fence));
                }
            }
        }
    }
    for (i, p) in o.measure.iter().enumerate() {
        s.offer(v.project(*p), 10.0, MapItem::MeasurePoint(i));
    }
    // Later waypoints are drawn on top.
    for (i, w) in o.mission.waypoints.iter().enumerate().rev() {
        s.offer(v.project(w.pos), 13.0, MapItem::Waypoint(i));
    }
    if s.best.is_some() {
        return s.best.map(|b| b.1);
    }

    if let Some(p) = o.guided {
        s.offer(v.project(p), 14.0, MapItem::Guided);
    }
    if let Some(p) = o.home {
        s.offer(v.project(p), 14.0, MapItem::Home);
    }
    for (i, r) in o.rally.iter().enumerate() {
        s.offer(v.project(r.pos), 13.0, MapItem::Rally(i));
    }
    for p in &o.points {
        // The pin stands on its position.
        let q = v.project(p.pos);
        s.offer(Px::new(q.x, q.y - 12.0), 14.0, MapItem::UserPoint(p.id));
    }
    for t in &o.vehicles {
        s.offer(v.project(t.pos), 20.0, MapItem::Vehicle(t.id));
    }
    for t in &o.traffic {
        s.offer(v.project(t.pos), 14.0, MapItem::Traffic(t.id));
    }
    if s.best.is_some() {
        return s.best.map(|b| b.1);
    }

    if e.survey {
        if let Some(survey) = &o.survey {
            for (i, p) in midpoint_handles(&survey.polygon, v) {
                s.offer(p, 10.0, MapItem::SurveyMidpoint(i));
            }
        }
    }
    if e.fence {
        for (fence, f) in o.fences.iter().enumerate() {
            if let FenceShape::Polygon(ring) = &f.shape {
                for (after, p) in midpoint_handles(ring, v) {
                    s.offer(p, 10.0, MapItem::FenceMidpoint { fence, after });
                }
            }
        }
    }
    if s.best.is_some() {
        return s.best.map(|b| b.1);
    }

    let idx: Vec<usize> = path_indices(o).collect();
    let px = v.project_path(idx.iter().map(|i| o.mission.waypoints[*i].pos));
    px.windows(2)
        .zip(idx.iter().skip(1))
        .map(|(w, i)| (segment_distance(at, w[0], w[1]), *i))
        .filter(|(d, _)| *d <= 6.0)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, i)| MapItem::MissionLeg(i))
}

/// Items whose position lies in a pixel rectangle. Vertices only of editable layers.
pub fn items_in_rect(o: &Overlays, e: &Editable, v: &Viewport, r: &PxRect) -> Vec<MapItem> {
    let inside = |p: LatLon| r.contains(v.project(p));
    let mut out = Vec::new();
    let waypoints = o.mission.waypoints.iter().enumerate();
    out.extend(waypoints.filter(|(_, w)| inside(w.pos)).map(|(i, _)| MapItem::Waypoint(i)));
    out.extend(o.rally.iter().enumerate().filter(|(_, p)| inside(p.pos)).map(|(i, _)| MapItem::Rally(i)));
    out.extend(o.points.iter().filter(|p| inside(p.pos)).map(|p| MapItem::UserPoint(p.id)));
    out.extend(o.vehicles.iter().filter(|p| inside(p.pos)).map(|p| MapItem::Vehicle(p.id)));
    if e.fence {
        for (fence, f) in o.fences.iter().enumerate() {
            match &f.shape {
                FenceShape::Polygon(ring) => {
                    let hit = ring.iter().enumerate().filter(|(_, p)| inside(**p));
                    out.extend(hit.map(|(vertex, _)| MapItem::FenceVertex { fence, vertex }));
                }
                FenceShape::Circle { center, .. } if inside(*center) => out.push(MapItem::FenceCenter(fence)),
                FenceShape::Circle { .. } => {}
            }
        }
    }
    if let Some(survey) = o.survey.as_ref().filter(|_| e.survey) {
        let hit = survey.polygon.iter().enumerate().filter(|(_, p)| inside(**p));
        out.extend(hit.map(|(i, _)| MapItem::SurveyVertex(i)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::{Fence, Vehicle, VehicleKind, Waypoint};

    const HOME: LatLon = LatLon::new(-35.363, 149.165);

    fn scene() -> (Overlays, Viewport) {
        let mut o = Overlays { home: Some(HOME), ..Default::default() };
        for i in 0..4 {
            o.mission.waypoints.push(Waypoint::new(HOME.offset(90.0, 200.0 * f64::from(i + 1)), i.to_string()));
        }
        o.mission.waypoints[1].kind = WaypointKind::Roi;
        o.vehicles.push(Vehicle::new(7, HOME, VehicleKind::Copter));
        let ring = [0.0, 90.0, 180.0, 270.0].map(|b| HOME.offset(b, 300.0)).to_vec();
        o.fences.push(Fence { shape: FenceShape::Polygon(ring), inclusion: true, selected: false });
        (o, Viewport::new(HOME, 16.0, 1000.0, 800.0))
    }

    #[test]
    fn priorities() {
        let (o, v) = scene();
        let no = Editable::default();
        let at = |p| v.project(p);
        assert_eq!(hit_test(&o, &no, &v, at(HOME.offset(90.0, 200.0))), Some(MapItem::Waypoint(0)));
        assert_eq!(hit_test(&o, &no, &v, at(HOME)), Some(MapItem::Home));
        let near = at(HOME);
        assert_eq!(hit_test(&o, &no, &v, Px::new(near.x, near.y + 17.0)), Some(MapItem::Vehicle(7)));
        // The leg to index 2 skips the region of interest.
        assert_eq!(hit_test(&o, &no, &v, at(HOME.offset(90.0, 300.0))), Some(MapItem::MissionLeg(2)));
        assert_eq!(hit_test(&o, &no, &v, Px::new(5.0, 5.0)), None);
    }

    #[test]
    fn handles_only_when_editable() {
        let (o, v) = scene();
        let on = Editable { fence: true, ..Default::default() };
        let corner = v.project(HOME.offset(0.0, 300.0));
        assert_eq!(hit_test(&o, &Editable::default(), &v, corner), None);
        assert_eq!(hit_test(&o, &on, &v, corner), Some(MapItem::FenceVertex { fence: 0, vertex: 0 }));
        let mid = corner.lerp(v.project(HOME.offset(90.0, 300.0)), 0.5);
        assert_eq!(hit_test(&o, &on, &v, mid), Some(MapItem::FenceMidpoint { fence: 0, after: 0 }));
        let far = Viewport { zoom: 10.0, ..v };
        let FenceShape::Polygon(ring) = &o.fences[0].shape else { panic!() };
        assert!(midpoint_handles(ring, &far).is_empty());
        assert_eq!(midpoint_handles(&ring[..2], &v).len(), 1);
    }

    #[test]
    fn box_selection() {
        let (o, v) = scene();
        let a = v.project(HOME.offset(90.0, 100.0));
        let r = PxRect::from_points(Px::new(a.x, a.y - 20.0), Px::new(1000.0, a.y + 20.0));
        let items = items_in_rect(&o, &Editable::default(), &v, &r);
        assert!(items.contains(&MapItem::Waypoint(0)) && !items.contains(&MapItem::Vehicle(7)));
    }
}
