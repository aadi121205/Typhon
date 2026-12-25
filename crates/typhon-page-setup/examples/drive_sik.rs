//! Drives the telemetry radio section against a pair of simulated radios through its own widgets.
//! usage: OUT=dir drive_sik [--theme dark|light] [--size 1280x720] [-c udp:127.0.0.1:PORT]
//! With -c it also checks the RADIO_STATUS card (something on that port must send it). No serial port is opened.
#[path = "../../typhon-page-data/examples/util/mod.rs"] mod util;
use gtk4::prelude::*;
use std::io;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;
use typhon_firmware::bootloader::PortHost;
use typhon_firmware::ports::{PortInfo, PortKind};
use typhon_firmware::sim::{radio_firmware, RadioFault, SimRadio};
use typhon_firmware::transport::Transport;
use typhon_ui::{Ctx, Page};
use util::*;

/// The simulated radio runs on its own clock; this makes its waits take real time.
struct Paced(SimRadio);
impl Paced {
    fn pace<T>(&mut self, f: impl FnOnce(&mut SimRadio) -> T) -> T { let t = self.0.now(); let r = f(&mut self.0); std::thread::sleep((self.0.now() - t).min(Duration::from_secs(2))); r }
}
impl Transport for Paced {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> { self.pace(|r| r.read(buf, timeout)) }
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> { self.0.write_all(data) }
    fn clear_input(&mut self) -> io::Result<()> { self.0.clear_input() }
    fn set_baud(&mut self, baud: u32) -> io::Result<()> { self.0.set_baud(baud) }
    fn now(&self) -> Duration { self.0.now() }
    fn sleep(&mut self, time: Duration) { self.pace(|r| r.sleep(time)) }
}
struct Host(SimRadio);
impl PortHost for Host {
    fn list(&mut self) -> Vec<PortInfo> { let mut p = PortInfo::new("/dev/simulated-radio"); p.kind = PortKind::TelemetryRadio; p.product = Some("Simulated SiK radio".into()); vec![p] }
    fn open(&mut self, _: &Path, _: u32) -> io::Result<Box<dyn Transport + Send>> { Ok(Box::new(Paced(self.0.clone()))) }
    fn now(&self) -> Duration { self.0.now() }
    fn sleep(&mut self, time: Duration) { std::thread::sleep(time) }
}

thread_local!(static RADIO: std::cell::OnceCell<SimRadio> = const { std::cell::OnceCell::new() });
fn radio() -> SimRadio { RADIO.with(|r| r.get().cloned()).unwrap() }

fn build(ctx: &Rc<Ctx>) -> gtk4::Widget {
    let w = typhon_page_setup::setup::build(ctx);
    let (c, x) = (ctx.clone(), w.clone());
    gtk4::glib::spawn_future_local(async move { drive(c.clone(), x).await; finish(); c.window.destroy(); });
    w
}
fn main() -> gtk4::glib::ExitCode {
    let radio = SimRadio::new().with_encryption();
    RADIO.with(|r| r.set(radio.clone())).unwrap();
    typhon_page_setup::set_port_host(move || Box::new(Host(radio.clone())));
    const P: &[Page] = &[Page { id: "setup", name: "Setup", icon: "preferences-system-symbolic", build }];
    typhon_ui::shell::run(P)
}

/// Presses a button of an open dialog.
async fn dialog(ctx: &Ctx, label: &str, shot_as: Option<&str>) {
    let find = |click: bool| { let mut hit = false; all(ctx.window.upcast_ref(), &mut |x| { if let Some(b) = x.downcast_ref::<gtk4::Button>() { if b.label().as_deref() == Some(label) && b.is_mapped() { hit = true; if click { b.emit_clicked(); } } } false }); hit };
    let shown = until(15.0, || find(false)).await;
    check(shown, &format!("a dialog asks before '{label}'"));
    if let Some(n) = shot_as { pause(0.8).await; shot(ctx, n); }
    find(true); pause(0.3).await;
}
fn text(w: &gtk4::Widget, n: &str) -> String { find(w, n).and_downcast::<gtk4::Label>().map(|l| l.text().to_string()).unwrap_or_default() }
fn sensitive(w: &gtk4::Widget, n: &str) -> bool { find(w, n).is_some_and(|b| b.is_sensitive()) }
/// The last operation has ended and command mode was left.
async fn idle(w: &gtk4::Widget, what: &str) {
    pause(0.3).await;
    check(until(40.0, || sensitive(w, "sik-read")).await, &format!("{what}: finished"));
    let r = radio(); let r = r.state(); check(!r.in_command_mode() && !r.reporting, &format!("{what}: command mode left"));
}
fn scroll_to(w: &gtk4::Widget, n: &str) {
    let Some(t) = find(w, n) else { return };
    let mut p = t.parent(); while let Some(x) = p { if let Some(s) = x.downcast_ref::<gtk4::ScrolledWindow>() { let child = s.child().unwrap(); if let Some(b) = t.compute_bounds(&child) { let a = s.vadjustment(); a.set_value(a.value() + f64::from(b.y()) - 60.0); } return; } p = x.parent(); }
}
async fn look(ctx: &Ctx, w: &gtk4::Widget, at: &str, name: &str) { scroll_to(w, at); pause(0.6).await; shot(ctx, name); }
fn saved(name: &str) -> (Option<u32>, Option<u32>) {
    let r = radio(); let r = r.state(); let get = |x: &typhon_firmware::sim::RadioState| x.saved.iter().find(|v| v.0 == name).map(|v| v.1);
    (get(&r.local), r.remote.as_ref().and_then(get))
}

async fn drive(ctx: Rc<Ctx>, w: gtk4::Widget) {
    let online = std::env::args().any(|a| a == "-c");
    let list: gtk4::ListBox = find(&w, "setup-list").and_downcast().unwrap();
    pause(0.5).await;
    list.select_row(find(&w, "section:sik").and_downcast::<gtk4::ListBoxRow>().as_ref());
    check(until(5.0, || sensitive(&w, "sik-read")).await, "the simulated port is found");
    if online {
        check(until(15.0, || text(&w, "sik-vehicle").contains("From the connected vehicle")).await, &format!("vehicle report: {}", text(&w, "sik-vehicle")));
        pause(6.0).await; look(&ctx, &w, "sik-vehicle", "sik-vehicle").await;
        check(radio().state().commands.is_empty(), "the port was not touched for it");
        return;
    }
    pause(0.8).await; shot(&ctx, "sik-start");
    click(&w, "sik-read"); idle(&w, "read").await;
    check(text(&w, "sik-text").contains("Vehicle: SiK"), &format!("read: {}", text(&w, "sik-text")));
    pause(0.8).await; shot(&ctx, "sik-read");

    click(&w, "sik-test"); check(until(15.0, || text(&w, "sik-verdict").contains("margin")).await, &format!("link test: {}", text(&w, "sik-verdict")));
    pause(5.0).await; look(&ctx, &w, "sik-verdict", "sik-test").await;
    click(&w, "sik-stop"); idle(&w, "stop").await;

    if std::env::var_os("QUICK").is_some() {
        // Only the looks, with a radio pair that has mistakes.
        { let r = radio(); let mut r = r.state(); r.local.registers[3].1 = 25; r.local.registers[6].1 = 0; if let Some(x) = r.remote.as_mut() { x.registers[2].1 = 128; } r.link = [75, 66, 50, 52]; }
        click(&w, "sik-read"); idle(&w, "read again").await;
        scroll_to(&w, "sik-checks"); pause(0.8).await; shot(&ctx, "sik-checks");
        click(&w, "sik-test"); check(until(15.0, || text(&w, "sik-verdict").contains("margin")).await, "link test"); pause(3.0).await; look(&ctx, &w, "sik-verdict", "sik-test-weak").await; click(&w, "sik-stop"); idle(&w, "stop").await;
        look(&ctx, &w, "sik:both:NETID", "sik-settings").await;
        for x in ["Save and restore", "Firmware update"] { find(&w, &format!("sik-x:{x}")).and_downcast::<gtk4::Expander>().unwrap().set_expanded(true); }
        pause(0.5).await; look(&ctx, &w, "sik-file", "sik-rare").await;
        return;
    }

    // Settings: change the network number through its own field.
    find(&w, "sik:both:NETID").and_downcast::<gtk4::Entry>().unwrap().set_text("77"); pause(0.2).await;
    look(&ctx, &w, "sik:both:NETID", "sik-settings").await;
    click(&w, "sik-write"); dialog(&ctx, "Write", None).await; idle(&w, "write").await;
    check(saved("NETID") == (Some(77), Some(77)), &format!("NETID written to both: {:?}", saved("NETID")));

    look(&ctx, &w, "sik-preset", "sik-presets").await;
    find(&w, "sik-preset").and_downcast::<gtk4::DropDown>().unwrap().set_selected(0);
    click(&w, "sik-preset-apply"); dialog(&ctx, "Apply", Some("sik-preset-dialog")).await; idle(&w, "preset").await;
    check(saved("AIR_SPEED") == (Some(24), Some(24)) && saved("ECC") == (Some(1), Some(1)), "long range preset on both");
    click(&w, "sik-pair"); dialog(&ctx, "Pair", None).await; idle(&w, "pair").await;
    let id = saved("NETID"); check(id.0 == id.1 && id.0 != Some(77), &format!("paired on a new number: {id:?}"));

    for x in ["Save and restore", "Encryption", "Factory settings", "Firmware update"] { find(&w, &format!("sik-x:{x}")).and_downcast::<gtk4::Expander>().unwrap().set_expanded(true); }
    let file = out("radio-settings.json"); let _ = std::fs::remove_file(&file);
    find(&w, "sik-file").and_downcast::<gtk4::Entry>().unwrap().set_text(&file);
    click(&w, "sik-save"); idle(&w, "save").await; check(std::fs::read_to_string(&file).is_ok_and(|t| t.contains("typhon-sik-settings")), "settings file written");
    { let r = radio(); let mut r = r.state(); r.local.registers[4].1 = 11; r.local.saved[4].1 = 11; }
    click(&w, "sik-load"); dialog(&ctx, "Load", Some("sik-load-dialog")).await; idle(&w, "load").await;
    check(saved("TXPOWER").0 == Some(20), "the file's value is back");

    let before = radio().state().local.saved_key.clone();
    click(&w, "sik-key"); dialog(&ctx, "Set key", None).await; idle(&w, "key").await;
    { let r = radio(); let r = r.state(); check(r.local.saved_key != before && r.remote.as_ref().is_some_and(|x| x.saved_key == r.local.saved_key), "the same new key on both"); }
    look(&ctx, &w, "sik-file", "sik-more").await;

    click(&w, "sik-reset-both"); dialog(&ctx, "Restore", None).await; idle(&w, "factory settings").await;
    check(saved("NETID") == (Some(25), Some(25)), "factory settings on both");

    let hex = out("radio~hm_trp.ihx"); std::fs::write(&hex, radio_firmware(8000, false)).unwrap();
    let fw = find(&w, "sik-fw-file").and_downcast::<gtk4::Entry>().unwrap();
    fw.set_text(&file); click(&w, "sik-fw"); idle(&w, "bad file").await; check(text(&w, "sik-fw-text").starts_with("Nothing was changed"), &text(&w, "sik-fw-text"));
    fw.set_text(&hex);
    radio().state().boot.fault = Some(RadioFault::PowerLossAtBlock(60));
    click(&w, "sik-fw"); dialog(&ctx, "Update", Some("sik-fw-dialog")).await; pause(0.3).await;
    check(until(30.0, || text(&w, "sik-fw-text").contains("bootloader")).await, &format!("power loss: {}", text(&w, "sik-fw-text")));
    look(&ctx, &w, "sik-fw-file", "sik-fw-failed").await;
    { let r = radio(); let mut r = r.state(); r.plugged_in = true; r.boot.fault = None; }
    click(&w, "sik-fw"); dialog(&ctx, "Update", None).await;
    check(until(40.0, || text(&w, "sik-fw-text").starts_with("Firmware written and verified")).await, &format!("again: {}", text(&w, "sik-fw-text")));
    idle(&w, "update").await; check(!radio().state().boot.active, "the radio runs its firmware");
    look(&ctx, &w, "sik-fw-file", "sik-fw-done").await;

    // Leaving the section ends a running test.
    click(&w, "sik-test"); check(until(15.0, || radio().state().reporting).await, "test running");
    list.select_row(find(&w, "section:advanced").and_downcast::<gtk4::ListBoxRow>().as_ref());
    check(until(10.0, || { let r = radio(); let r = r.state(); !r.reporting && !r.in_command_mode() }).await, "leaving the section stops the test and leaves command mode");
    list.select_row(find(&w, "section:sik").and_downcast::<gtk4::ListBoxRow>().as_ref());
    check(until(5.0, || sensitive(&w, "sik-read")).await, "usable again");
}
