//! The application stylesheet, for dark and light.

use crate::palette::Palette;
use gtk4::{gdk, glib};
use libadwaita as adw;
use std::cell::RefCell;
use std::fmt::Write;

const BODY: &str = include_str!("../data/typhon.css");

/// Which theme to show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Theme {
    /// Follow the desktop.
    #[default]
    System,
    Dark,
    Light,
}

thread_local! {
    static PROVIDER: RefCell<Option<gtk4::CssProvider>> = const { RefCell::new(None) };
}

/// The complete stylesheet for one theme: tokens followed by the rules.
pub fn stylesheet(dark: bool) -> String {
    let p = if dark { Palette::DARK } else { Palette::LIGHT };
    let mut css = String::with_capacity(BODY.len() + 1024);
    for (name, c) in [
        ("bg", p.bg),
        ("panel", p.panel),
        ("raised", p.raised),
        ("line", p.line),
        ("text", p.text),
        ("dim", p.dim),
        ("accent", p.accent),
        ("ok", p.ok),
        ("warn", p.warn),
        ("danger", p.danger),
        ("path", p.path),
        ("guided", p.guided),
        ("on_accent", p.on_fill),
        ("on_ok", p.on_fill),
        ("on_warn", p.on_fill),
        ("on_danger", p.on_fill),
    ] {
        let _ = writeln!(css, "@define-color {name} {};", c.to_str());
    }
    css.push_str("@define-color map_overlay_bg alpha(@panel, 0.92);\n");
    css.push_str(BODY);
    css
}

/// Loads the stylesheet for the default display and keeps it in step with the libadwaita theme.
///
/// Call once, on the GTK thread, after GTK and libadwaita are initialised (for example in `startup`). Later calls do
/// nothing.
pub fn install() {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    if PROVIDER.with_borrow(|p| p.is_some()) {
        return;
    }
    let manager = adw::StyleManager::default();
    let provider = gtk4::CssProvider::new();
    provider.connect_parsing_error(|_, section, error| {
        glib::g_warning!(
            "typhon-widgets",
            "stylesheet: {} at {}",
            error,
            section.to_str()
        );
    });
    provider.load_from_string(&stylesheet(manager.is_dark()));
    gtk4::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    PROVIDER.set(Some(provider));
    manager.connect_dark_notify(|m| {
        PROVIDER.with_borrow(|p| {
            if let Some(p) = p {
                p.load_from_string(&stylesheet(m.is_dark()));
            }
        });
    });
}

/// Switches theme for the whole application.
pub fn set_theme(theme: Theme) {
    adw::StyleManager::default().set_color_scheme(match theme {
        Theme::System => adw::ColorScheme::Default,
        Theme::Dark => adw::ColorScheme::ForceDark,
        Theme::Light => adw::ColorScheme::ForceLight,
    });
}

/// Runs both stylesheets through GTK's parser and returns every complaint. Needs GTK to be initialised.
pub fn parse_errors() -> Vec<String> {
    let errors = std::rc::Rc::new(RefCell::new(Vec::new()));
    for dark in [true, false] {
        let provider = gtk4::CssProvider::new();
        let sink = errors.clone();
        provider.connect_parsing_error(move |_, section, error| {
            sink.borrow_mut()
                .push(format!("dark={dark} {}: {error}", section.to_str()));
        });
        provider.load_from_string(&stylesheet(dark));
    }
    errors.take()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_come_from_the_palette_only() {
        assert!(stylesheet(true).starts_with("@define-color bg rgb(20,23,26);"));
        assert!(stylesheet(false).contains("@define-color danger rgb(179,38,30);"));
        assert!(!BODY.contains("@define-color danger "));
        assert!(!BODY.contains("@media"));
    }

    #[test]
    fn every_class_in_the_design_is_styled() {
        for class in [
            "topbar",
            "nav-rail",
            "panel",
            "map-overlay",
            "mission-table",
            "message-list",
            "staged-bar",
            "empty-state",
            "status-chip",
            "link-lost",
            "instrument-value",
            "instrument-label",
            "action-button",
            "hold-button",
            "danger-action",
            "severity-error",
            "severity-warning",
            "severity-info",
            "param-changed",
        ] {
            assert!(BODY.contains(&format!(".{class}")), "{class}");
        }
    }
}
