//! Small widget helpers.
use gtk4 as gtk;
use gtk::prelude::*;
pub fn vbox(gap: i32) -> gtk::Box { gtk::Box::new(gtk::Orientation::Vertical, gap) }
pub fn hbox(gap: i32) -> gtk::Box { gtk::Box::new(gtk::Orientation::Horizontal, gap) }
pub fn label(t: &str, classes: &[&str]) -> gtk::Label { let l = gtk::Label::new(Some(t)); l.set_css_classes(classes); l.set_xalign(0.0); l }
pub fn wrapped(t: &str, classes: &[&str]) -> gtk::Label { let l = label(t, classes); l.set_wrap(true); l.set_natural_wrap_mode(gtk::NaturalWrapMode::Word); l }
pub fn button(t: &str, classes: &[&str], f: impl Fn(&gtk::Button) + 'static) -> gtk::Button { let b = gtk::Button::with_label(t); for c in classes { b.add_css_class(c); } b.connect_clicked(f); b }
pub fn icon_button(icon: &str, tip: &str, f: impl Fn(&gtk::Button) + 'static) -> gtk::Button { let b = gtk::Button::from_icon_name(icon); b.set_tooltip_text(Some(tip)); b.update_property(&[gtk::accessible::Property::Label(tip)]); b.connect_clicked(f); b }
/// Set text only when it changed, so labels do not relayout at telemetry rate.
pub fn set_text(l: &gtk::Label, t: &str) { if l.text() != t { l.set_text(t); } }
/// Show exactly one of ok / warn / danger / dim.
pub fn set_level(w: &impl IsA<gtk::Widget>, level: &str) { for c in ["ok", "warn", "danger", "dim"] { if c == level { if !w.has_css_class(c) { w.add_css_class(c) } } else if w.has_css_class(c) { w.remove_css_class(c) } } }
pub fn margins(w: &impl IsA<gtk::Widget>, m: i32) { w.set_margin_top(m); w.set_margin_bottom(m); w.set_margin_start(m); w.set_margin_end(m); }
pub fn scroll(w: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow { gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).child(w).build() }
/// A number, or a dash when unknown.
pub fn num(v: Option<f32>, decimals: usize) -> String { v.filter(|v| v.is_finite()).map(|v| format!("{v:.decimals$}")).unwrap_or_else(|| "–".into()) }
pub fn empty(icon: &str, title: &str, text: &str) -> libadwaita::StatusPage { let p = libadwaita::StatusPage::builder().icon_name(icon).title(title).description(text).vexpand(true).build(); p.add_css_class("empty-state"); p }
