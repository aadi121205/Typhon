use super::*;

#[test]
fn demux_mixed_and_broken() {
    let mut stream = b"noise$GNGGA,1*00\r\n".to_vec();
    stream.extend(ubx(1, 7, &[1, 2, 3]));
    let mut bad = ubx(1, 7, &[4]); *bad.last_mut().unwrap() ^= 1; stream.extend(bad);
    stream.extend(sim::rtcm(1005, 19));
    let mut broken = sim::rtcm(1074, 30); broken[10] ^= 1; stream.extend(broken);
    stream.extend([0xB5, 0x62, 1, 1, 0xff, 0xff]); // absurd length
    stream.extend(sim::rtcm(1230, 12));
    let mut d = Demux::default();
    let got: Vec<Packet> = stream.chunks(7).flat_map(|c| d.push(c)).collect();
    assert_eq!(got.len(), 4, "{got:?}");
    assert_eq!(got[1], Packet::Ubx { class: 1, id: 7, payload: vec![1, 2, 3] });
    assert!(matches!(&got[2], Packet::Rtcm(f) if rtcm_type(f) == Some(1005)) && matches!(&got[3], Packet::Rtcm(f) if rtcm_type(f) == Some(1230)));
}

#[test]
fn known_frames() {
    // MON-VER poll, as in every u-blox manual.
    assert_eq!(ubx(0x0a, 0x04, &[]), [0xB5, 0x62, 0x0a, 0x04, 0, 0, 0x0e, 0x34]);
    let p = Position { name: String::new(), lat: -35.363262151, lon: 149.165237449, height: 603.21987 };
    assert_eq!(split(&p), [(-353632621, -51), (1491652374, 49), (60321, 99)]);
    let fixed = Settings { place: Where::Fixed { position: p, accuracy_m: 0.05 }, store: false };
    let t = setup(Chip::M8P, &fixed).remove(8);
    assert_eq!((&t[2..4], t[8], t[9]), (&[0x06u8, 0x71][..], 2, 1));
    assert_eq!(i32::from_le_bytes(t[10..14].try_into().unwrap()), -353632621);
    assert_eq!((t[22] as i8, u32::from_le_bytes(t[26..30].try_into().unwrap())), (-51, 500));
    let f9 = setup(Chip::F9, &fixed);
    assert!(f9.iter().all(|m| m[7] == 1), "RAM only unless asked");
    assert_eq!(setup(Chip::F9, &Settings { store: true, ..fixed })[2][7], 7);
}

#[test]
fn ecef() {
    let (lat, lon, h) = ecef_to_llh(6_378_137.0, 0.0, 0.0);
    assert!(lat.abs() < 1e-9 && lon.abs() < 1e-9 && h.abs() < 1e-6);
    let (lat, _, h) = ecef_to_llh(0.0, 0.0, 6_356_752.314245 + 10.0);
    assert!((lat - 90.0).abs() < 1e-6 && (h - 10.0).abs() < 1e-3, "{lat} {h}");
    // Forward WGS84 formula and back, in all four quarters.
    let places: [(f64, f64, f64); 4] = [(-35.3632621, 149.1652374, 603.0), (59.3, -18.1, -40.0), (0.5, -120.0, 8000.0), (-89.9, 10.0, 2800.0)];
    for (la, lo, al) in places {
        let (a, e2) = (6_378_137.0_f64, 0.006_694_379_990_141_317);
        let (p, l) = (la.to_radians(), lo.to_radians());
        let n = a / (1.0 - e2 * p.sin().powi(2)).sqrt();
        let (lat, lon, h) = ecef_to_llh((n + al) * p.cos() * l.cos(), (n + al) * p.cos() * l.sin(), (n * (1.0 - e2) + al) * p.sin());
        assert!((lat - la).abs() < 1e-8 && (lon - lo).abs() < 1e-8 && (h - al).abs() < 1e-3, "{lat} {lon} {h}");
    }
}

#[test]
fn versions_and_limits() {
    let v = |module: &str, pv: &str| { let mut p = vec![0u8; 40]; for s in [format!("PROTVER={pv}"), format!("MOD={module}")] { let mut e = s.into_bytes(); e.resize(30, 0); p.extend(e); } parse_version(&p) };
    assert_eq!(v("ZED-F9P", "27.12").unwrap().chip, Chip::F9);
    assert_eq!(v("NEO-M8P-2", "20.30").unwrap().chip, Chip::M8P);
    assert!(v("NEO-M8N", "18.00").unwrap_err().contains("NEO-M8N"));
    assert!(parse_version(&[0; 10]).is_err());
    assert!(Settings { place: Where::SurveyIn { min_s: 0, accuracy_m: 2.0 }, store: false }.check().is_err());
    assert!(Settings { place: Where::SurveyIn { min_s: 60, accuracy_m: f64::NAN }, store: false }.check().is_err());
    let mut c = crate::config::Config::default();
    let p = Position { name: "roof".into(), lat: 1.0, lon: 2.0, height: 3.0 };
    store_position(&mut c, p.clone()); store_position(&mut c, Position { height: 4.0, ..p });
    assert_eq!((positions(&c).len(), positions(&c)[0].height), (1, 4.0));
    assert!(remove_position(&mut c, "roof") && positions(&c).is_empty());
}

fn wait(b: &Base, f: impl Fn(&Status) -> bool) -> Status {
    let t = Instant::now();
    loop {
        let s = b.status();
        if f(&s) { return s; }
        assert!(t.elapsed() < Duration::from_secs(10), "{s:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn run(chip: Chip, set: Settings) -> (Status, sim::Told, usize) {
    let (port, told) = sim::spawn(chip, Duration::from_millis(50)).unwrap();
    let frames = Arc::new(Mutex::new(0usize));
    let n = frames.clone();
    let b = start(format!("tcp:127.0.0.1:{port}").parse().unwrap(), set, Box::new(move |_| *n.lock().unwrap() += 1)).unwrap();
    let s = wait(&b, |s| s.sending && s.rtcm.contains_key(&1074) && s.rtcm.contains_key(&1230));
    b.stop();
    let t = told.lock().unwrap().clone();
    let n = *frames.lock().unwrap();
    (s, t, n)
}

#[test]
fn survey_on_f9() {
    let (s, t, sent) = run(Chip::F9, Settings { place: Where::SurveyIn { min_s: 8, accuracy_m: 2.0 }, store: false });
    let v = s.survey.unwrap();
    assert!(v.valid && v.seconds >= 8 && v.accuracy_m <= 2.0, "{v:?}");
    let p = v.position.unwrap();
    assert!((p.lat + 35.36).abs() < 0.1 && (p.lon - 149.17).abs() < 0.1, "{p:?}");
    assert_eq!(s.sats, Some(17));
    assert!(sent > 5 && s.rtcm.contains_key(&1094) && s.bytes > 500);
    assert_eq!((t.keys[&0x20030001], t.keys[&0x40030010], t.keys[&0x40030011], t.keys[&0x10780004]), (1, 8, 20_000, 1));
    assert!(t.layers.iter().all(|l| *l == 1));
}

#[test]
fn fixed_on_m8p_and_stored() {
    let p = Position { name: String::new(), lat: -35.3632621, lon: 149.1652374, height: 603.0 };
    let (s, t, _) = run(Chip::M8P, Settings { place: Where::Fixed { position: p, accuracy_m: 0.02 }, store: true });
    assert!(!s.rtcm.contains_key(&1094) && s.survey.is_none());
    assert!(t.saved && t.tmode3[2] == 2 && t.rates[&(0xf5, 0x05)] == 5);
}

#[test]
fn refusal_ends_it() {
    let (port, told) = sim::spawn(Chip::F9, Duration::from_millis(50)).unwrap();
    told.lock().unwrap().refuse = true;
    let b = start(format!("tcp:127.0.0.1:{port}").parse().unwrap(), Settings { place: Where::SurveyIn { min_s: 8, accuracy_m: 2.0 }, store: false }, Box::new(|_| {})).unwrap();
    assert!(wait(&b, |s| s.failed).text.contains("refused"));
}
