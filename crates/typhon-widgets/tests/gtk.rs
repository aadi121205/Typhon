//! Checks that need GTK. GTK insists on the main thread, hence no test harness.
//!
//! The stylesheet check runs wherever a display is available. The rest opens a window, so it only runs when asked to:
//! `TYPHON_WINDOW_TESTS=1 GDK_BACKEND=x11 xvfb-run -a cargo test -p typhon-widgets --test gtk`

use gtk4::{glib, prelude::*};
use libadwaita as adw;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};
use typhon_widgets::*;

/// Runs the main loop for a while.
fn spin(ms: u64) {
    let done = Rc::new(Cell::new(false));
    let d = done.clone();
    glib::timeout_add_local_once(Duration::from_millis(ms), move || d.set(true));
    while !done.get() {
        glib::MainContext::default().iteration(true);
    }
}

fn hold_button(window: &gtk4::Window) {
    let b = HoldButton::new("Arm");
    b.set_hold_time(0.4);
    let counts = Rc::new([Cell::new(0), Cell::new(0), Cell::new(0)]);
    let bump = |i: usize| {
        let c = counts.clone();
        move |_: &HoldButton| c[i].set(c[i].get() + 1)
    };
    b.connect_confirmed(bump(0));
    b.connect_cancelled(bump(1));
    b.connect_released(bump(2));
    let seen = || (counts[0].get(), counts[1].get(), counts[2].get());
    window.set_child(Some(&b));
    spin(200);

    b.simulate_press();
    spin(200);
    assert!(
        b.is_holding() && b.progress() > 0.1,
        "progress {}",
        b.progress()
    );
    b.simulate_release();
    spin(600);
    assert_eq!(seen(), (0, 1, 0), "early release cancels");

    b.simulate_press();
    let start = Instant::now();
    while counts[0].get() == 0 {
        assert!(start.elapsed() < Duration::from_secs(5));
        spin(5);
    }
    assert!(
        start.elapsed() >= Duration::from_millis(395),
        "{:?}",
        start.elapsed()
    );
    b.simulate_release();
    assert_eq!(seen(), (1, 1, 1), "confirm, then release");

    b.simulate_press();
    spin(100);
    b.set_sensitive(false);
    assert_eq!(seen(), (1, 2, 1), "insensitive cancels");
    b.simulate_press();
    assert!(!b.is_holding());
    b.set_sensitive(true);

    b.simulate_press();
    spin(50);
    std::thread::sleep(Duration::from_millis(800));
    spin(20);
    assert_eq!(seen().0, 1, "a stall must not confirm");
    window.set_child(None::<&gtk4::Widget>);
    assert_eq!(seen(), (1, 3, 1), "removal cancels");
}

fn hud(window: &gtk4::Window) {
    let hud = Hud::new();
    window.set_child(Some(&hud));
    let sample = |roll| HudData {
        link: LinkState::Connected,
        roll: Some(roll),
        pitch: Some(0.0),
        ..Default::default()
    };
    hud.set_data(sample(0.0));
    spin(300);
    let before = hud.draw_count();
    for _ in 0..20 {
        hud.set_data(sample(0.001));
        spin(10);
    }
    assert_eq!(hud.draw_count(), before, "unchanged data must not redraw");
    hud.set_data(sample(30.0));
    spin(1000);
    let moved = hud.draw_count() - before;
    assert!(moved > 5, "glides over several frames, saw {moved}");
    let settled = hud.draw_count();
    spin(300);
    assert_eq!(hud.draw_count(), settled, "stops drawing once settled");
    style::set_theme(style::Theme::Light);
    spin(200);
    assert!(hud.draw_count() > settled, "a theme change redraws");
    style::set_theme(style::Theme::Dark);
}

fn log_plot(window: &gtk4::Window) {
    let p = LogPlot::new();
    let calls = Rc::new(Cell::new(0));
    let c = calls.clone();
    p.connect_view_changed(move |_, _| c.set(c.get() + 1));
    let c = calls.clone();
    p.connect_cursor_moved(move |_| c.set(c.get() + 1));
    window.set_child(Some(&p));
    spin(50);
    assert_eq!(p.view(), None);
    let t: Vec<f64> = (0..1000).map(f64::from).collect();
    p.add_series(LogSeries::new("a", "m", t.clone(), t).unwrap(), Axis::Right);
    assert_eq!(p.view(), Some((0.0, 999.0)));
    p.set_view(-50.0, 50.0);
    assert_eq!(p.view(), Some((0.0, 100.0)));
    p.set_view(f64::NAN, 1.0);
    p.set_cursor(Some(10.0));
    p.set_series_visible(0, false);
    spin(100);
    assert_eq!(p.view(), Some((0.0, 100.0)));
    assert_eq!(calls.get(), 0, "changes from outside are not echoed");
    p.clear();
    spin(50);
}

fn live_plot(window: &gtk4::Window) {
    let p = LivePlot::new();
    let ids: Vec<_> = (0..12)
        .map(|i| p.add_series(&format!("s{i}"), ""))
        .collect();
    window.set_child(Some(&p));
    for i in 0..100 {
        for id in &ids {
            p.push(*id, i as f64 * 0.02, (i % 10 != 0).then_some(f64::from(i)));
        }
    }
    p.set_paused(true);
    p.push(ids[0], 10.0, Some(1.0));
    p.set_series_visible(ids[3], false);
    spin(300);
    p.remove_all_series();
    p.push(ids[0], 11.0, Some(1.0));
    spin(300);
}

fn main() {
    if adw::init().is_err() {
        println!("skipped: no display");
        return;
    }
    assert_eq!(style::parse_errors(), Vec::<String>::new());
    println!("stylesheet ok");
    if std::env::var_os("TYPHON_WINDOW_TESTS").is_none() {
        println!("window tests skipped: set TYPHON_WINDOW_TESTS=1 on a private display");
        return;
    }
    style::set_theme(style::Theme::Dark);
    style::install();
    let window = gtk4::Window::builder()
        .default_width(640)
        .default_height(400)
        .build();
    window.present();
    for (name, test) in [
        ("hold button", hold_button as fn(&gtk4::Window)),
        ("hud", hud),
        ("log plot", log_plot),
        ("live plot", live_plot),
    ] {
        test(&window);
        println!("{name} ok");
    }
}
