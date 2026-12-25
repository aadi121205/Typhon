//! Start and stop ArduPilot simulators on this computer.
//!
//! The simulator is a child process: it ends when its [`Sim`] is dropped and, through the parent-death signal, when this
//! program ends in any other way. Downloading the programs is left to the caller.
use crate::{Error, Result};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind { Copter, Plane, QuadPlane, Rover, Sub }
impl Kind {
    pub const ALL: [Kind; 5] = [Kind::Copter, Kind::Plane, Kind::QuadPlane, Kind::Rover, Kind::Sub];
    pub fn id(self) -> &'static str { match self { Kind::Copter => "copter", Kind::Plane => "plane", Kind::QuadPlane => "quadplane", Kind::Rover => "rover", Kind::Sub => "sub" } }
    pub fn name(self) -> &'static str { match self { Kind::Copter => "Multicopter", Kind::Plane => "Plane", Kind::QuadPlane => "QuadPlane (VTOL)", Kind::Rover => "Rover or boat", Kind::Sub => "Submarine" } }
    pub fn parse(s: &str) -> Option<Kind> { Kind::ALL.into_iter().find(|k| k.id() == s.to_ascii_lowercase()) }
    pub fn binary(self) -> &'static str { match self { Kind::Copter => "arducopter", Kind::Plane | Kind::QuadPlane => "arduplane", Kind::Rover => "ardurover", Kind::Sub => "ardusub" } }
    /// Folder on firmware.ardupilot.org.
    pub fn server_folder(self) -> &'static str { match self { Kind::Copter => "Copter", Kind::Plane | Kind::QuadPlane => "Plane", Kind::Rover => "Rover", Kind::Sub => "Sub" } }
    pub fn default_model(self) -> &'static str { match self { Kind::Copter => "+", Kind::Plane => "plane", Kind::QuadPlane => "quadplane", Kind::Rover => "rover", Kind::Sub => "vectored" } }
    /// Settings that make the simulated vehicle ready to move, from ArduPilot's Tools/autotest (GPL-3.0).
    pub fn defaults(self) -> String {
        let s = match self { Kind::Copter => COPTER_PARAMS, Kind::Plane => PLANE_PARAMS, Kind::QuadPlane => QUADPLANE_PARAMS, Kind::Rover => ROVER_PARAMS, Kind::Sub => SUB_PARAMS };
        s.split(';').filter(|l| !l.is_empty()).map(|l| format!("{l}\n")).collect()
    }
    /// Where the latest stable simulator for this computer is published, with the file that names its source revision.
    pub fn urls(self) -> Result<(String, String)> {
        if !cfg!(target_arch = "x86_64") { return Err(Error::Invalid("ardupilot.org publishes no simulator for this processor; build ArduPilot and choose its build/sitl/bin folder".into())); }
        let d = format!("https://firmware.ardupilot.org/{}/stable/SITL_x86_64_linux_gnu", self.server_folder());
        Ok((format!("{d}/{}", self.binary()), format!("{d}/git-version.txt")))
    }
}

/// Where the vehicle starts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Home { pub lat: f64, pub lon: f64, pub alt: f32, pub heading: f32 }
impl Default for Home { fn default() -> Self { Home { lat: -35.363262, lon: 149.165237, alt: 584.0, heading: 353.0 } } }
impl std::fmt::Display for Home { fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { write!(f, "{:.7},{:.7},{},{}", self.lat, self.lon, self.alt, self.heading) } }
impl std::str::FromStr for Home {
    type Err = String;
    /// `lat,lon[,altitude[,heading]]`
    fn from_str(s: &str) -> std::result::Result<Home, String> {
        let bad = || format!("'{s}' is not a place: give latitude,longitude[,altitude[,heading]]");
        let p: Vec<f64> = s.split(',').map(|x| x.trim().parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(bad)).collect::<std::result::Result<_, _>>()?;
        if !(2..=4).contains(&p.len()) || p[0].abs() > 90.0 || p[1].abs() > 180.0 { return Err(bad()); }
        let h = Home { lat: p[0], lon: p[1], alt: *p.get(2).unwrap_or(&0.0) as f32, heading: (*p.get(3).unwrap_or(&0.0) as f32).rem_euclid(360.0) };
        if !(-500.0..=8000.0).contains(&h.alt) { return Err("altitude is out of range".into()); }
        Ok(h)
    }
}
impl Home {
    /// The same place `east` metres to the side, so that vehicles of a swarm do not start inside each other.
    pub fn shifted(self, east: f64) -> Home { Home { lon: self.lon + east / (111_320.0 * self.lat.to_radians().cos().max(0.01)), ..self } }
}

#[derive(Debug, Clone)]
pub struct Config { pub kind: Kind, pub binary: PathBuf, pub instance: u8, pub sysid: u8, pub home: Home, pub speedup: f32, /** Forget the parameters of the last run. */ pub wipe: bool, pub model: Option<String>, /** Data folder; the default is one per kind and instance. */ pub dir: Option<PathBuf> }
impl Config {
    pub fn new(kind: Kind, binary: impl Into<PathBuf>) -> Config { Config { kind, binary: binary.into(), instance: 0, sysid: 1, home: Home::default(), speedup: 1.0, wipe: false, model: None, dir: None } }
    pub fn port(&self) -> u16 { port(self.instance) }
    /// Connection that reaches this simulator.
    pub fn connection(&self) -> String { format!("tcp:127.0.0.1:{}", self.port()) }
    pub fn data_folder(&self) -> PathBuf { self.dir.clone().unwrap_or_else(|| data_dir().join(format!("{}-{}", self.kind.id(), self.instance))) }
    fn args(&self) -> Vec<String> {
        let model = self.model.clone().filter(|m| !m.is_empty()).unwrap_or_else(|| self.kind.default_model().into());
        let mut a: Vec<String> = ["--model", &model, "--speedup", &self.speedup.to_string(), "-I", &self.instance.to_string(), "--sysid", &self.sysid.to_string(), "--home", &self.home.to_string(), "--defaults", "typhon-defaults.parm"].iter().map(|s| s.to_string()).collect();
        // ArduPilot drops only the short form when it restarts itself.
        if self.wipe { a.push("-w".into()); }
        a
    }
}
pub fn port(instance: u8) -> u16 { 5760 + 10 * instance as u16 }

fn home_dir() -> PathBuf { std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into()) }
fn xdg(var: &str, fallback: &str) -> PathBuf { std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home_dir().join(fallback)) }
/// Where downloaded simulators are kept.
pub fn cache_dir() -> PathBuf { xdg("XDG_CACHE_HOME", ".cache").join("typhon/sitl") }
/// Where each simulator keeps its parameters, logs and scripts.
pub fn data_dir() -> PathBuf { xdg("XDG_DATA_HOME", ".local/share").join("typhon/sitl") }

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Source { Chosen, LocalTree, Downloaded }
impl Source { pub fn name(self) -> &'static str { match self { Source::Chosen => "your folder", Source::LocalTree => "your ArduPilot build", Source::Downloaded => "downloaded" } } }

fn runnable(p: &Path) -> bool { p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0) }
/// The simulator program: the chosen folder, then a local ArduPilot build, then a download. A chosen folder excludes the rest.
pub fn find_binary(kind: Kind, chosen: Option<&Path>) -> Option<(PathBuf, Source)> {
    if let Some(d) = chosen { return [d.join(kind.binary()), d.join("build/sitl/bin").join(kind.binary())].into_iter().find(|p| runnable(p)).map(|p| (p, Source::Chosen)); }
    let tree = std::env::var_os("TYPHON_ARDUPILOT").map(PathBuf::from).into_iter().chain(["ardupilot", "Projects/ardupilot"].map(|d| home_dir().join(d))).map(|d| d.join("build/sitl/bin").join(kind.binary())).find(|p| runnable(p));
    tree.map(|p| (p, Source::LocalTree)).or_else(|| Some(cache_dir().join(kind.binary())).filter(|p| runnable(p)).map(|p| (p, Source::Downloaded)))
}

/// Check a downloaded simulator and put it where [`find_binary`] looks. The server publishes no checksum, so this checks
/// that the file is a 64-bit x86 Linux program built from the revision named in `git_version`.
pub fn install(downloaded: &Path, kind: Kind, git_version: &str, into: &Path) -> Result<PathBuf> {
    let d = std::fs::read(downloaded)?;
    if d.len() < 64 || &d[..4] != b"\x7fELF" || d[4] != 2 || d[18] != 62 { return Err(Error::Invalid("the download is not a Linux program for this processor".into())); }
    let sha = git_version.split_whitespace().skip_while(|w| *w != "commit").nth(1).filter(|s| s.len() >= 8 && s.chars().all(|c| c.is_ascii_hexdigit())).ok_or_else(|| Error::Invalid("the server's version file names no revision".into()))?;
    let short = &sha.as_bytes()[..8];
    if !d.windows(short.len()).any(|w| w == short) { return Err(Error::Invalid(format!("the download does not contain revision {}; try again later", &sha[..8]))); }
    std::fs::create_dir_all(into)?; let out = into.join(kind.binary()); let tmp = into.join(format!(".{}.{}", kind.binary(), std::process::id()));
    std::fs::write(&tmp, &d)?; std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?; std::fs::rename(&tmp, &out)?;
    Ok(out)
}

/// Whether something listens on a local TCP port, without connecting to it.
fn listening(port: u16) -> bool {
    let want = format!(":{port:04X}");
    ["/proc/net/tcp", "/proc/net/tcp6"].iter().filter_map(|f| std::fs::read_to_string(f).ok()).any(|t| t.lines().skip(1).any(|l| { let mut c = l.split_whitespace().skip(1); c.next().is_some_and(|local| local.ends_with(&want)) && c.nth(1) == Some("0A") }))
}

#[derive(Default)]
struct Shared { log: Mutex<VecDeque<String>>, exit: Mutex<Option<String>>, stop: AtomicBool }

/// A running simulator.
pub struct Sim { pub cfg: Config, pub pid: u32, shared: Arc<Shared>, owner: Option<std::thread::JoinHandle<()>> }

fn keep(r: impl Read + Send + 'static, s: Arc<Shared>) {
    std::thread::spawn(move || {
        let mut r = BufReader::new(r); let mut line = vec![];
        loop {
            line.clear();
            if !matches!((&mut r).take(4096).read_until(b'\n', &mut line), Ok(n) if n > 0) { break; }
            let mut log = s.log.lock().unwrap(); if log.len() >= 200 { log.pop_front(); } log.push_back(String::from_utf8_lossy(&line).trim_end().to_string());
        }
    });
}

impl Sim {
    /// Start a simulator and wait until it listens. The error carries what the program said.
    pub fn start(cfg: Config) -> Result<Sim> {
        if !(0.1..=100.0).contains(&cfg.speedup) { return Err(Error::Invalid("speed must be between 0.1 and 100".into())); }
        if cfg.instance > 200 || cfg.sysid == 0 { return Err(Error::Invalid("instance must be 0-200 and the system id at least 1".into())); }
        if !runnable(&cfg.binary) { return Err(Error::Invalid(format!("{} is not a program that can be run", cfg.binary.display()))); }
        let port = cfg.port();
        if listening(port) { return Err(Error::Invalid(format!("port {port} is in use, probably by another simulator; choose another instance"))); }
        let dir = cfg.data_folder(); std::fs::create_dir_all(&dir)?; std::fs::write(dir.join("typhon-defaults.parm"), cfg.kind.defaults())?;
        let mut cmd = Command::new(std::fs::canonicalize(&cfg.binary)?); cmd.args(cfg.args()).current_dir(&dir).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // SAFETY: prctl is async-signal-safe and touches no memory of this process.
        unsafe { cmd.pre_exec(|| { if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 { return Err(std::io::Error::last_os_error()); } Ok(()) }); }
        let shared = Arc::new(Shared::default()); let s = shared.clone(); let (tx, rx) = mpsc::channel();
        // The parent-death signal follows the thread that started the child, so one thread owns it for its whole life.
        let owner = std::thread::Builder::new().name("sitl".into()).spawn(move || {
            let mut child = match cmd.spawn() { Ok(c) => c, Err(e) => { let _ = tx.send(Err(e)); return; } };
            if let Some(o) = child.stdout.take() { keep(o, s.clone()); }
            if let Some(e) = child.stderr.take() { keep(e, s.clone()); }
            let _ = tx.send(Ok(child.id()));
            loop {
                if s.stop.load(Relaxed) { let _ = child.kill(); let _ = child.wait(); *s.exit.lock().unwrap() = Some("stopped".into()); return; }
                match child.try_wait() { Ok(Some(st)) => { *s.exit.lock().unwrap() = Some(st.to_string()); return; } Ok(None) => {} Err(e) => { *s.exit.lock().unwrap() = Some(e.to_string()); return; } }
                std::thread::park_timeout(Duration::from_millis(50));
            }
        })?;
        let pid = rx.recv().map_err(|_| Error::Io("the simulator could not be started".into()))??;
        let sim = Sim { cfg, pid, shared, owner: Some(owner) };
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(how) = sim.exited() {
                std::thread::sleep(Duration::from_millis(100));
                return Err(Error::Io(format!("the simulator stopped at once ({how}):\n{}", sim.log(12))));
            }
            if listening(port) { return Ok(sim); }
            if Instant::now() > end { return Err(Error::Io(format!("the simulator did not open port {port}:\n{}", sim.log(12)))); }
            std::thread::sleep(Duration::from_millis(30));
        }
    }
    /// How the program ended, if it has.
    pub fn exited(&self) -> Option<String> { self.shared.exit.lock().unwrap().clone() }
    /// The last lines the program printed.
    pub fn log(&self, lines: usize) -> String { let l = self.shared.log.lock().unwrap(); l.iter().skip(l.len().saturating_sub(lines)).cloned().collect::<Vec<_>>().join("\n") }
    pub fn stop(&mut self) {
        self.shared.stop.store(true, Relaxed);
        if let Some(t) = self.owner.take() { t.thread().unpark(); let _ = t.join(); }
    }
}
impl Drop for Sim { fn drop(&mut self) { self.stop(); } }

const COPTER_PARAMS: &str = "\
    FRAME_TYPE 0;FS_THR_ENABLE 1;ARSPD_PIN 1;ARSPD_BUS 2;ATC_RAT_YAW_P 0.3;ATC_RAT_YAW_I 0.02;BATT_MONITOR 4;COMPASS_OFS_X 5;COMPASS_OFS_Y 13;COMPASS_OFS_Z -18;COMPASS_OFS2_X 5;COMPASS_OFS2_Y 13;\
    COMPASS_OFS2_Z -18;COMPASS_OFS3_X 5;COMPASS_OFS3_Y 13;COMPASS_OFS3_Z -18;FENCE_RADIUS 150;FRAME_CLASS 1;RC1_MAX 2000;RC1_MIN 1000;RC1_TRIM 1500;RC2_MAX 2000;RC2_MIN 1000;RC2_TRIM 1500;\
    RC3_MAX 2000;RC3_MIN 1000;RC3_TRIM 1500;RC4_MAX 2000;RC4_MIN 1000;RC4_TRIM 1500;RC5_MAX 2000;RC5_MIN 1000;RC5_TRIM 1500;RC6_MAX 2000;RC6_MIN 1000;RC6_TRIM 1500;RC7_MAX 2000;RC7_MIN 1000;\
    RC7_OPTION 7;RC7_TRIM 1500;RC8_MAX 2000;RC8_MIN 1000;RC8_TRIM 1500;FLTMODE1 7;FLTMODE2 9;FLTMODE3 6;FLTMODE4 3;FLTMODE5 5;FLTMODE6 0;SIM_BARO_RND 0;INS_ACCOFFS_X 0.001;INS_ACCOFFS_Y 0.001;\
    INS_ACCOFFS_Z 0.001;INS_ACCSCAL_X 1.001;INS_ACCSCAL_Y 1.001;INS_ACCSCAL_Z 1.001;INS_ACC2OFFS_X 0.001;INS_ACC2OFFS_Y 0.001;INS_ACC2OFFS_Z 0.001;INS_ACC2SCAL_X 1.001;INS_ACC2SCAL_Y 1.001;\
    INS_ACC2SCAL_Z 1.001;INS_ACC3OFFS_X 0;INS_ACC3OFFS_Y 0;INS_ACC3OFFS_Z 0;INS_ACC3SCAL_X 1;INS_ACC3SCAL_Y 1;INS_ACC3SCAL_Z 1;MOT_THST_EXPO 0.65;MOT_THST_HOVER 0.39;MOT_BAT_VOLT_MIN 9.6;\
    MOT_BAT_VOLT_MAX 12.8;";
const PLANE_PARAMS: &str = "\
    EK2_ENABLE 1;BATT_MONITOR 4;LOG_BITMASK 65535;AIRSPEED_CRUISE 22;PTCH_TRIM_DEG 0;TRIM_THROTTLE 50;PTCH_LIM_MIN_DEG -20;PTCH_LIM_MAX_DEG 25;ROLL_LIMIT_DEG 65;LAND_PITCH_DEG 1;LAND_FLARE_SEC 3;\
    ARSPD_USE 1;AIRSPEED_MAX 30;AIRSPEED_MIN 10;KFF_RDDRMIX 0.5;THR_MAX 100;RC1_MAX 2000;RC1_MIN 1000;RC1_TRIM 1500;RC2_MAX 2000;RC2_MIN 1000;RC2_TRIM 1500;RC3_MAX 2000;RC3_MIN 1000;\
    SERVO3_MIN 1000;SERVO3_MAX 2000;RC3_TRIM 1000;RC4_MAX 2000;RC4_MIN 1000;RC4_TRIM 1500;RC5_MAX 2000;RC5_MIN 1000;RC5_TRIM 1500;RC6_MAX 2000;RC6_MIN 1000;RC6_TRIM 1500;RC7_MAX 2000;\
    RC7_MIN 1000;RC7_TRIM 1500;RC8_MAX 2000;RC8_MIN 1000;RC8_TRIM 1500;FLTMODE1 10;FLTMODE2 11;FLTMODE3 12;FLTMODE4 5;FLTMODE5 2;FLTMODE6 0;FLTMODE_CH 8;WP_LOITER_RAD 80;WP_RADIUS 50;\
    RLL2SRV_RMAX 90;RLL2SRV_TCONST 0.25;RLL_RATE_D 0.01743;RLL_RATE_FF 0.237212;RLL_RATE_I 0.25;RLL_RATE_P 0.3;PTCH2SRV_RMAX_DN 90;PTCH2SRV_RMAX_UP 90;PTCH2SRV_TCONST 0.25;PTCH_RATE_D 0.007265;\
    PTCH_RATE_FF 0.595723;PTCH_RATE_I 0.11;PTCH_RATE_P 0.15;PTCH2SRV_RLL 1;NAVL1_PERIOD 15;ACRO_LOCKING 1;INS_ACCOFFS_X 0.001;INS_ACCOFFS_Y 0.001;INS_ACCOFFS_Z 0.001;INS_ACCSCAL_X 1.001;\
    INS_ACCSCAL_Y 1.001;INS_ACCSCAL_Z 1.001;INS_ACC2OFFS_X 0.001;INS_ACC2OFFS_Y 0.001;INS_ACC2OFFS_Z 0.001;INS_ACC2SCAL_X 1.001;INS_ACC2SCAL_Y 1.001;INS_ACC2SCAL_Z 1.001;INS_GYR_CAL 0;";
const QUADPLANE_PARAMS: &str = "\
    ARMING_RUDDER 2;AIRSPEED_MAX 35;AIRSPEED_MIN 13;ARSPD_USE 1;AUTOTUNE_LEVEL 8;COMPASS_OFS2_X -0.420265;COMPASS_OFS2_Y -0.726942;COMPASS_OFS2_Z 6.665476;COMPASS_OFS3_X -0.420265;\
    COMPASS_OFS3_Y -0.726942;COMPASS_OFS3_Z 6.665476;COMPASS_OFS_X -0.45357;COMPASS_OFS_Y -0.585846;COMPASS_OFS_Z 6.815743;EK3_ENABLE 1;FBWB_CLIMB_RATE 10;FLTMODE1 10;FLTMODE2 11;FLTMODE3 12;\
    FLTMODE4 5;FLTMODE5 19;FLTMODE6 5;FLTMODE_CH 5;INS_ACC2OFFS_X 0.001;INS_ACC2OFFS_Y 0.001;INS_ACC2OFFS_Z 0.001;INS_ACC2SCAL_X 1.001;INS_ACC2SCAL_Y 1.001;INS_ACC2SCAL_Z 1.001;\
    INS_ACCOFFS_X 0.001;INS_ACCOFFS_Y 0.001;INS_ACCOFFS_Z 0.001;INS_ACCSCAL_X 1.001;INS_ACCSCAL_Y 1.001;INS_ACCSCAL_Z 1.001;INS_GYR_CAL 0;KFF_RDDRMIX 0.5;PTCH_LIM_MAX_DEG 30;PTCH_LIM_MIN_DEG -30;\
    ROLL_LIMIT_DEG 65;NAVL1_PERIOD 14;PTCH_RATE_D 0;PTCH_RATE_I 0.2125;PTCH_RATE_IMAX 0.888889;PTCH_RATE_P 0.309954;PTCH2SRV_RLL 1;Q_ASSIST_SPEED 18;Q_ENABLE 1;RALLY_INCL_HOME 0;RALLY_LIMIT_KM 5;\
    RALLY_TOTAL 0;RC1_DZ 30;RC1_MAX 1886;RC1_MIN 1087;RC1_TRIM 1500;RC3_MAX 2000;RC3_MIN 1000;SERVO3_MIN 1000;SERVO3_MAX 2000;RLL_RATE_D 0;RLL_RATE_I 0.2125;RLL_RATE_IMAX 0.888889;\
    RLL_RATE_P 0.141009;SCHED_LOOP_RATE 300;THR_MAX 100;AIRSPEED_CRUISE 25;LOG_BITMASK 65534;Q_M_THST_EXPO 0.65;Q_M_PWM_MIN 1000;Q_M_PWM_MAX 2000;Q_M_BAT_VOLT_MAX 12.8;Q_M_BAT_VOLT_MIN 9.6;\
    Q_A_RAT_RLL_P 0.108;Q_A_RAT_RLL_I 0.108;Q_A_RAT_RLL_D 0.001;Q_A_RAT_PIT_P 0.103;Q_A_RAT_PIT_I 0.103;Q_A_RAT_PIT_D 0.001;Q_A_RAT_YAW_P 0.2;Q_A_RAT_YAW_I 0.02;Q_A_ANG_RLL_P 6;Q_A_ANG_PIT_P 6;\
    RTL_ALTITUDE 20;PTCH_RATE_FF 1.407055;RLL_RATE_FF 0.552741;";
const ROVER_PARAMS: &str = "\
    ARSPD_PIN 1;ARSPD_BUS 2;ATC_SPEED_P 0.1;ATC_STR_RAT_FF 0.75;BATT_MONITOR 4;CRUISE_SPEED 5;CRUISE_THROTTLE 30;INS_ACC2OFFS_X 0.001;INS_ACC2OFFS_Y 0.001;INS_ACC2OFFS_Z 0.001;\
    INS_ACC2SCAL_X 1.001;INS_ACC2SCAL_Y 1.001;INS_ACC2SCAL_Z 1.001;INS_ACCOFFS_X 0.001;INS_ACCOFFS_Y 0.001;INS_ACCOFFS_Z 0.001;INS_ACCSCAL_X 1.001;INS_ACCSCAL_Y 1.001;INS_ACCSCAL_Z 1.001;\
    MODE3 11;MODE4 10;MODE5 2;RC1_MAX 2000;RC1_MIN 1000;RC3_MAX 2000;RC3_MIN 1000;RELAY1_PIN 1;RELAY2_PIN 2;SERVO1_MIN 1000;SERVO1_MAX 2000;SERVO3_MAX 2000;SERVO3_MIN 1000;SIM_PIN_MASK 127;\
    WP_RADIUS 3;WP_SPEED 5;INS_LOG_BAT_MASK 127;";
const SUB_PARAMS: &str = "\
    ARSPD_PIN 1;ARSPD_BUS 2;BATT_MONITOR 4;BTN0_FUNCTION 0;BTN10_SFUNCTION 0;BTN10_FUNCTION 22;BTN10_SFUNCTION 0;BTN11_FUNCTION 42;BTN11_SFUNCTION 47;BTN12_FUNCTION 43;BTN12_SFUNCTION 46;\
    BTN13_FUNCTION 33;BTN13_SFUNCTION 45;BTN14_FUNCTION 32;BTN14_SFUNCTION 44;BTN15_FUNCTION 0;BTN15_SFUNCTION 0;BTN1_FUNCTION 6;BTN1_SFUNCTION 0;BTN2_FUNCTION 8;BTN2_SFUNCTION 0;BTN3_FUNCTION 7;\
    BTN3_SFUNCTION 0;BTN4_FUNCTION 4;BTN4_SFUNCTION 0;BTN5_FUNCTION 1;BTN5_SFUNCTION 0;BTN6_FUNCTION 3;BTN6_SFUNCTION 0;BTN7_FUNCTION 21;BTN7_SFUNCTION 0;BTN8_FUNCTION 48;BTN8_SFUNCTION 0;\
    BTN9_FUNCTION 23;BTN9_SFUNCTION 0;COMPASS_OFS_X 5;COMPASS_OFS_Y 13;COMPASS_OFS_Z -18;COMPASS_OFS2_X 5;COMPASS_OFS2_Y 13;COMPASS_OFS2_Z -18;COMPASS_OFS3_X 5;COMPASS_OFS3_Y 13;\
    COMPASS_OFS3_Z -18;INS_ACCOFFS_X 0.001;INS_ACCOFFS_Y 0.001;INS_ACCOFFS_Z 0.001;INS_ACCSCAL_X 1.001;INS_ACCSCAL_Y 1.001;INS_ACCSCAL_Z 1.001;INS_ACC2OFFS_X 0.001;INS_ACC2OFFS_Y 0.001;\
    INS_ACC2OFFS_Z 0.001;INS_ACC2SCAL_X 1.001;INS_ACC2SCAL_Y 1.001;INS_ACC2SCAL_Z 1.001;INS_ACC3OFFS_X 0;INS_ACC3OFFS_Y 0;INS_ACC3OFFS_Z 0;INS_ACC3SCAL_X 1;INS_ACC3SCAL_Y 1;INS_ACC3SCAL_Z 1;\
    RC8_OPTION 213;MNT1_PITCH_MAX 45;MNT1_PITCH_MIN -45;MNT1_DEFLT_MODE 3;MNT1_RC_RATE 30;MNT1_TYPE 7;PSC_D_ACC_P 0.2;PSC_D_ACC_I 0.4;PSC_D_ACC_FF 0.075;PSC_D_VEL_P 8;PSC_D_POS_P 3;\
    PSC_NE_POS_P 2.5;PSC_NE_VEL_D 0.8;PSC_NE_VEL_I 0.5;PSC_NE_VEL_P 5;RNGFND1_MAX 30;RNGFND1_PIN 0;RNGFND1_SCALING 12.12;RNGFND1_TYPE 1;SERVO8_FUNCTION 7;SERVO8_MAX 1900;SERVO8_MIN 1100;\
    BARO_EXT_BUS 1;PILOT_ACCEL_Z 200;PILOT_SPEED_UP 200;PSC_JERK_D 8;LOG_BITMASK 180222;SIM_BARO_RND 0.02;RC_OPTIONS 0;RC3_TRIM 1500;RC_PROTOCOLS 1;";

#[cfg(test)]
mod tests {
    use super::*;
    fn tmp(name: &str) -> PathBuf { let d = std::env::temp_dir().join(format!("typhon-sitl-{name}-{}", std::process::id())); std::fs::create_dir_all(&d).unwrap(); d }
    #[test] fn places() {
        let h: Home = "-35.36, 149.16".parse().unwrap(); assert_eq!((h.lat, h.alt), (-35.36, 0.0));
        assert_eq!("1,2,3,-90".parse::<Home>().unwrap().heading, 270.0);
        for bad in ["", "1", "91,0", "0,181", "a,b", "1,2,3,4,5", "nan,0"] { assert!(bad.parse::<Home>().is_err(), "{bad}"); }
        assert!((Home::default().shifted(100.0).lon - Home::default().lon - 0.0011).abs() < 0.0001);
    }
    #[test] fn kinds() {
        for k in Kind::ALL { assert_eq!(Kind::parse(k.id()), Some(k)); let d = k.defaults(); assert!(d.lines().count() > 10 && d.lines().all(|l| l.split(' ').count() == 2 && l.split(' ').nth(1).unwrap().parse::<f32>().is_ok()), "{k:?}"); }
        assert_eq!(Config { instance: 32, ..Config::new(Kind::Copter, "x") }.port(), 6080);
    }
    #[test] fn downloads_are_checked() {
        let d = tmp("install"); let f = d.join("dl"); let mut b = vec![0u8; 100]; b[..4].copy_from_slice(b"\x7fELF"); b[4] = 2; b[18] = 62; b.extend_from_slice(b"ArduCopter (d9c5097c)");
        std::fs::write(&f, &b).unwrap(); let v = "commit d9c5097c3d8333435712ffed86bca8ce00c4bb46\nAuthor: x";
        let out = install(&f, Kind::Copter, v, &d.join("bin")).unwrap(); assert!(runnable(&out));
        assert!(install(&f, Kind::Copter, "commit 0123456789ab", &d).is_err()); assert!(install(&f, Kind::Copter, "nothing", &d).is_err());
        std::fs::write(&f, b"<html>").unwrap(); assert!(install(&f, Kind::Copter, v, &d).is_err());
        let _ = std::fs::remove_dir_all(d);
    }
    #[test] fn process_is_stopped_and_errors_carry_output() {
        let d = tmp("run"); let bin = d.join("fake");
        std::fs::write(&bin, "#!/bin/sh\necho 'no such model' >&2\nexit 3\n").unwrap(); std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cfg = Config { instance: 199, dir: Some(d.join("data")), ..Config::new(Kind::Copter, &bin) };
        let e = match Sim::start(cfg.clone()) { Err(e) => e.to_string(), Ok(_) => panic!("started") }; assert!(e.contains("no such model"), "{e}");
        assert!(d.join("data/typhon-defaults.parm").exists());
        let _ = std::fs::remove_dir_all(d);
    }
}
