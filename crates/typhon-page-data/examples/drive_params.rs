//! Drives the Params page against a simulator through its own widgets. usage: drive_params OUTDIR -c tcp:127.0.0.1:6150
#[path = "util/mod.rs"] mod util;
use gtk4::prelude::*;
use std::rc::Rc;
use std::time::Instant;
use typhon_ui::{Ctx, Page};
use util::*;

fn build(ctx: &Rc<Ctx>) -> gtk4::Widget { let t = Instant::now(); let w = typhon_page_data::params::build(ctx); println!("page built in {:.1} ms", t.elapsed().as_secs_f64() * 1e3); let c = ctx.clone(); let w2 = w.clone(); gtk4::glib::spawn_future_local(async move { script(c.clone(), w2).await; c.window.destroy(); }); w }
fn main() -> gtk4::glib::ExitCode { typhon_ui::shell::run(&[Page { id: "params", name: "Params", icon: "view-list-symbolic", build }]) }

async fn edit(w: &gtk4::Widget, name: &str, v: &str) { w.activate_action("params.edit", Some(&name.to_variant())).unwrap(); check(until(2.0, || find(w, "params-entry").is_some()).await, &format!("editor opens for {name}")); let e: gtk4::Entry = find(w, "params-entry").and_downcast().unwrap(); e.set_text(v); e.emit_activate(); pause(0.05).await; }
async fn script(ctx: Rc<Ctx>, w: gtk4::Widget) {
    let t = Instant::now(); let count = || find(&w, "params-count").and_downcast::<gtk4::Label>().map(|l| l.text().to_string()).unwrap_or_default();
    check(until(20.0, || !ctx.hub.vehicle_ids().is_empty()).await, "vehicle found"); let t1 = Instant::now(); check(until(20.0, || count().parse::<u32>().unwrap_or(0) > 500).await, "parameters loaded"); println!("loaded {} parameters {:.0} ms after the first heartbeat ({:.1} s after start)", count(), t1.elapsed().as_secs_f64() * 1e3, t.elapsed().as_secs_f64());
    check(until(20.0, || labels(&w).iter().any(|l| l.ends_with("documentation"))).await, "documentation loaded"); pause(0.5).await; shot(&ctx, "params-1");
    let v = ctx.vehicle().unwrap(); let id = v.id; let val = |n: &str| ctx.hub.vehicle(id).param(n).map(|p| p.value);
    // Search latency, one keystroke after another.
    let s: gtk4::SearchEntry = find(&w, "params-search").and_downcast().unwrap(); let mut ms = vec![]; for q in ["battery low voltage", "WPNAV_SPEED", "what happens when radio is lost", "e", "ATC*P", "zzzzqq"] { for n in 1..=q.len() { let t = Instant::now(); s.set_text(&q[..n]); ms.push(t.elapsed().as_secs_f64() * 1e3); frame(&w).await; } println!("  '{q}': {}", count()); if q.starts_with("batt") { shot(&ctx, "params-search"); }
        if q == "zzzzqq" { shot(&ctx, "params-none"); } } report("search per keystroke", ms);
    s.set_text("ATC_RAT_RLL"); pause(0.2).await; shot(&ctx, "params-atc"); s.set_text("");
    // Edit and write.
    let v0 = val("RTL_SPEED_MS").or(val("RTL_SPEED")).unwrap(); let n = if val("RTL_SPEED_MS").is_some() { "RTL_SPEED_MS" } else { "RTL_SPEED" }; edit(&w, n, &(v0 + 1.0).to_string()).await; edit(&w, "RC10_OPTION", "7").await; edit(&w, "BATT_ARM_MAH", "1e3").await; edit(&w, "SERVO9_FUNCTION", "1.5").await;
    w.activate_action("params.edit", Some(&"SERIAL2_BAUD".to_variant())).unwrap(); pause(0.4).await; shot(&ctx, "params-options"); let o = find(&w, "option-921"); check(o.is_some(), "value list offers 921600"); if let Some(b) = o.and_downcast::<gtk4::Button>() { b.emit_clicked(); } pause(0.1).await;
    w.activate_action("params.edit", Some(&"LOG_BITMASK".to_variant())).unwrap(); pause(0.4).await; shot(&ctx, "params-bits"); let k: gtk4::CheckButton = find(&w, "bit-0").and_downcast().unwrap(); let was = val("LOG_BITMASK").unwrap() as i64; k.set_active(was & 1 == 0); let e: gtk4::Entry = find(&w, "params-entry").and_downcast().unwrap(); check(e.text().parse::<i64>() == Ok(was ^ 1), "bit checkbox changes the number"); e.emit_activate(); pause(0.2).await;
    edit(&w, "RC10_OPTION", "abc").await; check(until(1.0, || true).await && val("RC10_OPTION") != Some(7.0), "nothing written before review"); shot(&ctx, "params-staged");
    click(&w, "params-review"); pause(0.5).await; shot(&ctx, "params-review"); let win: gtk4::Widget = ctx.window.clone().upcast(); click(&win, "review-write"); check(until(10.0, || find(&win, "review-undo").is_some_and(|b| b.is_visible())).await, "failure is kept"); pause(0.3).await; shot(&ctx, "params-failed");
    check(val(n) == Some(v0 + 1.0), "changed value is on the vehicle"); check(val("RC10_OPTION") == Some(7.0), "second value too"); check(v.read_param("LOG_BITMASK").map(|p| p.value as i64).ok() == Some(was ^ 1), "bitmask read back"); check(labels(&win).iter().any(|l| l.contains("vehicle kept")), "reason of the refusal is shown"); click(&win, "review-undo"); pause(0.6).await;
    // Enabling a feature makes parameters appear.
    let before = ctx.hub.vehicle(id).params().len(); edit(&w, "PRX1_TYPE", "4").await; edit(&w, "TERRAIN_ENABLE", "0").await; edit(&w, "SCR_ENABLE", "1").await; click(&w, "params-review"); pause(0.4).await; click(&win, "review-write"); check(until(10.0, || find(&win, "review-write").is_none()).await, "written, dialog closes"); pause(0.3).await; let after = ctx.hub.vehicle(id).params().len(); println!("parameters {before} -> {after}, list shows {}", count()); check(after > before && count() == after.to_string(), "new parameters were fetched"); check(labels(&w).iter().any(|l| l.contains("Reboot to use")), "reboot notice"); shot(&ctx, "params-reboot");
    // Files.
    let f = out("saved.param"); w.activate_action("params.save", Some(&f.to_variant())).unwrap(); check(until(3.0, || std::path::Path::new(&f).exists()).await, "file saved"); let t = std::fs::read_to_string(&f).unwrap(); check(t.lines().count() == after, "file has every parameter");
    let t = t.lines().map(|l| if l.starts_with("COMPASS_OFS_X,") { "COMPASS_OFS_X,77".into() } else if l.starts_with(&format!("{n},")) { format!("{n},{v0}") } else if l.starts_with("RC10_OPTION,") { "RC10_OPTION,0".into() } else { l.to_string() }).collect::<Vec<_>>().join("\n"); let g = out("changed.param"); std::fs::write(&g, t).unwrap(); w.activate_action("params.compare", Some(&g.to_variant())).unwrap(); check(until(3.0, || find(&win, "compare-stage").is_some()).await, "comparison opens"); pause(0.4).await; shot(&ctx, "params-compare");
    let b: gtk4::Button = find(&win, "compare-stage").and_downcast().unwrap(); check(b.label().as_deref() == Some("Stage 2 values"), "calibration is skipped"); find(&win, "compare-all").and_downcast::<gtk4::CheckButton>().unwrap().set_active(true); check(b.label().as_deref() == Some("Stage 3 values"), "unless asked"); find(&win, "compare-all").and_downcast::<gtk4::CheckButton>().unwrap().set_active(false); b.emit_clicked(); pause(0.5).await; click(&w, "params-review"); pause(0.4).await; click(&win, "review-write"); check(until(10.0, || find(&win, "review-write").is_none()).await && val(n) == Some(v0) && val("RC10_OPTION") == Some(0.0), "file values written");
    for n in ["TERRAIN_ENABLE", "SCR_ENABLE", "PRX1_TYPE", "SERIAL2_BAUD", "LOG_BITMASK", "BATT_ARM_MAH", "SERVO9_FUNCTION"] { let d = v.param(n).and_then(|p| p.default).unwrap_or(0.0); edit(&w, n, &d.to_string()).await; } click(&w, "params-review"); pause(0.4).await; click(&win, "review-write"); until(10.0, || find(&win, "review-write").is_none()).await;
    // Offline.
    ctx.disconnect_all(); w.activate_action("params.open", Some(&g.to_variant())).unwrap(); pause(1.5).await; shot(&ctx, "params-file"); edit(&w, "RC10_OPTION", "9").await; let h = out("offline.param"); w.activate_action("params.save", Some(&h.to_variant())).unwrap(); pause(0.5).await; check(std::fs::read_to_string(&h).unwrap_or_default().contains("RC10_OPTION,9\n"), "offline edit saved");
    finish();
}
