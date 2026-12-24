//! Vehicle-independent plan items, shared by files, the MAVLink core, the CLI and the GUI.
use crate::commands::{has_location, AltitudeFrame, FRAME_MISSION};
use crate::geo::LatLon;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PlanKind { Mission, Fence, Rally }

/// One MAVLink mission item. `command` and `frame` are raw MAV_CMD / MAV_FRAME numbers so
/// that commands this program has never heard of survive a download/save/upload round trip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MissionItem {
    pub seq: u16,
    pub frame: u8,
    pub command: u16,
    pub current: bool,
    pub autocontinue: bool,
    pub params: [f32; 4],
    /// Degrees * 1e7 for global frames, metres * 1e4 for local frames.
    pub x: i32,
    pub y: i32,
    pub z: f32,
}

impl MissionItem {
    pub fn global(command: u16, frame: u8, lat: f64, lon: f64, alt: f32) -> Self {
        Self { seq: 0, frame, command, current: false, autocontinue: true, params: [0.0; 4],
            x: (lat * 1e7).round() as i32, y: (lon * 1e7).round() as i32, z: alt }
    }
    pub fn lat(&self) -> f64 { self.x as f64 / 1e7 }
    pub fn lon(&self) -> f64 { self.y as f64 / 1e7 }
    pub fn position(&self) -> LatLon { LatLon::new(self.lat(), self.lon()) }
    pub fn set_position(&mut self, p: LatLon) {
        self.x = (p.lat * 1e7).round() as i32;
        self.y = (p.lon * 1e7).round() as i32;
    }
    /// A command without a position, such as the DO commands.
    pub fn command(command: u16, params: [f32; 4]) -> Self {
        Self { seq: 0, frame: FRAME_MISSION, command, current: false, autocontinue: true, params, x: 0, y: 0, z: 0.0 }
    }
    /// The position ArduPilot will use: `None` when the command has none, or when it is 0/0 ("current position").
    pub fn location(&self) -> Option<LatLon> {
        let global = AltitudeFrame::from_mav(self.frame).is_some();
        (global && has_location(self.command, self.frame) && (self.x, self.y) != (0, 0)).then(|| self.position())
    }
}

/// Numbers items by their place in the list, starting at `first`.
pub fn renumber(items: &mut [MissionItem], first: u16) {
    for (i, item) in items.iter_mut().enumerate() {
        item.seq = u16::try_from(i).unwrap_or(u16::MAX).saturating_add(first);
    }
}
