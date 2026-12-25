//! Battery monitor: board and sensor presets, and calibration against a multimeter.
use crate::form::{dropdown, named_button, parse_number, plain_row, View};
use crate::logic::recalibrate;
use gtk4 as gtk;
use gtk::prelude::*;
use std::rc::Rc;
use typhon_core::params::format_value;
use typhon_ui::ui;

/// (name, voltage pin, current pin), from ArduPilot's board definitions.
const BOARDS: &[(&str, f32, f32)] = &[("Cube (all), Pixhawk 6X with analog module, mRo Pixracer Pro", 14.0, 15.0), ("Pixhawk 1, Pixracer, Pixhack", 2.0, 3.0), ("Pixhawk 4, CUAV V5 (FMUv5)", 0.0, 1.0), ("Pixhawk 6C", 8.0, 4.0), ("Holybro Durandal", 16.0, 17.0), ("Matek H743, Kakute H7", 10.0, 11.0), ("SpeedyBee / Matek F405, Spedix F405", 12.0, 11.0)];
/// (name, volts per volt, amperes per volt). Typical values of the maker; the calibration below makes them exact.
const SENSORS: &[(&str, f32, f32)] = &[("Power module 3DR / Holybro PM02 v1 (90 A)", 10.1, 17.0), ("Holybro PM02 v3, PM06, PM07 (120 A)", 18.182, 36.364), ("AttoPilot 45 A", 4.127, 13.66), ("AttoPilot 90 A", 15.7, 27.3), ("AttoPilot 180 A", 15.7, 54.64), ("Flight controller with 1:11 divider (current scale differs by ESC)", 11.0, 40.0)];

pub fn build(v: &Rc<View>) {
    let c = v.card("Now", ""); let now = ui::wrapped("", &["card-body", "big", "numeric"]); now.set_widget_name("batt-now"); c.append(&now); v.row(&c, &["BATT_MONITOR"], "How the battery is measured", "Analog for a power module on the POWER connector; ESC or DroneCAN for digital ones."); v.row(&c, &["BATT_CAPACITY"], "Battery capacity", "The remaining charge in percent is worked out from this.");
    v.on_state(move |_, s| { let b = s.and_then(|s| s.battery()); ui::set_text(&now, &match b { Some(b) if b.voltage.is_some() => format!("{} V   {} A   {}", ui::num(b.voltage, 2), ui::num(b.current, 1), b.remaining_pct.map_or("–".into(), |p| format!("{p} %"))), _ => "No battery data".into() }); });
    let (mult, amp) = (v.m.pick(&["BATT_VOLT_MULT"]), v.m.pick(&["BATT_AMP_PERVLT", "BATT_AMP_PERVOLT"]));
    let Some(mult) = mult else { v.note(if v.m.get("BATT_MONITOR") == Some(0.0) { "The remaining settings appear when a monitor is chosen and written. If they do not, restart the autopilot." } else { "This kind of monitor measures by itself and needs no scale." }, "dim"); return };
    let p = v.card("Presets", "Choosing one only fills in the values below; check them, then write.");
    let pick = |t: &str, help: &str, names: Vec<String>, name: &str, f: Box<dyn Fn(usize)>| { let mut l = vec!["Choose…".to_string()]; l.extend(names); let d = dropdown(&l); d.set_width_request(300); d.set_widget_name(name); d.connect_selected_notify(move |d| if d.selected() > 0 { f(d.selected() as usize - 1); }); plain_row(&p, t, help, &d); };
    if v.m.has("BATT_VOLT_PIN") { let f = v.f.clone(); pick("Autopilot", "Sets which pins measure", BOARDS.iter().map(|b| b.0.to_string()).collect(), "preset-board", Box::new(move |i| { let b = BOARDS[i]; f.stage_all([("BATT_VOLT_PIN".into(), b.1), ("BATT_CURR_PIN".into(), b.2)]); })); }
    { let f = v.f.clone(); pick("Power module", "Sets the scales; typical values", SENSORS.iter().map(|b| b.0.to_string()).collect(), "preset-sensor", Box::new(move |i| { let b = SENSORS[i]; f.stage_all([(mult.to_string(), b.1), (amp.unwrap_or("").to_string(), b.2)]); })); }
    let k = v.card("Calibrate", "Measure with a multimeter at the battery and enter the value while the vehicle shows its own. For the current, run the motors at a steady load (propellers on a secured vehicle, or a test load) and use a clamp meter.");
    for (title, unit, name, par) in [("Measured voltage", "V", "cal-volt", Some(mult)), ("Measured current", "A", "cal-amp", amp)] {
        let Some(par) = par else { continue }; let b = ui::hbox(6); let e = gtk::Entry::builder().placeholder_text(unit).width_chars(9).input_purpose(gtk::InputPurpose::Number).xalign(1.0).build(); e.set_widget_name(name); b.append(&e); let (f, e2) = (v.f.clone(), e.clone()); let volts = unit == "V";
        let go = named_button(&format!("{name}-go"), "Calculate scale", &[], move |_| { let ctx = f.m.ctx(); let Some(m) = parse_number(&e2.text()) else { return ctx.error("Enter the measured value as a number") }; let shown = ctx.state().and_then(|s| s.battery().and_then(|b| if volts { b.voltage } else { b.current })); let Some(shown) = shown else { return ctx.error("The vehicle reports no value to compare with") };
            // Corrects the scale in use on the vehicle, not an unwritten edit.
            match recalibrate(f.m.get(par).unwrap_or(0.0), shown, m) { Some(x) => { f.stage(par, x); ctx.toast(&format!("New scale {}. Write it, then compare again.", format_value(x))); } None => ctx.error("These two values are too far apart. Check the pins and the preset first.") } }); let e3 = go.downgrade(); e.connect_activate(move |_| if let Some(g) = e3.upgrade() { g.emit_clicked(); }); b.append(&go); plain_row(&k, title, "", &b);
    }
    for (n, t) in [(mult, "Voltage scale"), (amp.unwrap_or(""), "Current scale"), ("BATT_AMP_OFFSET", "Current sensor zero"), ("BATT_VOLT_PIN", "Voltage pin"), ("BATT_CURR_PIN", "Current pin")] { v.row(&k, &[n], t, ""); }
    v.note("Voltages for warnings and actions are in the Failsafes section.", "dim");
}
