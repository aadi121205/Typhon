//! Radio calibration and channel order.
use crate::form::{actions, named_button, View};
use crate::logic::{stick, RadioCapture};
use crate::model::Model;
use gtk4 as gtk;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use typhon_ui::ui;
use typhon_widgets::{ServoBars, ServoChannel};

#[derive(Clone, Copy, PartialEq)]
enum Step { Idle, Moving, Resting, Review }

/// Stick names with their channels (from 0), by the mapping parameters.
pub fn sticks(m: &Model) -> Vec<(&'static str, usize)> {
    let ch = |n: &str, d: usize| m.get(n).map(|v| v as usize).filter(|v| (1..=16).contains(v)).unwrap_or(d) - 1; let rover = m.facts(|f| f.rover());
    if rover { vec![("Steering", ch("RCMAP_ROLL", 1)), ("Throttle", ch("RCMAP_THROTTLE", 3))] } else { vec![("Roll", ch("RCMAP_ROLL", 1)), ("Pitch", ch("RCMAP_PITCH", 2)), ("Throttle", ch("RCMAP_THROTTLE", 3)), ("Yaw", ch("RCMAP_YAW", 4))] }
}
fn direction(name: &str, x: f32) -> String { let p = (x.abs() * 100.0).round(); if name == "Throttle" { return format!("Throttle {:.0} %", (x + 1.0) * 50.0); }
    if p < 4.0 { return format!("{name} centred"); } let w = match (name, x > 0.0) { ("Pitch", true) => "nose up", ("Pitch", false) => "nose down", (_, true) => "right", _ => "left" }; format!("{name} {w} {p:.0} %") }

pub fn build(v: &Rc<View>) {
    let c = v.card("Calibrate", "Switch the transmitter on. Propellers off, or the vehicle disarmed and secured.");
    let bars = ServoBars::new(); let bb = ui::vbox(8); bb.add_css_class("card-body"); bb.append(&bars); let heard = ui::label("", &["numeric"]); heard.set_wrap(true); heard.set_widget_name("radio-heard"); bb.append(&heard); c.append(&bb);
    let text = ui::wrapped("", &["card-body"]); text.set_widget_name("radio-text"); c.append(&text); let step = Rc::new(Cell::new(Step::Idle)); let cap: Rc<RefCell<RadioCapture>> = Default::default();
    let go = named_button("radio-next", "Start calibration", &["suggested-action"], |_| {}); let stop = named_button("radio-cancel", "Cancel", &[], |_| {}); actions(&c, &[go.upcast_ref(), stop.upcast_ref()]);
    let low = { let m = v.m.clone(); move || if m.facts(|f| f.rover()) { None } else { Some(sticks(&m)[2].1) } };
    let show = { let (step, text, go, stop, cap, m, low) = (step.clone(), text.clone(), go.downgrade(), stop.downgrade(), cap.clone(), v.m.clone(), low.clone()); Rc::new(move || { let (Some(go), Some(stop)) = (go.upgrade(), stop.upgrade()) else { return };
        ui::set_level(&text, ""); stop.set_visible(step.get() != Step::Idle);
        let (t, b) = match step.get() {
            Step::Idle => ("Bars show what the receiver sends now. Lines mark the stored range.".to_string(), "Start calibration"),
            Step::Moving => ("1 of 3: Move both sticks in full circles and every switch and knob to both ends. The bars remember the extremes.".into(), "All moved"),
            Step::Resting => (if low().is_some() { "2 of 3: Let the sticks return to the centre and pull the throttle all the way down.".into() } else { "2 of 3: Let the sticks return to the centre.".to_string() }, "Sticks are at rest"),
            Step::Review => { let cap = cap.borrow(); let p = cap.problems(&sticks(&m), low()); let r = cap.result(low()); let mut t = format!("3 of 3: {} channels will be written.\n", r.iter().flatten().count()); for (i, x) in r.iter().enumerate() { if let Some(x) = x { t.push_str(&format!("Channel {}: {} – {}, rest {}\n", i + 1, x.min, x.max, x.trim)); } } if !p.is_empty() { t.push_str(&format!("\nCheck this first:\n{}", p.join("\n"))); ui::set_level(&text, "warn"); } (t.trim_end().into(), "Write to vehicle") }
        }; ui::set_text(&text, &t); go.set_label(b);
    }) }; show();
    { let (s, sh) = (step.clone(), show.clone()); stop.connect_clicked(move |_| { s.set(Step::Idle); sh(); }); }
    { let (step, cap, m, low, sh) = (step.clone(), cap.clone(), v.m.clone(), low.clone(), show.clone()); go.connect_clicked(move |b| {
        let ctx = m.ctx(); match step.get() {
            Step::Idle => { if m.armed() { return ctx.error("The vehicle is armed. Disarm before calibrating the radio."); }
                if ctx.state().is_none_or(|s| s.rc.iter().all(|v| *v == 0)) { return ctx.error("No receiver signal. Check that the transmitter is on and bound, and how the receiver is wired."); } *cap.borrow_mut() = Default::default(); step.set(Step::Moving); }
            Step::Moving => step.set(Step::Resting), Step::Resting => step.set(Step::Review),
            Step::Review => {
                let r = cap.borrow().result(low()); let items: Vec<(String, f32)> = r.iter().enumerate().filter_map(|(i, x)| x.map(|x| (i + 1, x))).flat_map(|(i, x)| [(format!("RC{i}_MIN"), x.min as f32), (format!("RC{i}_MAX"), x.max as f32), (format!("RC{i}_TRIM"), x.trim as f32)]).filter(|(n, _)| m.has(n)).collect(); if items.is_empty() { return ctx.error("No channel moved, so there is nothing to write"); }
                b.set_sensitive(false); let (b, s, sh, n) = (b.clone(), step.clone(), sh.clone(), items.len() / 3); m.write(items, move |c, r| { b.set_sensitive(true); let e: Vec<_> = r.iter().filter_map(|x| x.2.as_ref().err()).collect(); if e.is_empty() { s.set(Step::Idle); sh(); c.toast(&format!("Radio calibrated: {n} channels stored")); } else { c.error(&format!("{} values not written: {}", e.len(), e[0])); } }); return;
            }
        } sh();
    }); }
    let (m, f, step2, last) = (v.m.clone(), v.f.clone(), step.clone(), Cell::new(0usize));
    v.on_state(move |_, s| {
        let rc = s.map(|s| s.rc.clone()).unwrap_or_default(); let calibrating = matches!(step2.get(), Step::Moving | Step::Resting); if step2.get() == Step::Moving || step2.get() == Step::Resting { cap.borrow_mut().feed(&rc); }
        let n = rc.len().max(last.get()).clamp(8, 16); last.set(n); let st = sticks(&m); let cap = cap.borrow();
        bars.set_channels(&(0..n).map(|i| { let g = |x: &str| f.value(&format!("RC{}_{x}", i + 1)); let seen = cap.seen.get(i).copied().flatten().filter(|_| calibrating); ServoChannel { number: i as u8 + 1, label: st.iter().find(|x| x.1 == i).map(|x| x.0.to_string()).unwrap_or_else(|| if m.get("FLTMODE_CH").or_else(|| m.get("MODE_CH")) == Some(i as f32 + 1.0) { "Mode".into() } else { String::new() }), value: rc.get(i).copied().filter(|v| *v > 0), min: seen.map(|s| s.0).or(g("MIN").map(|v| v as u16)), trim: if calibrating { None } else { g("TRIM").map(|v| v as u16) }, max: seen.map(|s| s.1).or(g("MAX").map(|v| v as u16)), reversed: g("REVERSED").is_some_and(|v| v != 0.0) } }).collect::<Vec<_>>());
        let t = if rc.iter().all(|v| *v == 0) { "No receiver signal".to_string() } else { format!("The vehicle understands: {}", st.iter().filter_map(|(name, i)| { let g = |x: &str, d: f32| f.value(&format!("RC{}_{x}", i + 1)).unwrap_or(d); let trim = if *name == "Throttle" { (g("MIN", 1100.0) + g("MAX", 1900.0)) / 2.0 } else { g("TRIM", 1500.0) }; Some(direction(name, stick(*rc.get(*i)?, g("MIN", 1100.0), trim, g("MAX", 1900.0), g("REVERSED", 0.0) != 0.0)?)) }).collect::<Vec<_>>().join("  ·  ")) }; ui::set_text(&heard, &t);
    });
    let d = v.card("Direction", "Move one stick at a time and compare with the line above. If a direction is wrong, reverse the channel here or in the transmitter, not both.");
    for (name, i) in sticks(&v.m) { v.row(&d, &[&format!("RC{}_REVERSED", i + 1)], &format!("Reverse {}", name.to_lowercase()), ""); }
    let o = v.card("Channel order", "Which channel carries which stick. Most transmitters use roll, pitch, throttle, yaw (AETR). Changing this needs a restart and a new calibration.");
    for (n, t) in [("RCMAP_ROLL", if v.m.facts(|f| f.rover()) { "Steering" } else { "Roll (aileron)" }), ("RCMAP_PITCH", "Pitch (elevator)"), ("RCMAP_THROTTLE", "Throttle"), ("RCMAP_YAW", "Yaw (rudder)")] { v.row(&o, &[n], t, ""); }
    let e = v.card("Receiver", ""); v.row(&e, &["RC_PROTOCOLS"], "Accepted protocols", ""); v.row(&e, &["RSSI_TYPE"], "Signal strength source", ""); v.row(&e, &["RC_OPTIONS"], "Options", "");
    let sw = v.card("Functions of other channels", "What a switch or knob does besides choosing the flight mode."); for i in 5..=16 { v.row(&sw, &[&format!("RC{i}_OPTION")], &format!("Channel {i}"), ""); }
}
#[cfg(test)]
mod tests { #[test] fn words() { assert_eq!(super::direction("Pitch", -0.5), "Pitch nose down 50 %"); assert_eq!(super::direction("Throttle", -1.0), "Throttle 0 %"); assert_eq!(super::direction("Yaw", 0.01), "Yaw centred"); } }
