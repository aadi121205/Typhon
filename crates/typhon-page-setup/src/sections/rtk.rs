//! Corrections to the vehicle's GPS, from an NTRIP caster or from a u-blox base receiver on this computer.
use crate::form::{actions, every, named_button, plain_row, View};
use crate::logic::Facts;
use gtk4 as gtk;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::Ordering::Relaxed;
use typhon_core::ntrip::{Ntrip, NtripConfig};
use typhon_core::rtkbase::{self, Base, Position, Settings, Where};
use typhon_ui::ui;
use typhon_widgets::Level;

// Lives outside the page so that corrections go on while other pages are open.
thread_local!(static RUN: RefCell<Option<Ntrip>> = const { RefCell::new(None) });
fn now() -> Option<(String, u64)> { RUN.with_borrow(|r| r.as_ref().map(|n| (n.status.lock().unwrap_or_else(|e| e.into_inner()).clone(), n.bytes.load(Relaxed)))) }
thread_local!(static BASE: RefCell<Option<Base>> = const { RefCell::new(None) });
fn base_now() -> Option<rtkbase::Status> { BASE.with_borrow(|b| b.as_ref().map(Base::status)) }
pub fn status(_: &Facts) -> (Level, String) {
    if let Some(s) = base_now() { return match s { s if s.sending => (Level::Ok, "Base is sending corrections".into()), s => (Level::Warn, s.text) }; }
    match now() { None => (Level::Unknown, "Not running".into()), Some((_, b)) if b > 0 => (Level::Ok, "Sending corrections".into()), Some((s, _)) => (Level::Warn, s) }
}

pub fn build(v: &Rc<View>) {
    let c = v.card("NTRIP caster", "Address and account from your correction service. The position of the vehicle is sent to the service, which network mountpoints need. The password is kept on this computer, readable only by you."); let s = v.m.ctx().config.borrow().ntrip.clone();
    let entry = |t: &str, h: &str, x: &str, n: &str| { let e = gtk::Entry::builder().text(x).width_chars(26).build(); e.set_widget_name(n); plain_row(&c, t, h, &e); e }; let host = entry("Server", "", &s.host, "ntrip-host"); let port = entry("Port", "Normally 2101", &s.port.to_string(), "ntrip-port"); let mount = entry("Mountpoint", "Name of the correction stream", &s.mountpoint, "ntrip-mount"); let user = entry("User", "", &s.user, "ntrip-user"); let pass = gtk::PasswordEntry::builder().text(&s.password).show_peek_icon(true).width_request(240).build(); pass.set_widget_name("ntrip-pass"); plain_row(&c, "Password", "", &pass);
    let m = v.m.clone(); let go = named_button("ntrip-start", "Start", &["suggested-action"], move |_| {
        let c = m.ctx(); let t = |e: &gtk::Entry| e.text().trim().to_string(); let Ok(p) = t(&port).parse::<u16>() else { return c.error("The port must be a number from 1 to 65535") }; if t(&host).is_empty() || t(&mount).is_empty() { return c.error("Enter the server and the mountpoint"); }
        let k = typhon_core::config::NtripSettings { host: t(&host), port: p, mountpoint: t(&mount).trim_start_matches('/').into(), user: t(&user), password: pass.text().to_string() }; let n = NtripConfig { host: k.host.clone(), port: p, mountpoint: k.mountpoint.clone(), user: k.user.clone(), password: k.password.clone() }; c.save_config(|c| c.ntrip = k); BASE.set(None); RUN.set(None); RUN.set(Some(c.hub.start_ntrip(n)));
    }); let stop = named_button("ntrip-stop", "Stop", &[], |_| RUN.set(None)); actions(&c, &[go.upcast_ref(), stop.upcast_ref()]);
    let d = v.card("Status", ""); let l = ui::wrapped("", &["card-body", "numeric"]); l.set_widget_name("ntrip-status"); d.append(&l); let (m, last) = (v.m.clone(), Cell::new(0u64));
    let tick = move || {
        let fix = m.try_ctx().and_then(|c| c.state()).and_then(|s| s.gps.as_ref().map(|g| format!("\nVehicle GPS: {}, accuracy {} m", g.fix_name(), ui::num(g.h_acc_m, 2)))).unwrap_or_default();
        let (t, k) = match now() { None => ("Not running.".to_string(), "dim"), Some((s, b)) => { let rate = b.saturating_sub(last.replace(b)); (format!("{s}\nReceived {:.1} kB, {rate} bytes in the last second", b as f64 / 1000.0), if b == 0 { "warn" } else if rate > 0 { "ok" } else { "" }) } }; ui::set_text(&l, &format!("{t}{fix}")); ui::set_level(&l, k); go.set_label(if now().is_some() { "Start again" } else { "Start" }); stop.set_sensitive(now().is_some());
    }; tick(); every(&d, 1000, tick);
    base(v);
}

/// Keys in the settings file for what was entered last.
const PORT: &str = "rtk.port";

fn base(v: &Rc<View>) {
    let c = v.card("RTK base station", "A u-blox ZED-F9P or NEO-M8P plugged into this computer sends its corrections to the vehicle. Put its antenna where it can see the whole sky and do not move it.");
    let cfg = v.m.ctx().config.borrow().clone();
    let entry = |t: &str, h: &str, x: &str, n: &str| { let e = gtk::Entry::builder().text(x).width_chars(26).build(); e.set_widget_name(n); let r = plain_row(&c, t, h, &e); (e, r) };
    let spin = |t: &str, h: &str, value: f64, lo: f64, hi: f64, step: f64, digits: u32, n: &str| { let s = gtk::SpinButton::with_range(lo, hi, step); s.set_digits(digits); s.set_value(value); s.set_widget_name(n); let r = plain_row(&c, t, h, &s); (s, r) };
    let (port, _) = entry("Receiver", "Serial port and speed, or tcp:HOST:PORT", cfg.extra.get(PORT).map(String::as_str).unwrap_or("/dev/ttyACM0:115200"), "rtkb-port");
    let mode = gtk::DropDown::from_strings(&["Survey in", "Known position"]); mode.set_widget_name("rtkb-mode");
    plain_row(&c, "Base position", "Survey in averages it now; a known position is exact from the start.", &mode);
    let (time, time_row) = spin("Survey for at least, s", "", 60.0, 1.0, 86_400.0, 30.0, 0, "rtkb-time");
    let (acc, _) = spin("Accuracy, m", "Survey until this good, or how good the known position is", 2.0, 0.001, 100.0, 0.1, 3, "rtkb-acc");
    let saved_model = gtk::StringList::new(&[]);
    let saved = gtk::DropDown::new(Some(saved_model.clone()), gtk::Expression::NONE); saved.set_widget_name("rtkb-saved");
    let remove = named_button("rtkb-remove", "Remove", &[], |_| {});
    let pick = ui::hbox(8); pick.append(&saved); pick.append(&remove);
    let saved_row = plain_row(&c, "Saved positions", "", &pick);
    let (lat, lat_row) = entry("Latitude", "Degrees, south is negative", "", "rtkb-lat");
    let (lon, lon_row) = entry("Longitude", "Degrees, west is negative", "", "rtkb-lon");
    let (height, height_row) = entry("Height, m", "Above the WGS84 ellipsoid, not above sea level", "", "rtkb-height");
    let store = gtk::CheckButton::new(); store.set_widget_name("rtkb-store");
    plain_row(&c, "Keep in the receiver", "Writes these settings to its memory. Without this they end when it is unplugged.", &store);

    // Fill the list, with a first line that fills nothing.
    let m = v.m.clone(); let (sm, sd) = (saved_model.clone(), saved.clone());
    let list = Rc::new(move || { let ps = m.try_ctx().map(|c| rtkbase::positions(&c.config.borrow())).unwrap_or_default(); let mut names = vec!["Choose".to_string()]; names.extend(ps.iter().map(|p| p.name.clone())); let n: Vec<&str> = names.iter().map(String::as_str).collect(); sm.splice(0, sm.n_items(), &n); sd.set_selected(0); });
    list();
    let chosen = { let (m, saved) = (v.m.clone(), saved.downgrade()); move || { let c = m.try_ctx()?; let saved = saved.upgrade()?; let i = (saved.selected() as usize).checked_sub(1)?; let v = rtkbase::positions(&c.config.borrow()); v.into_iter().nth(i) } };
    { let (chosen, lat, lon, height) = (chosen.clone(), lat.clone(), lon.clone(), height.clone()); saved.connect_selected_notify(move |_| if let Some(p) = chosen() { lat.set_text(&format!("{:.9}", p.lat)); lon.set_text(&format!("{:.9}", p.lon)); height.set_text(&format!("{:.4}", p.height)); }); }
    { let (m, list) = (v.m.clone(), list.clone()); remove.connect_clicked(move |_| if let Some(p) = chosen() { m.ctx().save_config(|c| { rtkbase::remove_position(c, &p.name); }); list(); }); }
    let show = { let rows = [saved_row, lat_row, lon_row, height_row]; move |d: &gtk::DropDown| { let fixed = d.selected() == 1; for r in &rows { r.set_visible(fixed); } time_row.set_visible(!fixed); } };
    show(&mode); mode.connect_selected_notify(show);

    // The known position as entered.
    let typed = { let (lat, lon, height) = (lat.clone(), lon.clone(), height.clone()); move || -> Result<Position, String> {
        let n = |e: &gtk::Entry, what: &str| e.text().trim().replace(',', ".").parse::<f64>().map_err(|_| format!("Enter the {what} as a number"));
        let p = Position { name: String::new(), lat: n(&lat, "latitude")?, lon: n(&lon, "longitude")?, height: n(&height, "height")? }; p.check()?; Ok(p)
    } };
    let m = v.m.clone(); let (md, typed2) = (mode.clone(), typed.clone()); let go = named_button("rtkb-start", "Start base", &["suggested-action"], move |_| {
        let c = m.ctx(); let fixed = md.selected() == 1;
        let place = if fixed { match typed2() { Ok(position) => Where::Fixed { position, accuracy_m: acc.value() }, Err(e) => return c.error(&e) } } else { Where::SurveyIn { min_s: time.value() as u32, accuracy_m: acc.value() } };
        let text = port.text().trim().to_string(); let spec = match text.parse::<typhon_core::LinkSpec>() { Ok(s) => s, Err(e) => return c.error(&e) };
        // One source of corrections at a time, and the port must be free.
        RUN.set(None); BASE.set(None);
        match c.hub.start_rtk_base(spec, Settings { place, store: store.is_active() }) { Ok(b) => { c.save_config(|c| { c.extra.insert(PORT.into(), text); }); BASE.set(Some(b)); } Err(e) => c.error(&e) }
    });
    let stop = named_button("rtkb-stop", "Stop", &[], |_| BASE.set(None));
    actions(&c, &[go.upcast_ref(), stop.upcast_ref()]);

    let name = gtk::Entry::builder().placeholder_text("Name").width_chars(18).build(); name.set_widget_name("rtkb-name");
    let m = v.m.clone(); let name2 = name.clone(); let save = named_button("rtkb-save", "Save position", &[], move |_| {
        let c = m.ctx(); let n = name2.text().trim().to_string(); if n.is_empty() { return c.error("Give the position a name"); }
        // A finished survey if there is one, else what was entered.
        let surveyed = base_now().and_then(|s| s.survey).filter(|s| s.valid).and_then(|s| s.position);
        let p = match surveyed { Some(p) => p, None => match typed() { Ok(p) => p, Err(e) => return c.error(&format!("No finished survey to save. {e}")) } };
        c.save_config(|c| rtkbase::store_position(c, Position { name: n.clone(), ..p })); list(); c.toast(&format!("Position '{n}' saved"));
    });
    let keep = ui::hbox(8); keep.append(&name); keep.append(&save); plain_row(&c, "Remember this position", "The finished survey, or the known position above", &keep);

    let d = v.card("Base status", ""); let l = ui::wrapped("", &["card-body", "numeric"]); l.set_widget_name("rtkb-status"); l.set_selectable(true); d.append(&l);
    let last = Cell::new(0u64);
    let tick = move || {
        let s = base_now();
        let (t, k) = match &s { None => ("Not running.".to_string(), "dim"), Some(s) => (report(s, s.bytes.saturating_sub(last.replace(s.bytes))), if s.failed { "danger" } else if s.sending { "ok" } else { "warn" }) };
        ui::set_text(&l, &t); ui::set_level(&l, k); go.set_label(if s.is_some() { "Start again" } else { "Start base" }); stop.set_sensitive(s.is_some());
    }; tick(); every(&d, 1000, tick);
}

fn report(s: &rtkbase::Status, rate: u64) -> String {
    let mut t = s.text.clone();
    if let Some(i) = &s.info { t += &format!("\nReceiver: {}, {}", i.module, i.firmware); }
    if let Some(n) = s.sats { t += &format!("\nSatellites used: {n}"); }
    if let Some(v) = &s.survey {
        t += &format!("\nSurvey: {} s, accuracy {:.2} m, {} observations{}", v.seconds, v.accuracy_m, v.observations, if v.valid { ", done" } else { "" });
        if let Some(p) = &v.position { t += &format!("\nPosition: {:.7}, {:.7}, {:.2} m above the ellipsoid", p.lat, p.lon, p.height); }
    }
    if s.bytes > 0 {
        t += &format!("\nRTCM: {:.1} kB, {rate} bytes in the last second", s.bytes as f64 / 1000.0);
        for (k, c) in &s.rtcm { t += &format!("\n  {k}: {} messages, {} bytes", c.frames, c.bytes); }
    }
    t
}
