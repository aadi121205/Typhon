//! Simulated hardware: a flight controller with the ArduPilot bootloader, and a pair of SiK radios with their
//! bootloader.
//!
//! Both run on simulated time, so waits and timeouts cost nothing. They exist for tests and for trying the
//! upload and radio screens without risking real hardware.

use crate::bootloader::{flash_crc, proto::*, reboot_to_bootloader_message, PortHost};
use crate::manifest::UsbId;
use crate::ports::{PortInfo, PortKind};
use crate::sik::Side;
use crate::transport::Transport;
use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

const MS: Duration = Duration::from_millis(1);

/// Bytes on their way to the host, each with its arrival time.
#[derive(Debug, Default)]
struct Wire {
    now: Duration,
    out: VecDeque<(Duration, u8)>,
}

impl Wire {
    fn send(&mut self, delay: Duration, bytes: &[u8]) {
        let at = self
            .out
            .back()
            .map_or(Duration::ZERO, |b| b.0)
            .max(self.now + delay);
        self.out.extend(bytes.iter().map(|&b| (at, b)));
    }
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> usize {
        match self.out.front() {
            Some(&(at, _)) if at <= self.now + timeout => self.now = self.now.max(at),
            _ => {
                self.now += timeout;
                return 0;
            }
        }
        let mut n = 0;
        while n < buf.len() && self.out.front().is_some_and(|b| b.0 <= self.now) {
            buf[n] = self.out.pop_front().map_or(0, |b| b.1);
            n += 1;
        }
        n
    }
    fn clear(&mut self) {
        let now = self.now;
        self.out.retain(|b| b.0 > now);
    }
}

/// Something that goes wrong during an upload. Block counts refer to internal flash writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The answer to block `n` never arrives.
    SilentAtBlock(usize),
    /// The answer to block `n` starts with a wrong byte.
    LoseSyncAtBlock(usize),
    /// The board reports that writing block `n` failed.
    FailAtBlock(usize),
    /// The USB cable is pulled at block `n`.
    UnplugAtBlock(usize),
    /// The byte at this offset is stored wrongly.
    CorruptByte(usize),
    /// The same, in external flash.
    CorruptExternalByte(usize),
    EraseFails,
    EraseHangs,
    /// The board refuses to erase and changes nothing.
    EraseRefused,
    ExternalEraseFails,
    /// USB disconnects before the final acknowledgement is seen.
    UnplugAtReboot,
    /// Storing the withheld first words fails at reboot.
    RebootFails,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Running its firmware.
    Autopilot,
    Bootloader,
}

/// State of the simulated board. Fields may be changed at any time.
#[derive(Debug)]
pub struct Board {
    pub mode: Mode,
    pub board_id: u32,
    pub protocol: u32,
    pub flash: Vec<u8>,
    pub external_flash: Vec<u8>,
    pub fault: Option<Fault>,
    /// Whether the running firmware obeys the reboot request. An armed vehicle does not.
    pub accepts_reboot: bool,
    pub plugged_in: bool,
    pub boot_delay: Option<u8>,
    pub erase_count: usize,
    wire: Wire,
    input: Vec<u8>,
    synced: bool,
    asked: u32,
    address: usize,
    ext_address: usize,
    read_address: usize,
    blocks: usize,
    /// First words of the image, kept back until the final reboot as the real bootloader does.
    first_words: Vec<u8>,
    /// Increases whenever USB re-enumerates, which invalidates open ports.
    generation: u32,
    back_at: Duration,
}

/// Bytes the bootloader withholds until reboot.
const LEAD: usize = 32;

impl Board {
    /// Whether the board has firmware that would start.
    pub fn bootable(&self) -> bool {
        self.flash.iter().take(LEAD).any(|&b| b != 0xff)
    }

    fn reply(&mut self, status: u8) {
        self.wire.send(MS, &[INSYNC, status]);
    }

    fn enumerate(&mut self, mode: Mode) {
        self.mode = mode;
        self.generation += 1;
        self.back_at = self.wire.now + Duration::from_millis(1500);
        self.input.clear();
        self.wire.out.clear();
        (self.synced, self.asked) = (false, 0);
    }

    fn ready_to_write(&self) -> bool {
        self.synced && self.asked & 0b1011 == 0b1011
    }

    fn receive(&mut self, data: &[u8]) {
        self.input.extend_from_slice(data);
        match self.mode {
            Mode::Autopilot => {
                let wanted = [
                    reboot_to_bootloader_message(0x72, 255, 0, 1, 0),
                    reboot_to_bootloader_message(0, 255, 0, 1, 1),
                ];
                let asked = wanted
                    .iter()
                    .any(|m| self.input.windows(m.len()).any(|w| w == m));
                if asked && self.accepts_reboot {
                    self.enumerate(Mode::Bootloader);
                }
                self.input.clear();
            }
            Mode::Bootloader => while self.command() {},
        }
    }

    /// Execute one complete command from the input. Returns false when more bytes are needed.
    fn command(&mut self) -> bool {
        let Some(&command) = self.input.first() else {
            return false;
        };
        let length = match command {
            GET_DEVICE | READ_MULTI | SET_BOOT_DELAY => 3,
            GET_OTP | GET_SN | EXTF_ERASE | EXTF_GET_CRC | SET_BAUD => 6,
            PROG_MULTI | EXTF_PROG_MULTI => match self.input.get(1) {
                Some(&n) => 3 + usize::from(n),
                None => return false,
            },
            GET_SYNC | CHIP_ERASE | CHIP_FULL_ERASE | CHIP_VERIFY | GET_CRC | GET_CHIP
            | GET_CHIP_DES | GET_SOFTWARE | REBOOT => 2,
            // Unknown bytes are ignored.
            _ => {
                self.input.remove(0);
                return true;
            }
        };
        if self.input.len() < length {
            return false;
        }
        let frame: Vec<u8> = self.input.drain(..length).collect();
        if frame[length - 1] != EOC {
            self.reply(INVALID);
            return true;
        }
        let argument = &frame[1..length - 1];
        let word = argument.try_into().map(u32::from_le_bytes).unwrap_or(0);
        match self.execute(command, argument, word) {
            Some(status) => self.reply(status),
            None => return false,
        }
        true
    }

    /// Returns the status to send, or `None` if the answer has been dealt with.
    fn execute(&mut self, command: u8, argument: &[u8], word: u32) -> Option<u8> {
        let writes = matches!(
            command,
            CHIP_ERASE | CHIP_FULL_ERASE | PROG_MULTI | EXTF_ERASE | EXTF_PROG_MULTI | SET_BAUD
        );
        if writes && !self.ready_to_write() {
            return Some(INVALID);
        }
        match command {
            GET_SYNC => self.synced = true,
            GET_DEVICE => {
                let value = match argument[0] {
                    INFO_BL_REV => self.protocol,
                    INFO_BOARD_ID => self.board_id,
                    INFO_BOARD_REV => 0,
                    INFO_FLASH_SIZE => self.flash.len() as u32,
                    INFO_EXTF_SIZE if self.protocol >= 5 => self.external_flash.len() as u32,
                    _ => return Some(INVALID),
                };
                self.asked |= 1 << (argument[0] - 1);
                self.read_address = 0;
                self.wire.send(MS, &value.to_le_bytes());
            }
            GET_OTP if self.protocol >= 4 => self.wire.send(MS, &[0xff; 4]),
            GET_SN if self.protocol >= 4 => self.wire.send(MS, &(0x1122_3300 + word).to_le_bytes()),
            GET_CHIP if self.protocol >= 5 => self.wire.send(MS, &0x2003_6450u32.to_le_bytes()),
            GET_CHIP_DES if self.protocol >= 5 => {
                self.wire.send(MS, &15u32.to_le_bytes());
                self.wire.send(MS, b"STM32H7[4|5]x,V");
            }
            // GET_SOFTWARE is missing, as on many boards.
            CHIP_ERASE | CHIP_FULL_ERASE => {
                match self.fault {
                    Some(Fault::EraseRefused) => return Some(INVALID),
                    Some(Fault::EraseHangs) => {
                        self.flash.fill(0xff);
                        return None;
                    }
                    _ => {}
                }
                self.erase_count += 1;
                self.flash.fill(0xff);
                (self.address, self.blocks) = (0, 0);
                self.first_words.clear();
                let status = if self.fault == Some(Fault::EraseFails) {
                    FAILED
                } else {
                    OK
                };
                self.wire.send(Duration::from_secs(6), &[INSYNC, status]);
                return None;
            }
            PROG_MULTI => {
                let block = self.blocks;
                self.blocks += 1;
                if !argument[0].is_multiple_of(4)
                    || self.address + usize::from(argument[0]) > self.flash.len()
                {
                    return Some(INVALID);
                }
                match self.fault {
                    Some(Fault::SilentAtBlock(n)) if n == block => return None,
                    Some(Fault::FailAtBlock(n)) if n == block => return Some(FAILED),
                    Some(Fault::LoseSyncAtBlock(n)) if n == block => {
                        self.wire.send(MS, &[0x55, OK]);
                        return None;
                    }
                    Some(Fault::UnplugAtBlock(n)) if n == block => {
                        self.plugged_in = false;
                        return None;
                    }
                    _ => {}
                }
                for &byte in &argument[1..] {
                    let mut byte = byte;
                    if self.fault == Some(Fault::CorruptByte(self.address)) {
                        byte ^= 1;
                    }
                    if self.address < LEAD {
                        self.first_words.push(byte);
                    } else {
                        self.flash[self.address] = byte;
                    }
                    self.address += 1;
                }
            }
            GET_CRC if self.protocol >= 3 => {
                let mut image = self.flash.clone();
                image[..self.first_words.len()].copy_from_slice(&self.first_words);
                self.wire
                    .send(800 * MS, &flash_crc(&image, 0).to_le_bytes());
            }
            CHIP_VERIFY if self.protocol == 2 => self.read_address = 0,
            READ_MULTI if self.protocol == 2 => {
                let end = (self.read_address + usize::from(argument[0])).min(self.flash.len());
                let mut data = self.flash[self.read_address..end].to_vec();
                for (i, byte) in data.iter_mut().enumerate() {
                    if let Some(&first) = self.first_words.get(self.read_address + i) {
                        *byte = first;
                    }
                }
                self.read_address = end;
                self.wire.send(MS, &data);
            }
            EXTF_ERASE => {
                if word as usize > self.external_flash.len() || word == 0 {
                    return Some(INVALID);
                }
                self.reply(OK);
                self.ext_address = 0;
                self.wire.send(MS, &[0]);
                let sectors = (word as usize).div_ceil(65_536);
                for sector in 0..sectors {
                    let percent = (sector * 65_536 * 100 / word as usize) as u8;
                    self.wire.send(200 * MS, &[percent, percent]);
                    if self.fault == Some(Fault::ExternalEraseFails) {
                        self.reply(FAILED);
                        return None;
                    }
                }
                self.external_flash.fill(0xff);
                self.wire.send(MS, &[100]);
            }
            EXTF_PROG_MULTI => {
                if self.ext_address + argument.len() - 1 > self.external_flash.len() {
                    return Some(INVALID);
                }
                for &byte in &argument[1..] {
                    let bad = self.fault == Some(Fault::CorruptExternalByte(self.ext_address));
                    self.external_flash[self.ext_address] = byte ^ u8::from(bad);
                    self.ext_address += 1;
                }
            }
            EXTF_GET_CRC if self.protocol >= 5 => {
                let Some(data) = self.external_flash.get(..word as usize) else {
                    return Some(INVALID);
                };
                let crc = flash_crc(data, 0);
                self.wire.send(3000 * MS, &crc.to_le_bytes());
            }
            SET_BOOT_DELAY => self.boot_delay = Some(argument[0]),
            SET_BAUD => {}
            REBOOT => {
                if self.fault == Some(Fault::RebootFails) {
                    return Some(FAILED);
                }
                let n = self.first_words.len();
                self.flash[..n].copy_from_slice(&self.first_words);
                self.first_words.clear();
                if self.fault == Some(Fault::UnplugAtReboot) {
                    self.enumerate(Mode::Autopilot);
                    return None;
                }
                self.mode = Mode::Autopilot;
                return Some(OK);
            }
            _ => return Some(INVALID),
        }
        Some(OK)
    }
}

/// A simulated flight controller. Clones share the same board.
#[derive(Clone, Debug)]
pub struct SimBoard(Arc<Mutex<Board>>);

impl SimBoard {
    /// A board with 128 KB of internal flash and no external flash, running firmware.
    pub fn new(board_id: u32) -> Self {
        Self(Arc::new(Mutex::new(Board {
            mode: Mode::Autopilot,
            board_id,
            protocol: 5,
            flash: vec![0xaa; 128 * 1024],
            external_flash: Vec::new(),
            fault: None,
            accepts_reboot: true,
            plugged_in: true,
            boot_delay: None,
            erase_count: 0,
            wire: Wire::default(),
            input: Vec::new(),
            synced: false,
            asked: 0,
            address: 0,
            ext_address: 0,
            read_address: 0,
            blocks: 0,
            first_words: Vec::new(),
            generation: 0,
            back_at: Duration::ZERO,
        })))
    }

    /// Look at or change the board. Do not call into the board's port while holding this.
    pub fn state(&self) -> MutexGuard<'_, Board> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Open its serial port directly.
    pub fn port(&self) -> SimPort {
        let generation = self.state().generation;
        SimPort {
            board: self.clone(),
            generation,
        }
    }
}

fn unplugged() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "the device was unplugged")
}

/// An open port of a [`SimBoard`]. It stops working when the board re-enumerates.
#[derive(Debug)]
pub struct SimPort {
    board: SimBoard,
    generation: u32,
}

impl SimPort {
    fn board(&self) -> io::Result<MutexGuard<'_, Board>> {
        let board = self.board.state();
        if !board.plugged_in || board.generation != self.generation {
            return Err(unplugged());
        }
        Ok(board)
    }
}

impl Transport for SimPort {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let mut board = self.board()?;
        if board.mode == Mode::Autopilot && board.wire.out.is_empty() {
            // A running autopilot sends telemetry.
            board
                .wire
                .send(100 * MS, &[0xfd, 9, 0, 0, 1, 1, 1, 0, 0, 0]);
        }
        Ok(board.wire.read(buf, timeout))
    }
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.board()?.receive(data);
        Ok(())
    }
    fn clear_input(&mut self) -> io::Result<()> {
        self.board()?.wire.clear();
        Ok(())
    }
    fn set_baud(&mut self, _: u32) -> io::Result<()> {
        self.board().map(|_| ())
    }
    fn now(&self) -> Duration {
        self.board.state().wire.now
    }
    fn sleep(&mut self, time: Duration) {
        self.board.state().wire.now += time;
    }
}

/// A simulated computer with one flight controller attached and, optionally, other ports.
#[derive(Debug)]
pub struct SimHost {
    pub board: SimBoard,
    /// Ports of other devices. Opening one is recorded in `opened_others` and fails.
    pub others: Vec<PortInfo>,
    pub opened_others: usize,
    /// When the board is first plugged in.
    pub plug_in_at: Duration,
}

impl SimHost {
    pub fn new(board: SimBoard) -> Self {
        Self {
            board,
            others: Vec::new(),
            opened_others: 0,
            plug_in_at: Duration::ZERO,
        }
    }
}

impl PortHost for SimHost {
    fn list(&mut self) -> Vec<PortInfo> {
        let board = self.board.state();
        let mut ports = self.others.clone();
        if board.plugged_in && board.wire.now >= board.back_at.max(self.plug_in_at) {
            // Linux often gives the re-enumerated device the next free number.
            let mut port = PortInfo::new(format!("/dev/ttyACM{}", board.generation));
            port.usb = Some(UsbId {
                vid: 0x1209,
                pid: 0x5741,
            });
            port.usb_path = Some("1-2".into());
            port.usb_serial = Some("2A0032000A51".into());
            let bootloader = board.mode == Mode::Bootloader;
            port.product = Some(
                if bootloader {
                    "SimBoard-BL"
                } else {
                    "SimBoard"
                }
                .into(),
            );
            port.kind = if bootloader {
                PortKind::Bootloader
            } else {
                PortKind::Autopilot
            };
            ports.push(port);
        }
        ports
    }

    fn open(&mut self, path: &Path, _: u32) -> io::Result<Box<dyn Transport + Send>> {
        if self.others.iter().any(|p| p.path == path) {
            self.opened_others += 1;
            return Err(io::Error::other("not the simulated board"));
        }
        Ok(Box::new(self.board.port()))
    }
    fn now(&self) -> Duration {
        self.board.state().wire.now
    }
    fn sleep(&mut self, time: Duration) {
        self.board.state().wire.now += time;
    }
}

/// State of one simulated radio.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RadioState {
    /// Values in use and shown by `ATI5`, by register number.
    pub registers: Vec<(String, u32)>,
    /// Values in EEPROM, loaded at power-on.
    pub saved: Vec<(String, u32)>,
    pub reboots: usize,
    /// AES key as hex digits, in use and in EEPROM.
    pub key: String,
    pub saved_key: String,
}

impl Default for RadioState {
    fn default() -> Self {
        let registers: Vec<(String, u32)> = [
            ("FORMAT", 25),
            ("SERIAL_SPEED", 57),
            ("AIR_SPEED", 64),
            ("NETID", 25),
            ("TXPOWER", 20),
            ("ECC", 0),
            ("MAVLINK", 1),
            ("OPPRESEND", 0),
            ("MIN_FREQ", 915_000),
            ("MAX_FREQ", 928_000),
            ("NUM_CHANNELS", 50),
            ("DUTY_CYCLE", 100),
            ("LBT_RSSI", 0),
            ("MANCHESTER", 0),
            ("RTSCTS", 0),
            ("MAX_WINDOW", 131),
        ]
        .map(|(n, v)| (n.to_string(), v))
        .to_vec();
        Self {
            saved: registers.clone(),
            registers,
            reboots: 0,
            key: DEFAULT_KEY.into(),
            saved_key: DEFAULT_KEY.into(),
        }
    }
}

const DEFAULT_KEY: &str = "0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF";
/// Where the SiK bootloader looks for the mark of a complete firmware.
const SIGNATURE: usize = 0xf7fe;

/// Something that goes wrong in the radio bootloader. Blocks count writes since the last erase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RadioFault {
    /// Power is lost at block `n`. Set `plugged_in` again to reconnect.
    PowerLossAtBlock(usize),
    /// The answer to block `n` never arrives.
    SilentAtBlock(usize),
    /// The byte at this address is stored wrongly.
    CorruptByte(u32),
    EraseFails,
    /// `AT&UPDATE` is ignored.
    NoBootloader,
}

/// The bootloader side of a simulated radio.
#[derive(Debug)]
pub struct RadioBoot {
    /// Waiting for firmware rather than running it.
    pub active: bool,
    /// Four banks of 64 KiB.
    pub flash: Vec<u8>,
    pub fault: Option<RadioFault>,
    pub erases: usize,
    blocks: usize,
    address: usize,
    input: Vec<u8>,
}

/// State of a simulated radio pair, seen from the local one.
#[derive(Debug)]
pub struct Radios {
    pub local: RadioState,
    /// `None` when no remote radio is in range.
    pub remote: Option<RadioState>,
    /// Speed of the local radio's serial port.
    pub baud: u32,
    /// Prefix lines with `[1] ` like RFD900 multipoint firmware.
    pub multipoint: bool,
    /// Register whose writes are acknowledged but have no effect.
    pub stuck_register: Option<(Side, usize)>,
    /// Commands received, in order.
    pub commands: Vec<String>,
    /// Answers to `ATI`, `ATI2` and `ATI3`.
    pub version: String,
    pub board: u8,
    pub frequency: u8,
    /// RSSI, remote RSSI, noise and remote noise reported by `ATI7`.
    pub link: [u32; 4],
    /// The `AT&T=RSSI` stream is on.
    pub reporting: bool,
    /// A command that gets no answer.
    pub ignored: Option<String>,
    pub plugged_in: bool,
    pub boot: RadioBoot,
    command_mode: bool,
    host_baud: u32,
    wire: Wire,
    line: Vec<u8>,
    last_byte: Duration,
}

/// A simulated SiK radio on a serial port. Clones share the same radio.
#[derive(Clone, Debug)]
pub struct SimRadio(Arc<Mutex<Radios>>);

impl Default for SimRadio {
    fn default() -> Self {
        Self::new()
    }
}

impl SimRadio {
    /// Two linked radios with factory settings.
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new(Radios {
            local: RadioState::default(),
            remote: Some(RadioState::default()),
            baud: 57_600,
            multipoint: false,
            stuck_register: None,
            commands: Vec::new(),
            version: "SiK 2.2 on HM-TRP".into(),
            board: 0x4e,
            frequency: 0x91,
            link: [200, 190, 40, 45],
            reporting: false,
            ignored: None,
            plugged_in: true,
            boot: RadioBoot {
                active: false,
                flash: {
                    let mut flash = vec![0xff; 0x4_0000];
                    flash[SIGNATURE..SIGNATURE + 2].copy_from_slice(&[0x3d, 0xc2]);
                    flash
                },
                fault: None,
                erases: 0,
                blocks: 0,
                address: 0,
                input: Vec::new(),
            },
            command_mode: false,
            host_baud: 57_600,
            wire: Wire::default(),
            line: Vec::new(),
            last_byte: Duration::ZERO,
        })))
    }
    pub fn state(&self) -> MutexGuard<'_, Radios> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Give both radios firmware with AES support.
    pub fn with_encryption(self) -> Self {
        self.add_register("ENCRYPTION_LEVEL", 0, 0);
        self
    }

    /// Add a setting to both radios.
    pub fn add_register(&self, name: &str, local: u32, remote: u32) {
        let mut radios = self.state();
        let radios = &mut *radios;
        let both = [
            (Some(&mut radios.local), local),
            (radios.remote.as_mut(), remote),
        ];
        for (radio, value) in both {
            if let Some(radio) = radio {
                radio.registers.push((name.into(), value));
                radio.saved.push((name.into(), value));
            }
        }
    }
}

/// A small firmware image in Intel HEX that the simulated bootloader accepts, of about `len` bytes. With
/// `banked`, part of it lies in the second bank.
pub fn radio_firmware(len: usize, banked: bool) -> String {
    use crate::ihex::record;
    let mut out = Vec::new();
    let data: Vec<u8> = (0..len.min(0x6000)).map(|i| (i % 251) as u8).collect();
    for (i, line) in data.chunks(16).enumerate() {
        out.push(record((0x400 + i * 16) as u16, 0, line));
    }
    out.push(record(SIGNATURE as u16, 0, &[0x3d, 0xc2]));
    if banked {
        out.push(record(0, 4, &[0, 1]));
        out.push(record(0x8000, 0, &data[..data.len().min(64)]));
    }
    out.push(record(0, 1, &[]));
    out.join("\n") + "\n"
}

impl Radios {
    pub fn in_command_mode(&self) -> bool {
        self.command_mode
    }

    fn boot_receive(&mut self, data: &[u8]) {
        use crate::sik_boot::proto::*;
        if self.host_baud != crate::sik_boot::BOOT_BAUD {
            return;
        }
        let banked = self.board & 0x80 != 0;
        self.boot.input.extend_from_slice(data);
        loop {
            let Some(&command) = self.boot.input.first() else {
                return;
            };
            let length = match command {
                GET_SYNC | GET_DEVICE | CHIP_ERASE => 2,
                LOAD_ADDRESS => 4 + usize::from(banked),
                READ_MULTI => 3,
                PROG_MULTI => match self.boot.input.get(1) {
                    Some(&n) => 3 + usize::from(n),
                    None => return,
                },
                // The reference uploader sends no end mark after it.
                REBOOT => 1,
                _ => {
                    self.boot.input.remove(0);
                    continue;
                }
            };
            if self.boot.input.len() < length {
                return;
            }
            let frame: Vec<u8> = self.boot.input.drain(..length).collect();
            if command != REBOOT && frame[length - 1] != EOC {
                continue;
            }
            match command {
                GET_DEVICE => {
                    let id = [self.board, self.frequency];
                    self.wire.send(MS, &id);
                }
                CHIP_ERASE => {
                    if self.boot.fault == Some(RadioFault::EraseFails) {
                        continue;
                    }
                    self.boot.flash[0x400..0xf800].fill(0xff);
                    self.boot.flash[0x1_0000..].fill(0xff);
                    self.boot.erases += 1;
                    self.boot.blocks = 0;
                    self.wire.send(500 * MS, &[INSYNC, OK]);
                    continue;
                }
                LOAD_ADDRESS => {
                    let bank = if banked { frame[3] } else { 0 };
                    self.boot.address =
                        u32::from_le_bytes([frame[1], frame[2], bank, 0]) as usize;
                }
                PROG_MULTI => {
                    let block = self.boot.blocks;
                    self.boot.blocks += 1;
                    match self.boot.fault {
                        Some(RadioFault::PowerLossAtBlock(n)) if n == block => {
                            self.plugged_in = false;
                            self.boot.input.clear();
                            self.wire.out.clear();
                            return;
                        }
                        Some(RadioFault::SilentAtBlock(n)) if n == block => continue,
                        _ => {}
                    }
                    for &byte in &frame[2..length - 1] {
                        let bad = self.boot.fault
                            == Some(RadioFault::CorruptByte(self.boot.address as u32));
                        if let Some(cell) = self.boot.flash.get_mut(self.boot.address) {
                            *cell = byte ^ u8::from(bad);
                        }
                        self.boot.address += 1;
                    }
                }
                READ_MULTI => {
                    let end = (self.boot.address + usize::from(frame[1])).min(self.boot.flash.len());
                    let start = self.boot.address.min(end);
                    let data = self.boot.flash[start..end].to_vec();
                    self.boot.address = end;
                    self.wire.send(MS, &data);
                }
                REBOOT => {
                    self.boot.active = self.boot.flash[SIGNATURE..SIGNATURE + 2] != [0x3d, 0xc2];
                    self.boot.input.clear();
                    return;
                }
                _ => {}
            }
            self.wire.send(MS, &[INSYNC, OK]);
        }
    }

    /// One line of `ATI7`, as the given end sees the link.
    fn report(&self, side: Side) -> String {
        let [a, b, c, d] = self.link;
        let [rssi, remote, noise, remote_noise] = match side {
            Side::Local => [a, b, c, d],
            Side::Remote => [b, a, d, c],
        };
        let (remote, remote_noise) = if self.remote.is_some() {
            (remote, remote_noise)
        } else {
            (0, 0)
        };
        format!(
            "L/R RSSI: {rssi}/{remote}  L/R noise: {noise}/{remote_noise} pkts: {}  txe=1 rxe=2 stx=3 srx=4 ecc=5/6 temp=31 dco=0",
            if self.remote.is_some() { 12 } else { 0 }
        )
    }

    fn receive(&mut self, data: &[u8]) {
        if self.boot.active {
            return self.boot_receive(data);
        }
        let quiet = self.wire.now.saturating_sub(self.last_byte);
        self.last_byte = self.wire.now;
        if self.host_baud != self.baud {
            return;
        }
        if !self.command_mode {
            // Entering needs a second of silence on both sides; the later silence is checked by when the
            // answer is delivered.
            if data == b"+++" && quiet >= Duration::from_secs(1) {
                self.command_mode = true;
                self.wire.out.clear();
                self.wire.send(Duration::from_secs(1), b"OK\r\n");
            }
            return;
        }
        self.wire.send(MS, data);
        for &byte in data {
            match byte {
                b'\r' => {
                    let line =
                        String::from_utf8_lossy(&std::mem::take(&mut self.line)).to_uppercase();
                    self.wire.send(MS, b"\n");
                    if !line.is_empty() {
                        self.commands.push(line.clone());
                        self.command(&line);
                    }
                }
                b'\n' => {}
                other => self.line.push(other),
            }
        }
    }

    fn command(&mut self, line: &str) {
        let (remote, rest) = match (line.strip_prefix("AT"), line.strip_prefix("RT")) {
            (Some(rest), _) => (false, rest),
            (_, Some(rest)) => (true, rest),
            _ => return self.wire.send(MS, b"ERROR\r\n"),
        };
        let side = if remote { Side::Remote } else { Side::Local };
        let delay = if remote { 400 * MS } else { 2 * MS };
        let radio = if remote {
            self.remote.as_mut()
        } else {
            Some(&mut self.local)
        };
        if radio.is_none() || self.ignored.as_deref() == Some(line) {
            return;
        }
        let prefix = if self.multipoint { "[1] " } else { "" };
        let report = self.report(side);
        match rest {
            // None of these is answered.
            "&T" => {
                self.reporting = false;
                return self.wire.out.clear();
            }
            "&T=RSSI" => {
                self.reporting = !self.reporting;
                return;
            }
            "&UPDATE" if !remote => {
                if self.boot.fault != Some(RadioFault::NoBootloader) {
                    self.boot.active = true;
                    self.boot.flash[SIGNATURE..SIGNATURE + 2].fill(0xff);
                    self.boot.input.clear();
                    self.command_mode = false;
                    self.wire.out.clear();
                }
                return;
            }
            _ => {}
        }
        let radio = if remote {
            self.remote.as_mut()
        } else {
            Some(&mut self.local)
        };
        let Some(radio) = radio else { return };
        let level = radio
            .registers
            .iter()
            .find(|r| r.0 == "ENCRYPTION_LEVEL")
            .map(|r| r.1);
        let key_digits = level.map(|l| 16 * (1 + (l as usize & 0xf)));
        let answer = match rest {
            "" => "OK".to_string(),
            "I" | "I0" => format!("{prefix}{}", self.version),
            "I2" => format!("{prefix}{}", self.board),
            "I3" => format!("{prefix}{}", self.frequency),
            "I4" => format!("{prefix}1"),
            "I7" => format!("{prefix}{report}"),
            "&E?" => match key_digits {
                Some(n) => radio.key[..n.min(radio.key.len())].to_string(),
                None => "ERROR".into(),
            },
            "&F" => {
                let defaults = RadioState::default().registers;
                for (i, register) in radio.registers.iter_mut().enumerate().skip(1) {
                    register.1 = defaults.get(i).map_or(0, |d| d.1);
                }
                "OK".into()
            }
            "I5" => {
                let list = radio.registers.iter().enumerate();
                let lines: Vec<_> = list
                    .map(|(i, (name, value))| format!("{prefix}S{i}:{name}={value}"))
                    .collect();
                lines.join("\r\n")
            }
            "&W" => {
                radio.saved = radio.registers.clone();
                radio.saved_key = radio.key.clone();
                "OK".into()
            }
            "Z" => {
                radio.registers = radio.saved.clone();
                radio.key = radio.saved_key.clone();
                radio.reboots += 1;
                if !remote {
                    self.command_mode = false;
                }
                return;
            }
            "O" if !remote => {
                self.command_mode = false;
                return;
            }
            _ if rest.starts_with("&E=") => match key_digits {
                Some(n) if rest.len() >= 3 + n && rest[3..].bytes().all(|b| b.is_ascii_hexdigit()) => {
                    radio.key.replace_range(..n, &rest[3..3 + n]);
                    format!("key len {}\r\nOK", n / 2)
                }
                _ => "ERROR".into(),
            },
            _ => {
                let set = rest.strip_prefix('S').and_then(|r| r.split_once('='));
                let set =
                    set.and_then(|(n, v)| Some((n.parse::<usize>().ok()?, v.parse::<u32>().ok()?)));
                match set.and_then(|(n, v)| Some((n, v, radio.registers.get_mut(n)?))) {
                    Some((n, value, register))
                        if n != 0 && !(register.0 == "TXPOWER" && value > 30) =>
                    {
                        if self.stuck_register != Some((side, n)) {
                            register.1 = value;
                        }
                        "OK".into()
                    }
                    _ => "ERROR".into(),
                }
            }
        };
        self.wire.send(delay, format!("{answer}\r\n").as_bytes());
    }
}

impl Transport for SimRadio {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let mut radio = self.state();
        if !radio.plugged_in {
            return Err(unplugged());
        }
        if radio.reporting && radio.command_mode && radio.wire.out.is_empty() {
            let line = format!("{}\r\n", radio.report(Side::Local));
            radio.wire.send(Duration::from_secs(1), line.as_bytes());
        }
        if !radio.command_mode && !radio.boot.active && radio.wire.out.is_empty() {
            // Telemetry from the vehicle passes through.
            radio.wire.send(50 * MS, &[0xfe, 9, 0, 1, 1, 0, b'O', b'K']);
        }
        Ok(radio.wire.read(buf, timeout))
    }
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        let mut radio = self.state();
        if !radio.plugged_in {
            return Err(unplugged());
        }
        radio.receive(data);
        Ok(())
    }
    fn clear_input(&mut self) -> io::Result<()> {
        self.state().wire.clear();
        Ok(())
    }
    fn set_baud(&mut self, baud: u32) -> io::Result<()> {
        self.state().host_baud = baud;
        Ok(())
    }
    fn now(&self) -> Duration {
        self.state().wire.now
    }
    fn sleep(&mut self, time: Duration) {
        self.state().wire.now += time;
    }
}
