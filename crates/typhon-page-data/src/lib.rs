//! Params, Logs and Inspect pages.
mod common;
mod fftplot;
mod heatmap;
mod ltools;
pub mod inspect;
mod logdata;
pub mod logs;
pub mod params;
mod pmodel;
mod plotview;
mod table;
mod tools;
use typhon_ui::Page;
pub const PAGES: &[Page] = &[Page { id: "params", name: "Params", icon: "view-list-symbolic", build: params::build }, Page { id: "logs", name: "Logs", icon: "document-open-recent-symbolic", build: logs::build }, Page { id: "inspect", name: "Inspect", icon: "utilities-terminal-symbolic", build: inspect::build }];
