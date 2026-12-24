//! Drives the real page: `PLAN_SCRIPT=look|mouse|sitl|stress PLAN_OUT=dir drive_plan [typhon-gui options]`.
//! `PLAN_XT` is a program that sends real pointer and key events to the display (needed by `mouse`).
use gtk4 as gtk;
use gtk::prelude::*;
use gtk::glib;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use typhon_page_plan::model::{new_item, Doc};
use typhon_page_plan::pattern::Pattern;
use typhon_page_plan::plan::{to_map, Mode, PlanPage, Tab};
use typhon_plan::commands::*;
use typhon_plan::fence::FenceZone;
use typhon_plan::{LatLon, MissionItem, PlanKind};
use typhon_ui::{Ctx, Page};

const HOME: LatLon = LatLon::new(-35.363262, 149.165237);

struct Run {
    p: Rc<PlanPage>,
    out: PathBuf,
}

async fn wait(ms: u64) {
    glib::timeout_future(Duration::from_millis(ms)).await;
}

impl Run {
    async fn until(&self, what: &str, secs: u64, f: impl Fn(&PlanPage) -> bool) {
        let t = Instant::now();
        while !f(&self.p) {
            if t.elapsed().as_secs() >= secs {
                self.shot("failed");
                eprintln!("FAIL: no {what} after {secs} s");
                std::process::exit(1);
            }
            wait(50).await;
        }
        println!("ok   {what} ({:.1} s)", t.elapsed().as_secs_f64());
    }
    fn check(&self, what: &str, ok: bool) {
        if !ok {
            self.shot("failed");
            eprintln!("FAIL: {what}");
            std::process::exit(1);
        }
        println!("ok   {what}");
    }
    fn shot(&self, name: &str) {
        let w = &self.p.ctx.window;
        let s = gtk::Snapshot::new();
        gtk::WidgetPaintable::new(Some(w)).snapshot(&s, w.width().into(), w.height().into());
        if let (Some(n), Some(r)) = (s.to_node(), w.renderer()) {
            let _ = r.render_texture(n, None).save_to_png(self.out.join(format!("{name}.png")));
        }
    }
    /// The whole display, popovers included.
    fn screen(&self, name: &str) {
        let _ = std::process::Command::new("import").args(["-window", "root"]).arg(self.out.join(format!("{name}.png"))).status();
    }
    async fn xt(&self, args: &[String]) {
        let a = args.to_vec();
        let prog = std::env::var("PLAN_XT").expect("PLAN_XT");
        gtk::gio::spawn_blocking(move || std::process::Command::new("python3").arg(prog).args(a).status()).await.unwrap().unwrap();
        wait(150).await;
    }
    /// Screen position of a point in a widget.
    fn at(&self, w: &impl IsA<gtk::Widget>, x: f64, y: f64) -> (f64, f64) {
        let win = &self.p.ctx.window;
        let q = w.compute_point(win, &gtk::graphene::Point::new(x as f32, y as f32)).unwrap();
        let (dx, dy) = win.surface_transform();
        (f64::from(q.x()) + dx, f64::from(q.y()) + dy)
    }
    fn on_map(&self, l: LatLon) -> (f64, f64) {
        let p = self.p.map.viewport().project(to_map(l));
        self.at(&self.p.map, p.x, p.y)
    }
    fn doc<R>(&self, f: impl FnOnce(&Doc) -> R) -> R {
        f(&self.p.doc.borrow())
    }
    fn commands(&self) -> Vec<u16> {
        self.doc(|d| d.mission().iter().skip(1).map(|m| m.command).collect())
    }
    async fn click(&self, w: &impl IsA<gtk::Widget>) {
        let (x, y) = self.at(w, f64::from(w.width()) / 2.0, f64::from(w.height()) / 2.0);
        self.xt(&["click".into(), x.to_string(), y.to_string()]).await;
    }
    fn alert(&self) -> Option<libadwaita::AlertDialog> {
        use libadwaita::prelude::*;
        self.p.ctx.window.visible_dialog().and_downcast()
    }
    fn answer(&self, r: &str) {
        use libadwaita::prelude::*;
        if let Some(d) = self.alert() {
            println!("     dialog: {} / {} -> {r}", d.heading().unwrap_or_default(), d.body().replace('\n', " | "));
            d.emit_by_name::<()>("response", &[&r]);
            d.force_close();
        }
    }
}

fn hill_mission(p: &Rc<PlanPage>) {
    p.set_home(HOME, Some(584.0));
    p.set_tab(Tab::Mission);
    for (b, d) in [(0.0, 150.0), (45.0, 320.0), (90.0, 260.0)] {
        p.insert(NAV_WAYPOINT, Some(HOME.destination(b, d)), None);
    }
    p.insert(DO_CHANGE_SPEED, None, None);
    p.insert(NAV_LOITER_TURNS, Some(HOME.destination(130.0, 200.0)), None);
    p.insert_jump(7, 2);
    p.insert(NAV_RETURN_TO_LAUNCH, None, None);
}

async fn look(r: &Run) {
    let p = &r.p;
    wait(800).await;
    r.shot("0-empty");
    hill_mission(p);
    p.change(|d| d.edit("x", None, |c, s| {
        let m = Arc::make_mut(&mut c.mission);
        m[5].params[1] = 6.0;
        m[6].params[2] = 40.0;
        m[4].z = 5.0;
        s.mission = [6].into();
    }));
    p.fit();
    p.w.profile_toggle.set_active(true);
    r.until("terrain profile", 40, |p| p.report.borrow().missing.is_empty() && p.report.borrow().profile.len() > 5).await;
    wait(1500).await;
    r.shot("1-mission");
    p.change(|d| d.selection.mission.clear());
    wait(300).await;
    r.shot("2-bulk");
    p.set_tab(Tab::Fence);
    let ring = [30.0, 100.0, 170.0, 250.0, 320.0].map(|b| HOME.destination(b, 500.0));
    p.set_mode(Mode::Area(true));
    ring.iter().for_each(|c| p.map_event(&typhon_map::MapEvent::AddRequested { pos: to_map(*c), modifiers: Default::default() }));
    wait(100).await;
    r.shot("3-drawing");
    p.finish_zone();
    p.set_mode(Mode::Circle(false));
    p.map_event(&typhon_map::MapEvent::AddRequested { pos: to_map(HOME.destination(200.0, 300.0)), modifiers: Default::default() });
    p.set_return_point(HOME.destination(270.0, 60.0));
    p.change(|d| d.selection.fence = Some(1));
    p.fit();
    wait(1200).await;
    r.shot("4-fence");
    p.set_tab(Tab::Rally);
    p.add_rally(HOME.destination(220.0, 150.0));
    p.add_rally(HOME.destination(10.0, 400.0));
    wait(300).await;
    r.shot("5-rally");
    p.set_tab(Tab::Survey);
    wait(200).await;
    r.shot("6-survey-empty");
    let area = [20.0, 80.0, 140.0, 200.0].map(|b| HOME.destination(b, 300.0));
    p.change(|d| d.edit("x", None, |c, _| c.shape = Arc::new(area.to_vec())));
    wait(600).await;
    r.shot("7-survey");
    for (i, k) in [Pattern::Corridor, Pattern::Orbit, Pattern::Tower, Pattern::Building].into_iter().enumerate() {
        p.change(|d| d.edit("x", None, |c, _| c.survey.pattern = k));
        wait(400).await;
        r.shot(&format!("8-pattern-{i}"));
    }
}

/// Real pointer and keyboard events.
async fn mouse(r: &Run) {
    let p = &r.p;
    p.map.set_view(to_map(HOME), 16.5);
    wait(800).await;
    r.xt(&["focus".into()]).await;
    let click = |l: LatLon| { let (x, y) = r.on_map(l); vec!["click".to_string(), x.to_string(), y.to_string()] };
    let pts = [0.0, 90.0, 180.0].map(|b| HOME.destination(b, 180.0));
    for q in pts {
        r.xt(&click(q)).await;
        wait(450).await;
    }
    r.check("three clicks add a takeoff and three waypoints", r.commands() == [NAV_TAKEOFF, NAV_WAYPOINT, NAV_WAYPOINT, NAV_WAYPOINT]);
    r.check("the waypoint is where the click was", r.doc(|d| d.mission()[2].position().distance_to(pts[0])) < 3.0);
    r.check("the first place became home", r.doc(|d| d.content().home().unwrap().distance_to(pts[0])) < 3.0);
    let mid = typhon_plan::geo::interpolate(pts[1], pts[2], 0.5);
    r.xt(&click(mid)).await;
    r.check("a click on a leg inserts there", r.doc(|d| d.mission().len() == 6 && d.mission()[4].position().distance_to(mid) < 3.0));
    // Drag item 3.
    let to = HOME.destination(70.0, 300.0);
    let (a, b) = (r.on_map(r.doc(|d| d.mission()[3].position())), r.on_map(to));
    r.xt(&["drag".into(), a.0.to_string(), a.1.to_string(), b.0.to_string(), b.1.to_string()]).await;
    r.check("dragging moves a waypoint", r.doc(|d| d.mission()[3].position().distance_to(to)) < 4.0);
    r.xt(&["down".into(), "Control_L".into(), "key".into(), "z".into(), "up".into(), "Control_L".into()]).await;
    r.check("Ctrl+Z undoes the drag", r.doc(|d| d.mission()[3].position().distance_to(pts[1])) < 3.0);
    r.xt(&["down".into(), "Control_L".into(), "down".into(), "Shift_L".into(), "key".into(), "z".into(), "up".into(), "Shift_L".into(), "up".into(), "Control_L".into()]).await;
    r.check("Ctrl+Shift+Z redoes it", r.doc(|d| d.mission()[3].position().distance_to(to)) < 4.0);
    // Box selection with Shift.
    let (x0, y0) = r.at(&p.map, 200.0, 5.0);
    let (x1, y1) = r.at(&p.map, f64::from(p.map.width()) - 60.0, f64::from(p.map.height()) - 60.0);
    r.xt(&["down".into(), "Shift_L".into(), "drag".into(), x0.to_string(), y0.to_string(), x1.to_string(), y1.to_string(), "up".into(), "Shift_L".into()]).await;
    let n = r.doc(|d| d.selection.mission.len());
    r.check(&format!("Shift and drag selects several ({n})"), n >= 3);
    r.screen("m1-box");
    // Type an altitude into the editor, then click the map without pressing Enter.
    let (x, y) = r.on_map(r.doc(|d| d.mission()[4].position()));
    r.xt(&["click".into(), x.to_string(), y.to_string()]).await;
    r.check("click selects", r.doc(|d| d.selection.mission.iter().copied().collect::<Vec<_>>()) == [4]);
    let e = p.editor.entries().into_iter().find(|e| e.0 == "Altitude").unwrap().1;
    r.click(&e).await;
    r.xt(&["down".into(), "Control_L".into(), "key".into(), "a".into(), "up".into(), "Control_L".into(), "key".into(), "7".into(), "key".into(), "7".into()]).await;
    let (x, y) = r.on_map(r.doc(|d| d.mission()[2].position()));
    r.xt(&["click".into(), x.to_string(), y.to_string()]).await;
    r.check("a typed altitude is kept when another item is selected", r.doc(|d| d.mission()[4].z == 77.0 && d.mission()[2].z == 50.0 && d.selection.mission.contains(&2)));
    r.check("the table shows it", p.table.row(4).unwrap().altitude == "77 m");
    // Context menu.
    let empty = HOME.destination(300.0, 200.0);
    let (x, y) = r.on_map(empty);
    r.xt(&["rclick".into(), x.to_string(), y.to_string()]).await;
    wait(300).await;
    r.screen("m2-menu");
    r.check("right click opens a menu", p.menu.borrow().as_ref().is_some_and(|m| m.is_visible()));
    r.xt(&["key".into(), "Escape".into()]).await;
    p.root.activate_action("plan.insert", Some(&NAV_LOITER_TIME.to_variant())).unwrap();
    r.check("the menu inserts at the pointer", r.doc(|d| d.mission().iter().any(|m| m.command == NAV_LOITER_TIME && m.position().distance_to(empty) < 3.0)));
    // Row click, then Delete.
    let before = r.doc(|d| d.mission().len());
    let (x, y) = r.at(&p.table.view, 150.0, 26.0 + 30.0 * 1.5 + 4.0);
    r.xt(&["click".into(), x.to_string(), y.to_string()]).await;
    let picked = r.doc(|d| d.selection.mission.clone());
    r.check(&format!("a click on a row selects it ({picked:?})"), picked.len() == 1);
    r.xt(&["key".into(), "Delete".into()]).await;
    r.check("Delete removes it", r.doc(|d| d.mission().len()) == before - 1);
    // Drag the row under the pointer two rows down.
    let order = |r: &Run| r.doc(|d| d.mission().iter().map(|m| (m.command, m.x)).collect::<Vec<_>>());
    let was = order(r);
    let from = r.at(&p.table.view, 150.0, 26.0 + 32.0 * 1.5);
    r.xt(&["drag".into(), from.0.to_string(), from.1.to_string(), from.0.to_string(), (from.1 + 66.0).to_string()]).await;
    wait(1500).await;
    let now = order(r);
    let mut sorted = (was.clone(), now.clone());
    sorted.0.sort_unstable();
    sorted.1.sort_unstable();
    println!("     {:?} -> {:?}", was, now);
    r.check("dragging a row reorders", now != was && sorted.0 == sorted.1 && now[0] == was[0]);
    r.screen("m3-table");
    // Fence by clicks, closed on the first corner.
    p.set_tab(Tab::Fence);
    p.set_mode(Mode::Area(true));
    let ring = [45.0, 135.0, 225.0, 315.0].map(|b| HOME.destination(b, 260.0));
    // The first press after a drag and drop is swallowed on a bare X server: spend one where it does nothing.
    let (x, y) = r.at(&p.w.hint, 2.0, 2.0);
    r.xt(&["click".into(), x.to_string(), y.to_string()]).await;
    wait(500).await;
    for q in ring.iter().chain(ring.first()) {
        r.xt(&click(*q)).await;
        wait(450).await;
    }
    r.check("clicks draw a fence, the first corner closes it", r.doc(|d| matches!(&d.content().fence[..], [FenceZone::Polygon { inclusion: true, vertices }] if vertices.len() == 4)) && p.drawing.get().is_none());
    p.set_mode(Mode::Select);
    let half = typhon_plan::geo::interpolate(ring[0], ring[1], 0.5);
    let (a, b) = (r.on_map(half), r.on_map(HOME.destination(90.0, 300.0)));
    r.xt(&["drag".into(), a.0.to_string(), a.1.to_string(), b.0.to_string(), b.1.to_string()]).await;
    r.check("a dragged edge becomes a corner", r.doc(|d| matches!(&d.content().fence[0], FenceZone::Polygon { vertices, .. } if vertices.len() == 5)));
    r.xt(&["focus".into()]).await;
    p.set_mode(Mode::Circle(false));
    r.xt(&click(HOME)).await;
    let edge = r.on_map(HOME.destination(90.0, 100.0));
    let wide = r.on_map(HOME.destination(90.0, 60.0));
    r.xt(&["drag".into(), edge.0.to_string(), edge.1.to_string(), wide.0.to_string(), wide.1.to_string()]).await;
    r.check("the circle can be resized", r.doc(|d| matches!(d.content().fence[1], FenceZone::Circle { inclusion: false, radius_m, .. } if (55.0..65.0).contains(&radius_m))));
    r.screen("m4-fence");
    // Undo everything, and back.
    let end = r.doc(|d| (d.mission().len(), d.content().fence.len()));
    let mut steps = 0;
    while r.doc(|d| d.undo_label().is_some()) { p.undo(); steps += 1; }
    r.check(&format!("{steps} undo steps lead to an empty plan"), r.doc(|d| d.content().is_empty()));
    for _ in 0..steps { p.redo(); }
    r.check("redo brings everything back", r.doc(|d| (d.mission().len(), d.content().fence.len())) == end);
}

async fn sitl(r: &Run) {
    let p = &r.p;
    let add = |l: LatLon| p.map_event(&typhon_map::MapEvent::AddRequested { pos: to_map(l), modifiers: Default::default() });
    r.until("vehicle with home", 60, |p| p.ctx.state().is_some_and(|s| s.home.is_some() && s.prearm_ok == Some(true))).await;
    r.until("home taken from the vehicle", 5, |p| p.doc.borrow().content().home().is_some()).await;
    r.check("taking the vehicle's home is no edit", r.doc(|d| !d.unsaved() && d.undo_label().is_none()));
    p.default_altitude.widget().set_text("30");
    for (b, d) in [(0.0, 60.0), (90.0, 80.0), (180.0, 60.0)] {
        add(HOME.destination(b, d));
    }
    r.check("the new default altitude applies to the first click", r.doc(|d| d.mission().iter().skip(1).all(|m| m.z == 30.0)));
    p.insert_jump(5, 2);
    p.insert(NAV_RETURN_TO_LAUNCH, None, None);
    r.check("mission drawn", r.commands() == [NAV_TAKEOFF, NAV_WAYPOINT, NAV_WAYPOINT, NAV_WAYPOINT, DO_JUMP, NAV_RETURN_TO_LAUNCH]);
    p.fit();
    r.until("checks without errors", 40, |p| p.report.borrow().revision == p.doc.borrow().revision() && p.report.borrow().errors(PlanKind::Mission).next().is_none()).await;
    wait(500).await;
    r.shot("s1-before-write");
    p.w.write.emit_clicked();
    r.until("mission written and read back identical", 30, |p| p.doc.borrow().matches_vehicle(PlanKind::Mission) == Some(true) && !p.transferring()).await;
    r.check("write leaves it unsaved", r.doc(Doc::unsaved));

    // Fence and rally round trip through the page.
    p.set_tab(Tab::Fence);
    r.until("fence settings read", 30, |p| !p.fence_panel.params.values().is_empty()).await;
    println!("     {:?}", p.fence_panel.params.values());
    p.set_mode(Mode::Area(true));
    [45.0, 135.0, 225.0, 315.0].iter().for_each(|b| add(HOME.destination(*b, 400.0)));
    p.set_mode(Mode::Circle(false));
    add(HOME.destination(200.0, 250.0));
    p.w.write.emit_clicked();
    r.until("fence written and identical", 30, |p| p.doc.borrow().matches_vehicle(PlanKind::Fence) == Some(true) && !p.transferring()).await;
    p.set_tab(Tab::Rally);
    p.set_mode(Mode::Add);
    add(HOME.destination(300.0, 100.0));
    add(HOME.destination(20.0, 150.0));
    p.w.write.emit_clicked();
    r.until("rally points written and identical", 30, |p| p.doc.borrow().matches_vehicle(PlanKind::Rally) == Some(true) && !p.transferring()).await;
    let sent = r.doc(|d| d.content().clone());
    p.new_plan();
    r.answer("go");
    wait(300).await;
    r.check("new plan is empty", r.doc(|d| d.content().is_empty()));
    p.root.activate_action("plan.read-all", None).unwrap();
    r.until("everything read back", 30, |p| !p.transferring() && p.doc.borrow().mission().len() == 7).await;
    let same = r.doc(|d| {
        let c = d.content();
        c.fence.len() == sent.fence.len() && c.rally.len() == 2
            && typhon_page_plan::model::compare(PlanKind::Mission, &sent.mission, &c.mission, Vehicle::Copter).is_empty()
            && typhon_page_plan::model::compare(PlanKind::Rally, &sent.rally, &c.rally, Vehicle::Copter).is_empty()
            && typhon_page_plan::model::compare(PlanKind::Fence, &sent.items(PlanKind::Fence), &c.items(PlanKind::Fence), Vehicle::Copter).is_empty()
    });
    r.check("mission, fence and rally points survive the round trip", same);

    // Fence settings.
    p.set_tab(Tab::Fence);
    let alt = p.fence_panel.params.values().iter().find(|v| v.0 == "FENCE_ALT_MAX").map(|v| v.1).unwrap();
    p.fence_panel.params.choose("FENCE_ALT_MAX", alt + 20.0);
    p.fence_panel.params.choose("FENCE_ENABLE", 1.0);
    wait(200).await;
    r.shot("s2-fence");
    p.fence_panel.params.press_write();
    let v = p.ctx.vehicle().unwrap();
    r.until("fence settings on the vehicle", 15, |_| v.param("FENCE_ALT_MAX").is_some_and(|x| x.value == alt + 20.0) && v.param("FENCE_ENABLE").is_some_and(|x| x.value == 1.0)).await;

    // A waypoint outside the fence blocks writing until overridden.
    p.set_tab(Tab::Mission);
    p.change(|d| d.edit("x", None, |c, _| Arc::make_mut(&mut c.mission)[3].set_position(HOME.destination(90.0, 900.0))));
    p.w.write.emit_clicked();
    r.until("errors hold the write", 10, |_| r.alert().is_some()).await;
    r.shot("s3-errors");
    r.answer("cancel");
    wait(600).await;
    r.check("nothing was written", !p.transferring() && r.doc(|d| d.matches_vehicle(PlanKind::Mission)) == Some(false));
    p.undo();
    r.check("undo makes it match the vehicle again", r.doc(|d| d.matches_vehicle(PlanKind::Mission)) == Some(true));

    // Fly it.
    r.until("position estimate", 90, |p| p.ctx.state().is_some_and(|s| s.prearm_ok == Some(true) && s.ekf.as_ref().is_some_and(|e| e.has_position()))).await;
    p.ctx.command("", |v| { v.set_mode("GUIDED")?; v.arm(false)?; v.set_mode("AUTO")?; v.mission_start() });
    r.until("AUTO, armed", 20, |p| p.ctx.state().is_some_and(|s| s.armed && s.mode == "AUTO")).await;
    let t = Instant::now();
    let mut seen: Vec<u16> = vec![];
    let mut top: f32 = 0.0;
    let mut asked = false;
    loop {
        let s = p.ctx.state().unwrap();
        if let Some(c) = s.wp_current.filter(|c| seen.last() != Some(c)) {
            seen.push(c);
        }
        top = top.max(s.alt_rel.unwrap_or(0.0));
        if seen.contains(&3) && !asked {
            asked = true;
            r.shot("s4-flying");
            p.w.write.emit_clicked();
            r.until("writing while armed asks first", 10, |_| r.alert().is_some()).await;
            r.answer("cancel");
        }
        if !s.armed {
            break;
        }
        if t.elapsed().as_secs() > 150 {
            r.check(&format!("landed; saw {seen:?}"), false);
        }
        wait(50).await;
    }
    println!("     items {seen:?}, highest {top:.1} m, {:.0} s", t.elapsed().as_secs_f64());
    r.check("flew every waypoint twice because of the jump, at 30 m, and landed", seen.iter().filter(|s| **s == 3).count() == 2 && seen.contains(&6) && (28.0..33.0).contains(&top));

    // Cancel, and erase.
    p.change(|d| d.each("x", None, |m| m.z += 1.0));
    p.change(|d| d.selection.mission.clear());
    let many: Vec<MissionItem> = (0..600).map(|i| new_item(NAV_WAYPOINT, Some(HOME.destination(f64::from(i), 100.0)), p.defaults())).collect();
    p.change(|d| d.insert_mission("many", 5, many));
    p.w.write.emit_clicked();
    r.until("transfer running", 10, |p| p.transferring()).await;
    p.cancel_transfer();
    r.until("cancelled", 10, |p| !p.transferring()).await;
    r.check("after a cancelled write the vehicle's plan is unknown", r.doc(|d| d.matches_vehicle(PlanKind::Mission)).is_none());
    r.shot("s5-cancelled");
    p.w.write.emit_clicked();
    r.until("600 more items written and identical", 60, |p| p.doc.borrow().matches_vehicle(PlanKind::Mission) == Some(true) && !p.transferring()).await;
    p.w.read.emit_clicked();
    r.until("reading asks nothing when nothing is lost", 60, |p| p.transferring()).await;
    r.until("read", 60, |p| !p.transferring()).await;
    p.new_plan();
    r.answer("go");
    p.w.write.emit_clicked();
    r.until("erasing asks first", 10, |_| r.alert().is_some()).await;
    r.answer("go");
    r.until("erased", 20, |p| !p.transferring() && p.doc.borrow().matches_vehicle(PlanKind::Mission) == Some(true)).await;

    // A small survey, written and read back.
    p.set_tab(Tab::Survey);
    p.change(|d| d.edit("x", None, |c, _| c.shape = Arc::new([45.0, 135.0, 225.0, 315.0].map(|b| HOME.destination(b, 80.0)).to_vec())));
    wait(600).await;
    p.accept_survey();
    r.until("survey added to the mission", 20, |p| p.doc.borrow().mission().len() > 5).await;
    p.w.write.emit_clicked();
    r.until("survey written and identical", 30, |p| p.doc.borrow().matches_vehicle(PlanKind::Mission) == Some(true) && !p.transferring()).await;
    let sent = r.doc(|d| d.mission().to_vec());
    p.new_plan();
    r.answer("go");
    p.root.activate_action("plan.read-all", None).unwrap();
    r.until("survey read back", 30, |p| !p.transferring() && p.doc.borrow().mission().len() == sent.len()).await;
    let n = sent.len();
    r.check(&format!("{n} survey items survive the round trip"), r.doc(|d| typhon_page_plan::model::compare(PlanKind::Mission, &sent, d.mission(), Vehicle::Copter).is_empty()));
}

/// The vehicle's plan on screen, for a picture.
async fn view(r: &Run) {
    let p = &r.p;
    r.until("vehicle with home", 60, |p| p.ctx.state().is_some_and(|s| s.home.is_some())).await;
    wait(1000).await;
    p.root.activate_action("plan.read-all", None).unwrap();
    r.until("mission read", 30, |p| !p.transferring() && p.doc.borrow().mission().len() > 5).await;
    p.change(|d| d.selection.mission = [3].into());
    p.fit();
    wait(6000).await;
    println!("     matches: mission {:?} fence {:?} rally {:?}", r.doc(|d| d.matches_vehicle(PlanKind::Mission)), r.doc(|d| d.matches_vehicle(PlanKind::Fence)), r.doc(|d| d.matches_vehicle(PlanKind::Rally)));
    r.shot("view");
}

/// Whoever runs this stops the simulator at "READY".
async fn drop_link(r: &Run) {
    let p = &r.p;
    r.until("vehicle with home", 60, |p| p.ctx.state().is_some_and(|s| s.home.is_some())).await;
    wait(1000).await;
    p.map_event(&typhon_map::MapEvent::AddRequested { pos: to_map(HOME.destination(0.0, 60.0)), modifiers: Default::default() });
    println!("READY");
    r.until("link lost", 40, |p| p.ctx.state().is_some_and(|s| s.link_lost())).await;
    p.w.write.emit_clicked();
    wait(500).await;
    p.w.read.emit_clicked();
    wait(500).await;
    r.until("transfer given up", 60, |p| !p.transferring()).await;
    r.check("nothing claims to match the vehicle", r.doc(|d| d.matches_vehicle(PlanKind::Mission)) != Some(true));
    wait(500).await;
    r.shot("link-lost");
}

async fn stress(r: &Run) {
    let p = &r.p;
    p.set_home(HOME, Some(584.0));
    p.w.profile_toggle.set_active(true);
    let items: Vec<MissionItem> = (0..1000u32).map(|i| new_item(NAV_WAYPOINT, Some(HOME.destination(f64::from(i) * 7.0, 100.0 + f64::from(i))), p.defaults())).collect();
    let time = |what: &str, f: &dyn Fn()| {
        let t = Instant::now();
        f();
        println!("{what:<44} {:7.2} ms", t.elapsed().as_secs_f64() * 1e3);
    };
    time("insert 1000 items", &|| p.change(|d| d.insert_mission("many", 1, items.clone())));
    p.fit();
    r.until("checks and terrain", 60, |p| p.report.borrow().revision == p.doc.borrow().revision() && p.report.borrow().missing.is_empty()).await;
    println!("     checks on the worker took {:.0} ms, {} problems", p.report.borrow().took_ms, p.report.borrow().issues.len());
    wait(1500).await;
    r.shot("t1-thousand");
    time("select one item", &|| p.show_item(500));
    time("change one altitude", &|| p.change(|d| d.each("z", None, |m| m.z = 61.0)));
    time("move one waypoint", &|| p.map_event(&typhon_map::MapEvent::ItemsMoved { moves: vec![(typhon_map::MapItem::Waypoint(500), to_map(HOME))] }));
    time("insert in the middle", &|| p.insert(NAV_WAYPOINT, Some(HOME), Some(400)));
    time("delete it", &|| p.delete_selected());
    time("move an item up", &|| p.nudge(false));
    time("undo", &|| p.undo());
    time("select all", &|| p.select_all());
    time("set all altitudes", &|| p.each_located("z", |m| m.z = 70.0));
    time("turn all by 10 degrees", &|| p.transform("turn", |i, c| typhon_plan::edit::rotate(i, 0..usize::MAX, c, 10.0)));
    time("undo", &|| p.undo());
    p.change(|d| d.selection.mission.clear());
    wait(1000).await;
    // Frames while something changes on every frame.
    for what in ["edit", "pan"] {
        let times: Rc<RefCell<Vec<(i64, f64)>>> = Rc::default();
        let (t2, w, n) = (times.clone(), p.clone(), std::cell::Cell::new(0));
        let id = p.root.add_tick_callback(move |_, c| {
            let t = Instant::now();
            n.set(n.get() + 1);
            if what == "edit" {
                w.change(|d| d.edit("z", Some("z"), |c, _| Arc::make_mut(&mut c.mission)[5 + n.get() % 20].z = n.get() as f32));
            } else {
                let c = w.map.center().offset(f64::from(n.get() as i32 % 4) * 90.0, 8.0);
                w.map.set_view(c, w.map.zoom());
            }
            t2.borrow_mut().push((c.frame_time(), t.elapsed().as_secs_f64() * 1e3));
            glib::ControlFlow::Continue
        });
        wait(4000).await;
        id.remove();
        let t = times.borrow();
        let mut gaps: Vec<f64> = t.windows(2).map(|w| (w[1].0 - w[0].0) as f64 / 1e3).collect();
        let mut work: Vec<f64> = t.iter().map(|x| x.1).collect();
        gaps.sort_by(f64::total_cmp);
        work.sort_by(f64::total_cmp);
        let at = |v: &[f64], q: f64| v[((v.len() - 1) as f64 * q) as usize];
        println!("{what} on every frame: {} frames in 4 s, frame time median {:.1} ms, 95 % {:.1} ms; page code median {:.2} ms, 95 % {:.2} ms", t.len(), at(&gaps, 0.5), at(&gaps, 0.95), at(&work, 0.5), at(&work, 0.95));
    }
}

fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    let p = PlanPage::new(ctx);
    let root = p.root.clone();
    let r = Run { p, out: std::env::var_os("PLAN_OUT").map(PathBuf::from).unwrap_or_else(std::env::temp_dir) };
    glib::spawn_future_local(async move {
        wait(300).await;
        match std::env::var("PLAN_SCRIPT").unwrap_or_default().as_str() {
            "look" => look(&r).await,
            "mouse" => mouse(&r).await,
            "sitl" => sitl(&r).await,
            "stress" => stress(&r).await,
            "view" => view(&r).await,
            "drop" => drop_link(&r).await,
            other => eprintln!("unknown PLAN_SCRIPT {other:?}"),
        }
        println!("DONE");
        std::process::exit(0);
    });
    root.upcast()
}

const PAGES: &[Page] = &[Page { id: "plan", name: "Plan", icon: "document-edit-symbolic", build }];
fn main() -> glib::ExitCode {
    // Autosaves of a test run must not be offered to the user's own Typhon.
    let out = std::env::var_os("PLAN_OUT").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    std::env::set_var("XDG_DATA_HOME", out.join("data"));
    typhon_ui::shell::run(PAGES)
}
