//! Compass calibration with live coverage, priority, use and orientation.
use crate::form::{actions, named_button, plain_row, View};
use crate::logic::{compass_name, reorder};
use gtk4 as gtk;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use typhon_core::state::MagCal;
use typhon_ui::ui;
use typhon_widgets::{CompassFit, Level};

/// Text and level for one finished calibration.
pub fn verdict(c: &MagCal) -> (Level, String) {
    match c.status { 4 => { let f = c.fitness.unwrap_or(0.0); let big = c.offsets.is_some_and(|o| o.iter().any(|x| x.abs() > 600.0)); (if big { Level::Warn } else { Level::Ok }, format!("Good, error {f:.1}{}", if big { "; large offsets, move it away from metal or current" } else { "" })) } 5 => (Level::Danger, "Failed. Move away from metal and try again".into()), 6 => (Level::Danger, "The orientation setting is wrong".into()), 7 => (Level::Danger, "Field strength is not Earth's; metal or a magnet is near".into()), _ => (Level::Unknown, c.status_name().into()) }
}

pub fn build(v: &Rc<View>) {
    let c = v.card("Calibrate", "Go outside, away from cars, reinforced concrete and phones. Start, then turn the vehicle slowly: nose, tail, each side, top and bottom pointing down, with a full turn each. Fill both circles; it ends by itself.");
    let grid = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).min_children_per_line(1).max_children_per_line(3).homogeneous(true).column_spacing(8).row_spacing(8).build(); grid.add_css_class("card-body"); grid.set_visible(false); c.append(&grid);
    let text = ui::wrapped("", &["card-body"]); text.set_widget_name("compass-text"); text.set_visible(false); c.append(&text);
    // Set while a calibration started here is running.
    let running = Rc::new(Cell::new(false)); let start = gtk::Button::with_label("Start calibration"); start.add_css_class("suggested-action"); start.set_widget_name("compass-start"); let cancel = gtk::Button::with_label("Cancel"); cancel.set_widget_name("compass-cancel"); cancel.set_visible(false); actions(&c, &[start.upcast_ref(), cancel.upcast_ref()]);
    // Raw field of each compass, so that the drawing can show where it points now.
    let tap: Rc<RefCell<Option<std::sync::mpsc::Receiver<std::sync::Arc<typhon_core::Frame>>>>> = Default::default();
    let fields = |v: &typhon_core::Vehicle, on: bool| for m in [26.0, 116.0, 129.0] { let _ = v.command("message rate", 511, [m, if on { 100_000.0 } else { 0.0 }, 0.0, 0.0, 0.0, 0.0, 0.0]); };
    { let (m, r, tap, text) = (v.m.clone(), running.clone(), tap.clone(), text.clone()); start.connect_clicked(move |b| {
        let ctx = m.ctx(); let Some(veh) = ctx.vehicle() else { return ctx.error("No vehicle connected") }; if m.armed() { return ctx.error("The vehicle is armed. Disarm before calibrating."); }
        *tap.borrow_mut() = Some(ctx.hub.tap(Some(veh.id.sys), &[26, 116, 129])); b.set_sensitive(false); let (r, b, text, tap) = (r.clone(), b.clone(), text.clone(), tap.clone());
        ctx.run(move || { let x = veh.compass_start(); if x.is_ok() { fields(&veh, true); } x }, move |c, x| { b.set_sensitive(true); match x { Ok(()) => { r.set(true); text.set_visible(true); ui::set_text(&text, "Turn the vehicle slowly in every direction."); ui::set_level(&text, ""); } Err(e) => { *tap.borrow_mut() = None; c.error(&e.to_string()); } } });
    }); }
    { let (m, r, tap, text) = (v.m.clone(), running.clone(), tap.clone(), text.clone()); cancel.connect_clicked(move |_| { let (r, tap, text) = (r.clone(), tap.clone(), text.clone()); let c = m.ctx(); let Some(veh) = c.vehicle() else { return }; c.run(move || { let x = veh.compass_cancel(); fields(&veh, false); x }, move |c, x| match x { Ok(()) => { r.set(false); *tap.borrow_mut() = None; ui::set_text(&text, "Cancelled. The old calibration is still in use."); ui::set_level(&text, "dim"); } Err(e) => c.error(&e.to_string()) }); }); }
    { let (r, m) = (running.clone(), v.m.clone()); c.connect_destroy(move |_| if r.replace(false) { if let Some(c) = m.try_ctx() { c.command("Compass calibration cancelled", |v| v.compass_cancel()); } }); }
    let shown: RefCell<Vec<(u8, CompassFit)>> = Default::default(); let (m, running, grid, start2, cancel2, text2) = (v.m.clone(), running.clone(), grid.clone(), start.clone(), cancel.clone(), text.clone());
    v.on_state(move |c, s| {
        let Some(s) = s else { return }; let on = running.get(); start2.set_visible(!on); if s.armed == start2.is_sensitive() && !on { start2.set_sensitive(!s.armed); } cancel2.set_visible(on); if !on { return; }
        let have: Vec<u8> = s.mag_cal.iter().map(|m| m.compass).collect(); if have.is_empty() { return; }
        if shown.borrow().iter().map(|x| x.0).ne(have.iter().copied()) { grid.remove_all(); let mut v = vec![]; for i in &have { let f = CompassFit::new(); f.set_title(&format!("Compass {}", i + 1)); f.set_widget_name(&format!("fit:{i}")); f.set_size_request(230, 170); grid.append(&f); v.push((*i, f)); } *shown.borrow_mut() = v; grid.set_visible(true); }
        for (i, f) in shown.borrow().iter() { if let Some(x) = s.mag_cal.iter().find(|m| m.compass == *i) { f.set_completion_mask(Some(x.mask)); f.set_progress(Some(x.pct as f64)); let (l, t) = verdict(x); f.set_outcome(x.done().then_some((l, t.as_str()))); } }
        if let Some(t) = tap.borrow().as_ref() { for fr in t.try_iter() { let i = match fr.msgid { 26 => 0, 116 => 1, _ => 2 }; let b = [fr.u16(16) as i16 as f32, fr.u16(18) as i16 as f32, fr.u16(20) as i16 as f32]; if let Some((_, f)) = shown.borrow().iter().find(|x| x.0 == i) { f.set_direction(Some(b)); } } }
        if s.mag_cal.iter().all(|x| x.done()) {
            running.set(false); *tap.borrow_mut() = None; let bad = s.mag_cal.iter().filter(|x| x.status != 4).count(); let saved = s.mag_cal.iter().all(|x| x.autosaved || x.status != 4);
            ui::set_level(&text2, if bad == 0 { "ok" } else { "danger" }); ui::set_text(&text2, &if bad > 0 { format!("{bad} of {} compasses failed; see the reason above.", s.mag_cal.len()) } else if saved { "Done and stored. Restart the autopilot before flying.".into() } else { "Done.".into() });
            if bad < s.mag_cal.len() { m.need_reboot("compass calibration"); m.refetch(); }
                if let Some(v) = c.vehicle() { let need = !saved && bad == 0; c.run(move || { if need { let _ = v.compass_accept(); } fields(&v, false); }, |_, _| {}); }
        }
    });

    let p = v.card("Compasses in order of preference", "The first one is used unless it disagrees with the others. Put the one far from motors and cables, usually in the GPS mast, first."); let list = ui::vbox(0); p.append(&list);
    let ids = |f: &crate::form::Form| (1..=3).filter_map(|i| f.value(&format!("COMPASS_PRIO{i}_ID"))).map(|v| v as u32).filter(|v| *v != 0).collect::<Vec<_>>();
    if v.m.has("COMPASS_PRIO1_ID") {
        let f = v.f.clone(); let last = RefCell::new(None); v.on_sync(move || {
            let now = ids(&f); let mut all: Vec<u32> = ["COMPASS_DEV_ID", "COMPASS_DEV_ID2", "COMPASS_DEV_ID3", "COMPASS_DEV_ID4", "COMPASS_DEV_ID5", "COMPASS_DEV_ID6", "COMPASS_DEV_ID7", "COMPASS_DEV_ID8"].iter().filter_map(|n| f.m.get(n)).map(|v| v as u32).filter(|v| *v != 0).collect(); all.retain(|i| !now.contains(i)); let key = (now.clone(), all.clone()); if last.borrow().as_ref() == Some(&key) { return; } *last.borrow_mut() = Some(key);
            while let Some(w) = list.first_child() { list.remove(&w); }
            // The button that was pressed goes away with the rebuild, so do it after its handler.
            let put = |v: Vec<u32>| { let f = f.clone(); move |_: &gtk::Button| { let (f, v) = (f.clone(), v.clone()); gtk::glib::idle_add_local_once(move || f.stage_all((1..=3).map(|i| (format!("COMPASS_PRIO{i}_ID"), v.get(i - 1).copied().unwrap_or(0) as f32)))); } };
            for (i, id) in now.iter().enumerate() { let b = ui::hbox(4); let up = ui::icon_button("go-up-symbolic", "Prefer more", put(reorder(&now, i, true))); up.set_sensitive(i > 0); up.set_widget_name(&format!("prio-up:{i}")); let dn = ui::icon_button("go-down-symbolic", "Prefer less", put(reorder(&now, i, false))); dn.set_sensitive(i + 1 < now.len()); let mut less = now.clone(); less.remove(i); let rm = ui::icon_button("list-remove-symbolic", "Do not use this one", put(less)); rm.set_sensitive(now.len() > 1); for w in [&up, &dn, &rm] { b.append(w); } plain_row(&list, &format!("{}. {}", i + 1, compass_name(*id)), "", &b); }
            for id in all { let mut more = now.clone(); more.push(id); let b = ui::button("Add", &[], put(more)); b.set_sensitive(now.len() < 3); plain_row(&list, &compass_name(id), "Detected, not in the list", &b); }
        });
    }
    for (n, s) in [("First compass", ""), ("Second compass", "2"), ("Third compass", "3")] { if v.m.get(&format!("COMPASS_DEV_ID{s}")).is_none_or(|x| x == 0.0) { continue; } let c = v.card(n, ""); v.row(&c, &[&format!("COMPASS_USE{s}")], "Use for heading", ""); v.row(&c, &[if s.is_empty() { "COMPASS_EXTERNAL" } else if s == "2" { "COMPASS_EXTERN2" } else { "COMPASS_EXTERN3" }], "Mounted apart from the autopilot", ""); v.row(&c, &[&format!("COMPASS_ORIENT{s}")], "Mounted turned", "Only for a compass apart from the autopilot. Calibration corrects this by itself when automatic orientation is on."); }

    let l = v.card("Large vehicle", "For a vehicle too heavy to turn over. Point it in a known direction, enter that direction (true north is 0) and calculate. Needs a GPS position. Less exact than turning it.");
    let e = gtk::Entry::builder().placeholder_text("Heading, 0–360°").input_purpose(gtk::InputPurpose::Number).width_chars(14).build(); e.set_widget_name("large-heading"); let m = v.m.clone(); let e2 = e.clone(); let go = named_button("large-go", "Calculate", &[], move |_| { let c = m.ctx(); match crate::form::parse_number(&e2.text()).filter(|h| (0.0..=360.0).contains(h)) { None => c.error("Enter the heading in degrees, 0 to 360"), Some(h) => { let m = m.clone(); let Some(v) = c.vehicle() else { return c.error("No vehicle connected") }; c.run(move || v.compass_large_vehicle(h), move |c, r| match r { Ok(()) => { m.refetch(); c.toast("Compass offsets calculated and stored"); } Err(e) => c.error(&e.to_string()) }); } } }); actions(&l, &[e.upcast_ref(), go.upcast_ref()]);
    let o = v.card("More", "Interference from motors: if the heading swings when the throttle goes up, move the compass away from the power wires first. Only if that is impossible, use motor compensation, described as CompassMot in the ArduPilot wiki."); v.row(&o, &["COMPASS_AUTO_ROT"], "Automatic orientation", ""); v.row(&o, &["COMPASS_MOTCT"], "Motor interference compensation", ""); v.row(&o, &["COMPASS_AUTODEC"], "Correct for true north by position", ""); v.row(&o, &["COMPASS_LEARN"], "Learn offsets in flight", ""); v.row(&o, &["COMPASS_OFFS_MAX"], "Largest accepted offset", "");
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn verdicts() { let mut c = MagCal { compass: 0, status: 4, pct: 100, mask: [0; 10], fitness: Some(4.25), offsets: Some([10.0, 20.0, 5.0]), autosaved: true }; assert_eq!(verdict(&c), (Level::Ok, "Good, error 4.2".into())); c.offsets = Some([900.0, 0.0, 0.0]); assert_eq!(verdict(&c).0, Level::Warn); c.status = 7; assert_eq!(verdict(&c).0, Level::Danger); }
}
