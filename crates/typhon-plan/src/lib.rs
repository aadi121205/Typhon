//! Mission planning without a vehicle or a GUI: items, files, surveys, statistics, checks and terrain.
//!
//! A mission is a `Vec<MissionItem>` laid out as on the vehicle: item 0 is home and item numbers equal indices.

/// How Typhon names itself to map, terrain and firmware servers.
pub const USER_AGENT: &str = "Typhon/0.1 (+https://github.com/aadi121205/Typhon)";

mod archive;
pub mod commands;
pub mod edit;
pub mod fence;
pub mod files;
pub mod geo;
pub mod item;
pub mod path;
pub mod stats;
pub mod survey;
pub mod terrain;
pub mod validate;
pub use commands::Vehicle;
pub use geo::LatLon;
pub use item::{renumber, MissionItem, PlanKind};
