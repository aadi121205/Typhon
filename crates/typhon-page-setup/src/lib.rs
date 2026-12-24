//! Setup and Tune pages.
mod diagram;
mod form;
mod frames_data;
pub mod logic;
mod model;
mod sections;
pub mod setup;
pub mod tune;
mod tune_tools;
use typhon_ui::Page;

pub use sections::firmware::set_port_host;

pub const PAGES: &[Page] = &[Page { id: "setup", name: "Setup", icon: "preferences-system-symbolic", build: setup::build }, Page { id: "tune", name: "Tune", icon: "media-playlist-shuffle-symbolic", build: tune::build }];

/// Rules for these two pages, on top of the shared stylesheet.
fn css() {
    use gtk4 as gtk; thread_local!(static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }); if DONE.replace(true) { return; }
    let p = gtk::CssProvider::new(); p.connect_parsing_error(|_, s, e| eprintln!("typhon-page-setup: css {s:?}: {e}")); p.load_from_string(include_str!("setup.css"));
    if let Some(d) = gtk::gdk::Display::default() { gtk::style_context_add_provider_for_display(&d, &p, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 11); }
}
