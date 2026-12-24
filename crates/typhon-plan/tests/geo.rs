use typhon_plan::geo::*;

fn p(lat: f64, lon: f64) -> LatLon {
    LatLon::new(lat, lon)
}

fn near(a: f64, b: f64, tolerance: f64) {
    assert!((a - b).abs() <= tolerance, "{a} is not {b}");
}

/// References from PROJ's `geod +a=6371008.8 +b=6371008.8`.
#[test]
fn sphere_matches_geod() {
    for (a, b, az, d) in [
        (p(28.6139, 77.2090), p(19.0760, 72.8777), -156.532302, 1148096.4589),
        (p(-35.363262, 149.165237), p(-35.36, 149.17), 49.978146, 564.0171),
        (p(10.0, 179.5), p(-10.0, -179.5), 177.122962, 2226651.4973),
    ] {
        near(haversine(a, b), d, 0.001);
        near(bearing(a, b), wrap_360(az), 1e-6);
        let there = destination(a, az, d);
        near(there.lat, b.lat, 1e-7);
        near(wrap_lon(there.lon - b.lon), 0.0, 1e-7);
    }
    let d = destination(p(-35.363262, 149.165237), 57.3, 12345.678);
    near(d.lat, -35.303226636, 1e-9);
    near(d.lon, 149.279720530, 1e-9);
}

/// References from `geod +ellps=WGS84`.
#[test]
fn local_frame_matches_the_ellipsoid() {
    for (a, b, d) in [
        (p(-35.363262, 149.165237), p(-35.36, 149.17), 564.2404),
        (p(60.0, 10.0), p(60.01, 10.03), 2010.6472),
        (p(0.0, 0.0), p(0.01, 0.02), 2485.8557),
    ] {
        let f = LocalFrame::new(a);
        let (e, n) = f.to_xy(b);
        near(e.hypot(n), d, d * 2e-4);
        let back = f.to_latlon((e, n));
        near(back.lat, b.lat, 1e-12);
        near(back.lon, b.lon, 1e-12);
    }
    let f = LocalFrame::new(p(5.0, 179.99));
    let (e, _) = f.to_xy(p(5.0, -179.99));
    assert!(e > 2000.0 && e < 2300.0, "{e}");
    assert!(f.to_latlon((e, 0.0)).lon < 0.0);
}

/// References: closed-form area of a latitude-longitude cell on WGS84.
#[test]
fn areas() {
    for (lat0, lat1, lon0, lon1, area) in [
        (-35.37, -35.36, 149.16, 149.17, 1008299.3148),
        (60.0, 60.02, 10.0, 10.03, 3728963.3923),
        (0.0, 0.01, 179.995, -179.995, 1230907.2018),
    ] {
        let cell = [p(lat0, lon0), p(lat0, lon1), p(lat1, lon1), p(lat1, lon0)];
        near(polygon_area(&cell), area, area * 1e-5);
        let mut closed = cell.to_vec();
        closed.push(cell[0]);
        closed.reverse();
        near(polygon_area(&closed), area, area * 1e-5);
    }
    assert_eq!(polygon_area(&[]), 0.0);
    assert_eq!(polygon_area(&[p(1.0, 1.0), p(2.0, 2.0)]), 0.0);
}

#[test]
fn polygons() {
    // A U, open to the north, across the antimeridian.
    let u = [(0.0, -3.0), (0.0, 3.0), (4.0, 3.0), (4.0, 1.0), (1.0, 1.0), (1.0, -1.0), (4.0, -1.0), (4.0, -3.0)]
        .map(|(lat, lon)| p(lat, wrap_lon(180.0 + lon)));
    let at = |lat, lon| point_in_polygon(p(lat, wrap_lon(180.0 + lon)), &u);
    assert!(at(0.5, 0.0) && at(3.0, 2.0) && at(3.0, -2.0));
    assert!(!at(3.0, 0.0) && !at(-0.5, 0.0) && !at(0.5, 3.5));
    assert!(!is_self_intersecting(&u));
    assert!(is_self_intersecting(&[p(0.0, 0.0), p(1.0, 1.0), p(1.0, 0.0), p(0.0, 1.0)]));
    let b = BoundingBox::of(&u).unwrap();
    assert_eq!((b.west, b.east), (177.0, -177.0));
    assert!(b.contains(p(1.0, 179.0)) && b.contains(p(1.0, -178.0)) && !b.contains(p(1.0, 0.0)));
    near(b.center().lon.abs(), 180.0, 1e-9);
    assert_eq!(BoundingBox::of(&[]), None);
    assert_eq!(BoundingBox::of(&[p(f64::NAN, 0.0)]), None);
}

#[test]
fn cross_track_and_segments() {
    let (a, b) = (p(0.0, 0.0), p(0.0, 1.0));
    // 0.01 degrees of latitude on the sphere.
    let d = 0.01f64.to_radians() * EARTH_RADIUS_M;
    near(cross_track(a, b, p(-0.01, 0.5)), d, 0.01);
    near(cross_track(a, b, p(0.01, 0.5)), -d, 0.01);
    near(distance_to_segment(a, b, p(0.01, 0.5)), 1105.743, 0.01);
    // Beyond the end: distance to the end point.
    near(distance_to_segment(a, p(0.0, 0.01), p(0.0, 0.02)), 1113.195, 0.01);
}
