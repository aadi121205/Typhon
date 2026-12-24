//! Helpers for examples that operate the page as a user would: find a widget by its name and press it.
use crate::fly::Fly;
use gtk::prelude::*;
use gtk4 as gtk;
use typhon_map::{LatLon, Px};
use typhon_widgets::HoldButton;

/// Prefers the one on screen: menus that were closed stay in the tree.
pub fn find(w: &gtk::Widget, name: &str) -> Option<gtk::Widget> { search(w, name, true).or_else(|| search(w, name, false)) }
fn search(w: &gtk::Widget, name: &str, mapped: bool) -> Option<gtk::Widget> {
    if w.widget_name() == name && (!mapped || w.is_mapped()) { return Some(w.clone()); }
    let mut c = w.first_child(); while let Some(x) = c { if let Some(f) = search(&x, name, mapped) { return Some(f); } c = x.next_sibling(); } None
}
impl Fly {
    pub fn widget(&self, name: &str) -> gtk::Widget { find(self.ctx.window.upcast_ref(), name).unwrap_or_else(|| panic!("no widget {name}")) }
    pub fn has(&self, name: &str) -> bool { find(self.ctx.window.upcast_ref(), name).is_some_and(|w| w.is_mapped()) }
    /// Clicks a button or opens a menu button.
    pub fn click(&self, name: &str) { let w = self.widget(name); assert!(w.is_sensitive(), "{name} is not sensitive"); if let Some(b) = w.downcast_ref::<gtk::MenuButton>() { b.popup(); } else if let Some(b) = w.downcast_ref::<gtk::Button>() { b.emit_clicked(); } else { panic!("{name} cannot be clicked"); } }
    /// Starts to hold a button; let go with `release`.
    pub fn press(&self, name: &str) { let w = self.widget(name); assert!(w.is_sensitive() && w.is_mapped(), "{name} cannot be pressed"); w.downcast_ref::<HoldButton>().expect("a hold button").simulate_press(); }
    pub fn release(&self, name: &str) { if let Some(b) = find(self.ctx.window.upcast_ref(), name).and_downcast::<HoldButton>() { b.simulate_release(); } }
    pub fn number(&self, name: &str, v: f64) { self.widget(name).downcast_ref::<gtk::SpinButton>().expect("a spin button").set_value(v); }
    pub fn text(&self, name: &str, t: &str) { self.widget(name).downcast_ref::<gtk::Entry>().expect("an entry").set_text(t); }
    pub fn right_click(&self, lat: f64, lon: f64) { let p = LatLon::new(lat, lon); let q = self.map.map.viewport().project(p); self.map.open_menu(p, Px::new(q.x, q.y), None); }
    pub fn tool(&self, page: &str) { let _ = gtk::prelude::WidgetExt::activate_action(&self.ctx.window, "win.fly-tools", Some(&page.to_variant())); }
    pub fn plan_size(&self) -> Option<(usize, usize, usize)> { let p = self.map.plan(self.ctx.vehicle()?.id)?; Some((p.mission.len(), p.fence.len(), p.rally.len())) }
    pub fn alerts(&self) -> Vec<String> { self.messages.showing() }
    pub fn video_frames(&self) -> u64 { self.video.frames() }
    pub fn joystick_on(&self) -> bool { self.joy.enabled() }
    /// Plugs in a pretend joystick.
    pub fn attach_joystick(&self, axes: &[u16], s: Box<dyn crate::joy::Source>) { self.joy.attach(crate::joy::Device { path: "/dev/null".into(), name: "Test stick".into(), axes: axes.to_vec(), buttons: (0x120..0x128).collect() }, s); }
}
