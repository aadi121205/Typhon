use crate::{bar, out, s, Cx, Res};
use clap::Subcommand;
use std::path::PathBuf;
use typhon_logs::{decimate_min_max, kmz, param_differences, Align, DataflashLog, EarthField, MagFitOptions, Matching, Sensor, Status, Summary};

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
    /// Calibrate the compass from a flight log and write the parameters to a file
    Magfit { file: PathBuf, /// Parameter file to write
        #[arg(short, long)] out: Option<PathBuf>, /// Fit offsets only, keep diagonals
        #[arg(long)] offsets_only: bool, /// Do not fit motor compensation
        #[arg(long)] no_motor: bool, /// Earth field in mG as north,east,down instead of the table value
        #[arg(long, value_delimiter = ',', allow_hyphen_values = true)] field: Option<Vec<f64>> },
    /// Put the camera positions of a log into copies of the photos
    Geotag { file: PathBuf, /// Folder of JPEG photos
        photos: PathBuf, /// Folder for the tagged copies (not the photo folder)
        #[arg(short, long)] out: Option<PathBuf>, /// Match first photo to first trigger, in order
        #[arg(long, conflicts_with = "offset")] by_order: bool, /// Camera clock minus UTC in seconds
        #[arg(long, allow_hyphen_values = true)] offset: Option<f64> },
    /// Gyro or accelerometer noise over time, and a notch suggestion
    Spectrogram { file: PathBuf, #[arg(long)] accel: bool, /// Samples per FFT
        #[arg(long, default_value_t = 512)] window: usize, /// Write time, frequency and dB as CSV
        #[arg(long)] csv: Option<PathBuf> },
    /// Flight path for Google Earth (.kml or .kmz)
    Kml { file: PathBuf, out: Option<PathBuf> },
    /// Parameter differences and overlaid signals of two logs
    Compare { first: PathBuf, second: PathBuf, /// Signals to compare, e.g. ATT.Roll
        #[arg(long)] signal: Vec<String>, /// Moment that is time zero in both
        #[arg(long, default_value = "arm", value_parser = ["arm", "takeoff", "start"])] align: String },
    /// Flight summary as an HTML page (or text if the name ends in .txt)
    Report { file: PathBuf, out: Option<PathBuf> },
    /// Step response of the rate loops
    Step { file: PathBuf, /// Write the response curves as CSV
        #[arg(long)] csv: Option<PathBuf> },
}
fn open(p: &PathBuf) -> Result<DataflashLog, String> { DataflashLog::open(p).map_err(|e| format!("{}: {e}", p.display())) }
fn t(v: Option<f64>) -> String { v.map(|v| format!("{v:9.2}")).unwrap_or("        -".into()) }

fn stem(p: &std::path::Path) -> String { p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() }
/// Write a result file, asking before replacing one. The log itself is never written over.
fn write_out(cx: &Cx, out: &std::path::Path, log: &std::path::Path, data: &[u8]) -> Result<(), String> {
    if out.exists() {
        if out.canonicalize().ok() == log.canonicalize().ok() { return Err("the output would replace the log".into()); }
        cx.confirm(&format!("{} exists. Replace it?", out.display()))?;
    }
    std::fs::write(out, data).map_err(|e| format!("{}: {e}", out.display()))?;
    out!("{}", out.display());
    Ok(())
}

pub fn run(cx: &Cx, c: Cmd) -> Res {
    match c {
        Cmd::List => { let v = cx.vehicle()?; let l = v.list_logs().map_err(s)?; if cx.json { out!("{}", serde_json::to_string(&l).map_err(s)?); return Ok(()); } if l.is_empty() { out!("No logs on the vehicle."); } for x in l { out!("{:>4}  {:>9.1} kB  {}", x.id, x.size as f64 / 1000.0, x.time_utc.map(|t| typhon_core::hub::stamp(t as u64).replace('_', " ")).unwrap_or("no date".into())); } }
        Cmd::Download { which, out: dir } => {
            let v = cx.vehicle()?; let all = v.list_logs().map_err(s)?; let mut pick = vec![];
            for w in which { match w.as_str() { "all" => pick.extend(all.iter().filter(|l| l.size > 0).cloned()), "latest" => pick.extend(all.iter().filter(|l| l.size > 0).max_by_key(|l| l.id).cloned()), n => { let id: u16 = n.parse().map_err(|_| format!("'{n}' is not a log number"))?; pick.push(all.iter().find(|l| l.id == id).cloned().ok_or(format!("log {id} does not exist"))?); } } }
            if pick.is_empty() { return Err("no logs to download".into()); }
            std::fs::create_dir_all(&dir).map_err(s)?;
            for l in pick { let p = dir.join(format!("log-{}-{}.bin", v.id.sys, l.id)); if p.exists() { cx.confirm(&format!("{} exists. Replace it?", p.display()))?; } { let stop = crate::radio::CtrlC::catch(); let label = format!("Log {}", l.id); let mut b = bar(&label); v.download_log(&l, &p, &mut |x, y| b(x, y) && !stop.token.is_cancelled()).map_err(s)?; } out!("{}", p.display()); }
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
        Cmd::Magfit { file, out, offsets_only, no_motor, field } => {
            let field = match field { None => None, Some(f) => Some(EarthField::from_ned(<[f64; 3]>::try_from(f).map_err(|_| "--field needs three numbers")?)) };
            let o = MagFitOptions { field, no_elliptical: offsets_only, no_motor, time_range: None };
            let fit = open(&file)?.magfit(&o, &|_| true)?;
            if let Some(p) = &out { write_out(cx, p, &file, fit.param_text().as_bytes())?; }
            if cx.json { out!("{}", serde_json::to_string_pretty(&fit).map_err(s)?); return Ok(()); }
            out!("Earth field {:.0} mG, declination {:.1}, inclination {:.1}", fit.earth.strength, fit.earth.declination_deg, fit.earth.inclination_deg);
            for c in &fit.compasses {
                out!("\nCompass {}: {} samples, {} degrees of heading{}{}", c.instance + 1, c.samples, c.heading_coverage_deg, if c.elliptical_fitted { "" } else { ", offsets only" }, if c.motor_fitted { ", motor compensation" } else { "" });
                out!("  error before {:6.1} mG (95% under {:.1})\n  error after  {:6.1} mG (95% under {:.1})", c.before.mean, c.before.p95, c.after.mean, c.after.p95);
                for n in &c.notes { out!("  note: {n}"); }
                for (n, v) in &c.params { out!("  {n:<17}{v}"); }
            }
            for (i, why) in &fit.rejected { out!("\nCompass {} not fitted: {why}", i + 1); }
            if let Some(p) = &out { out!("\nParameters saved to {}", p.display()); }
        }
        Cmd::Geotag { file, photos, out, by_order, offset } => {
            let matching = if by_order { Matching::Order } else { offset.map_or(Matching::Auto, Matching::Offset) };
            let plan = open(&file)?.geotag_plan(&photos, matching)?;
            let done = match &out { Some(o) => Some(plan.write(o, &|_, _| true)?), None => None };
            if cx.json { out!("{}", serde_json::to_string_pretty(&serde_json::json!({"plan": plan, "written": done})).map_err(s)?); return Ok(()); }
            out!("{} photos, {} {} events; matched {} {}", plan.photos, plan.events, plan.source, plan.tagged.len(), plan.method);
            for n in &plan.notes { out!("note: {n}"); }
            for p in &plan.unmatched_photos { out!("no position: {}", p.display()); }
            if !plan.unused_events.is_empty() { out!("Camera events without a photo: {}", plan.unused_events.len()); }
            match (done, out) { (Some(d), Some(o)) => { for (p, e) in &d.failed { out!("failed: {}: {e}", p.display()); } out!("{} tagged copies, positions.csv and positions.kml written to {}", d.written, o.display()); }
                _ => out!("Nothing written. Give --out FOLDER to write tagged copies.") }
        }
        Cmd::Spectrogram { file, accel, window, csv } => {
            let l = open(&file)?; let sensor = if accel { Sensor::Accel } else { Sensor::Gyro };
            let all = l.spectrogram(sensor, window, &|_| true).map_err(s)?;
            let notch = all.first().map(|g| l.notch_suggestion(g)).filter(|_| !accel);
            if let Some(path) = &csv { let mut o = String::from("imu,time_s,frequency_hz,x_db,y_db,z_db\n");
                for g in &all { for (i, t) in g.times.iter().enumerate() { let [x, y, z] = [0, 1, 2].map(|a| g.column(a, i)); for k in 0..x.len() { o.push_str(&format!("{},{:.3},{:.2},{:.1},{:.1},{:.1}\n", g.instance, (t.0 + t.1) / 2.0, k as f64 * g.bin_hz, x[k], y[k], z[k])); } } }
                write_out(cx, path, &file, o.as_bytes())?; }
            if cx.json { out!("{}", serde_json::to_string_pretty(&serde_json::json!({"spectrograms": all, "notch": notch})).map_err(s)?); return Ok(()); }
            for g in &all { out!("IMU {}: {} slices of {} samples at {:.0} Hz ({:?}), {:.2} Hz per bin", g.instance, g.times.len(), g.window, g.sample_rate_hz, g.source, g.bin_hz); }
            if let Some(n) = notch { out!("\nHarmonic notch"); for r in &n.reasons { out!("  {r}"); } for (k, v) in &n.params { out!("  {k:<17}{v}"); } }
            if let Some(p) = csv { out!("\nData saved to {}", p.display()); }
        }
        Cmd::Kml { file, out } => {
            let out_path = out.unwrap_or_else(|| file.with_extension("kmz"));
            let kml = open(&file)?.flight_kml(&stem(&file))?;
            let data = if out_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("kmz")) { kmz(&kml)? } else { kml.into_bytes() };
            write_out(cx, &out_path, &file, &data)?;
        }
        Cmd::Report { file, out } => {
            let l = open(&file)?;
            if cx.json { out!("{}", serde_json::to_string_pretty(&l.flight_summary()).map_err(s)?); return Ok(()); }
            let out_path = out.unwrap_or_else(|| file.with_extension("html"));
            let data = if out_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("txt")) { l.flight_summary().text() } else { l.report_html(&stem(&file)) };
            write_out(cx, &out_path, &file, data.as_bytes())?;
        }
        Cmd::Compare { first, second, signal, align } => {
            let (a, b) = (open(&first)?, open(&second)?);
            let align = match align.as_str() { "takeoff" => Align::Takeoff, "start" => Align::Start, _ => Align::Arming };
            let diff = param_differences(&a, &b);
            let signals: Vec<_> = signal.iter().map(|e| Ok::<_, String>((e, Summary::of(&a.aligned_series(e, align)?), Summary::of(&b.aligned_series(e, align)?)))).collect::<Result<_, _>>()?;
            if cx.json { let v: Vec<_> = signals.iter().map(|(e, a, b)| serde_json::json!({"signal": e, "first": a, "second": b})).collect(); out!("{}", serde_json::to_string_pretty(&serde_json::json!({"parameters": diff, "signals": v})).map_err(s)?); return Ok(()); }
            let show = |v: Option<f64>| v.map(|v| (v as f32).to_string()).unwrap_or("-".into());
            out!("{} parameters differ", diff.len());
            for d in &diff { out!("  {:<17}{:>14}{:>14}", d.name, show(d.first), show(d.second)); }
            for (e, a, b) in &signals { out!("\n{e} (time zero: {})", align.name()); for (n, x) in [("first", a), ("second", b)] { match x { Some(x) => out!("  {n:<8}mean {:.3}  rms {:.3}  min {:.3}  max {:.3}  ({} samples)", x.mean, x.rms, x.min, x.max, x.samples), None => out!("  {n:<8}no values") } } }
        }
        Cmd::Step { file, csv } => {
            let r = open(&file)?.step_response(&|_| true)?;
            if let Some(path) = &csv { let mut o = String::from("axis,time_s,response\n"); for a in &r.axes { for (t, v) in &a.response { o.push_str(&format!("{},{t:.4},{v:.4}\n", a.axis)); } } write_out(cx, path, &file, o.as_bytes())?; }
            if cx.json { out!("{}", serde_json::to_string_pretty(&r).map_err(s)?); return Ok(()); }
            let ms = |v: Option<f64>| v.map(|v| format!("{:.0} ms", v * 1000.0)).unwrap_or("-".into());
            for a in &r.axes { out!("{:<6}overshoot {:>3.0} %   rise {:>7}   delay {:>7}   ({} windows at {:.0} Hz)", a.axis, a.overshoot_percent, ms(a.rise_time_s), ms(a.delay_s), a.windows, a.sample_rate_hz); }
            for (a, why) in &r.missing { out!("{a:<6}{why}"); }
        }
        Cmd::Fft { file } => { for sp in open(&file)?.gyro_spectrum(&Default::default()).map_err(s)? { out!("IMU {} at {:.0} Hz ({:?})", sp.instance, sp.sample_rate_hz, sp.source); for (i, ax) in ["roll", "pitch", "yaw"].iter().enumerate() { out!("  {ax:<6}{}", sp.peaks(i, 20.0, 3).iter().map(|p| format!("{:.0} Hz", p.frequency_hz)).collect::<Vec<_>>().join(", ")); } } }
    }
    Ok(())
}
