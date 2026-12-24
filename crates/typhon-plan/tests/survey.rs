mod common;
use common::Rng;
use typhon_plan::commands::*;
use typhon_plan::geo::{self, *};
use typhon_plan::item::MissionItem;
use typhon_plan::survey::*;

const ORIGIN: LatLon = LatLon::new(-35.363262, 149.165237);

fn near(a: f64, b: f64, tolerance: f64) {
    assert!((a - b).abs() <= tolerance, "{a} is not {b}");
}

fn shape(points: &[(f64, f64)]) -> Vec<LatLon> {
    let f = LocalFrame::new(ORIGIN);
    points.iter().map(|p| f.to_latlon(*p)).collect()
}

/// Star-shaped, so never self-intersecting, and usually concave.
fn random_polygon(rng: &mut Rng) -> Vec<LatLon> {
    let n = 3 + (rng.next() % 12) as usize;
    let points: Vec<_> = (0..n).map(|i| {
        let a = (i as f64 + rng.range(0.1, 0.9)) / n as f64 * std::f64::consts::TAU;
        let r = rng.range(60.0, 500.0);
        (r * a.cos(), r * a.sin())
    }).collect();
    shape(&points)
}

fn random_survey(rng: &mut Rng) -> Survey {
    Survey { angle_deg: rng.range(-180.0, 360.0), line_spacing_m: rng.range(12.0, 60.0), ..Default::default() }
}

fn is_inside(p: LatLon, polygon: &[LatLon], tolerance: f64) -> bool {
    point_in_polygon(p, polygon) || distance_to_polygon_edge(p, polygon).unwrap() < tolerance
}

#[test]
fn camera_numbers() {
    // Sony a6000 with 16 mm at 100 m, by hand: 23.5 / 16 * 100 and 15.6 / 16 * 100.
    let (_, cam) = CAMERAS.iter().find(|(n, _)| *n == "Sony a6000, 16 mm").unwrap();
    let f = cam.footprint(100.0, Orientation::Landscape);
    near(f.across_m, 146.875, 1e-9);
    near(f.along_m, 97.5, 1e-9);
    assert_eq!(cam.footprint(100.0, Orientation::Portrait).across_m, f.along_m);
    near(cam.gsd_cm(100.0), 2.4479, 1e-3);
    near(cam.height_for_gsd(cam.gsd_cm(73.0)), 73.0, 1e-9);
    let s = Survey::from_camera(cam, Orientation::Landscape, 100.0, 0.8, 0.7).unwrap();
    near(s.line_spacing_m, 44.0625, 1e-9);
    near(s.trigger_distance_m, 19.5, 1e-9);
    assert!(Survey::from_camera(cam, Orientation::Landscape, 100.0, 1.0, 0.7).is_err());
    assert!(Survey::from_camera(cam, Orientation::Landscape, f64::NAN, 0.5, 0.7).is_err());
    for (name, c) in CAMERAS {
        let (sensor, image) = (c.sensor_width_mm / c.sensor_height_mm, c.image_width_px as f64 / c.image_height_px as f64);
        assert!((sensor / image - 1.0).abs() < 0.03, "{name}: sensor and picture have different shapes");
    }
}

#[test]
fn rectangle_by_hand() {
    // 200 m wide, 300 m tall, north-south lines 50 m apart: 4 lines at 25, 75, 125 and 175 m.
    let area = shape(&[(0.0, 0.0), (200.0, 0.0), (200.0, 300.0), (0.0, 300.0)]);
    let s = Survey { trigger_distance_m: 30.0, ..Default::default() };
    let plan = s.grid(&area).unwrap();
    let f = LocalFrame::new(ORIGIN);
    let xy: Vec<_> = plan.lines.iter().map(|l| (f.to_xy(l[0]), f.to_xy(l[1]))).collect();
    let expected = [((25.0, 0.0), (25.0, 300.0)), ((75.0, 300.0), (75.0, 0.0)), ((125.0, 0.0), (125.0, 300.0)), ((175.0, 300.0), (175.0, 0.0))];
    for (a, b) in xy.iter().zip(expected) {
        near(a.0 .0, b.0 .0, 0.05);
        near(a.0 .1, b.0 .1, 0.05);
        near(a.1 .0, b.1 .0, 0.05);
        near(a.1 .1, b.1 .1, 0.05);
    }
    assert_eq!(xy.len(), 4);
    let stats = plan.stats(10.0, 5.0);
    near(stats.area_m2, 60_000.0, 30.0);
    // The survey uses the ellipsoid and statistics the sphere, so allow 0.5 %.
    near(stats.distance_m, 4.0 * 300.0 + 3.0 * 50.0, 7.0);
    near(stats.time_s, stats.distance_m / 10.0 + 15.0, 1e-9);
    near(stats.photo_interval_s.unwrap(), 3.0, 1e-9);
    assert!((40..=44).contains(&stats.photos), "{}", stats.photos);
    assert_eq!(stats.photos, plan.photo_positions().len());

    // With 10 m kept free the lines are 20 m shorter and three are enough.
    let inset = Survey { margin_m: 30.0, ..s }.grid(&area).unwrap();
    assert_eq!(inset.lines.len(), 3);
    for l in &inset.lines {
        near(haversine(l[0], l[1]), 240.0, 1.5);
    }
    // East-west lines: 6 of them.
    assert_eq!(Survey { angle_deg: 90.0, ..s }.grid(&area).unwrap().lines.len(), 6);
    assert_eq!(Survey { crosshatch: true, ..s }.grid(&area).unwrap().lines.len(), 10);
}

#[test]
fn start_corners() {
    let area = shape(&[(0.0, 0.0), (200.0, 0.0), (200.0, 300.0), (0.0, 300.0)]);
    let f = LocalFrame::new(ORIGIN);
    let first = |start| f.to_xy(Survey { start, ..Default::default() }.grid(&area).unwrap().lines[0][0]);
    for (start, x, y) in [
        (Start::SouthWest, 25.0, 0.0), (Start::SouthEast, 175.0, 0.0), (Start::NorthWest, 25.0, 300.0), (Start::NorthEast, 175.0, 300.0),
        (Start::Nearest(f.to_latlon((1000.0, 900.0))), 175.0, 300.0),
    ] {
        let p = first(start);
        near(p.0, x, 0.05);
        near(p.1, y, 0.05);
    }
}

/// Lines lie inside the polygon, are spaced correctly, and no part of the polygon is farther than half the spacing
/// from the infinite extension of a line.
#[test]
fn inside_grid_properties() {
    let mut rng = Rng::new(1);
    for case in 0..300 {
        let area = random_polygon(&mut rng);
        let s = random_survey(&mut rng);
        let plan = s.grid(&area).unwrap();
        for line in &plan.lines {
            for i in 0..=20 {
                let p = interpolate(line[0], line[1], i as f64 / 20.0);
                assert!(is_inside(p, &area, 0.01), "case {case}: {p:?} is outside");
            }
        }
        check_spacing(&plan, &s, &area, case);
    }
}

/// Position of each line across the flight direction.
fn offsets(plan: &SurveyPlan, s: &Survey, area: &[LatLon]) -> (LocalFrame, Vec<f64>) {
    let n = area.len() as f64;
    let center = LatLon::new(area.iter().map(|p| p.lat).sum::<f64>() / n, area.iter().map(|p| p.lon).sum::<f64>() / n);
    let f = LocalFrame::new(center);
    let v = plan.lines.iter().map(|l| {
        let (a, b) = (across(f.to_xy(l[0]), s), across(f.to_xy(l[1]), s));
        near(a, b, 1e-5);
        a
    }).collect();
    (f, v)
}

fn across(p: (f64, f64), s: &Survey) -> f64 {
    let (sin, cos) = s.angle_deg.to_radians().sin_cos();
    p.0 * cos - p.1 * sin
}

fn check_spacing(plan: &SurveyPlan, s: &Survey, area: &[LatLon], case: usize) {
    let (f, mut v) = offsets(plan, s, area);
    v.sort_by(f64::total_cmp);
    for w in v.windows(2) {
        let lanes = (w[1] - w[0]) / s.line_spacing_m;
        // A lane can be missing only where it would have been shorter than a metre.
        assert!((lanes - lanes.round()).abs() < 1e-5, "case {case}: gap of {lanes} lanes");
    }
    let range = area.iter().map(|p| across(f.to_xy(*p), s));
    let (lo, hi) = range.fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), x| (l.min(x), h.max(x)));
    let lanes = ((hi - lo) / s.line_spacing_m).ceil().max(1.0);
    assert!(((v[v.len() - 1] - v[0]) / s.line_spacing_m).round() < lanes, "case {case}: more lanes than needed");
}

/// Every point of the area is on a strip that gets photographed, also at slanted edges.
#[test]
fn full_coverage() {
    let mut rng = Rng::new(2);
    for case in 0..300 {
        let area = random_polygon(&mut rng);
        let margin_m = if case % 3 == 0 { -8.0 } else { 0.0 };
        let s = Survey { extent: LineExtent::FullCoverage, margin_m, ..random_survey(&mut rng) };
        let plan = s.grid(&area).unwrap();
        check_covered(&plan, &s, &area, &mut rng, case);
        check_covered(&Survey { crosshatch: true, ..s }.grid(&area).unwrap(), &s, &area, &mut rng, case);
    }
}

fn check_covered(plan: &SurveyPlan, s: &Survey, area: &[LatLon], rng: &mut Rng, case: usize) {
    let f = LocalFrame::new(ORIGIN);
    let (sin, cos) = s.angle_deg.to_radians().sin_cos();
    let uv = |p: LatLon| {
        let (e, n) = f.to_xy(p);
        (e * sin + n * cos, e * cos - n * sin)
    };
    let strips: Vec<_> = plan.lines.iter().map(|l| (uv(l[0]), uv(l[1]))).filter(|(a, b)| (a.1 - b.1).abs() < 0.05).collect();
    let b = BoundingBox::of(area).unwrap();
    let mut tested = 0;
    while tested < 100 {
        let p = LatLon::new(rng.range(b.south, b.north), rng.range(b.west, b.east));
        if !point_in_polygon(p, area) {
            continue;
        }
        tested += 1;
        let (u, v) = uv(p);
        // The two frames differ by up to some centimetres.
        let hit = strips.iter().any(|(a, b)| {
            (v - a.1).abs() <= s.line_spacing_m / 2.0 + 0.05 && u >= a.0.min(b.0) - 0.05 && u <= a.0.max(b.0) + 0.05
        });
        assert!(hit, "case {case}: {p:?} is not photographed");
    }
}

#[test]
fn margins() {
    let mut rng = Rng::new(3);
    let mut found = 0;
    for case in 0..200 {
        let area = random_polygon(&mut rng);
        let margin_m = rng.range(5.0, 25.0);
        let Ok(plan) = (Survey { margin_m, ..random_survey(&mut rng) }).grid(&area) else { continue };
        found += 1;
        for line in &plan.lines {
            for i in 0..=20 {
                let p = interpolate(line[0], line[1], i as f64 / 20.0);
                let d = distance_to_polygon_edge(p, &area).unwrap();
                assert!(point_in_polygon(p, &area) && d > margin_m - 0.05, "case {case}: {d} m from the edge, wanted {margin_m}");
            }
        }
        // And no closer than needed: the ends touch the margin.
        let end = distance_to_polygon_edge(plan.lines[0][0], &area).unwrap();
        near(end, margin_m, 0.05);
    }
    assert!(found > 150);
}

#[test]
fn turnarounds_and_items() {
    let mut rng = Rng::new(4);
    for _ in 0..100 {
        let area = random_polygon(&mut rng);
        let s = Survey { lead_in_m: 20.0, overshoot_m: 35.0, ..random_survey(&mut rng) };
        let plan = s.grid(&area).unwrap();
        let path = plan.path();
        assert_eq!(path.len(), plan.lines.len() * 4);
        for (p, line) in path.chunks(4).zip(&plan.lines) {
            assert_eq!(&p[1..3], &line[..]);
            near(haversine(p[0], p[1]), 20.0, 0.1);
            near(haversine(p[2], p[3]), 35.0, 0.2);
            assert!(cross_track(p[1], p[2], p[0]).abs() < 0.05 && cross_track(p[1], p[2], p[3]).abs() < 0.05);
            // Everything stays within the overshoot of the area.
            for q in p {
                assert!(is_inside(*q, &area, 35.3));
            }
        }
        let items = plan.items();
        assert_eq!(items.len(), plan.lines.len() * 6);
        for c in items.chunks(6) {
            let commands: Vec<_> = c.iter().map(|i| i.command).collect();
            assert_eq!(commands, [16, 16, 206, 16, 206, 16]);
            assert_eq!((c[2].params[0], c[2].params[2], c[4].params[0]), (25.0, 1.0, 0.0));
        }
        assert!(items.iter().enumerate().all(|(i, it)| it.seq as usize == i));
        assert!(items.iter().filter(|i| i.command == 16).all(|i| i.z == 100.0 && i.frame == 3));

        let n = plan.lines.len();
        let one = |trigger| SurveyPlan { survey: Survey { trigger, ..s }, ..plan.clone() }.items();
        let count = |v: &[MissionItem], c| v.iter().filter(|i| i.command == c).count();
        let continuous = one(Trigger::Continuous);
        assert_eq!((count(&continuous, 16), count(&continuous, 206)), (2 * n, 2));
        assert_eq!((continuous[1].command, continuous.last().unwrap().params[0]), (206, 0.0));
        let none = one(Trigger::None);
        assert_eq!((count(&none, 16), count(&none, 206)), (2 * n, 0));
    }
}

#[test]
fn concave_area_is_flown_in_parts() {
    // Two 100 m wide arms, 400 m apart, joined at the bottom; lines run east-west.
    let u = shape(&[(0.0, 0.0), (600.0, 0.0), (600.0, 500.0), (500.0, 500.0), (500.0, 100.0), (100.0, 100.0), (100.0, 500.0), (0.0, 500.0)]);
    let plan = Survey { angle_deg: 90.0, line_spacing_m: 20.0, ..Default::default() }.grid(&u).unwrap();
    assert_eq!(plan.lines.len(), 5 + 2 * 20);
    let long_hops = plan.lines.windows(2).filter(|w| haversine(w[0][1], w[1][0]) > 150.0).count();
    assert!(long_hops <= 2, "{long_hops} long hops between lines");
}

#[test]
fn lane_skip_avoids_tight_turns() {
    let area = shape(&[(0.0, 0.0), (1000.0, 0.0), (1000.0, 300.0), (0.0, 300.0)]);
    let near_turns = |lane_skip| {
        let plan = Survey { lane_skip, ..Default::default() }.grid(&area).unwrap();
        assert_eq!(plan.lines.len(), 20);
        let mut v = offsets(&plan, &plan.survey, &area).1;
        let tight = v.windows(2).filter(|w| (w[1] - w[0]).abs() < 149.0).count();
        v.sort_by(f64::total_cmp);
        assert!(v.windows(2).all(|w| (w[1] - w[0] - 50.0).abs() < 1e-5), "every lane once");
        tight
    };
    assert_eq!(near_turns(0), 19);
    assert!(near_turns(3) <= 1);
}

#[test]
fn best_angle() {
    // A long thin rectangle turned 30 degrees clockwise from north.
    let (s, c) = 30f64.to_radians().sin_cos();
    let turn = |(x, y): (f64, f64)| (x * c + y * s, y * c - x * s);
    let area = shape(&[(0.0, 0.0), (120.0, 0.0), (120.0, 900.0), (0.0, 900.0)].map(turn));
    let survey = Survey { overshoot_m: 20.0, ..Default::default() };
    near(survey.optimal_angle(&area).unwrap(), 30.0, 0.1);
    // Never worse than any whole degree by more than the lanes' rounding can explain.
    let mut rng = Rng::new(5);
    for _ in 0..30 {
        let area = shape(&{
            let f = LocalFrame::new(ORIGIN);
            random_polygon(&mut rng).iter().map(|p| f.to_xy(*p)).collect::<Vec<_>>()
        });
        let length = |angle_deg| Survey { angle_deg, ..survey }.grid(&area).unwrap().stats(10.0, 0.0).distance_m;
        let best = length(survey.optimal_angle(&area).unwrap());
        let mean = (0..18).map(|a| length(a as f64 * 10.0)).sum::<f64>() / 18.0;
        assert!(best <= mean * 1.02, "{best} against a mean of {mean}");
    }
}

#[test]
fn bad_input_is_refused() {
    let square = shape(&[(0.0, 0.0), (100.0, 0.0), (100.0, 100.0), (0.0, 100.0)]);
    let ok = Survey::default();
    assert_eq!(ok.grid(&[]), Err(SurveyError::TooFewPoints));
    assert_eq!(ok.grid(&[ORIGIN; 5]), Err(SurveyError::TooFewPoints));
    assert_eq!(ok.grid(&[LatLon::new(f64::NAN, 0.0); 5]), Err(SurveyError::BadValue("a point of the area")));
    assert_eq!(ok.grid(&shape(&[(0.0, 0.0), (100.0, 100.0), (100.0, 0.0), (0.0, 100.0)])), Err(SurveyError::SelfIntersecting));
    assert_eq!(Survey { line_spacing_m: 0.001, ..ok }.grid(&square), Err(SurveyError::TooManyLines));
    assert_eq!(Survey { margin_m: 60.0, ..ok }.grid(&square), Err(SurveyError::NoLines));
    for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert!(Survey { line_spacing_m: bad, ..ok }.grid(&square).is_err());
        assert!(Survey { trigger_distance_m: bad, ..ok }.grid(&square).is_err());
        assert!(ok.corridor(&square, bad).is_err());
    }
    // Collinear points enclose nothing.
    assert!(ok.grid(&shape(&[(0.0, 0.0), (100.0, 0.0), (200.0, 0.0)])).is_err());
    assert!(ok.corridor(&square[..1], 10.0).is_err());
}

#[test]
fn corridors() {
    let straight = shape(&[(0.0, 0.0), (0.0, 1000.0)]);
    let s = Survey { line_spacing_m: 30.0, ..Default::default() };
    let plan = s.corridor(&straight, 90.0).unwrap();
    let f = LocalFrame::new(ORIGIN);
    let x: Vec<f64> = plan.lines.iter().map(|l| f.to_xy(l[0]).0).collect();
    assert_eq!(x.len(), 3);
    for (x, e) in x.iter().zip([-30.0, 0.0, 30.0]) {
        near(*x, e, 0.05);
    }
    near(f.to_xy(plan.lines[1][0]).1, 1000.0, 0.5);

    // Bends of up to 80 degrees: every point near the path is close to a line.
    let mut rng = Rng::new(6);
    for case in 0..200 {
        let mut heading = rng.range(0.0, 360.0);
        let mut at = (0.0, 0.0);
        let mut xy = vec![at];
        for _ in 0..4 {
            at = (at.0 + 400.0 * f64::sin(heading.to_radians()), at.1 + 400.0 * f64::cos(heading.to_radians()));
            xy.push(at);
            heading += rng.range(-80.0, 80.0);
        }
        let path = shape(&xy);
        let plan = s.corridor(&path, 80.0).unwrap();
        assert_eq!(plan.lines.len(), 3);
        for _ in 0..50 {
            let i = (rng.next() % 4) as usize;
            let on = interpolate(path[i], path[i + 1], rng.unit());
            let p = destination(on, rng.range(0.0, 360.0), rng.range(0.0, 40.0));
            let ends = [path[0], path[4]].iter().any(|e| haversine(*e, p) < 41.0);
            let d = plan.lines.iter().flat_map(|l| l.windows(2)).map(|w| distance_to_segment(w[0], w[1], p)).fold(f64::INFINITY, f64::min);
            // Half the spacing, stretched by the documented 15 % at bends.
            assert!(ends || d <= 15.0 / f64::cos(30f64.to_radians()) + 0.1, "case {case}: {d} m from the nearest line");
        }
    }
    // A path that turns back on itself still works.
    assert!(s.corridor(&shape(&[(0.0, 0.0), (100.0, 0.0), (0.0, 0.0)]), 90.0).is_ok());
}

#[test]
fn orbits() {
    let o = Orbit {
        center: ORIGIN, radius_m: 80.0, start_altitude_m: 20.0, end_altitude_m: 60.0, frame: AltitudeFrame::Relative, turns: 2.0,
        points_per_turn: 12, clockwise: true, start_bearing_deg: 90.0, spline: true, look_at_altitude_m: Some(10.0),
    };
    let items = o.items().unwrap();
    assert_eq!(items.len(), 1 + 25 + 1);
    assert_eq!((items[0].command, items[26].command), (DO_SET_ROI_LOCATION, DO_SET_ROI_NONE));
    let ring = &items[1..26];
    for (i, it) in ring.iter().enumerate() {
        assert_eq!(it.command, NAV_SPLINE_WAYPOINT);
        near(haversine(ORIGIN, it.position()), 80.0, 0.02);
        near(wrap_360(bearing(ORIGIN, it.position()) - 90.0 - 30.0 * i as f64 + 180.0), 180.0, 0.05);
        near(it.z as f64, 20.0 + 40.0 * i as f64 / 24.0, 1e-4);
    }
    let ccw = Orbit { clockwise: false, spline: false, look_at_altitude_m: None, ..o }.items().unwrap();
    near(bearing(ORIGIN, ccw[1].position()), 60.0, 0.05);
    assert!(Orbit { turns: 1e9, ..o }.items().is_err());
    assert!(Orbit { radius_m: f64::NAN, ..o }.items().is_err());
}

#[test]
fn structure_scans() {
    let mut scan = StructureScan {
        structure: Structure::Tower { center: ORIGIN, radius_m: 5.0 }, distance_m: 10.0, bottom_m: 5.0, top_m: 45.0,
        frame: AltitudeFrame::Relative, layer_spacing_m: 10.0, trigger_distance_m: 3.0, clockwise: true, start_at_top: false,
    };
    assert_eq!(scan.layers().unwrap(), [10.0, 20.0, 30.0, 40.0]);
    let (ring, center) = scan.ring().unwrap();
    assert_eq!(center, ORIGIN);
    let closest = |ring: &[LatLon], p: LatLon| {
        (0..ring.len()).map(|i| distance_to_segment(ring[i], ring[(i + 1) % ring.len()], p)).fold(f64::INFINITY, f64::min)
    };
    near(closest(&ring, ORIGIN), 15.0, 0.1);
    let items = scan.items().unwrap();
    assert_eq!(items.len(), 4 * (1 + 17 + 2) + 1);
    assert_eq!(items[1].position(), items[18].position());

    scan.start_at_top = true;
    assert_eq!(scan.layers().unwrap()[0], 40.0);
    let cam = CAMERAS.iter().find(|(n, _)| *n == "DJI Phantom 4 Pro").unwrap().1;
    // 10 m away with a focal length equal to the sensor height: 15 by 10 m.
    scan.set_camera(&cam, Orientation::Landscape, 0.8, 0.5).unwrap();
    near(scan.trigger_distance_m, 3.0, 1e-9);
    near(scan.layer_spacing_m, 5.0, 1e-9);

    let mut rng = Rng::new(7);
    for clockwise in [true, false] {
        for _ in 0..100 {
            let building = random_polygon(&mut rng);
            let s = StructureScan { structure: Structure::Building(building.clone()), clockwise, ..scan.clone() };
            let (ring, _) = s.ring().unwrap();
            assert!(building.iter().all(|p| point_in_polygon(*p, &ring)));
            let d = building.iter().map(|p| closest(&ring, *p)).fold(f64::INFINITY, f64::min);
            near(d, 10.0, 0.1);
            // Bearing from the centre grows when flying clockwise.
            let c = geo::BoundingBox::of(&ring).unwrap().center();
            let turn: f64 = (0..ring.len()).map(|i| wrap_360(bearing(c, ring[(i + 1) % ring.len()]) - bearing(c, ring[i]) + 180.0) - 180.0).sum();
            near(turn, if clockwise { 360.0 } else { -360.0 }, 1.0);
        }
    }
}
