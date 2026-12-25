//! ESC settings, ESC calibration and the motor test.
use crate::diagram::{place, spin, Diagram};
use crate::form::{actions, named_button, plain_row, View};
use crate::logic::{layout, motor_letter};
use crate::model::Model;
use gtk4 as gtk;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{atomic::{AtomicBool, Ordering::Relaxed}, Arc};
use std::time::{Duration, Instant};
use typhon_core::Vehicle;
use typhon_ui::{ui, Ctx};
use typhon_widgets::HoldButton;

/// The vehicle stops by itself this long after the last command, so a lost link stops the motor too.
const RUN_FOR: f32 = 1.0;

/// Tell the vehicle to stop without waiting for anything.
fn stop_now(v: &Vehicle, motor: u8) { let mut b = [0u8; 33]; b[0..4].copy_from_slice(&(motor as f32).to_le_bytes()); b[16..20].copy_from_slice(&1f32.to_le_bytes()); b[28..30].copy_from_slice(&209u16.to_le_bytes()); b[30] = v.id.sys; b[31] = v.id.comp; v.hub.send_raw(v.id.sys, 76, &b); }
/// Keep one motor running until `stop` is set.
fn run(v: &Vehicle, motor: u8, pct: f32, stop: &AtomicBool) -> typhon_core::Result<()> {
    let end = Instant::now() + Duration::from_secs(20); let mut r = Ok(()); while !stop.load(Relaxed) && Instant::now() < end { r = v.motor_test(motor, pct, RUN_FOR); if r.is_err() { break; } for _ in 0..15 { if stop.load(Relaxed) { break; } std::thread::sleep(Duration::from_millis(10)); } }
    stop_now(v, motor); r
}
struct Motor { test: u8, title: String, note: String, order: Option<u8> }
fn motors(m: &Model) -> Vec<Motor> {
    if m.facts(|f| f.rover()) {
        let used: Vec<i32> = (1..=16).filter_map(|i| m.get(&format!("SERVO{i}_FUNCTION"))).map(|v| v as i32).collect(); let mut v = vec![]; for (t, f, n, k) in [(1, 70, "Throttle", "Drive motor"), (2, 26, "Steering", "Moves the steering to the right"), (3, 73, "Left throttle", "Left side of a skid steering vehicle"), (4, 74, "Right throttle", "Right side of a skid steering vehicle")] { if used.contains(&f) { v.push(Motor { test: t, title: n.into(), note: k.into(), order: None }); } } return v;
    }
    let (c, t) = frame(m); let Some(l) = layout(c, t) else { return (1..=8).map(|i| Motor { test: i, title: format!("Motor {}", motor_letter(i)), note: "In test order".into(), order: Some(i) }).collect() }; let mut v: Vec<_> = l.iter().collect(); v.sort_by_key(|m| m.4);
    v.iter().map(|m| Motor { test: m.4, title: format!("{}: motor {}", motor_letter(m.4), m.0), note: if c == 7 && m.0 == 7 { "tail servo".into() } else { format!("{}, {}", place(m), spin(m.3)) }, order: Some(m.4) }).collect()
}
fn frame(m: &Model) -> (u8, u8) { let p = if m.has("FRAME_CLASS") { "FRAME" } else { "Q_FRAME" }; (m.get(&format!("{p}_CLASS")).unwrap_or(0.0) as u8, m.get(&format!("{p}_TYPE")).unwrap_or(0.0) as u8) }

pub fn build(v: &Rc<View>) {
    let rover = v.m.facts(|f| f.rover());
    let c = v.card("Motor test", if rover { "Lift the wheels off the ground. Each button runs one output while you hold it." } else { "Each button runs one motor while you hold it. Check that the right motor turns, in the direction drawn. To reverse one, swap two of its three wires or change it in the ESC software." });
    let ack = gtk::CheckButton::with_label(if rover { "The wheels are off the ground and nobody is near" } else { "All propellers are removed" }); ack.set_widget_name("props-off"); let ab = ui::vbox(0); ab.add_css_class("card-body"); ab.append(&ack); c.append(&ab);
    let sp = gtk::Scale::with_range(gtk::Orientation::Horizontal, 3.0, 50.0, 1.0); sp.set_value(8.0); sp.set_draw_value(true); sp.set_width_request(260); sp.set_value_pos(gtk::PositionType::Left); sp.set_format_value_func(|_, v| format!("{v:.0} %")); sp.set_widget_name("motor-throttle"); plain_row(&c, "Throttle", "Start low and raise it until the motor just turns.", &sp);
    let b = ui::hbox(20); b.add_css_class("card-body"); let d = Diagram::new(230, true); if !rover { let (k, t) = frame(&v.m); d.set(layout(k, t)); b.append(&d.area); }
    let g = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).min_children_per_line(1).max_children_per_line(3).homogeneous(true).hexpand(true).valign(gtk::Align::Center).row_spacing(8).column_spacing(8).build(); b.append(&g); c.append(&b); let say = ui::wrapped("", &["card-body"]); say.set_widget_name("motor-say"); c.append(&say);
    // The vehicle reports itself armed while a test runs, so "armed" counts only when no test is or just was running.
    let busy: Rc<Cell<Option<Instant>>> = Default::default(); let active: Rc<RefCell<Option<Arc<AtomicBool>>>> = Default::default(); let mut holds = vec![];
    for mt in motors(&v.m) {
        let h = HoldButton::new(&mt.title); h.set_sublabel(Some(&mt.note)); h.set_hold_time(0.5); h.set_widget_name(&format!("motor:{}", mt.test)); g.append(&h); let id = mt.test; let vehicle: Rc<RefCell<Option<Vehicle>>> = Default::default();
        { let (m, sp, busy, active, d, say, ack, vehicle, order, title) = (v.m.clone(), sp.clone(), busy.clone(), active.clone(), d.clone(), say.clone(), ack.clone(), vehicle.clone(), mt.order, mt.title.clone()); h.connect_confirmed(move |_| {
            let ctx = m.ctx(); let Some(veh) = ctx.vehicle() else { return ctx.error("No vehicle connected") }; if !ack.is_active() || active.borrow().is_some() || (m.armed() && busy.get().is_none()) { return; }
            let stop = Arc::new(AtomicBool::new(false)); *active.borrow_mut() = Some(stop.clone()); busy.set(Some(Instant::now())); *vehicle.borrow_mut() = Some(veh.clone()); d.set_active(order); let pct = sp.value() as f32; ui::set_level(&say, ""); ui::set_text(&say, &format!("{title} runs at {pct:.0} %. Let go to stop.")); let (busy, active, d, say) = (busy.clone(), active.clone(), d.clone(), say.clone());
            ctx.run(move || run(&veh, id, pct, &stop), move |c: &Rc<Ctx>, r| { *active.borrow_mut() = None; busy.set(Some(Instant::now())); d.set_active(None); match r { Ok(()) => ui::set_text(&say, "Stopped."), Err(e) => { ui::set_level(&say, "danger"); ui::set_text(&say, &format!("{e}")); c.error(&e.to_string()); } } });
        }); }
        { let (active, vehicle) = (active.clone(), vehicle.clone()); h.connect_released(move |_| { if let Some(s) = active.borrow().as_ref() { s.store(true, Relaxed); }
            if let Some(v) = vehicle.take() { stop_now(&v, id); } }); }
        holds.push(h);
    }
    { let active = active.clone(); c.connect_destroy(move |_| if let Some(s) = active.borrow().as_ref() { s.store(true, Relaxed); }); }
    { let (active, say) = (active.clone(), say.clone()); v.on_state(move |_, s| {
        let testing = active.borrow().is_some() || busy.get().is_some_and(|t| t.elapsed().as_millis() < 2500); if !testing { busy.set(None); } let armed = s.is_some_and(|s| s.armed) && !testing; let ok = s.is_some() && !armed && ack.is_active(); for h in &holds { if h.is_sensitive() != ok { h.set_sensitive(ok); } }
        if ack.is_sensitive() == armed { ack.set_sensitive(!armed); if armed { ack.set_active(false); } }
            if armed { ui::set_level(&say, "warn"); ui::set_text(&say, "The vehicle is armed. Disarm to test motors."); } else if say.has_css_class("warn") { ui::set_level(&say, ""); ui::set_text(&say, ""); }
    }); }

    let e = v.card("Speed controllers", ""); for (n, t, h) in [(&["MOT_PWM_TYPE", "Q_M_PWM_TYPE"][..], "Signal to the ESCs", "Normal PWM works with every ESC and needs calibration. DShot is digital and needs none, but only on outputs that support it."), (&["MOT_PWM_MIN", "Q_M_PWM_MIN"], "Lowest pulse", ""), (&["MOT_PWM_MAX", "Q_M_PWM_MAX"], "Highest pulse", ""), (&["MOT_SPIN_ARM", "Q_M_SPIN_ARM"], "Speed when armed", "Fraction of full throttle at which motors idle after arming."), (&["MOT_SPIN_MIN", "Q_M_SPIN_MIN"], "Lowest speed in flight", "Slightly above the speed when armed."), (&["MOT_SPIN_MAX", "Q_M_SPIN_MAX"], "Highest speed", ""), (&["MOT_THR_MIN"], "Lowest throttle", ""), (&["MOT_THR_MAX"], "Highest throttle", ""), (&["MOT_SLEWRATE"], "Throttle change limit", ""), (&["SERVO_BLH_AUTO"], "ESC software passthrough (BLHeli)", ""), (&["SERVO_DSHOT_ESC"], "DShot ESC type", ""), (&["SERVO_BLH_POLES"], "Magnets in each motor", "Count the magnets in the bell; needed for correct speed telemetry.")] { v.row(&e, n, t, h); }
    if let Some(p) = v.m.pick(&["ESC_CALIBRATION", "Q_ESC_CAL"]) {
        let k = v.card("ESC calibration", "Teaches PWM speed controllers the lowest and highest pulse, so that all motors start together. Not needed for DShot or DroneCAN."); let l = ui::wrapped("", &["card-body"]); k.append(&l);
        if p == "Q_ESC_CAL" { ui::set_text(&l, "Remove all propellers. Choose the method, write it, and follow the QuadPlane ESC calibration page of the ArduPilot wiki."); v.row(&k, &[p], "", ""); return; }
        ui::set_text(&l, "1. Remove all propellers.\n2. Press the button, then disconnect USB and the battery.\n3. Connect the battery. The autopilot calibrates by itself: the ESCs beep for full throttle, then for low throttle.\n4. Press the safety switch if there is one, and wait for the long final beep.\n5. Disconnect and connect the battery again. The next start is normal.");
        let ok = gtk::CheckButton::with_label("All propellers are removed"); ok.set_widget_name("esc-props-off"); let (m, ok2) = (v.m.clone(), ok.clone());
        let go = named_button("esc-cal", "Calibrate at next start", &["suggested-action"], move |_| { let c = m.ctx(); if m.armed() { return c.error("The vehicle is armed. Disarm first."); }
            if !ok2.is_active() { return c.error("Remove the propellers first, then tick the box."); } let m2 = m.clone(); c.confirm("Calibrate the ESCs at the next start?", "All motors get full throttle at the next start with a battery. With propellers on, this causes injury.", "Calibrate at next start", true, move |_| m2.write(vec![(p.into(), 3.0)], |c, r| match &r[0].2 { Ok(_) => c.toast("Ready. Disconnect USB and battery now, then connect the battery."), Err(e) => c.error(e) })); });
        let go2 = go.downgrade(); go.set_sensitive(false); ok.connect_toggled(move |o| if let Some(g) = go2.upgrade() { g.set_sensitive(o.is_active()) }); let m3 = v.m.clone(); let undo = named_button("esc-undo", "Do not calibrate", &[], move |_| m3.write(vec![(p.into(), 0.0)], |c, r| match &r[0].2 { Ok(_) => c.toast("The next start is normal"), Err(e) => c.error(e) })); let (f, u) = (v.f.clone(), undo.downgrade()); v.on_sync(move || if let Some(u) = u.upgrade() { u.set_visible(f.m.get(p) == Some(3.0)); }); actions(&k, &[ok.upcast_ref(), go.upcast_ref(), undo.upcast_ref()]);
    }
}
