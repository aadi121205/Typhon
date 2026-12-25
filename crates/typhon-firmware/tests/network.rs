//! Checks against the real servers. Run with `cargo test -p typhon-firmware --test network -- --ignored`.

use std::time::Duration;
use typhon_firmware::apj::Apj;
use typhon_firmware::http::Freshness;
use typhon_firmware::manifest::*;
use typhon_firmware::pdef::ParamDb;
use typhon_firmware::{CancelToken, Client};

fn client(name: &str) -> Client {
    let dir = std::env::temp_dir().join(format!("typhon-fw-net-{}-{name}", std::process::id()));
    Client::with("Typhon/0.1 (+https://github.com/aadi121205/Typhon)", dir)
}

#[test]
#[ignore = "needs the network"]
fn manifest_and_firmware() {
    let c = client("fw");
    let cancel = CancelToken::new();
    let (m, cached) = Manifest::fetch(&c, Duration::ZERO, &mut |_, _| {}, &cancel).unwrap();
    assert_eq!(cached.freshness, Freshness::Downloaded);
    assert!(m.len() > 50_000 && m.skipped < m.len() / 100, "{m:?}");
    let again = Manifest::fetch(&c, Duration::ZERO, &mut |_, _| {}, &cancel)
        .unwrap()
        .1;
    assert_eq!(again.freshness, Freshness::Revalidated);

    let find = |platform: &str| {
        let q = Query {
            vehicle: Some(Vehicle::Copter),
            platform: Some(platform.into()),
            release: Some(Release::Official),
            format: Some(Format::Apj),
            ..Default::default()
        };
        m.query(&q).swap_remove(0)
    };
    // One ordinary board and one that keeps its firmware in external flash.
    for platform in ["CubeOrange", "SPRacingH7"] {
        let fw = find(platform);
        let mut last = (0, None);
        let (apj, _) = Apj::download(&c, &fw, &mut |a, b| last = (a, b), &cancel).unwrap();
        assert_eq!(Some(last.0), last.1, "progress reaches the announced size");
        assert_eq!(Some(apj.board_id), fw.board_id);
        println!(
            "{platform}: {} + {} bytes",
            apj.image.len(),
            apj.extf_image.len()
        );
    }
    std::fs::remove_dir_all(c.cache_dir()).unwrap();
}

#[test]
#[ignore = "needs the network"]
fn parameter_documentation() {
    let c = client("pdef");
    let cancel = CancelToken::new();
    let fetch = |v, version| {
        ParamDb::fetch(
            &c,
            v,
            version,
            Duration::from_secs(60),
            &mut |_, _| {},
            &cancel,
        )
        .unwrap()
    };
    for vehicle in Vehicle::ALL {
        let (db, source) = fetch(vehicle, None);
        println!("{vehicle}: {} parameters", db.len());
        assert!(!db.is_empty() && source.exact);
    }
    let (db, source) = fetch(Vehicle::Copter, Some(Version::new(4, 6, 3)));
    assert!(source.exact && db.get("BATT_LOW_VOLT").is_some());
    let (_, source) = fetch(Vehicle::Copter, Some(Version::new(4, 6, 99)));
    assert_eq!(
        (source.version, source.exact),
        (Some(Version::new(4, 6, 3)), false)
    );
    let (_, source) = fetch(Vehicle::Copter, Some(Version::new(9, 9, 9)));
    assert_eq!((source.version, source.exact), (None, false));
    std::fs::remove_dir_all(c.cache_dir()).unwrap();
}
