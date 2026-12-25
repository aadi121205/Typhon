use crate::{bar, out, s, Cx, Res};
use clap::Subcommand;
use std::path::PathBuf;
use typhon_core::{scripts, Event, Vehicle};

#[derive(Subcommand)]
pub enum Cmd {
    /// Scripts on the vehicle, and whether scripting is on
    List,
    /// Upload a script
    Put {
        file: PathBuf,
        /// Name on the vehicle (default: the file's name)
        #[arg(long = "as")]
        name: Option<String>,
        /// Restart scripting afterwards
        #[arg(long)]
        restart: bool,
    },
    /// Download a script, to a file or to standard output
    Get { name: String, out: Option<PathBuf> },
    /// Delete a script
    Rm { name: String },
    /// Switch a script on
    Enable { name: String },
    /// Switch a script off without deleting it
    Disable { name: String },
    /// Stop all scripts and load them again, without a reboot
    Restart,
    /// Print the vehicle's messages, which is where scripts report, until Ctrl-C
    Log,
}

const AFTER: &str = "Restart scripting for this to take effect: typhon script restart";

fn param(v: &Vehicle, name: &str) -> Option<u32> { v.read_param(name).ok().map(|p| p.value as u32) }

pub fn run(cx: &Cx, c: Cmd) -> Res {
    if let Cmd::Log = c { return log(cx); }
    let v = cx.vehicle()?;
    match c {
        Cmd::List => {
            let enable = param(&v, "SCR_ENABLE"); let heap = param(&v, "SCR_HEAP_SIZE"); let f = scripts::list(&v).map_err(s)?;
            if cx.json {
                out!("{}", serde_json::json!({"scr_enable": enable, "heap": heap, "folder": f.path, "scripts": f.scripts.iter().map(|x| serde_json::json!({"name": x.name, "enabled": x.enabled, "size": x.size})).collect::<Vec<_>>()}));
                return Ok(());
            }
            out!("Scripting: {}", match enable { Some(0) => "off (turn it on with: typhon param set SCR_ENABLE 1, then reboot)".into(), Some(_) => format!("on, {} KiB of memory", heap.map_or("?".into(), |h| (h / 1024).to_string())), None => "this firmware has no scripting".into() });
            if f.scripts.is_empty() { out!("No scripts in {}", f.path); }
            for x in &f.scripts { out!("{:3}  {:>7}  {}", if x.enabled { "on" } else { "off" }, x.size, x.name); }
        }
        Cmd::Put { file, name, restart } => {
            let data = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            let name = name.or_else(|| file.file_name().map(|n| n.to_string_lossy().into_owned())).ok_or("give a name with --as")?;
            scripts::valid_name(&name).map_err(s)?;
            for w in scripts::check(&data, param(&v, "SCR_HEAP_SIZE")) { eprintln!("warning: {w}"); }
            if scripts::list(&v).map_err(s)?.scripts.iter().any(|x| x.name == name) { cx.confirm(&format!("Replace {name} on the vehicle?"))?; }
            let x = scripts::upload(&v, &name, &data, &mut bar("Uploading")).map_err(s)?;
            out!("{} uploaded, {} bytes{}", x.name, x.size, if x.enabled { "" } else { " (still switched off)" });
            if param(&v, "SCR_ENABLE") == Some(0) { out!("Scripting is off: typhon param set SCR_ENABLE 1, then typhon reboot"); }
            else if restart { scripts::restart(&v).map_err(s)?; out!("Scripting restarted"); }
            else { out!("{AFTER}"); }
        }
        Cmd::Get { name, out: to } => {
            let d = scripts::download(&v, &name, &mut bar("Downloading")).map_err(s)?;
            match to { Some(p) => { std::fs::write(&p, &d).map_err(|e| format!("{}: {e}", p.display()))?; out!("{} bytes written to {}", d.len(), p.display()); } None => { use std::io::Write; std::io::stdout().write_all(&d).map_err(s)?; } }
        }
        Cmd::Rm { name } => { cx.confirm(&format!("Delete {name} from the vehicle?"))?; scripts::remove(&v, &name).map_err(s)?; out!("{name} deleted. {AFTER}"); }
        Cmd::Enable { name } => { scripts::set_enabled(&v, &name, true).map_err(s)?; out!("{name} is on. {AFTER}"); }
        Cmd::Disable { name } => { scripts::set_enabled(&v, &name, false).map_err(s)?; out!("{name} is off. {AFTER}"); }
        Cmd::Restart => { cx.confirm("Stop all scripts and start them again?")?; scripts::restart(&v).map_err(s)?; out!("Scripting restarted"); }
        Cmd::Log => unreachable!("handled above"),
    }
    Ok(())
}

fn log(cx: &Cx) -> Res {
    let hub = cx.hub()?; let rx = hub.subscribe();
    let v = hub.wait_vehicle(cx.sys, std::time::Duration::from_secs(10)).ok_or("no vehicle heard")?;
    for e in rx { if let Event::Text { vehicle, severity, text } = e { if vehicle == v.id { out!("{severity} {text}"); } } }
    Ok(())
}
