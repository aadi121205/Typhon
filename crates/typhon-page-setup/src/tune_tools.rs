//! AutoTune, first setup and snapshots of the Tune page.
use crate::form::{actions, dropdown, named_button, parse_number, plain_row, View};
use crate::logic::{initial_params, is_tuning, param_text, parse_param_text, Chemistry};
use crate::model::differing;
use gtk4 as gtk;
use gtk::prelude::*;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use typhon_core::params::format_value;
use typhon_ui::{ui, Ctx};

pub fn autotune(v: &Rc<View>) {
    let (plane, rover, quad) = v.m.facts(|f| (f.plane(), f.rover(), f.quadplane()));
    if rover { v.card("Rover", "ArduPilot has no AutoTune for rovers. Tune by hand on the Gains page: drive steady circles and raise FF until the achieved turn rate matches the desired one, then set P and I to about a fifth of FF. The same for speed on a straight line, after setting the cruise speed and throttle."); return; }
    let c = v.card("AutoTune", if plane { "The plane learns while you fly it. It needs large stick movements, not calm flight." } else { "The copter twitches by itself, one axis after another, and finds the highest gains that do not oscillate. It takes 5 to 15 minutes." });
    let l = ui::wrapped(if plane { "1. Take off and climb to a safe height with room to turn.\n2. Switch to AUTOTUNE. It flies like FBWA.\n3. Move the roll stick fully left and right at least 20 times, holding about 2 seconds each side. Then the same with pitch.\n4. The gains are kept when you leave the mode; they are stored every 10 seconds while tuning." } else { "1. Fly on a day with little wind, with a freshly charged battery and room to drift.\n2. Take off and hover in AltHold or Loiter at 5 m or more.\n3. Switch to AUTOTUNE. The sticks still work: moving them pauses the tuning, letting go continues it.\n4. After \"AutoTune: Success\", land and disarm while still in AUTOTUNE. Only then are the new gains stored. Leaving the mode before landing brings the old gains back." }, &["card-body"]); c.append(&l);
    if !plane && v.m.get("ATC_RAT_RLL_FLTD").or_else(|| v.m.get("Q_A_RAT_RLL_FLTD")).is_some() { v.note("Do the first setup before this: filters that do not fit the propellers make AutoTune fail.", "dim"); }
    let s = v.card("Now", ""); let now = ui::wrapped("", &["card-body"]); now.set_widget_name("autotune-now"); s.append(&now); let log = ui::wrapped("", &["card-body", "log-lines"]); log.set_widget_name("autotune-log"); s.append(&log);
    let m = v.m.clone(); let before: Rc<RefCell<Option<String>>> = Default::default(); let b2 = before.clone(); let start = named_button("autotune-start", "Switch to AUTOTUNE", &["suggested-action"], move |_| { let c = m.ctx(); let Some(s) = c.state() else { return }; if !s.airborne() { return c.error("Take off first, then switch to AUTOTUNE."); } let vtol = s.mode.to_uppercase().starts_with('Q'); let mode = if vtol { "QAUTOTUNE" } else { "AUTOTUNE" }; *b2.borrow_mut() = Some(s.mode.clone()); c.command("AutoTune has started", move |v| v.set_mode(mode)); });
    let (m, b3) = (v.m.clone(), before); let back = named_button("autotune-stop", "Leave AutoTune", &[], move |_| { let c = m.ctx(); let to = b3.borrow().clone().filter(|b| !b.to_uppercase().contains("AUTOTUNE")).unwrap_or_else(|| if c.state().is_some_and(|s| s.mode.to_uppercase().starts_with('Q')) { "QLOITER" } else if m.facts(|f| f.plane()) { "FBWA" } else { "ALT_HOLD" }.into()); c.command("Left AutoTune", move |v| v.set_mode(&to)); }); actions(&s, &[start.upcast_ref(), back.upcast_ref()]);
    v.on_state(move |_, s| { let Some(s) = s else { return }; let tuning = s.mode.to_uppercase().contains("AUTOTUNE"); start.set_visible(!tuning); start.set_sensitive(s.airborne()); back.set_visible(tuning); ui::set_text(&now, &format!("Mode {}. {}", s.mode, if tuning { "AutoTune is running." } else if s.airborne() { "In the air: ready to begin." } else { "On the ground." })); let t: Vec<&str> = s.messages.iter().rev().filter(|m| m.text.contains("AutoTune") || m.text.contains("Tune")).take(8).map(|m| m.text.as_str()).collect(); ui::set_text(&log, &t.into_iter().rev().collect::<Vec<_>>().join("\n")); });
    let o = v.card("Settings", ""); for (n, t, h) in [(&["AUTOTUNE_AXES", "Q_AUTOTUNE_AXES"][..], "Axes to tune", "One axis per flight if the battery is small."), (&["AUTOTUNE_LEVEL"], "Sharpness", "6 suits most planes; higher is sharper."), (&["AUTOTUNE_AGGR", "Q_AUTOTUNE_AGGR"], "Aggressiveness", "Lower it to 0.075 or 0.05 when the result oscillates."), (&["AUTOTUNE_MIN_D", "Q_AUTOTUNE_MIN_D"], "Lowest D", ""), (&["AUTOTUNE_GMBK", "Q_AUTOTUNE_GMBK"], "Margin kept from the limit", "")] { v.row(&o, n, t, h); }
    if quad { for n in ["Q_AUTOTUNE_AXES", "Q_AUTOTUNE_AGGR"] { v.row(&o, &[n], if n.ends_with("AXES") { "VTOL axes to tune" } else { "VTOL aggressiveness" }, ""); } }
    v.note("To start it from the transmitter, give a switch the function AutoTune in Setup, Radio, or put AUTOTUNE on the mode switch.", "dim");
}

/// Old and new values side by side with the button that stages them.
fn table(to: &gtk::Box, rows: &[(String, String, String, String)]) {
    let g = gtk::Grid::builder().column_spacing(18).row_spacing(4).build(); g.add_css_class("card-body"); g.set_widget_name("compare"); for (i, h) in ["Parameter", "Now", "New", ""].iter().enumerate() { g.attach(&ui::label(h, &["dim", "caption"]), i as i32, 0, 1, 1); }
    for (r, (n, a, b, w)) in rows.iter().enumerate() { let r = r as i32 + 1; g.attach(&ui::label(n, &["param-name"]), 0, r, 1, 1); for (i, t) in [a, b].iter().enumerate() { let l = ui::label(t, &["numeric"]); l.set_xalign(1.0); if i == 1 && a != b { l.add_css_class("changed-cell"); } g.attach(&l, i as i32 + 1, r, 1, 1); } let l = ui::wrapped(w, &["dim", "caption"]); l.set_hexpand(true); g.attach(&l, 3, r, 1, 1); } to.append(&g);
}

pub fn first(v: &Rc<View>) {
    if !v.m.facts(|f| f.copter() || f.quadplane()) { v.card("Not needed", "This calculation is for vehicles with lift motors. Planes start from the default gains and AutoTune; rovers from the cruise speed and throttle."); return; }
    let c = v.card("Starting values", "Calculated from propeller and battery, by the formulas of the ArduPilot wiki. Do this before the first flight. Nothing is written until you have seen the values.");
    let num = |name: &str, t: &str, h: &str, x: String| { let e = gtk::Entry::builder().text(x).width_chars(8).xalign(1.0).input_purpose(gtk::InputPurpose::Number).build(); e.set_widget_name(name); plain_row(&c, t, h, &e); e }; let cfg = v.m.ctx().config.borrow().extra.clone(); let get = |k: &str, d: &str| cfg.get(k).cloned().unwrap_or_else(|| d.into());
    let prop = num("first-prop", "Propeller diameter", "In inches", get("tune.prop", "10")); let cells = num("first-cells", "Battery cells", "In series, the number before S", get("tune.cells", "4")); let chem = dropdown(&Chemistry::ALL.map(|c| c.name().to_string())); chem.set_selected(get("tune.chem", "0").parse().unwrap_or(0).min(2)); chem.set_widget_name("first-chem"); plain_row(&c, "Battery type", "", &chem);
    let out = ui::vbox(12); v.root.append(&out); let f = v.f.clone();
    let go = named_button("first-go", "Calculate", &["suggested-action"], move |_| {
        let c = f.m.ctx(); let (Some(p), Some(n)) = (parse_number(&prop.text()), parse_number(&cells.text())) else { return c.error("Enter propeller size and cells as numbers") }; if !(3.0..=40.0).contains(&p) { return c.error("The formulas hold for propellers of 3 to 40 inches"); }
            if n.fract() != 0.0 || !(1.0..=24.0).contains(&n) { return c.error("The number of cells must be 1 to 24"); } let k = Chemistry::ALL[chem.selected().min(2) as usize]; c.save_config(|c| for (a, b) in [("tune.prop", prop.text().to_string()), ("tune.cells", cells.text().to_string()), ("tune.chem", chem.selected().to_string())] { c.extra.insert(a.into(), b); });
        let new = initial_params(p as f64, n as u32, k, &|n| f.m.has(n)); while let Some(w) = out.first_child() { out.remove(&w); } let card = ui::vbox(0); card.add_css_class("setup-card"); table(&card, &new.iter().map(|(n, x, w)| (n.clone(), f.m.get(n).map_or("–".into(), format_value), format_value(*x), w.to_string())).collect::<Vec<_>>());
        let (f2, new2) = (f.clone(), new.clone()); let b = named_button("first-use", "Use the new values", &["suggested-action"], move |_| { f2.stage_all(new2.iter().map(|(n, x, _)| (n.clone(), *x))); f2.m.ctx().toast("Check the list below, then write"); }); let same = new.iter().all(|(n, x, _)| f.m.get(n).is_some_and(|o| crate::model::same(o, *x))); b.set_sensitive(!same); if same { card.append(&ui::wrapped("The vehicle has all of these values already.", &["card-body", "ok"])); } actions(&card, &[b.upcast_ref()]); out.append(&card);
        // Not part of the table because it depends on what the user wants to use.
        out.append(&ui::wrapped("Set the failsafe actions for low battery in Setup, Failsafes. If the vehicle has a current sensor, check it there too.", &["note", "dim"]));
    }); actions(&c, &[go.upcast_ref()]);
}

/// Snapshots of one vehicle: `tunes/<firmware>-<system id>` next to the telemetry logs.
fn folder(c: &Ctx, class: typhon_core::VehicleClass) -> PathBuf { let id = c.vehicle().map_or(0, |v| v.id.sys); typhon_core::hub::default_tlog_dir().parent().map(|p| p.to_path_buf()).unwrap_or_default().join("tunes").join(format!("{}-{id}", class.firmware_name().to_lowercase())) }
/// A name that is safe as a file name.
fn clean(t: &str) -> String { let s: String = t.trim().chars().map(|c| if c.is_alphanumeric() || " -_.,()+".contains(c) { c } else { '_' }).take(60).collect(); s.trim_start_matches('.').trim().to_string() }
fn list_files(d: &std::path::Path) -> Vec<(PathBuf, String, std::time::SystemTime)> { let mut v: Vec<_> = std::fs::read_dir(d).into_iter().flatten().flatten().filter_map(|e| { let p = e.path(); if p.extension()? != "param" { return None; } Some((p.clone(), p.file_stem()?.to_string_lossy().into_owned(), e.metadata().ok()?.modified().ok()?)) }).collect(); v.sort_by_key(|f| std::cmp::Reverse(f.2)); v.truncate(200); v }

pub fn snapshots(v: &Rc<View>) {
    let ctx = v.m.ctx(); let dir = folder(&ctx, v.m.class.get()); let c = v.card("Save the tune", "Keeps all gains, filters and limits of now on this computer, so that you can go back. Save before every change."); let e = gtk::Entry::builder().placeholder_text("Name, such as before first flight").hexpand(true).max_length(60).build(); e.set_widget_name("snap-name"); let save = named_button("snap-save", "Save", &["suggested-action"], |_| {}); { let s = save.downgrade(); e.connect_activate(move |_| if let Some(s) = s.upgrade() { s.emit_clicked(); }); } actions(&c, &[e.upcast_ref(), save.upcast_ref()]);
    let l = v.card("Saved", ""); let list = ui::vbox(0); l.append(&list); let out = ui::vbox(12); v.root.append(&out); type Again = Rc<RefCell<Option<Rc<dyn Fn()>>>>; let again: Again = Default::default();
    let draw: Rc<dyn Fn()> = { let (f, list, out, dir, again) = (v.f.clone(), list.downgrade(), out.downgrade(), dir.clone(), Rc::downgrade(&again)); Rc::new(move || { let Some(c) = f.m.try_ctx() else { return }; let (f, list, out, d, again) = (f.clone(), list.clone(), out.clone(), dir.clone(), again.clone()); c.run(move || list_files(&d), move |_, files| {
        let (Some(list), Some(out)) = (list.upgrade(), out.upgrade()) else { return }; while let Some(w) = list.first_child() { list.remove(&w); } if files.is_empty() { list.append(&ui::wrapped("Nothing saved for this vehicle yet.", &["card-body", "dim"])); }
        for (p, name, time) in files {
            let when = gtk::glib::DateTime::from_unix_local(time.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)).and_then(|d| d.format("%e %b %Y, %H:%M")).map(|s| s.to_string()).unwrap_or_default(); let b = ui::hbox(6); let f2 = f.clone(); let (f, out, p2, n2) = (f.clone(), out.clone(), p.clone(), name.clone());
            b.append(&named_button(&format!("snap-compare:{name}"), "Compare", &[], move |_| { let (f, out, p, n) = (f.clone(), out.clone(), p2.clone(), n2.clone()); f.m.ctx().run(move || { use std::io::Read; let mut t = String::new(); std::fs::File::open(p)?.take(1_000_000).read_to_string(&mut t)?; std::io::Result::Ok(t) }, move |c, r| match r { Ok(t) => compare(&f, &out, &n, parse_param_text(&t)), Err(e) => c.error(&format!("This file cannot be read: {e}")) }); }));
            let (f, again, n3) = (f2.clone(), again.clone(), name.clone()); b.append(&ui::icon_button("user-trash-symbolic", "Delete this snapshot", move |_| { let (p, again) = (p.clone(), again.clone()); f.m.ctx().confirm("Delete this snapshot?", &n3, "Delete", true, move |c| { let (p, again) = (p.clone(), again.clone()); c.run(move || std::fs::remove_file(p), move |c, r| { if let Err(e) = r { c.error(&format!("Not deleted: {e}")); }
                if let Some(d) = again.upgrade().and_then(|a| a.borrow().clone()) { d(); } }); }); }));
            plain_row(&list, &name, &when, &b);
        }
    }); }) }; *again.borrow_mut() = Some(draw.clone()); draw();
    let m = v.m.clone(); save.connect_clicked(move |_| {
        let c = m.ctx(); let mut n = clean(&e.text()); if n.is_empty() { n = gtk::glib::DateTime::now_local().and_then(|d| d.format("%Y-%m-%d %H.%M.%S")).map(|s| s.to_string()).unwrap_or_else(|_| "tune".into()); } let p: Vec<(String, f32)> = m.params.borrow().iter().filter(|(n, _)| is_tuning(n)).map(|(n, p)| (n.clone(), p.value)).collect(); let (d, e, draw) = (dir.clone(), e.clone(), draw.clone());
        c.run(move || -> std::io::Result<(String, usize)> { std::fs::create_dir_all(&d)?; use std::io::Write; let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(d.join(format!("{n}.param")))?; f.write_all(param_text(&p).as_bytes())?; Ok((n, p.len())) }, move |c, r| match r { Ok((n, k)) => { e.set_text(""); c.toast(&format!("Saved \"{n}\" with {k} values")); draw(); } Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => c.error("A snapshot with this name exists already. Choose another name."), Err(e) => c.error(&format!("Not saved: {e}")) });
    });
}
fn compare(f: &Rc<crate::form::Form>, out: &gtk::Box, name: &str, saved: Vec<(String, f32)>) {
    while let Some(w) = out.first_child() { out.remove(&w); } let d = differing(&saved, &f.m.params.borrow()); let card = ui::vbox(0); card.add_css_class("setup-card"); let h = ui::label(&if d.is_empty() { format!("\"{name}\" is the same as the vehicle now") } else { format!("\"{name}\" differs in {} values", d.len()) }, &["card-head"]); h.set_widget_name("snap-result"); card.append(&h);
    let gone = saved.iter().filter(|(n, _)| !f.m.has(n)).count(); if gone > 0 { card.append(&ui::wrapped(&format!("{gone} saved values do not exist in the firmware on the vehicle now."), &["card-body", "warn"])); }
        if !d.is_empty() { table(&card, &d.iter().take(300).map(|(n, a, b)| (n.clone(), format_value(*a), format_value(*b), f.m.meta(n).map(|m| m.display_name).unwrap_or_default())).collect::<Vec<_>>()); let f = f.clone(); actions(&card, &[named_button("snap-use", "Go back to these values", &["suggested-action"], move |_| { f.stage_all(d.iter().map(|(n, _, x)| (n.clone(), *x))); f.m.ctx().toast("Check the list below, then write"); }).upcast_ref()]); } out.append(&card);
}
#[cfg(test)]
mod tests { use super::*; #[test] fn names() { assert_eq!(clean(" ../a/b "), "_a_b"); assert_eq!(clean("before 1. flight"), "before 1. flight"); assert_eq!(clean("///"), "___"); } }
