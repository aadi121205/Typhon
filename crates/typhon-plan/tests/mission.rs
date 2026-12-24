//! Statistics, checks and edits.
use typhon_plan::commands::*;
use typhon_plan::fence::{self, FenceZone};
use typhon_plan::geo::*;
use typhon_plan::path::{execution_order, flight_path, jump_target, MAX_STEPS};
use typhon_plan::stats::*;
use typhon_plan::terrain::{elevation_profile, Elevation};
use typhon_plan::validate::*;
use typhon_plan::{edit, renumber, MissionItem};

const HOME: LatLon = LatLon::new(-35.363262, 149.165237);

fn near(a: f64, b: f64, tolerance: f64) {
    assert!((a - b).abs() <= tolerance, "{a} is not {b}");
}

fn at(command: u16, bearing: f64, distance: f64, alt: f32) -> MissionItem {
    let p = destination(HOME, bearing, distance);
    MissionItem::global(command, 3, p.lat, p.lon, alt)
}

fn with(mut item: MissionItem, params: [f32; 4]) -> MissionItem {
    item.params = params;
    item
}

fn jump(target: f32, times: f32) -> MissionItem {
    MissionItem::command(DO_JUMP, [target, times, 0.0, 0.0])
}

fn mission(items: Vec<MissionItem>) -> Vec<MissionItem> {
    let mut all = vec![MissionItem::global(NAV_WAYPOINT, 0, HOME.lat, HOME.lon, 584.0)];
    all.extend(items);
    renumber(&mut all, 0);
    all
}

fn takeoff() -> MissionItem {
    MissionItem::global(NAV_TAKEOFF, 3, 0.0, 0.0, 50.0)
}

/// Flat ground with a ridge between 400 and 600 m north of home.
struct Ridge;
impl Elevation for Ridge {
    fn elevation(&self, p: LatLon) -> Option<f64> {
        let north = (p.lat - HOME.lat) * 111_195.0;
        Some(if (400.0..600.0).contains(&north) { 684.0 } else { 584.0 })
    }
}

#[test]
fn distances_and_times() {
    let m = mission(vec![
        takeoff(),
        with(at(NAV_WAYPOINT, 0.0, 1000.0, 100.0), [12.0, 0.0, 0.0, 0.0]),
        MissionItem::command(DO_CHANGE_SPEED, [1.0, 20.0, 0.0, 0.0]),
        at(NAV_WAYPOINT, 90.0, 1000.0, 50.0),
        MissionItem::command(NAV_RETURN_TO_LAUNCH, [0.0; 4]),
    ]);
    let speeds = Speeds { cruise_ms: 10.0, climb_ms: 2.0, descent_ms: 1.0 };
    let s = mission_stats(&m, Some(Vehicle::Copter), speeds, None);
    let diagonal = 1000.0 * 2f64.sqrt();
    let d: Vec<f64> = s.legs.iter().map(|l| l.distance_m).collect();
    for (a, b) in d.iter().zip([0.0, 1000.0, diagonal, 1000.0, 0.0]) {
        near(*a, b, 0.1);
    }
    let t: Vec<f64> = s.legs.iter().map(|l| l.time_s).collect();
    // Climb 50 m; 1000 m and a 12 s hold; the diagonal at the new speed; back; descend 50 m.
    for (a, b) in t.iter().zip([25.0, 112.0, diagonal / 20.0, 50.0, 50.0]) {
        near(*a, b, 0.1);
    }
    near(s.distance_m, 2000.0 + diagonal, 0.2);
    near(s.time_s, t.iter().sum(), 1e-9);
    assert_eq!(s.legs[0].bearing_deg, None);
    assert_eq!(s.legs[0].gradient_pct, None);
    near(s.legs[0].climb_m.unwrap(), 50.0, 1e-9);
    near(s.legs[1].bearing_deg.unwrap() % 360.0, 0.0, 0.01);
    near(s.legs[1].gradient_pct.unwrap(), 5.0, 0.01);
    near(s.legs[2].bearing_deg.unwrap(), 135.0, 0.05);
    near(s.max_distance_from_home_m.unwrap(), 1000.0, 0.1);
    assert_eq!((s.min_altitude_amsl, s.max_altitude_amsl), (Some(584.0), Some(684.0)));
    assert_eq!((s.legs[1].from_item, s.legs[1].to_item), (1, 2));
}

#[test]
fn altitude_frames() {
    let mut m = mission(vec![
        MissionItem { frame: FRAME_GLOBAL, ..at(NAV_WAYPOINT, 0.0, 100.0, 700.0) },
        MissionItem { frame: FRAME_GLOBAL_TERRAIN_ALT, ..at(NAV_WAYPOINT, 0.0, 500.0, 30.0) },
        at(NAV_WAYPOINT, 0.0, 800.0, 40.0),
    ]);
    let alts = |m: &[MissionItem], t: Option<&dyn Elevation>| {
        flight_path(m, &execution_order(m), Some(Vehicle::Plane), t).iter().map(|p| p.altitude_amsl).collect::<Vec<_>>()
    };
    assert_eq!(alts(&m, Some(&Ridge)), [Some(584.0), Some(700.0), Some(714.0), Some(624.0)]);
    // Without terrain the terrain altitude is unknown, not zero.
    assert_eq!(alts(&m, None), [Some(584.0), Some(700.0), None, Some(624.0)]);
    assert_eq!(mission_stats(&m, None, Speeds::default(), None).legs[1].climb_m, None);
    // Without home relative altitudes are unknown.
    m[0].x = 0;
    m[0].y = 0;
    assert_eq!(alts(&m, None), [Some(700.0), None, None]);
    assert_eq!(mission_stats(&m, None, Speeds::default(), None).max_distance_from_home_m, None);
}

#[test]
fn loiters_and_landing() {
    let m = mission(vec![
        takeoff(),
        with(at(NAV_LOITER_TURNS, 0.0, 200.0, 50.0), [2.0, 0.0, -30.0, 0.0]),
        MissionItem::command(NAV_DELAY, [7.0, -1.0, -1.0, -1.0]),
        at(NAV_LAND, 0.0, 300.0, 0.0),
    ]);
    let s = mission_stats(&m, Some(Vehicle::Copter), Speeds { cruise_ms: 10.0, climb_ms: 5.0, descent_ms: 5.0 }, None);
    let circles = 2.0 * std::f64::consts::TAU * 30.0;
    near(s.distance_m, 300.0 + circles, 0.1);
    near(s.time_s, 10.0 + (300.0 + circles) / 10.0 + 7.0 + 10.0, 0.05);
    assert_eq!(s.legs.last().unwrap().climb_m, Some(-50.0));
}

#[test]
fn jumps() {
    // 1 takeoff, 2 A, 3 B, 4 jump to 2 twice, 5 C.
    let m = |times| mission(vec![takeoff(), at(16, 0.0, 100.0, 50.0), at(16, 90.0, 100.0, 50.0), jump(2.0, times), at(16, 180.0, 100.0, 50.0)]);
    assert_eq!(execution_order(&m(2.0)).items, [1, 2, 3, 2, 3, 2, 3, 5]);
    let forever = execution_order(&m(-1.0));
    assert_eq!((forever.items, forever.endless), (vec![1, 2, 3, 5], true));
    // Inner loops start counting again on each outer pass, as on the vehicle.
    let nested = mission(vec![at(16, 0.0, 1.0, 5.0), jump(1.0, 1.0), at(16, 0.0, 2.0, 5.0), jump(1.0, 1.0)]);
    assert_eq!(execution_order(&nested).items, [1, 1, 3, 1, 1, 3]);
    // Tags.
    let tags = mission(vec![MissionItem::command(JUMP_TAG, [7.0, 0.0, 0.0, 0.0]), at(16, 0.0, 1.0, 5.0), MissionItem::command(DO_JUMP_TAG, [7.0, 1.0, 0.0, 0.0])]);
    assert_eq!(jump_target(&tags, 3), Some(1));
    assert_eq!(execution_order(&tags).items, [1, 2, 1, 2]);
    // Hostile nesting ends.
    let mut bomb = vec![at(16, 0.0, 1.0, 5.0)];
    bomb.extend((0..50).map(|_| jump(1.0, 32767.0)));
    let order = execution_order(&mission(bomb));
    assert!(order.truncated && order.items.len() <= MAX_STEPS);
    for bad in [0.0, 6.0, -3.0, f32::NAN, 1e30] {
        assert_eq!(jump_target(&mission(vec![takeoff(), at(16, 0.0, 1.0, 5.0), jump(bad, 1.0)]), 3), None);
    }
}

fn kinds(m: &[MissionItem], c: &Checks) -> Vec<(IssueKind, Option<usize>)> {
    validate_mission(m, c).into_iter().map(|i| (i.kind, i.item)).collect()
}

#[test]
fn a_good_mission_has_no_issues() {
    let m = mission(vec![takeoff(), at(16, 0.0, 300.0, 150.0), at(16, 0.0, 700.0, 150.0), MissionItem::command(20, [0.0; 4])]);
    let area = (0..4).map(|i| destination(HOME, 45.0 + 90.0 * i as f64, 1500.0)).collect();
    let fence = [FenceZone::Polygon { inclusion: true, vertices: area }];
    for vehicle in [Vehicle::Copter, Vehicle::Plane] {
        assert_eq!(kinds(&m, &Checks { terrain: Some(&Ridge), fence: &fence, ..Checks::new(vehicle) }), []);
    }
}

#[test]
fn mission_issues() {
    use IssueKind::*;
    let copter = Checks::new(Vehicle::Copter);
    let end = || MissionItem::command(NAV_RETURN_TO_LAUNCH, [0.0; 4]);
    assert_eq!(kinds(&mission(vec![]), &copter), [(Empty, None)]);
    assert_eq!(kinds(&[], &copter), [(Empty, None)]);
    assert_eq!(kinds(&mission(vec![at(16, 0.0, 100.0, 50.0), end()]), &copter), [(MissingTakeoff, None)]);
    assert_eq!(kinds(&mission(vec![at(16, 0.0, 100.0, 50.0), end()]), &Checks::new(Vehicle::Rover)), []);
    assert_eq!(kinds(&mission(vec![takeoff(), at(16, 0.0, 100.0, 50.0)]), &copter), [(NoLanding, None)]);
    assert_eq!(kinds(&mission(vec![takeoff(), at(16, 0.0, 900.0, 50.0), end()]), &copter), [(FirstWaypointFar, Some(2))]);

    let middle = |item, checks: &Checks| kinds(&mission(vec![takeoff(), at(16, 0.0, 10.0, 50.0), item, end()]), checks);
    assert_eq!(middle(MissionItem::command(210, [1.0; 4]), &copter), [(UnsupportedCommand, Some(3))]);
    assert_eq!(middle(MissionItem::command(9999, [1.0; 4]), &copter), [(UnknownCommand, Some(3))]);
    assert_eq!(middle(MissionItem { frame: 1, ..at(16, 0.0, 10.0, 50.0) }, &copter), [(UnsupportedFrame, Some(3))]);
    assert_eq!(middle(MissionItem { x: i32::MAX, ..at(16, 0.0, 10.0, 50.0) }, &copter), [(InvalidPosition, Some(3))]);
    assert_eq!(middle(with(at(16, 0.0, 10.0, 50.0), [f32::NAN, 0.0, 0.0, f32::NAN]), &copter), [(InvalidParameter, Some(3))]);
    assert_eq!(middle(at(16, 0.0, 10.0, 0.0), &copter), [(ZeroAltitude, Some(3))]);
    assert_eq!(middle(at(16, 0.0, 10.0, -5.0), &copter), [(BelowHome, Some(3))]);
    // The vehicle stops at such a jump, so it never reaches the return either.
    assert_eq!(middle(jump(99.0, 1.0), &copter), [(NoLanding, None), (JumpTarget, Some(3))]);
    assert_eq!(middle(jump(3.0, 1.0), &copter), [(JumpLoop, Some(3))]);
    assert_eq!(middle(jump(2.0, -1.0), &copter), [(RepeatsForever, Some(3))]);
    // Two jumps chasing each other.
    let chase = mission(vec![takeoff(), jump(4.0, 1.0), end(), jump(2.0, 1.0), end()]);
    assert_eq!(kinds(&chase, &copter).iter().filter(|k| k.0 == JumpLoop).count(), 1);
}

#[test]
fn terrain_issues() {
    use IssueKind::*;
    let checks = Checks { terrain: Some(&Ridge), max_first_waypoint_m: 5000.0, ..Checks::new(Vehicle::Copter) };
    // Both ends are clear of the ground; the ridge between them is not.
    let over = |alt| kinds(&mission(vec![takeoff(), at(16, 0.0, 300.0, alt), at(16, 0.0, 700.0, alt), at(16, 0.0, 900.0, alt), at(21, 0.0, 900.0, 0.0)]), &checks);
    assert_eq!(over(60.0), [(BelowTerrain, Some(3))]);
    assert_eq!(over(105.0), [(LowClearance, Some(3))]);
    assert_eq!(over(150.0), []);
    let follow = |d| MissionItem { frame: FRAME_GLOBAL_TERRAIN_ALT, ..at(16, 0.0, d, 40.0) };
    let m = mission(vec![takeoff(), follow(300.0), follow(700.0), at(21, 0.0, 700.0, 0.0)]);
    assert_eq!(kinds(&m, &checks), []);

    let points = flight_path(&m, &execution_order(&m), Some(Vehicle::Copter), Some(&Ridge));
    let profile = elevation_profile(&points, &Ridge, 10.0);
    let peak = profile.iter().filter(|s| s.item == 3).filter_map(|s| s.altitude_amsl).fold(0.0, f64::max);
    near(peak, 724.0, 1e-6);
    assert!(profile.windows(2).all(|w| w[1].distance_m >= w[0].distance_m && w[1].distance_m - w[0].distance_m <= 10.0));
    near(profile.last().unwrap().distance_m, 700.0, 0.1);
}

#[test]
fn fences() {
    use IssueKind::*;
    let square = |r: f64| (0..4).map(|i| destination(HOME, 45.0 + 90.0 * i as f64, r)).collect::<Vec<_>>();
    let keep_in = FenceZone::Polygon { inclusion: true, vertices: square(700.0) };
    let hole = FenceZone::Circle { inclusion: false, center: destination(HOME, 0.0, 200.0), radius_m: 50.0 };
    let zones = [keep_in.clone(), hole.clone(), FenceZone::ReturnPoint(HOME)];
    let end = || MissionItem::command(NAV_RETURN_TO_LAUNCH, [0.0; 4]);
    let check = |items: Vec<MissionItem>| {
        let mut m = vec![takeoff()];
        m.extend(items);
        m.push(end());
        kinds(&mission(m), &Checks { fence: &zones, max_first_waypoint_m: 5000.0, ..Checks::new(Vehicle::Copter) })
    };
    assert_eq!(check(vec![at(16, 90.0, 300.0, 50.0)]), []);
    assert_eq!(check(vec![at(16, 90.0, 900.0, 50.0)]), [(OutsideFence, Some(2))]);
    assert_eq!(check(vec![at(16, 0.0, 210.0, 50.0)]), [(OutsideFence, Some(2))]);
    // Straight through the hole, there and back.
    assert_eq!(check(vec![at(16, 0.0, 400.0, 50.0)]), [(LegLeavesFence, Some(2)), (LegLeavesFence, Some(3))]);

    // Concave: both ends inside, the way between them outside.
    let f = LocalFrame::new(HOME);
    let l: Vec<_> = [(0., 0.), (300., 0.), (300., 50.), (50., 50.), (50., 300.), (0., 300.)].map(|p| f.to_latlon(p)).to_vec();
    let l = [FenceZone::Polygon { inclusion: true, vertices: l }];
    let (a, b) = (f.to_latlon((280., 25.)), f.to_latlon((25., 280.)));
    assert!(fence::allows(&l, a, false) && fence::allows(&l, b, false));
    assert!(!fence::allows_leg(&l, a, b, false));
    assert!(fence::allows_leg(&l, a, f.to_latlon((25., 25.)), false));

    // Two overlapping circles: the union allows passing from one to the other, the intersection does not.
    let circle = |d| FenceZone::Circle { inclusion: true, center: destination(HOME, 90.0, d), radius_m: 100.0 };
    let two = [circle(0.0), circle(150.0)];
    let (a, b) = (destination(HOME, 270.0, 50.0), destination(HOME, 90.0, 200.0));
    assert!(fence::allows(&two, a, true) && !fence::allows(&two, a, false));
    assert!(fence::allows_leg(&two, a, b, true));
    assert!(!fence::allows_leg(&[circle(0.0), circle(250.0)], a, destination(HOME, 90.0, 300.0), true));

    let items = fence::to_items(&zones);
    assert_eq!(items.iter().map(|i| i.command).collect::<Vec<_>>(), [5001, 5001, 5001, 5001, 5004, 5000]);
    assert!(items[..4].iter().all(|i| i.params[0] == 4.0));
    assert_eq!(validate_fence(&items), []);
    let back = fence::from_items(&items).unwrap();
    assert_eq!(fence::to_items(&back), items);
    assert_eq!(validate_fence(&items[1..])[0].kind, FenceItems);
    let bow = [0, 1, 3, 2].map(|i| square(100.0)[i]).to_vec();
    assert_eq!(validate_fence(&fence::to_items(&[FenceZone::Polygon { inclusion: true, vertices: bow }]))[0].kind, FencePolygon);
    assert_eq!(validate_fence(&fence::to_items(&[FenceZone::Circle { inclusion: true, center: HOME, radius_m: 0.0 }]))[0].kind, FenceCircle);
    // A hostile vertex count neither panics nor allocates.
    for p1 in [f32::NAN, f32::INFINITY, -1.0, 1e30] {
        _ = fence::from_items(&[with(items[0].clone(), [p1, 0.0, 0.0, 0.0])]);
    }
}

/// Home, then waypoints whose altitude names them, and a jump to "3".
fn numbered() -> Vec<MissionItem> {
    let mut items: Vec<_> = (1..=5).map(|i| at(16, 0.0, 100.0 * i as f64, i as f32)).collect();
    items.push(jump(3.0, 2.0));
    items.push(at(16, 0.0, 700.0, 7.0));
    mission(items)
}

fn target_altitude(m: &[MissionItem]) -> f32 {
    let j = m.iter().position(|i| i.command == DO_JUMP).unwrap();
    assert!(m.iter().enumerate().all(|(i, it)| it.seq as usize == i));
    m[jump_target(m, j).unwrap()].z
}

#[test]
fn edits_keep_jump_targets() {
    let mut m = numbered();
    edit::insert(&mut m, 2, vec![at(16, 0.0, 1.0, 99.0), at(16, 0.0, 2.0, 98.0)]);
    assert_eq!((m.len(), target_altitude(&m)), (10, 3.0));
    assert_eq!(edit::remove(&mut m, &[1, 2, 77]), Vec::<u16>::new());
    assert_eq!((m.len(), target_altitude(&m)), (8, 3.0));
    // Removing the target: the jump goes to the next item and is reported.
    let j = m.iter().position(|i| i.command == DO_JUMP).unwrap();
    let t = jump_target(&m, j).unwrap();
    assert_eq!(edit::remove(&mut m, &[t]), [j as u16 - 1]);
    assert_eq!(target_altitude(&m), 4.0);

    let mut m = numbered();
    for (from, to) in [(3, 5), (5, 1), (1, 7), (7, 2), (6, 1)] {
        assert!(edit::move_item(&mut m, from, to));
        assert_eq!(target_altitude(&m), 3.0);
    }
    assert!(!edit::move_item(&mut m, 0, 99));
    let mut m = numbered();
    let range = edit::reversible_range(&m);
    assert_eq!(range, 1..8);
    edit::reverse(&mut m, range);
    assert_eq!(target_altitude(&m), 3.0);
    assert_eq!(m.iter().map(|i| i.z).collect::<Vec<_>>(), [584.0, 7.0, 0.0, 5.0, 4.0, 3.0, 2.0, 1.0]);

    // A block with its own jump, put after the target.
    let mut m = numbered();
    edit::insert_block(&mut m, 5, vec![at(16, 0.0, 1.0, 50.0), at(16, 0.0, 1.0, 51.0), jump(1.0, 1.0)]);
    assert_eq!(m[jump_target(&m, 7).unwrap()].z, 51.0);
    assert_eq!(m[jump_target(&m, 9).unwrap()].z, 3.0);

    // A list without home counts from 1.
    let mut part = numbered().split_off(1);
    edit::insert(&mut part, 0, vec![at(16, 0.0, 1.0, 9.0)]);
    assert_eq!(part[0].seq, 1);
    assert_eq!(part.iter().find(|i| i.command == DO_JUMP).unwrap().params[0], 4.0);
    // Invalid targets are left alone.
    let mut bad = mission(vec![jump(50.0, 1.0), at(16, 0.0, 1.0, 1.0)]);
    assert!(edit::remove(&mut bad, &[2]).is_empty());
    assert_eq!(bad[1].params[0], 50.0);
    edit::remove(&mut Vec::new(), &[0]);
}

#[test]
fn reversing_keeps_commands_on_their_leg() {
    let cam = |d| MissionItem::command(DO_SET_CAM_TRIGG_DIST, [d, 0.0, 0.0, 0.0]);
    let mut m = mission(vec![takeoff(), at(16, 0.0, 1.0, 1.0), cam(10.0), cam(11.0), at(16, 0.0, 2.0, 2.0), cam(0.0), at(16, 0.0, 3.0, 3.0), MissionItem::command(20, [0.0; 4])]);
    let range = edit::reversible_range(&m);
    assert_eq!(range, 2..8);
    edit::reverse(&mut m, range);
    let seen: Vec<(u16, f32)> = m[2..8].iter().map(|i| (i.command, if i.command == 16 { i.z } else { i.params[0] })).collect();
    assert_eq!(seen, [(16, 3.0), (206, 0.0), (16, 2.0), (206, 10.0), (206, 11.0), (16, 1.0)]);
}

#[test]
fn geometry_edits() {
    let mut m = numbered();
    m.push(takeoff());
    let before = m.clone();
    edit::rotate(&mut m, 1..99, HOME, 90.0);
    near(HOME.bearing_to(m[2].position()), 90.0, 0.05);
    near(HOME.distance_to(m[2].position()), 200.0, 1.0);
    assert_eq!((m[0].x, m[8].x), (before[0].x, 0), "home and 0/0 stay");
    edit::scale(&mut m, 1..99, HOME, 2.0);
    near(HOME.distance_to(m[2].position()), 400.0, 2.0);
    let p = m[2].position();
    edit::translate(&mut m, 1..99, 0.0, -150.0);
    near(p.distance_to(m[2].position()), 150.0, 0.5);
    near(p.bearing_to(m[2].position()), 180.0, 0.01);
    edit::offset_altitude(&mut m, 1..99, 10.0);
    assert_eq!((m[0].z, m[1].z, m[6].z, m[8].z), (584.0, 11.0, 0.0, 60.0));
    edit::set_altitude(&mut m, 2..3, 77.0, Some(AltitudeFrame::Terrain));
    assert_eq!((m[2].z, m[2].frame, m[3].z), (77.0, 10, 13.0));
    edit::translate(&mut m, 50..60, 1.0, 1.0);
}
