//! Corrections from an NTRIP caster to the vehicle's GPS.
use crate::form::{actions, every, named_button, plain_row, View};
use crate::logic::Facts;
use gtk4 as gtk;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::Ordering::Relaxed;
use typhon_core::ntrip::{Ntrip, NtripConfig};
use typhon_ui::ui;
use typhon_widgets::Level;

// Lives outside the page so that corrections go on while other pages are open.
thread_local!(static RUN: RefCell<Option<Ntrip>> = const { RefCell::new(None) });
fn now() -> Option<(String, u64)> { RUN.with_borrow(|r| r.as_ref().map(|n| (n.status.lock().unwrap_or_else(|e| e.into_inner()).clone(), n.bytes.load(Relaxed)))) }
pub fn status(_: &Facts) -> (Level, String) { match now() { None => (Level::Unknown, "Not running".into()), Some((_, b)) if b > 0 => (Level::Ok, "Sending corrections".into()), Some((s, _)) => (Level::Warn, s) } }

pub fn build(v: &Rc<View>) {
    let c = v.card("NTRIP caster", "Address and account from your correction service. The position of the vehicle is sent to the service, which network mountpoints need. The password is kept on this computer, readable only by you."); let s = v.m.ctx().config.borrow().ntrip.clone();
    let entry = |t: &str, h: &str, x: &str, n: &str| { let e = gtk::Entry::builder().text(x).width_chars(26).build(); e.set_widget_name(n); plain_row(&c, t, h, &e); e }; let host = entry("Server", "", &s.host, "ntrip-host"); let port = entry("Port", "Normally 2101", &s.port.to_string(), "ntrip-port"); let mount = entry("Mountpoint", "Name of the correction stream", &s.mountpoint, "ntrip-mount"); let user = entry("User", "", &s.user, "ntrip-user"); let pass = gtk::PasswordEntry::builder().text(&s.password).show_peek_icon(true).width_request(240).build(); pass.set_widget_name("ntrip-pass"); plain_row(&c, "Password", "", &pass);
    let m = v.m.clone(); let go = named_button("ntrip-start", "Start", &["suggested-action"], move |_| {
        let c = m.ctx(); let t = |e: &gtk::Entry| e.text().trim().to_string(); let Ok(p) = t(&port).parse::<u16>() else { return c.error("The port must be a number from 1 to 65535") }; if t(&host).is_empty() || t(&mount).is_empty() { return c.error("Enter the server and the mountpoint"); }
        let k = typhon_core::config::NtripSettings { host: t(&host), port: p, mountpoint: t(&mount).trim_start_matches('/').into(), user: t(&user), password: pass.text().to_string() }; let n = NtripConfig { host: k.host.clone(), port: p, mountpoint: k.mountpoint.clone(), user: k.user.clone(), password: k.password.clone() }; c.save_config(|c| c.ntrip = k); RUN.set(None); RUN.set(Some(c.hub.start_ntrip(n)));
    }); let stop = named_button("ntrip-stop", "Stop", &[], |_| RUN.set(None)); actions(&c, &[go.upcast_ref(), stop.upcast_ref()]);
    let d = v.card("Status", ""); let l = ui::wrapped("", &["card-body", "numeric"]); l.set_widget_name("ntrip-status"); d.append(&l); let (m, last) = (v.m.clone(), Cell::new(0u64));
    let tick = move || {
        let fix = m.try_ctx().and_then(|c| c.state()).and_then(|s| s.gps.as_ref().map(|g| format!("\nVehicle GPS: {}, accuracy {} m", g.fix_name(), ui::num(g.h_acc_m, 2)))).unwrap_or_default();
        let (t, k) = match now() { None => ("Not running.".to_string(), "dim"), Some((s, b)) => { let rate = b.saturating_sub(last.replace(b)); (format!("{s}\nReceived {:.1} kB, {rate} bytes in the last second", b as f64 / 1000.0), if b == 0 { "warn" } else if rate > 0 { "ok" } else { "" }) } }; ui::set_text(&l, &format!("{t}{fix}")); ui::set_level(&l, k); go.set_label(if now().is_some() { "Start again" } else { "Start" }); stop.set_sensitive(now().is_some());
    }; tick(); every(&d, 1000, tick);
}
