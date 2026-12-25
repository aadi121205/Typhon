use crate::{bar, out, s, Cx, Res};
use clap::Subcommand;
use std::path::{Path, PathBuf};
use std::time::Duration;
use typhon_core::sitl::{self, Home, Kind, Sim};
use typhon_firmware::{CancelToken, Client};

#[derive(Subcommand)]
pub enum Cmd {
    /// Run a simulated vehicle until Ctrl-C: copter, plane, quadplane, rover or sub
    Start {
        #[arg(value_parser = kind)]
        kind: Kind,
        /// Where it starts: lat,lon[,altitude[,heading]]
        #[arg(long, allow_hyphen_values = true)]
        home: Option<Home>,
        /// Times faster than real time
        #[arg(long, default_value_t = 1.0)]
        speed: f32,
        /// Number of vehicles, for a swarm with different system ids
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=20))]
        count: u8,
        /// First instance; the port is 5760 + 10 x instance
        #[arg(long, default_value_t = 0)]
        instance: u8,
        /// Physics model, such as hexa or plane-elevon
        #[arg(long)]
        model: Option<String>,
        /// Start with factory parameters
        #[arg(long)]
        wipe: bool,
        /// Folder with arducopter, arduplane ... (default: your ArduPilot build, then the download)
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Download the latest stable simulator from ardupilot.org
    Download { #[arg(value_parser = kind)] kind: Kind },
    /// Simulators that are ready to run
    List {
        #[arg(long)]
        dir: Option<PathBuf>,
    },
}

fn kind(t: &str) -> Result<Kind, String> { Kind::parse(t).ok_or_else(|| format!("use one of {}", Kind::ALL.map(Kind::id).join(", "))) }

/// Fetch, check and install the simulator for `k`.
fn download(cx: &Cx, k: Kind) -> Result<PathBuf, String> {
    if cx.config.offline { return Err("offline mode is on in the settings".into()); }
    let (bin, version) = k.urls().map_err(s)?;
    let client = Client::with(&cx.config.user_agent, sitl::cache_dir().join("download")); let cancel = CancelToken::new();
    let v = client.fetch(&version, Duration::ZERO, 64 * 1024, &mut |_, _| {}, &cancel).map_err(s)?;
    let text = std::fs::read_to_string(&v.path).map_err(s)?;
    let label = format!("Downloading {}", k.binary()); let mut b = bar(&label);
    let f = client.fetch(&bin, Duration::ZERO, 256 << 20, &mut |a, t| { b(a, t.unwrap_or(0)); }, &cancel).map_err(s)?;
    let out = sitl::install(&f.path, k, &text, &sitl::cache_dir()).map_err(s);
    // The installed copy is all that is needed; a bad download must not be reused.
    client.forget(&bin);
    out
}

pub fn run(cx: &Cx, c: Cmd) -> Res {
    match c {
        Cmd::Download { kind } => { let p = download(cx, kind)?; out!("{}", p.display()); }
        Cmd::List { dir } => {
            for k in Kind::ALL { match sitl::find_binary(k, dir.as_deref()) { Some((p, from)) => out!("{:10} {} ({})", k.id(), p.display(), from.name()), None => out!("{:10} not found; get it with: typhon sim download {}", k.id(), k.id()) } }
            out!("Data folders: {}", sitl::data_dir().display());
        }
        Cmd::Start { kind, home, speed, count, instance, model, wipe, dir } => {
            let binary = match sitl::find_binary(kind, dir.as_deref()) { Some((p, _)) => p, None if dir.is_some() => return Err(format!("{} is not in {}", kind.binary(), dir.as_deref().unwrap_or(Path::new("")).display())), None => { eprintln!("No {} found; downloading it.", kind.binary()); download(cx, kind)? } };
            let mut sims = vec![];
            for i in 0..count {
                let cfg = sitl::Config { instance: instance.checked_add(i).ok_or("instance is too high")?, sysid: 1 + i, home: home.unwrap_or_default().shifted(i as f64 * 10.0), speedup: speed, wipe, model: model.clone(), ..sitl::Config::new(kind, &binary) };
                let sim = Sim::start(cfg).map_err(s)?;
                out!("Simulated {} {}: {}  (system id {}, data in {})", kind.id(), sim.cfg.instance, sim.cfg.connection(), sim.cfg.sysid, sim.cfg.data_folder().display());
                sims.push(sim);
            }
            out!("Connect with: typhon-gui, or typhon -c {} status. Ctrl-C stops the simulation.", sims[0].cfg.connection());
            // Ctrl-C ends this process; the simulators get the parent-death signal.
            loop {
                if let Some((x, how)) = sims.iter().find_map(|x| x.exited().map(|h| (x, h))) { return Err(format!("the simulator on port {} stopped ({how}):\n{}", x.cfg.port(), x.log(12))); }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
    Ok(())
}
