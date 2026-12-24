//! Tests on synthetic logs.

use std::collections::HashMap;

use typhon_logs::*;

#[derive(Clone)]
enum V {
    I(i64),
    F(f64),
    S(&'static str),
    A([i16; 32]),
}
use V::*;

/// Writes a log like AP_Logger does.
struct Writer {
    out: Vec<u8>,
    formats: HashMap<&'static str, (u8, &'static str)>,
}

fn size(c: char) -> usize {
    match c {
        'a' | 'Z' => 64,
        'b' | 'B' | 'M' => 1,
        'h' | 'H' | 'c' | 'C' | 'g' => 2,
        'i' | 'I' | 'f' | 'n' | 'e' | 'E' | 'L' => 4,
        'N' => 16,
        _ => 8,
    }
}

impl Writer {
    fn new() -> Writer {
        let mut w = Writer {
            out: Vec::new(),
            formats: HashMap::from([("FMT", (128, "BBnNZ"))]),
        };
        w.format(
            129,
            "FMTU",
            "QBNN",
            "TimeUS,FmtType,UnitIds,MultIds",
            "s---",
            "F---",
        );
        w.format(130, "UNIT", "QbZ", "TimeUS,Id,Label", "s--", "F--");
        w.format(131, "MULT", "Qbd", "TimeUS,Id,Mult", "s--", "F--");
        w.put("UNIT", &[I(0), I('q' as i64), S("furlong")]);
        w
    }

    fn format(
        &mut self,
        id: u8,
        name: &'static str,
        format: &'static str,
        columns: &'static str,
        units: &'static str,
        mults: &'static str,
    ) {
        self.formats.insert(name, (id, format));
        let length = 3 + format.chars().map(size).sum::<usize>();
        self.put(
            "FMT",
            &[
                I(id as i64),
                I(length as i64),
                S(name),
                S(format),
                S(columns),
            ],
        );
        if self.formats.contains_key("FMTU") {
            self.put("FMTU", &[I(0), I(id as i64), S(units), S(mults)]);
        }
    }

    fn put(&mut self, name: &str, values: &[V]) {
        let (id, format) = self.formats[name];
        self.out.extend([0xA3, 0x95, id]);
        assert_eq!(format.len(), values.len(), "{name}");
        for (c, v) in format.chars().zip(values) {
            let n = size(c);
            match v {
                I(v) if c == 'f' => self.out.extend((*v as f32).to_le_bytes()),
                I(v) => self.out.extend(&v.to_le_bytes()[..n]),
                F(v) if c == 'd' => self.out.extend(v.to_le_bytes()),
                F(v) => self.out.extend((*v as f32).to_le_bytes()),
                S(s) => {
                    let mut b = s.as_bytes().to_vec();
                    b.resize(n, 0);
                    self.out.extend(b);
                }
                A(a) => a.iter().for_each(|v| self.out.extend(v.to_le_bytes())),
            }
        }
    }

    fn open(&self) -> DataflashLog {
        DataflashLog::from_bytes(self.out.clone()).unwrap()
    }
}

const SEC: i64 = 1_000_000;

/// A quadcopter flight of 60 s: armed at 10 s, flying from 12 s to 58 s, disarmed at 59 s.
fn flight(edit: impl Fn(&mut Flight)) -> Writer {
    let mut f = Flight::default();
    edit(&mut f);
    let mut w = Writer::new();
    w.format(
        140,
        "PARM",
        "QNff",
        "TimeUS,Name,Value,Default",
        "s---",
        "F---",
    );
    w.format(141, "MSG", "QBBZ", "TimeUS,ID,Seq,Message", "s---", "F---");
    w.format(
        142,
        "MODE",
        "QMBB",
        "TimeUS,Mode,ModeNum,Rsn",
        "s---",
        "F---",
    );
    w.format(143, "EV", "QB", "TimeUS,Id", "s-", "F-");
    w.format(144, "ERR", "QBB", "TimeUS,Subsys,ECode", "s--", "F--");
    w.format(
        145,
        "GPS",
        "QBBIHBcLLef",
        "TimeUS,I,Status,GMS,GWk,NSats,HDop,Lat,Lng,Alt,Spd",
        "s#-s-S-DUmn",
        "F--C-0BGGB0",
    );
    w.format(
        146,
        "ATT",
        "Qffff",
        "TimeUS,DesRoll,Roll,DesPitch,Pitch",
        "sdddd",
        "F0000",
    );
    w.format(
        147,
        "VIBE",
        "QBfffI",
        "TimeUS,IMU,VibeX,VibeY,VibeZ,Clip",
        "s#ooo-",
        "F-000-",
    );
    w.format(
        148,
        "MAG",
        "QBhhhhhh",
        "TimeUS,I,MagX,MagY,MagZ,OfsX,OfsY,OfsZ",
        "s#GGGGGG",
        "F-CCCCCC",
    );
    w.format(
        149,
        "BAT",
        "QBfff",
        "TimeUS,Inst,Volt,VoltR,Curr",
        "s#vvA",
        "F-000",
    );
    w.format(
        150,
        "XKF4",
        "Qbcccccb",
        "TimeUS,C,SV,SP,SH,SM,SVT,PI",
        "s#------",
        "F-------",
    );
    w.format(151, "RCOU", "QHHHH", "TimeUS,C1,C2,C3,C4", "sYYYY", "F----");
    w.format(152, "CTUN", "Qff", "TimeUS,ThO,Alt", "s-m", "F-0");
    w.format(153, "DSF", "QI", "TimeUS,Dp", "s-", "F-");
    w.put(
        "MSG",
        &[I(SEC), I(1), I(0), S("ArduCopter V4.6.2 (deadbeef)")],
    );
    w.put(
        "MSG",
        &[
            I(SEC),
            I(2),
            I(0),
            S("PreArm: a reason that is so long that the text has to be cut in "),
        ],
    );
    w.put("MSG", &[I(SEC), I(2), I(1), S("two, or three")]);
    for (n, v) in [
        ("BATT_LOW_VOLT", 14.0),
        ("BATT_CRT_VOLT", 13.0),
        ("FRAME_CLASS", 1.0),
        ("RTL_ALT", 1500.0),
    ] {
        w.put("PARM", &[I(SEC), S(n), F(v), F(0.0)]);
    }
    w.put("MODE", &[I(SEC), I(0), I(0), I(26)]);
    for i in 0..(f.end * 10.0) as i64 {
        let t = i as f64 * 0.1;
        let us = SEC + i * SEC / 10;
        match i {
            90 => w.put("EV", &[I(us), I(10)]),
            110 => w.put("EV", &[I(us), I(28)]),
            200 => w.put("MODE", &[I(us), I(5), I(5), I(1)]),
            300 => w.put("PARM", &[I(us), S("RTL_ALT"), F(2000.0), F(0.0)]),
            301 => w.put("PARM", &[I(us), S("FRAME_CLASS"), F(1.0), F(0.0)]),
            570 => w.put("EV", &[I(us), I(18)]),
            580 => w.put("EV", &[I(us), I(11)]),
            _ => {}
        }
        if let Some((_, s, e)) = f.errors.iter().find(|e| e.0 == i) {
            w.put("ERR", &[I(us), I(*s), I(*e)]);
        }
        let flying = (110..570).contains(&i);
        let throttle = if flying {
            0.4 + 0.2 * (t * 0.5).sin()
        } else {
            0.0
        };
        let near_30 = (300..320).contains(&i);
        let sats = if near_30 { f.sats } else { 16 };
        w.put(
            "GPS",
            &[
                I(us),
                I(0),
                I(if near_30 { f.fix } else { 3 }),
                I(259_200_000 + i * 100),
                I(2400),
                I(sats),
                I(80),
                I(-353_632_621),
                I(1_491_652_374 + i * 10),
                I(58_400),
                F(1.0),
            ],
        );
        w.put(
            "ATT",
            &[
                I(us),
                F(5.0),
                F(if near_30 { 5.0 + f.roll_error } else { 5.5 }),
                F(-2.0),
                F(-2.2),
            ],
        );
        for imu in 0..2 {
            let vibe = if imu == 1 { f.vibe } else { 8.0 };
            w.put(
                "VIBE",
                &[
                    I(us),
                    I(imu),
                    F(5.0),
                    F(6.0),
                    F(vibe),
                    I(if imu == 1 { i * f.clips } else { 0 }),
                ],
            );
        }
        let field = 400.0 * (1.0 + f.interference * (throttle - 0.2).max(0.0) / 0.4);
        w.put(
            "MAG",
            &[
                I(us),
                I(0),
                I((field * 0.6) as i64),
                I(0),
                I((field * 0.8) as i64),
                I(f.offset),
                I(0),
                I(0),
            ],
        );
        w.put(
            "BAT",
            &[
                I(us),
                I(0),
                F(if near_30 { f.volts } else { 15.5 }),
                F(16.0),
                F(12.5),
            ],
        );
        for core in 0..2 {
            w.put(
                "XKF4",
                &[
                    I(us),
                    I(core),
                    I(20),
                    I(10),
                    I(15),
                    I(if near_30 && core == f.bad_core {
                        150
                    } else {
                        12
                    }),
                    I(0),
                    I(0),
                ],
            );
        }
        w.put(
            "RCOU",
            &[I(us), I(1500 + f.motor), I(1500), I(1510), I(1490)],
        );
        w.put(
            "CTUN",
            &[I(us), F(throttle), F(if flying { 20.0 } else { 0.1 })],
        );
        if i % 10 == 0 {
            w.put("DSF", &[I(us), I(if i >= 300 { f.dropped } else { 0 })]);
        }
    }
    w
}

struct Flight {
    end: f64,
    vibe: f64,
    clips: i64,
    interference: f64,
    offset: i64,
    sats: i64,
    fix: i64,
    volts: f64,
    bad_core: i64,
    motor: i64,
    roll_error: f64,
    dropped: i64,
    errors: Vec<(i64, i64, i64)>,
}

impl Default for Flight {
    fn default() -> Self {
        Flight {
            end: 60.0,
            vibe: 10.0,
            clips: 0,
            interference: 0.0,
            offset: 50,
            sats: 16,
            fix: 3,
            volts: 15.5,
            bad_core: -1,
            motor: 0,
            roll_error: 0.5,
            dropped: 0,
            errors: vec![],
        }
    }
}

fn status(edit: impl Fn(&mut Flight), check: &str) -> Status {
    let checks = flight(edit).open().analyze();
    checks
        .iter()
        .find(|c| c.name == check)
        .unwrap_or_else(|| panic!("no check {check}"))
        .status
}

#[test]
fn every_format_character() {
    let mut w = Writer::new();
    // The format string of a message has at most 16 characters.
    w.format(199, "TXT", "QanNZ", "TimeUS,a,n,N,Z", "s----", "F----");
    w.format(
        200,
        "NUM",
        "QbBhHiIfdcCeELMg",
        "TimeUS,b,B,h,H,i,I,f,d,c,C,e,E,L,M,g",
        "s---------------",
        "F---------------",
    );
    w.format(198, "BIG", "q", "q", "-", "-");
    let mut array = [0i16; 32];
    array[1] = -300;
    w.put(
        "TXT",
        &[
            I(1_500_000),
            A(array),
            S("abcd"),
            S("sixteen chars ok"),
            S("text"),
        ],
    );
    w.put(
        "NUM",
        &[
            I(1_500_000),
            I(-5),
            I(250),
            I(-30000),
            I(60000),
            I(-2_000_000_000),
            I(4_000_000_000),
            F(1.5),
            F(-2.25),
            I(-1234),
            I(65000),
            I(-123_456),
            I(4_000_000_000),
            I(-353_632_621),
            I(6),
            I(0x3800),
        ],
    );
    w.put("BIG", &[I(-9_007_199_254_740_993)]);
    let log = w.open();
    let row = log.rows("NUM", None).next().unwrap();
    assert_eq!(row.time(), Some(1.5));
    let num = |f: &str| row.get(f).unwrap().as_f64().unwrap();
    for (f, want) in [
        ("b", -5.0),
        ("B", 250.0),
        ("h", -30000.0),
        ("H", 60000.0),
        ("i", -2e9),
        ("I", 4e9),
        ("f", 1.5),
        ("d", -2.25),
        ("c", -12.34),
        ("C", 650.0),
        ("e", -1234.56),
        ("E", 4e7),
        ("L", -35.3632621),
        ("M", 6.0),
        ("g", 0.5),
    ] {
        assert_eq!(num(f), want, "{f}");
    }
    assert_eq!(
        log.rows("BIG", None).next().unwrap().get("q"),
        Some(Value::Int(-9_007_199_254_740_993))
    );
    let row = log.rows("TXT", None).next().unwrap();
    assert_eq!(row.get("a"), Some(Value::Array(array.to_vec())));
    assert_eq!(row.get("n").unwrap().as_str(), Some("abcd"));
    assert_eq!(row.get("N").unwrap().as_str(), Some("sixteen chars ok"));
    assert_eq!(row.get("Z").unwrap().as_str(), Some("text"));
    assert!(matches!(
        log.series("TXT", None, "Z"),
        Err(Error::NotNumeric { .. })
    ));
}

#[test]
fn units_multipliers_and_instances() {
    let mut w = Writer::new();
    w.format(
        201,
        "SENS",
        "QBhHf",
        "TimeUS,I,Mag,Rpm,Nan",
        "s#Gqm",
        "F-CB0",
    );
    for i in 0..10 {
        w.put(
            "SENS",
            &[
                I(i * SEC),
                I(i % 2),
                I(i * 100),
                I(250),
                F(if i < 4 { f64::NAN } else { 1.0 }),
            ],
        );
    }
    let log = w.open();
    let info = log.message_info("SENS").unwrap();
    assert_eq!(info.instances, [(0, 5), (1, 5)]);
    assert_eq!(info.instance_field.as_deref(), Some("I"));
    assert_eq!(info.fields[2].unit.as_deref(), Some("Gauss"));
    assert_eq!(info.fields[3].unit.as_deref(), Some("furlong"));
    assert_eq!(
        log.series("SENS", Some(1), "Mag").unwrap(),
        [(1.0, 0.1), (3.0, 0.3), (5.0, 0.5), (7.0, 0.7), (9.0, 0.9)]
    );
    assert_eq!(log.series("SENS", None, "Mag").unwrap()[1], (2.0, 0.2));
    assert_eq!(log.series("SENS", Some(0), "Rpm").unwrap()[0].1, 2.5);
    assert_eq!(log.series("SENS", Some(0), "Nan").unwrap().len(), 3);
    assert!(matches!(
        log.series("SENS", Some(7), "Mag"),
        Err(Error::UnknownInstance { .. })
    ));
    assert!(matches!(
        log.series("SENS", None, "Nope"),
        Err(Error::UnknownField { .. })
    ));
    assert!(matches!(
        log.series("NOPE", None, "x"),
        Err(Error::UnknownMessage(_))
    ));
    assert!(matches!(
        log.series("FMT", None, "Length"),
        Err(Error::NoTime(_))
    ));
}

#[test]
fn redefined_format_keeps_old_messages() {
    let mut w = Writer::new();
    w.format(202, "OLD", "QH", "TimeUS,A", "s-", "F-");
    w.put("OLD", &[I(SEC), I(7)]);
    w.format(202, "NEW", "QIH", "TimeUS,X,A", "s--", "F--");
    w.put("NEW", &[I(2 * SEC), I(1), I(8)]);
    let log = w.open();
    assert_eq!(log.skipped_bytes(), 0);
    assert_eq!(log.series("OLD", None, "A").unwrap(), [(1.0, 7.0)]);
    assert_eq!(log.series("NEW", None, "A").unwrap(), [(2.0, 8.0)]);
}

#[test]
fn metadata() {
    let w = flight(|f| f.errors = vec![(250, 5, 1), (260, 5, 0), (400, 10, 3)]);
    let log = w.open();
    assert_eq!(log.vehicle(), Some(Vehicle::Copter));
    assert_eq!(log.firmware().unwrap(), "ArduCopter V4.6.2 (deadbeef)");
    let modes: Vec<_> = log
        .modes()
        .into_iter()
        .map(|m| (m.time.unwrap(), m.name, m.reason.unwrap()))
        .collect();
    assert_eq!(
        modes,
        [
            (1.0, "STABILIZE".into(), "Initialised"),
            (21.0, "LOITER".to_string(), "RC command")
        ]
    );
    assert_eq!(log.param("RTL_ALT"), Some(2000.0));
    let changes = log.param_changes();
    assert_eq!(changes.len(), 1);
    assert_eq!(
        (
            changes[0].name.as_str(),
            changes[0].old,
            changes[0].new,
            changes[0].time
        ),
        ("RTL_ALT", 1500.0, 2000.0, Some(31.0))
    );
    assert_eq!(log.params().len(), 4);
    assert_eq!(
        log.messages()[1].text,
        "PreArm: a reason that is so long that the text has to be cut in two, or three"
    );
    assert_eq!(log.armed_periods().unwrap(), [(10.0, 59.0)]);
    assert_eq!(log.flight_periods().unwrap(), [(12.0, 58.0)]);
    assert_eq!(log.events()[0].name, "Armed");
    let errors: Vec<_> = log
        .errors()
        .into_iter()
        .map(|e| (e.subsystem_name, e.description, e.resolved))
        .collect();
    assert_eq!(
        errors[0],
        ("Failsafe radio".into(), "Triggered".into(), false)
    );
    assert!(errors[1].2);
    assert_eq!(errors[2].1, "Could not enter mode AUTO");
    let track = log.gps_track(None);
    assert_eq!(track.len(), 600);
    assert_eq!(
        (track[0].lat, track[0].lon, track[0].alt),
        (-35.3632621, 149.1652374, Some(584.0))
    );
    // GPS week 2400 began on 2026-01-04, 259200 s is three days, minus 18 leap seconds; the fix came at 1 s.
    assert_eq!(log.boot_utc(), Some(1_767_744_000.0 - 18.0 - 1.0));
    assert_eq!(log.time_reversals(), 0);
}

#[test]
fn expressions_on_a_log() {
    let log = flight(|_| {}).open();
    let error = log.eval("ATT.Roll - ATT.DesRoll").unwrap();
    assert_eq!(error.len(), 600);
    assert!(error.iter().all(|e| (e.1 - 0.5).abs() < 1e-6));
    let field = log
        .eval("1000*sqrt(MAG[0].MagX^2+MAG[0].MagY^2+MAG[0].MagZ^2)")
        .unwrap();
    assert!((field[0].1 - 400.0).abs() < 1.0);
    // DSF is logged at a tenth of the rate, so it is interpolated and its end limits the result.
    assert_eq!(log.eval("ATT.Roll*0 + DSF.Dp").unwrap().len(), 591);
    assert!(log.eval("ATT.Roll / 0").unwrap().is_empty());
    assert!(log.eval("ATT.Rol").is_err());
    assert!(log.eval("1+1").is_err());
}

#[test]
fn analysis_of_a_good_flight() {
    let checks = flight(|_| {}).open().analyze();
    for c in &checks {
        let want = if c.name == "Pre-arm checks" {
            Status::Warn
        } else {
            Status::Pass
        };
        assert_eq!(c.status, want, "{c:?}");
    }
    assert_eq!(checks.len(), 11);
}

#[test]
fn analysis_finds_faults() {
    use Status::*;
    type Case = (&'static str, Box<dyn Fn(&mut Flight)>, Status);
    let cases: Vec<Case> = vec![
        ("Vibration", Box::new(|f| f.vibe = 40.0), Warn),
        ("Vibration", Box::new(|f| f.vibe = 70.0), Fail),
        ("Vibration", Box::new(|f| f.clips = 1), Warn),
        ("Compass", Box::new(|f| f.interference = 0.6), Warn),
        ("Compass", Box::new(|f| f.interference = 1.5), Fail),
        ("Compass", Box::new(|f| f.offset = 700), Warn),
        ("Compass", Box::new(|f| f.offset = 1900), Fail),
        ("GPS", Box::new(|f| f.sats = 9), Warn),
        ("GPS", Box::new(|f| f.sats = 3), Fail),
        ("GPS", Box::new(|f| f.fix = 1), Fail),
        ("GPS", Box::new(|f| f.errors = vec![(300, 11, 2)]), Fail),
        ("Battery", Box::new(|f| f.volts = 13.9), Warn),
        ("Battery", Box::new(|f| f.volts = 12.5), Fail),
        ("Log end", Box::new(|f| f.end = 40.0), Fail),
        ("Log end", Box::new(|f| f.end = 57.5), Warn),
        ("EKF", Box::new(|f| f.bad_core = 0), Fail),
        ("EKF", Box::new(|f| f.bad_core = 1), Pass),
        ("EKF", Box::new(|f| f.errors = vec![(300, 16, 2)]), Fail),
        ("Motor balance", Box::new(|f| f.motor = 100), Warn),
        ("Motor balance", Box::new(|f| f.motor = 200), Fail),
        ("Attitude tracking", Box::new(|f| f.roll_error = 20.0), Warn),
        ("Attitude tracking", Box::new(|f| f.roll_error = 45.0), Fail),
        (
            "Failsafes and errors",
            Box::new(|f| f.errors = vec![(300, 6, 1)]),
            Fail,
        ),
        (
            "Failsafes and errors",
            Box::new(|f| f.errors = vec![(300, 6, 0)]),
            Pass,
        ),
        ("Log dropouts", Box::new(|f| f.dropped = 3), Warn),
        ("Log dropouts", Box::new(|f| f.dropped = 3000), Fail),
    ];
    for (i, (name, edit, want)) in cases.iter().enumerate() {
        assert_eq!(status(edit, name), *want, "case {i}: {name}");
    }
}

#[test]
fn analysis_without_data() {
    let mut w = Writer::new();
    w.format(203, "FOO", "QB", "TimeUS,X", "s-", "F-");
    w.put("FOO", &[I(SEC), I(1)]);
    let checks = w.open().analyze();
    let applicable: Vec<_> = checks
        .iter()
        .filter(|c| c.status != Status::NotApplicable)
        .map(|c| c.name)
        .collect();
    assert_eq!(applicable, ["Failsafes and errors", "Log dropouts"]);
}

#[test]
fn csv() {
    let mut w = Writer::new();
    w.format(
        204,
        "ROW",
        "QBchfZ",
        "TimeUS,I,C,Mag,F,Text",
        "s#-G--",
        "F--C--",
    );
    w.put(
        "ROW",
        &[I(1_000_001), I(0), I(-125), I(1234), F(0.1), S("a,\"b\"")],
    );
    w.put(
        "ROW",
        &[I(1_000_002), I(1), I(7), I(5), F(f64::NAN), S("x")],
    );
    let log = w.open();
    let mut out = Vec::new();
    log.write_csv("ROW", None, &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert_eq!(text, "TimeUS,I,C,Mag,F,Text\n1000001,0,-1.25,1.234,0.1,\"a,\"\"b\"\"\"\n1000002,1,0.07,0.005,,x\n");
    let mut out = Vec::new();
    log.write_csv("ROW", Some(1), &mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap().lines().count(), 2);
    assert!(log.write_csv("ROW", Some(9), &mut Vec::new()).is_err());
}

#[test]
fn text_log() {
    let text = "\
FMT, 128, 89, FMT, BBnNZ, Type,Length,Name,Format,Columns
FMT, 129, 44, FMTU, QBNN, TimeUS,FmtType,UnitIds,MultIds
FMT, 140, 80, GPS, QBBIHBcLLe, TimeUS,I,Status,GMS,GWk,NSats,HDop,Lat,Lng,Alt
FMT, 141, 75, MSG, QZ, TimeUS,Message
FMT, 142, 20, MODE, QMBB, TimeUS,Mode,ModeNum,Rsn
FMT, 143, 20, MAG, Qh, TimeUS,MagX
FMTU, 1, 140, s#-s-S-DUm, F--C-0BGGB
FMTU, 1, 143, sG, FC
GPS, 2000000, 1, 3, 1000, 2400, 14, 0.8, -35.3632621, 149.1652374, 584.1
this is not a message
MAG, 2000000, 250
MSG, 2500000, ArduPlane V4.5.1, with, commas
MODE, 3000000, FBWA, 5, 1\r
GPS, 4000000, 1, 3, 3000, 24";
    let log = DataflashLog::from_bytes(text.as_bytes().to_vec()).unwrap();
    assert_eq!(log.kind(), LogKind::Text);
    assert_eq!(log.skipped_bytes(), 22);
    assert_eq!(log.vehicle(), Some(Vehicle::Plane));
    assert_eq!(log.messages()[0].text, "ArduPlane V4.5.1, with, commas");
    // Legacy scaling is already in the text, multipliers are not.
    assert_eq!(log.series("GPS", Some(1), "HDop").unwrap(), [(2.0, 0.8)]);
    assert_eq!(log.series("MAG", None, "MagX").unwrap(), [(2.0, 0.25)]);
    assert_eq!(log.gps_track(None)[0].lat, -35.3632621);
    assert_eq!(log.modes()[0].name, "FLY_BY_WIRE_A");
    assert_eq!(log.modes()[0].reason_code, Some(1));
    assert_eq!(log.time_range(), Some((1e-6, 4.0)));
}

/// 1 kHz batches with a 100 Hz tone on X, as the batch sampler writes them.
fn batches(drop_block: bool) -> Writer {
    let mut w = Writer::new();
    w.format(
        205,
        "ISBH",
        "QHBBHHQf",
        "TimeUS,N,type,instance,mul,smp_cnt,SampleUS,smp_rate",
        "s-----sz",
        "F-----F-",
    );
    w.format(
        206,
        "ISBD",
        "QHHaaa",
        "TimeUS,N,seqno,x,y,z",
        "s--ooo",
        "F--???",
    );
    for n in 0..4i64 {
        // Type 0 is the accelerometer and must be ignored.
        w.put(
            "ISBH",
            &[
                I(n * SEC),
                I(n),
                I(n % 2),
                I(0),
                I(1000),
                I(1024),
                I(n * SEC),
                F(1000.0),
            ],
        );
        for block in 0..32 {
            if drop_block && block == 5 {
                continue;
            }
            let x = std::array::from_fn(|i| {
                ((((block * 32 + i as i64) as f64) * 0.1 * std::f64::consts::TAU).sin() * 100.0)
                    as i16
            });
            w.put(
                "ISBD",
                &[I(n * SEC), I(n), I(block), A(x), A([0; 32]), A([0; 32])],
            );
        }
    }
    w
}

#[test]
fn batch_spectrum() {
    let s = batches(false)
        .open()
        .gyro_spectrum(&SpectrumOptions::default())
        .unwrap();
    assert_eq!(s.len(), 1);
    assert_eq!(
        (
            s[0].source,
            s[0].instance,
            s[0].windows,
            s[0].sample_rate_hz
        ),
        (GyroSource::Batch, 0, 2, 1000.0)
    );
    let peak = s[0].peaks(0, 5.0, 1)[0];
    assert!((peak.frequency_hz - 100.0).abs() < 1.0, "{peak:?}");
    // 0.1 rad/s amplitude: variance 0.005 (rad/s)^2.
    let power: f64 = s[0].psd[0].iter().sum::<f64>() * 1000.0 / 1024.0;
    assert!(
        (power / (0.005 * 180f64.powi(2) / std::f64::consts::PI.powi(2)) - 1.0).abs() < 0.03,
        "{power}"
    );
    assert!(matches!(
        batches(true)
            .open()
            .gyro_spectrum(&SpectrumOptions::default()),
        Err(Error::NoGyroData)
    ));
}

#[test]
fn raw_spectrum_splits_at_gaps() {
    let mut w = Writer::new();
    w.format(
        207,
        "GYR",
        "QBQfff",
        "TimeUS,I,SampleUS,GyrX,GyrY,GyrZ",
        "s#sEEE",
        "F-F000",
    );
    for i in 0..4000i64 {
        let us = i * 500 + if i >= 2000 { SEC } else { 0 };
        let y = (us as f64 * 1e-6 * 250.0 * std::f64::consts::TAU).sin();
        w.put("GYR", &[I(us + 100), I(2), I(us), F(0.0), F(y), F(0.0)]);
    }
    let options = SpectrumOptions {
        window: 1000,
        time_range: None,
    };
    let s = w.open().gyro_spectrum(&options).unwrap();
    assert_eq!(
        (s[0].source, s[0].instance, s[0].window, s[0].windows),
        (GyroSource::Raw, 2, 512, 12)
    );
    assert!((s[0].sample_rate_hz - 2000.0).abs() < 1.0);
    assert!((s[0].peaks(1, 5.0, 1)[0].frequency_hz - 250.0).abs() < 4.0);
    let part = SpectrumOptions {
        window: 512,
        time_range: Some((0.0, 0.5)),
    };
    assert_eq!(w.open().gyro_spectrum(&part).unwrap()[0].windows, 2);
}

#[test]
fn damage_is_skipped_and_counted() {
    let good = flight(|_| {}).out;
    let whole = DataflashLog::from_bytes(good.clone()).unwrap();
    assert_eq!(
        (whole.skipped_bytes(), whole.size()),
        (0, good.len() as u64)
    );

    // Garbage in the middle costs the garbage and at most the message it cuts in two.
    let mut bad = good.clone();
    let at = good.len() / 2;
    bad.splice(at..at, std::iter::repeat_n(0xA3, 5000));
    let log = DataflashLog::from_bytes(bad).unwrap();
    assert!(
        (5000..5200).contains(&log.skipped_bytes()),
        "{}",
        log.skipped_bytes()
    );
    assert!(whole.message_count() - log.message_count() <= 1);
    assert_eq!(
        log.skipped_ranges().iter().map(|r| r.len).sum::<u64>(),
        log.skipped_bytes()
    );

    // Lost bytes.
    let mut bad = good.clone();
    bad.drain(at..at + 1000);
    let log = DataflashLog::from_bytes(bad).unwrap();
    assert!(log.skipped_bytes() < 200);

    // Leading junk and a truncated end.
    let mut bad = vec![0; 3000];
    bad.extend(&good[..good.len() - 4]);
    let log = DataflashLog::from_bytes(bad).unwrap();
    assert!((3000..3100).contains(&log.skipped_bytes()));
}

#[test]
fn nothing_to_read() {
    for data in [
        vec![],
        vec![0xA3],
        vec![0xA3, 0x95],
        vec![0; 100_000],
        b"hello\nworld\n".to_vec(),
        vec![0xA3; 1000],
    ] {
        assert!(matches!(
            DataflashLog::from_bytes(data),
            Err(Error::NoMessages(_))
        ));
    }
    assert!(matches!(
        DataflashLog::open("/nonexistent/x.bin"),
        Err(Error::Io(_))
    ));
}

// ---- hostile input ----

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// Call everything; nothing may panic.
fn exercise(data: Vec<u8>) {
    let size = data.len() as u64;
    for r in &Tlog::from_bytes(data.clone()) {
        assert!(r.frame.len() >= 8);
    }
    let Ok(log) = DataflashLog::from_bytes(data) else {
        return;
    };
    assert!(log.skipped_bytes() <= size);
    for m in log.message_types() {
        for f in &m.fields {
            let _ = log.series(&m.name, None, &f.name);
        }
        log.write_csv(&m.name, None, &mut std::io::sink()).unwrap();
        log.rows(&m.name, None).for_each(|r| drop(r.values()));
    }
    let _ = (
        log.params(),
        log.param_changes(),
        log.modes(),
        log.events(),
        log.errors(),
        log.messages(),
    );
    let _ = (
        log.gps_track(None),
        log.start_utc(),
        log.firmware(),
        log.analyze().len(),
    );
    let _ = log.gyro_spectrum(&SpectrumOptions {
        window: 256,
        time_range: None,
    });
    for e in ["ATT.Roll-ATT.DesRoll", "sqrt(MAG[0].MagX^2+BAT.Volt)"] {
        if let Ok(s) = log.eval(e) {
            decimate_min_max(&s, 50);
        }
    }
}

#[test]
fn random_bytes_do_not_panic() {
    let mut rng = Rng(0x1234_5678_9abc_def1);
    for _ in 0..300 {
        let n = rng.below(5000);
        // Plenty of header bytes, so that the parser gets somewhere.
        let bytes = (0..n)
            .map(|_| match rng.below(8) {
                0 => 0xA3,
                1 => 0x95,
                2 => 128,
                3 => 0xFD,
                _ => rng.next() as u8,
            })
            .collect();
        exercise(bytes);
    }
}

#[test]
fn mutated_logs_do_not_panic() {
    let mut rng = Rng(0xfeed_beef_cafe_0001);
    let mut small = flight(|f| f.end = 13.0).out;
    small.extend(&batches(false).out[..9000]);
    let text = b"FMT, 140, 80, GPS, QBBIHBcLLe, TimeUS,I,Status,GMS,GWk,NSats,HDop,Lat,Lng,Alt\nFMTU, 1, 140, s#, F-\n\
        FMT, 141, 20, ISBD, QHHaaa, TimeUS,N,seqno,x,y,z\nGPS, 2, 1, 3, 1000, 2400, 14, 0.8, -35.3, 149.1, 584.1\nISBD, 1, 2, 3, [1,2], [3 4], [5]\n"
        .to_vec();
    for round in 0..250 {
        let mut data = if round % 5 == 0 {
            text.repeat(20)
        } else {
            small.clone()
        };
        for _ in 0..1 + rng.below(40) {
            // Half of the damage goes to the definitions at the start.
            let end = if rng.below(2) == 0 {
                data.len().min(5000)
            } else {
                data.len()
            };
            let at = rng.below(end);
            match rng.below(4) {
                0 => data[at] = rng.next() as u8,
                1 => data[at] ^= 1 << rng.below(8),
                2 => drop(data.drain(at..(at + rng.below(200)).min(data.len()))),
                _ => {
                    let junk: Vec<u8> = (0..rng.below(100)).map(|_| rng.next() as u8).collect();
                    drop(data.splice(at..at, junk));
                }
            }
            if data.is_empty() {
                break;
            }
        }
        data.truncate(data.len() - rng.below(data.len() / 4));
        exercise(data);
    }
}

#[test]
fn truncation_at_every_length() {
    let data = flight(|f| f.end = 0.5).out;
    for n in 0..data.len() {
        let _ = DataflashLog::from_bytes(data[..n].to_vec()).map(|l| l.analyze().len());
    }
}
