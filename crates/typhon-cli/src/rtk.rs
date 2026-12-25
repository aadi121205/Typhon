//! `typhon rtk-base`: a u-blox receiver on this computer as the vehicle's RTK base.
use crate::{out, Cx, Res};
use clap::{Args, Subcommand};
use std::time::{Duration, Instant};
use typhon_core::config::Config;
use typhon_core::rtkbase::{self, Position, Settings, Status, Where};

#[derive(Args)]
pub struct Common {
    /// The receiver: a serial port such as /dev/ttyACM0:115200, or tcp:HOST:PORT
    receiver: String,
    /// Keep the settings in the receiver over a power cycle
    #[arg(long)]
    store: bool,
    /// Stop after this many seconds instead of running until Ctrl-C
    #[arg(long = "for", value_name = "SECONDS")]
    stop_after: Option<u64>,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// Survey the antenna's position, then send corrections to the vehicle
    Run {
        #[command(flatten)]
        common: Common,
        /// Survey for at least this many seconds
        #[arg(long, default_value_t = 60)]
        time: u32,
        /// Survey until the position is this accurate, in metres
        #[arg(long, default_value_t = 2.0)]
        accuracy: f64,
        /// Remember the surveyed position under this name
        #[arg(long, value_name = "NAME")]
        save: Option<String>,
    },
    /// Send corrections from a known position: LAT LON HEIGHT, or --saved NAME
    #[command(allow_negative_numbers = true)]
    Fixed {
        #[command(flatten)]
        common: Common,
        /// Latitude, longitude and height in metres above the WGS84 ellipsoid (not above sea level)
        #[arg(num_args = 3, value_names = ["LAT", "LON", "HEIGHT"], required_unless_present = "saved", conflicts_with = "saved")]
        position: Vec<f64>,
        #[arg(long, value_name = "NAME")]
        saved: Option<String>,
        /// How accurate the position is, in metres
        #[arg(long, default_value_t = 0.05)]
        accuracy: f64,
    },
    /// List, add or remove stored base positions
    #[command(allow_negative_numbers = true)]
    Positions {
        #[arg(long, num_args = 4, value_names = ["NAME", "LAT", "LON", "HEIGHT"], conflicts_with = "remove")]
        add: Option<Vec<String>>,
        #[arg(long, value_name = "NAME")]
        remove: Option<String>,
    },
    /// A pretend ZED-F9P or NEO-M8P on a local TCP port, to try the commands without a receiver
    #[command(hide = true)]
    Sim {
        #[arg(long)]
        m8p: bool,
    },
}

pub fn run(cx: &Cx, c: Cmd) -> Res {
    match c {
        Cmd::Run { common, time, accuracy, save } => base(cx, common, Where::SurveyIn { min_s: time, accuracy_m: accuracy }, save),
        Cmd::Fixed { common, position, saved, accuracy } => {
            let position = match saved {
                Some(n) => rtkbase::positions(&cx.config).into_iter().find(|p| p.name == n).ok_or(format!("no stored position called '{n}'; see `typhon rtk-base positions`"))?,
                None => Position { name: String::new(), lat: position[0], lon: position[1], height: position[2] },
            };
            base(cx, common, Where::Fixed { position, accuracy_m: accuracy }, None)
        }
        Cmd::Positions { add, remove } => positions(cx, add, remove),
        Cmd::Sim { m8p } => {
            let chip = if m8p { rtkbase::Chip::M8P } else { rtkbase::Chip::F9 };
            let (port, _told) = rtkbase::sim::spawn(chip, Duration::from_secs(1)).map_err(crate::s)?;
            out!("tcp:127.0.0.1:{port}");
            loop { std::thread::park(); }
        }
    }
}

/// Changes the settings file, which must be readable: a broken one is never overwritten.
fn change(f: impl FnOnce(&mut Config)) -> Res {
    let mut c = Config::load()?;
    f(&mut c);
    c.save()
}

fn positions(cx: &Cx, add: Option<Vec<String>>, remove: Option<String>) -> Res {
    if let Some(a) = add {
        let n = |i: usize| a[i].parse::<f64>().map_err(|_| format!("'{}' is not a number", a[i]));
        let p = Position { name: a[0].clone(), lat: n(1)?, lon: n(2)?, height: n(3)? };
        p.check()?;
        return change(|c| rtkbase::store_position(c, p));
    }
    if let Some(name) = remove {
        let mut found = false;
        change(|c| found = rtkbase::remove_position(c, &name))?;
        return if found { Ok(()) } else { Err(format!("no stored position called '{name}'")) };
    }
    let all = rtkbase::positions(&cx.config);
    if cx.json { out!("{}", serde_json::to_string(&all).map_err(crate::s)?); return Ok(()); }
    if all.is_empty() { out!("No stored positions."); }
    for p in all { out!("{:<20} {:.8} {:.8} {:.3} m", p.name, p.lat, p.lon, p.height); }
    Ok(())
}

fn line(s: &Status) -> String {
    let mut t = s.text.clone();
    if let Some(n) = s.sats { t += &format!("; {n} satellites"); }
    if let Some(p) = s.survey.as_ref().filter(|v| v.valid).and_then(|v| v.position.as_ref()) { t += &format!("; at {:.8} {:.8} {:.3} m", p.lat, p.lon, p.height); }
    if s.bytes > 0 {
        let counts: Vec<String> = s.rtcm.iter().map(|(k, c)| format!("{k}:{}", c.frames)).collect();
        t += &format!("; {:.1} kB RTCM ({})", s.bytes as f64 / 1000.0, counts.join(" "));
    }
    t
}

fn base(cx: &Cx, common: Common, place: Where, save: Option<String>) -> Res {
    let spec: typhon_core::LinkSpec = common.receiver.parse()?;
    let set = Settings { place, store: common.store };
    set.check()?;
    if common.store { cx.confirm("This overwrites settings saved in the receiver.")?; }
    let hub = cx.hub()?;
    let base = hub.start_rtk_base(spec, set)?;
    let began = Instant::now();
    let mut saved = false;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let s = base.status();
        if s.failed { return Err(s.text); }
        if cx.json {
            let rtcm: serde_json::Map<String, serde_json::Value> = s.rtcm.iter().map(|(k, c)| (k.to_string(), c.frames.into())).collect();
            out!("{}", serde_json::json!({ "status": s.text, "sending": s.sending, "satellites": s.sats, "bytes": s.bytes, "rtcm": rtcm }));
        } else {
            out!("{}", line(&s));
        }
        if let (Some(name), false, Some(p)) = (&save, saved, s.survey.as_ref().filter(|v| v.valid).and_then(|v| v.position.clone())) {
            change(|c| rtkbase::store_position(c, Position { name: name.clone(), ..p }))?;
            saved = true;
            eprintln!("Position saved as '{name}'.");
        }
        if common.stop_after.is_some_and(|n| began.elapsed() >= Duration::from_secs(n)) {
            let sent = s.bytes > 0;
            base.stop();
            return if sent { Ok(()) } else { Err("no corrections were received from the receiver".into()) };
        }
    }
}
