//! The Plan page: missions, fences, rally points and surveys, with or without a vehicle.
pub mod actions;
pub mod analysis;
pub mod coords;
pub mod fields;
pub mod layout;
pub mod model;
pub mod panels;
pub mod pattern;
pub mod profile;
pub mod store;
pub mod table;
pub mod transfer;
use typhon_ui::Page;
pub mod plan;
pub const PAGES: &[Page] = &[Page { id: "plan", name: "Plan", icon: "document-edit-symbolic", build: plan::build }];
