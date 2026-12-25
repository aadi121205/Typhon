//! The map: vehicles, their plans, the target, traffic, the context menu and the tool buttons.
use crate::procedures as pr;
use gtk::{glib, prelude::*};
use gtk4 as gtk;
fn down(p: &gtk::glib::WeakRef<gtk::Popover>) { if let Some(p) = p.upgrade() { p.popdown(); } }
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};
use typhon_core::{MissionItem, PlanKind, VehicleClass, VehicleId, VehicleState};
use typhon_map::{self as tm, LatLon, MapEvent, MapItem, MapView, TileSource, Tool};
use typhon_plan::commands as cmd;
use typhon_ui::{ui, Ctx};
use typhon_widgets::HoldButton;

const VIEW: &str = "fly.view";
/// Other vehicles than the selected one are refreshed this often.
const OTHERS: Duration = Duration::from_millis(200);

#[derive(Clone, Default, PartialEq)]
pub struct Plan { pub mission: Vec<MissionItem>, pub fence: Vec<MissionItem>, pub rally: Vec<MissionItem> }
impl Plan {
    pub fn has_landing(&self) -> bool { self.mission.iter().any(|i| i.command == cmd::DO_LAND_START) }
    /// Waypoints without home.
    pub fn count(&self) -> usize { self.mission.len().saturating_sub(1) }
}
enum Load { Busy { again: bool }, Done(Rc<Plan>) }

pub struct MapPane {
    pub map: MapView, pub tools: gtk::Box, ctx: Rc<Ctx>,
    plans: RefCell<HashMap<VehicleId, Load>>, last: RefCell<HashMap<VehicleId, (Instant, LatLon)>>,
    /// What the plan overlays show: vehicle and the exact plan.
    shown: RefCell<Option<(VehicleId, Rc<Plan>)>>, sequence: RefCell<Vec<u16>>,
    measure: RefCell<Vec<LatLon>>, placed: Cell<bool>, others: Cell<Option<Instant>>, traffic: Cell<Option<Instant>>, selected: Cell<Option<VehicleId>>,
    follow: gtk::ToggleButton, measuring: gtk::ToggleButton, menu: RefCell<Option<gtk::Popover>>, /// Height last asked for in GUIDED, offered again for the next place.
    pub alt: Cell<f64>, pub cursor: gtk::Label,
}

pub fn map_id(v: VehicleId) -> u32 { (v.sys as u32) << 8 | v.comp as u32 }
fn vehicle_id(m: u32) -> VehicleId { VehicleId { sys: (m >> 8) as u8, comp: m as u8 } }
fn ll(p: typhon_plan::LatLon) -> LatLon { LatLon::new(p.lat, p.lon) }

/// Waypoints for the map, and the mission number of each.
pub fn overlay(items: &[MissionItem]) -> (Vec<tm::Waypoint>, Vec<u16>) {
    items.iter().skip(1).filter_map(|i| {
        let mut w = tm::Waypoint::new(ll(i.location()?), i.seq.to_string());
        let r = |p: usize| { let r = i.params[p] as f64; tm::WaypointKind::Loiter { radius_m: (r != 0.0).then_some(r.abs()), clockwise: r >= 0.0 } };
        w.kind = match i.command {
            cmd::NAV_TAKEOFF | cmd::NAV_VTOL_TAKEOFF => tm::WaypointKind::Takeoff,
            cmd::NAV_LAND | cmd::NAV_VTOL_LAND => tm::WaypointKind::Land,
            cmd::NAV_LOITER_UNLIM | cmd::NAV_LOITER_TURNS | cmd::NAV_LOITER_TIME => r(2),
            cmd::NAV_LOITER_TO_ALT => r(1),
            cmd::DO_SET_ROI_LOCATION => tm::WaypointKind::Roi,
            c if !cmd::is_nav(c) => return None,
            _ => tm::WaypointKind::Nav,
        };
        Some((w, i.seq))
    }).unzip()
}
pub fn fences(items: &[MissionItem]) -> Vec<tm::Fence> {
    use typhon_plan::fence::{from_items, FenceZone as Z};
    from_items(items).unwrap_or_default().into_iter().filter_map(|z| Some(match z {
        Z::Polygon { inclusion, vertices } => tm::Fence { shape: tm::FenceShape::Polygon(vertices.into_iter().map(ll).collect()), inclusion, selected: false },
        Z::Circle { inclusion, center, radius_m } => tm::Fence { shape: tm::FenceShape::Circle { center: ll(center), radius_m }, inclusion, selected: false },
        Z::ReturnPoint(_) => return None,
    })).collect()
}
fn threat(s: &VehicleState, t: &typhon_core::state::Traffic) -> tm::TrafficThreat {
    let (Some(la), Some(lo)) = (s.lat, s.lon) else { return tm::TrafficThreat::None };
    let d = LatLon::new(la, lo).distance_m(LatLon::new(t.lat, t.lon)); let h = s.alt_msl.map_or(0.0, |a| (a - t.alt_m).abs());
    if d < 500.0 && h < 150.0 { tm::TrafficThreat::Danger } else if d < 2000.0 && h < 300.0 { tm::TrafficThreat::Near } else { tm::TrafficThreat::None }
}
/// What the selected vehicle says about its terrain data.
pub fn terrain_line(ctx: &Ctx) -> Option<String> {
    let r = ctx.terrain.as_ref()?.report(ctx.state()?.id.sys)?;
    Some(if r.pending > 0 { format!("Terrain: {} tiles loaded, {} waiting", r.loaded, r.pending) } else { format!("Terrain: {} tiles loaded", r.loaded) })
}
pub fn parse_view(s: &str) -> Option<(LatLon, f64)> {
    let v: Vec<f64> = s.split(',').map(|x| x.trim().parse().ok()).collect::<Option<_>>()?;
    let [a, o, z] = v[..] else { return None };
    let p = LatLon::new(a, o); (p.is_valid() && (0.0..=22.0).contains(&z)).then_some((p, z))
}

/// Tile source by its name in the settings. The error says what to do.
pub fn source(c: &typhon_core::config::Config, name: &str) -> Result<TileSource, String> {
    let mapbox = |s| if c.mapbox_token.is_empty() { Err("Mapbox needs mapbox_token in the settings file".to_string()) } else { Ok(TileSource::mapbox(s, tm::Secret::new(c.mapbox_token.clone()))) };
    match name {
        "mapbox-satellite" => mapbox(tm::MapboxStyle::Satellite),
        "mapbox-hybrid" => mapbox(tm::MapboxStyle::SatelliteStreets),
        "esri" => Ok(TileSource::esri_world_imagery()),
        "custom" => TileSource::xyz("Custom", &c.map_url_template, "").map_err(|_| "The map address must be http(s) and contain {z}, {x} and {y}".into()),
        _ => Ok(TileSource::openstreetmap()),
    }
}

impl MapPane {
    pub fn new(ctx: &Rc<Ctx>) -> Rc<Self> {
        let map = MapView::with_config(tm::MapConfig { user_agent: ctx.config.borrow().user_agent.clone(), ..Default::default() }); map.set_hexpand(true); map.set_vexpand(true); map.set_size_request(120, 90);
        let tools = ui::vbox(4); tools.set_halign(gtk::Align::End); tools.set_valign(gtk::Align::Start); tools.add_css_class("map-overlay"); tools.add_css_class("fly-tools");
        let toggle = |icon: &str, tip: &str| { let b = gtk::ToggleButton::builder().icon_name(icon).tooltip_text(tip).build(); b.update_property(&[gtk::accessible::Property::Label(tip)]); b };
        let (follow, measuring) = (toggle("find-location-symbolic", "Keep the vehicle in the centre"), toggle("gesture-stretch-symbolic", "Measure distance: click points on the map"));
        let me = Rc::new(Self { map, tools, ctx: ctx.clone(), plans: Default::default(), last: Default::default(), shown: Default::default(), sequence: Default::default(), measure: Default::default(), placed: Cell::new(false), others: Cell::new(None), traffic: Cell::new(None), selected: Cell::new(None), follow, measuring, menu: Default::default(), alt: Cell::new(0.0), cursor: ui::label("", &["map-overlay", "fly-cursor", "numeric"]) });
        me.cursor.set_visible(false);
        { let c = ctx.config.borrow(); me.map.set_offline(c.offline); me.map.set_source(source(&c, &c.map_source).unwrap_or_else(|_| TileSource::openstreetmap())); if let Some((p, z)) = c.extra.get(VIEW).and_then(|s| parse_view(s)) { me.map.set_view(p, z); } }
        me.build_tools();
        let w = Rc::downgrade(&me); me.map.connect_event(move |_, e| if let Some(m) = w.upgrade() { m.event(e); });
        let w = Rc::downgrade(&me); ctx.window.connect_close_request(move |_| { if let Some(m) = w.upgrade() { m.save_view(); } glib::Propagation::Proceed });
        me
    }
    fn save_view(&self) {
        let c = self.map.center(); let s = format!("{:.6},{:.6},{:.1}", c.lat, c.lon, self.map.zoom());
        // An untouched map of the world is not worth remembering.
        if self.map.zoom() > 4.0 && self.ctx.config.borrow().extra.get(VIEW) != Some(&s) { self.ctx.save_config(|c| { c.extra.insert(VIEW.into(), s); }); }
    }

    fn build_tools(self: &Rc<Self>) {
        let on = |f: fn(&Rc<Self>)| { let w = Rc::downgrade(self); move || if let Some(m) = w.upgrade() { f(&m); } };
        let add = |b: &gtk::Widget| self.tools.append(b);
        let w = Rc::downgrade(self); self.follow.connect_toggled(move |b| if let Some(m) = w.upgrade() { let want = if b.is_active() { m.selected.get().map(map_id) } else { None }; if m.map.follow() != want { m.map.set_follow(want); } }); add(self.follow.upcast_ref());
        let f = on(|m| { m.map.fit_all(); }); add(ui::icon_button("zoom-fit-best-symbolic", "Show everything", move |_| f()).upcast_ref());
        let src = gtk::MenuButton::builder().icon_name("view-paged-symbolic").tooltip_text("Map source").build(); let w = Rc::downgrade(self);
        src.set_create_popup_func(move |b| if let Some(m) = w.upgrade() { b.set_popover(Some(&m.source_menu())); }); src.set_widget_name("fly-source"); add(src.upcast_ref());
        let w = Rc::downgrade(self); self.measuring.connect_toggled(move |b| if let Some(m) = w.upgrade() { m.measure.borrow_mut().clear(); m.map.set_measure(vec![]); m.map.set_tool(if b.is_active() { Tool::Add } else { Tool::Pan }); m.map.set_editable(tm::Editable { measure: b.is_active(), ..Default::default() }); }); add(self.measuring.upcast_ref());
        let f = on(|m| m.clear_trails()); add(ui::icon_button("edit-clear-all-symbolic", "Clear the trail", move |_| f()).upcast_ref());
    }
    pub fn clear_trails(&self) { for v in self.map.overlays().vehicles { self.map.clear_trail(v.id); } }
    fn source_menu(self: &Rc<Self>) -> gtk::Popover {
        let pop = gtk::Popover::new(); let b = ui::vbox(2); let cur = self.ctx.config.borrow().map_source.clone(); let has = !self.ctx.config.borrow().mapbox_token.is_empty(); let mut first: Option<gtk::CheckButton> = None;
        for (id, name, need) in [("osm", "OpenStreetMap", false), ("esri", "Satellite (Esri)", false), ("mapbox-satellite", "Satellite (Mapbox)", true), ("mapbox-hybrid", "Satellite with labels (Mapbox)", true)] {
            if need && !has { continue; }
            let r = gtk::CheckButton::builder().label(name).active(cur == id).build(); if let Some(f) = &first { r.set_group(Some(f)); } else { first = Some(r.clone()); }
            let (w, p) = (Rc::downgrade(self), pop.downgrade()); r.connect_toggled(move |r| if r.is_active() { if let Some(m) = w.upgrade() { m.use_source(id); down(&p); } }); b.append(&r);
        }
        if !has { b.append(&ui::wrapped("Mapbox appears here once mapbox_token is set in the settings file.", &["dim", "caption"])); }
        b.append(&gtk::Separator::new(gtk::Orientation::Horizontal)); b.append(&ui::label("Own tile server", &["dim", "caption"]));
        let e = gtk::Entry::builder().placeholder_text("https://host/{z}/{x}/{y}.png").text(&self.ctx.config.borrow().map_url_template).width_chars(30).build();
        let (w, p, e2) = (Rc::downgrade(self), pop.downgrade(), e.downgrade()); let go = move || if let (Some(m), Some(e2)) = (w.upgrade(), e2.upgrade()) { let t = e2.text().trim().to_string(); let mut c = m.ctx.config.borrow().clone(); c.map_url_template = t.clone(); match source(&c, "custom") { Ok(_) => { m.ctx.config.borrow_mut().map_url_template = t; m.use_source("custom"); down(&p); } Err(x) => m.ctx.error(&x) } };
        let g = go.clone(); e.connect_activate(move |_| g()); let r = ui::hbox(6); r.append(&e); let u = ui::button("Use", &[], move |_| go()); if cur == "custom" { u.add_css_class("suggested-action"); } r.append(&u); b.append(&r);
        let off = gtk::CheckButton::builder().label("Offline: only maps seen before").active(self.ctx.config.borrow().offline).build(); let w = Rc::downgrade(self);
        off.connect_toggled(move |o| if let Some(m) = w.upgrade() { let on = o.is_active(); m.map.set_offline(on); if let Some(t) = &m.ctx.terrain { t.set_offline(on); } m.ctx.save_config(|c| c.offline = on); }); b.append(&off);
        if let Some(t) = &self.ctx.terrain {
            let send = gtk::CheckButton::builder().label("Send terrain heights to vehicles").active(t.enabled()).tooltip_text("Answers the vehicle when it asks for the ground height around it, as terrain following needs").build(); send.set_widget_name("fly-terrain");
            let c = self.ctx.clone(); send.connect_toggled(move |x| c.set_terrain_serving(x.is_active())); b.append(&send);
            if let Some(t) = terrain_line(&self.ctx) { b.append(&ui::label(&t, &["dim", "caption"])); }
        }
        pop.set_child(Some(&b)); pop
    }
    pub fn use_source(&self, id: &str) {
        let s = source(&self.ctx.config.borrow(), id);
        match s { Ok(s) => { self.map.set_source(s); self.ctx.save_config(|c| c.map_source = id.into()); } Err(e) => self.ctx.error(&e) }
    }

    fn event(self: &Rc<Self>, e: &MapEvent) {
        match e {
            MapEvent::Clicked { item: Some(MapItem::Vehicle(id)), .. } => self.ctx.select(vehicle_id(*id)),
            MapEvent::Activated { item: MapItem::Vehicle(id), .. } => { self.ctx.select(vehicle_id(*id)); self.follow.set_active(true); }
            MapEvent::SecondaryClicked { pos, at, item } => self.open_menu(*pos, *at, *item),
            MapEvent::AddRequested { pos, .. } => { self.measure.borrow_mut().push(*pos); self.map.set_measure(self.measure.borrow().clone()); }
            MapEvent::ItemsMoved { moves } => { { let mut m = self.measure.borrow_mut(); for (i, p) in moves { if let MapItem::MeasurePoint(n) = i { if let Some(x) = m.get_mut(*n) { *x = *p; } } } } self.map.set_measure(self.measure.borrow().clone()); }
            MapEvent::FollowChanged(f) if self.follow.is_active() != f.is_some() => self.follow.set_active(f.is_some()),
            MapEvent::PointerMoved(p) => { self.cursor.set_visible(p.is_some()); if let Some(p) = p { let d = self.ctx.state().and_then(|s| Some(LatLon::new(s.lat?, s.lon?).distance_m(*p))).map(|d| format!("   {}", tm::geo::format_distance(d))).unwrap_or_default(); ui::set_text(&self.cursor, &format!("{:.6}, {:.6}{d}", p.lat, p.lon)); } }
            MapEvent::AttributionActivated(u) => { gtk::UriLauncher::new(u).launch(Some(&self.ctx.window), gtk::gio::Cancellable::NONE, |_| {}); }
            _ => {}
        }
    }

    /// The context menu. Everything in it takes one more click (or a short hold).
    pub fn open_menu(self: &Rc<Self>, pos: LatLon, at: tm::Px, item: Option<MapItem>) {
        if let Some(p) = self.menu.take() { p.popdown(); }
        let Some(host) = self.map.parent() else { return };
        let pop = gtk::Popover::builder().has_arrow(true).position(gtk::PositionType::Right).build(); pop.set_widget_name("fly-map-menu"); let b = ui::vbox(4); b.set_size_request(230, -1);
        let st = self.ctx.state(); let live = st.is_some() && !crate::replay::is_replay(&self.ctx);
        if let Some(s) = st.as_ref().filter(|_| live) {
            let rover = s.class == VehicleClass::Rover; let name = if self.ctx.hub.vehicle_ids().len() > 1 { format!(" (vehicle {})", s.id.sys) } else { String::new() };
            let blocked = if !s.armed { Some("Arm first to go here") } else if s.class == VehicleClass::Copter && !s.airborne() { Some("Take off first to fly here") } else { None };
            if let Some(why) = blocked { b.append(&ui::wrapped(why, &["dim"])); } else {
                let now = s.alt_rel.unwrap_or(0.0) as f64; let start = if s.mode == "GUIDED" && self.alt.get() > 0.0 { self.alt.get() } else { now.round().max(if s.class == VehicleClass::Copter { 2.0 } else { 0.0 }) };
                let alt = gtk::SpinButton::with_range(-500.0, 5000.0, 5.0); alt.set_value(start); alt.set_hexpand(true); alt.set_widget_name("fly-here-alt");
                if !rover { let r = ui::hbox(8); r.append(&ui::label("Altitude, m above home", &["dim"])); r.append(&alt); b.append(&r); }
                let dist = s.lat.zip(s.lon).map(|(a, o)| tm::geo::format_distance(LatLon::new(a, o).distance_m(pos))).unwrap_or_default();
                let go = gtk::Button::builder().label(format!("{} here{name}, {dist}", if rover { "Drive" } else { "Fly" })).css_classes(["suggested-action"]).build(); go.set_widget_name("fly-here");
                let (w, p, a) = (Rc::downgrade(self), pop.downgrade(), alt.downgrade());
                let send = move || { down(&p); if let (Some(m), Some(a)) = (w.upgrade(), a.upgrade()) { let z = (!rover).then_some(a.value() as f32); m.alt.set(a.value()); m.ctx.command("On the way", move |v| pr::go_here(v, pos.lat, pos.lon, z)); } };
                let s2 = send.clone(); go.connect_clicked(move |_| s2()); alt.connect_activate(move |a| { a.update(); send(); }); b.append(&go);
            }
            let sep = || gtk::Separator::new(gtk::Orientation::Horizontal);
            if let Some(MapItem::Waypoint(i)) = item { if let Some(n) = self.sequence.borrow().get(i).copied() {
                let p = pop.downgrade(); let c = self.ctx.clone(); b.append(&ui::button(&format!("Make waypoint {n} the next one"), &["flat"], move |_| { down(&p); c.command(&format!("Waypoint {n} is next"), move |v| v.set_current(n)); }));
            } }
            b.append(&sep());
            let (p, c) = (pop.downgrade(), self.ctx.clone()); b.append(&ui::button("Point the camera here", &["flat"], move |_| { down(&p); c.command("Camera points at the place", move |v| v.set_roi(pos.lat, pos.lon, 0.0)); }));
            let (p, c) = (pop.downgrade(), self.ctx.clone()); b.append(&ui::button("Stop pointing", &["flat"], move |_| { down(&p); c.command("Camera released", pr::point_nowhere); }));
            if let Some(h) = s.home {
                // Moves the place RTL returns to, so it takes a hold.
                let hb = HoldButton::new("Set home here"); hb.add_css_class("fly-plain"); hb.set_hold_time(0.5); hb.set_size_request(-1, 40); hb.set_tooltip_text(Some("RTL will return to this place. The home height stays as it is.")); hb.set_widget_name("fly-home-here");
                let (p, c) = (pop.downgrade(), self.ctx.clone()); hb.connect_confirmed(move |_| { down(&p); c.command("Home moved; RTL returns there", move |v| v.set_home(pos.lat, pos.lon, h.2)); }); b.append(&hb);
            }
            b.append(&sep());
        }
        let text = format!("{:.7}, {:.7}", pos.lat, pos.lon); let (p, c) = (pop.downgrade(), self.ctx.clone());
        b.append(&ui::button(&format!("Copy {:.5}, {:.5}", pos.lat, pos.lon), &["flat"], move |x| { x.clipboard().set_text(&text); down(&p); c.toast("Coordinates copied"); }));
        pop.set_child(Some(&b)); pop.set_parent(&host);
        let q = self.map.compute_point(&host, &gtk::graphene::Point::new(at.x as f32, at.y as f32)).unwrap_or_else(|| gtk::graphene::Point::new(at.x as f32, at.y as f32));
        pop.set_pointing_to(Some(&gtk::gdk::Rectangle::new(q.x() as i32, q.y() as i32, 1, 1)));
        pop.connect_closed(|p| { let p = p.clone(); glib::idle_add_local_once(move || if p.parent().is_some() { p.unparent(); }); });
        pop.popup(); *self.menu.borrow_mut() = Some(pop);
    }

    pub fn plan(&self, id: VehicleId) -> Option<Rc<Plan>> { match self.plans.borrow().get(&id) { Some(Load::Done(p)) => Some(p.clone()), _ => self.shown.borrow().as_ref().filter(|s| s.0 == id).map(|s| s.1.clone()) } }
    /// Reads mission, fence and rally points from the vehicle, off the main thread. Requests during a download are
    /// answered by one more download afterwards.
    pub fn load(self: &Rc<Self>, id: VehicleId) {
        if crate::replay::is_replay_vehicle(&self.ctx, id) { return; }
        if let Some(Load::Busy { again }) = self.plans.borrow_mut().get_mut(&id) { *again = true; return; }
        self.plans.borrow_mut().insert(id, Load::Busy { again: false });
        let v = self.ctx.hub.vehicle(id); let w = Rc::downgrade(self);
        self.ctx.run(move || {
            let mission = v.download_plan(PlanKind::Mission, &mut |_, _| true);
            // Not every vehicle has a fence or rally points; that is no error.
            let get = |k| v.download_plan(k, &mut |_, _| true).unwrap_or_default(); let (fence, rally) = (get(PlanKind::Fence), get(PlanKind::Rally));
            mission.map(|mission| Plan { mission, fence, rally })
        }, move |c, r| {
            let Some(m) = w.upgrade() else { return };
            let again = matches!(m.plans.borrow_mut().remove(&id), Some(Load::Busy { again: true }));
            if !c.hub.vehicle_ids().contains(&id) { return; }
            match r {
                Ok(p) => { m.plans.borrow_mut().insert(id, Load::Done(Rc::new(p))); m.show_plan(); }
                Err(_) => { let w = Rc::downgrade(&m); glib::timeout_add_seconds_local_once(10, move || if let Some(m) = w.upgrade() { if m.ctx.hub.vehicle_ids().contains(&id) && !m.plans.borrow().contains_key(&id) { m.load(id); } }); }
            }
            if again { m.load(id); }
        });
    }
    fn show_plan(&self) {
        let sel = self.selected.get(); let plan = sel.and_then(|i| self.plan(i).map(|p| (i, p)));
        if plan.is_none() && self.shown.borrow().is_none() { return; }
        if let (Some(a), Some(b)) = (&plan, &*self.shown.borrow()) { if a.0 == b.0 && Rc::ptr_eq(&a.1, &b.1) { return; } }
        let p = plan.as_ref().map(|p| p.1.clone()).unwrap_or_default(); let (waypoints, seq) = overlay(&p.mission);
        let current = self.ctx.state().and_then(|s| s.wp_current).and_then(|c| seq.iter().position(|s| *s == c));
        self.map.set_mission(tm::Mission { waypoints, current, link_home: true }); self.map.set_fences(fences(&p.fence));
        self.map.set_rally_points(p.rally.iter().map(|r| tm::RallyPoint { pos: ll(r.position()), selected: false }).collect());
        *self.sequence.borrow_mut() = seq; *self.shown.borrow_mut() = plan;
    }

    fn put(&self, s: &VehicleState, many: bool) {
        let (Some(la), Some(lo)) = (s.lat, s.lon) else { return }; let (pos, id) = (LatLon::new(la, lo), map_id(s.id));
        let mut v = tm::Vehicle::new(id, pos, match s.class { VehicleClass::Plane => tm::VehicleKind::Plane, VehicleClass::Rover => tm::VehicleKind::Rover, VehicleClass::Sub => tm::VehicleKind::Sub, _ => tm::VehicleKind::Copter });
        v.heading_deg = s.heading.or(s.yaw).map(f64::from); v.selected = many && Some(s.id) == self.selected.get(); v.stale = s.link_lost(); v.color = if s.armed { tm::overlay::DANGER } else { tm::overlay::ACCENT };
        if many { v.label = format!("{}  {}", s.id.sys, s.mode); }
        v.velocity_ne = s.velocity.filter(|v| v[0].hypot(v[1]) > 0.5).map(|v| (v[0] as f64, v[1] as f64)); self.map.update_vehicle(v); self.map.push_trail(id, pos);
        self.last.borrow_mut().insert(s.id, (Instant::now(), pos));
        if !self.placed.replace(true) { self.map.set_view(pos, 17.0); self.follow.set_active(true); self.map.set_follow(Some(id)); }
    }
    /// Keeps the trails going while another page is on screen.
    pub fn background(&self, s: &VehicleState) { let many = self.last.borrow().len() > 1; self.put(s, many); }
    pub fn update(self: &Rc<Self>, st: Option<&VehicleState>) {
        let ids = self.ctx.hub.vehicle_ids(); let many = ids.len() > 1; let sel = st.map(|s| s.id);
        for id in self.plans.borrow().keys().chain(self.last.borrow().keys()).filter(|k| !ids.contains(k)) { self.map.remove_vehicle(map_id(*id)); self.map.clear_trail(map_id(*id)); }
        self.plans.borrow_mut().retain(|k, _| ids.contains(k)); self.last.borrow_mut().retain(|k, _| ids.contains(k));
        // Everything was disconnected: the next vehicle may be somewhere else.
        if ids.is_empty() { self.placed.set(false); }
        if sel != self.selected.replace(sel) { if self.follow.is_active() { self.map.set_follow(sel.map(map_id)); } self.alt.set(0.0); self.show_plan(); }
        if let Some(s) = st { self.put(s, many); if s.mode != "GUIDED" { self.alt.set(0.0); } }
        if many && self.others.get().is_none_or(|t| t.elapsed() > OTHERS) { self.others.set(Some(Instant::now())); for s in ids.iter().filter(|i| Some(**i) != sel).filter_map(|i| self.ctx.hub.snapshot(*i)) { self.put(&s, many); } }
        self.map.set_home(st.and_then(|s| s.home).map(|h| LatLon::new(h.0, h.1)));
        self.map.set_guided_target(st.filter(|s| s.armed && s.mode == "GUIDED").and_then(|s| s.nav_target).map(|t| LatLon::new(t.0, t.1)));
        let cur = st.and_then(|s| s.wp_current); self.map.set_current_waypoint(cur.and_then(|c| self.sequence.borrow().iter().position(|s| *s == c)));
        if self.traffic.get().is_none_or(|t| t.elapsed().as_millis() > 1000) {
            self.traffic.set(Some(Instant::now()));
            self.map.set_traffic(st.map(|s| s.traffic.iter().map(|t| tm::Traffic { id: t.icao, pos: LatLon::new(t.lat, t.lon), heading_deg: Some(t.heading as f64), label: format!("{} {:.0} m", if t.callsign.is_empty() { format!("{:06X}", t.icao) } else { t.callsign.clone() }, t.alt_m), threat: threat(s, t) }).collect()).unwrap_or_default());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mission_overlay_skips_home_and_commands_without_a_place() {
        let mut v = vec![MissionItem::global(16, 0, -35.0, 149.0, 584.0), MissionItem::global(22, 3, 0.0, 0.0, 20.0), MissionItem::global(16, 3, -35.1, 149.1, 20.0), MissionItem::command(178, [0.0, 5.0, 0.0, 0.0]), MissionItem::global(17, 3, -35.2, 149.2, 20.0), MissionItem::command(20, [0.0; 4])];
        typhon_plan::renumber(&mut v, 0); v[4].params[2] = -30.0;
        let (w, s) = overlay(&v);
        assert_eq!(s, [2, 4]); assert_eq!(w[0].label, "2");
        assert_eq!(w[1].kind, tm::WaypointKind::Loiter { radius_m: Some(30.0), clockwise: false });
        assert!(overlay(&[]).0.is_empty());
    }
    #[test]
    fn saved_view() {
        assert_eq!(parse_view("-35.3, 149.1, 16.5"), Some((LatLon::new(-35.3, 149.1), 16.5)));
        for s in ["", "1,2", "95,0,3", "1,2,NaN", "1,2,99", "a,b,c"] { assert!(parse_view(s).is_none(), "{s}"); }
    }
    #[test]
    fn sources() {
        let mut c = typhon_core::config::Config::default();
        assert_eq!(source(&c, "osm").unwrap().host(), "tile.openstreetmap.org");
        assert!(source(&c, "mapbox-hybrid").is_err() && source(&c, "custom").is_err());
        c.mapbox_token = "t".into(); c.map_url_template = "https://tiles.example/{z}/{x}/{y}.png".into();
        assert!(source(&c, "mapbox-satellite").is_ok());
        assert_eq!(source(&c, "custom").unwrap().host(), "tiles.example");
    }
}
