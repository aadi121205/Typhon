//! Demonstration and benchmark of the map widget.
//!
//! mapdemo [--source osm|esri|mapbox|mapbox-streets|none|DIR] [--center LAT,LON] [--zoom Z] [--size WxH]
//!         [--screenshot FILE] [--bench] [--edit] [--offline] [--plain] [--frameless]
//!         [--tool pan|add|box] [--follow] [--trail POINTS]
//!
//! The Mapbox token is read from the environment variable MAPBOX_TOKEN.

use gtk4::{gio, glib, graphene, prelude::*};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};
use typhon_map::*;

struct Args {
    source: String,
    center: LatLon,
    zoom: f64,
    size: (i32, i32),
    screenshot: Option<String>,
    bench: bool,
    edit: bool,
    offline: bool,
    plain: bool,
    frameless: bool,
    follow: bool,
    /// Length of the history trail; the benchmark uses 40 000 points if it is not given.
    trail: Option<u32>,
    tool: Tool,
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args {
        source: "osm".into(),
        center: LatLon::new(-35.3632, 149.1652),
        zoom: 15.4,
        size: (1280, 800),
        screenshot: None,
        bench: false,
        edit: false,
        offline: false,
        plain: false,
        frameless: false,
        follow: false,
        trail: None,
        tool: Tool::Pan,
    };
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        let mut value = || it.next().ok_or(format!("{k} needs a value"));
        match k.as_str() {
            "--source" => a.source = value()?,
            "--center" => {
                let v = value()?;
                let (lat, lon) = v.split_once(',').ok_or("--center needs LAT,LON")?;
                a.center = LatLon::new(lat.parse().map_err(|_| "bad latitude")?, lon.parse().map_err(|_| "bad longitude")?);
            }
            "--zoom" => a.zoom = value()?.parse().map_err(|_| "bad zoom")?,
            "--size" => {
                let v = value()?;
                let (w, h) = v.split_once('x').ok_or("--size needs WxH")?;
                a.size = (w.parse().map_err(|_| "bad width")?, h.parse().map_err(|_| "bad height")?);
            }
            "--screenshot" => a.screenshot = Some(value()?),
            "--bench" => a.bench = true,
            "--edit" => a.edit = true,
            "--offline" => a.offline = true,
            "--plain" => a.plain = true,
            "--frameless" => a.frameless = true,
            "--trail" => a.trail = Some(value()?.parse().map_err(|_| "bad number")?),
            "--follow" => a.follow = true,
            "--tool" => {
                a.tool = match value()?.as_str() {
                    "add" => Tool::Add,
                    "box" => Tool::BoxSelect,
                    _ => Tool::Pan,
                }
            }
            _ => return Err(format!("unknown option {k}")),
        }
    }
    Ok(a)
}

fn source(name: &str) -> Result<Option<TileSource>, String> {
    let mapbox = |style| {
        let token = std::env::var("MAPBOX_TOKEN").map_err(|_| "MAPBOX_TOKEN is not set")?;
        Ok(Some(TileSource::mapbox(style, Secret::new(token))))
    };
    match name {
        "osm" => Ok(Some(TileSource::openstreetmap())),
        "esri" => Ok(Some(TileSource::esri_world_imagery())),
        "mapbox" => mapbox(MapboxStyle::Satellite),
        "mapbox-streets" => mapbox(MapboxStyle::SatelliteStreets),
        "none" => Ok(None),
        dir => Ok(Some(TileSource::local("Local tiles", dir, false))),
    }
}

fn mission(home: LatLon) -> Mission {
    let mut waypoints = Vec::new();
    let origin = home.offset(300.0, 420.0);
    for i in 0..200usize {
        let (row, col) = (i / 10, i % 10);
        let col = if row % 2 == 0 { col } else { 9 - col };
        let p = origin.offset(90.0, col as f64 * 130.0 - 100.0).offset(180.0, row as f64 * 70.0);
        waypoints.push(Waypoint::new(p, (i + 1).to_string()));
    }
    waypoints[0].kind = WaypointKind::Takeoff;
    waypoints[45].kind = WaypointKind::Loiter { radius_m: Some(60.0), clockwise: true };
    waypoints[45].pos = home.offset(75.0, 1050.0);
    waypoints[199].kind = WaypointKind::Land;
    waypoints[24].selected = true;
    waypoints[25].selected = true;
    let mut roi = Waypoint::new(home.offset(20.0, 560.0), "ROI");
    roi.kind = WaypointKind::Roi;
    waypoints.push(roi);
    Mission { waypoints, current: Some(13), link_home: true }
}

fn populate(map: &MapView, home: LatLon) {
    map.set_home(Some(home));
    map.set_mission(mission(home));
    let ring = |c: LatLon, r: f64, n: usize, turn: f64| -> Vec<LatLon> {
        (0..n).map(|i| c.offset(turn + i as f64 * 360.0 / n as f64, r)).collect()
    };
    let circle = |c, radius_m| FenceShape::Circle { center: c, radius_m };
    map.set_fences(vec![
        Fence { shape: FenceShape::Polygon(ring(home.offset(140.0, 250.0), 1500.0, 7, 10.0)), inclusion: true, selected: false },
        Fence { shape: FenceShape::Polygon(ring(home.offset(250.0, 650.0), 170.0, 5, 0.0)), inclusion: false, selected: true },
        Fence { shape: circle(home.offset(35.0, 900.0), 140.0), inclusion: false, selected: false },
    ]);
    map.set_rally_points(vec![
        RallyPoint { pos: home.offset(200.0, 500.0), selected: false },
        RallyPoint { pos: home.offset(280.0, 380.0), selected: true },
    ]);
    map.set_guided_target(Some(home.offset(330.0, 330.0)));
    let field = home.offset(290.0, 850.0);
    let lines = (0..9)
        .map(|i| {
            let a = field.offset(0.0, 130.0 - f64::from(i) * 32.0);
            vec![a.offset(270.0, 150.0), a.offset(90.0, 150.0)]
        })
        .collect();
    map.set_survey(Some(Survey { polygon: ring(field, 230.0, 4, 45.0), lines }));
    map.set_traffic(vec![
        Traffic {
            id: 0x7c1234,
            pos: home.offset(15.0, 900.0),
            heading_deg: Some(215.0),
            label: "QFA123  +850 m".into(),
            threat: TrafficThreat::None,
        },
        Traffic {
            id: 0x7c9999,
            pos: home.offset(265.0, 1000.0),
            heading_deg: Some(80.0),
            label: "VH-ABC  +60 m".into(),
            threat: TrafficThreat::Danger,
        },
    ]);
    map.set_measure(vec![home.offset(210.0, 700.0), home.offset(222.0, 1000.0), home.offset(238.0, 900.0)]);
    let color = Color::hex(0xf2b33d);
    let tower = UserPoint { id: 1, pos: home.offset(325.0, 640.0), label: "Tower".into(), color, selected: false };
    map.set_user_points(vec![tower]);
}

fn vehicles(home: LatLon, t: f64) -> Vec<Vehicle> {
    let mut copter = Vehicle::new(1, home.offset((t * 6.0) % 360.0, 210.0), VehicleKind::Copter);
    let h = (t * 6.0 + 90.0).to_radians();
    copter.heading_deg = Some(h.to_degrees() % 360.0);
    copter.velocity_ne = Some((22.0 * h.cos(), 22.0 * h.sin()));
    copter.label = "Copter 1".into();
    copter.selected = true;
    let mut plane = Vehicle::new(2, home.offset(60.0, 700.0).offset((t * 9.0) % 360.0, 160.0), VehicleKind::Plane);
    plane.heading_deg = Some((t * 9.0 + 90.0) % 360.0);
    plane.label = "Plane 2".into();
    plane.color = Color::hex(0xff9d5c);
    let mut rover = Vehicle::new(3, home.offset(180.0, 230.0), VehicleKind::Rover);
    rover.heading_deg = Some(70.0);
    rover.label = "Rover 3".into();
    rover.color = Color::hex(0x4cc38a);
    let mut sub = Vehicle::new(4, home.offset(262.0, 330.0), VehicleKind::Sub);
    sub.heading_deg = Some(330.0);
    sub.label = "Sub 4 (no link)".into();
    sub.stale = true;
    vec![copter, plane, rover, sub]
}

fn save_screenshot(map: &MapView, path: &str) -> Result<(), String> {
    let (w, h) = (map.width(), map.height());
    let paintable = gtk4::WidgetPaintable::new(Some(map));
    let snap = gtk4::Snapshot::new();
    // Device pixels, as on the screen.
    let scale = map.scale_factor() as f32;
    snap.scale(scale, scale);
    paintable.snapshot(&snap, w.into(), h.into());
    let node = snap.to_node().ok_or("nothing was drawn")?;
    let renderer = map.native().and_then(|n| n.renderer()).ok_or("no renderer")?;
    let bounds = graphene::Rect::new(0.0, 0.0, w as f32 * scale, h as f32 * scale);
    renderer.render_texture(&node, Some(&bounds)).save_to_png(path).map_err(|e| e.to_string())
}

fn report(name: &str, mut ms: Vec<f64>) {
    if ms.is_empty() {
        println!("{name}: no frames");
        return;
    }
    ms.sort_by(f64::total_cmp);
    let q = |p: f64| ms[((ms.len() - 1) as f64 * p) as usize];
    let mean = ms.iter().sum::<f64>() / ms.len() as f64;
    println!(
        "{name}: {} frames, mean {mean:.2} ms, median {:.2}, p95 {:.2}, p99 {:.2}, max {:.2}",
        ms.len(),
        q(0.5),
        q(0.95),
        q(0.99),
        q(1.0)
    );
}

/// Time of the paint phase (snapshot and submission by the renderer) and between frames.
fn bench(map: &MapView, home: LatLon, zoom: f64, app: &gtk4::Application) {
    let Some(clock) = map.frame_clock() else { return };
    let start = Rc::new(Cell::new(None::<Instant>));
    let last = Rc::new(Cell::new(None::<Instant>));
    let paint: Rc<RefCell<Vec<f64>>> = Rc::default();
    let gaps: Rc<RefCell<Vec<f64>>> = Rc::default();
    clock.connect_before_paint({
        let start = start.clone();
        move |_| start.set(Some(Instant::now()))
    });
    clock.connect_after_paint({
        let (paint, gaps) = (paint.clone(), gaps.clone());
        move |_| {
            let now = Instant::now();
            if let Some(s) = start.get() {
                paint.borrow_mut().push(now.duration_since(s).as_secs_f64() * 1e3);
            }
            if let Some(l) = last.replace(Some(now)) {
                gaps.borrow_mut().push(now.duration_since(l).as_secs_f64() * 1e3);
            }
        }
    });
    let phases: [(&str, f64); 4] = [("vehicle updates only", 3.0), ("pan", 4.0), ("zoom", 4.0), ("end", 0.0)];
    let phase = Cell::new(0usize);
    let since = Cell::new(Instant::now());
    let app = app.clone();
    map.add_tick_callback(move |map, _| {
        let t = since.get().elapsed().as_secs_f64();
        match phase.get() {
            1 => {
                let a = t * 1.6;
                map.set_view(home.offset(90.0, 900.0 * a.sin()).offset(0.0, 500.0 * (a * 1.7).sin()), zoom);
            }
            2 => map.set_view(home, zoom + 1.5 * (t * 1.5).sin()),
            _ => {}
        }
        if t >= phases[phase.get()].1 {
            let name = phases[phase.get()].0;
            report(&format!("{name}, paint time"), paint.take());
            report(&format!("{name}, frame interval"), gaps.take());
            phase.set(phase.get() + 1);
            since.set(Instant::now());
            if phase.get() == phases.len() - 1 {
                app.quit();
                return glib::ControlFlow::Break;
            }
        }
        glib::ControlFlow::Continue
    });
}

fn activate(app: &gtk4::Application, args: &Args) -> Result<(), String> {
    let map = MapView::new();
    map.set_offline(args.offline);
    if let Some(s) = source(&args.source)? {
        map.set_source(s);
    }
    map.set_view(args.center, args.zoom);
    if !args.plain {
        populate(&map, args.center);
        for v in vehicles(args.center, 20.0) {
            map.update_vehicle(v);
        }
    }
    if args.edit {
        map.set_editable(Editable { mission: true, fence: true, survey: true, rally: true, ..Default::default() });
    }
    map.set_tool(args.tool);
    if args.follow {
        map.set_follow(Some(1));
    }
    map.connect_event(|_, e| {
        if !matches!(e, MapEvent::ViewChanged | MapEvent::PointerMoved(_)) {
            println!("{e:?}");
        }
    });
    let win = gtk4::ApplicationWindow::builder()
        .application(app)
        .title("Map demo")
        .default_width(args.size.0)
        .default_height(args.size.1)
        .decorated(!args.frameless && args.screenshot.is_none() && !args.bench)
        .child(&map)
        .build();
    win.present();
    let home = args.center;
    if !args.plain {
        match args.trail.or(args.bench.then_some(40_000)) {
            // A long wavy spiral.
            Some(n) => {
                let points: Vec<LatLon> = (0..n)
                    .map(|i| f64::from(i) * 0.01)
                    .map(|a| home.offset((a.to_degrees() * 0.9) % 360.0, 120.0 + a * 1.2 + 25.0 * (a * 7.0).sin()))
                    .collect();
                map.set_trail(1, &points);
            }
            None => {
                let points: Vec<LatLon> = (0..200).map(|i| vehicles(home, f64::from(i) * 0.1)[0].pos).collect();
                map.set_trail(1, &points);
            }
        }
        if args.screenshot.is_none() {
            let start = Instant::now();
            let map = map.clone();
            glib::timeout_add_local(Duration::from_millis(33), move || {
                let list = vehicles(home, 20.0 + start.elapsed().as_secs_f64());
                for v in &list[..2] {
                    map.push_trail(v.id, v.pos);
                }
                map.set_vehicles(list);
                glib::ControlFlow::Continue
            });
        }
    }
    let renderer = win.renderer().map(|r| r.type_().name()).unwrap_or("none");
    println!("renderer {renderer}, scale {}", map.scale_factor());

    let start = Instant::now();
    let (app, zoom) = (app.clone(), args.zoom);
    let (shot, run_bench) = (args.screenshot.clone(), args.bench);
    if shot.is_some() || run_bench {
        glib::timeout_add_local(Duration::from_millis(100), move || {
            let loaded = map.tile_status().pending == 0 || start.elapsed() > Duration::from_secs(20);
            if !loaded || start.elapsed() < Duration::from_millis(700) || map.width() == 0 {
                return glib::ControlFlow::Continue;
            }
            println!(
                "tiles ready after {:.1} s, {} MiB, size {}x{}",
                start.elapsed().as_secs_f64(),
                map.memory_used() >> 20,
                map.width(),
                map.height()
            );
            if let Some(path) = &shot {
                if let Err(e) = save_screenshot(&map, path) {
                    eprintln!("screenshot failed: {e}");
                }
            }
            if run_bench {
                bench(&map, home, zoom, &app);
            } else {
                app.quit();
            }
            glib::ControlFlow::Break
        });
    }
    Ok(())
}

fn main() -> glib::ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return glib::ExitCode::FAILURE;
        }
    };
    let app = gtk4::Application::new(None::<&str>, gio::ApplicationFlags::NON_UNIQUE);
    app.connect_activate(move |app| {
        if let Err(e) = activate(app, &args) {
            eprintln!("{e}");
            app.quit();
        }
    });
    app.run_with_args(&[""; 0])
}
