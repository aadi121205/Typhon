//! Drives the Tools tab of the Logs page. usage: LOG=a.bin [LOG2=b.bin] [PHOTOS=dir] OUT=dir drive_logtools
//! [-c tcp:127.0.0.1:6120] [--theme light] [--size 1000x600]
#[path = "util/mod.rs"]
mod util;
use gtk4::prelude::*;
use std::rc::Rc;
use typhon_ui::{Ctx, Page};
use util::*;

fn build(ctx: &Rc<Ctx>) -> gtk4::Widget {
    let w = typhon_page_data::logs::build(ctx);
    let (c, w2) = (ctx.clone(), w.clone());
    gtk4::glib::spawn_future_local(async move {
        script(c.clone(), w2).await;
        c.window.destroy();
    });
    w
}

fn main() -> gtk4::glib::ExitCode {
    typhon_ui::shell::run(&[
        Page { id: "logs", name: "Logs", icon: "document-open-recent-symbolic", build },
        Page { id: "params", name: "Params", icon: "view-list-symbolic", build: typhon_page_data::params::build },
    ])
}

fn text(w: &gtk4::Widget, n: &str) -> String {
    find(w, n).and_downcast::<gtk4::Label>().map(|l| l.text().to_string()).unwrap_or_default()
}

async fn script(ctx: Rc<Ctx>, w: gtk4::Widget) {
    let log = std::env::var("LOG").expect("LOG");
    let dir = std::env::var("OUT").expect("OUT");
    let tag = std::env::var("TAG").unwrap_or_default();
    let connected = std::env::args().any(|a| a == "-c");
    pause(0.5).await;
    w.activate_action("logs.open", Some(&log.to_variant())).unwrap();
    check(until(60.0, || find(&w, "tab-tools").is_some_and(|b| b.is_mapped())).await, "log opened");
    pause(0.5).await;
    find(&w, "tab-tools").and_downcast::<gtk4::ToggleButton>().unwrap().set_active(true);
    let tools = find(&w, "logs-tools").expect("tools");
    let tool = |n: &str, v: &str| tools.activate_action(&format!("tools.{n}"), Some(&v.to_variant())).unwrap();
    let busy = || find(&w, "tool-job").is_some_and(|l| l.is_mapped());
    let idle = || async { pause(0.3).await; until(50.0, || !busy()).await };
    let shoot = |n: &str| shot(&ctx, &format!("{n}{tag}"));
    pause(0.3).await;
    shoot("tools-compass-empty");

    click(&w, "mag-go");
    pause(0.3).await;
    shoot("tools-busy");
    check(idle().await, "compass fit finishes");
    check(find(&w, "mag-save").is_some(), "compass fit gives a result");
    pause(0.3).await;
    shoot("tools-compass");
    let param = format!("{dir}/gui-compass.param");
    let _ = std::fs::remove_file(&param);
    tool("magfit-save", &param);
    check(until(5.0, || std::fs::read_to_string(&param).is_ok_and(|t| t.contains("COMPASS_OFS_X"))).await, "parameter file saved");

    // Cancel.
    click(&w, "mag-go");
    pause(0.3).await;
    click(&w, "tool-cancel");
    pause(0.2).await;
    check(!busy() && find(&w, "mag-save").is_none(), "cancel drops the job");
    click(&w, "mag-go");
    idle().await;

    if connected {
        check(until(20.0, || ctx.vehicle().is_some()).await, "vehicle connected");
        let v = ctx.vehicle().unwrap();
        let before = v.param("COMPASS_OFS_X").map(|p| p.value);
        click(&w, "mag-stage");
        pause(0.6).await;
        shoot("tools-stage-confirm");
        let dialog: gtk4::Widget = ctx.window.clone().upcast();
        let stage = all(&dialog, &mut |x| x.downcast_ref::<gtk4::Button>().is_some_and(|b| b.label().as_deref() == Some("Stage")));
        stage.and_downcast::<gtk4::Button>().expect("Stage button").emit_clicked();
        check(until(40.0, || labels(&dialog).iter().any(|l| l.starts_with("Review and write"))).await, "Params page shows staged edits");
        pause(1.0).await;
        shoot("tools-staged-params");
        check(v.param("COMPASS_OFS_X").map(|p| p.value) == before, "nothing is written by staging");
        ctx.show_page("logs");
        pause(0.5).await;
    }

    tool("page", "spectrogram");
    pause(0.3).await;
    click(&w, "spec-go");
    check(idle().await, "spectrogram finishes");
    pause(0.5).await;
    shoot("tools-spectrogram");
    println!("  {}", text(&w, "notch-text").replace('\n', " | "));
    find(&w, "spec-overlay").and_downcast::<gtk4::DropDown>().unwrap().set_selected(1);
    find(&w, "spec-top").and_downcast::<gtk4::DropDown>().unwrap().set_selected(1);
    pause(0.4).await;
    shoot("tools-spectrogram-rpm");

    tool("page", "step");
    click(&w, "step-go");
    check(idle().await, "step response finishes");
    pause(0.5).await;
    check(find(&w, "step-Roll").is_some(), "roll step response shown");
    shoot("tools-step");

    if let Ok(second) = std::env::var("LOG2") {
        tool("page", "compare");
        tool("compare-open", &second);
        check(idle().await, "second log read");
        check(idle().await, "comparison finishes");
        pause(0.5).await;
        println!("  {}", text(&w, "compare-note"));
        shoot("tools-compare");
    }
    if let Ok(photos) = std::env::var("PHOTOS") {
        tool("page", "geotag");
        tool("geotag-folder", &photos);
        check(idle().await, "photos matched");
        pause(0.3).await;
        let out = format!("{dir}/gui-tagged");
        let _ = std::fs::remove_dir_all(&out);
        tool("geotag-write", &out);
        check(idle().await, "copies written");
        check(std::path::Path::new(&out).join("positions.csv").exists(), "positions.csv written");
        println!("  {}", text(&w, "geo-text").replace('\n', " | "));
        shoot("tools-geotag");
    }
    tool("page", "export");
    let (report, earth) = (format!("{dir}/gui-report.html"), format!("{dir}/gui-flight.kmz"));
    let _ = (std::fs::remove_file(&report), std::fs::remove_file(&earth));
    tool("report", &report);
    idle().await;
    tool("earth", &earth);
    idle().await;
    let size = |f: &str| std::fs::metadata(f).map(|m| m.len()).unwrap_or(0);
    check(size(&report) > 1000 && size(&earth) > 1000, &format!("report {} B, KMZ {} B", size(&report), size(&earth)));
    pause(0.3).await;
    shoot("tools-export");
    finish();
}
