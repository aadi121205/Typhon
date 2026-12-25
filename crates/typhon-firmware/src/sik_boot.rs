//! Firmware updates through the SiK serial bootloader, following `Firmware/tools/uploader.py` and
//! `Firmware/bootloader/bootloader.c` of the SiK project (the Si1000 based radios: 3DR, Holybro, HM-TRP,
//! RFD900, RFD900u and RFD900p). RFD900x and later use another bootloader and are refused.
//!
//! `AT&UPDATE` erases the mark that lets the firmware start, so from then until a complete image has been
//! written the radio stays in its bootloader, across power cycles too. That makes an interrupted update safe to
//! repeat, and it is why everything that can be checked is checked before.

use crate::ihex::{self, Hex, HexError};
use crate::sik::{connect, RadioInfo, SikError, Side, BAUDS};
use crate::sik_tools::{board_of, is_rfd900x, Board, BANDS, BOARDS};
use crate::transport::Transport;
use crate::CancelToken;
use std::io::{self, Read};
use std::path::Path;
use std::time::Duration;

/// Speed of the bootloader.
pub const BOOT_BAUD: u32 = 115_200;

pub mod proto {
    pub const NOP: u8 = 0x00;
    pub const OK: u8 = 0x10;
    pub const INSYNC: u8 = 0x12;
    pub const EOC: u8 = 0x20;
    pub const GET_SYNC: u8 = 0x21;
    pub const GET_DEVICE: u8 = 0x22;
    pub const CHIP_ERASE: u8 = 0x23;
    pub const LOAD_ADDRESS: u8 = 0x24;
    pub const PROG_MULTI: u8 = 0x27;
    pub const READ_MULTI: u8 = 0x28;
    pub const REBOOT: u8 = 0x30;
    /// Bytes per write, as the reference uploader uses; more upsets some USB adapters.
    pub const PROG_BLOCK: usize = 32;
}
use proto::*;

const READ_BLOCK: usize = 128;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BootError {
    #[error(transparent)]
    File(#[from] HexError),
    #[error("{0}")]
    Unsupported(String),
    #[error("this file is not for this radio: {0}")]
    WrongFile(String),
    #[error("no radio answered, neither normally nor as a bootloader")]
    NoRadio,
    #[error("the radio did not enter its bootloader")]
    NoBootloader,
    #[error("the radio stopped answering while {0}")]
    Lost(&'static str),
    #[error("what was written does not read back correctly at address 0x{0:05x}")]
    Verify(u32),
    #[error("the file was written, but the radio does not start it; it is not a complete firmware")]
    DidNotStart,
    #[error("cancelled")]
    Cancelled,
    #[error(transparent)]
    Radio(#[from] SikError),
    #[error("{0}")]
    Port(#[from] io::Error),
}

/// A failed update and what state it left the radio in.
#[derive(Debug, thiserror::Error)]
#[error("{cause}{}", if *.in_bootloader { RECOVERY } else { "" })]
pub struct FlashError {
    pub cause: BootError,
    /// The radio is waiting for firmware and will not work until an update completes.
    pub in_bootloader: bool,
}

const RECOVERY: &str = ". The radio now waits in its bootloader and carries no telemetry until an update \
                        completes. It is not damaged: unplug it, plug it in again and run the update once more \
                        with the right file.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Connecting,
    Erasing,
    Writing,
    Checking,
    Restarting,
}

impl Stage {
    pub fn words(self) -> &'static str {
        match self {
            Stage::Connecting => "Connecting",
            Stage::Erasing => "Erasing",
            Stage::Writing => "Writing",
            Stage::Checking => "Reading back",
            Stage::Restarting => "Restarting",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlashReport {
    pub board: &'static Board,
    /// Version the radio reports afterwards; `None` if it did not answer yet.
    pub version: Option<String>,
}

/// A firmware file for a SiK radio.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Firmware {
    pub hex: Hex,
    /// File name, which for released firmware names the board ("radio~hm_trp.ihx").
    pub name: String,
}

impl Firmware {
    pub fn open(path: &Path) -> Result<Self, BootError> {
        let mut data = Vec::new();
        std::fs::File::open(path)?
            .take(ihex::MAX_FILE + 1)
            .read_to_end(&mut data)?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self::from_bytes(name, &data)
    }

    pub fn from_bytes(name: String, data: &[u8]) -> Result<Self, BootError> {
        Ok(Self {
            hex: ihex::parse(data)?,
            name,
        })
    }

    /// The board the file name says it is for.
    pub fn named_board(&self) -> Option<&str> {
        let name = self.name.to_ascii_lowercase();
        // "rfd900pe" contains "rfd900p", so it comes first.
        ["rfd900pe", "rfd900x", "rfd900ux"]
            .into_iter()
            .chain(BOARDS.iter().map(|b| b.name))
            .find(|b| name.contains(b))
    }

    /// Refuse a file that cannot be right for a radio with this board and frequency code.
    pub fn check(&self, board_id: u8, frequency: Option<u8>) -> Result<&'static Board, BootError> {
        let board = BOARDS.iter().find(|b| b.id == board_id).ok_or_else(|| {
            BootError::Unsupported(format!(
                "board {board_id} is not one of the open SiK radios, so Typhon cannot update it; use the maker's tool"
            ))
        })?;
        let wrong = |why: String| Err(BootError::WrongFile(why));
        if let Some(named) = self.named_board().filter(|n| *n != board.name) {
            return wrong(format!("it is for {named}, the radio is {}", board.name));
        }
        let banked = board_id & 0x80 != 0;
        if self.hex.banked != banked {
            return wrong(format!(
                "it is for a radio {} banked memory, unlike {}",
                if banked { "without" } else { "with" },
                board.name
            ));
        }
        for (start, data) in &self.hex.segments {
            let end = start + data.len() as u32;
            let (bank, low) = (start >> 16, start & 0xffff);
            let high = low + data.len() as u32;
            let inside = match (banked, bank) {
                (false, _) => *start >= 0x400 && end <= 0xf800,
                (true, 0) => low >= 0x400 && high <= 0x1_0000,
                (true, 1 | 2) => low >= 0x8000 && high <= 0x1_0000,
                (true, _) => low >= 0x8000 && high <= 0xf800,
            };
            if !inside {
                return wrong(format!(
                    "it writes outside the firmware area (at 0x{start:05x})"
                ));
            }
        }
        let numbers = self
            .name
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|t| matches!(*t, "433" | "470" | "868" | "915"));
        if let Some(band) = frequency.and_then(|f| BANDS.iter().find(|b| b.code == f)) {
            for n in numbers {
                if !band.name.starts_with(n) {
                    return wrong(format!("its name says {n} MHz, the radio is {}", band.name));
                }
            }
        }
        Ok(board)
    }

    /// As [`check`](Self::check), from what a running radio says about itself.
    pub fn check_info(&self, info: &RadioInfo) -> Result<&'static Board, BootError> {
        if is_rfd900x(info) {
            return Err(BootError::Unsupported(
                "this is an RFD900x class radio with its own bootloader; update it with the maker's tool".into(),
            ));
        }
        let number = |t: &Option<String>| t.as_deref().and_then(|t| t.trim().parse::<u8>().ok());
        let id = match board_of(info) {
            Some(b) => b.id,
            None => number(&info.board).ok_or_else(|| {
                BootError::Unsupported("the radio does not say which board it is".into())
            })?,
        };
        self.check(id, number(&info.frequency))
    }
}

/// Read exactly `n` bytes within `timeout`.
fn receive<T: Transport>(
    port: &mut T,
    n: usize,
    timeout: Duration,
    doing: &'static str,
) -> Result<Vec<u8>, BootError> {
    let deadline = port.now() + timeout;
    let mut out = vec![0; n];
    let mut got = 0;
    while got < n {
        let left = deadline.saturating_sub(port.now());
        if left.is_zero() {
            return Err(BootError::Lost(doing));
        }
        got += port.read(&mut out[got..], left)?;
    }
    Ok(out)
}

fn acknowledged<T: Transport>(
    port: &mut T,
    timeout: Duration,
    doing: &'static str,
) -> Result<(), BootError> {
    match receive(port, 2, timeout, doing)?[..] {
        [INSYNC, OK] => Ok(()),
        _ => Err(BootError::Lost(doing)),
    }
}

/// Whether a bootloader answers at the present speed.
fn sync<T: Transport>(port: &mut T) -> Result<bool, BootError> {
    // Finish whatever command the bootloader may still be collecting.
    port.write_all(&[NOP; PROG_BLOCK + 2])?;
    port.sleep(Duration::from_millis(50));
    port.clear_input()?;
    port.write_all(&[GET_SYNC, EOC])?;
    match acknowledged(port, Duration::from_millis(300), "connecting") {
        Ok(()) => Ok(true),
        Err(BootError::Lost(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

fn load_address<T: Transport>(port: &mut T, address: u32, banked: bool) -> Result<(), BootError> {
    let [low, high, bank, _] = address.to_le_bytes();
    if banked {
        port.write_all(&[LOAD_ADDRESS, low, high, bank, EOC])?;
    } else {
        port.write_all(&[LOAD_ADDRESS, low, high, EOC])?;
    }
    acknowledged(port, Duration::from_secs(1), "setting the address")
}

/// Whether the radio on `port` is waiting in its bootloader, as after an interrupted update. Quicker than
/// finding out that no radio answers.
pub fn is_waiting<T: Transport>(port: &mut T) -> Result<bool, BootError> {
    port.set_baud(BOOT_BAUD)?;
    sync(port)
}

/// Write `firmware` to the radio on `port` and read it back. The radio may be running its firmware (found at
/// one of `bauds`) or already waiting in its bootloader after an interrupted update.
///
/// `cancel` is honoured only until the radio has been told to enter its bootloader; after that, finishing is
/// the safest course.
pub fn flash<T: Transport>(
    mut port: T,
    firmware: &Firmware,
    bauds: &[u32],
    progress: &mut dyn FnMut(Stage, f64),
    cancel: &CancelToken,
) -> Result<FlashReport, FlashError> {
    let mut in_bootloader = false;
    update(&mut port, firmware, bauds, progress, cancel, &mut in_bootloader)
        .map_err(|cause| FlashError {
            cause,
            in_bootloader,
        })
}

fn update<T: Transport>(
    port: &mut T,
    firmware: &Firmware,
    bauds: &[u32],
    progress: &mut dyn FnMut(Stage, f64),
    cancel: &CancelToken,
    in_bootloader: &mut bool,
) -> Result<FlashReport, BootError> {
    progress(Stage::Connecting, 0.0);
    port.set_baud(BOOT_BAUD)?;
    let waiting = sync(port)?;
    if waiting {
        *in_bootloader = true;
    } else {
        let mut session = connect(&mut *port, bauds).map_err(|(e, _)| match e {
            SikError::NoRadio => BootError::NoRadio,
            e => e.into(),
        })?;
        let info = session.info(Side::Local)?;
        firmware.check_info(&info)?;
        if cancel.is_cancelled() {
            return Err(BootError::Cancelled);
        }
        session.port().write_all(b"\r\nAT&UPDATE\r\n")?;
        // No answer: the radio erases its start mark and restarts.
        let port = session.release();
        *in_bootloader = true;
        port.sleep(Duration::from_millis(700));
        port.set_baud(BOOT_BAUD)?;
        port.clear_input()?;
        let mut found = false;
        for _ in 0..5 {
            if sync(port)? {
                found = true;
                break;
            }
        }
        if !found {
            return Err(BootError::NoBootloader);
        }
    }

    port.write_all(&[GET_DEVICE, EOC])?;
    let id = receive(port, 2, Duration::from_secs(1), "identifying the board")?;
    acknowledged(port, Duration::from_secs(1), "identifying the board")?;
    let board = match firmware.check(id[0], Some(id[1])) {
        Ok(board) => board,
        Err(e) => {
            // Nothing has been erased by us: a radio with intact firmware starts again.
            if waiting {
                port.write_all(&[REBOOT])?;
            }
            return Err(e);
        }
    };
    if waiting && cancel.is_cancelled() {
        return Err(BootError::Cancelled);
    }
    let banked = board.id & 0x80 != 0;

    progress(Stage::Erasing, 0.0);
    port.write_all(&[CHIP_ERASE, EOC])?;
    acknowledged(port, Duration::from_secs(20), "erasing")?;

    let total = firmware.hex.len().max(1) as f64;
    let mut done = 0;
    for (start, data) in &firmware.hex.segments {
        load_address(port, *start, banked)?;
        for block in data.chunks(PROG_BLOCK) {
            let mut frame = vec![PROG_MULTI, block.len() as u8];
            frame.extend_from_slice(block);
            frame.push(EOC);
            port.write_all(&frame)?;
            acknowledged(port, Duration::from_secs(2), "writing")?;
            done += block.len();
            progress(Stage::Writing, done as f64 / total);
        }
    }
    done = 0;
    for (start, data) in &firmware.hex.segments {
        load_address(port, *start, banked)?;
        for (n, block) in data.chunks(READ_BLOCK).enumerate() {
            port.write_all(&[READ_MULTI, block.len() as u8, EOC])?;
            let back = receive(port, block.len(), Duration::from_secs(2), "reading back")?;
            acknowledged(port, Duration::from_secs(1), "reading back")?;
            if let Some(i) = back.iter().zip(block).position(|(a, b)| a != b) {
                return Err(BootError::Verify(start + (n * READ_BLOCK + i) as u32));
            }
            done += block.len();
            progress(Stage::Checking, done as f64 / total);
        }
    }

    progress(Stage::Restarting, 1.0);
    port.write_all(&[REBOOT])?;
    port.sleep(Duration::from_millis(1500));
    port.clear_input()?;
    let usual = if bauds.is_empty() { &BAUDS[..2] } else { &bauds[..bauds.len().min(2)] };
    let running = connect(&mut *port, usual)
        .ok()
        .map(|mut s| s.info(Side::Local).ok().map(|i| i.version));
    let version = match running {
        Some(version) => version,
        None => {
            port.set_baud(BOOT_BAUD)?;
            if sync(port)? {
                return Err(BootError::DidNotStart);
            }
            None
        }
    };
    *in_bootloader = false;
    Ok(FlashReport { board, version })
}
