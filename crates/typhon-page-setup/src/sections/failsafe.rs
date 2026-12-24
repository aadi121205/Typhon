//! Failsafes by cause, each with a sentence that says what will happen.
use crate::form::View;
use crate::setup::noun;
use gtk4 as gtk;
use gtk::prelude::*;
use std::rc::Rc;
use typhon_core::params::format_value;
use typhon_ui::ui;

/// "RTL" and friends in words.
fn act(t: &str) -> String {
    let l = t.to_lowercase(); let l = l.trim(); if l.contains("warn only") || l.contains("report only") || l.starts_with("disabled") || l == "none" || l == "nothing" { return "only warns".into(); }
    match l { "rtl" | "returntolaunch" | "enabled always rtl" => "returns to launch".into(), "land" | "enabled always land" => "lands where it is".into(), "hold" => "stops and holds".into(), "smartrtl or rtl" | "enabled always smartrtl or rtl" => "goes back along its path, or straight home if it cannot".into(), "smartrtl or land" | "enabled always smartrtl or land" => "goes back along its path, or lands if it cannot".into(), "smartrtl or hold" => "goes back along its path, or holds if it cannot".into(), "terminate" => "STOPS ITS MOTORS and falls".into(), "glide" => "glides with the motor off".into(), "continue" => "continues".into(), _ => format!("does: {}", t.trim()) }
}

/// Text and whether it is a warning, from a value getter and a choice-name getter.
type Sentence = Box<dyn Fn(&dyn Fn(&str) -> Option<f32>, &dyn Fn(&str) -> String) -> (String, bool)>;
pub fn build(v: &Rc<View>) {
    let n = noun(v.m.class.get()); let (copter, plane, rover) = v.m.facts(|f| (f.copter(), f.plane(), f.rover()));
    // Sentence at the top of a card, made from the values as edited.
    let say = |c: &gtk::Box, f: Sentence| { let l = ui::wrapped("", &["card-body"]); c.append(&l); let (form, w) = (v.f.clone(), l.downgrade()); v.on_sync(move || if let Some(l) = w.upgrade() { let get = |n: &str| form.value(n); let name = |n: &str| form.value(n).map(|x| form.m.meta(n).and_then(|m| m.value_name(x as f64).map(|s| s.to_string())).unwrap_or_else(|| format_value(x))).map(|t| act(&t)).unwrap_or_default(); let (t, good) = f(&get, &name); ui::set_text(&l, &t); ui::set_level(&l, if good { "ok" } else { "warn" }); }); };
    let r = v.card("Radio lost", ""); let thr = v.m.get("RCMAP_THROTTLE").unwrap_or(3.0) as usize;
    if copter || rover { say(&r, Box::new(move |g, a| match g("FS_THR_ENABLE") { Some(0.0) | None => (format!("Nothing happens when the radio is lost: the {n} carries on with the last commands."), false), _ => { let what = if rover { a("FS_ACTION") } else { a("FS_THR_ENABLE") }; (format!("When the radio is lost, or its throttle falls below {} µs, the {n} {what}.", g("FS_THR_VALUE").map_or("–".into(), format_value)), !what.contains("only warns")) } })); }
    if plane { say(&r, Box::new(move |g, a| match g("THR_FAILSAFE") { Some(0.0) | None => ("Radio loss is not detected.".into(), false), Some(2.0) => ("Radio loss is detected, but nothing is done about it.".into(), false), _ => (format!("When the radio is lost, the plane first {}, and after {} s it {}.", match g("FS_SHORT_ACTN") { Some(0.0) => "circles (or continues in AUTO and GUIDED)".into(), Some(1.0) => "circles".into(), Some(3.0) => "does nothing".into(), Some(4.0) => "flies on level".into(), _ => a("FS_SHORT_ACTN") }, g("FS_LONG_TIMEOUT").map_or("–".into(), format_value), if g("FS_LONG_ACTN") == Some(0.0) { "returns to launch, except in AUTO and GUIDED where it continues".into() } else { a("FS_LONG_ACTN") }), true) })); }
    v.row(&r, &["FS_THR_ENABLE", "THR_FAILSAFE"], "Detect radio loss", ""); v.row(&r, &["FS_THR_VALUE", "THR_FS_VALUE"], "Throttle value that means radio lost", "Must be below the lowest value with the transmitter on, and above the value the receiver gives without it."); let live = ui::label("", &["card-body", "numeric"]); r.append(&live);
    v.on_state(move |_, s| { let x = s.and_then(|s| s.rc.get(thr.saturating_sub(1)).copied()).filter(|v| *v > 0); ui::set_text(&live, &match x { Some(p) => format!("Throttle channel now: {p} µs. Test: propellers off, switch the transmitter off and watch this number."), None => "No signal on the throttle channel now.".into() }); });
    for (k, t) in [("FS_SHORT_ACTN", "First reaction"), ("FS_SHORT_TIMEOUT", "Time to first reaction"), ("FS_LONG_ACTN", "Later reaction"), ("FS_LONG_TIMEOUT", "Time to later reaction"), ("RC_FS_TIMEOUT", "Time without signal before the failsafe")] { v.row(&r, &[k], t, ""); } if rover { v.row(&r, &["FS_ACTION"], "Action", "Also used when the ground station is lost."); v.row(&r, &["FS_TIMEOUT"], "Time before the action", ""); }
    if v.m.has("BATT_FS_LOW_ACT") || v.m.has("BATT_MONITOR") {
        let b = v.card("Battery low", ""); if !v.m.has("BATT_FS_LOW_ACT") { b.append(&ui::wrapped("Switch the battery monitor on first, in the Battery section.", &["card-body", "warn"])); } else {
            say(&b, Box::new(move |g, a| { let lim = |v: &str, m: &str| { let mut t = vec![]; if g(v).is_some_and(|x| x > 0.0) { t.push(format!("below {} V", format_value(g(v).unwrap_or(0.0)))); }
                if g(m).is_some_and(|x| x > 0.0) { t.push(format!("with {} mAh left", format_value(g(m).unwrap_or(0.0)))); }
                if t.is_empty() { None } else { Some(t.join(" or ")) } }; let part = |l: Option<String>, x: String| l.map(|l| format!("{l} it {x}")); let v: Vec<_> = [part(lim("BATT_LOW_VOLT", "BATT_LOW_MAH"), a("BATT_FS_LOW_ACT")), part(lim("BATT_CRT_VOLT", "BATT_CRT_MAH"), a("BATT_FS_CRT_ACT"))].into_iter().flatten().collect(); if v.is_empty() { (format!("No limits are set: the {n} flies until the battery is empty.").replace("flies", if rover { "drives" } else { "flies" }), false) } else { let good = v.iter().any(|t| !t.contains("only warns")); (format!("Battery: {}.", v.join("; ")), good) } }));
            for (k, t) in [("BATT_LOW_VOLT", "Low voltage"), ("BATT_LOW_MAH", "Low charge left"), ("BATT_FS_LOW_ACT", "Action when low"), ("BATT_CRT_VOLT", "Critical voltage"), ("BATT_CRT_MAH", "Critical charge left"), ("BATT_FS_CRT_ACT", "Action when critical"), ("BATT_LOW_TIMER", "Time below the limit"), ("BATT_FS_VOLTSRC", "Correct for voltage sag")] { v.row(&b, &[k], t, ""); } }
    }
    let g = v.card("Ground station lost", ""); if copter || rover { say(&g, Box::new(move |g, a| if g("FS_GCS_ENABLE").unwrap_or(0.0) == 0.0 { ("Nothing happens when the link to this computer is lost. That is fine while flying by radio.".into(), true) } else { (format!("After {} s without this computer the {n} {}.", g("FS_GCS_TIMEOUT").map_or("–".into(), format_value), if rover { a("FS_ACTION") } else { a("FS_GCS_ENABLE") }), true) })); }
    for (k, t) in [("FS_GCS_ENABLE", "When the link is lost"), ("FS_GCS_ENABL", "Watch the link to the ground station"), ("FS_GCS_TIMEOUT", "Time without link")] { v.row(&g, &[k], t, ""); }
    if v.m.has("FS_EKF_THRESH") { let e = v.card("Position estimate bad (EKF)", "Acts when compass, GPS and motion sensors contradict each other, which would otherwise end in a fly-away."); v.row(&e, &["FS_EKF_ACTION"], "Action", ""); v.row(&e, &["FS_EKF_THRESH"], "Sensitivity", "0.8 is normal; higher values react later."); v.row(&e, &["FS_DR_ENABLE"], "Flying without GPS (dead reckoning)", ""); v.row(&e, &["FS_DR_TIMEOUT"], "Time allowed without GPS", ""); }
    let x = v.card("More", ""); for (k, t) in [("FS_CRASH_CHECK", "Stop the motors after a crash"), ("CRASH_DETECT", "Crash detection"), ("FS_VIBE_ENABLE", "Tolerate strong vibration"), ("FS_OPTIONS", "Exceptions"), ("FENCE_ENABLE", "Geofence"), ("RTL_ALT_M", "Return altitude"), ("RTL_ALT", "Return altitude"), ("RTL_ALTITUDE", "Return altitude"), ("ALT_HOLD_RTL", "Return altitude")] { v.row(&x, &[k], t, ""); } if x.first_child().is_none() || x.first_child().and_then(|c| c.next_sibling()).is_none() { v.root.remove(&x); }
}
#[cfg(test)]
mod tests { use super::act; #[test] fn actions() { assert_eq!(act("RTL"), "returns to launch"); assert_eq!(act("Warn only"), "only warns"); assert_eq!(act("Disabled/NoAction"), "only warns"); assert_eq!(act("Terminate"), "STOPS ITS MOTORS and falls"); assert_eq!(act("Brake or Land"), "does: Brake or Land"); } }
