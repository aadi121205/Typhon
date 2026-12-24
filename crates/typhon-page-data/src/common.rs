//! Small things all three pages use.
use gtk::{gio, glib, prelude::*};
use gtk4 as gtk;
use libadwaita as adw;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use typhon_ui::Ctx;

/// The rules of these pages. Safe to call once per page.
pub fn css() {
    thread_local! { static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    if DONE.replace(true) { return; }
    let p = gtk::CssProvider::new(); p.connect_parsing_error(|_, s, e| eprintln!("typhon: css {}: {e}", s.to_str())); p.load_from_string(include_str!("data.css"));
    if let Some(d) = gtk::gdk::Display::default() { gtk::style_context_add_provider_for_display(&d, &p, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 20); }
}
/// Ask for a file to open.
pub fn open_file(ctx: &Rc<Ctx>, title: &str, kinds: &[(&str, &[&str])], then: impl FnOnce(PathBuf) + 'static) {
    let d = dialog(title, kinds); let c = ctx.clone(); d.open(Some(&ctx.window), gio::Cancellable::NONE, move |r| picked(&c, r, then));
}
pub fn save_file(ctx: &Rc<Ctx>, title: &str, name: &str, then: impl FnOnce(PathBuf) + 'static) {
    let d = dialog(title, &[]); d.set_initial_name(Some(name)); let c = ctx.clone(); d.save(Some(&ctx.window), gio::Cancellable::NONE, move |r| picked(&c, r, then));
}
fn dialog(title: &str, kinds: &[(&str, &[&str])]) -> gtk::FileDialog {
    let d = gtk::FileDialog::builder().title(title).modal(true).build(); if kinds.is_empty() { return d; }
    let l = gio::ListStore::new::<gtk::FileFilter>(); for (n, e) in kinds { let f = gtk::FileFilter::new(); f.set_name(Some(n)); for e in *e { f.add_suffix(e); } l.append(&f); } let f = gtk::FileFilter::new(); f.set_name(Some("All files")); f.add_pattern("*"); l.append(&f); d.set_filters(Some(&l)); d
}
fn picked(ctx: &Rc<Ctx>, r: Result<gio::File, glib::Error>, then: impl FnOnce(PathBuf)) {
    match r { Ok(f) => match f.path() { Some(p) => then(p), None => ctx.error("Only files on this computer can be used") }, Err(e) if e.matches(gtk::DialogError::Dismissed) || e.matches(gtk::DialogError::Cancelled) => {} Err(e) => ctx.error(&format!("No file chosen: {e}")) }
}
/// Files dropped on `w` go to `f`.
pub fn drop_files(w: &impl IsA<gtk::Widget>, f: impl Fn(PathBuf) + 'static) {
    let t = gtk::DropTarget::new(gtk::gdk::FileList::static_type(), gtk::gdk::DragAction::COPY); let (a, b, c) = (w.clone().upcast::<gtk::Widget>(), w.clone().upcast::<gtk::Widget>(), w.clone().upcast::<gtk::Widget>());
    t.connect_enter(move |_, _, _| { a.add_css_class("drop-here"); gtk::gdk::DragAction::COPY }); t.connect_leave(move |_| b.remove_css_class("drop-here"));
    t.connect_drop(move |_, v, _, _| { c.remove_css_class("drop-here"); let Ok(l) = v.get::<gtk::gdk::FileList>() else { return false }; let Some(p) = l.files().first().and_then(|f| f.path()) else { return false }; f(p); true }); w.add_controller(t);
}
pub fn file_name(p: &Path) -> String { p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string()) }
pub fn bytes(n: f64) -> String { if n >= 1e9 { format!("{:.2} GB", n / 1e9) } else if n >= 1e6 { format!("{:.1} MB", n / 1e6) } else if n >= 1e3 { format!("{:.1} kB", n / 1e3) } else { format!("{n:.0} B") } }
pub fn clock(s: f64) -> String { let neg = s < 0.0; let s = s.abs(); let (h, m) = ((s / 3600.0) as u64, (s / 60.0) as u64 % 60); let t = if h > 0 { format!("{h}:{m:02}:{:04.1}", s % 60.0) } else { format!("{m}:{:04.1}", s % 60.0) }; if neg { format!("-{t}") } else { t } }
/// A number with about five significant digits.
pub fn sig(v: f64) -> String { if !v.is_finite() { return "–".into(); } let a = v.abs(); if v == v.trunc() && a < 1e7 { format!("{v:.0}") } else if !(1e-4..1e7).contains(&a) { format!("{v:.4e}") } else { let d = (4 - a.log10().floor() as i32).clamp(0, 7) as usize; format!("{v:.d$}") } }
pub fn clear(b: &gtk::Box) { while let Some(x) = b.first_child() { b.remove(&x); } }
pub fn spacer() -> gtk::Box { gtk::Box::builder().hexpand(true).build() }
/// A named action taking one string, so menus, drops and tests use the same path.
pub fn action(g: &gio::SimpleActionGroup, name: &str, f: impl Fn(&str) + 'static) { let a = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING)); a.connect_activate(move |_, v| if let Some(s) = v.and_then(|v| v.str()) { f(s) }); g.add_action(&a); }
/// A dialog with a title bar, content and a row of buttons.
pub fn sheet(title: &str, w: i32, h: i32, content: &impl IsA<gtk::Widget>, foot: &gtk::Box) -> adw::Dialog {
    use adw::prelude::*; let v = adw::ToolbarView::new(); v.add_top_bar(&adw::HeaderBar::new()); v.set_content(Some(content)); foot.add_css_class("foot"); v.add_bottom_bar(foot);
    adw::Dialog::builder().title(title).content_width(w).content_height(h).child(&v).build()
}
pub fn named<W: IsA<gtk::Widget>>(w: W, name: &str) -> W { w.set_widget_name(name); w }
/// True when nothing on the hub can answer: only recordings are open.
pub fn only_replay(ctx: &Ctx) -> bool { let l = ctx.hub.links(); !l.is_empty() && l.iter().all(|l| matches!(l.spec, typhon_core::LinkSpec::Replay { .. })) }

/// Linked buttons that switch a stack. The buttons are named `tab-ID`.
pub fn segments(stack: &gtk::Stack, tabs: &[(&'static str, &str)]) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 0); b.add_css_class("linked"); let mut first: Option<gtk::ToggleButton> = None; let mut all = vec![];
    for (id, t) in tabs { let id = *id; let x = named(gtk::ToggleButton::with_label(t), &format!("tab-{id}")); x.set_group(first.as_ref()); if first.is_none() { x.set_active(true); first = Some(x.clone()); } let s = stack.clone(); x.connect_toggled(move |x| if x.is_active() { s.set_visible_child_name(id) }); b.append(&x); all.push((id, x)); }
    stack.connect_visible_child_name_notify(move |s| if let Some(n) = s.visible_child_name() { if let Some((_, x)) = all.iter().find(|x| x.0 == n) { x.set_active(true) } }); b
}
/// The map tiles chosen in the settings; OpenStreetMap when the setting cannot be used.
pub fn map_source(c: &typhon_core::config::Config) -> typhon_map::TileSource {
    use typhon_map::{MapboxStyle, Secret, TileSource}; let token = !c.mapbox_token.is_empty();
    match c.map_source.as_str() { "mapbox-satellite" | "mapbox" if token => TileSource::mapbox(MapboxStyle::Satellite, Secret::new(c.mapbox_token.clone())), "mapbox-satellite-streets" if token => TileSource::mapbox(MapboxStyle::SatelliteStreets, Secret::new(c.mapbox_token.clone())), "esri" | "esri-world-imagery" => TileSource::esri_world_imagery(), "custom" | "xyz" => TileSource::xyz("Custom", &c.map_url_template, "").unwrap_or_else(|_| TileSource::openstreetmap()), _ => TileSource::openstreetmap() }
}

#[cfg(test)]
mod tests { #[test] fn numbers() { use super::*; assert_eq!(clock(65.25), "1:05.2"); assert_eq!(clock(3661.0), "1:01:01.0"); assert_eq!(sig(1234.5678), "1234.6"); assert_eq!(sig(0.012345), "0.012345"); assert_eq!(sig(3.0), "3"); assert_eq!(sig(f64::NAN), "–"); assert_eq!(bytes(1.5e6), "1.5 MB"); } }
