//! Accelerometer calibration: six guided positions, the quick version, level, gyro and barometer.
use crate::form::{actions, named_button, View};
use gtk4 as gtk;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{atomic::{AtomicBool, Ordering::Relaxed}, Arc};
use std::time::Duration;
use typhon_core::{vehicle::{AccelEvent, AccelStep}, Vehicle};
use typhon_ui::{ui, Ctx};
use typhon_widgets::{AttitudeCube, CalPose};

#[derive(Default)]
struct Run { confirm: Arc<AtomicBool>, stop: Arc<AtomicBool> }
fn pose(s: AccelStep) -> CalPose { match s { AccelStep::Level => CalPose::Level, AccelStep::Left => CalPose::LeftSide, AccelStep::Right => CalPose::RightSide, AccelStep::NoseDown => CalPose::NoseDown, AccelStep::NoseUp => CalPose::NoseUp, AccelStep::Back => CalPose::Back } }

/// Runs on a worker until the vehicle reports the outcome or the user gives up.
fn calibrate(v: &Vehicle, confirm: &AtomicBool, stop: &AtomicBool, say: &dyn Fn(AccelStep)) -> Result<bool, String> {
    let mut cal = v.calibrate_accel().map_err(|e| e.to_string())?; let mut quiet = 0;
    loop {
        if stop.load(Relaxed) { return Err("Stopped. The old calibration is still in use.".into()); }
        if confirm.swap(false, Relaxed) { cal.confirm(); quiet = 0; }
        match cal.next(Duration::from_millis(150)) { Some(AccelEvent::Place(s)) => { say(s); quiet = 0; } Some(AccelEvent::Success) => return Ok(true), Some(AccelEvent::Failed) => return Ok(false), None => { quiet += 1; if quiet % 100 == 0 && v.state().map_or(true, |s| s.link_lost()) { return Err("The link was lost during the calibration.".into()); } } }
    }
}

pub fn build(v: &Rc<View>) {
    let c = v.card("Six positions", "Do this once for every new autopilot. Hold the vehicle still in each position; it need not be exact to the degree. About one minute.");
    let steps = ui::hbox(6); steps.add_css_class("steps"); steps.add_css_class("card-body"); let labels: Vec<gtk::Label> = CalPose::ALL.iter().enumerate().map(|(i, p)| { let l = ui::label(&format!("{} {}", i + 1, short(*p)), &[]); steps.append(&l); l }).collect(); c.append(&steps);
    let mid = ui::hbox(20); mid.add_css_class("card-body"); let cube = AttitudeCube::new(); cube.set_size_request(250, 200); mid.append(&cube); let txt = ui::vbox(8); txt.set_valign(gtk::Align::Center); txt.set_hexpand(true); let big = ui::wrapped("Ready", &["big"]); big.set_widget_name("accel-step"); let hint = ui::wrapped("Take the propellers off or keep clear of them, then start.", &["dim"]); hint.set_widget_name("accel-hint"); let angle = ui::label("", &["numeric"]); for w in [&big, &hint, &angle] { txt.append(w); } mid.append(&txt); c.append(&mid);
    let run: Rc<RefCell<Option<Run>>> = Default::default(); let want: Rc<Cell<Option<CalPose>>> = Default::default();
    let next = named_button("accel-next", "It is in this position", &["suggested-action"], |_| {}); let start = named_button("accel-start", "Start", &["suggested-action"], |_| {}); let stop = named_button("accel-stop", "Stop", &[], |_| {}); next.set_visible(false); stop.set_visible(false); actions(&c, &[start.upcast_ref(), next.upcast_ref(), stop.upcast_ref()]);
    { let (r, h, b) = (run.clone(), hint.clone(), next.clone()); next.connect_clicked(move |_| if let Some(r) = r.borrow().as_ref() { r.confirm.store(true, Relaxed); b.set_sensitive(false); ui::set_text(&h, "Measuring. Keep it still…"); }); }
    { let r = run.clone(); stop.connect_clicked(move |_| if let Some(r) = r.borrow().as_ref() { r.stop.store(true, Relaxed); }); }
    // Leaving the section ends the worker.
    { let r = run.clone(); c.connect_destroy(move |_| if let Some(r) = r.borrow().as_ref() { r.stop.store(true, Relaxed); }); }
    {
        let (m, run, want, cube, big, hint, next, stop, labels) = (v.m.clone(), run.clone(), want.clone(), cube.clone(), big.clone(), hint.clone(), next.clone(), stop.clone(), labels.clone());
        start.connect_clicked(move |start| {
            let ctx = m.ctx(); let Some(veh) = ctx.vehicle() else { return ctx.error("No vehicle connected") }; if m.armed() { return ctx.error("The vehicle is armed. Disarm before calibrating."); }
            let r = Run::default(); let (cf, st) = (r.confirm.clone(), r.stop.clone()); *run.borrow_mut() = Some(r); start.set_visible(false); stop.set_visible(true); next.set_visible(true); next.set_sensitive(false); cube.set_done(false); ui::set_level(&big, ""); ui::set_text(&big, "Starting…"); for l in &labels { l.set_css_classes(&[]); }
            let place = { let (want, cube, big, hint, next, labels) = (want.clone(), cube.clone(), big.clone(), hint.clone(), next.clone(), labels.clone()); move |_: &Rc<Ctx>, s: AccelStep| { let p = pose(s); want.set(Some(p)); cube.set_pose(Some(p)); ui::set_text(&big, long(p)); ui::set_text(&hint, "Hold it still, then press the button."); next.set_sensitive(true); let at = CalPose::ALL.iter().position(|x| *x == p).unwrap_or(0); for (i, l) in labels.iter().enumerate() { l.set_css_classes(if i < at { &["past"] } else if i == at { &["now"] } else { &[] }); } } };
            let (m, run, want, cube, big, hint, next, stop, labels, start) = (m.clone(), run.clone(), want.clone(), cube.clone(), big.clone(), hint.clone(), next.clone(), stop.clone(), labels.clone(), start.clone());
            ctx.run_progress(move |p| calibrate(&veh, &cf, &st, &|s| p(s)), place, move |c, r| {
                *run.borrow_mut() = None; want.set(None); cube.set_pose(None); start.set_visible(true); start.set_label("Start again"); next.set_visible(false); stop.set_visible(false);
                let (t, h, l) = match r { Ok(true) => { for l in &labels { l.set_css_classes(&["past"]); } cube.set_done(true); m.need_reboot("accelerometer calibration"); m.refetch(); ("Calibrated", "The new values are stored. Restart the autopilot, then set the level position below.".to_string(), "ok") } Ok(false) => ("Not accepted", "The measurements do not fit together. Usually the vehicle moved, or a position was wrong. Try again.".into(), "danger"), Err(e) => ("Not calibrated", e, "warn") };
                ui::set_text(&big, t); ui::set_level(&big, l); ui::set_text(&hint, &h); if l != "ok" { c.error(&format!("Accelerometer calibration: {h}")); }
            });
        });
    }
    { let (cube, angle, want, start) = (cube.clone(), angle.clone(), want.clone(), start.clone()); v.on_state(move |_, s| {
        let a = s.and_then(|s| Some((s.roll? as f64, s.pitch? as f64, s.yaw.unwrap_or(0.0) as f64))); cube.set_attitude(a); start.set_sensitive(s.is_some_and(|s| !s.armed));
        match (want.get(), a) { (Some(p), Some((r, q, _))) => { let e = p.error_deg(r, q); ui::set_text(&angle, &format!("{e:.0}° from this position")); ui::set_level(&angle, if e < 20.0 { "ok" } else { "warn" }); } _ => ui::set_text(&angle, "") }
    }); }
    let q = v.card("Other calibrations", "Keep the vehicle still. Each takes a few seconds.");
    let row = |name: &'static str, title: &str, help: &str, ok: &'static str, reboot: bool, f: fn(&Vehicle) -> typhon_core::Result<()>| { let (m, b) = (v.m.clone(), gtk::Button::with_label("Calibrate")); b.set_widget_name(name); b.connect_clicked(move |b| { let c = m.ctx(); if m.armed() { return c.error("The vehicle is armed. Disarm before calibrating."); } let Some(v) = c.vehicle() else { return c.error("No vehicle connected") }; b.set_sensitive(false); let (b, m) = (b.clone(), m.clone()); c.run(move || f(&v), move |c, r| { b.set_sensitive(true); match r { Ok(()) => { c.toast(ok); if reboot { m.need_reboot("accelerometer calibration"); } m.refetch(); } Err(e) => c.error(&e.to_string()) } }); }); crate::form::plain_row(&q, title, help, &b); };
    row("cal-level", "Level position", "Place the vehicle the way it flies level, for example on its landing gear on a flat table. Removes slow drift and a tilted horizon.", "Level position stored", false, |v| v.calibrate_level());
    row("cal-simple", "Quick accelerometer calibration", "One level position only, for vehicles too large to turn over. Less exact than six positions.", "Accelerometer calibrated", true, |v| v.calibrate_accel_simple());
    row("cal-gyro", "Gyroscopes", "Done by the autopilot at every start; needed only if it was moved while starting.", "Gyroscopes calibrated", false, |v| v.calibrate_gyro());
    row("cal-baro", "Barometer and airspeed zero", "Sets the present pressure as ground level. Cover the pitot tube loosely.", "Ground pressure stored", false, |v| v.calibrate_baro());
    let o = v.card("Mounting", ""); v.row(&o, &["AHRS_ORIENTATION"], "How the autopilot is mounted", "Relative to arrow forward, flat, right side up. Set this before calibrating."); 
}
fn short(p: CalPose) -> &'static str { match p { CalPose::Level => "Level", CalPose::LeftSide => "Left", CalPose::RightSide => "Right", CalPose::NoseDown => "Nose down", CalPose::NoseUp => "Nose up", CalPose::Back => "Back" } }
fn long(p: CalPose) -> &'static str { match p { CalPose::Level => "Place it level", CalPose::LeftSide => "Place it on its left side", CalPose::RightSide => "Place it on its right side", CalPose::NoseDown => "Point the nose straight down", CalPose::NoseUp => "Point the nose straight up", CalPose::Back => "Lay it on its back" } }
