//! `typhon radio`: SiK telemetry radios on a USB port.
use crate::{out, s, Cx, Res};
use clap::{Args, Subcommand};
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use typhon_firmware::ports::{self, PortKind};
use typhon_firmware::sik::{self, RadioInfo, Session, Settings, Side, BAUDS};
use typhon_firmware::sik_boot::{self, Firmware};
use typhon_firmware::sik_tools::{self as tools, borrowed, Backup, LinkReport, Plan, Target};
use typhon_firmware::transport::SerialPort;
use typhon_firmware::CancelToken;

/// Which serial port the radio is on.
#[derive(Args, Clone)]
pub struct At {
    /// Serial port of the radio; chosen by itself only when exactly one likely radio is plugged in
    #[arg(long)]
    port: Option<PathBuf>,
    /// Serial speed of the radio; found by itself when not given
    #[arg(long)]
    baud: Option<u32>,
}

/// Which of the two radios.
#[derive(Args, Clone)]
pub struct Which {
    /// The radio on the vehicle, over the air
    #[arg(long, conflicts_with = "both")]
    remote: bool,
    /// Both radios
    #[arg(long)]
    both: bool,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// List serial ports that may carry a radio
    Ports,
    /// Version, board and frequency band of both radios
    Info { #[command(flatten)] at: At },
    /// Show the settings
    Show { #[command(flatten)] at: At, #[command(flatten)] which: Which },
    /// Change settings, such as NETID=42 AIR_SPEED=64
    Set { #[arg(required = true, value_name = "NAME=VALUE")] changes: Vec<String>, #[command(flatten)] at: At, #[command(flatten)] which: Which },
    /// Write the settings of both radios to a file
    Save { file: PathBuf, #[command(flatten)] at: At },
    /// Load settings from a file, after showing what differs (also reads files of rfdtool.py)
    Load { file: PathBuf, #[command(flatten)] at: At, #[command(flatten)] which: Which },
    /// Give both radios a new random network number and the same link settings
    Pair { #[command(flatten)] at: At, /// Port of the second radio, when the two cannot hear each other yet
        #[arg(long)] other: Option<PathBuf> },
    /// Apply a preset to both radios; without a name, list them
    Preset { name: Option<String>, #[command(flatten)] at: At, /// Change this radio even if the other one does not answer
        #[arg(long)] this_only: bool },
    /// Watch signal strength and noise live; Ctrl-C stops
    Test { #[arg(default_value_t = 30)] seconds: u32, #[command(flatten)] at: At },
    /// Look for settings that are wrong or risky
    Check { #[command(flatten)] at: At },
    /// Restore factory settings
    Reset { #[command(flatten)] at: At, /// Also the radio on the vehicle
        #[arg(long)] both: bool },
    /// Set a new random AES key on both radios, or switch encryption off
    Key { #[command(flatten)] at: At, /// Encryption level: 1 is 128 bit; higher levels use longer keys where the radio has them
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..=3))] level: u32,
        /// Switch encryption off
        #[arg(long)] off: bool,
        /// Only the radio on this computer
        #[arg(long)] this_only: bool },
    /// Write a firmware file (.ihx) to the radio on this computer
    Flash { file: PathBuf, #[command(flatten)] at: At },
}

static INTERRUPTED: AtomicBool = AtomicBool::new(false);
extern "C" fn interrupt(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::SeqCst);
}

/// While this lives, Ctrl-C asks the operation to stop instead of killing the program, which would leave the
/// radio in command mode, or the vehicle sending a log to nobody.
pub(crate) struct CtrlC {
    pub(crate) token: CancelToken,
    done: std::sync::Arc<AtomicBool>,
}
const SIGNALS: [libc::c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];
impl CtrlC {
    pub(crate) fn catch() -> Self {
        INTERRUPTED.store(false, Ordering::SeqCst);
        let handler: extern "C" fn(libc::c_int) = interrupt;
        // SAFETY: the handler only stores to an atomic.
        for sig in SIGNALS {
            unsafe { libc::signal(sig, handler as libc::sighandler_t) };
        }
        let token = CancelToken::new();
        let done = std::sync::Arc::new(AtomicBool::new(false));
        let (t, d) = (token.clone(), done.clone());
        std::thread::spawn(move || {
            while !d.load(Ordering::SeqCst) {
                if INTERRUPTED.load(Ordering::SeqCst) {
                    t.cancel();
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        Self { token, done }
    }
}
impl Drop for CtrlC {
    fn drop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
        // SAFETY: restoring the default action.
        for sig in SIGNALS {
            unsafe { libc::signal(sig, libc::SIG_DFL) };
        }
    }
}

fn path(at: &At) -> Result<PathBuf, String> {
    if let Some(p) = &at.port {
        return Ok(p.clone());
    }
    let likely: Vec<_> = ports::list().into_iter().filter(|p| p.kind == PortKind::TelemetryRadio).collect();
    match &likely[..] {
        [one] => Ok(one.path.clone()),
        [] => Err("no radio found on USB; plug it in or give --port".into()),
        many => Err(format!("several ports could be the radio ({}); give --port", many.iter().map(|p| p.path.display().to_string()).collect::<Vec<_>>().join(", "))),
    }
}

fn bauds(at: &At) -> Vec<u32> {
    at.baud.map_or_else(|| BAUDS.to_vec(), |b| vec![b])
}

fn serial(at: &At) -> Result<SerialPort, String> {
    let p = path(at)?;
    SerialPort::open(&p, bauds(at)[0]).map_err(|e| format!("{} cannot be opened: {e}", p.display()))
}

fn open(at: &At) -> Result<Session<SerialPort>, String> {
    sik::connect(serial(at)?, &bauds(at)).map_err(|(e, _)| e.to_string())
}

struct Pair {
    info: RadioInfo,
    local: Settings,
    remote: Option<(RadioInfo, Settings)>,
    why: String,
}
impl Pair {
    fn remote_settings(&self) -> Option<&Settings> {
        self.remote.as_ref().map(|r| &r.1)
    }
}

/// Read both radios and leave command mode again.
fn read(at: &At) -> Result<Pair, String> {
    let _guard = CtrlC::catch();
    let mut session = open(at)?;
    let info = session.info(Side::Local).map_err(s)?;
    let local = session.settings(Side::Local).map_err(s)?;
    let (remote, why) = match session.settings(Side::Remote) {
        Ok(settings) => (Some((session.info(Side::Remote).unwrap_or_default(), settings)), String::new()),
        Err(e) => (None, e.to_string()),
    };
    session.exit().map_err(s)?;
    Ok(Pair { info, local, remote, why })
}

/// Store changes and restart the radios concerned.
fn commit(at: &At, local: &[(String, u32)], remote: &[(String, u32)]) -> Res {
    let _guard = CtrlC::catch();
    open(at)?.commit(&borrowed(local), &borrowed(remote)).map_err(s)?;
    out!("Written and checked. The radios restart.");
    Ok(())
}

fn settings_json(s: &Settings) -> serde_json::Value {
    serde_json::Value::Object(s.0.iter().map(|r| (r.name.clone(), r.value.into())).collect())
}

fn info_json(i: &RadioInfo) -> serde_json::Value {
    serde_json::json!({"version": i.version, "board": i.board, "frequency": i.frequency, "bootloader": i.bootloader,
        "board_name": tools::board_of(i).map(|b| b.name), "band": tools::band_of(i).map(|b| b.name)})
}

/// Warnings about settings that are about to be written.
fn warn(pair: &Pair, local: &[(String, u32)], remote: &[(String, u32)]) {
    let after_local = tools::with_changes(&pair.local, local);
    let after_remote = pair.remote_settings().map(|r| tools::with_changes(r, remote));
    for issue in tools::check(&after_local, after_remote.as_ref(), &pair.info) {
        if issue.level > tools::Level::Note {
            eprintln!("warning: {}", issue.text);
        }
    }
}

fn parse_changes(list: &[String]) -> Result<Vec<(String, u32)>, String> {
    list.iter()
        .map(|c| {
            let (name, value) = c.split_once('=').ok_or_else(|| format!("'{c}' is not NAME=VALUE"))?;
            let value = value.trim().parse().map_err(|_| format!("'{value}' is not a whole number"))?;
            Ok((name.trim().to_ascii_uppercase(), value))
        })
        .collect()
}

fn report_line(r: &LinkReport, json: bool) -> String {
    let (here, there) = r.margins_db();
    if json {
        return serde_json::json!({"rssi": r.rssi, "remote_rssi": r.remote_rssi, "noise": r.noise, "remote_noise": r.remote_noise,
            "margin_db": here, "remote_margin_db": there, "packets": r.packets, "tx_errors": r.tx_errors, "rx_errors": r.rx_errors,
            "serial_tx_overflow": r.serial_tx_overflow, "serial_rx_overflow": r.serial_rx_overflow,
            "corrected_errors": r.corrected_errors, "temperature": r.temperature})
        .to_string();
    }
    format!(
        "here RSSI {:3} noise {:3} margin {here:3.0} dB | there RSSI {:3} noise {:3} margin {there:3.0} dB | packets {} rx errors {} repaired {}",
        r.rssi, r.noise, r.remote_rssi, r.remote_noise, r.packets, r.rx_errors, r.corrected_errors
    )
}

pub fn run(cx: &Cx, c: Cmd) -> Res {
    match c {
        Cmd::Ports => {
            let list: Vec<_> = ports::list().into_iter().filter(|p| matches!(p.kind, PortKind::TelemetryRadio | PortKind::UsbSerial)).collect();
            if cx.json {
                out!("{}", serde_json::Value::Array(list.iter().map(|p| serde_json::json!({"path": p.path, "kind": p.kind.label(), "product": p.product})).collect()));
                return Ok(());
            }
            if list.is_empty() { out!("No port that could be a radio."); }
            for p in list { out!("{:<16}{:<32}{}", p.path.display(), p.kind.label(), p.product.unwrap_or_default()); for i in p.issues { out!("  {i}"); } }
        }
        Cmd::Info { at } => {
            let p = read(&at)?;
            if cx.json {
                out!("{}", serde_json::json!({"local": info_json(&p.info), "remote": p.remote.as_ref().map(|r| info_json(&r.0))}));
                return Ok(());
            }
            out!("This radio:  {}\n             {}", p.info.version, tools::describe(&p.info));
            match &p.remote {
                Some((i, _)) => out!("Other radio: {}\n             {}", i.version, tools::describe(i)),
                None => out!("Other radio: {}", p.why),
            }
        }
        Cmd::Show { at, which } => {
            let p = read(&at)?;
            let local = !which.remote;
            let remote = which.remote || which.both;
            if remote && p.remote.is_none() { return Err(p.why); }
            if cx.json {
                out!("{}", serde_json::json!({"local": local.then(|| settings_json(&p.local)), "remote": remote.then(|| p.remote_settings().map(settings_json))}));
                return Ok(());
            }
            let main = if local { &p.local } else { p.remote_settings().ok_or("the other radio does not answer")? };
            if which.both { out!("{:<4}{:<20}{:>10}{:>10}", "", "", "this", "other"); }
            for r in &main.0 {
                let other = if which.both { p.remote_settings().and_then(|o| o.get(&r.name)) } else { None };
                let about = sik::setting_info(&r.name).map_or("", |i| i.description);
                match other {
                    Some(o) => out!("S{:<3}{:<20}{:>10}{:>10}{}", r.index, r.name, r.value, o, if o != r.value && sik::setting_info(&r.name).is_some_and(|i| i.must_match) { "  differs" } else { "" }),
                    None => out!("S{:<3}{:<20}{:>10}  {about}", r.index, r.name, r.value),
                }
            }
        }
        Cmd::Set { changes, at, which } => {
            let changes = parse_changes(&changes)?;
            let p = read(&at)?;
            let local = if which.remote { vec![] } else { changes.clone() };
            let remote = if which.remote || which.both { changes.clone() } else { vec![] };
            if !remote.is_empty() && p.remote.is_none() { return Err(p.why); }
            for (side, list) in [(Some(&p.local), &local), (p.remote_settings(), &remote)] {
                if let Some(missing) = list.iter().find(|c| side.is_none_or(|s| s.get(&c.0).is_none())) {
                    return Err(format!("the radio has no setting {}", missing.0));
                }
            }
            warn(&p, &local, &remote);
            let split = !which.both && changes.iter().any(|c| sik::setting_info(&c.0).is_some_and(|i| i.must_match));
            let who = if which.both { "both radios" } else if which.remote { "the radio on the vehicle" } else { "this radio" };
            let list = changes.iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join(" ");
            cx.confirm(&format!("Write {list} to {who}?{} Not in flight.", if split { " This setting must match on both, so the link will be lost until the other one is changed too." } else { "" }))?;
            commit(&at, &local, &remote)?;
        }
        Cmd::Save { file, at } => {
            let p = read(&at)?;
            if file.exists() { cx.confirm(&format!("{} exists. Replace it?", file.display()))?; }
            let backup = Backup::new(&p.info, Some(&p.local), p.remote_settings());
            std::fs::write(&file, backup.to_json()).map_err(|e| format!("{}: {e}", file.display()))?;
            out!("Saved {} to {}.", if p.remote.is_some() { "both radios" } else { "this radio (the other one did not answer)" }, file.display());
        }
        Cmd::Load { file, at, which } => {
            let text = read_file(&file)?;
            let backup = Backup::parse(&text).map_err(|e| format!("{}: {e}", file.display()))?;
            let p = read(&at)?;
            let into = if which.remote { Target::Remote } else if which.both || (backup.local.is_some() && backup.remote.is_some() && p.remote.is_some()) { Target::Both } else { Target::Local };
            let plan = tools::plan(&backup, &p.local, p.remote_settings(), into)?;
            if cx.json {
                out!("{}", serde_json::json!({"changes": plan.lines(), "skipped": plan.skipped}));
            } else {
                for l in plan.lines() { out!("{l}"); }
                for l in &plan.skipped { out!("Left alone: {l}"); }
            }
            if plan.is_empty() { out!("The radios already have these settings."); return Ok(()); }
            let (local, remote) = (Plan::changes(&plan.local), Plan::changes(&plan.remote));
            warn(&p, &local, &remote);
            cx.confirm("Write these changes? Not in flight.")?;
            commit(&at, &local, &remote)?;
        }
        Cmd::Pair { at, other } => pair(cx, &at, other)?,
        Cmd::Preset { name: None, .. } => for p in tools::PRESETS { out!("{:<12}{:<30}{}", p.id, p.name, p.about); },
        Cmd::Preset { name: Some(name), at, this_only } => {
            let preset = tools::preset(&name).ok_or_else(|| format!("no preset '{name}'; there are {}", tools::PRESETS.iter().map(|p| p.id).collect::<Vec<_>>().join(", ")))?;
            let p = read(&at)?;
            if p.remote.is_none() && !this_only { return Err(format!("{}. A preset changes settings that both radios must share; use --this-only to change just this one.", p.why)); }
            let local = preset.changes(&p.local, &p.info);
            let remote = p.remote.as_ref().map(|r| preset.changes(&r.1, &r.0)).unwrap_or_default();
            warn(&p, &local, &remote);
            cx.confirm(&format!("Apply '{}' ({}) to {}? Not in flight.", preset.name, local.iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join(" "), if p.remote.is_some() { "both radios" } else { "this radio only" }))?;
            commit(&at, &local, &remote)?;
        }
        Cmd::Test { seconds, at } => {
            let guard = CtrlC::catch();
            let mut session = open(&at)?;
            let mut last = None;
            let token = guard.token.clone();
            let n = session.watch_link(Duration::from_secs(u64::from(seconds.clamp(1, 86_400))), &token, &mut |r| {
                last = Some(*r);
                // A closed pipe must stop the test, not end the program with the radio still in command mode.
                if writeln!(std::io::stdout().lock(), "{}", report_line(r, cx.json)).is_err() { token.cancel(); }
            }).map_err(s)?;
            session.exit().map_err(s)?;
            if !cx.json {
                match last { Some(r) => { let _ = writeln!(std::io::stdout(), "Reports: {n}. {}\n(margin = (RSSI - noise) / 1.9, in dB)", r.verdict().words()); } None => out!("Stopped before the first report.") }
            }
        }
        Cmd::Check { at } => {
            let p = read(&at)?;
            let issues = tools::check(&p.local, p.remote_settings(), &p.info);
            if cx.json {
                out!("{}", serde_json::Value::Array(issues.iter().map(|i| serde_json::json!({"level": format!("{:?}", i.level).to_lowercase(), "text": i.text})).collect()));
            } else {
                if issues.iter().all(|i| i.level == tools::Level::Note) { out!("No mistakes found."); }
                for i in &issues { out!("{}: {}", match i.level { tools::Level::Problem => "PROBLEM", tools::Level::Warning => "Warning", tools::Level::Note => "Note" }, i.text); }
            }
            if issues.iter().any(|i| i.level == tools::Level::Problem) { return Err("the radios have a problem".into()); }
        }
        Cmd::Reset { at, both } => {
            let p = read(&at)?;
            if both && p.remote.is_none() { return Err(p.why); }
            cx.confirm(&format!("Restore factory settings on {}? Network number, speeds, limits and any encryption go back to defaults. Not in flight.", if both { "both radios" } else { "this radio (the link is lost if the other one differs)" }))?;
            let _guard = CtrlC::catch();
            open(&at)?.factory_defaults(both).map_err(s)?;
            out!("Factory settings restored.");
        }
        Cmd::Key { at, level, off, this_only } => {
            let p = read(&at)?;
            if p.remote.is_none() && !this_only { return Err(format!("{}. Both radios need the same key; use --this-only to set just this one.", p.why)); }
            let level = if off { 0 } else { level };
            let who = if this_only { "this radio only (the link is lost until the other has the same key)" } else { "both radios" };
            cx.confirm(&if off { format!("Switch encryption off on {who}? Not in flight.") } else { format!("Put a new random AES key on {who}? The key is not stored on this computer. Not in flight.") })?;
            let _guard = CtrlC::catch();
            open(&at)?.set_encryption(level, !this_only).map_err(s)?;
            out!("{}", if off { "Encryption is off." } else { "A new key is set and encryption is on." });
        }
        Cmd::Flash { file, at } => flash(cx, &at, &file)?,
    }
    Ok(())
}

fn read_file(file: &std::path::Path) -> Result<String, String> {
    use std::io::Read;
    let mut text = String::new();
    std::fs::File::open(file).and_then(|f| f.take(1 << 17).read_to_string(&mut text)).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(text)
}

fn pair(cx: &Cx, at: &At, other: Option<PathBuf>) -> Res {
    let p = read(at)?;
    let netid = tools::random_netid(p.local.get("NETID")).map_err(s)?;
    let changes = tools::pair_changes(&p.local, netid);
    let list = changes.iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join(" ");
    match other {
        None => {
            let remote = p.remote.as_ref().ok_or_else(|| format!("{}. Plug both radios into this computer and give --other PORT.", p.why))?;
            let theirs: Vec<_> = changes.iter().filter(|c| remote.1.get(&c.0).is_some()).cloned().collect();
            warn(&p, &changes, &theirs);
            cx.confirm(&format!("Pair both radios on network {netid} ({list})? Not in flight."))?;
            commit(at, &changes, &theirs)?;
        }
        Some(other) => {
            let second = At { port: Some(other), baud: at.baud };
            if path(&second)? == path(at)? { return Err("--other must be the port of the second radio".into()); }
            let q = read(&second)?;
            let theirs: Vec<_> = changes.iter().filter(|c| q.local.get(&c.0).is_some()).cloned().collect();
            cx.confirm(&format!("Pair the two radios on network {netid} ({list})?"))?;
            commit(&second, &theirs, &[])?;
            commit(at, &changes, &[]).map_err(|e| format!("The second radio was changed but this one was not: {e}. Run pair again."))?;
        }
    }
    out!("Network number {netid}.");
    Ok(())
}

fn flash(cx: &Cx, at: &At, file: &std::path::Path) -> Res {
    let firmware = Firmware::open(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let port = path(at)?;
    let at = At { port: Some(port.clone()), baud: at.baud };
    // Look first, so that the question can say what will be written to what.
    let found = {
        let _guard = CtrlC::catch();
        let mut port = serial(&at)?;
        if sik_boot::is_waiting(&mut port).map_err(s)? {
            None
        } else {
            match sik::connect(port, &bauds(&at)) {
                Ok(mut session) => Some(session.info(Side::Local).map_err(s)?),
                Err((e, _)) => return Err(e.to_string()),
            }
        }
    };
    let name = if firmware.named_board().is_some() { "" } else { " The file's name does not say which board it is for; make sure it is right." };
    let question = match &found {
        Some(info) => {
            let board = firmware.check_info(info).map_err(s)?;
            format!("Write {} to the {} radio on {}?{name}", firmware.name, board.name, port.display())
        }
        None => format!("The radio on {} is waiting in its bootloader, as after an interrupted update. Write {} to it?{name}", port.display(), firmware.name),
    };
    cx.confirm(&format!("{question} Keep it powered and plugged in until this finishes."))?;
    let guard = CtrlC::catch();
    let tty = std::io::stderr().is_terminal();
    let mut shown = None;
    let result = sik_boot::flash(serial(&at)?, &firmware, &bauds(&at), &mut |stage, f| {
        let now = (stage, (f * 20.0) as u32);
        if tty && shown.replace(now) != Some(now) {
            eprint!("\r{} {:.0} %\x1b[K", stage.words(), f * 100.0); let _ = std::io::stderr().flush();
        }
    }, &guard.token);
    if tty { eprintln!(); }
    let report = result.map_err(s)?;
    match report.version {
        Some(v) => out!("Firmware written and verified. The radio now reports {v}."),
        None => out!("Firmware written and verified. The radio has not answered yet; unplug it and plug it in again."),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changes() {
        assert_eq!(parse_changes(&["netid=3".into()]).unwrap(), [("NETID".to_string(), 3)]);
        assert!(parse_changes(&["netid".into()]).is_err());
        assert!(parse_changes(&["netid=-1".into()]).is_err());
    }
}
