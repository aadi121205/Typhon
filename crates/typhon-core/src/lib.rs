//! MAVLink links, multi-vehicle state and ArduPilot operations. See docs/ARCHITECTURE.md.
pub mod can;
pub mod config;
pub mod follow;
pub mod frame;
pub mod ftp;
pub mod hub;
pub mod link;
pub mod logs;
pub mod mission;
pub mod modes;
pub mod ntrip;
pub mod params;
pub mod rtkbase;
pub mod scripts;
pub mod sitl;
pub mod state;
pub mod terrain;
pub mod vehicle;

pub use hub::{Event, Frames, Hub, LinkInfo, LinkState, MsgStat, Replay};
pub use frame::Frame;
pub use link::LinkSpec;
pub use mavlink::dialects::ardupilotmega as dialect;
/// Message id of a name such as `RAW_IMU`.
pub fn message_id(name: &str) -> Option<u32> { <dialect::MavMessage as mavlink::Message>::message_id_from_name(name) }
pub use params::Param;
pub use state::{VehicleClass, VehicleId, VehicleState};
pub use typhon_plan::{MissionItem, PlanKind};
pub use vehicle::Vehicle;

#[derive(Debug, Clone, thiserror::Error, PartialEq)]
pub enum Error {
    #[error("{0}: no answer from the vehicle")]
    Timeout(String),
    #[error("{what}{}", if .reason.is_empty() { format!(": {result}") } else { format!(" {result}: {}", .reason.trim_start_matches("PreArm: ").trim_start_matches("Arm: ")) })]
    Rejected { what: String, result: &'static str, reason: String },
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Io(String),
    #[error("cancelled")]
    Cancelled,
}
impl From<std::io::Error> for Error { fn from(e: std::io::Error) -> Self { Error::Io(e.to_string()) } }
pub type Result<T> = std::result::Result<T, Error>;

/// Progress callback: (done, total). Return false to cancel.
pub type Progress<'a> = &'a mut dyn FnMut(u64, u64) -> bool;

pub fn now_us() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as u64).unwrap_or(0) }
