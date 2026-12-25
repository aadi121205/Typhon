//! Signing, forwarding, restart, bootloader and factory reset.
use crate::form::{actions, every, named_button, plain_row, View};
use gtk4 as gtk;
use gtk::prelude::*;
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;
use typhon_core::{LinkSpec, Vehicle};
use typhon_ui::{ui, Ctx};

/// The key that Mission Planner makes from the same words.
pub fn key(pass: &str) -> [u8; 32] { Sha256::digest(pass.as_bytes()).into() }
/// Runs after the key was changed: does the vehicle still obey?
fn obeys(v: &Vehicle) -> bool { (0..3).any(|_| v.read_param(if v.param("SYSID_THISMAV").is_some() { "SYSID_THISMAV" } else { "MAV_SYSID" }).is_ok()) }
fn direct(c: &Ctx) -> bool { let l = c.hub.links(); let n = l.iter().filter(|l| !l.forward).count(); n > 0 && l.iter().filter(|l| !l.forward).all(|l| match &l.spec { LinkSpec::Serial { path, .. } => path.to_string_lossy().contains("ACM") || path.to_string_lossy().contains("usb-"), LinkSpec::Tcp { host, .. } => host == "127.0.0.1" || host == "localhost", _ => false }) }

pub fn build(v: &Rc<View>) {
    let ready = v.m.ready(); let c = v.card("Sign messages", "With a key, the vehicle obeys only ground stations that know it. The same words give the same key in Mission Planner. USB stays open, so a forgotten key can always be replaced by cable.");
    let e = gtk::PasswordEntry::builder().placeholder_text("Secret words, 8 or more characters").show_peek_icon(true).width_request(300).build(); e.set_widget_name("sign-pass"); plain_row(&c, "Key", "Not stored: it must be entered again after a restart of this program.", &e); let state = ui::wrapped("", &["card-body", "dim"]); state.set_widget_name("sign-state"); c.append(&state);
    let words = { let e = e.clone(); move |c: &Rc<Ctx>| { let t = e.text().to_string(); if t.chars().count() < 8 { c.error("Use at least 8 characters"); None } else { Some(key(&t)) } } };
    let m = v.m.clone(); let (w, st) = (words.clone(), state.clone()); let set = named_button("sign-set", "Protect the vehicle…", &["suggested-action"], move |_| {
        let c = m.ctx(); let Some(k) = w(&c) else { return }; if m.armed() { return c.error("The vehicle is armed. Disarm first."); } let st = st.clone(); let warn = if direct(&c) { "" } else { "\n\nThis link is not a USB cable. The key is sent unprotected, and anyone listening now can use it." };
        c.confirm("Store this key in the vehicle?", &format!("Other ground stations, scripts and companion computers without the key can no longer control it, except by USB.{warn}"), "Store key", !warn.is_empty(), move |c| { let Some(v) = c.vehicle() else { return c.error("No vehicle connected") }; let st = st.clone(); v.setup_signing(&k); c.run(move || { std::thread::sleep(Duration::from_millis(400)); v.hub.set_signing_key(Some(k)); let ok = obeys(&v); if !ok { v.hub.set_signing_key(None); } ok }, move |c, ok| if ok { ui::set_text(&st, "Messages from this computer are signed. The vehicle answers."); c.toast("Key stored; messages are signed"); } else { ui::set_text(&st, "The vehicle did not answer signed messages, so signing is off again."); c.error("The vehicle did not accept the key. Try again by USB."); }); });
    });
    let (m, w, st) = (v.m.clone(), words, state.clone()); let using = named_button("sign-use", "Use for this vehicle", &[], move |_| { let c = m.ctx(); let Some(k) = w(&c) else { return }; c.hub.set_signing_key(Some(k)); ui::set_text(&st, "Messages from this computer are signed with this key."); }); using.set_tooltip_text(Some("The vehicle has this key already"));
    let (m, st) = (v.m.clone(), state.clone()); let off = named_button("sign-off", "Remove…", &["destructive-action"], move |_| { let c = m.ctx(); if m.armed() { return c.error("The vehicle is armed. Disarm first."); } let st = st.clone(); c.confirm("Remove the key?", "Every ground station in reach can control the vehicle again.", "Remove key", true, move |c| { let Some(v) = c.vehicle() else { return c.error("No vehicle connected") }; let st = st.clone();
        // Signing ends only when key and time stamp are both zero.
        let mut b = [0u8; 42]; b[8] = v.id.sys; b[9] = v.id.comp; for _ in 0..2 { v.hub.send_raw(v.id.sys, 256, &b); } c.run(move || { std::thread::sleep(Duration::from_millis(400)); v.hub.set_signing_key(None); obeys(&v) }, move |c, ok| { ui::set_text(&st, if ok { "Signing is off." } else { "The vehicle does not answer without the key. Connect by USB and try again." }); if ok { c.toast("Key removed"); } else { c.error("The vehicle still wants the key. Connect by USB and try again."); } }); }); });
    set.set_sensitive(ready); off.set_sensitive(ready); actions(&c, &[set.upcast_ref(), using.upcast_ref(), off.upcast_ref()]);

    let f = v.card("Forward to another ground station", "Sends everything from the vehicle to a second program, which can also send commands. Example: udpout:192.168.1.20:14550"); let list = ui::vbox(0); f.append(&list); let e = gtk::Entry::builder().placeholder_text("udpout:address:port").width_chars(28).build(); e.set_widget_name("fwd-entry"); let shown: Rc<Cell<Option<u64>>> = Default::default();
    let draw = { let (m, list, shown) = (v.m.clone(), list.downgrade(), shown.clone()); Rc::new(move || { let Some(list) = list.upgrade() else { return }; let Some(c) = m.try_ctx() else { return }; let l: Vec<_> = c.hub.links().into_iter().filter(|l| l.forward).collect(); use std::hash::{Hash, Hasher}; let mut h = std::hash::DefaultHasher::new(); for x in &l { (x.id, format!("{:?}", x.state)).hash(&mut h); } let h = h.finish(); if shown.replace(Some(h)) == Some(h) { return; } while let Some(w) = list.first_child() { list.remove(&w); }
        for x in l { let (m, s, id) = (m.clone(), x.spec.to_string(), x.id); let b = ui::button("Stop", &[], move |_| { let c = m.ctx(); c.hub.disconnect(id); c.save_config(|c| c.forward.retain(|f| *f != s)); }); let (t, _) = (format!("{:?}", x.state), ()); plain_row(&list, &x.spec.to_string(), &t, &b); } }) }; draw(); { let d = draw.clone(); every(&list, 500, move || d()); }
    let (m, e2, d) = (v.m.clone(), e.clone(), draw.clone()); let add = named_button("fwd-add", "Forward", &[], move |_| { let c = m.ctx(); match e2.text().trim().parse::<LinkSpec>() { Err(x) => c.error(&x), Ok(LinkSpec::Replay { .. }) => c.error("A recording cannot receive data"), Ok(s) => { let t = s.to_string(); if c.hub.links().iter().any(|l| l.spec == s) { return c.error("This address is in use already"); } c.hub.forward(s); c.save_config(|c| if !c.forward.contains(&t) { c.forward.push(t); }); e2.set_text(""); d(); } } }); actions(&f, &[e.upcast_ref(), add.upcast_ref()]);

    if !ready { return; } let r = v.card("Restart", "Not possible while armed."); let m = v.m.clone(); let b = ui::hbox(8); b.append(&named_button("reboot", "Restart autopilot", &[], move |_| { let c = m.ctx(); if m.armed() { return c.error("The vehicle is armed. Disarm first."); } let m = m.clone(); c.confirm("Restart the autopilot?", "The link drops for some seconds.", "Restart", false, move |_| m.reboot_now()); }));
    let m = v.m.clone(); b.append(&named_button("bootloader", "Restart in bootloader", &[], move |_| { let c = m.ctx(); if m.armed() { return c.error("The vehicle is armed. Disarm first."); } c.confirm("Restart in the bootloader?", "The autopilot waits for a new firmware and does not fly. To leave this state, flash a firmware or disconnect its power.", "Restart in bootloader", true, |c| c.command("The autopilot is in its bootloader now", |v| v.reboot(true))); })); plain_row(&r, "Autopilot", "", &b);
    let x = v.card("Factory reset", "Sets every parameter to its default: calibrations, modes, failsafes, tuning, all of it. Save a parameter file first, on the Parameters page."); let m = v.m.clone(); actions(&x, &[named_button("reset", "Reset all parameters…", &["destructive-action"], move |_| {
        let c = m.ctx(); if m.armed() { return c.error("The vehicle is armed. Disarm first."); } let m = m.clone();
        c.confirm("Reset all parameters?", "Every setting of the autopilot is lost. The vehicle cannot fly until it is set up and calibrated again.", "Continue", true, move |c| { let m = m.clone(); let n = m.params.borrow().len(); c.confirm("Really reset?", &format!("{n} parameters go back to their defaults. This cannot be undone."), "Reset everything", true, move |c| { let Some(v) = c.vehicle() else { return c.error("No vehicle connected") }; let m = m.clone(); c.run(move || v.command("parameter reset", 245, [2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]), move |c, r| match r { Ok(()) => { c.toast("Parameters reset. Restarting…"); m.reboot_now(); } Err(e) => c.error(&e.to_string()) }); }); });
    }).upcast_ref()]);
}
#[cfg(test)]
mod tests { #[test] fn key_of_words() { assert_eq!(&super::key("abc")[..4], &[0xba, 0x78, 0x16, 0xbf]); } }
