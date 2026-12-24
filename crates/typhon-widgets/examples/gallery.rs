//! Every widget with moving synthetic data.
//!
//! `cargo run -p typhon-widgets --example gallery -- [--theme dark|light] [--size WxH] [--widget NAME] [--state NAME]
//!  [--screenshot FILE] [--bench FRAMES]`
//!
//! Widgets: all, hud, live, log, hold, chips, servo, cube, compass. States: normal, warn, lost, stale, steep, none,
//! and 0 to 5 for the calibration poses.
//! `--screenshot` and `--bench` exit when done. Run them on a private display:
//! `GDK_BACKEND=x11 xvfb-run -a -s "-screen 0 2000x1200x24" ...`

use gtk4::{gdk, glib, gsk, prelude::*};
use libadwaita as adw;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};
use typhon_widgets::*;

#[derive(Clone)]
struct Args {
    screenshot: Option<String>,
    dark: bool,
    size: (i32, i32),
    widget: String,
    state: String,
    bench: Option<u32>,
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args {
        screenshot: None,
        dark: true,
        size: (1280, 720),
        widget: "all".into(),
        state: "normal".into(),
        bench: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let v = it.next().ok_or(format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--screenshot" => a.screenshot = Some(v),
            "--theme" => {
                a.dark = match v.as_str() {
                    "dark" => true,
                    "light" => false,
                    _ => return Err("--theme is dark or light".into()),
                }
            }
            "--size" => {
                a.size = v
                    .split_once('x')
                    .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
                    .filter(|&(w, h)| (100..=8000).contains(&w) && (100..=8000).contains(&h))
                    .ok_or("--size is WxH")?
            }
            "--widget" => a.widget = v,
            "--state" => a.state = v,
            "--bench" => a.bench = Some(v.parse().map_err(|_| "--bench is a number")?),
            _ => return Err(format!("unknown option {flag}")),
        }
    }
    Ok(a)
}

/// Flight at time `t`.
fn flight(t: f64, state: &str) -> HudData {
    if state == "none" {
        return HudData::default();
    }
    let warn = state == "warn";
    let steep = state == "steep";
    let msg = |level, text: &str| HudMessage {
        level,
        text: text.into(),
    };
    HudData {
        link: if state == "lost" {
            LinkState::Lost { age_s: 4.0 }
        } else {
            LinkState::Connected
        },
        stale: if state == "stale" {
            HudStale {
                attitude: true,
                altitude: true,
                gps: true,
                ..Default::default()
            }
        } else {
            HudStale::default()
        },
        roll: Some(if steep { 125.0 } else { 0.0 } + 18.0 * (t * 0.7).sin() + 6.0),
        pitch: Some(if steep { 52.0 } else { 0.0 } + 7.0 * (t * 0.45).cos()),
        heading: Some(40.0 + 12.0 * t),
        course: Some(43.0 + 12.0 * t),
        airspeed: (!warn).then(|| 14.2 + 1.5 * (t * 0.5).sin()),
        groundspeed: Some(12.6 + 2.0 * (t * 0.4).sin()),
        speed_source: SpeedSource::Ground,
        altitude: Some(if warn { 1034.0 } else { 52.0 } + 9.0 * (t * 0.3).sin()),
        climb: Some(if warn { -6.4 } else { 2.7 * (t * 0.3).cos() }),
        target_heading: Some(95.0),
        target_speed: Some(15.0),
        target_altitude: Some(if warn { 1100.0 } else { 60.0 }),
        throttle: Some(46.0 + 10.0 * (t * 0.9).sin()),
        mode: Some(if warn { "SMART_RTL" } else { "LOITER" }.into()),
        armed: Some(true),
        battery_voltage: Some(22.4),
        battery_current: Some(14.2),
        battery_remaining: Some(if warn { 14.0 } else { 74.0 }),
        battery_level: None,
        gps_fix: Some(if warn { GpsFix::Fix2D } else { GpsFix::Fix3D }),
        gps_satellites: Some(if warn { 5 } else { 16 }),
        gps_hdop: Some(0.7),
        wind_direction: Some(300.0),
        wind_speed: Some(5.2),
        ekf: if warn { Level::Danger } else { Level::Ok },
        vibration: if warn { Level::Warn } else { Level::Ok },
        waypoint: Some(5),
        waypoint_distance: Some(if warn { 12_300.0 } else { 230.0 - t }),
        messages: if warn {
            vec![
                msg(
                    Level::Warn,
                    "PreArm: Compass 1 not calibrated and offsets are too high",
                ),
                msg(Level::Danger, "FAILSAFE: Battery critical"),
                msg(Level::Warn, "PreArm: Throttle below failsafe"),
                msg(Level::Warn, "PreArm: Logging failed"),
                msg(Level::Warn, "PreArm: Check fence"),
            ]
        } else {
            Vec::new()
        },
    }
}

const TRACES: [(&str, &str); 10] = [
    ("Roll", "deg"),
    ("Roll desired", "deg"),
    ("Pitch", "deg"),
    ("Pitch desired", "deg"),
    ("Yaw rate", "deg"),
    ("P", "deg"),
    ("I", "deg"),
    ("D", "deg"),
    ("FF", "deg"),
    ("Output", "deg"),
];

fn trace(i: usize, t: f64) -> f64 {
    let k = i as f64;
    let step = if ((t * 0.5) as i64) % 2 == 0 {
        8.0
    } else {
        -8.0
    };
    let phase = (t * 0.5).fract() * 2.0;
    match i {
        0 => step * (1.0 - (-phase * 4.0).exp() * (phase * 14.0).cos() * 1.6),
        1 => step,
        _ => {
            (k * 1.7 - 9.0) * 1.6
                + (3.0 + k * 0.2) * (t * (0.6 + 0.21 * k) + k).sin()
                + 0.4 * (t * 31.0 + k).sin()
        }
    }
}

struct Gallery {
    hud: Hud,
    live: LivePlot,
    ids: Vec<SeriesId>,
    log: LogPlot,
    servo: ServoBars,
    cube: AttitudeCube,
    compass: CompassFit,
    holds: Vec<HoldButton>,
    chips: Vec<StatusChip>,
}

fn log_samples(n: usize, rate: f64, f: impl Fn(f64) -> f64) -> (Vec<f64>, Vec<f64>) {
    (0..n).map(|i| i as f64 / rate).map(|t| (t, f(t))).unzip()
}

fn build(state: &str) -> Gallery {
    let live = LivePlot::new();
    live.set_title("Roll tuning");
    let ids: Vec<_> = TRACES.iter().map(|(n, u)| live.add_series(n, u)).collect();
    live.set_time_window(10.0);

    let log = LogPlot::new();
    // Ten minutes at 5 kHz: three million samples per fast series.
    let noise = |t: f64| ((t * 91_237.31).sin() * 43_758.545).fract();
    let started = Instant::now();
    let (t, v) = log_samples(3_000_000, 5000.0, |t| {
        60.0 * (t / 95.0).sin().abs() + 1.5 * noise(t)
    });
    log.add_series(LogSeries::new("BARO.Alt", "m", t, v).unwrap(), Axis::Left);
    let (t, v) = log_samples(3_000_000, 5000.0, |t| {
        if (300.0..312.0).contains(&t) {
            f64::NAN
        } else {
            25.2 - t * 0.006 - 0.5 * noise(t).abs() * (t / 95.0).sin().abs()
        }
    });
    log.add_series(LogSeries::new("BAT.Volt", "V", t, v).unwrap(), Axis::Right);
    let (t, v) = log_samples(3000, 5.0, |t| 60.0 * (t / 95.0).sin().abs().max(0.05));
    log.add_series(LogSeries::new("CTUN.DAlt", "m", t, v).unwrap(), Axis::Left);
    eprintln!(
        "log series built in {:?} (6 003 000 samples)",
        started.elapsed()
    );
    let band = |start: f64, end: f64, label: &str, color_index| ModeBand {
        start,
        end,
        label: label.into(),
        color_index,
    };
    log.set_bands(vec![
        band(0.0, 80.0, "STABILIZE", 0),
        band(80.0, 260.0, "AUTO", 3),
        band(260.0, 290.0, "LOITER", 5),
        band(290.0, 480.0, "GUIDED", 4),
        band(480.0, 600.0, "RTL", 1),
    ]);
    let mark = |time, label: &str, level| EventMarker {
        time,
        label: label.into(),
        level,
    };
    log.set_markers(vec![
        mark(12.0, "Armed", Level::Ok),
        mark(300.0, "EKF variance", Level::Warn),
        mark(312.0, "Battery failsafe", Level::Danger),
        mark(590.0, "Disarmed", Level::Unknown),
    ]);
    log.connect_view_changed(|a, b| println!("log view {a:.1} to {b:.1}"));
    if state == "warn" {
        log.set_view(280.0, 330.0);
        log.set_cursor(Some(315.0));
        live.set_paused(true);
    }

    let holds = [
        ("Arm", "danger-action", None),
        ("Return to launch", "", Some("40 m")),
        ("Takeoff", "ok", None),
    ]
    .into_iter()
    .map(|(label, class, sub)| {
        let b = HoldButton::new(label);
        if !class.is_empty() {
            b.add_css_class(class);
        }
        b.set_sublabel(sub);
        let l = label.to_owned();
        b.connect_confirmed(move |_| println!("{l}: confirmed"));
        let l = label.to_owned();
        b.connect_cancelled(move |_| println!("{l}: cancelled"));
        b
    })
    .collect();

    let chips = [
        ("Link", Some("98%"), Level::Ok),
        ("Battery", Some("21.1 V  24%"), Level::Warn),
        ("GPS", Some("NO FIX"), Level::Danger),
        ("EKF", None, Level::Ok),
        ("Mode", Some("LOITER"), Level::Ok),
    ]
    .into_iter()
    .map(|(l, v, level)| {
        let c = StatusChip::new(l);
        c.set_status(v, level);
        c
    })
    .collect::<Vec<_>>();
    chips[4].set_stale(true);

    let compass = CompassFit::new();
    compass.set_title("Compass 1");
    let cube = AttitudeCube::new();
    Gallery {
        hud: Hud::new(),
        live,
        ids,
        log,
        servo: ServoBars::new(),
        cube,
        compass,
        holds,
        chips,
    }
}

impl Gallery {
    fn update(&self, t: f64, state: &str) {
        self.hud.set_data(flight(t, state));
        for (i, id) in self.ids.iter().enumerate() {
            self.live.push(*id, t, Some(trace(i, t)));
        }
        let names = [
            "Roll", "Pitch", "Throttle", "Yaw", "Mode", "Gear", "Flaps", "",
        ];
        let channels: Vec<_> = (0..16u8)
            .map(|i| {
                let swing = 400.0 * (t * (0.5 + 0.07 * i as f64) + i as f64).sin();
                let unused = i > 12;
                ServoChannel {
                    number: i + 1,
                    label: names[i as usize % 8].into(),
                    value: (!unused)
                        .then_some((1500.0 + if i == 5 { 650.0 } else { swing }) as u16),
                    min: (!unused).then_some(1100),
                    trim: (!unused).then_some(if i == 2 { 1100 } else { 1500 }),
                    max: (!unused).then_some(1900),
                    reversed: i == 1,
                }
            })
            .collect();
        self.servo.set_channels(&channels);

        let pose = CalPose::ALL[(t / 3.0 + 2.0) as usize % 6];
        // States 0 to 5 hold one calibration pose, part of the way there.
        let fixed = state.parse::<usize>().ok();
        let pose = fixed.map_or(pose, |i| CalPose::ALL[i % 6]);
        self.cube.set_pose(Some(pose));
        let (r, p) = pose.attitude();
        let k = if fixed.is_some() {
            0.8
        } else {
            (t % 3.0 / 2.0).min(1.0)
        };
        self.cube.set_attitude(Some((r * k, p * k, 0.0)));

        let n = ((t * 25.0) as usize).min(900);
        let samples: Vec<_> = (0..n)
            .map(|i| {
                let (a, z) = (i as f32 * 0.35, (i as f32 * 0.0061).sin());
                let r = (1.0 - z * z).sqrt();
                [r * a.cos(), r * a.sin(), z]
            })
            .collect();
        let mut mask = [0u8; 10];
        for s in samples.iter().filter_map(|s| CompassFit::section_of(*s)) {
            mask[s / 8] |= 1 << (s % 8);
        }
        self.compass.set_samples(&samples);
        self.compass.set_completion_mask(Some(mask));
        self.compass.set_direction(samples.last().copied());
        self.compass.set_progress(Some(
            mask.iter().map(|b| b.count_ones()).sum::<u32>() as f64 / 0.8,
        ));
        self.compass
            .set_outcome((n > 850).then_some((Level::Ok, "Fitness 4.2, good")));
    }

    fn layout(&self, which: &str, width: i32) -> gtk4::Widget {
        let hbox = || gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let vbox = || gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        let wrap = |items: Vec<gtk4::Widget>| {
            let w = adw::WrapBox::builder()
                .child_spacing(8)
                .line_spacing(8)
                .build();
            items.iter().for_each(|i| w.append(i));
            w
        };
        let chips = wrap(self.chips.iter().map(|c| c.clone().upcast()).collect());
        let holds = wrap(self.holds.iter().map(|c| c.clone().upcast()).collect());
        let root: gtk4::Widget = match which {
            "hud" => return self.hud.clone().upcast(),
            "live" => self.live.clone().upcast(),
            "log" => self.log.clone().upcast(),
            "servo" => {
                let s = gtk4::ScrolledWindow::builder()
                    .hscrollbar_policy(gtk4::PolicyType::Never)
                    .child(&self.servo);
                s.build().upcast()
            }
            "cube" => self.cube.clone().upcast(),
            "compass" => self.compass.clone().upcast(),
            "chips" => chips.upcast(),
            "hold" => holds.upcast(),
            _ => {
                let plots = vbox();
                plots.append(&self.live);
                plots.append(&self.log);
                plots.set_hexpand(true);
                let top = hbox();
                self.hud.set_size_request(width / 3, -1);
                top.append(&self.hud);
                top.append(&plots);
                top.set_vexpand(true);
                let bottom = hbox();
                let left = vbox();
                holds.set_size_request(200, -1);
                left.append(&holds);
                bottom.append(&left);
                self.servo.set_hexpand(true);
                bottom.append(&self.servo);
                self.cube.set_size_request(200, -1);
                bottom.append(&self.cube);
                self.compass.set_size_request(320, -1);
                bottom.append(&self.compass);
                bottom.set_size_request(-1, 200);
                bottom.set_vexpand(false);
                let all = vbox();
                all.append(&chips);
                all.append(&top);
                all.append(&bottom);
                all.upcast()
            }
        };
        let pad = hbox();
        for set in [
            gtk4::Widget::set_margin_top,
            gtk4::Widget::set_margin_bottom,
            gtk4::Widget::set_margin_start,
            gtk4::Widget::set_margin_end,
        ] {
            set(&root, 8);
        }
        root.set_hexpand(true);
        pad.append(&root);
        pad.upcast()
    }
}

fn render(widget: &gtk4::Widget, renderer: &gsk::Renderer) -> Option<gdk::Texture> {
    let (w, h) = (widget.width(), widget.height());
    let snapshot = gtk4::Snapshot::new();
    let bg = Palette::current().bg;
    snapshot.append_color(
        &bg,
        &gtk4::graphene::Rect::new(0.0, 0.0, w as f32, h as f32),
    );
    widget.parent()?.snapshot_child(widget, &snapshot);
    let node = snapshot.to_node()?;
    Some(renderer.render_texture(&node, None))
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

/// Times one redraw of `widget`: building its render nodes, then rasterising and reading back the pixels.
fn bench(
    name: &str,
    widget: &gtk4::Widget,
    renderer: &gsk::Renderer,
    frames: u32,
    mut change: impl FnMut(u32),
) {
    let (mut build, mut raster) = (Vec::new(), Vec::new());
    let (w, h) = (widget.width(), widget.height());
    let Some(parent) = widget.parent() else {
        return;
    };
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    let view = widget.compute_bounds(&parent).expect("bounds");
    let view = gtk4::graphene::Rect::new(view.x(), view.y(), w as f32, h as f32);
    for i in 0..frames {
        change(i);
        // A growing legend value may ask for a new layout; let it settle, then mark the widget for drawing again.
        while !widget.is_visible() || glib::MainContext::default().pending() {
            glib::MainContext::default().iteration(false);
        }
        change(i + 1_000_000);
        let snapshot = gtk4::Snapshot::new();
        let t0 = Instant::now();
        parent.snapshot_child(widget, &snapshot);
        let Some(node) = snapshot.to_node() else {
            continue;
        };
        let t1 = Instant::now();
        let texture = renderer.render_texture(&node, Some(&view));
        texture.download(&mut pixels, (w * 4) as usize);
        build.push((t1 - t0).as_secs_f64() * 1e3);
        raster.push(t1.elapsed().as_secs_f64() * 1e3);
    }
    let (b, r) = (median(&mut build), median(&mut raster));
    println!(
        "{name:<18} {w}x{h}: build {b:.2} ms, raster + readback {r:.2} ms (median of {frames})"
    );
}

fn main() -> glib::ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return glib::ExitCode::FAILURE;
        }
    };
    if let Err(e) = adw::init() {
        eprintln!("{e}");
        return glib::ExitCode::FAILURE;
    }
    style::set_theme(if args.dark {
        style::Theme::Dark
    } else {
        style::Theme::Light
    });
    style::install();
    let css = style::parse_errors();
    for e in &css {
        eprintln!("CSS: {e}");
    }

    let g = Rc::new(build(&args.state));
    let quiet = args.screenshot.is_some() || args.bench.is_some();
    let window = gtk4::Window::builder()
        .title("Typhon widgets")
        .decorated(!quiet)
        .build();
    window.set_default_size(args.size.0, args.size.1);
    window.set_child(Some(&g.layout(&args.widget, args.size.0)));
    let main_loop = glib::MainLoop::new(None, false);
    let l = main_loop.clone();
    window.connect_close_request(move |_| {
        l.quit();
        glib::Propagation::Proceed
    });
    window.present();

    // Start with a full plot rather than an empty one.
    let paused = g.live.is_paused();
    g.live.set_paused(false);
    let clock = Rc::new(Cell::new(0.0));
    for _ in 0..620 {
        clock.set(clock.get() + 0.02);
        for (i, id) in g.ids.iter().enumerate() {
            g.live.push(*id, clock.get(), Some(trace(i, clock.get())));
        }
    }
    g.live.add_marker(9.0, "P 0.12 \u{2192} 0.14");
    g.live.set_paused(paused);
    let (g2, state) = (g.clone(), args.state.clone());
    let source = glib::timeout_add_local(Duration::from_millis(20), move || {
        clock.set(clock.get() + 0.02);
        g2.update(clock.get(), &state);
        glib::ControlFlow::Continue
    });

    if quiet {
        let (l, a, g) = (main_loop.clone(), args.clone(), g.clone());
        glib::timeout_add_local_once(Duration::from_millis(700), {
            let g = g.clone();
            move || {
                g.holds[0].simulate_press();
                if a.state == "warn" {
                    g.live.set_cursor_px(Some(a.size.0 as f32 * 0.25));
                }
            }
        });
        let a = args.clone();
        glib::timeout_add_local_once(Duration::from_millis(1300), move || {
            source.remove();
            let child = window.child().expect("content");
            let renderer = window.renderer().expect("renderer");
            let kind = renderer.type_().name();
            let (w, h) = (child.width(), child.height());
            if (w, h) != a.size {
                eprintln!(
                    "WARNING: content needs {w}x{h}, more than the {}x{} asked for",
                    a.size.0, a.size.1
                );
            }
            if let Some(path) = &a.screenshot {
                match render(&child, &renderer).map(|t| t.save_to_png(path)) {
                    Some(Ok(())) => println!("{path}: {w}x{h}, {kind}"),
                    other => eprintln!("screenshot failed: {other:?}"),
                }
            }
            if let Some(n) = a.bench {
                println!("renderer {kind}");
                let t = |i: u32| {
                    20.0 + (i % 1_000_000) as f64 * 0.02 + if i >= 1_000_000 { 0.01 } else { 0.0 }
                };
                let s = a.state.clone();
                bench("Hud", g.hud.upcast_ref(), &renderer, n, |i| {
                    g.hud.set_data(flight(t(i), &s))
                });
                bench(
                    "LivePlot 10 series",
                    g.live.upcast_ref(),
                    &renderer,
                    n,
                    |i| {
                        for (k, id) in g.ids.iter().enumerate() {
                            g.live.push(*id, t(i), Some(trace(k, t(i))));
                        }
                    },
                );
                bench("LogPlot pan", g.log.upcast_ref(), &renderer, n, |i| {
                    let from = (t(i) - 20.0) * 20.0;
                    g.log.set_view(from, 500.0 + from)
                });
                bench("LogPlot cursor", g.log.upcast_ref(), &renderer, n, |i| {
                    g.log.set_cursor(Some(200.0 + 10.0 * t(i)))
                });
            }
            l.quit();
        });
    }
    main_loop.run();
    if css.is_empty() {
        glib::ExitCode::SUCCESS
    } else {
        glib::ExitCode::FAILURE
    }
}
