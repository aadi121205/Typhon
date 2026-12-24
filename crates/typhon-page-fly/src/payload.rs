//! Servos, relays, camera, gimbal and gripper, and a free command for tests. Out of the way until asked for.
use crate::procedures as pr;
use gtk::prelude::*;
use gtk4 as gtk;
use std::rc::Rc;
use typhon_core::VehicleState;
use typhon_plan::commands as cmd;
use typhon_ui::{ui, Ctx};

const SERVOS: std::ops::RangeInclusive<u8> = 1..=16;

fn head(t: &str) -> gtk::Label { let l = ui::label(t, &["heading"]); l.set_margin_top(6); l }
fn row(label: &str) -> gtk::Box { let r = ui::hbox(6); let l = ui::label(label, &["dim"]); l.set_hexpand(true); r.append(&l); r }
/// Label, toast and command of one button.
type Action<'a> = (&'a str, &'a str, fn(&typhon_core::Vehicle) -> typhon_core::Result<()>);
fn pair(c: &Rc<Ctx>, a: Action, b: Action) -> gtk::Box {
    let r = ui::hbox(6); r.set_homogeneous(true); for (l, ok, f) in [a, b] { let (c, ok) = (c.clone(), ok.to_string()); r.append(&ui::button(l, &[], move |_| c.command(&ok, f))); } r
}

pub fn servos(ctx: &Rc<Ctx>) -> gtk::Widget {
    let b = ui::vbox(6); let key = "fly.servo_ends";
    let (lo, hi) = ctx.config.borrow().extra.get(key).and_then(|s| { let (a, b) = s.split_once(',')?; Some((a.parse().ok()?, b.parse().ok()?)) }).unwrap_or((1100.0, 1900.0));
    let r = row("Low and high, µs"); let sp = |v: f64| { let s = gtk::SpinButton::with_range(500.0, 2500.0, 50.0); s.set_value(v); s.set_width_chars(4); s }; let (lo, hi) = (sp(lo), sp(hi)); r.append(&lo); r.append(&hi); b.append(&r);
    for s in [&lo, &hi] { let (c, lo, hi) = (ctx.clone(), lo.clone(), hi.clone()); s.connect_value_changed(move |_| { let v = format!("{},{}", lo.value(), hi.value()); c.save_config(|c| { c.extra.insert(key.into(), v); }); }); }
    b.append(&ui::wrapped("Only outputs that no function of the autopilot uses can be moved here; it refuses the others.", &["dim", "caption"]));
    let mut now = vec![];
    for n in SERVOS {
        let r = ui::hbox(4); let l = ui::label(&format!("{n}"), &["heading"]); l.set_width_chars(2); r.append(&l); let v = ui::label("–", &["numeric", "dim"]); v.set_width_chars(5); v.set_hexpand(true); r.append(&v); now.push(v);
        for (t, f) in [("Low", 0.0), ("Mid", 0.5), ("High", 1.0)] { let (c, lo, hi) = (ctx.clone(), lo.clone(), hi.clone()); let x = ui::button(t, &["fly-small"], move |_| { let p = (lo.value() + (hi.value() - lo.value()) * f).round() as u16; c.command("", move |v| v.set_servo(n, p)); }); x.set_widget_name(&format!("fly-servo-{n}-{t}")); r.append(&x); }
        b.append(&r);
    }
    b.append(&head("Relays"));
    for n in 0..6u8 { let r = row(&format!("Relay {}", n + 1)); for (t, on) in [("Off", false), ("On", true)] { let c = ctx.clone(); r.append(&ui::button(t, &["fly-small"], move |_| c.command(&format!("Relay {} {}", n + 1, if on { "on" } else { "off" }), move |v| v.set_relay(n, on)))); } b.append(&r); }
    ctx.on_state(&b, move |_, st: Option<&VehicleState>| for (i, l) in now.iter().enumerate() { ui::set_text(l, &st.and_then(|s| s.servos.get(i)).filter(|v| **v > 0).map(|v| v.to_string()).unwrap_or("–".into())); });
    b.upcast()
}

pub fn payload(ctx: &Rc<Ctx>) -> gtk::Widget {
    let b = ui::vbox(6); b.append(&head("Camera")); let c = ctx.clone(); let t = ui::button("Take a picture", &[], move |_| c.command("Picture taken", pr::camera_trigger)); t.set_widget_name("fly-camera"); b.append(&t);
    b.append(&pair(ctx, ("Record", "Camera is recording", |v| pr::camera_video(v, true)), ("Stop", "Camera stopped", |v| pr::camera_video(v, false))));
    b.append(&head("Gimbal")); let sc = |lo: f64, hi: f64, name: &str| { let s = gtk::Scale::with_range(gtk::Orientation::Horizontal, lo, hi, 1.0); s.set_value(0.0); s.set_draw_value(true); s.set_value_pos(gtk::PositionType::Right); s.set_hexpand(true); s.set_digits(0); s.set_widget_name(name); s.add_mark(0.0, gtk::PositionType::Bottom, None); s };
    let (pitch, yaw) = (sc(-90.0, 30.0, "fly-gimbal-pitch"), sc(-180.0, 180.0, "fly-gimbal-yaw"));
    for (l, s) in [("Pitch, down is negative", &pitch), ("Yaw from the nose", &yaw)] { b.append(&ui::label(l, &["dim", "caption"])); b.append(s); }
    // Dragging makes many changes; send the newest at most four times a second.
    let pending = Rc::new(std::cell::Cell::new(false));
    let send = { let (c, p, y) = (ctx.clone(), pitch.clone(), yaw.clone()); Rc::new(move || { if pending.replace(true) { return; } let (c, p, y, d) = (c.clone(), p.clone(), y.clone(), pending.clone()); gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(250), move || { d.set(false); let (a, b) = (p.value() as f32, y.value() as f32); c.command("", move |v| pr::gimbal(v, a, b)); }); }) };
    for s in [&pitch, &yaw] { let f = send.clone(); s.connect_value_changed(move |_| f()); }
    let r = ui::hbox(6); r.set_homogeneous(true); for (t, a) in [("Forward", 0.0), ("Down", -90.0)] { let (p, y, f) = (pitch.clone(), yaw.clone(), send.clone()); r.append(&ui::button(t, &[], move |_| { p.set_value(a); y.set_value(0.0); f(); })); } b.append(&r);
    b.append(&ui::wrapped("To point at a place, right click on the map.", &["dim", "caption"]));
    b.append(&head("Gripper")); b.append(&pair(ctx, ("Grab", "Gripper closed", |v| pr::gripper(v, true)), ("Release", "Gripper open", |v| pr::gripper(v, false)))); b.upcast()
}

/// A MAV_CMD by number or name, with or without the prefix.
pub fn command_number(t: &str) -> Option<u16> { let t = t.trim(); t.parse().ok().or_else(|| cmd::by_name(t.to_uppercase().trim_start_matches("MAV_CMD_")).map(|i| i.id)) }
/// Empty fields are 0; "nan" is allowed because MAVLink uses it for "leave alone".
pub fn parameters(t: &[String]) -> Result<[f32; 7], String> { let mut p = [0.0; 7]; for (i, s) in t.iter().take(7).enumerate() { let s = s.trim(); if !s.is_empty() { p[i] = s.replace(',', ".").parse().map_err(|_| format!("Parameter {}: '{s}' is not a number", i + 1))?; } } Ok(p) }

pub fn tests(ctx: &Rc<Ctx>) -> gtk::Widget {
    let b = ui::vbox(6); b.append(&ui::wrapped("Sends any MAVLink command to the vehicle. The answer appears at the bottom of the window.", &["dim", "caption"]));
    let id = gtk::Entry::builder().placeholder_text("Number or name, like 183 or DO_SET_SERVO").build(); id.set_widget_name("fly-test-cmd"); b.append(&id); let title = ui::wrapped("", &["dim", "caption"]); b.append(&title);
    let g = gtk::Grid::builder().row_spacing(4).column_spacing(8).build(); let mut e = vec![]; let mut l = vec![];
    for i in 0..7 { let t = ui::label(&format!("Parameter {}", i + 1), &["dim"]); t.set_hexpand(true); t.set_ellipsize(gtk::pango::EllipsizeMode::End); let x = gtk::Entry::builder().placeholder_text("0").width_chars(9).max_width_chars(9).build(); x.set_widget_name(&format!("fly-test-p{}", i + 1)); g.attach(&t, 0, i, 1, 1); g.attach(&x, 1, i, 1, 1); l.push(t); e.push(x); } b.append(&g);
    id.connect_changed(move |x| { let i = command_number(&x.text()).and_then(cmd::info); title.set_text(&i.map(|i| format!("{} ({}): {}", i.name, i.id, i.title)).unwrap_or_default()); for (n, l) in l.iter().enumerate() { let f = i.and_then(|i| match n { 0..=3 => i.params[n].as_ref(), 4 => i.x.as_ref(), 5 => i.y.as_ref(), _ => i.z.as_ref() }); l.set_text(&f.map(|f| f.label.to_string()).unwrap_or(format!("Parameter {}", n + 1))); } });
    let c = ctx.clone(); let go = ui::button("Send…", &[], move |_| {
        let Some(n) = command_number(&id.text()) else { return c.error("Give a command number, or the name of a mission command") }; let p = match parameters(&e.iter().map(|e| e.text().to_string()).collect::<Vec<_>>()) { Ok(p) => p, Err(e) => return c.error(&e) };
        let name = cmd::name(n); let Some(v) = c.vehicle() else { return c.error("No vehicle connected") }; let armed = c.state().is_some_and(|s| s.armed); let t = name.clone();
        c.confirm(&format!("Send {name} to vehicle {}?", v.id.sys), &format!("Parameters: {}{}", p.map(|x| x.to_string()).join(", "), if armed { "\nThe vehicle is ARMED." } else { "" }), "Send", armed, move |c| c.run(move || v.command(&t, n, p), move |c, r| match r { Ok(()) => c.toast(&format!("{name}: accepted")), Err(e) => c.error(&e.to_string()) }));
    }); go.set_widget_name("fly-test-send"); b.append(&go); b.upcast()
}
#[cfg(test)]
mod tests_ {
    use super::*;
    #[test]
    fn commands_by_number_and_name() { assert_eq!(command_number(" 183 "), Some(183)); assert_eq!(command_number("mav_cmd_do_set_servo"), Some(183)); assert_eq!(command_number("DO_SET_SERVO"), Some(183)); assert_eq!(command_number("70000"), None); assert_eq!(command_number(""), None); }
    #[test]
    fn parameter_text() { let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>(); assert_eq!(parameters(&s(&["9", " 1,5", ""])).unwrap()[..3], [9.0, 1.5, 0.0]); assert!(parameters(&s(&["nan"])).unwrap()[0].is_nan()); assert!(parameters(&s(&["1", "x"])).unwrap_err().contains("Parameter 2")); }
}
