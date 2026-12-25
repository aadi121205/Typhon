//! Firmware and serial hardware support for the Typhon ground station.
//!
//! * [`manifest`]: the list of firmware builds published on `firmware.ardupilot.org`
//! * [`apj`]: `.apj` firmware files, read and downloaded with their sizes checked
//! * [`bootloader`]: upload over the PX4/ArduPilot serial bootloader protocol
//! * [`ports`]: serial ports, what is probably attached to them, and hot-plug events
//! * [`pdef`]: parameter documentation, validation and search
//! * [`sik`]: settings of SiK telemetry radios (3DR, RFD900)
//! * [`sik_tools`]: link reports, backups, presets, checks and encryption keys for those radios
//! * [`sik_boot`]: firmware updates through the SiK bootloader
//! * [`ihex`]: Intel HEX files
//! * [`sim`]: simulated bootloader and radio, for tests and demonstrations without hardware
//!
//! Every call blocks. Run them off the GUI thread and use [`CancelToken`] to stop long ones.

pub mod apj;
pub mod bootloader;
mod error;
pub mod http;
pub mod ihex;
pub mod manifest;
pub mod pdef;
pub mod ports;
pub mod sik;
pub mod sik_boot;
pub mod sik_tools;
pub mod sim;
pub mod transport;

pub use error::Error;
pub use http::Client;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Shared flag that asks a running operation to stop. Clones refer to the same flag.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}
