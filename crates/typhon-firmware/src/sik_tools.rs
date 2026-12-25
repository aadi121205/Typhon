//! What goes beyond single settings of SiK radios: link reports, board facts, checks, presets, pairing,
//! backups, factory defaults and AES keys.

use crate::sik::{mismatches, RadioInfo, Session, Settings, Side, SikError, SETTINGS};
use crate::transport::Transport;
use crate::CancelToken;
use serde_json::{json, Map, Value};
use std::io::Read;
use std::time::Duration;

type Result<T, E = SikError> = std::result::Result<T, E>;

// ---------------------------------------------------------------------------------------------------------------
// Link report

/// RSSI and noise are in the radio's own units: signal in dBm is about `value / 1.9 - 127`.
pub const UNITS_PER_DB: f32 = 1.9;

/// One line of `ATI7`, `RTI7` or the `AT&T=RSSI` stream, seen from the radio that answered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinkReport {
    pub rssi: u32,
    /// What the other radio receives from this one.
    pub remote_rssi: u32,
    pub noise: u32,
    pub remote_noise: u32,
    /// Packets received since the previous report.
    pub packets: u32,
    pub tx_errors: u32,
    pub rx_errors: u32,
    /// Times the serial buffers overflowed: data was lost between radio and computer or autopilot.
    pub serial_tx_overflow: u32,
    pub serial_rx_overflow: u32,
    /// Errors and packets repaired by ECC.
    pub corrected_errors: u32,
    pub corrected_packets: u32,
    /// Degrees Celsius.
    pub temperature: Option<i32>,
}

/// How good the link is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    NoLink,
    Weak,
    Fair,
    Good,
}

impl LinkReport {
    pub fn parse(line: &str) -> Option<Self> {
        let pair = |text: &str| -> Option<(u32, u32)> {
            let (a, b) = text.split_once('/')?;
            Some((a.parse().ok()?, b.parse().ok()?))
        };
        let after = |key: &str| line.split_once(key)?.1.split_whitespace().next();
        let (rssi, remote_rssi) = pair(after("L/R RSSI:")?)?;
        let (noise, remote_noise) = pair(after("L/R noise:")?)?;
        let number = |key| after(key).and_then(|v| v.parse().ok()).unwrap_or(0);
        let (corrected_errors, corrected_packets) =
            after(" ecc=").and_then(pair).unwrap_or_default();
        Some(Self {
            rssi,
            remote_rssi,
            noise,
            remote_noise,
            packets: number("pkts:"),
            tx_errors: number(" txe="),
            rx_errors: number(" rxe="),
            serial_tx_overflow: number(" stx="),
            serial_rx_overflow: number(" srx="),
            corrected_errors,
            corrected_packets,
            temperature: after(" temp=").and_then(|v| v.parse().ok()),
        })
    }

    /// Fade margin in dB: how far the signal is above the noise, here and at the other end.
    pub fn margins_db(&self) -> (f32, f32) {
        (
            margin_db(self.rssi, self.noise),
            margin_db(self.remote_rssi, self.remote_noise),
        )
    }

    pub fn verdict(&self) -> Verdict {
        verdict(self.rssi, self.noise, self.remote_rssi, self.remote_noise)
    }
}

pub fn margin_db(rssi: u32, noise: u32) -> f32 {
    (rssi as f32 - noise as f32) / UNITS_PER_DB
}

/// Judged by the weaker direction.
pub fn verdict(rssi: u32, noise: u32, remote_rssi: u32, remote_noise: u32) -> Verdict {
    if rssi == 0 || remote_rssi == 0 {
        return Verdict::NoLink;
    }
    let worst = margin_db(rssi, noise).min(margin_db(remote_rssi, remote_noise));
    match worst {
        w if w >= 20.0 => Verdict::Good,
        w if w >= 10.0 => Verdict::Fair,
        _ => Verdict::Weak,
    }
}

impl Verdict {
    pub fn words(self) -> &'static str {
        match self {
            Verdict::NoLink => {
                "No link: nothing is heard from the other radio. Check its power and that the shared settings match."
            }
            Verdict::Weak => {
                "Weak: little room before the link drops. Check antennas, distance and obstacles before flying far."
            }
            Verdict::Fair => {
                "Usable: some margin. Range is limited; better antenna placement will help."
            }
            Verdict::Good => "Good: plenty of margin at this distance.",
        }
    }
}

impl<T: Transport> Session<T> {
    /// One report (`ATI7` or `RTI7`).
    pub fn link_report(&mut self, side: Side) -> Result<LinkReport> {
        let lines = self.query(side, "I7")?;
        lines
            .iter()
            .find_map(|l| LinkReport::parse(l))
            .ok_or_else(|| SikError::BadAnswer(format!("{}I7", side_prefix(side))))
    }

    /// Switch on the `AT&T=RSSI` report stream, hand every report to `on` until `duration` has passed or
    /// `cancel` is set, and switch the stream off again in every case. Returns the number of reports.
    pub fn watch_link(
        &mut self,
        duration: Duration,
        cancel: &CancelToken,
        on: &mut dyn FnMut(&LinkReport),
    ) -> Result<usize> {
        // `AT&T=RSSI` toggles, so start from off. Neither command is answered.
        self.port().write_all(b"AT&T\r\n")?;
        self.port().sleep(Duration::from_millis(100));
        self.port().clear_input()?;
        self.streaming = true;
        self.port().write_all(b"AT&T=RSSI\r\n")?;
        let result = self.read_reports(duration, cancel, on);
        // Also after an error: leave the radio quiet.
        let stopped = self.stop_reports();
        let count = result?;
        stopped?;
        Ok(count)
    }

    fn read_reports(
        &mut self,
        duration: Duration,
        cancel: &CancelToken,
        on: &mut dyn FnMut(&LinkReport),
    ) -> Result<usize> {
        let end = self.port().now() + duration;
        let mut pending = Vec::new();
        let mut buf = [0; 512];
        let mut count = 0;
        let mut heard = self.port().now();
        while !cancel.is_cancelled() {
            let now = self.port().now();
            if now >= end {
                break;
            }
            if count == 0 && now.saturating_sub(heard) > Duration::from_secs(4) {
                return Err(SikError::Timeout("AT&T=RSSI".into()));
            }
            let wait = (end - now).min(Duration::from_millis(200));
            let n = self.port().read(&mut buf, wait)?;
            pending.extend_from_slice(&buf[..n]);
            while let Some(at) = pending.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = pending.drain(..=at).collect();
                if let Some(report) = LinkReport::parse(&String::from_utf8_lossy(&line)) {
                    count += 1;
                    heard = self.port().now();
                    on(&report);
                }
            }
            if pending.len() > 4096 {
                return Err(SikError::BadAnswer("AT&T=RSSI".into()));
            }
        }
        Ok(count)
    }

    fn stop_reports(&mut self) -> Result<()> {
        for _ in 0..3 {
            self.port().write_all(b"\r\nAT&T\r\n")?;
            self.port().sleep(Duration::from_millis(200));
            self.port().clear_input()?;
            if self.command("AT", Side::Local, true).is_ok() {
                self.streaming = false;
                return Ok(());
            }
        }
        Err(SikError::Timeout("AT&T".into()))
    }

    /// Restore factory settings (`AT&F`), save and restart; the radio on the vehicle first when `remote`.
    pub fn factory_defaults(mut self, remote: bool) -> Result<T> {
        if remote {
            // Both must be there before either is changed.
            self.settings(Side::Remote)?;
            self.command("RT&F", Side::Remote, true)?;
            self.command("RT&W", Side::Remote, true)?;
        }
        self.command("AT&F", Side::Local, true)?;
        self.save(Side::Local)?;
        if remote {
            self.reboot_remote()?;
        }
        self.reboot_local()
    }

    /// The key in use for the present encryption level, or `None` if the firmware has no encryption.
    fn key(&mut self, side: Side) -> Result<Option<Key>> {
        match self.query(side, "&E?") {
            Ok(lines) => Ok(lines.iter().find_map(|l| Key::from_hex(l))),
            Err(SikError::Rejected(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Set the encryption level and, when given, the key, and check that both took.
    fn put_key(&mut self, side: Side, level: u32, index: u8, key: Option<&Key>) -> Result<()> {
        let refused = |name: &str, actual| SikError::NotApplied {
            name: name.into(),
            wanted: level,
            actual,
        };
        self.set_register(side, index, level)?;
        let actual = self.settings(side)?.get("ENCRYPTION_LEVEL").unwrap_or(0);
        if actual != level {
            return Err(refused("ENCRYPTION_LEVEL", actual));
        }
        if let Some(key) = key {
            let prefix = side_prefix(side);
            self.command(&format!("{prefix}&E={}", key.0), side, true)?;
            if self.key(side)?.as_ref() != Some(key) {
                return Err(refused("the encryption key", 0));
            }
        }
        Ok(())
    }

    /// Turn AES encryption on (`level` above 0) with a fresh random key, or off, on both radios, or on this
    /// one alone when `remote` is false. The key is made here and set on both; it is never shown.
    ///
    /// Nothing takes effect before both have stored it and restarted.
    pub fn set_encryption(mut self, level: u32, remote: bool) -> Result<T> {
        let sides: &[Side] = if remote {
            &[Side::Remote, Side::Local]
        } else {
            &[Side::Local]
        };
        let mut before = Vec::new();
        for &side in sides {
            let settings = self.settings(side)?;
            let register = settings
                .0
                .iter()
                .find(|r| r.name.eq_ignore_ascii_case("ENCRYPTION_LEVEL"))
                .ok_or(SikError::NoEncryption)?;
            before.push((side, register.index, register.value, self.key(side)?));
        }
        let mut stored = Vec::new();
        let result = (|| {
            for (side, index, ..) in &before {
                self.put_key(*side, level, *index, None)?;
            }
            if level > 0 {
                // The radio knows how long the key for this level is.
                let length = self.key(sides[0])?.ok_or(SikError::NoEncryption)?.0.len() / 2;
                let key = Some(Key::random(length)?);
                for (side, index, ..) in &before {
                    self.put_key(*side, level, *index, key.as_ref())?;
                }
            }
            for (side, ..) in &before {
                self.save(*side)?;
                stored.push(*side);
            }
            Ok(())
        })();
        if let Err(cause) = result {
            // Put back what was stored; the restarts undo everything that was not.
            let mut failed = false;
            for (side, index, old, old_key) in before.iter().filter(|b| stored.contains(&b.0)) {
                failed |= self
                    .put_key(*side, *old, *index, old_key.as_ref().filter(|_| *old > 0))
                    .and_then(|()| self.save(*side))
                    .is_err();
            }
            if remote {
                let _ = self.reboot_remote();
            }
            let _ = self.reboot_local();
            return Err(if failed {
                SikError::OnlyRemoteChanged {
                    cause: Box::new(cause),
                }
            } else {
                cause
            });
        }
        if remote {
            self.reboot_remote()?;
        }
        self.reboot_local()
    }
}

fn side_prefix(side: Side) -> &'static str {
    match side {
        Side::Local => "AT",
        Side::Remote => "RT",
    }
}

/// An AES key as hex digits. Its `Debug` form does not show it.
#[derive(Clone, PartialEq, Eq)]
struct Key(String);

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Key(hidden)")
    }
}

impl Key {
    fn from_hex(line: &str) -> Option<Self> {
        let line = line.trim();
        (matches!(line.len(), 32 | 48 | 64) && line.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| Self(line.to_ascii_uppercase()))
    }

    /// From the operating system's random source.
    fn random(bytes: usize) -> Result<Self> {
        Ok(Self(
            random_bytes(bytes)?
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect(),
        ))
    }
}

fn random_bytes(n: usize) -> std::io::Result<Vec<u8>> {
    let mut out = vec![0; n];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut out)?;
    Ok(out)
}

// ---------------------------------------------------------------------------------------------------------------
// Board facts

/// What is known about the hardware from `ATI2` and `ATI3`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Board {
    pub id: u8,
    /// Name as used in SiK firmware file names.
    pub name: &'static str,
    /// Highest transmit power the hardware accepts, in dBm, where the firmware has a real limit.
    pub max_power: Option<u32>,
}

const fn board(id: u8, name: &'static str, max_power: Option<u32>) -> Board {
    Board {
        id,
        name,
        max_power,
    }
}

/// Boards of the open SiK firmware, from its `board_*.h` files.
pub const BOARDS: &[Board] = &[
    board(0x43, "rfd900a", Some(30)),
    board(0x4d, "rf50", Some(20)),
    board(0x4e, "hm_trp", Some(20)),
    board(0x50, "hb1060", None),
    board(0x51, "3dr1060", None),
    board(0x81, "rfd900u", Some(20)),
    board(0x82, "rfd900p", Some(30)),
    board(0x91, "mro900", Some(30)),
];

/// A frequency variant and the range its hardware can be set to, in kHz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Band {
    pub code: u8,
    pub name: &'static str,
    pub min_khz: u32,
    pub max_khz: u32,
}

const fn band(code: u8, name: &'static str, min_khz: u32, max_khz: u32) -> Band {
    Band {
        code,
        name,
        min_khz,
        max_khz,
    }
}

pub const BANDS: &[Band] = &[
    band(0x43, "433 MHz", 414_000, 460_000),
    band(0x47, "470 MHz", 450_000, 490_000),
    band(0x86, "868 MHz", 849_000, 889_000),
    band(0x91, "915 MHz", 868_000, 935_000),
];

/// RFD900x and newer run a different firmware and bootloader.
pub fn is_rfd900x(info: &RadioInfo) -> bool {
    let v = info.version.to_ascii_uppercase();
    ["900X", "900UX", "RFD SIK", "RFDESIGN"]
        .iter()
        .any(|m| v.contains(m))
}

fn code(text: &Option<String>) -> Option<u8> {
    text.as_deref()?.trim().parse().ok()
}

pub fn board_of(info: &RadioInfo) -> Option<&'static Board> {
    if is_rfd900x(info) {
        return None;
    }
    let id = code(&info.board)?;
    BOARDS.iter().find(|b| b.id == id)
}

pub fn band_of(info: &RadioInfo) -> Option<&'static Band> {
    let c = code(&info.frequency)?;
    BANDS.iter().find(|b| b.code == c)
}

/// One line such as "hm_trp board, 915 MHz, bootloader 1".
pub fn describe(info: &RadioInfo) -> String {
    let mut parts = Vec::new();
    match (board_of(info), &info.board) {
        (Some(b), _) => parts.push(format!("{} board", b.name)),
        (None, Some(id)) => parts.push(format!("board {id}")),
        _ => {}
    }
    match (band_of(info), &info.frequency) {
        (Some(b), _) => parts.push(b.name.to_string()),
        (None, Some(f)) => parts.push(format!("frequency code {f}")),
        _ => {}
    }
    if let Some(b) = &info.bootloader {
        parts.push(format!("bootloader {b}"));
    }
    parts.join(", ")
}

// ---------------------------------------------------------------------------------------------------------------
// Checks

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Note,
    Warning,
    Problem,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub level: Level,
    pub text: String,
}

/// Said with every check.
pub const LEGAL_NOTE: &str = "Which frequencies, transmit power and duty cycle are allowed depends on the country \
                              you operate in. Typhon cannot check that; look up your local rules.";

/// Below this, in bytes per second, a full MAVLink telemetry stream no longer fits.
const WANTED_RATE: u32 = 2000;

/// Roughly the data rate left for telemetry in one direction, in bytes per second.
pub fn usable_rate(s: &Settings) -> Option<u32> {
    let air = s.get("AIR_SPEED")?;
    let mut rate = air.saturating_mul(1000) / 8;
    if s.get("ECC") == Some(1) {
        rate /= 2;
    }
    rate = rate.saturating_mul(s.get("DUTY_CYCLE").unwrap_or(100).min(100)) / 100;
    // Both directions share the air, and packets have overhead.
    Some(rate / 2 * 4 / 5)
}

/// Things that look wrong or risky, worst first. `remote` is `None` when the other radio did not answer.
pub fn check(local: &Settings, remote: Option<&Settings>, info: &RadioInfo) -> Vec<Issue> {
    let mut out = Vec::new();
    let mut add = |level, text: String| out.push(Issue { level, text });
    match remote {
        None => add(
            Level::Warning,
            "The other radio does not answer, so only this one could be checked.".into(),
        ),
        Some(remote) => {
            for name in mismatches(local, remote) {
                add(
                    Level::Problem,
                    format!(
                        "{name} differs ({} here, {} on the other radio) but must be the same, or there is no link.",
                        local.get(name).unwrap_or(0),
                        remote.get(name).unwrap_or(0)
                    ),
                );
            }
            if let (Some(a), Some(b)) = (local.get("NODEID"), remote.get("NODEID")) {
                if a == b {
                    add(
                        Level::Problem,
                        format!("Both radios have NODEID {a}; each needs its own."),
                    );
                }
            }
        }
    }
    let sides = [("This radio", Some(local)), ("The other radio", remote)];
    for (who, s) in sides.into_iter().filter_map(|(w, s)| Some((w, s?))) {
        if s.get("MAVLINK") == Some(0) {
            add(
                Level::Warning,
                format!("{who}: MAVLINK framing is off. Telemetry arrives in broken pieces more often and no signal strength reaches the ground station; set MAVLINK to 1."),
            );
        }
        if s.get("RTSCTS") == Some(1) {
            add(
                Level::Note,
                format!("{who}: RTSCTS is on. It needs the flow control wires to be connected."),
            );
        }
        let (min, max) = (s.get("MIN_FREQ"), s.get("MAX_FREQ"));
        if let (Some(min), Some(max)) = (min, max) {
            if min >= max && max != 0 {
                add(
                    Level::Problem,
                    format!("{who}: MIN_FREQ is not below MAX_FREQ."),
                );
            }
        }
        if let Some(b) = band_of(info) {
            let outside = |v: Option<u32>| v.is_some_and(|v| v != 0 && !(b.min_khz..=b.max_khz).contains(&v));
            if outside(min) || outside(max) {
                add(
                    Level::Warning,
                    format!(
                        "{who}: the frequency limits are outside what the {} hardware covers ({} to {} kHz).",
                        b.name, b.min_khz, b.max_khz
                    ),
                );
            }
        }
        if let (Some(power), Some(most)) =
            (s.get("TXPOWER"), board_of(info).and_then(|b| b.max_power))
        {
            if power > most {
                add(
                    Level::Warning,
                    format!("{who}: TXPOWER {power} is more than this board supports ({most} dBm)."),
                );
            }
        }
    }
    if let Some(rate) = usable_rate(local) {
        if rate < WANTED_RATE {
            let ecc = if local.get("ECC") == Some(1) {
                " with ECC, which halves it,"
            } else {
                ""
            };
            add(
                Level::Warning,
                format!(
                    "AIR_SPEED {}{ecc} leaves roughly {rate} bytes a second each way: not enough for full telemetry. Lower the stream rates on the autopilot (SRx_ parameters) or raise AIR_SPEED.",
                    local.get("AIR_SPEED").unwrap_or(0)
                ),
            );
        }
    }
    if local.get("ECC") == Some(1) && local.get("AIR_SPEED").is_some_and(|a| a >= 128) {
        add(
            Level::Note,
            "ECC is on at a high air speed. For more range, a lower AIR_SPEED usually does more than ECC.".into(),
        );
    }
    out.sort_by_key(|i| std::cmp::Reverse(i.level));
    out.push(Issue {
        level: Level::Note,
        text: LEGAL_NOTE.into(),
    });
    out
}

/// `settings` as they would be after `changes`.
pub fn with_changes(settings: &Settings, changes: &[(String, u32)]) -> Settings {
    let mut s = settings.clone();
    for r in &mut s.0 {
        if let Some((_, v)) = changes.iter().find(|c| c.0.eq_ignore_ascii_case(&r.name)) {
            r.value = *v;
        }
    }
    s
}

// ---------------------------------------------------------------------------------------------------------------
// Presets and pairing

#[derive(Clone, Copy, Debug)]
pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    /// Values for the open SiK firmware (3DR, Holybro, older RFD900).
    sik: &'static [(&'static str, u32)],
    /// Values for RFD900x firmware, which knows other air speeds.
    rfd900x: &'static [(&'static str, u32)],
}

pub const PRESETS: &[Preset] = &[
    Preset {
        id: "long-range",
        name: "Long range",
        about: "Slower over the air with error correction. Reaches further and copes with interference, but \
                carries much less: lower the telemetry stream rates on the autopilot.",
        sik: &[("AIR_SPEED", 24), ("ECC", 1), ("MAVLINK", 1), ("MAX_WINDOW", 131)],
        rfd900x: &[("AIR_SPEED", 64), ("ECC", 1), ("MAVLINK", 1), ("MAX_WINDOW", 131)],
    },
    Preset {
        id: "balanced",
        name: "Balanced (default)",
        about: "The usual ArduPilot settings: 64 kbit/s with MAVLink framing. Right for most flying.",
        sik: &[("AIR_SPEED", 64), ("ECC", 0), ("MAVLINK", 1), ("MAX_WINDOW", 131)],
        rfd900x: &[("AIR_SPEED", 64), ("ECC", 0), ("MAVLINK", 1), ("MAX_WINDOW", 131)],
    },
    Preset {
        id: "fast",
        name: "Fast (parameters and logs)",
        about: "Twice the data rate or more, for loading parameters and missions on the bench. Range is clearly \
                shorter.",
        sik: &[("AIR_SPEED", 128), ("ECC", 0), ("MAVLINK", 1), ("MAX_WINDOW", 131)],
        rfd900x: &[("AIR_SPEED", 250), ("ECC", 0), ("MAVLINK", 1), ("MAX_WINDOW", 131)],
    },
];

pub fn preset(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id.eq_ignore_ascii_case(id))
}

impl Preset {
    /// What this preset sets on a radio with these settings. Frequencies, power and duty cycle are never
    /// touched.
    pub fn changes(&self, settings: &Settings, info: &RadioInfo) -> Vec<(String, u32)> {
        let values = if is_rfd900x(info) {
            self.rfd900x
        } else {
            self.sik
        };
        values
            .iter()
            .filter(|(n, _)| settings.get(n).is_some())
            .map(|&(n, v)| (n.to_string(), v))
            .collect()
    }
}

/// A random network number other than `avoid` and the factory default.
pub fn random_netid(avoid: Option<u32>) -> Result<u32> {
    loop {
        let b = random_bytes(2)?;
        // RFD900x accepts up to 500; keep within that.
        let id = u32::from(u16::from_le_bytes([b[0], b[1]])) % 499 + 1;
        if id != 25 && Some(id) != avoid {
            return Ok(id);
        }
    }
}

/// What the other radio needs, and this one too, to be a pair on network `netid`: every setting that must
/// match, taken from `source`. The encryption level is left alone; it belongs with a key.
pub fn pair_changes(source: &Settings, netid: u32) -> Vec<(String, u32)> {
    SETTINGS
        .iter()
        .filter(|s| s.must_match && s.name != "ENCRYPTION_LEVEL")
        .filter_map(|s| {
            let value = source.get(s.name)?;
            Some((
                s.name.to_string(),
                if s.name == "NETID" { netid } else { value },
            ))
        })
        .collect()
}

/// `changes` as the borrowed form that [`Session::apply`] and [`Session::commit`] take.
pub fn borrowed(changes: &[(String, u32)]) -> Vec<(&str, u32)> {
    changes.iter().map(|(n, v)| (n.as_str(), *v)).collect()
}

// ---------------------------------------------------------------------------------------------------------------
// Backups

const FORMAT_NAME: &str = "typhon-sik-settings";
const MAX_BACKUP: usize = 64 * 1024;

pub type Values = Vec<(String, u32)>;

/// Saved settings of one or both radios.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Backup {
    /// Version text of the radio it was read from, for information.
    pub version: Option<String>,
    pub local: Option<Values>,
    pub remote: Option<Values>,
}

/// In name order, which is how they come back from a file.
fn values(settings: &Settings) -> Values {
    let mut out: Values = settings
        .0
        .iter()
        .filter(|r| r.index != 0)
        .map(|r| (r.name.clone(), r.value))
        .collect();
    out.sort();
    out
}

fn entry(name: &str, value: &Value) -> Result<(String, u32), String> {
    let good = !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_/".contains(&b));
    if !good {
        return Err("it has a setting with an impossible name".into());
    }
    let value = value
        .as_u64()
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| format!("{name} is not a whole number"))?;
    Ok((name.to_ascii_uppercase(), value))
}

fn section(map: &Map<String, Value>) -> Result<Values, String> {
    if map.len() > 64 {
        return Err("it has too many settings".into());
    }
    map.iter()
        .filter(|(n, _)| !n.eq_ignore_ascii_case("FORMAT"))
        .map(|(n, v)| entry(n, v))
        .collect()
}

impl Backup {
    pub fn new(info: &RadioInfo, local: Option<&Settings>, remote: Option<&Settings>) -> Self {
        Self {
            version: Some(info.version.clone()).filter(|v| !v.is_empty()),
            local: local.map(values),
            remote: remote.map(values),
        }
    }

    pub fn to_json(&self) -> String {
        let map = |v: &Values| {
            Value::Object(v.iter().map(|(n, v)| (n.clone(), json!(v))).collect())
        };
        let mut out = Map::new();
        out.insert("format".into(), json!(FORMAT_NAME));
        out.insert("version".into(), json!(1));
        if let Some(v) = &self.version {
            out.insert("radio".into(), json!(v));
        }
        if let Some(v) = &self.local {
            out.insert("local".into(), map(v));
        }
        if let Some(v) = &self.remote {
            out.insert("remote".into(), map(v));
        }
        format!("{:#}\n", Value::Object(out))
    }

    /// Read a file made by [`to_json`](Self::to_json), or by the older `rfdtool.py`
    /// (`{"S3": {"name": "NETID", "value": 25}, …}`), which holds one radio and is returned as `local`.
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.len() > MAX_BACKUP {
            return Err("the file is too large to be a settings file".into());
        }
        let value: Value =
            serde_json::from_str(text).map_err(|e| format!("it is not JSON: {e}"))?;
        let top = value.as_object().ok_or("it is not a settings file")?;
        let out = if top.get("format").and_then(Value::as_str) == Some(FORMAT_NAME) {
            if top.get("version").and_then(Value::as_u64) != Some(1) {
                return Err("it was written by a newer version of Typhon".into());
            }
            let get = |k: &str| match top.get(k) {
                None => Ok(None),
                Some(v) => section(v.as_object().ok_or("it is not a settings file")?).map(Some),
            };
            Self {
                version: top.get("radio").and_then(Value::as_str).map(String::from),
                local: get("local")?,
                remote: get("remote")?,
            }
        } else {
            let mut all = Map::new();
            for (register, item) in top {
                let numbered = register
                    .strip_prefix('S')
                    .is_some_and(|n| n.parse::<u8>().is_ok());
                let name = item.get("name").and_then(Value::as_str);
                match (numbered, name, item.get("value")) {
                    (true, Some(name), Some(v)) => all.insert(name.into(), v.clone()),
                    _ => return Err("it is not a settings file".into()),
                };
            }
            Self {
                local: Some(section(&all)?),
                ..Default::default()
            }
        };
        let empty = |v: &Option<Values>| v.as_ref().is_none_or(Vec::is_empty);
        if empty(&out.local) && empty(&out.remote) {
            return Err("it holds no settings".into());
        }
        Ok(out)
    }
}

/// Where to load a backup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Local,
    Remote,
    Both,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub name: String,
    pub old: u32,
    pub new: u32,
}

/// The differences between a backup and the radios.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub local: Vec<Change>,
    pub remote: Vec<Change>,
    /// Settings left alone, with the reason.
    pub skipped: Vec<String>,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.local.is_empty() && self.remote.is_empty()
    }

    pub fn changes(list: &[Change]) -> Values {
        list.iter().map(|c| (c.name.clone(), c.new)).collect()
    }

    /// What would change, one line each.
    pub fn lines(&self) -> Vec<String> {
        let line = |who: &str, c: &Change| format!("{who}: {} {} -> {}", c.name, c.old, c.new);
        let mut out: Vec<String> = self.local.iter().map(|c| line("This radio", c)).collect();
        out.extend(self.remote.iter().map(|c| line("Other radio", c)));
        out
    }
}

/// Compare `backup` with what the radios have. A file with one set of settings is used for every radio asked
/// for, except that node numbers are never copied from one radio to the other.
pub fn plan(
    backup: &Backup,
    local: &Settings,
    remote: Option<&Settings>,
    into: Target,
) -> Result<Plan, String> {
    let mut out = Plan::default();
    let node = |n: &str| n.starts_with("NODEID") || n.starts_with("NODEDESTINATION");
    let side = |wanted: &Values, have: &Settings, copied: bool, out: &mut Vec<Change>| {
        for (name, new) in wanted {
            match have.0.iter().find(|r| r.name.eq_ignore_ascii_case(name)) {
                Some(r) if r.index == 0 || r.value == *new || (copied && node(name)) => {}
                Some(r) => out.push(Change {
                    name: r.name.clone(),
                    old: r.value,
                    new: *new,
                }),
                None => {}
            }
        }
    };
    // Which set goes where, and whether it is another radio's.
    let own_local = backup.local.as_ref().or(backup.remote.as_ref());
    let own_remote = backup.remote.as_ref().or(backup.local.as_ref());
    let two = backup.local.is_some() && backup.remote.is_some();
    if into != Target::Remote {
        let wanted = own_local.ok_or("the file holds no settings")?;
        side(wanted, local, false, &mut out.local);
    }
    if into != Target::Local {
        let have = remote.ok_or("the other radio does not answer")?;
        let wanted = own_remote.ok_or("the file holds no settings")?;
        side(wanted, have, !two && into == Target::Both, &mut out.remote);
    }
    // Say what was left out.
    let mut skip = |name: &str, why: &str| {
        let text = format!("{name}: {why}");
        if !out.skipped.contains(&text) {
            out.skipped.push(text);
        }
    };
    let sets = [
        (into != Target::Remote, own_local, Some(local)),
        (into != Target::Local, own_remote, remote),
    ];
    for (used, wanted, have) in sets {
        for (name, _) in wanted.filter(|_| used).into_iter().flatten() {
            if have.is_some_and(|h| h.get(name).is_none()) {
                skip(name, "the radio does not have this setting");
            }
        }
    }
    if into == Target::Both && !two && remote.is_some_and(|r| r.get("NODEID").is_some()) {
        skip("NODEID", "each radio keeps its own");
    }
    // Two radios with one node number cannot talk.
    if let Some(remote) = remote {
        let after = |s: &Settings, c: &[Change]| with_changes(s, &Plan::changes(c)).get("NODEID");
        let (a, b) = (after(local, &out.local), after(remote, &out.remote));
        if a.is_some() && a == b && local.get("NODEID") != remote.get("NODEID") {
            out.local.retain(|c| c.name != "NODEID");
            out.remote.retain(|c| c.name != "NODEID");
            out.skipped
                .push("NODEID: both radios would get the same number".into());
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
