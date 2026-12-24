//! ArduPilot log reading and analysis for Typhon.
//!
//! * [`DataflashLog`] reads `.bin` and text `.log` dataflash logs: message types, series, parameters, modes, events,
//!   GPS track, CSV export.
//! * [`DataflashLog::eval`] computes expression series such as `ATT.Roll-ATT.DesRoll`.
//! * [`DataflashLog::analyze`] runs the automatic checks.
//! * [`DataflashLog::gyro_spectrum`] gives gyro power spectra for notch filter tuning.
//! * [`Tlog`] walks the frames of a MAVLink telemetry log.
//!
//! Times are seconds since autopilot boot (`TimeUS / 1e6`) unless stated otherwise. All input is treated as hostile:
//! damaged logs give fewer messages and a count of skipped bytes, never a panic.
#![forbid(unsafe_code)]

mod analysis;
mod csv;
mod dataflash;
mod error;
mod expr;
mod fft;
mod format;
mod info;
mod names;
mod series;
mod tlog;

pub use analysis::{CheckResult, Evidence, Status};
pub use dataflash::{DataflashLog, FieldInfo, LogKind, MessageInfo, Row, SkippedRange};
pub use error::{Error, Result};
pub use expr::Expression;
pub use fft::{GyroSource, Peak, Spectrum, SpectrumOptions};
pub use format::Value;
pub use info::{Event, LogError, ModeChange, Param, ParamChange, TextMessage, TrackPoint};
pub use names::{
    error_code_name, error_subsystem_name, event_name, mode_name, mode_reason_name, Vehicle,
};
pub use series::{decimate_min_max, decimate_range, interpolate, Sample};
pub use tlog::{Tlog, TlogIter, TlogRecord};
