use crate::{bar, out, s, Cx, Res};
use clap::Subcommand;
use std::path::PathBuf;
use typhon_logs::{decimate_min_max, DataflashLog, Status};

#[derive(Subcommand)]
pub enum Cmd {
    /// List logs on the vehicle
    List,
    /// Download logs by number, or `latest`, or `all`
    Download { #[arg(required = true)] which: Vec<String>, /// Folder to save in
        #[arg(short, long, default_value = ".")] out: PathBuf },
    /// Delete every log on the vehicle
    Erase,
    /// Summary of a log file
    Info { file: PathBuf },
    /// Automatic checks: vibration, compass, GPS, power, EKF, motors
    Analyze { file: PathBuf },
    /// List message types and fields
    Fields { file: PathBuf, message: Option<String> },
    /// Print a value over time, e.g. `ATT.Roll` or `ATT.Roll-ATT.DesRoll`
    Plot { file: PathBuf, expression: String, /// Reduce to about this many points, keeping spikes
        #[arg(short = 'n', long)] points: Option<usize> },
    /// Export one message type as CSV
    Csv { file: PathBuf, message: String },
    /// Parameters stored in a log
    Params { file: PathBuf },
    /// Gyro noise peaks, for setting the notch filter
    Fft { file: PathBuf },
}
fn open(p: &PathBuf) -> Result<DataflashLog, String> { DataflashLog::open(p).map_err(|e| format!("{}: {e}", p.display())) }
fn t(v: Option<f64>) -> String { v.map(|v| format!("{v:9.2}")).unwrap_or("        -".into()) }

pub fn run(cx: &Cx, c: Cmd) -> Res {
    match c {
        Cmd::List => { let v = cx.vehicle()?; let l = v.list_logs().map_err(s)?; if cx.json { out!("{}", serde_json::to_string(&l).map_err(s)?); return Ok(()); } if l.is_empty() { out!("No logs on the vehicle."); } for x in l { out!("{:>4}  {:>9.1} kB  {}", x.id, x.size as f64 / 1000.0, x.time_utc.map(|t| typhon_core::hub::stamp(t as u64).replace('_', " ")).unwrap_or("no date".into())); } }
        Cmd::Download { which, out: dir } => {
            let v = cx.vehicle()?; let all = v.list_logs().map_err(s)?; let mut pick = vec![];
            for w in which { match w.as_str() { "all" => pick.extend(all.iter().filter(|l| l.size > 0).cloned()), "latest" => pick.extend(all.iter().filter(|l| l.size > 0).max_by_key(|l| l.id).cloned()), n => { let id: u16 = n.parse().map_err(|_| format!("'{n}' is not a log number"))?; pick.push(all.iter().find(|l| l.id == id).cloned().ok_or(format!("log {id} does not exist"))?); } } }
            if pick.is_empty() { return Err("no logs to download".into()); }
            std::fs::create_dir_all(&dir).map_err(s)?;
            for l in pick { let p = dir.join(format!("log-{}-{}.bin", v.id.sys, l.id)); if p.exists() { cx.confirm(&format!("{} exists. Replace it?", p.display()))?; } v.download_log(&l, &p, &mut bar(&format!("Log {}", l.id))).map_err(s)?; out!("{}", p.display()); }
        }
        Cmd::Erase => { let v = cx.vehicle()?; let n = v.list_logs().map_err(s)?.len(); cx.confirm(&format!("Delete all {n} logs on the vehicle? This cannot be undone."))?; v.erase_logs(); std::thread::sleep(std::time::Duration::from_secs(2)); out!("Erase requested."); }
        Cmd::Info { file } => {
            let l = open(&file)?; out!("Firmware  {}", l.firmware().unwrap_or("-".into())); out!("Duration  {}", l.duration().map(|d| format!("{:.0} min {:.0} s", (d / 60.0).floor(), d % 60.0)).unwrap_or("-".into()));
            if let Some(u) = l.start_utc() { out!("Started   {}", typhon_core::hub::stamp(u as u64).replace('_', " ")); } out!("Messages  {} ({} bytes damaged)", l.message_count(), l.skipped_bytes());
            out!("\nModes"); for m in l.modes() { out!("{}  {}{}", t(m.time), m.name, m.reason.map(|r| format!("  ({r})")).unwrap_or_default()); } let e = l.errors(); if !e.is_empty() { out!("\nErrors"); for x in e { out!("{}  {}: {}", t(x.time), x.subsystem_name, x.description); } }
            out!("\nMessages"); for m in l.messages() { out!("{}  {}", t(m.time), m.text); }
        }
        Cmd::Analyze { file } => {
            let r = open(&file)?.analyze();
            if cx.json { let v: Vec<_> = r.iter().map(|c| serde_json::json!({"name": c.name, "status": format!("{:?}", c.status), "message": c.message, "evidence": c.evidence.iter().map(|e| serde_json::json!({"label": e.label, "value": e.value, "unit": e.unit, "time": e.time})).collect::<Vec<_>>()})).collect(); out!("{}", serde_json::to_string_pretty(&v).map_err(s)?); return Ok(()); }
            for c in &r { out!("{:<5} {:<22} {}", match c.status { Status::Pass => "ok", Status::Warn => "WARN", Status::Fail => "FAIL", _ => "n/a" }, c.name, c.message); }
        }
        Cmd::Fields { file, message } => { let l = open(&file)?; match message { None => for m in l.message_types() { out!("{:<6}{:>9}  {}", m.name, m.count, m.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>().join(" ")); }, Some(n) => for f in l.message_info(&n).ok_or(format!("no {n} messages in this log"))?.fields { out!("{:<12}{}", f.name, f.unit.unwrap_or_default()); } } }
        Cmd::Plot { file, expression, points } => { let mut d = open(&file)?.eval(&expression).map_err(s)?; if let Some(n) = points { d = decimate_min_max(&d, (n / 2).max(1)); } for (a, b) in d { out!("{a:.4}\t{b}"); } }
        Cmd::Csv { file, message } => open(&file)?.write_csv(&message, None, &mut std::io::stdout().lock()).map_err(s)?,
        Cmd::Params { file } => for p in open(&file)?.params() { out!("{:<17}{}", p.name, p.value); },
        Cmd::Fft { file } => { for sp in open(&file)?.gyro_spectrum(&Default::default()).map_err(s)? { out!("IMU {} at {:.0} Hz ({:?})", sp.instance, sp.sample_rate_hz, sp.source); for (i, ax) in ["roll", "pitch", "yaw"].iter().enumerate() { out!("  {ax:<6}{}", sp.peaks(i, 20.0, 3).iter().map(|p| format!("{:.0} Hz", p.frequency_hz)).collect::<Vec<_>>().join(", ")); } } }
    }
    Ok(())
}
