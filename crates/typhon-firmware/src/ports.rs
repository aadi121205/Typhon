//! Serial ports from sysfs, a guess at what is attached, reasons they may not work, and hot-plug events.
//!
//! Nothing here opens a serial port.

use crate::manifest::UsbId;
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::fs::{inotify, Access};
use std::collections::BTreeMap;
use std::fs;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

/// What is probably attached.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PortKind {
    /// A flight controller running its firmware.
    Autopilot,
    /// A flight controller waiting in its bootloader.
    Bootloader,
    /// A USB adapter chip as used in SiK radios. The same chips are in plain USB-serial cables.
    TelemetryRadio,
    /// Some other USB serial device.
    UsbSerial,
    /// A UART built into the computer.
    BuiltIn,
}

impl PortKind {
    pub fn label(self) -> &'static str {
        match self {
            PortKind::Autopilot => "Autopilot",
            PortKind::Bootloader => "Bootloader",
            PortKind::TelemetryRadio => "Telemetry radio or USB adapter",
            PortKind::UsbSerial => "USB serial device",
            PortKind::BuiltIn => "Built-in serial port",
        }
    }
}

/// A reason why a port may not work, with a remedy in its [`Display`](std::fmt::Display) text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortIssue {
    /// The user may not open the device.
    NoPermission {
        /// Group that owns the device, usually "dialout".
        group: Option<String>,
        /// The user has been added to the group but has not logged in again since.
        needs_login: bool,
    },
    /// ModemManager is running and has not been told to leave this device alone. It opens new ports for some
    /// seconds to look for modems.
    ModemManager,
}

impl std::fmt::Display for PortIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            PortIssue::NoPermission { group: Some(g), needs_login: true } => {
                write!(f, "No permission yet. You are in the {g} group, but must log out and in for it to apply.")
            }
            PortIssue::NoPermission { group: Some(g), .. } if g != "root" => {
                write!(f, "No permission. Run: sudo usermod -aG {g} $USER, then log out and in.")
            }
            PortIssue::NoPermission { .. } => f.write_str("No permission to open this port."),
            PortIssue::ModemManager => f.write_str(
                "ModemManager is running and may hold this port for a few seconds after plugging in. If connecting \
                 fails, wait or stop it: sudo systemctl stop ModemManager",
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortInfo {
    /// Device node, such as `/dev/ttyACM0`.
    pub path: PathBuf,
    /// Stable name under `/dev/serial/by-id`.
    pub by_id: Option<PathBuf>,
    pub kind: PortKind,
    pub usb: Option<UsbId>,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub usb_serial: Option<String>,
    /// Physical USB position, such as `1-4.2`. Stays the same when a device re-enumerates.
    pub usb_path: Option<String>,
    /// Number of the USB interface; devices with several ports have several.
    pub usb_interface: Option<u8>,
    pub issues: Vec<PortIssue>,
}

impl PortInfo {
    /// A port about which nothing but its path is known.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            by_id: None,
            kind: PortKind::BuiltIn,
            usb: None,
            manufacturer: None,
            product: None,
            usb_serial: None,
            usb_path: None,
            usb_interface: None,
            issues: Vec::new(),
        }
    }

    /// The stable name if there is one, otherwise the device node. Best for saving in settings.
    pub fn stable_path(&self) -> &Path {
        self.by_id.as_deref().unwrap_or(&self.path)
    }
}

/// Guess the kind of a USB serial device. The bootloader naming follows ArduPilot (`<board>-BL`) and PX4
/// (`PX4 BL FMU v5.x`); vendor ids are those used in ArduPilot board definitions.
pub fn classify(usb: UsbId, manufacturer: Option<&str>, product: Option<&str>) -> PortKind {
    let product = product.unwrap_or_default();
    let manufacturer = manufacturer.unwrap_or_default().to_lowercase();
    let known_vendor = matches!(
        (usb.vid, usb.pid),
        (0x1209, 0x5740 | 0x5741) | (0x26ac | 0x27ac | 0x2dae | 0x3162 | 0x3185 | 0x35a7, _)
    );
    let known_name = [
        "ardupilot",
        "3d robotics",
        "hex/proficnc",
        "cubepilot",
        "holybro",
        "mro",
        "auterion",
    ]
    .iter()
    .any(|m| manufacturer == *m)
        || product.contains("PX4")
        || product.to_lowercase().contains("ardupilot");
    let bootloader_name = product.ends_with("-BL") || product.split([' ', '_']).any(|w| w == "BL");
    let adapter = matches!(
        (usb.vid, usb.pid),
        // FTDI (RFD900, 3DR), Silicon Labs CP210x (Holybro and others)
        (0x0403, 0x6001 | 0x6010 | 0x6011 | 0x6014 | 0x6015) | (0x10c4, 0xea60 | 0xea70 | 0xea71)
    );
    match () {
        _ if bootloader_name => PortKind::Bootloader,
        _ if adapter => PortKind::TelemetryRadio,
        _ if known_vendor || known_name => PortKind::Autopilot,
        _ => PortKind::UsbSerial,
    }
}

/// All serial ports, autopilots first, then by name.
pub fn list() -> Vec<PortInfo> {
    list_in(Path::new("/"))
}

fn attribute(dir: &Path, name: &str) -> Option<String> {
    let text = String::from_utf8_lossy(&fs::read(dir.join(name)).ok()?)
        .trim()
        .to_string();
    (!text.is_empty()).then_some(text)
}

fn hex(dir: &Path, name: &str) -> Option<u16> {
    u16::from_str_radix(&attribute(dir, name)?, 16).ok()
}

/// As [`list`], with another directory in place of `/`.
fn list_in(root: &Path) -> Vec<PortInfo> {
    let dev = root.join("dev");
    let mut by_id = BTreeMap::new();
    for link in fs::read_dir(dev.join("serial/by-id"))
        .into_iter()
        .flatten()
        .flatten()
    {
        if let Ok(target) = fs::canonicalize(link.path()) {
            by_id.insert(target, link.path());
        }
    }
    let modem_manager = modem_manager_running(root);
    let mut ports = Vec::new();
    for entry in fs::read_dir(root.join("sys/class/tty"))
        .into_iter()
        .flatten()
        .flatten()
    {
        // Consoles and pseudo-terminals have no device behind them.
        let Ok(device) = fs::canonicalize(entry.path().join("device")) else {
            continue;
        };
        // The kernel creates ttyS nodes for UARTs that do not exist; those have type 0.
        if attribute(&entry.path(), "type").as_deref() == Some("0") {
            continue;
        }
        let path = dev.join(entry.file_name());
        let Ok(node) = fs::metadata(&path) else {
            continue;
        };
        let mut port = PortInfo::new(&path);
        for dir in device.ancestors().take_while(|d| *d != root) {
            if port.usb_interface.is_none() {
                port.usb_interface =
                    hex(dir, "bInterfaceNumber").and_then(|n| u8::try_from(n).ok());
            }
            if let (Some(vid), Some(pid)) = (hex(dir, "idVendor"), hex(dir, "idProduct")) {
                port.usb = Some(UsbId { vid, pid });
                port.manufacturer = attribute(dir, "manufacturer");
                port.product = attribute(dir, "product");
                port.usb_serial = attribute(dir, "serial");
                port.usb_path = dir.file_name().map(|n| n.to_string_lossy().into_owned());
                port.kind = classify(
                    UsbId { vid, pid },
                    port.manufacturer.as_deref(),
                    port.product.as_deref(),
                );
                break;
            }
        }
        port.by_id = fs::canonicalize(&path)
            .ok()
            .and_then(|p| by_id.get(&p).cloned());
        if rustix::fs::access(&path, Access::READ_OK | Access::WRITE_OK).is_err() {
            port.issues.push(permission_issue(root, node.gid()));
        }
        let ignored =
            || node.file_type().is_char_device() && modem_manager_ignores(root, node.rdev());
        if modem_manager && port.usb.is_some() && !ignored() {
            port.issues.push(PortIssue::ModemManager);
        }
        ports.push(port);
    }
    let rank = |k: PortKind| match k {
        PortKind::Autopilot | PortKind::Bootloader => 0,
        PortKind::TelemetryRadio => 1,
        PortKind::UsbSerial => 2,
        PortKind::BuiltIn => 3,
    };
    ports.sort_by_cached_key(|p| {
        let name = p.path.to_string_lossy().into_owned();
        let digits = name.len() - name.trim_end_matches(|c: char| c.is_ascii_digit()).len();
        let (stem, number) = name.split_at(name.len() - digits);
        (
            rank(p.kind),
            stem.to_string(),
            number.parse::<u32>().unwrap_or(0),
        )
    });
    ports
}

fn permission_issue(root: &Path, gid: u32) -> PortIssue {
    let groups = fs::read_to_string(root.join("etc/group")).unwrap_or_default();
    let line = groups.lines().map(|l| l.split(':').collect::<Vec<_>>());
    let owner = line
        .into_iter()
        .find(|f| f.get(2).and_then(|g| g.parse().ok()) == Some(gid));
    let user = std::env::var("USER").unwrap_or_default();
    let member = owner
        .as_ref()
        .and_then(|f| f.get(3))
        .is_some_and(|m| m.split(',').any(|m| !m.is_empty() && m == user));
    PortIssue::NoPermission {
        group: owner.and_then(|f| f.first().map(|s| s.to_string())),
        needs_login: member,
    }
}

fn modem_manager_running(root: &Path) -> bool {
    fs::read_dir(root.join("proc"))
        .into_iter()
        .flatten()
        .flatten()
        .any(|p| {
            p.file_name()
                .to_string_lossy()
                .starts_with(|c: char| c.is_ascii_digit())
                && fs::read(p.path().join("comm"))
                    .is_ok_and(|c| c.trim_ascii_end() == b"ModemManager")
        })
}

/// Whether udev rules mark the device as not a modem.
fn modem_manager_ignores(root: &Path, rdev: u64) -> bool {
    let (major, minor) = (rustix::fs::major(rdev), rustix::fs::minor(rdev));
    fs::read_to_string(root.join(format!("run/udev/data/c{major}:{minor}"))).is_ok_and(|data| {
        data.lines()
            .any(|l| matches!(l, "E:ID_MM_DEVICE_IGNORE=1" | "E:ID_MM_PORT_IGNORE=1"))
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortEvent {
    Added(PortInfo),
    Removed(PortInfo),
    /// Same device, but its permissions or names changed.
    Changed(PortInfo),
}

/// Watches for ports being plugged in and removed, on its own thread, until dropped.
///
/// Uses inotify on `/dev`, and polls once a second if that is unavailable.
#[derive(Debug)]
pub struct PortWatcher {
    events: mpsc::Receiver<PortEvent>,
    /// Closing this wakes and ends the thread.
    _stop: OwnedFd,
}

impl PortWatcher {
    /// Returns the ports present now and a watcher that reports every later difference.
    pub fn start() -> std::io::Result<(Vec<PortInfo>, Self)> {
        Self::start_in(PathBuf::from("/"))
    }

    fn start_in(root: PathBuf) -> std::io::Result<(Vec<PortInfo>, Self)> {
        let (stopped, stop) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)?;
        // Watch before listing, so nothing slips between.
        let notify = watch_dev(&root).ok();
        let ports = list_in(&root);
        let initial = ports.clone();
        let (sender, events) = mpsc::channel();
        std::thread::Builder::new()
            .name("port-watcher".into())
            .spawn(move || {
                let mut known = initial;
                while wait_for_change(notify.as_ref(), &stopped) {
                    let current = list_in(&root);
                    for event in diff(&known, &current) {
                        if sender.send(event).is_err() {
                            return;
                        }
                    }
                    known = current;
                }
            })?;
        Ok((
            ports,
            Self {
                events,
                _stop: stop,
            },
        ))
    }

    /// Next event, waiting up to `timeout`.
    pub fn next(&self, timeout: Duration) -> Option<PortEvent> {
        self.events.recv_timeout(timeout).ok()
    }

    /// Next event if one is waiting.
    pub fn try_next(&self) -> Option<PortEvent> {
        self.events.try_recv().ok()
    }
}

fn watch_dev(root: &Path) -> rustix::io::Result<OwnedFd> {
    let fd = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
    // ATTRIB: udev adjusts the permissions just after creating the node.
    let flags =
        inotify::WatchFlags::CREATE | inotify::WatchFlags::DELETE | inotify::WatchFlags::ATTRIB;
    inotify::add_watch(&fd, root.join("dev"), flags)?;
    Ok(fd)
}

/// Wait until ports may have changed. False when the watcher was dropped.
fn wait_for_change(notify: Option<&OwnedFd>, stopped: &OwnedFd) -> bool {
    let wait = |timeout: Option<Duration>| -> Option<bool> {
        let timeout = timeout.map(|t| Timespec {
            tv_sec: t.as_secs() as _,
            tv_nsec: t.subsec_nanos() as _,
        });
        let mut fds = vec![PollFd::new(stopped, PollFlags::IN)];
        fds.extend(notify.map(|n| PollFd::new(n, PollFlags::IN)));
        match poll(&mut fds, timeout.as_ref()) {
            Err(rustix::io::Errno::INTR) => Some(false),
            Err(_) => None,
            Ok(_) if !fds[0].revents().is_empty() => None,
            Ok(_) => Some(fds.get(1).is_some_and(|f| !f.revents().is_empty())),
        }
    };
    let Some(notify) = notify else {
        return wait(Some(Duration::from_secs(1))).is_some();
    };
    loop {
        match wait(None) {
            None => return false,
            Some(true) if serial_events(notify) => break,
            Some(_) => {}
        }
    }
    // Several events come in a burst as udev sets up the device; look once it is over.
    for _ in 0..10 {
        match wait(Some(Duration::from_millis(150))) {
            None => return false,
            Some(true) => {
                serial_events(notify);
            }
            Some(false) => break,
        }
    }
    true
}

/// Consume pending events and tell whether any concerned a serial port.
fn serial_events(notify: &OwnedFd) -> bool {
    let mut buf = [std::mem::MaybeUninit::uninit(); 4096];
    let mut reader = inotify::Reader::new(notify, &mut buf);
    let mut relevant = false;
    while let Ok(event) = reader.next() {
        let name = event.file_name().map(|n| n.to_bytes()).unwrap_or_default();
        relevant |= name.starts_with(b"tty") || name == b"serial";
        // The kernel dropped events, so anything may have happened.
        relevant |= event.events().contains(inotify::ReadFlags::QUEUE_OVERFLOW);
    }
    relevant
}

/// A device that vanished and came back under the same path counts as removed and added.
fn diff(old: &[PortInfo], new: &[PortInfo]) -> Vec<PortEvent> {
    let same = |a: &PortInfo, b: &PortInfo| {
        a.path == b.path && a.usb == b.usb && a.usb_serial == b.usb_serial && a.product == b.product
    };
    let removed = old
        .iter()
        .filter(|o| !new.iter().any(|n| same(o, n)))
        .cloned()
        .map(PortEvent::Removed);
    let changed = new
        .iter()
        .filter_map(|n| match old.iter().find(|o| same(o, n)) {
            None => Some(PortEvent::Added(n.clone())),
            Some(o) if o != n => Some(PortEvent::Changed(n.clone())),
            Some(_) => None,
        });
    removed.chain(changed).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::tests::TempDir;
    use std::os::unix::fs::{symlink, PermissionsExt};

    struct Fake(TempDir);
    impl Fake {
        fn new() -> Self {
            let f = Self(TempDir::new());
            for dir in ["dev/serial/by-id", "sys/class/tty", "proc/1", "etc"] {
                fs::create_dir_all(f.path(dir)).unwrap();
            }
            f
        }
        fn path(&self, p: &str) -> PathBuf {
            fs::canonicalize(&self.0 .0).unwrap().join(p)
        }
        fn write(&self, p: &str, text: &str) {
            let p = self.path(p);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        }
        fn usb(&self, tty: &str, position: &str, ids: (&str, &str), names: (&str, &str)) {
            let device = format!("sys/devices/pci0/usb1/{position}");
            for (name, value) in [
                ("idVendor", ids.0),
                ("idProduct", ids.1),
                ("manufacturer", names.0),
                ("product", names.1),
                ("serial", "S1"),
            ] {
                self.write(&format!("{device}/{name}"), &format!("{value}\n"));
            }
            let interface = format!("{device}/{position}:1.0");
            self.write(&format!("{interface}/bInterfaceNumber"), "00\n");
            fs::create_dir_all(self.path(&format!("sys/class/tty/{tty}"))).unwrap();
            symlink(
                self.path(&interface),
                self.path(&format!("sys/class/tty/{tty}/device")),
            )
            .unwrap();
            self.write(&format!("dev/{tty}"), "");
            symlink(
                self.path(&format!("dev/{tty}")),
                self.path(&format!("dev/serial/by-id/usb-{tty}")),
            )
            .unwrap();
        }
    }

    #[test]
    fn lists_and_classifies() {
        let f = Fake::new();
        f.usb(
            "ttyUSB10",
            "1-5",
            ("0403", "6015"),
            ("FTDI", "FT230X Basic UART"),
        );
        f.usb("ttyUSB9", "1-6", ("1a86", "7523"), ("", "USB Serial"));
        f.usb(
            "ttyACM0",
            "1-4.2",
            ("2dae", "1016"),
            ("Hex/ProfiCNC", "CubeOrange"),
        );
        f.write("sys/devices/platform/serial/x", "");
        for (tty, kind) in [("ttyS0", "4"), ("ttyS1", "0")] {
            f.write(&format!("sys/class/tty/{tty}/type"), kind);
            symlink(
                f.path("sys/devices/platform/serial"),
                f.path(&format!("sys/class/tty/{tty}/device")),
            )
            .unwrap();
            f.write(&format!("dev/{tty}"), "");
        }
        f.write("sys/class/tty/tty0/dev", "4:0");
        f.write("proc/1/comm", "ModemManager\n");
        let ports = list_in(&f.path(""));
        let names: Vec<_> = ports
            .iter()
            .map(|p| p.path.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(names, ["ttyACM0", "ttyUSB10", "ttyUSB9", "ttyS0"]);
        let cube = &ports[0];
        assert_eq!(cube.kind, PortKind::Autopilot);
        assert_eq!(cube.usb.unwrap().to_string(), "2dae:1016");
        assert_eq!(
            (cube.usb_path.as_deref(), cube.usb_interface),
            (Some("1-4.2"), Some(0))
        );
        assert_eq!(cube.usb_serial.as_deref(), Some("S1"));
        assert!(cube
            .by_id
            .as_ref()
            .unwrap()
            .ends_with("dev/serial/by-id/usb-ttyACM0"));
        assert_eq!(cube.issues, [PortIssue::ModemManager]);
        assert_eq!(ports[1].kind, PortKind::TelemetryRadio);
        assert_eq!(
            (ports[2].kind, ports[2].manufacturer.as_deref()),
            (PortKind::UsbSerial, None)
        );
        assert!(ports[3].issues.is_empty() && ports[3].kind == PortKind::BuiltIn);
    }

    #[test]
    fn classification() {
        let kind = |id: &str, m, p| classify(id.parse().unwrap(), Some(m), Some(p));
        assert_eq!(
            kind("1209:5741", "ArduPilot", "SPEDIXF405"),
            PortKind::Autopilot
        );
        assert_eq!(
            kind("1209:5741", "ArduPilot", "SPEDIXF405-BL"),
            PortKind::Bootloader
        );
        assert_eq!(
            kind("26ac:0011", "3D Robotics", "PX4 BL FMU v2.x"),
            PortKind::Bootloader
        );
        assert_eq!(kind("0483:5740", "ArduPilot", "fmuv3"), PortKind::Autopilot);
        assert_eq!(
            kind("0483:5740", "STMicroelectronics", "Virtual COM Port"),
            PortKind::UsbSerial
        );
        assert_eq!(
            kind("10c4:ea60", "Silicon Labs", "CP2102 USB to UART"),
            PortKind::TelemetryRadio
        );
    }

    #[test]
    fn permissions() {
        let f = Fake::new();
        f.usb("ttyACM0", "1-1", ("1209", "5741"), ("ArduPilot", "x"));
        let node = f.path("dev/ttyACM0");
        let gid = fs::metadata(&node).unwrap().gid();
        f.write(
            "etc/group",
            &format!("root:x:0:\nserialfolk:x:{gid}:somebody\n"),
        );
        fs::set_permissions(&node, fs::Permissions::from_mode(0o000)).unwrap();
        if rustix::process::geteuid().is_root() {
            return; // Root may open everything.
        }
        let ports = list_in(&f.path(""));
        let [issue] = ports[0].issues.as_slice() else {
            panic!("{ports:?}")
        };
        assert!(
            issue.to_string().contains("usermod -aG serialfolk"),
            "{issue}"
        );
    }

    #[test]
    fn hot_plug() {
        let f = Fake::new();
        f.usb("ttyACM0", "1-1", ("1209", "5741"), ("ArduPilot", "x"));
        let (ports, watcher) = PortWatcher::start_in(f.path("")).unwrap();
        assert_eq!(ports.len(), 1);
        f.usb("ttyACM1", "1-2", ("1209", "5741"), ("ArduPilot", "x-BL"));
        match watcher.next(Duration::from_secs(5)) {
            Some(PortEvent::Added(p)) => assert_eq!(p.kind, PortKind::Bootloader),
            other => panic!("{other:?}"),
        }
        fs::remove_file(f.path("dev/ttyACM0")).unwrap();
        assert!(
            matches!(watcher.next(Duration::from_secs(5)), Some(PortEvent::Removed(p)) if p.path.ends_with("ttyACM0"))
        );
        f.write("dev/unrelated", "");
        assert_eq!(watcher.next(Duration::from_millis(400)), None);
    }

    /// Reads sysfs of the machine the test runs on, which must never fail.
    #[test]
    fn real_system_can_be_listed() {
        for port in list() {
            assert!(port.path.starts_with("/dev"));
        }
    }
}
