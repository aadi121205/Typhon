//! `typhon`: the command line ground station.
mod radio;
mod can;
mod rtk;
mod script;
mod sim;
mod fw;
mod logs;
mod plan;
mod vehicle;
use clap::{Parser, Subcommand};
use std::io::{IsTerminal, Write};
use std::time::Duration;
use typhon_core::{config::Config, Hub, Vehicle};

pub type Res = Result<(), String>;

#[derive(Parser)]
#[command(name = "typhon", version, about = "ArduPilot ground station for the terminal", after_help = "Connections: udp:14550  tcp:127.0.0.1:5760  /dev/ttyACM0:115200  udpout:HOST:PORT  replay:FILE.tlog\nWithout -c, the most recent connection is used.")]
struct Cli {
    /// Connection to use
    #[arg(short, long, global = true, env = "TYPHON_CONNECT")]
    connect: Option<String>,
    /// MAVLink system id, when several vehicles share the link
    #[arg(short, long, global = true)]
    sys: Option<u8>,
    /// Print JSON where the command has output
    #[arg(long, global = true)]
    json: bool,
    /// Do not ask before dangerous actions
    #[arg(short, long, global = true)]
    yes: bool,
    /// Seconds to wait for a vehicle
    #[arg(long, global = true, default_value_t = 10.0)]
    timeout: f32,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    #[command(flatten)]
    Vehicle(vehicle::Cmd),
    /// Dataflash logs: download, analyse, plot
    #[command(subcommand)]
    Log(logs::Cmd),
    /// Missions, fences, rally points and camera surveys
    #[command(subcommand)]
    Plan(plan::Cmd),
    /// Firmware: list, download, flash
    #[command(subcommand)]
    Firmware(fw::Cmd),
    /// Telemetry radios (SiK, RFD900) on a USB port
    #[command(subcommand)]
    Radio(radio::Cmd),
    /// DroneCAN devices, through the autopilot
    #[command(subcommand)]
    Can(can::Cmd),
    /// RTK base station from a u-blox receiver on USB
    #[command(subcommand)]
    RtkBase(rtk::Cmd),
    /// Lua scripts on the vehicle
    #[command(subcommand)]
    Script(script::Cmd),
    /// Simulated vehicles on this computer
    #[command(subcommand)]
    Sim(sim::Cmd),
}

pub struct Cx { connect: Option<String>, sys: Option<u8>, pub json: bool, pub yes: bool, timeout: f32, pub config: Config }
impl Cx {
    pub fn hub(&self) -> Result<Hub, String> {
        let hub = Hub::new(); hub.set_gcs_sysid(self.config.gcs_sysid); hub.set_rate_scale(self.config.rate_percent);
        let c = self.connect.clone().or_else(|| self.config.connections.first().cloned()).ok_or("no connection given; use -c")?;
        hub.connect(c.parse()?);
        Ok(hub)
    }
    pub fn vehicle(&self) -> Result<Vehicle, String> {
        let hub = self.hub()?;
        hub.wait_vehicle(self.sys, Duration::from_secs_f32(self.timeout.clamp(0.1, 3600.0))).ok_or_else(|| {
            let l = &hub.links()[0];
            match &l.state { typhon_core::LinkState::Down(e) => format!("{}: {e}", l.spec), _ => format!("no vehicle heard on {} in {} s", l.spec, self.timeout) }
        })
    }
    /// Ask on the terminal. Without a terminal, dangerous actions need --yes.
    pub fn confirm(&self, q: &str) -> Res {
        if self.yes { return Ok(()); }
        if !std::io::stdin().is_terminal() { return Err(format!("{q} Not a terminal, so nothing was done; pass --yes to confirm.")); }
        eprint!("{q} [y/N] "); let _ = std::io::stderr().flush(); let mut s = String::new(); std::io::stdin().read_line(&mut s).map_err(|e| e.to_string())?;
        if matches!(s.trim().to_lowercase().as_str(), "y" | "yes") { Ok(()) } else { Err("Nothing done.".into()) }
    }
}
/// Progress bar on stderr, only on a terminal.
pub fn bar(label: &str) -> impl FnMut(u64, u64) -> bool + '_ {
    let tty = std::io::stderr().is_terminal(); let mut last = None::<std::time::Instant>;
    move |a, b| {
        let fin = b > 0 && a >= b;
        if tty && (fin || last.is_none_or(|t| t.elapsed().as_millis() > 80)) { last = Some(std::time::Instant::now()); if b > 0 { eprint!("\r{label} {:3}% ({a}/{b})\x1b[K", a.min(b) * 100 / b); } else { eprint!("\r{label} {a}\x1b[K"); } if fin { eprint!("\r\x1b[K"); } let _ = std::io::stderr().flush(); }
        true
    }
}
pub fn s<E: std::fmt::Display>(e: E) -> String { e.to_string() }
/// Like println!, but a closed pipe (`typhon ... | head`) ends the program quietly.
#[macro_export]
macro_rules! out { ($($a:tt)*) => {{ use std::io::Write; if writeln!(std::io::stdout().lock(), $($a)*).is_err() { std::process::exit(0) } }} }

fn main() {
    let c = Cli::parse();
    let config = Config::load().unwrap_or_else(|e| { eprintln!("typhon: config ignored: {e}"); Config::default() });
    let cx = Cx { connect: c.connect, sys: c.sys, json: c.json, yes: c.yes, timeout: c.timeout, config };
    let r = match c.cmd { Cmd::Vehicle(v) => vehicle::run(&cx, v), Cmd::Log(l) => logs::run(&cx, l), Cmd::Plan(p) => plan::run(&cx, p), Cmd::Firmware(f) => fw::run(&cx, f), Cmd::Radio(x) => radio::run(&cx, x), Cmd::Can(x) => can::run(&cx, x), Cmd::RtkBase(x) => rtk::run(&cx, x), Cmd::Script(x) => script::run(&cx, x), Cmd::Sim(x) => sim::run(&cx, x) };
    if let Err(e) = r { eprintln!("typhon: {e}"); std::process::exit(1); }
}
