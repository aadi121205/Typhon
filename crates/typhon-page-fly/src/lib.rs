//! The Fly page: map, flight display, actions, messages, alerts, payload, joystick, video, replay and swarm.
mod actions;
mod alerts;
pub mod drive;
mod fields;
pub mod fly;
pub mod joy;
mod joypanel;
mod map;
mod messages;
mod payload;
pub mod procedures;
mod replay;
mod speech;
mod swarm;
mod values;
mod video;
use typhon_ui::Page;
pub const PAGES: &[Page] = &[Page { id: "fly", name: "Fly", icon: "find-location-symbolic", build: fly::build }];
