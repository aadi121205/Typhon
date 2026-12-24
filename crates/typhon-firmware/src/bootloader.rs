//! Firmware upload over the PX4/ArduPilot serial bootloader protocol.
//!
//! Follows `Tools/scripts/uploader.py` and `Tools/AP_Bootloader/bl_protocol.cpp` in ArduPilot. [`flash`] does
//! the whole job: reboot the autopilot into its bootloader, find the port again, check the board, write and
//! verify. The parts are available separately through [`find_bootloader`] and [`Bootloader`].

use crate::apj::Apj;
use crate::ports::{self, PortInfo, PortKind};
use crate::transport::{monotonic, SerialPort, Transport};
use crate::CancelToken;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Protocol constants, shared with the simulator.
pub mod proto {
    pub const INSYNC: u8 = 0x12;
    pub const EOC: u8 = 0x20;
    pub const OK: u8 = 0x10;
    pub const FAILED: u8 = 0x11;
    pub const INVALID: u8 = 0x13;
    pub const BAD_SILICON_REV: u8 = 0x14;
    pub const GET_SYNC: u8 = 0x21;
    pub const GET_DEVICE: u8 = 0x22;
    pub const CHIP_ERASE: u8 = 0x23;
    pub const CHIP_VERIFY: u8 = 0x24;
    pub const PROG_MULTI: u8 = 0x27;
    pub const READ_MULTI: u8 = 0x28;
    pub const GET_CRC: u8 = 0x29;
    pub const GET_OTP: u8 = 0x2a;
    pub const GET_SN: u8 = 0x2b;
    pub const GET_CHIP: u8 = 0x2c;
    pub const SET_BOOT_DELAY: u8 = 0x2d;
    pub const GET_CHIP_DES: u8 = 0x2e;
    pub const GET_SOFTWARE: u8 = 0x2f;
    pub const REBOOT: u8 = 0x30;
    pub const SET_BAUD: u8 = 0x33;
    pub const EXTF_ERASE: u8 = 0x34;
    pub const EXTF_PROG_MULTI: u8 = 0x35;
    pub const EXTF_GET_CRC: u8 = 0x37;
    pub const CHIP_FULL_ERASE: u8 = 0x40;
    pub const INFO_BL_REV: u8 = 1;
    pub const INFO_BOARD_ID: u8 = 2;
    pub const INFO_BOARD_REV: u8 = 3;
    pub const INFO_FLASH_SIZE: u8 = 4;
    pub const INFO_EXTF_SIZE: u8 = 6;
    pub const BL_REV_MIN: u32 = 2;
    pub const BL_REV_MAX: u32 = 5;
    /// Largest block; must be a multiple of 4.
    pub const PROG_MULTI_MAX: usize = 252;
}
use proto::*;

/// Boards that may run firmware built for another id: (board, firmware, name).
const COMPATIBLE: [(u32, u32, &str); 1] = [(33, 9, "AUAVX2.1")];

const REPLY: Duration = Duration::from_secs(2);
const WRITE_REPLY: Duration = Duration::from_secs(5);
const ERASE_TIMEOUT: Duration = Duration::from_secs(20);
const TYPICAL_ERASE: Duration = Duration::from_secs(9);
const CRC_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BootloaderError {
    #[error("the bootloader did not answer ({0})")]
    Timeout(&'static str),
    #[error("lost sync with the bootloader (unexpected byte 0x{0:02x})")]
    LostSync(u8),
    #[error("the bootloader rejected a command ({0})")]
    Invalid(&'static str),
    #[error("the bootloader reported a failure ({0})")]
    Failed(&'static str),
    #[error("this revision of the processor cannot be programmed")]
    BadSilicon,
    #[error("bootloader protocol {0} is not supported")]
    UnsupportedProtocol(u32),
    #[error("this firmware is for board id {firmware}, but the connected board is {board}")]
    WrongBoard { board: u32, firmware: u32 },
    #[error("the firmware file contains no image")]
    EmptyFirmware,
    #[error("the {what} needs {needed} bytes, but the board has {available}")]
    TooLarge {
        what: &'static str,
        needed: u64,
        available: u64,
    },
    #[error(
        "verification failed: expected checksum {expected:08x}, the board reports {actual:08x}"
    )]
    CrcMismatch { expected: u32, actual: u32 },
    #[error("verification failed near byte {offset}")]
    VerifyMismatch { offset: usize },
    #[error("{0}")]
    Port(#[from] io::Error),
    #[error("no bootloader appeared; unplug the board, plug it in again and retry")]
    NotFound,
    #[error("{path} does not look like a USB autopilot, so it was not rebooted")]
    NotAnAutopilot { path: PathBuf },
    #[error("cancelled")]
    Cancelled,
}

type Result<T, E = BootloaderError> = std::result::Result<T, E>;

/// What an interrupted upload left on the board.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoardState {
    /// Nothing was erased. The previous firmware is intact.
    Unchanged,
    /// Erasing had started. The board has no working firmware and stays in its bootloader.
    NoFirmware,
}

/// A failed upload, with the state it left the board in.
#[derive(Debug)]
pub struct FlashError {
    pub cause: BootloaderError,
    pub board: BoardState,
}

impl FlashError {
    fn unchanged(cause: BootloaderError) -> Self {
        Self {
            cause,
            board: BoardState::Unchanged,
        }
    }
}

impl fmt::Display for FlashError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self.board {
            BoardState::Unchanged => write!(f, "{}. The firmware on the board was not changed.", self.cause),
            BoardState::NoFirmware => write!(
                f,
                "{}. The board now has no working firmware and stays in its bootloader. Upload again to restore it.",
                self.cause
            ),
        }
    }
}

impl std::error::Error for FlashError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.cause)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Connecting,
    /// Asked the autopilot to reboot; waiting for its bootloader.
    WaitingForBootloader,
    EraseExternal,
    ProgramExternal,
    VerifyExternal,
    Erase,
    Program,
    Verify,
    Reboot,
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.pad(match self {
            Stage::Connecting => "Connecting",
            Stage::WaitingForBootloader => "Waiting for bootloader",
            Stage::EraseExternal => "Erasing external flash",
            Stage::ProgramExternal => "Writing external flash",
            Stage::VerifyExternal => "Verifying external flash",
            Stage::Erase => "Erasing",
            Stage::Program => "Writing",
            Stage::Verify => "Verifying",
            Stage::Reboot => "Rebooting",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub stage: Stage,
    /// 0 to 1 within the stage. Erase progress is estimated from typical duration.
    pub fraction: f32,
}

pub type ProgressFn<'a> = &'a mut dyn FnMut(Progress);

fn report(progress: &mut dyn FnMut(Progress), stage: Stage, done: f64, total: f64) {
    let fraction = if total > 0.0 {
        (done / total).clamp(0.0, 1.0) as f32
    } else {
        1.0
    };
    progress(Progress { stage, fraction });
}

/// What the bootloader says about its board.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardInfo {
    pub protocol: u32,
    pub board_id: u32,
    pub board_rev: u32,
    /// Bytes available for firmware in internal flash.
    pub flash_size: u32,
    /// 0 when there is no external flash.
    pub extf_size: u32,
}

/// Optional details, read separately because not every bootloader has them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChipInfo {
    pub chip_id: Option<u32>,
    /// Such as "STM32H7[4|5]x".
    pub family: Option<String>,
    pub revision: Option<String>,
    /// Processor serial number, in the byte order `uploader.py` prints.
    pub serial: Option<String>,
    /// Git version of the bootloader itself.
    pub bootloader_version: Option<String>,
}

impl ChipInfo {
    /// Early STM32F42x/43x parts fail beyond 1 MB of flash (errata 2.1.10).
    pub fn has_1mb_flaw(&self) -> bool {
        self.chip_id.is_some_and(|c| {
            c & 0xfff == 0x419 && matches!(c >> 16, 0x1000 | 0x1001 | 0x1003 | 0x1007)
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct UploadOptions {
    /// Write firmware made for a different board. This can leave a board that needs a debug probe to recover.
    pub force_wrong_board: bool,
    /// Erase every sector even if it is already blank (F7 and H7 only).
    pub full_erase: bool,
    /// Seconds the bootloader waits at power-on from now on.
    pub boot_delay: Option<u8>,
    /// Switch to this speed for the transfer. Only useful on real UARTs.
    pub flash_baud: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadReport {
    pub board: BoardInfo,
    /// The board acknowledged the final reboot. If false, the firmware was verified but the acknowledgement
    /// was lost, which can happen when USB disconnects quickly; power-cycle the board if it does not start.
    pub reboot_confirmed: bool,
}

/// Whether firmware for `firmware` may be written to `board`.
pub fn board_compatible(board: u32, firmware: u32) -> bool {
    board == firmware
        || COMPATIBLE
            .iter()
            .any(|&(b, f, _)| (b, f) == (board, firmware))
}

/// CRC as computed by the bootloader: standard polynomial, but starting at 0 and without final inversion.
#[derive(Clone)]
struct Crc(crc32fast::Hasher);

impl Crc {
    fn new() -> Self {
        Self(crc32fast::Hasher::new_with_initial(u32::MAX))
    }
    fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }
    fn finish(self) -> u32 {
        !self.0.finalize()
    }
}

/// Bootloader CRC of `data` followed by 0xff up to `padded_len`.
pub fn flash_crc(data: &[u8], padded_len: usize) -> u32 {
    let mut crc = Crc::new();
    crc.update(data);
    let mut left = padded_len.saturating_sub(data.len());
    let blank = [0xff; 4096];
    while left > 0 {
        let n = left.min(blank.len());
        crc.update(&blank[..n]);
        left -= n;
    }
    crc.finish()
}

/// A connection to a board that is in its bootloader.
pub struct Bootloader<T: Transport> {
    port: T,
    info: BoardInfo,
}

impl<T: Transport> fmt::Debug for Bootloader<T> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Bootloader")
            .field("info", &self.info)
            .finish_non_exhaustive()
    }
}

/// Protocol primitives over a transport.
struct Link<'a, T: Transport>(&'a mut T);

impl<T: Transport> Link<'_, T> {
    /// Fill `buf`, or return how many bytes came before `timeout` passed.
    fn read_some(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize> {
        let deadline = self.0.now() + timeout;
        let mut have = 0;
        while have < buf.len() {
            let left = deadline.saturating_sub(self.0.now());
            let n = self.0.read(&mut buf[have..], left)?;
            have += n;
            if n == 0 && self.0.now() >= deadline {
                break;
            }
        }
        Ok(have)
    }

    fn byte(&mut self, what: &'static str, timeout: Duration) -> Result<u8> {
        let mut b = [0];
        match self.read_some(&mut b, timeout)? {
            1 => Ok(b[0]),
            _ => Err(BootloaderError::Timeout(what)),
        }
    }

    /// Read a fixed-size answer, recognising a two-byte refusal in its place.
    fn answer(&mut self, buf: &mut [u8], what: &'static str, timeout: Duration) -> Result<()> {
        let n = self.read_some(buf, timeout)?;
        if n == buf.len() {
            return Ok(());
        }
        match buf[..n] {
            [INSYNC, INVALID] => Err(BootloaderError::Invalid(what)),
            [INSYNC, FAILED] => Err(BootloaderError::Failed(what)),
            _ => Err(BootloaderError::Timeout(what)),
        }
    }

    fn word(&mut self, what: &'static str, timeout: Duration) -> Result<u32> {
        let mut w = [0; 4];
        self.answer(&mut w, what, timeout)?;
        Ok(u32::from_le_bytes(w))
    }

    fn status(&mut self, what: &'static str, timeout: Duration) -> Result<()> {
        match self.byte(what, timeout)? {
            INSYNC => {}
            other => return Err(BootloaderError::LostSync(other)),
        }
        match self.byte(what, timeout)? {
            OK => Ok(()),
            INVALID => Err(BootloaderError::Invalid(what)),
            FAILED => Err(BootloaderError::Failed(what)),
            BAD_SILICON_REV => Err(BootloaderError::BadSilicon),
            other => Err(BootloaderError::LostSync(other)),
        }
    }

    fn command(&mut self, bytes: &[u8]) -> Result<()> {
        // One write per command: the bootloader allows only 2 ms before the end marker.
        let mut frame = Vec::with_capacity(bytes.len() + 1);
        frame.extend_from_slice(bytes);
        frame.push(EOC);
        Ok(self.0.write_all(&frame)?)
    }

    fn sync(&mut self) -> Result<()> {
        self.0.clear_input()?;
        self.command(&[GET_SYNC])?;
        self.status("sync", REPLY)
    }

    fn info(&mut self, param: u8) -> Result<u32> {
        self.command(&[GET_DEVICE, param])?;
        let value = self.word("device information", REPLY)?;
        self.status("device information", REPLY)?;
        Ok(value)
    }

    /// A length-prefixed string.
    fn text(&mut self, command: u8, what: &'static str) -> Result<String> {
        self.command(&[command])?;
        let len = self.word(what, REPLY)?;
        if len > 256 {
            return Err(BootloaderError::LostSync(len as u8));
        }
        let mut buf = vec![0; len as usize];
        self.answer(&mut buf, what, REPLY)?;
        self.status(what, REPLY)?;
        Ok(String::from_utf8_lossy(&buf)
            .trim_end_matches('\0')
            .to_string())
    }

    fn write_block(&mut self, command: u8, data: &[u8]) -> Result<()> {
        let mut frame = Vec::with_capacity(data.len() + 2);
        frame.extend_from_slice(&[command, data.len() as u8]);
        frame.extend_from_slice(data);
        self.command(&frame)?;
        self.status("write", WRITE_REPLY)
    }
}

impl<T: Transport> Bootloader<T> {
    /// Synchronise and identify the board. Sends nothing that changes it.
    pub fn connect(mut port: T) -> Result<Self> {
        let info = Self::identify(&mut port)?;
        Ok(Self { port, info })
    }

    fn identify(port: &mut T) -> Result<BoardInfo> {
        let mut link = Link(port);
        // A second try covers a bootloader that was still waiting for the rest of an interrupted command.
        match link.sync() {
            Err(BootloaderError::Timeout(_) | BootloaderError::Invalid(_)) => link.sync()?,
            other => other?,
        }
        let protocol = link.info(INFO_BL_REV)?;
        if !(BL_REV_MIN..=BL_REV_MAX).contains(&protocol) {
            return Err(BootloaderError::UnsupportedProtocol(protocol));
        }
        let extf_size = match link.info(INFO_EXTF_SIZE) {
            Ok(n) => n,
            Err(e @ BootloaderError::Port(_)) => return Err(e),
            // Bootloaders without external flash support refuse the question.
            Err(_) => {
                link.sync()?;
                0
            }
        };
        Ok(BoardInfo {
            protocol,
            extf_size,
            board_id: link.info(INFO_BOARD_ID)?,
            board_rev: link.info(INFO_BOARD_REV)?,
            flash_size: link.info(INFO_FLASH_SIZE)?,
        })
    }

    pub fn info(&self) -> &BoardInfo {
        &self.info
    }

    pub fn into_inner(self) -> T {
        self.port
    }

    /// Read the optional chip details. Anything the bootloader does not provide is `None`.
    pub fn chip_info(&mut self) -> Result<ChipInfo> {
        let protocol = self.info.protocol;
        let mut chip = ChipInfo::default();
        if protocol >= 4 {
            chip.serial = self.optional(|link| {
                let mut serial = String::new();
                for address in [0u32, 4, 8] {
                    let [a, b, c, d] = address.to_le_bytes();
                    link.command(&[GET_SN, a, b, c, d])?;
                    let word = link.word("serial number", REPLY)?;
                    link.status("serial number", REPLY)?;
                    serial += &format!("{word:08x}");
                }
                Ok(serial)
            })?;
        }
        if protocol >= 5 {
            let description = self.optional(|link| link.text(GET_CHIP_DES, "chip description"))?;
            if let Some((family, revision)) = description.as_deref().and_then(|d| d.split_once(','))
            {
                chip.family = Some(family.to_string());
                chip.revision = Some(revision.to_string());
            }
            chip.chip_id = self.optional(|link| {
                link.command(&[GET_CHIP])?;
                let id = link.word("chip id", REPLY)?;
                link.status("chip id", REPLY)?;
                Ok(id)
            })?;
            chip.bootloader_version =
                self.optional(|link| link.text(GET_SOFTWARE, "bootloader version"))?;
        }
        Ok(chip)
    }

    fn optional<R>(&mut self, ask: impl FnOnce(&mut Link<T>) -> Result<R>) -> Result<Option<R>> {
        let mut link = Link(&mut self.port);
        match ask(&mut link) {
            Ok(value) => Ok(Some(value)),
            Err(e @ BootloaderError::Port(_)) => Err(e),
            Err(_) => link.sync().map(|()| None),
        }
    }

    /// Check that `apj` suits this board, without writing anything.
    pub fn check(&self, apj: &Apj, force_wrong_board: bool) -> Result<()> {
        if !board_compatible(self.info.board_id, apj.board_id) && !force_wrong_board {
            return Err(BootloaderError::WrongBoard {
                board: self.info.board_id,
                firmware: apj.board_id,
            });
        }
        for (what, image, available) in [
            ("firmware", &apj.image, self.info.flash_size),
            ("external flash image", &apj.extf_image, self.info.extf_size),
        ] {
            let needed = image.len().next_multiple_of(4) as u64;
            if needed > u64::from(available) && !image.is_empty() {
                return Err(BootloaderError::TooLarge {
                    what,
                    needed,
                    available: available.into(),
                });
            }
        }
        if apj.image.is_empty() && apj.extf_image.is_empty() {
            return Err(BootloaderError::EmptyFirmware);
        }
        Ok(())
    }

    /// Erase, write, verify and start `apj`.
    ///
    /// Cancelling is honoured until verification succeeds. After erasing has begun it leaves the board without
    /// firmware, which the returned [`FlashError::board`] says. A running erase is waited for first.
    pub fn upload(
        &mut self,
        apj: &Apj,
        options: &UploadOptions,
        progress: ProgressFn,
        cancel: &CancelToken,
    ) -> Result<UploadReport, FlashError> {
        let mut board = BoardState::Unchanged;
        self.upload_inner(apj, options, progress, cancel, &mut board)
            .map(|reboot_confirmed| UploadReport {
                board: self.info.clone(),
                reboot_confirmed,
            })
            .map_err(|cause| FlashError { cause, board })
    }

    fn upload_inner(
        &mut self,
        apj: &Apj,
        options: &UploadOptions,
        progress: ProgressFn,
        cancel: &CancelToken,
        board: &mut BoardState,
    ) -> Result<bool> {
        let check_cancel = || {
            if cancel.is_cancelled() {
                Err(BootloaderError::Cancelled)
            } else {
                Ok(())
            }
        };
        self.check(apj, options.force_wrong_board)?;
        check_cancel()?;
        let mut link = Link(&mut self.port);
        if let Some(baud) = options.flash_baud {
            let [a, b, c, d] = baud.to_le_bytes();
            link.command(&[SET_BAUD, a, b, c, d])?;
            link.status("change speed", REPLY)?;
            link.0.set_baud(baud)?;
            link.0.sleep(Duration::from_millis(20));
            link.sync()?;
        }
        let extf = padded(&apj.extf_image);
        let image = padded(&apj.image);

        if !extf.is_empty() {
            check_cancel()?;
            // The command may take effect even if its answer is lost, so assume the worst from here on. A
            // refusal means nothing was erased.
            *board = BoardState::NoFirmware;
            if let Err(e) = link.erase_external(extf.len() as u32, progress) {
                if matches!(e, BootloaderError::Invalid(_)) {
                    *board = BoardState::Unchanged;
                }
                return Err(e);
            }
            link.program(
                EXTF_PROG_MULTI,
                Stage::ProgramExternal,
                &extf,
                progress,
                &check_cancel,
            )?;
            report(progress, Stage::VerifyExternal, 0.0, 1.0);
            let [a, b, c, d] = (extf.len() as u32).to_le_bytes();
            link.command(&[EXTF_GET_CRC, a, b, c, d])?;
            link.check_crc(flash_crc(&extf, extf.len()))?;
            report(progress, Stage::VerifyExternal, 1.0, 1.0);
        }
        if !image.is_empty() {
            check_cancel()?;
            let before = std::mem::replace(board, BoardState::NoFirmware);
            if let Err(e) = link.erase(options.full_erase, progress) {
                if matches!(e, BootloaderError::Invalid(_)) {
                    *board = before;
                }
                return Err(e);
            }
            link.program(PROG_MULTI, Stage::Program, &image, progress, &check_cancel)?;
            check_cancel()?;
            link.verify(&self.info, &image, progress)?;
        }
        if let Some(delay) = options.boot_delay {
            link.command(&[SET_BOOT_DELAY, delay])?;
            link.status("set boot delay", REPLY)?;
        }
        report(progress, Stage::Reboot, 0.0, 1.0);
        let confirmed = link.reboot(self.info.protocol)?;
        report(progress, Stage::Reboot, 1.0, 1.0);
        Ok(confirmed)
    }

    /// Compare the firmware on the board with `apj`. The board stays in its bootloader.
    pub fn verify(&mut self, apj: &Apj, progress: ProgressFn) -> Result<()> {
        self.check(apj, true)?;
        Link(&mut self.port).verify(&self.info, &padded(&apj.image), progress)
    }

    /// Leave the bootloader and start the firmware. Returns whether the board acknowledged.
    pub fn reboot(mut self) -> Result<bool> {
        Link(&mut self.port).reboot(self.info.protocol)
    }
}

/// Pad to whole words with the value of blank flash.
fn padded(image: &[u8]) -> Vec<u8> {
    let mut v = image.to_vec();
    v.resize(image.len().next_multiple_of(4), 0xff);
    v
}

impl<T: Transport> Link<'_, T> {
    fn erase(&mut self, full: bool, progress: ProgressFn) -> Result<()> {
        self.command(&[if full { CHIP_FULL_ERASE } else { CHIP_ERASE }])?;
        let start = self.0.now();
        loop {
            let elapsed = self.0.now().saturating_sub(start);
            if elapsed >= ERASE_TIMEOUT {
                return Err(BootloaderError::Timeout("erase"));
            }
            // Never claims to be complete before the board says so.
            report(
                progress,
                Stage::Erase,
                elapsed.min(TYPICAL_ERASE).as_secs_f64() * 0.95,
                TYPICAL_ERASE.as_secs_f64(),
            );
            let mut b = [0];
            if self.read_some(&mut b, Duration::from_millis(200))? == 1 {
                if b[0] != INSYNC {
                    return Err(BootloaderError::LostSync(b[0]));
                }
                match self.byte("erase", REPLY)? {
                    OK => break,
                    INVALID => return Err(BootloaderError::Invalid("erase")),
                    FAILED => return Err(BootloaderError::Failed("erase")),
                    BAD_SILICON_REV => return Err(BootloaderError::BadSilicon),
                    other => return Err(BootloaderError::LostSync(other)),
                }
            }
        }
        report(progress, Stage::Erase, 1.0, 1.0);
        Ok(())
    }

    /// The bootloader acknowledges, then streams percentages up to 100, then acknowledges again.
    fn erase_external(&mut self, size: u32, progress: ProgressFn) -> Result<()> {
        const WHAT: &str = "erase external flash";
        let [a, b, c, d] = size.to_le_bytes();
        report(progress, Stage::EraseExternal, 0.0, 1.0);
        self.command(&[EXTF_ERASE, a, b, c, d])?;
        self.status(WHAT, REPLY)?;
        // Sectors take up to about two seconds each.
        let limit = Duration::from_secs(60 + 2 * u64::from(size / 65_536));
        let deadline = self.0.now() + limit;
        let mut previous = 0;
        loop {
            if self.0.now() >= deadline {
                return Err(BootloaderError::Timeout(WHAT));
            }
            match self.byte(WHAT, Duration::from_secs(10)) {
                Ok(100) => break,
                Ok(percent) => {
                    if percent != previous {
                        report(progress, Stage::EraseExternal, f64::from(percent), 100.0);
                    }
                    previous = percent;
                }
                // A failure notice looks like two percentages and then silence.
                Err(BootloaderError::Timeout(_)) if previous == FAILED => {
                    return Err(BootloaderError::Failed(WHAT));
                }
                Err(e) => return Err(e),
            }
        }
        self.status(WHAT, WRITE_REPLY)?;
        report(progress, Stage::EraseExternal, 1.0, 1.0);
        Ok(())
    }

    fn program(
        &mut self,
        command: u8,
        stage: Stage,
        image: &[u8],
        progress: ProgressFn,
        check_cancel: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        let mut last_percent = u32::MAX;
        for (i, block) in image.chunks(PROG_MULTI_MAX).enumerate() {
            check_cancel()?;
            let done = i * PROG_MULTI_MAX;
            let percent = (done as u64 * 100 / image.len() as u64) as u32;
            if percent != last_percent {
                report(progress, stage, done as f64, image.len() as f64);
                last_percent = percent;
            }
            // Blocks cannot be repeated: the bootloader advances its own address.
            self.write_block(command, block)?;
        }
        report(progress, stage, 1.0, 1.0);
        Ok(())
    }

    fn check_crc(&mut self, expected: u32) -> Result<()> {
        let actual = self.word("checksum", CRC_TIMEOUT)?;
        self.status("checksum", REPLY)?;
        if actual != expected {
            return Err(BootloaderError::CrcMismatch { expected, actual });
        }
        Ok(())
    }

    fn verify(&mut self, info: &BoardInfo, image: &[u8], progress: ProgressFn) -> Result<()> {
        report(progress, Stage::Verify, 0.0, 1.0);
        if info.protocol >= 3 {
            self.command(&[GET_CRC])?;
            self.check_crc(flash_crc(image, info.flash_size as usize))?;
        } else {
            // Protocol 2 has no checksum, so read everything back.
            self.command(&[CHIP_VERIFY])?;
            self.status("verify", REPLY)?;
            let mut buf = [0; PROG_MULTI_MAX];
            for (i, block) in image.chunks(PROG_MULTI_MAX).enumerate() {
                let got = &mut buf[..block.len()];
                self.command(&[READ_MULTI, block.len() as u8])?;
                self.answer(got, "read back", REPLY)?;
                self.status("read back", REPLY)?;
                if got != block {
                    return Err(BootloaderError::VerifyMismatch {
                        offset: i * PROG_MULTI_MAX,
                    });
                }
                if i % 64 == 0 {
                    report(
                        progress,
                        Stage::Verify,
                        (i * PROG_MULTI_MAX) as f64,
                        image.len() as f64,
                    );
                }
            }
        }
        report(progress, Stage::Verify, 1.0, 1.0);
        Ok(())
    }

    fn reboot(&mut self, protocol: u32) -> Result<bool> {
        self.command(&[REBOOT])?;
        if protocol < 3 {
            return Ok(false);
        }
        // The first words of the image are only written now, so an explicit failure matters. Silence or a
        // vanished USB device does not: the board is already starting.
        match self.status("reboot", REPLY) {
            Ok(()) => Ok(true),
            Err(BootloaderError::Timeout(_) | BootloaderError::Port(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }
}

/// MAVLink 1 `COMMAND_LONG` with `MAV_CMD_PREFLIGHT_REBOOT_SHUTDOWN`, asking to stay in the bootloader.
///
/// ArduPilot refuses this while armed.
pub fn reboot_to_bootloader_message(
    sequence: u8,
    source_system: u8,
    source_component: u8,
    target_system: u8,
    target_component: u8,
) -> Vec<u8> {
    const COMMAND_LONG: u8 = 76;
    const CRC_EXTRA: u8 = 152;
    const PREFLIGHT_REBOOT_SHUTDOWN: u16 = 246;
    const STAY_IN_BOOTLOADER: f32 = 3.0;
    let mut payload = Vec::with_capacity(33);
    payload.extend_from_slice(&STAY_IN_BOOTLOADER.to_le_bytes());
    payload.extend_from_slice(&[0; 24]);
    payload.extend_from_slice(&PREFLIGHT_REBOOT_SHUTDOWN.to_le_bytes());
    payload.extend_from_slice(&[target_system, target_component, 0]);
    let mut message = vec![
        0xfe,
        payload.len() as u8,
        sequence,
        source_system,
        source_component,
        COMMAND_LONG,
    ];
    message.extend_from_slice(&payload);
    let mut crc = 0xffffu16;
    for &byte in message[1..].iter().chain([&CRC_EXTRA]) {
        let mut t = byte ^ (crc as u8);
        t ^= t << 4;
        let t = u16::from(t);
        crc = (crc >> 8) ^ (t << 8) ^ (t << 3) ^ (t >> 4);
    }
    message.extend_from_slice(&crc.to_le_bytes());
    message
}

/// Ask a running autopilot to restart into its bootloader, by MAVLink and then by PX4 shell commands, exactly
/// as `uploader.py` does. There is no reply; the USB device disconnects.
pub fn request_bootloader<T: Transport>(port: &mut T, target_system: Option<u8>) -> io::Result<()> {
    match target_system {
        Some(id) => port.write_all(&reboot_to_bootloader_message(0, 255, 0, id, 1))?,
        None => {
            port.write_all(&reboot_to_bootloader_message(0x72, 255, 0, 1, 0))?;
            port.write_all(&reboot_to_bootloader_message(0x45, 255, 0, 0, 0))?;
        }
    }
    port.write_all(b"\r\r\rreboot -b\n\r\r\rreboot\n")
}

/// Access to the serial ports of a machine. [`SystemPorts`] is the real one; [`crate::sim`] has another.
pub trait PortHost {
    fn list(&mut self) -> Vec<PortInfo>;
    fn open(&mut self, path: &Path, baud: u32) -> io::Result<Box<dyn Transport + Send>>;
    fn now(&self) -> Duration {
        monotonic()
    }
    fn sleep(&mut self, time: Duration) {
        std::thread::sleep(time);
    }
}

/// The serial ports of this computer.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemPorts;

impl PortHost for SystemPorts {
    fn list(&mut self) -> Vec<PortInfo> {
        ports::list()
    }
    fn open(&mut self, path: &Path, baud: u32) -> io::Result<Box<dyn Transport + Send>> {
        Ok(Box::new(SerialPort::open(path, baud)?))
    }
}

/// Which board to look for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// The board on this port, followed through its reboot even if the port name changes.
    Port(PathBuf),
    /// The next autopilot or bootloader to be plugged in.
    NextPlugged,
}

#[derive(Clone, Debug)]
pub struct FindOptions {
    /// Give up after this long.
    pub timeout: Duration,
    pub bootloader_baud: u32,
    /// Speeds to try for the reboot request. USB ports ignore the speed.
    pub autopilot_bauds: Vec<u32>,
    /// MAVLink system id to reboot; by default the message goes to system 1 and to everyone on the port.
    pub target_system: Option<u8>,
    /// Allow ports that are not recognised as a USB autopilot, such as an FTDI adapter or a board UART.
    /// Leave this off otherwise: through a telemetry radio the request would reboot a vehicle far away.
    pub allow_unrecognised_port: bool,
}

impl Default for FindOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(30),
            bootloader_baud: 115_200,
            autopilot_bauds: vec![57_600, 115_200],
            target_system: None,
            allow_unrecognised_port: false,
        }
    }
}

/// Recognises the same board after it re-enumerated.
struct Identity {
    path: PathBuf,
    usb_path: Option<String>,
    usb_serial: Option<String>,
}

impl Identity {
    fn matches(&self, port: &PortInfo) -> bool {
        match &self.usb_path {
            None => port.path == self.path,
            Some(usb_path) => {
                port.usb_path.as_ref() == Some(usb_path)
                    || (self.usb_serial.is_some() && port.usb_serial == self.usb_serial)
            }
        }
    }
}

pub type AnyBootloader = Bootloader<Box<dyn Transport + Send>>;

/// Get a board into its bootloader and connect to it.
///
/// If the port already answers as a bootloader it is used as is. Otherwise the autopilot is asked to reboot and
/// the same USB device, by position or serial number, is waited for. Other devices are never touched.
pub fn find_bootloader(
    host: &mut dyn PortHost,
    target: &Target,
    options: &FindOptions,
    progress: ProgressFn,
    cancel: &CancelToken,
) -> Result<(AnyBootloader, PortInfo)> {
    let start = host.now();
    let deadline = start + options.timeout;
    let initial = host.list();
    let recognised = |p: &PortInfo| matches!(p.kind, PortKind::Autopilot | PortKind::Bootloader);
    let identity = match target {
        Target::NextPlugged => None,
        Target::Port(path) => {
            let path = resolve(path, &initial);
            let port = initial.iter().find(|p| p.path == path);
            if !options.allow_unrecognised_port && !port.is_none_or(recognised) {
                return Err(BootloaderError::NotAnAutopilot { path });
            }
            if port.is_none() && !options.allow_unrecognised_port {
                let message = format!("{} does not exist", path.display());
                return Err(io::Error::new(io::ErrorKind::NotFound, message).into());
            }
            Some(Identity {
                usb_path: port.and_then(|p| p.usb_path.clone()),
                usb_serial: port.and_then(|p| p.usb_serial.clone()),
                path,
            })
        }
    };
    report(progress, Stage::Connecting, 0.0, 1.0);
    // Ports that were already there and must be ignored when waiting for a new one.
    let mut old: Vec<PathBuf> = initial.iter().map(|p| p.path.clone()).collect();
    let mut bauds = options
        .autopilot_bauds
        .iter()
        .cycle()
        .take(options.autopilot_bauds.len() * 3);
    let mut next_request = start;
    let mut open_error = None;
    loop {
        let present = host.list();
        old.retain(|path| present.iter().any(|p| &p.path == path));
        let mut candidates: Vec<PortInfo> = present
            .into_iter()
            .filter(|p| match &identity {
                Some(identity) => identity.matches(p),
                None => recognised(p) && !old.contains(&p.path),
            })
            .collect();
        // Composite devices have several ports; the first is the one that speaks the protocol.
        candidates.sort_by_key(|p| p.usb_interface);
        for port in candidates {
            if cancel.is_cancelled() {
                return Err(BootloaderError::Cancelled);
            }
            let mut transport = match host.open(&port.path, options.bootloader_baud) {
                Ok(t) => t,
                Err(e) => {
                    // Normal for a moment after plugging in, before udev sets permissions.
                    open_error = Some(e);
                    continue;
                }
            };
            open_error = None;
            match Bootloader::identify(&mut transport) {
                Ok(info) => {
                    report(progress, Stage::Connecting, 1.0, 1.0);
                    return Ok((
                        Bootloader {
                            port: transport,
                            info,
                        },
                        port,
                    ));
                }
                Err(e @ BootloaderError::UnsupportedProtocol(_)) => return Err(e),
                Err(_) => {}
            }
            // A port already marked as bootloader needs no reboot, only patience.
            if port.kind == PortKind::Bootloader || host.now() < next_request {
                continue;
            }
            if let Some(&baud) = bauds.next() {
                let _ = transport
                    .set_baud(baud)
                    .and_then(|()| request_bootloader(&mut transport, options.target_system))
                    .and_then(|()| transport.set_baud(options.bootloader_baud));
                next_request = host.now() + Duration::from_secs(1);
                // The device needs a moment to disconnect before the port may be closed and reopened.
                host.sleep(Duration::from_millis(250));
                drop(transport);
                host.sleep(Duration::from_millis(300));
            }
        }
        if cancel.is_cancelled() {
            return Err(BootloaderError::Cancelled);
        }
        let now = host.now();
        if now >= deadline {
            return Err(open_error.map_or(BootloaderError::NotFound, BootloaderError::Port));
        }
        let elapsed = now.saturating_sub(start).as_secs_f64();
        report(
            progress,
            Stage::WaitingForBootloader,
            elapsed,
            options.timeout.as_secs_f64(),
        );
        // The bootloader waits only about five seconds before starting the firmware, so look often.
        host.sleep(Duration::from_millis(50));
    }
}

/// Turn a `/dev/serial/by-id` link into the device path used in port lists.
fn resolve(path: &Path, ports: &[PortInfo]) -> PathBuf {
    ports
        .iter()
        .find(|p| p.path == path || p.by_id.as_deref() == Some(path))
        .map(|p| p.path.clone())
        .or_else(|| std::fs::canonicalize(path).ok())
        .unwrap_or_else(|| path.to_path_buf())
}

/// Find the board, check it, and upload `apj`.
pub fn flash(
    host: &mut dyn PortHost,
    target: &Target,
    apj: &Apj,
    find: &FindOptions,
    upload: &UploadOptions,
    progress: ProgressFn,
    cancel: &CancelToken,
) -> Result<UploadReport, FlashError> {
    let (mut bootloader, _) =
        find_bootloader(host, target, find, progress, cancel).map_err(FlashError::unchanged)?;
    bootloader.upload(apj, upload, progress, cancel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mavlink_bytes_match_uploader_py() {
        let id1 = b"\xfe\x21\x72\xff\x00\x4c\x00\x00\x40\x40\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\xf6\x00\x01\x00\x00\x53\x6b";
        let id0 = b"\xfe\x21\x45\xff\x00\x4c\x00\x00\x40\x40\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\xf6\x00\x00\x00\x00\xcc\x37";
        assert_eq!(reboot_to_bootloader_message(0x72, 255, 0, 1, 0), id1);
        assert_eq!(reboot_to_bootloader_message(0x45, 255, 0, 0, 0), id0);
    }

    #[test]
    fn crc_matches_uploader_py() {
        // Values from the crc32() function in uploader.py.
        fn reference(data: &[u8]) -> u32 {
            data.iter().fold(0u32, |mut state, &b| {
                state ^= u32::from(b);
                for _ in 0..8 {
                    state = if state & 1 != 0 {
                        (state >> 1) ^ 0xedb8_8320
                    } else {
                        state >> 1
                    };
                }
                state
            })
        }
        assert_eq!(
            reference(&[1]),
            0x7707_3096,
            "second entry of the table in uploader.py"
        );
        let data: Vec<u8> = (0..1000u32).map(|i| (i * 7) as u8).collect();
        assert_eq!(flash_crc(&data, 0), reference(&data));
        let mut long = data.clone();
        long.resize(10_000, 0xff);
        assert_eq!(flash_crc(&data, 10_000), reference(&long));
    }

    #[test]
    fn compatibility() {
        assert!(board_compatible(140, 140) && board_compatible(33, 9));
        assert!(!board_compatible(9, 33) && !board_compatible(140, 9));
    }
}
