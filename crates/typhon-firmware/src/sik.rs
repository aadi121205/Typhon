//! Settings of SiK telemetry radios (3DR, Holybro, RFD900) through their AT commands.
//!
//! While the radio is in command mode it does not carry telemetry. Leave it with [`Session::exit`] or
//! [`Session::reboot_local`]; a dropped session (an error, a panic, an early return) sends `ATO` by itself.
//!
//! Link reports, backups, presets, checks and encryption keys are in [`crate::sik_tools`], firmware updates
//! in [`crate::sik_boot`].

use crate::transport::Transport;
use std::fmt;
use std::io;
use std::time::Duration;

/// The radio wants a second of silence before and after `+++`.
const GUARD: Duration = Duration::from_millis(1100);
const MAX_ANSWER: usize = 16 * 1024;
/// Speeds tried by [`connect`], most common first.
pub const BAUDS: [u32; 8] = [
    57_600, 115_200, 38_400, 19_200, 9_600, 230_400, 460_800, 921_600,
];

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SikError {
    #[error("no radio answered; check the port, and that nothing else is using it")]
    NoRadio,
    #[error("the remote radio does not answer; check that it is powered and linked")]
    NoRemote,
    #[error("the radio did not answer {0}")]
    Timeout(String),
    #[error("the radio refused {0}")]
    Rejected(String),
    #[error("the radio's answer to {0} was not understood")]
    BadAnswer(String),
    #[error("{name} is {actual} after being set to {wanted}; nothing was saved")]
    NotApplied {
        name: String,
        wanted: u32,
        actual: u32,
    },
    /// The remote radio stored new settings, the local one failed, and the remote could not be set back.
    #[error(
        "the local radio could not be changed ({cause}), but the remote radio has stored the new settings and will \
         use them after its next restart; the link will then be lost until both match"
    )]
    OnlyRemoteChanged { cause: Box<SikError> },
    #[error("setting {0} does not exist on this radio or cannot be changed")]
    NoSuchSetting(String),
    #[error("this radio's firmware does not offer encryption")]
    NoEncryption,
    #[error("{0}")]
    Port(#[from] io::Error),
}

type Result<T, E = SikError> = std::result::Result<T, E>;

/// Which end of the link a command is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    /// The radio on this computer.
    Local,
    /// The radio on the vehicle, reached over the air.
    Remote,
}

impl Side {
    fn prefix(self) -> &'static str {
        match self {
            Side::Local => "AT",
            Side::Remote => "RT",
        }
    }
}

/// One S register.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Register {
    pub index: u8,
    /// Name as the radio gives it, such as "NETID".
    pub name: String,
    pub value: u32,
}

/// The settings of one radio, as listed by `ATI5`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings(pub Vec<Register>);

impl Settings {
    pub fn get(&self, name: &str) -> Option<u32> {
        self.find(name).map(|r| r.value)
    }

    fn find(&self, name: &str) -> Option<&Register> {
        self.0.iter().find(|r| r.name.eq_ignore_ascii_case(name))
    }

    /// Understand the lines of an `ATI5` answer, such as `S3:NETID=25` or `[1] S3:NETID=25`.
    pub fn parse<'a>(lines: impl IntoIterator<Item = &'a str>) -> Self {
        let register = |line: &str| {
            let line = strip_node(line).strip_prefix('S')?;
            let (index, rest) = line.split_once(':')?;
            let (name, value) = rest.split_once('=')?;
            // Some versions add a hint in brackets after the name.
            let name = name.split(['(', '[']).next()?.trim();
            Some(Register {
                index: index.trim().parse().ok()?,
                name: (!name.is_empty()).then(|| name.to_string())?,
                value: value.trim().parse().ok()?,
            })
        };
        Self(lines.into_iter().filter_map(register).collect())
    }
}

/// Multipoint firmware starts each line with the node number in brackets.
fn strip_node(line: &str) -> &str {
    let line = line.trim();
    match line.strip_prefix('[').and_then(|r| r.split_once(']')) {
        Some((node, rest)) if node.bytes().all(|b| b.is_ascii_digit()) => rest.trim_start(),
        _ => line,
    }
}

/// What is known about a setting, for building a form. The radio has the last word on allowed values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingInfo {
    pub name: &'static str,
    pub description: &'static str,
    /// Common choices, when a list makes sense.
    pub choices: &'static [u32],
    /// Both ends must have the same value or the link is lost.
    pub must_match: bool,
}

const fn setting(
    name: &'static str,
    description: &'static str,
    choices: &'static [u32],
    must_match: bool,
) -> SettingInfo {
    SettingInfo {
        name,
        description,
        choices,
        must_match,
    }
}

/// Settings of standard SiK firmware. RFD900x firmware has more.
pub const SETTINGS: &[SettingInfo] = &[
    setting(
        "SERIAL_SPEED",
        "Serial port speed in thousands of baud (57 means 57600)",
        &[1, 2, 4, 9, 19, 38, 57, 115, 230, 460, 921],
        false,
    ),
    setting(
        "AIR_SPEED",
        "Over-the-air speed in kbit/s; lower reaches further",
        &[2, 4, 8, 16, 19, 24, 32, 48, 64, 96, 128, 192, 250],
        true,
    ),
    setting(
        "NETID",
        "Network number; radios only hear others with the same one",
        &[],
        true,
    ),
    setting(
        "TXPOWER",
        "Transmit power in dBm; observe local regulations",
        &[],
        false,
    ),
    setting(
        "ECC",
        "Error correction; halves the usable data rate",
        &[0, 1],
        true,
    ),
    setting(
        "MAVLINK",
        "0 raw data, 1 MAVLink framing, 2 low latency",
        &[0, 1, 2],
        false,
    ),
    setting(
        "OPPRESEND",
        "Send lost packets again when there is time",
        &[0, 1],
        false,
    ),
    setting(
        "MIN_FREQ",
        "Lowest frequency in kHz; observe local regulations",
        &[],
        true,
    ),
    setting(
        "MAX_FREQ",
        "Highest frequency in kHz; observe local regulations",
        &[],
        true,
    ),
    setting(
        "NUM_CHANNELS",
        "Number of frequencies to hop between",
        &[],
        true,
    ),
    setting(
        "DUTY_CYCLE",
        "Largest share of time spent transmitting, in percent",
        &[],
        false,
    ),
    setting(
        "LBT_RSSI",
        "Listen before talk threshold; 0 is off",
        &[],
        true,
    ),
    setting("MANCHESTER", "Manchester coding", &[0, 1], true),
    setting(
        "RTSCTS",
        "Hardware flow control on the serial port",
        &[0, 1],
        false,
    ),
    setting(
        "MAX_WINDOW",
        "Largest transmit window in milliseconds",
        &[33, 131],
        true,
    ),
    setting(
        "ENCRYPTION_LEVEL",
        "AES encryption: 0 off, higher uses a longer key; needs the same key on both",
        &[],
        true,
    ),
    setting(
        "NODEID",
        "This radio's number (multipoint firmware); every radio needs its own",
        &[],
        false,
    ),
    setting(
        "NODEDESTINATION",
        "Which node to send to (multipoint firmware); 65535 means all",
        &[],
        false,
    ),
    setting(
        "NODECOUNT",
        "How many radios are in the network (multipoint firmware)",
        &[],
        true,
    ),
    setting(
        "SYNCANY",
        "Synchronise with any node, not only node 0 (multipoint firmware)",
        &[0, 1],
        false,
    ),
    setting(
        "ANT_MODE",
        "How the two antenna sockets are used (RFD900x); see the maker's manual",
        &[],
        false,
    ),
    setting(
        "GPI1_1R/CIN",
        "Pin 1.1 as input, mirrored to the other radio (RFD900x)",
        &[0, 1],
        false,
    ),
    setting(
        "GPO1_1R/COUT",
        "Pin 1.1 as output of the other radio's input (RFD900x)",
        &[0, 1],
        false,
    ),
];

pub fn setting_info(name: &str) -> Option<&'static SettingInfo> {
    SETTINGS.iter().find(|s| s.name.eq_ignore_ascii_case(name))
}

/// Names of settings that differ between the two radios although they must be equal.
pub fn mismatches(local: &Settings, remote: &Settings) -> Vec<&'static str> {
    SETTINGS
        .iter()
        .filter(|s| s.must_match)
        .map(|s| s.name)
        .filter(|name| matches!((local.get(name), remote.get(name)), (Some(a), Some(b)) if a != b))
        .collect()
}

/// Identification of a radio. Unanswered questions are `None`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RadioInfo {
    /// Answer to `ATI`, such as "SiK 2.2 on HM-TRP".
    pub version: String,
    /// Answer to `ATI2`, the board type.
    pub board: Option<String>,
    /// Answer to `ATI3`, the frequency code.
    pub frequency: Option<String>,
    /// Answer to `ATI4`, the bootloader version.
    pub bootloader: Option<String>,
}

/// A radio in command mode.
pub struct Session<T: Transport> {
    /// `None` once the port has been given back.
    port: Option<T>,
    /// Speed at which the radio answered.
    baud: Option<u32>,
    /// Send `ATO` when dropped.
    leave: bool,
    /// The `AT&T=RSSI` report stream may be on.
    pub(crate) streaming: bool,
}

impl<T: Transport> Drop for Session<T> {
    fn drop(&mut self) {
        let Some(port) = self.port.as_mut().filter(|_| self.leave) else {
            return;
        };
        // Nothing useful can be done about errors here; the device is usually gone then.
        if self.streaming {
            let _ = port.write_all(b"\r\nAT&T\r\n");
            port.sleep(Duration::from_millis(100));
        }
        let _ = port.write_all(b"\r\nATO\r\n");
        port.sleep(Duration::from_millis(100));
    }
}

impl<T: Transport> fmt::Debug for Session<T> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Session")
            .field("baud", &self.baud)
            .finish_non_exhaustive()
    }
}

/// Find the speed of the radio among `bauds` and put it in command mode. Takes about three seconds per wrong
/// speed. The port is given back if no radio answers.
pub fn connect<T: Transport>(mut port: T, bauds: &[u32]) -> Result<Session<T>, (SikError, T)> {
    for &baud in bauds {
        match port
            .set_baud(baud)
            .map_err(SikError::from)
            .and_then(|()| enter(&mut port))
        {
            Ok(()) => {
                return Ok(Session::new(port, Some(baud)))
            }
            Err(SikError::NoRadio) => {}
            Err(e) => return Err((e, port)),
        }
    }
    Err((SikError::NoRadio, port))
}

/// Switch to command mode at the present speed.
fn enter<T: Transport>(port: &mut T) -> Result<()> {
    port.sleep(GUARD);
    port.clear_input()?;
    port.write_all(b"+++")?;
    // Telemetry may keep arriving until the radio has switched, so look for the answer inside it.
    let deadline = port.now() + GUARD + Duration::from_millis(500);
    let mut seen = Vec::new();
    let mut buf = [0; 256];
    while port.now() < deadline {
        let left = deadline.saturating_sub(port.now());
        let n = port.read(&mut buf, left)?;
        seen.extend_from_slice(&buf[..n]);
        if seen.windows(4).any(|w| w == b"OK\r\n") {
            port.clear_input()?;
            return Ok(());
        }
        let excess = seen.len().saturating_sub(3);
        seen.drain(..excess);
    }
    // A radio left in command mode earlier does not react to +++, but answers this.
    let mut session = Session::new(port, None);
    session.leave = false;
    session.port().write_all(b"\r\n")?;
    session.port().sleep(Duration::from_millis(50));
    match session.command("AT", Side::Local, true) {
        Ok(_) => Ok(()),
        Err(e @ SikError::Port(_)) => Err(e),
        Err(_) => Err(SikError::NoRadio),
    }
}

// Lets `enter` use a session over a borrowed port.
impl<T: Transport> Transport for &mut T {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        (**self).read(buf, timeout)
    }
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        (**self).write_all(data)
    }
    fn clear_input(&mut self) -> io::Result<()> {
        (**self).clear_input()
    }
    fn set_baud(&mut self, baud: u32) -> io::Result<()> {
        (**self).set_baud(baud)
    }
    fn now(&self) -> Duration {
        (**self).now()
    }
    fn sleep(&mut self, time: Duration) {
        (**self).sleep(time)
    }
}

impl<T: Transport> Session<T> {
    /// Put the radio in command mode without changing the port speed.
    pub fn enter(mut port: T) -> Result<Self, (SikError, T)> {
        match enter(&mut port) {
            Ok(()) => Ok(Self::new(port, None)),
            Err(e) => Err((e, port)),
        }
    }

    fn new(port: T, baud: Option<u32>) -> Self {
        Self {
            port: Some(port),
            baud,
            leave: true,
            streaming: false,
        }
    }

    pub(crate) fn port(&mut self) -> &mut T {
        // Only `release` empties it, and that consumes the session.
        self.port.as_mut().expect("port of a live session")
    }

    /// Give the port back without sending anything more.
    pub(crate) fn release(mut self) -> T {
        self.leave = false;
        self.port.take().expect("port of a live session")
    }

    /// Speed found by [`connect`].
    pub fn baud(&self) -> Option<u32> {
        self.baud
    }

    /// Send a command and collect its answer without the echo. With `acknowledged` the answer must end in
    /// `OK`; otherwise it ends when the radio falls silent.
    pub(crate) fn command(
        &mut self,
        command: &str,
        side: Side,
        acknowledged: bool,
    ) -> Result<Vec<String>> {
        // Never let an encryption key reach an error message.
        let shown = match command.split_once("&E=") {
            Some((head, _)) => format!("{head}&E=<key>"),
            None => command.to_string(),
        };
        // Answers from the far end come over the air, in pieces.
        let (total, idle) = match side {
            Side::Local => (Duration::from_millis(1000), Duration::from_millis(200)),
            Side::Remote => (Duration::from_millis(3000), Duration::from_millis(800)),
        };
        self.port().clear_input()?;
        self.port().write_all(format!("{command}\r\n").as_bytes())?;
        let mut deadline = self.port().now() + total;
        let mut raw = Vec::new();
        let mut buf = [0; 512];
        let mut lines = Vec::new();
        loop {
            let left = deadline.saturating_sub(self.port().now());
            if left.is_zero() {
                break;
            }
            let n = self.port().read(&mut buf, left)?;
            if n == 0 {
                continue;
            }
            raw.extend_from_slice(&buf[..n]);
            if raw.len() > MAX_ANSWER {
                return Err(SikError::BadAnswer(shown));
            }
            let complete = raw.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
            let text = String::from_utf8_lossy(&raw[..complete]);
            lines = text
                .lines()
                .map(|l| strip_node(l).to_string())
                .filter(|l| !l.is_empty() && !l.eq_ignore_ascii_case(command))
                .collect();
            match lines.last().map(String::as_str) {
                Some("ERROR") => return Err(SikError::Rejected(shown)),
                Some("OK") if acknowledged => return Ok(lines),
                Some(_) => deadline = self.port().now() + idle,
                None => {}
            }
        }
        if lines.is_empty() || acknowledged {
            return Err(match side {
                Side::Remote if lines.is_empty() => SikError::NoRemote,
                _ => SikError::Timeout(shown),
            });
        }
        Ok(lines)
    }

    pub(crate) fn query(&mut self, side: Side, what: &str) -> Result<Vec<String>> {
        self.command(&format!("{}{what}", side.prefix()), side, false)
    }

    pub fn info(&mut self, side: Side) -> Result<RadioInfo> {
        let version = self.query(side, "I")?.swap_remove(0);
        let mut optional = |what| match self.query(side, what) {
            Ok(mut lines) => Ok(Some(lines.swap_remove(0))),
            Err(e @ SikError::Port(_)) => Err(e),
            Err(_) => Ok(None),
        };
        Ok(RadioInfo {
            version,
            board: optional("I2")?,
            frequency: optional("I3")?,
            bootloader: optional("I4")?,
        })
    }

    /// Read all settings (`ATI5` or `RTI5`).
    pub fn settings(&mut self, side: Side) -> Result<Settings> {
        let lines = self.query(side, "I5")?;
        let settings = Settings::parse(lines.iter().map(String::as_str));
        if settings.0.is_empty() {
            return Err(SikError::BadAnswer(format!("{}I5", side.prefix())));
        }
        Ok(settings)
    }

    /// Set one register. It is used after [`save`](Self::save) and a reboot.
    pub fn set_register(&mut self, side: Side, index: u8, value: u32) -> Result<()> {
        // S0 is the layout version of the EEPROM.
        if index == 0 {
            return Err(SikError::NoSuchSetting("S0".into()));
        }
        self.command(&format!("{}S{index}={value}", side.prefix()), side, true)
            .map(drop)
    }

    /// Write the settings to permanent memory.
    pub fn save(&mut self, side: Side) -> Result<()> {
        self.command(&format!("{}&W", side.prefix()), side, true)
            .map(drop)
    }

    /// Change settings by name, read them back, and save them if all took effect. Returns how many changed.
    ///
    /// If anything goes wrong before saving, a reboot restores the old settings.
    pub fn apply(&mut self, side: Side, changes: &[(&str, u32)]) -> Result<usize> {
        let before = self.settings(side)?;
        let mut wanted = Vec::new();
        for &(name, value) in changes {
            let register = before
                .find(name)
                .filter(|r| r.index != 0)
                .ok_or_else(|| SikError::NoSuchSetting(name.to_string()))?;
            if register.value != value {
                wanted.push((register.clone(), value));
            }
        }
        if wanted.is_empty() {
            return Ok(0);
        }
        for (register, value) in &wanted {
            self.set_register(side, register.index, *value)?;
        }
        let after = self.settings(side)?;
        for (Register { name, .. }, value) in &wanted {
            let actual = after
                .get(name)
                .ok_or_else(|| SikError::BadAnswer(format!("{}I5", side.prefix())))?;
            if actual != *value {
                return Err(SikError::NotApplied {
                    name: name.clone(),
                    wanted: *value,
                    actual,
                });
            }
        }
        self.save(side)?;
        Ok(wanted.len())
    }

    /// Restart the remote radio so that saved settings take effect. If they no longer match the local radio,
    /// the link is gone until the local one is changed too.
    pub fn reboot_remote(&mut self) -> Result<()> {
        // There is no answer, only silence.
        self.port().write_all(b"RTZ\r\n")?;
        self.port().sleep(Duration::from_millis(1000));
        self.port().clear_input()?;
        Ok(())
    }

    /// Restart the local radio, which leaves command mode, and give the port back.
    pub fn reboot_local(mut self) -> Result<T> {
        self.port().write_all(b"ATZ\r\n")?;
        self.port().sleep(Duration::from_millis(1000));
        self.port().clear_input()?;
        Ok(self.release())
    }

    /// Leave command mode without restarting, and give the port back.
    pub fn exit(mut self) -> Result<T> {
        self.port().write_all(b"ATO\r\n")?;
        self.port().sleep(Duration::from_millis(100));
        self.port().clear_input()?;
        Ok(self.release())
    }

    /// Change the same settings on both radios and restart them, the remote one first.
    ///
    /// Both run on their old settings until everything is stored, so the link holds while it is needed. If the
    /// local radio fails, the remote one is set back.
    pub fn apply_to_both(mut self, changes: &[(&str, u32)]) -> Result<T, (SikError, Self)> {
        match self
            .store_on_both(changes, changes)
            .and_then(|()| self.reboot_remote())
        {
            Ok(()) => {}
            Err(e) => return Err((e, self)),
        }
        match self.port().write_all(b"ATZ\r\n") {
            Ok(()) => {
                self.port().sleep(Duration::from_millis(1000));
                Ok(self.release())
            }
            Err(e) => Err((e.into(), self)),
        }
    }

    /// Change the settings of either or both radios, save, and restart the ones that changed. The radio on the
    /// vehicle is changed first. Command mode is left in every case.
    pub fn commit(mut self, local: &[(&str, u32)], remote: &[(&str, u32)]) -> Result<T> {
        match (local.is_empty(), remote.is_empty()) {
            (true, true) => self.exit(),
            (false, true) => {
                self.apply(Side::Local, local)?;
                self.reboot_local()
            }
            (true, false) => {
                self.apply(Side::Remote, remote)?;
                self.reboot_remote()?;
                self.exit()
            }
            (false, false) => {
                self.store_on_both(local, remote)?;
                self.reboot_remote()?;
                self.reboot_local()
            }
        }
    }

    fn store_on_both(&mut self, local: &[(&str, u32)], remote: &[(&str, u32)]) -> Result<()> {
        // Notice unusable names before anything has been changed.
        let have_local = self.settings(Side::Local)?;
        let have_remote = self.settings(Side::Remote)?;
        if let Some((name, _)) = local.iter().find(|c| have_local.get(c.0).is_none()) {
            return Err(SikError::NoSuchSetting(name.to_string()));
        }
        let mut old = Vec::new();
        for &(name, _) in remote {
            match have_remote.get(name) {
                Some(value) => old.push((name, value)),
                None => return Err(SikError::NoSuchSetting(name.to_string())),
            }
        }
        self.apply(Side::Remote, remote)?;
        let Err(cause) = self.apply(Side::Local, local) else {
            return Ok(());
        };
        match self.apply(Side::Remote, &old) {
            Ok(_) => Err(cause),
            Err(_) => Err(SikError::OnlyRemoteChanged {
                cause: Box::new(cause),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::SimRadio;

    fn session(radio: &SimRadio) -> Session<SimRadio> {
        connect(radio.clone(), &BAUDS).unwrap()
    }

    #[test]
    fn reads_both_ends() {
        for multipoint in [false, true] {
            let radio = SimRadio::new();
            radio.state().multipoint = multipoint;
            let mut s = session(&radio);
            for side in [Side::Local, Side::Remote] {
                assert_eq!(s.info(side).unwrap().version, "SiK 2.2 on HM-TRP");
                let settings = s.settings(side).unwrap();
                assert_eq!(settings.0.len(), 16);
                assert_eq!(
                    settings.0[3],
                    Register {
                        index: 3,
                        name: "NETID".into(),
                        value: 25
                    }
                );
            }
            s.exit().unwrap();
            assert!(!radio.state().in_command_mode());
        }
    }

    #[test]
    fn finds_the_speed() {
        let radio = SimRadio::new();
        radio.state().baud = 38_400;
        assert_eq!(session(&radio).baud(), Some(38_400));
        // Still in command mode, as after a crash.
        assert_eq!(session(&radio).baud(), Some(38_400));
        radio.state().baud = 1200;
        assert!(matches!(
            connect(radio.clone(), &BAUDS),
            Err((SikError::NoRadio, _))
        ));
    }

    #[test]
    fn applies_saves_and_reboots_both() {
        let radio = SimRadio::new();
        session(&radio)
            .apply_to_both(&[("NETID", 77), ("AIR_SPEED", 128), ("ECC", 0)])
            .unwrap();
        let r = radio.state();
        let remote = r.remote.as_ref().unwrap();
        for side in [&r.local, remote] {
            assert_eq!(
                (side.registers[3].1, side.registers[2].1, side.reboots),
                (77, 128, 1)
            );
        }
        let position = |c: &str| r.commands.iter().position(|x| x == c).unwrap();
        assert!(position("RT&W") < position("ATS3=77") && position("AT&W") < position("RTZ"));
        assert!(position("RTZ") < position("ATZ"));
        assert!(
            !r.commands.iter().any(|c| c.contains("S5=")),
            "unchanged settings are not written"
        );
    }

    #[test]
    fn failures_save_nothing() {
        let radio = SimRadio::new();
        let mut s = session(&radio);
        assert!(matches!(
            s.apply(Side::Local, &[("TXPOWER", 99)]),
            Err(SikError::Rejected(_))
        ));
        assert!(matches!(
            s.apply(Side::Local, &[("FORMAT", 1)]),
            Err(SikError::NoSuchSetting(_))
        ));
        assert!(matches!(
            s.apply(Side::Local, &[("BOGUS", 1)]),
            Err(SikError::NoSuchSetting(_))
        ));
        assert!(matches!(
            s.set_register(Side::Local, 0, 1),
            Err(SikError::NoSuchSetting(_))
        ));
        radio.state().stuck_register = Some((Side::Local, 3));
        let e = s.apply(Side::Local, &[("NETID", 5)]).unwrap_err();
        assert!(
            matches!(
                e,
                SikError::NotApplied {
                    wanted: 5,
                    actual: 25,
                    ..
                }
            ),
            "{e}"
        );
        assert!(!radio.state().commands.iter().any(|c| c == "AT&W"));

        // The local radio fails after the remote one has stored the change, which must be undone.
        let (e, mut s) = s.apply_to_both(&[("NETID", 5)]).unwrap_err();
        assert!(matches!(e, SikError::NotApplied { .. }));
        assert_eq!(radio.state().remote.as_ref().unwrap().saved[3].1, 25);
        assert!(radio.state().commands.iter().any(|c| c == "RTS3=5"));

        radio.state().remote = None;
        assert!(matches!(s.settings(Side::Remote), Err(SikError::NoRemote)));
        let (e, _) = s.apply_to_both(&[("NETID", 5)]).unwrap_err();
        assert!(matches!(e, SikError::NoRemote));
        assert_eq!(
            radio.state().local.saved[3].1,
            25,
            "local radio untouched when the remote is missing"
        );
    }

    #[test]
    fn parses_odd_listings() {
        let s = Settings::parse([
            "[12] S16:ANT_MODE=0",
            "S1: SERIAL_SPEED(k) = 57",
            "Sx:A=1",
            "S400:B=1",
            "S2:=4",
            "R0:C=1",
            "",
        ]);
        assert_eq!(
            s.0.iter()
                .map(|r| (r.index, r.name.as_str()))
                .collect::<Vec<_>>(),
            [(16, "ANT_MODE"), (1, "SERIAL_SPEED")]
        );
        let mut other = s.clone();
        assert!(mismatches(&s, &other).is_empty());
        other.0.push(Register {
            index: 3,
            name: "NETID".into(),
            value: 1,
        });
        assert!(
            mismatches(&s, &other).is_empty(),
            "unknown is not a mismatch"
        );
        assert_eq!(
            mismatches(
                &Settings(vec![Register {
                    index: 3,
                    name: "NETID".into(),
                    value: 2
                }]),
                &other
            ),
            ["NETID"]
        );
    }
}
