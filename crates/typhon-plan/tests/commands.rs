use typhon_plan::commands::*;

/// The table must match what was extracted from ArduPilot's source by script.
#[test]
fn table_matches_ardupilot() {
    let mut expected = Vec::new();
    for line in include_str!("data/ardupilot_commands.txt").lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split(' ').collect();
        expected.push((f[0].parse::<u16>().unwrap(), f[1].to_string(), f[2] == "1", f[3].replace('-', "")));
    }
    let actual: Vec<_> = all().iter().map(|c| {
        let vehicles: String = c.vehicles.iter().map(|v| match v {
            Vehicle::Copter => 'C', Vehicle::Plane => 'P', Vehicle::Rover => 'R', Vehicle::Sub => 'S',
        }).collect();
        (c.id, c.name.to_string(), c.has_location, vehicles)
    }).collect();
    for e in &expected {
        assert!(actual.contains(e), "table lacks or disagrees with {e:?}");
    }
    for a in &actual {
        assert!(expected.contains(a), "table has {a:?}, which ArduPilot does not");
    }
}

#[test]
fn lookups() {
    assert!(all().windows(2).all(|w| w[0].id < w[1].id), "binary search needs order");
    for c in all() {
        assert_eq!(info(c.id), Some(c));
        assert_eq!(by_name(c.name), Some(c));
        assert!(!c.title.is_empty() && !c.description.is_empty());
        let nav = c.kind == CommandKind::Nav;
        assert_eq!(nav, is_nav(c.id), "{}", c.name);
        for p in c.params.iter().chain([&c.x, &c.y, &c.z]).flatten() {
            assert!(!p.label.is_empty());
            assert!(p.choices.is_empty() || p.choices.iter().any(|(v, _)| *v as f32 == p.default), "{} {}", c.name, p.label);
        }
    }
    assert_eq!(by_name("mav_cmd_nav_waypoint").map(|c| c.id), None);
    assert_eq!(by_name("MAV_CMD_nav_waypoint").map(|c| c.id), Some(16));
    assert_eq!(info(9999), None);
    assert_eq!(name(9999), "9999");
    let wp = info(NAV_WAYPOINT).unwrap();
    assert_eq!(wp.field(0, Vehicle::Copter).unwrap().label, "Delay");
    assert_eq!(wp.field(0, Vehicle::Plane), None);
    assert_eq!(wp.field(6, Vehicle::Plane).unwrap().units, "m");
    assert_eq!(wp.field(7, Vehicle::Plane), None);
    assert!(for_vehicle(Vehicle::Copter).all(|c| c.id < 5000 || c.id > 5100));
}

#[test]
fn scales_and_frames() {
    assert_eq!(xy_scale(NAV_WAYPOINT, 3), 1e7);
    assert_eq!(xy_scale(NAV_WAYPOINT, 1), 1e4);
    assert_eq!(xy_scale(203, 3), 1.0);
    assert_eq!(xy_scale(9999, 3), 1e7);
    assert_eq!(xy_scale(9999, 2), 1.0);
    assert_eq!(AltitudeFrame::from_mav(11), Some(AltitudeFrame::Terrain));
    assert_eq!(AltitudeFrame::from_mav(1), None);
    assert_eq!(frame_name(10), Some("GLOBAL_TERRAIN_ALT"));
}
