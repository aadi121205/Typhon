//! Six switch positions with their modes; the active one is highlighted.
use crate::form::View;
use crate::logic::{mode_params, mode_slot, SLOT_RANGES};
use gtk4 as gtk;
use gtk::prelude::*;
use std::cell::Cell;
use std::rc::Rc;
use typhon_ui::ui;

pub fn build(v: &Rc<View>) {
    let class = v.m.class.get(); let (p, ch) = mode_params(class); let copter = v.m.facts(|f| f.copter());
    let c = v.card("Switch positions", "Flip the switch: the position in use lights up. Give at least one position a mode that holds or returns by itself."); let now = ui::wrapped("", &["card-body"]); now.set_widget_name("mode-now"); c.append(&now);
    // Names from the documentation of this firmware; otherwise the modes that the vehicle offers.
    let mut modes: Vec<(f32, String)> = v.m.meta(&format!("{p}1")).map(|m| m.values.iter().map(|(n, t)| (*n as f32, t.clone())).collect()).unwrap_or_default(); if modes.is_empty() { modes = v.m.try_ctx().and_then(|c| c.vehicle()).map(|v| v.modes().into_iter().map(|(n, t)| (n as f32, t)).collect()).unwrap_or_default(); }
    let rows: Vec<gtk::Box> = (0..6).filter_map(|i| {
        let n = format!("{p}{}", i + 1); if !v.m.has(&n) { return None; } let r = ui::hbox(12); r.add_css_class("form-row"); r.set_widget_name(&format!("mode-row:{i}")); let l = ui::vbox(0); l.set_hexpand(true); l.set_valign(gtk::Align::Center); l.append(&ui::label(&format!("Position {}", i + 1), &[])); l.append(&ui::label(&format!("{} µs", SLOT_RANGES[i]), &["dim", "caption", "numeric"])); r.append(&l);
        let w = v.choice(&n, modes.clone()); w.set_widget_name(&format!("param:{n}")); w.set_width_request(230); r.append(&w);
        if copter { for (par, t, tip) in [("SIMPLE", "Simple", "Stick directions stay as they were at take-off, whichever way the nose points"), ("SUPER_SIMPLE", "Super simple", "Stick directions are seen from the take-off point")] { if !v.m.has(par) { continue; } let k = gtk::CheckButton::with_label(t); k.set_tooltip_text(Some(tip)); k.set_widget_name(&format!("{}:{i}", par.to_lowercase())); r.append(&k); let q = Rc::new(Cell::new(false)); let (f, q2) = (v.f.clone(), q.clone()); k.connect_toggled(move |k| if !q2.get() { let v = f.value(par).unwrap_or(0.0) as i64; f.stage(par, if k.is_active() { v | 1 << i } else { v & !(1 << i) } as f32); }); let (f, w) = (v.f.clone(), k.downgrade()); v.on_sync(move || if let Some(k) = w.upgrade() { q.set(true); k.set_active(f.value(par).unwrap_or(0.0) as i64 >> i & 1 == 1); q.set(false); }); } }
        let (f, w) = (v.f.clone(), r.downgrade()); v.on_sync(move || if let Some(r) = w.upgrade() { if f.is_staged(&n) { r.add_css_class("param-changed") } else { r.remove_css_class("param-changed") } }); c.append(&r); Some(r)
    }).collect();
    let o = v.card("Mode channel", ""); if v.m.has(ch) { let w = v.choice(ch, std::iter::once((0.0, "None".to_string())).chain((1..=16).map(|i| (i as f32, format!("Channel {i}")))).collect()); w.set_widget_name(&format!("param:{ch}")); w.set_width_request(230); crate::form::plain_row(&o, "Channel that selects the mode", ch, &w); } v.row(&o, &["INITIAL_MODE"], "Mode after switching on", "Used until the switch is seen for the first time."); v.row(&o, &["FLTMODE_GCSBLOCK"], "Modes refused from ground stations", "");
    let (f, last) = (v.f.clone(), Cell::new(Some(99))); v.on_state(move |_, s| {
        let k = f.m.get(ch).unwrap_or(0.0) as usize; let pwm = s.and_then(|s| s.rc.get(k.checked_sub(1)?).copied()).filter(|v| *v > 0); let slot = pwm.and_then(mode_slot);
        if last.replace(slot) != slot { for (i, r) in rows.iter().enumerate() { if Some(i) == slot { r.add_css_class("mode-active") } else { r.remove_css_class("mode-active") } } }
        let mode = s.map(|s| s.mode.clone()).filter(|m| !m.is_empty()).unwrap_or_else(|| "–".into()); let (t, l) = match (k, pwm, slot) { (0, _, _) => ("No channel selects the mode. Choose one below.".to_string(), "warn"), (_, None, _) => (format!("Mode now: {mode}. No signal on channel {k}."), "warn"), (_, Some(p), None) => (format!("Channel {k} sends {p} µs, which is outside the valid range."), "warn"), (_, Some(p), Some(i)) => (format!("Mode now: {mode}. The switch is in position {} (channel {k}, {p} µs).", i + 1), "") }; ui::set_text(&now, &t); ui::set_level(&now, l);
    });
}
