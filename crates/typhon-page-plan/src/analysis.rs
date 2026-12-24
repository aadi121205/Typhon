//! Checks, statistics and the elevation profile, computed off the main thread.
use std::sync::Arc;
use typhon_plan::commands::Vehicle;
use typhon_plan::fence::{self, FenceZone};
use typhon_plan::path::{execution_order, flight_path};
use typhon_plan::stats::{mission_stats, MissionStats, Speeds};
use typhon_plan::terrain::{elevation_profile, ProfileSample, Terrain};
use typhon_plan::validate::{validate_fence, validate_mission, Checks, Issue, IssueKind, Severity};
use typhon_plan::{path, LatLon, MissionItem, PlanKind};

#[derive(Clone)]
pub struct Input {
    pub revision: u64,
    pub mission: Arc<Vec<MissionItem>>,
    pub fence: Arc<Vec<FenceZone>>,
    pub rally: Arc<Vec<MissionItem>>,
    pub vehicle: Vehicle,
    pub speeds: Speeds,
    pub min_clearance_m: f64,
    pub fence_union: bool,
    pub terrain: Arc<Terrain>,
}

#[derive(Default)]
pub struct Report {
    pub revision: u64,
    pub stats: MissionStats,
    pub issues: Vec<(PlanKind, Issue)>,
    pub profile: Vec<ProfileSample>,
    /// Where each item is on the profile: distance and item index.
    pub marks: Vec<(f64, usize)>,
    /// Terrain tiles for these points are not on this computer.
    pub missing: Vec<LatLon>,
    pub took_ms: f64,
}

impl Report {
    pub fn errors(&self, k: PlanKind) -> impl Iterator<Item = &Issue> {
        self.issues.iter().filter(move |(kind, i)| *kind == k && i.severity == Severity::Error).map(|(_, i)| i)
    }
    pub fn count(&self, s: Severity) -> usize {
        self.issues.iter().filter(|(_, i)| i.severity == s).count()
    }
}

pub fn run(i: &Input) -> Report {
    let t = std::time::Instant::now();
    let items = &i.mission[..];
    let mut out = Report { revision: i.revision, ..Default::default() };
    let checks = Checks { fence: &i.fence, fence_union: i.fence_union, terrain: Some(&*i.terrain), min_clearance_m: i.min_clearance_m, ..Checks::new(i.vehicle) };
    let mut add = |k: PlanKind, l: Vec<Issue>| out.issues.extend(l.into_iter().map(|i| (k, i)));
    if items.len() > 1 {
        add(PlanKind::Mission, validate_mission(items, &checks));
        if path::home(items).flatten().is_none() {
            let message = "The home position is not set, so distances and altitudes are incomplete".into();
            add(PlanKind::Mission, vec![Issue { severity: Severity::Info, kind: IssueKind::InvalidPosition, item: Some(0), message }]);
        }
    }
    add(PlanKind::Fence, fence_issues(&i.fence));
    add(PlanKind::Rally, rally_issues(i));
    out.stats = mission_stats(items, Some(i.vehicle), i.speeds, Some(&*i.terrain));
    let points = flight_path(items, &execution_order(items), Some(i.vehicle), Some(&*i.terrain));
    let total: f64 = points.windows(2).map(|w| w[0].position.distance_to(w[1].position)).sum();
    // Terrain samples are 90 m apart; the drawing is about 1500 pixels wide.
    out.profile = elevation_profile(&points, &*i.terrain, (total / 3000.0).max(10.0));
    out.marks = out.profile.iter().filter(|s| s.leg_fraction == 1.0).map(|s| (s.distance_m, s.item)).collect();
    let mut here: Vec<LatLon> = points.iter().map(|p| p.position).collect();
    here.extend(i.rally.iter().map(|r| r.position()));
    if here.iter().any(|p| !i.terrain.is_cached(*p)) || out.profile.iter().any(|s| s.terrain_amsl.is_none() && !i.terrain.is_cached(s.position)) {
        out.missing = here;
    }
    out.took_ms = t.elapsed().as_secs_f64() * 1e3;
    out
}

/// Fence issues, with `item` set to the index of the zone.
fn fence_issues(zones: &[FenceZone]) -> Vec<Issue> {
    zones.iter().enumerate().flat_map(|(n, z)| {
        // Zones with a missing vertex cannot be told apart once they are items, so check them one by one.
        let mut l = match z {
            FenceZone::Polygon { vertices, .. } if vertices.len() < 3 => {
                vec![Issue { severity: Severity::Error, kind: IssueKind::FencePolygon, item: None, message: "The polygon needs at least 3 vertices".into() }]
            }
            _ => validate_fence(&fence::to_items(std::slice::from_ref(z))),
        };
        l.iter_mut().for_each(|i| i.item = Some(n));
        l
    }).collect()
}

fn rally_issues(i: &Input) -> Vec<Issue> {
    i.rally.iter().enumerate().filter_map(|(n, r)| {
        let message = if !r.position().is_valid() {
            "Invalid position"
        } else if !fence::allows(&i.fence, r.position(), i.fence_union) {
            "Outside the fence"
        } else {
            return None;
        };
        Some(Issue { severity: Severity::Error, kind: IssueKind::OutsideFence, item: Some(n), message: message.into() })
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{new_item, Defaults, Doc};
    use typhon_plan::commands::*;
    use typhon_plan::terrain::Offline;

    fn input(d: &Doc) -> Input {
        let c = d.content();
        Input {
            revision: d.revision(), mission: c.mission.clone(), fence: c.fence.clone(), rally: c.rally.clone(), vehicle: Vehicle::Copter,
            speeds: Speeds::default(), min_clearance_m: 10.0, fence_union: false,
            terrain: Arc::new(Terrain::new(std::env::temp_dir().join("typhon-no-terrain"), Offline)),
        }
    }

    #[test]
    fn reports_by_kind() {
        let mut d = Doc::default();
        let def = Defaults { altitude: 30.0, frame: AltitudeFrame::Relative };
        let p = LatLon::new(-35.36, 149.16);
        assert!(run(&input(&d)).issues.is_empty(), "an empty plan has nothing to complain about");
        d.insert_mission("x", 1, vec![new_item(NAV_WAYPOINT, Some(p), def)]);
        let far = vec![p.destination(0.0, 500.0), p.destination(10.0, 500.0), p.destination(5.0, 700.0)];
        let line = FenceZone::Polygon { inclusion: false, vertices: vec![p, p] };
        d.replace("f", None, Some(vec![FenceZone::Polygon { inclusion: true, vertices: far }, line]), Some(vec![crate::model::rally_point(p, def)]));
        let r = run(&input(&d));
        assert!(r.errors(PlanKind::Mission).any(|i| i.kind == IssueKind::OutsideFence && i.item == Some(1)));
        assert_eq!(r.errors(PlanKind::Fence).map(|i| i.item).collect::<Vec<_>>(), [Some(1)]);
        assert_eq!(r.errors(PlanKind::Rally).count(), 1);
        assert!(!r.missing.is_empty());
    }
}
