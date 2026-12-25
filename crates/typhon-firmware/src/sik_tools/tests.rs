use super::*;
use crate::sik::{connect, BAUDS};
use crate::sik_boot::{flash, BootError, Firmware, Stage};
use crate::sim::{radio_firmware, RadioFault, SimRadio};

fn session(radio: &SimRadio) -> Session<SimRadio> {
    connect(radio.clone(), &BAUDS).unwrap()
}

fn normal(radio: &SimRadio) -> bool {
    let r = radio.state();
    !r.in_command_mode() && !r.reporting
}

#[test]
fn parses_reports() {
    let line = "[1] L/R RSSI: 217/199  L/R noise: 45/52 pkts: 9  txe=1 rxe=2 stx=3 srx=4 ecc=5/6 crce=0 temp=-3 dco=0";
    let r = LinkReport::parse(line).unwrap();
    assert_eq!((r.rssi, r.remote_rssi, r.noise, r.remote_noise), (217, 199, 45, 52));
    assert_eq!((r.packets, r.tx_errors, r.rx_errors, r.temperature), (9, 1, 2, Some(-3)));
    assert_eq!((r.serial_tx_overflow, r.serial_rx_overflow, r.corrected_errors, r.corrected_packets), (3, 4, 5, 6));
    let (a, b) = r.margins_db();
    assert!((a - 90.5).abs() < 0.1 && (b - 77.4).abs() < 0.1);
    assert_eq!(r.verdict(), Verdict::Good);
    assert_eq!(verdict(60, 40, 200, 40), Verdict::Fair.min(Verdict::Fair));
    assert_eq!(verdict(55, 40, 200, 40), Verdict::Weak);
    assert_eq!(verdict(200, 40, 0, 0), Verdict::NoLink);
    for junk in ["", "L/R RSSI: a/b", "L/R RSSI: 1/2 L/R noise: 3"] {
        assert_eq!(LinkReport::parse(junk), None, "{junk}");
    }
}

#[test]
fn watches_the_link_and_always_stops() {
    let radio = SimRadio::new();
    let mut s = session(&radio);
    assert_eq!(s.link_report(Side::Local).unwrap().rssi, 200);
    assert_eq!(s.link_report(Side::Remote).unwrap().rssi, 190);
    let mut seen = Vec::new();
    let n = s.watch_link(Duration::from_secs(5), &CancelToken::new(), &mut |r| seen.push(r.rssi)).unwrap();
    assert!((4..=5).contains(&n), "{n}");
    assert_eq!(seen.len(), n);
    assert!(!radio.state().reporting);
    drop(s);
    assert!(normal(&radio), "a dropped session leaves command mode");

    // Cancel from inside.
    let mut s = session(&radio);
    let cancel = CancelToken::new();
    let n = s.watch_link(Duration::from_secs(60), &cancel, &mut |_| cancel.cancel()).unwrap();
    assert_eq!(n, 1);
    assert!(!radio.state().reporting);
    s.exit().unwrap();

    // A panic while streaming.
    let r = radio.clone();
    let caught = std::panic::catch_unwind(move || {
        session(&r).watch_link(Duration::from_secs(5), &CancelToken::new(), &mut |_| panic!("boom"))
    });
    assert!(caught.is_err());
    assert!(normal(&radio), "a panic leaves command mode too");

    // Firmware without the stream.
    radio.state().ignored = Some("AT&T=RSSI".into());
    let mut s = session(&radio);
    let e = s.watch_link(Duration::from_secs(30), &CancelToken::new(), &mut |_| {}).unwrap_err();
    assert!(matches!(e, SikError::Timeout(_)), "{e}");
    drop(s);
    assert!(normal(&radio));
}

#[test]
fn checks_find_mistakes() {
    let radio = SimRadio::new();
    let mut s = session(&radio);
    let local = s.settings(Side::Local).unwrap();
    let info = s.info(Side::Local).unwrap();
    assert_eq!(describe(&info), "hm_trp board, 915 MHz, bootloader 1");
    let ok = check(&local, Some(&local), &info);
    assert_eq!(ok.len(), 1, "{ok:?}");
    assert_eq!(ok[0].text, LEGAL_NOTE);
    let bad = with_changes(&local, &[("NETID".into(), 3), ("MAVLINK".into(), 0), ("ECC".into(), 1), ("AIR_SPEED".into(), 8), ("TXPOWER".into(), 27), ("MIN_FREQ".into(), 500_000)]);
    let issues = check(&bad, Some(&local), &info);
    assert_eq!(issues[0].level, Level::Problem);
    let text: String = issues.iter().map(|i| i.text.as_str()).collect::<Vec<_>>().join("\n");
    for word in ["NETID differs", "AIR_SPEED differs", "ECC differs", "MAVLINK framing is off", "TXPOWER 27", "frequency limits", "halves", "depends on the country"] {
        assert!(text.contains(word), "{word}: {text}");
    }
    assert!(!text.to_lowercase().contains("is legal"));
    let upside = with_changes(&local, &[("MAX_FREQ".into(), 900_000)]);
    assert!(check(&upside, None, &info).iter().any(|i| i.text.contains("not below")));
    assert!(check(&local, None, &info)[0].text.contains("does not answer"));
}

#[test]
fn presets_and_pairing() {
    let radio = SimRadio::new();
    let mut s = session(&radio);
    let info = s.info(Side::Local).unwrap();
    let local = s.settings(Side::Local).unwrap();
    for p in PRESETS {
        let changes = p.changes(&local, &info);
        assert_eq!(changes.len(), 4);
        for (name, value) in &changes {
            let choices = crate::sik::setting_info(name).unwrap().choices;
            assert!(choices.contains(value), "{} {name}={value}", p.id);
        }
    }
    let changes = preset("long-range").unwrap().changes(&local, &info);
    let port = s.commit(&borrowed(&changes), &borrowed(&changes)).unwrap();
    {
        let r = radio.state();
        for r in [&r.local, r.remote.as_ref().unwrap()] {
            assert_eq!((r.saved[2].1, r.saved[5].1, r.reboots), (24, 1, 1));
        }
    }
    assert!(normal(&radio));

    let mut s = connect(port, &BAUDS).unwrap();
    let local = s.settings(Side::Local).unwrap();
    let id = random_netid(local.get("NETID")).unwrap();
    assert!(id != 25 && (1..500).contains(&id));
    let pair = pair_changes(&local, id);
    assert!(pair.iter().any(|c| c.0 == "AIR_SPEED" && c.1 == 24));
    assert!(!pair.iter().any(|c| c.0 == "TXPOWER" || c.0 == "SERIAL_SPEED"));
    radio.state().remote.as_mut().unwrap().registers[2].1 = 64;
    s.commit(&borrowed(&pair), &borrowed(&pair)).unwrap();
    let r = radio.state();
    let remote = r.remote.as_ref().unwrap();
    assert_eq!((r.local.saved[3].1, remote.saved[3].1, remote.saved[2].1), (id, id, 24));
}

#[test]
fn backups_load_as_differences() {
    let radio = SimRadio::new();
    radio.add_register("NODEID", 1, 2);
    let mut s = session(&radio);
    let info = s.info(Side::Local).unwrap();
    let local = s.settings(Side::Local).unwrap();
    let remote = s.settings(Side::Remote).unwrap();
    let backup = Backup::new(&info, Some(&local), Some(&remote));
    let text = backup.to_json();
    assert!(!text.contains("FORMAT\":"));
    assert_eq!(Backup::parse(&text).unwrap(), backup);
    assert!(plan(&backup, &local, Some(&remote), Target::Both).unwrap().is_empty());

    // The format of rfdtool.py.
    let old = r#"{"S0":{"name":"FORMAT","value":99},"S3":{"name":"NETID","value":42},"S16":{"name":"NODEID","value":2},"S9":{"name":"BOGUS","value":1}}"#;
    let old = Backup::parse(old).unwrap();
    assert_eq!(old.local.as_ref().unwrap().len(), 3);
    assert!(old.remote.is_none());
    let p = plan(&old, &local, Some(&remote), Target::Both).unwrap();
    assert_eq!(p.lines(), ["This radio: NETID 25 -> 42", "Other radio: NETID 25 -> 42"], "{p:?}");
    assert!(p.skipped.iter().any(|s| s.starts_with("BOGUS")));
    assert!(p.skipped.iter().any(|s| s.starts_with("NODEID")), "{p:?}");
    // For this radio alone the node number would collide with the other one.
    let p = plan(&old, &local, Some(&remote), Target::Local).unwrap();
    assert_eq!(p.local.len(), 1, "{p:?}");
    assert!(plan(&old, &local, None, Target::Remote).is_err());

    for bad in ["", "[]", "{}", r#"{"a":1}"#, r#"{"format":"typhon-sik-settings","version":2}"#,
        r#"{"format":"typhon-sik-settings","version":1,"local":{"NETID":-1}}"#,
        r#"{"format":"typhon-sik-settings","version":1,"local":{"NET ID":1}}"#,
        r#"{"S3":{"name":"NETID","value":1e40}}"#] {
        assert!(Backup::parse(bad).is_err(), "{bad}");
    }
    assert!(Backup::parse(&" ".repeat(70_000)).is_err());
}

#[test]
fn factory_defaults() {
    let radio = SimRadio::new();
    session(&radio).commit(&[("NETID", 7)], &[("NETID", 7)]).unwrap();
    session(&radio).factory_defaults(true).unwrap();
    let r = radio.state();
    assert_eq!(r.local.saved[3].1, 25);
    assert_eq!(r.remote.as_ref().unwrap().saved[3].1, 25);
    assert!(r.commands.iter().any(|c| c == "RT&W"));
    drop(r);
    assert!(normal(&radio));
    radio.state().remote = None;
    let before = radio.state().local.reboots;
    assert!(session(&radio).factory_defaults(true).is_err());
    assert_eq!(radio.state().local.reboots, before);
    assert!(normal(&radio));
}

#[test]
fn sets_the_same_secret_key_on_both() {
    let radio = SimRadio::new().with_encryption();
    let old = radio.state().local.key.clone();
    session(&radio).set_encryption(1, true).unwrap();
    {
        let r = radio.state();
        let remote = r.remote.as_ref().unwrap();
        assert_eq!(r.local.saved_key, remote.saved_key);
        assert_ne!(r.local.saved_key, old);
        assert_eq!(r.local.saved.last().unwrap().1, 1);
        assert_eq!(remote.saved.last().unwrap().1, 1);
    }
    let first = radio.state().local.saved_key.clone();
    session(&radio).set_encryption(2, true).unwrap();
    assert_ne!(radio.state().local.saved_key[..32], first[..32]);
    session(&radio).set_encryption(0, true).unwrap();
    assert_eq!(radio.state().local.saved.last().unwrap().1, 0);

    // The local radio does not take the key: nothing changes, and the key is in no message.
    let saved = radio.state().remote.clone().unwrap();
    radio.state().stuck_register = Some((Side::Local, 16));
    let e = session(&radio).set_encryption(1, true).unwrap_err();
    assert!(matches!(e, SikError::NotApplied { .. }), "{e}");
    let remote = radio.state().remote.clone().unwrap();
    assert_eq!((remote.saved, remote.saved_key), (saved.saved, saved.saved_key), "{e}");
    let text = format!("{e} {e:?}");
    assert!(!text.contains(&radio.state().remote.as_ref().unwrap().key[..16]), "{text}");
    assert!(normal(&radio));
    let e = session(&SimRadio::new()).set_encryption(1, true).unwrap_err();
    assert!(matches!(e, SikError::NoEncryption), "{e}");
}

#[test]
fn key_never_appears_in_errors() {
    let radio = SimRadio::new();
    let e = session(&radio).command("AT&E=DEADBEEF", Side::Local, true).unwrap_err();
    assert_eq!(e.to_string(), "the radio refused AT&E=<key>");
}

fn firmware(name: &str, banked: bool) -> Firmware {
    Firmware::from_bytes(name.into(), radio_firmware(3000, banked).as_bytes()).unwrap()
}

fn update(radio: &SimRadio, fw: &Firmware) -> Result<crate::sik_boot::FlashReport, crate::sik_boot::FlashError> {
    flash(radio.clone(), fw, &BAUDS, &mut |_, _| {}, &CancelToken::new())
}

#[test]
fn updates_firmware() {
    let radio = SimRadio::new();
    let mut stages = Vec::new();
    let report = flash(radio.clone(), &firmware("radio~hm_trp.ihx", false), &BAUDS, &mut |s, f| stages.push((s, f)), &CancelToken::new()).unwrap();
    assert_eq!(report.board.name, "hm_trp");
    assert_eq!(report.version.as_deref(), Some("SiK 2.2 on HM-TRP"));
    assert!(stages.contains(&(Stage::Writing, 1.0)) && stages.contains(&(Stage::Checking, 1.0)));
    let r = radio.state();
    assert!(!r.boot.active && r.boot.erases == 1);
    assert_eq!(r.boot.flash[0x401], 1);
    drop(r);
    assert!(normal(&radio));

    // Banked radios take three address bytes.
    let banked = SimRadio::new();
    banked.state().board = 0x82;
    update(&banked, &firmware("radio~rfd900p.ihx", true)).unwrap();
    assert_eq!(banked.state().boot.flash[0x1_8001], 1);
}

#[test]
fn refuses_wrong_files_before_touching_the_radio() {
    let radio = SimRadio::new();
    for (name, banked, what) in [
        ("radio~rfd900p.ihx", false, "rfd900p"),
        ("radio~rfd900pe.ihx", false, "rfd900pe"),
        ("new.ihx", true, "banked"),
        ("radio-hm_trp-433.ihx", false, "433"),
    ] {
        let e = update(&radio, &firmware(name, banked)).unwrap_err();
        assert!(matches!(e.cause, BootError::WrongFile(_)) && !e.in_bootloader, "{e}");
        assert!(e.to_string().contains(what), "{e}");
    }
    radio.state().board = 0x99;
    let e = update(&radio, &firmware("x.ihx", false)).unwrap_err();
    assert!(matches!(e.cause, BootError::Unsupported(_)), "{e}");
    radio.state().board = 0x4e;
    radio.state().version = "RFD SiK 3.57 on RFD900X2".into();
    let e = update(&radio, &firmware("x.ihx", false)).unwrap_err();
    assert!(e.to_string().contains("maker's tool"), "{e}");
    // Overwriting the bootloader is never right.
    let low = format!("{}\n{}\n", crate::ihex::record(0, 0, &[1, 2]), crate::ihex::record(0, 1, &[]));
    let low = Firmware::from_bytes("x.ihx".into(), low.as_bytes()).unwrap();
    assert!(low.check(0x4e, None).is_err());
    assert_eq!(radio.state().boot.erases, 0);
    assert!(!radio.state().commands.iter().any(|c| c == "AT&UPDATE"));
    assert!(normal(&radio));
    assert!(Firmware::from_bytes("x.bin".into(), b"\x7fELF").is_err());

    // Cancelled before the bootloader is entered.
    radio.state().version = "SiK 2.2 on HM-TRP".into();
    let cancel = CancelToken::new();
    cancel.cancel();
    let e = flash(radio.clone(), &firmware("x.ihx", false), &BAUDS, &mut |_, _| {}, &cancel).unwrap_err();
    assert!(matches!(e.cause, BootError::Cancelled) && !e.in_bootloader);
    assert!(normal(&radio));
}

#[test]
fn survives_failed_updates() {
    let fw = firmware("radio~hm_trp.ihx", false);
    for fault in [
        RadioFault::PowerLossAtBlock(20),
        RadioFault::SilentAtBlock(3),
        RadioFault::CorruptByte(0x500),
        RadioFault::EraseFails,
    ] {
        let radio = SimRadio::new();
        radio.state().boot.fault = Some(fault);
        let e = update(&radio, &fw).unwrap_err();
        assert!(e.in_bootloader, "{fault:?}: {e}");
        assert!(e.to_string().contains("run the update once more"), "{e}");
        match fault {
            RadioFault::CorruptByte(a) => assert!(matches!(e.cause, BootError::Verify(x) if x == a), "{e}"),
            RadioFault::PowerLossAtBlock(_) => assert!(matches!(e.cause, BootError::Port(_)), "{e}"),
            _ => assert!(matches!(e.cause, BootError::Lost(_)), "{e}"),
        }
        assert!(radio.state().boot.active);
        radio.state().plugged_in = true;
        assert!(crate::sik_boot::is_waiting(&mut radio.clone()).unwrap());
        // Plug it in again and repeat.
        radio.state().plugged_in = true;
        radio.state().boot.fault = None;
        update(&radio, &fw).unwrap();
        assert!(!radio.state().boot.active);
        assert!(normal(&radio));
    }

    let radio = SimRadio::new();
    radio.state().boot.fault = Some(RadioFault::NoBootloader);
    let e = update(&radio, &fw).unwrap_err();
    assert!(matches!(e.cause, BootError::NoBootloader), "{e}");

    // A radio already waiting, offered a file for another board: it is told to start again.
    let radio = SimRadio::new();
    radio.state().boot.active = true;
    let e = update(&radio, &firmware("radio~rfd900a.ihx", false)).unwrap_err();
    assert!(matches!(e.cause, BootError::WrongFile(_)) && e.in_bootloader, "{e}");
    assert_eq!(radio.state().boot.erases, 0);
    assert!(!radio.state().boot.active);

    // An image without the start mark.
    let radio = SimRadio::new();
    let text = format!("{}\n{}\n", crate::ihex::record(0x400, 0, &[1, 2]), crate::ihex::record(0, 1, &[]));
    let part = Firmware::from_bytes("x.ihx".into(), text.as_bytes()).unwrap();
    let e = update(&radio, &part).unwrap_err();
    assert!(matches!(e.cause, BootError::DidNotStart), "{e}");
}
