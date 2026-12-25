//! Fly a simulated vehicle on this computer, to practise or to try settings.
use crate::form::{actions, dropdown, every, named_button, plain_row, View};
use gtk4 as gtk;
use gtk::{gio, prelude::*};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;
use typhon_core::sitl::{self, Home, Kind, Sim};
use typhon_firmware::{CancelToken, Client};
use typhon_ui::{ui, Ctx};

const MARK: &str = " — SIMULATION";

struct Running { sim: Sim, link: u32 }
thread_local!(static RUNNING: RefCell<Vec<Running>> = const { RefCell::new(Vec::new()) });
// Output of the last simulator that ended by itself.
thread_local!(static LAST_LOG: RefCell<String> = const { RefCell::new(String::new()) });

fn extra(c: &Ctx, key: &str) -> String { c.config.borrow().extra.get(key).cloned().unwrap_or_default() }
/// Mark the window while anything simulated runs.
fn mark_window(c: &Ctx) {
    let on = RUNNING.with_borrow(|r| !r.is_empty()); let t = c.window.title().map(|t| t.to_string()).unwrap_or_else(|| "Typhon".into()); let plain = t.trim_end_matches(MARK);
    let want = if on { format!("{plain}{MARK}") } else { plain.to_string() }; if want != t { c.window.set_title(Some(&want)); }
}
/// Free instances and system ids, so that a simulator is never mistaken for a connected vehicle.
fn free_ids(used: &[u8], n: usize) -> Vec<u8> { (1..=250u8).filter(|i| !used.contains(i)).take(n).collect() }

fn download(cx: (String, bool), kind: Kind, progress: &dyn Fn((u64, u64))) -> Result<PathBuf, String> {
    let (agent, offline) = cx; if offline { return Err("offline mode is on in the settings".into()); }
    let e = |x: typhon_firmware::Error| x.to_string();
    let (bin, version) = kind.urls().map_err(|e| e.to_string())?;
    let client = Client::with(&agent, sitl::cache_dir().join("download")); let cancel = CancelToken::new();
    let v = client.fetch(&version, Duration::ZERO, 64 * 1024, &mut |_, _| {}, &cancel).map_err(e)?;
    let text = std::fs::read_to_string(&v.path).map_err(|e| e.to_string())?;
    let f = client.fetch(&bin, Duration::ZERO, 256 << 20, &mut |a, t| progress((a, t.unwrap_or(0))), &cancel).map_err(e)?;
    let out = sitl::install(&f.path, kind, &text, &sitl::cache_dir()).map_err(|e| e.to_string());
    client.forget(&bin);
    out
}

fn stop(c: &Rc<Ctx>, port: Option<u16>) {
    let gone: Vec<Running> = RUNNING.with_borrow_mut(|r| { let (a, b): (Vec<_>, Vec<_>) = r.drain(..).partition(|x| port.is_none_or(|p| x.sim.cfg.port() == p)); *r = b; a });
    for g in &gone { c.hub.disconnect(g.link); }
    mark_window(c);
    // Dropping ends the process.
    c.run(move || drop(gone), |c, ()| c.toast("Simulator stopped"));
}

struct Setup { kind: Kind, instance: u8, home: Home, speed: f32, count: u8, model: Option<String>, wipe: bool, dir: Option<PathBuf> }

fn start(c: &Rc<Ctx>, s: Setup, button: &gtk::Button) {
    let Some((binary, _)) = sitl::find_binary(s.kind, s.dir.as_deref()) else { return c.error(&if s.dir.is_some() { format!("{} is not in that folder", s.kind.binary()) } else { "No simulator program yet: download it first".into() }) };
    let used_instances: Vec<u8> = RUNNING.with_borrow(|r| r.iter().map(|x| x.sim.cfg.instance).collect());
    let ids = free_ids(&c.hub.vehicle_ids().iter().map(|v| v.sys).chain(RUNNING.with_borrow(|r| r.iter().map(|x| x.sim.cfg.sysid).collect::<Vec<_>>())).collect::<Vec<_>>(), s.count as usize);
    button.set_sensitive(false); let b = button.clone();
    c.run(move || {
        let mut out: Vec<Sim> = vec![]; let mut instance = s.instance;
        for (i, sysid) in ids.into_iter().enumerate() {
            // Skip instances that are ours or whose port something else holds.
            loop {
                if !used_instances.contains(&instance) {
                    let cfg = sitl::Config { instance, sysid, home: s.home.shifted(i as f64 * 10.0), speedup: s.speed, wipe: s.wipe, model: s.model.clone(), ..sitl::Config::new(s.kind, &binary) };
                    match Sim::start(cfg) { Ok(x) => { out.push(x); instance += 1; break; } Err(e) if e.to_string().contains("is in use") && instance < 200 => {} Err(e) => return Err(e.to_string()) }
                }
                instance += 1;
            }
        }
        Ok(out)
    }, move |c, r| {
        b.set_sensitive(true);
        let sims = match r { Ok(x) => x, Err(e) => { LAST_LOG.set(e.clone()); return c.error(e.lines().next().unwrap_or("The simulator did not start")); } };
        let first = sims.first().map(|s| s.cfg.sysid);
        for sim in sims { let Ok(spec) = sim.cfg.connection().parse() else { continue }; let link = c.hub.connect(spec); RUNNING.with_borrow_mut(|r| r.push(Running { sim, link })); }
        mark_window(c); c.toast("Simulation started. Connecting…");
        // Make the simulated vehicle the selected one as soon as it is heard, so that commands go to it.
        let Some(sys) = first else { return }; let w = Rc::downgrade(c); let tries = Cell::new(0);
        gtk::glib::timeout_add_local(Duration::from_millis(200), move || {
            let Some(c) = w.upgrade() else { return gtk::glib::ControlFlow::Break }; tries.set(tries.get() + 1);
            if let Some(id) = c.hub.vehicle_ids().into_iter().find(|v| v.sys == sys) { c.select(id); c.toast("The selected vehicle is now the simulated one"); return gtk::glib::ControlFlow::Break; }
            if tries.get() > 100 { gtk::glib::ControlFlow::Break } else { gtk::glib::ControlFlow::Continue }
        });
    });
}

pub fn build(v: &Rc<View>) {
    let c = v.m.ctx();
    v.note("Everything started here is a simulation: nothing on this page moves a real vehicle. It runs ArduPilot on this computer and ends when Typhon closes.", "warn");

    let run = v.card("Running", ""); run.set_widget_name("sim-running"); let list = ui::vbox(0); run.append(&list);
    let new = v.card("New simulator", ""); let options = v.card("Options", "");
    let kinds: Vec<String> = Kind::ALL.iter().map(|k| k.name().to_string()).collect(); let kind = dropdown(&kinds); kind.set_widget_name("sim-kind"); kind.set_selected(Kind::ALL.iter().position(|k| k.id() == extra(&c, "setup.sim.kind")).unwrap_or(0) as u32); plain_row(&new, "Vehicle", "", &kind);
    let home = gtk::Entry::builder().width_chars(34).build(); home.set_widget_name("sim-home"); home.set_text(&Some(extra(&c, "setup.sim.home")).filter(|h| !h.is_empty()).unwrap_or_else(|| Home::default().to_string())); plain_row(&new, "Start place", "latitude, longitude, altitude (m), heading (°)", &home);
    let speed = gtk::SpinButton::with_range(0.5, 20.0, 0.5); speed.set_digits(1); speed.set_value(1.0); speed.set_widget_name("sim-speed"); plain_row(&options, "Speed", "Times faster than real time", &speed);
    let count = gtk::SpinButton::with_range(1.0, 10.0, 1.0); count.set_widget_name("sim-count"); plain_row(&options, "Number of vehicles", "More than one makes a swarm, 10 m apart", &count);
    let inst = gtk::SpinButton::with_range(0.0, 100.0, 1.0); inst.set_widget_name("sim-instance"); plain_row(&options, "First instance", "Each vehicle listens on port 5760 + 10 × instance", &inst);
    let model = gtk::Entry::builder().width_chars(18).placeholder_text("default").build(); model.set_widget_name("sim-model"); plain_row(&options, "Physics model", "For example hexa, plane-elevon or motorboat", &model);
    let wipe = gtk::Switch::new(); wipe.set_widget_name("sim-wipe"); plain_row(&options, "Factory parameters", "Forget what was changed in the last run", &wipe);
    let dir = gtk::Entry::builder().width_chars(28).placeholder_text("automatic").build(); dir.set_widget_name("sim-dir"); dir.set_text(&extra(&c, "setup.sim.dir"));
    let pick = ui::hbox(6); pick.append(&dir); let (d, m) = (dir.clone(), v.m.clone()); pick.append(&named_button("sim-choose", "Choose…", &[], move |_| {
        let c = m.ctx(); let d = d.clone(); gtk::FileDialog::builder().title("Folder with the simulator programs").modal(true).build().select_folder(Some(&c.window), gio::Cancellable::NONE, move |r| if let Some(p) = r.ok().and_then(|f| f.path()) { d.set_text(&p.to_string_lossy()); });
    })); plain_row(&options, "Program folder", "Leave empty to use your ArduPilot build or the download", &pick);
    let found = ui::wrapped("", &["card-body", "dim"]); found.set_widget_name("sim-found"); new.append(&found);
    let progress = gtk::ProgressBar::builder().visible(false).show_text(true).build(); progress.add_css_class("card-body"); new.append(&progress);

    let chosen = { let k = kind.downgrade(); move || k.upgrade().and_then(|k| Kind::ALL.get(k.selected() as usize).copied()).unwrap_or(Kind::Copter) };
    let folder = { let d = dir.downgrade(); move || d.upgrade().map(|d| d.text().trim().to_string()).filter(|t| !t.is_empty()).map(PathBuf::from) };
    let show_found = { let (chosen, folder, found) = (chosen.clone(), folder.clone(), found.clone()); Rc::new(move || {
        let k = chosen(); match sitl::find_binary(k, folder().as_deref()) {
            Some((p, from)) => { ui::set_text(&found, &format!("Program: {} ({})", p.display(), from.name())); ui::set_level(&found, "dim"); }
            None => { ui::set_text(&found, &match folder() { Some(d) => format!("There is no {} in {}.", k.binary(), Path::new(&d).display()), None => format!("No {} on this computer yet. Download the latest stable one from ardupilot.org.", k.binary()) }); ui::set_level(&found, "warn"); }
        }
    }) };
    show_found();
    { let s = show_found.clone(); kind.connect_selected_notify(move |_| s()); } { let s = show_found.clone(); dir.connect_changed(move |_| s()); }

    let m = v.m.clone(); let h = home.clone(); let here = named_button("sim-here", "Start where the vehicle is", &[], move |_| {
        let c = m.ctx(); match c.state().and_then(|s| Some((s.lat?, s.lon?, s.alt_msl.unwrap_or(0.0), s.heading.unwrap_or(0.0)))) { Some((lat, lon, alt, heading)) => h.set_text(&Home { lat, lon, alt: alt.round(), heading: heading.round() }.to_string()), None => c.error("No vehicle with a position") }
    });
    let (m, chosen2, s, p) = (v.m.clone(), chosen.clone(), show_found.clone(), progress.clone());
    let get = named_button("sim-download", "Download", &[], move |b| {
        let c = m.ctx(); let k = chosen2(); let cx = { let x = c.config.borrow(); (x.user_agent.clone(), x.offline) }; b.set_sensitive(false); p.set_visible(true); p.set_fraction(0.0); p.set_text(Some(&format!("Downloading {}", k.binary())));
        let (p1, p2, b, s) = (p.clone(), p.clone(), b.clone(), s.clone());
        c.run_progress(move |f| download(cx, k, f), move |_, (a, t)| if t > 0 { p1.set_fraction(a as f64 / t as f64) } else { p1.pulse() }, move |c, r| { b.set_sensitive(true); p2.set_visible(false); s(); match r { Ok(_) => c.toast(&format!("{} downloaded", k.binary())), Err(e) => c.error(&format!("Download failed: {e}")) } });
    });
    let (m, chosen3, folder3) = (v.m.clone(), chosen.clone(), folder.clone()); let (h, sp, n, mo, w, d, i) = (home.clone(), speed.clone(), count.clone(), model.clone(), wipe.clone(), dir.clone(), inst.clone());
    let go = named_button("sim-start", "Start and connect", &["suggested-action"], move |b| {
        let c = m.ctx(); let place = match h.text().parse::<Home>() { Ok(x) => x, Err(e) => return c.error(&e) };
        let kind = chosen3(); let (ht, dt) = (h.text().to_string(), d.text().to_string()); c.save_config(|c| { c.extra.insert("setup.sim.kind".into(), kind.id().into()); c.extra.insert("setup.sim.home".into(), ht); c.extra.insert("setup.sim.dir".into(), dt); });
        start(&c, Setup { kind, instance: i.value() as u8, home: place, speed: sp.value() as f32, count: n.value() as u8, model: Some(mo.text().trim().to_string()).filter(|t| !t.is_empty()), wipe: w.is_active(), dir: folder3() }, b);
    });
    actions(&new, &[go.upcast_ref(), get.upcast_ref(), here.upcast_ref()]);

    let out = v.card("Simulator output", "");
    let log = gtk::TextView::builder().monospace(true).editable(false).cursor_visible(false).wrap_mode(gtk::WrapMode::WordChar).left_margin(8).right_margin(8).top_margin(6).bottom_margin(6).build(); log.set_widget_name("sim-log"); log.update_property(&[gtk::accessible::Property::Label("Simulator output")]);
    let sc = gtk::ScrolledWindow::builder().child(&log).height_request(160).build(); sc.add_css_class("card-body"); sc.set_has_frame(true); out.append(&sc);

    let shown: Rc<RefCell<Option<Vec<u16>>>> = Default::default();
    let draw = { let (m, list, log, out) = (v.m.clone(), list.downgrade(), log.downgrade(), out.downgrade()); Rc::new(move || {
        let (Some(list), Some(log), Some(out)) = (list.upgrade(), log.upgrade(), out.upgrade()) else { return };
        let Some(c) = m.try_ctx() else { return };
        // A simulator that ended by itself is removed, and its last words are kept.
        let dead: Vec<(u16, String, String)> = RUNNING.with_borrow(|r| r.iter().filter_map(|x| Some((x.sim.cfg.port(), x.sim.exited()?, x.sim.log(20)))).collect());
        for (port, how, last) in dead { c.error(&format!("The simulator on port {port} stopped ({how})")); LAST_LOG.set(last); stop(&c, Some(port)); }
        let ports: Vec<u16> = RUNNING.with_borrow(|r| r.iter().map(|x| x.sim.cfg.port()).collect());
        let text = RUNNING.with_borrow(|r| r.first().map(|x| x.sim.log(40))).unwrap_or_else(|| LAST_LOG.with_borrow(String::clone));
        out.set_visible(!text.is_empty()); let b = log.buffer(); if b.text(&b.start_iter(), &b.end_iter(), false) != text.as_str() { b.set_text(&text); if let Some(a) = log.parent().and_downcast::<gtk::ScrolledWindow>().map(|s| s.vadjustment()) { gtk::glib::idle_add_local_once(move || a.set_value(a.upper())); } }
        if shown.borrow().as_ref() == Some(&ports) { return; } *shown.borrow_mut() = Some(ports);
        while let Some(w) = list.first_child() { list.remove(&w); }
        RUNNING.with_borrow(|r| {
            if r.is_empty() { let l = ui::wrapped("Nothing is running.", &["card-body", "dim"]); l.set_widget_name("sim-none"); list.append(&l); }
            for x in r { let port = x.sim.cfg.port(); let m = m.clone(); let b = named_button(&format!("sim-stop:{port}"), "Stop", &["destructive-action"], move |_| stop(&m.ctx(), Some(port)));
                let row = plain_row(&list, &format!("SIMULATION · {} · system id {}", x.sim.cfg.kind.name(), x.sim.cfg.sysid), &format!("{} · data in {}", x.sim.cfg.connection(), x.sim.cfg.data_folder().display()), &b); row.set_widget_name(&format!("sim-row:{port}")); }
        });
        mark_window(&c);
    }) };
    draw(); { let d = draw.clone(); every(&list, 400, move || d()); }
}

#[cfg(test)]
mod tests { #[test] fn ids_avoid_real_vehicles() { assert_eq!(super::free_ids(&[1, 3], 3), [2, 4, 5]); } }
