//! The page: state, map events, and keeping every view in step with the plan.
use crate::analysis::{self, Report};
use crate::fields::{commit_pending, Choice, NumField};
use crate::model::{self, new_item, Defaults, Doc};
use crate::panels::{Editor, FencePanel, RallyPanel, SurveyPanel};
use crate::pattern::{self, Generated, Pattern, Settings};
use crate::profile::Profile;
use crate::store::Autosave;
use crate::table::{RowText, Table};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use gtk4 as gtk;
use libadwaita as adw;
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use typhon_core::{VehicleClass, VehicleId, VehicleState};
use typhon_map as tm;
use typhon_map::{MapEvent, MapItem, MapView, Modifiers};
use typhon_plan::commands::{self, AltitudeFrame, Vehicle, NAV_TAKEOFF, NAV_WAYPOINT};
use typhon_plan::fence::FenceZone;
use typhon_plan::files::{Geometry, Shape};
use typhon_plan::stats::Speeds;
use typhon_plan::terrain::{HttpSource, Offline, Resolution, Terrain};
use typhon_plan::validate::Severity;
use typhon_plan::{LatLon, MissionItem, PlanKind};
use typhon_ui::{ui, Ctx};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Mission,
    Fence,
    Rally,
    Survey,
}
impl Tab {
    pub const ALL: [(Tab, &'static str); 4] = [(Tab::Mission, "Mission"), (Tab::Fence, "Fence"), (Tab::Rally, "Rally"), (Tab::Survey, "Survey")];
    /// What Read and Write mean here.
    pub fn kind(self) -> PlanKind {
        match self {
            Tab::Mission | Tab::Survey => PlanKind::Mission,
            Tab::Fence => PlanKind::Fence,
            Tab::Rally => PlanKind::Rally,
        }
    }
}

/// What a click on the empty map does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Select,
    /// Waypoints, rally points or survey points, depending on the tab.
    Add,
    /// `true`: stay inside.
    Area(bool),
    Circle(bool),
    ReturnPoint,
    Measure,
}

/// Page settings that outlive the plan.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub altitude: f32,
    pub frame: AltitudeFrame,
    /// Used while no vehicle is connected.
    pub vehicle: Vehicle,
    pub speed: f64,
    pub climb: f64,
    pub descent: f64,
    pub clearance: f64,
    pub add_takeoff: bool,
    pub profile: Option<bool>,
}
impl Default for Prefs {
    fn default() -> Self {
        let s = Speeds::default();
        Self {
            altitude: 50.0, frame: AltitudeFrame::Relative, vehicle: Vehicle::Copter, speed: s.cruise_ms, climb: s.climb_ms, descent: s.descent_ms,
            clearance: 10.0, add_takeoff: true, profile: None,
        }
    }
}

/// A place the user marked. Not part of the plan.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub name: String,
    pub pos: LatLon,
}

const RETURN_ID: u64 = u64::MAX;
const CENTRE_ID: u64 = u64::MAX - 1;
pub const FRAMES: [AltitudeFrame; 3] = [AltitudeFrame::Relative, AltitudeFrame::Absolute, AltitudeFrame::Terrain];

pub fn to_map(p: LatLon) -> tm::LatLon {
    tm::LatLon::new(p.lat, p.lon)
}
pub fn from_map(p: tm::LatLon) -> LatLon {
    LatLon::new(p.lat, p.lon)
}
fn all_to_map(l: &[LatLon]) -> Vec<tm::LatLon> {
    l.iter().copied().map(to_map).collect()
}

/// Runs a job on a worker, always for the newest input: inputs that arrive while it runs replace each other.
pub struct Latest<I, O> {
    running: Cell<bool>,
    next: RefCell<Option<I>>,
    job: fn(&I) -> O,
}
impl<I: Send + 'static, O: Send + 'static> Latest<I, O> {
    pub fn new(job: fn(&I) -> O) -> Rc<Self> {
        Rc::new(Self { running: Cell::new(false), next: RefCell::new(None), job })
    }
    pub fn submit(self: &Rc<Self>, ctx: &Rc<Ctx>, input: I, done: impl Fn(O) + Clone + 'static) {
        if self.running.get() {
            *self.next.borrow_mut() = Some(input);
            return;
        }
        self.running.set(true);
        let (me, job) = (self.clone(), self.job);
        // A panic must not leave `running` set for ever.
        let work = move || std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&input))).ok();
        ctx.run(work, move |c, o| {
            me.running.set(false);
            match o {
                Some(o) => done(o),
                None => c.error("An internal error stopped a calculation"),
            }
            let next = me.next.borrow_mut().take();
            if let Some(i) = next {
                me.submit(c, i, done);
            }
        });
    }
}

type SurveyInput = (Settings, Arc<Vec<LatLon>>, Option<LatLon>);

pub struct Widgets {
    pub tabs: Vec<(Tab, gtk::ToggleButton)>,
    pub undo: gtk::Button,
    pub redo: gtk::Button,
    pub read: gtk::Button,
    pub write: gtk::Button,
    pub transfer: gtk::Box,
    pub transfer_text: gtk::Label,
    pub transfer_bar: gtk::ProgressBar,
    pub idle: gtk::Box,
    pub state: gtk::Label,
    pub overlay: gtk::Overlay,
    pub tools: gtk::Box,
    pub hint: gtk::Label,
    pub pages: gtk::Stack,
    pub summary: gtk::Label,
    pub pointer: gtk::Label,
    pub issues: gtk::MenuButton,
    pub issue_label: gtk::Label,
    pub issue_list: gtk::Box,
    pub profile_toggle: gtk::ToggleButton,
    pub notices: gtk::Box,
}

pub struct PlanPage {
    pub ctx: Rc<Ctx>,
    pub root: gtk::Box,
    pub map: MapView,
    pub doc: RefCell<Doc>,
    pub prefs: RefCell<Prefs>,
    pub tab: Cell<Tab>,
    pub mode: Cell<Mode>,
    /// Fence zone whose corners are being clicked.
    pub drawing: Cell<Option<usize>>,
    pub measure: RefCell<Vec<LatLon>>,
    pub imported: RefCell<Vec<Shape>>,
    pub places: RefCell<Vec<Place>>,
    pub file: RefCell<Option<PathBuf>>,
    pub report: RefCell<Report>,
    pub preview: RefCell<Result<Generated, String>>,
    pub terrain: RefCell<Arc<Terrain>>,
    pub table: Table,
    pub editor: Editor,
    pub fence_panel: FencePanel,
    pub rally_panel: RallyPanel,
    pub survey_panel: SurveyPanel,
    pub profile: Profile,
    pub w: Widgets,
    pub autosave: Autosave,
    /// Set while a transfer runs; storing `true` cancels it.
    pub transfer: RefCell<Option<Arc<AtomicBool>>>,
    /// Where the context menu was opened.
    pub menu_at: Cell<Option<(LatLon, Option<MapItem>)>>,
    pub menu: RefCell<Option<gtk::PopoverMenu>>,
    pub default_altitude: NumField,
    pub default_frame: Choice,
    pub vehicle_choice: Choice,
    analysis: Rc<Latest<analysis::Input, Report>>,
    survey_job: Rc<Latest<SurveyInput, Result<Generated, String>>>,
    survey_seen: RefCell<Option<SurveyInput>>,
    /// Map waypoint index to mission item index.
    waypoints: RefCell<Vec<usize>>,
    /// Map fence index to zone index.
    zones: RefCell<Vec<usize>>,
    seen_revision: Cell<u64>,
    seen_selection: RefCell<model::Selection>,
    vehicle_seen: Cell<Option<VehicleId>>,
    vehicle_drawn: Cell<Option<u32>>,
    /// Mission item being flown.
    current: Cell<Option<usize>>,
    terrain_retry: Cell<Option<std::time::Instant>>,
    terrain_note: RefCell<String>,
    fetching: Cell<bool>,
    saving_soon: Cell<bool>,
    placed_view: Cell<bool>,
}

/// Callbacks that hold the page weakly.
pub trait Weakly {
    fn on(&self, f: impl Fn(&Rc<PlanPage>) + 'static) -> Box<dyn Fn()>;
    fn on1<A>(&self, f: impl Fn(&Rc<PlanPage>, A) + 'static) -> Box<dyn Fn(A)>;
    fn click<W>(&self, f: impl Fn(&Rc<PlanPage>) + 'static) -> Box<dyn Fn(&W)>;
}
impl Weakly for std::rc::Weak<PlanPage> {
    fn on(&self, f: impl Fn(&Rc<PlanPage>) + 'static) -> Box<dyn Fn()> {
        let w = self.clone();
        Box::new(move || if let Some(p) = w.upgrade() { f(&p) })
    }
    fn on1<A>(&self, f: impl Fn(&Rc<PlanPage>, A) + 'static) -> Box<dyn Fn(A)> {
        let w = self.clone();
        Box::new(move |a| if let Some(p) = w.upgrade() { f(&p, a) })
    }
    fn click<W>(&self, f: impl Fn(&Rc<PlanPage>) + 'static) -> Box<dyn Fn(&W)> {
        let w = self.clone();
        Box::new(move |_| if let Some(p) = w.upgrade() { f(&p) })
    }
}

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    PlanPage::new(ctx).root.clone().upcast()
}

pub fn css() {
    thread_local!(static DONE: Cell<bool> = const { Cell::new(false) });
    let Some(d) = gdk::Display::default().filter(|_| !DONE.replace(true)) else { return };
    let p = gtk::CssProvider::new();
    p.connect_parsing_error(|_, s, e| eprintln!("typhon: plan css {s:?}: {e}"));
    p.load_from_string(include_str!("plan.css"));
    gtk::style_context_add_provider_for_display(&d, &p, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 11);
}

impl PlanPage {
    pub fn new(ctx: &Rc<Ctx>) -> Rc<Self> {
        css();
        let extra = |k: &str| ctx.config.borrow().extra.get(k).cloned();
        let prefs: Prefs = extra("plan.settings").and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let places: Vec<Place> = extra("plan.places").and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let survey: Option<Settings> = extra("plan.survey").and_then(|t| serde_json::from_str(&t).ok());
        let mut doc = Doc::default();
        if let Some(s) = survey {
            doc.set_survey_quietly(s);
        }
        let large = ctx.window.default_width() >= 1700;
        let me = Rc::new_cyclic(|w: &std::rc::Weak<Self>| {
            let map = MapView::with_config(tm::MapConfig { user_agent: ctx.config.borrow().user_agent.clone(), ..Default::default() });
            let table = Table::new(
                w.on1(|p, rows| p.select_rows(rows)),
                { let f = w.on1(|p, (from, before)| p.drop_row(from, before)); move |a, b| f((a, b)) },
                w.on1(|p, i| p.show_item(i)),
            );
            let default_altitude = NumField::new(1, (-500.0, 50_000.0), 5.0);
            default_altitude.connect(w.on1(|p, v| p.set_prefs(|s| s.altitude = v as f32)));
            let default_frame = Choice::new(&FRAMES.map(|f| f.label()), w.on1(|p, i: usize| p.set_prefs(|s| s.frame = FRAMES[i])));
            let vehicle_choice = Choice::new(&["Copter", "Plane", "Rover", "Sub"], w.on1(|p, i: usize| {
                p.set_prefs(|s| s.vehicle = [Vehicle::Copter, Vehicle::Plane, Vehicle::Rover, Vehicle::Sub][i]);
                p.sync();
            }));
            let editor = Editor::new(w);
            let fence_panel = FencePanel::new(w);
            let rally_panel = RallyPanel::new(w);
            let survey_panel = SurveyPanel::new(w);
            let profile = Profile::new(w.on1(|p, i| p.show_item(i)));
            let (root, widgets) = crate::layout::build(w, &map, &table, &editor, &fence_panel, &rally_panel, &survey_panel, &profile, (&default_altitude, &default_frame, &vehicle_choice), large);
            Self {
                ctx: ctx.clone(), root, map, doc: RefCell::new(doc), prefs: RefCell::new(prefs), tab: Cell::new(Tab::Mission), mode: Cell::new(Mode::Add),
                drawing: Cell::new(None), measure: RefCell::default(), imported: RefCell::default(), places: RefCell::new(places), file: RefCell::default(),
                report: RefCell::default(), preview: RefCell::new(Err(Pattern::Area.hint().into())), terrain: RefCell::new(terrain(ctx)),
                table, editor, fence_panel, rally_panel, survey_panel, profile, w: widgets, autosave: Autosave::new(Autosave::default_dir()),
                transfer: RefCell::default(), menu_at: Cell::new(None), menu: RefCell::default(), default_altitude, default_frame, vehicle_choice,
                analysis: Latest::new(analysis::run), survey_job: Latest::new(|i: &SurveyInput| pattern::generate(&i.0, &i.1, i.2)), survey_seen: RefCell::default(),
                waypoints: RefCell::default(), zones: RefCell::default(), seen_revision: Cell::new(0), seen_selection: RefCell::default(),
                vehicle_seen: Cell::new(None), vehicle_drawn: Cell::new(None), current: Cell::new(None), terrain_retry: Cell::new(None), terrain_note: RefCell::default(),
                fetching: Cell::new(false), saving_soon: Cell::new(false), placed_view: Cell::new(false),
            }
        });
        me.start(large);
        me
    }

    fn start(self: &Rc<Self>, large: bool) {
        let w = Rc::downgrade(self);
        self.map.connect_event({ let w = w.clone(); move |_, e| if let Some(p) = w.upgrade() { p.map_event(e) } });
        self.root.connect_map(w.click(|p| p.shown()));
        self.ctx.on_state(&self.root, { let w = w.clone(); move |_, s| if let Some(p) = w.upgrade() { p.vehicle_state(s) } });
        self.install_actions();
        self.offer_recovery();
        let show = self.prefs.borrow().profile.unwrap_or(large);
        self.w.profile_toggle.set_active(show);
        self.profile.area.set_visible(show);
        self.w.profile_toggle.connect_toggled(w.click(|p| {
            let on = p.w.profile_toggle.is_active();
            p.profile.area.set_visible(on);
            p.set_prefs(|s| s.profile = Some(on));
        }));
        // The page lives as long as its widgets.
        let keep = RefCell::new(Some(self.clone()));
        self.root.connect_destroy(move |_| _ = keep.take());
        if let Some((lat, lon, zoom)) = self.ctx.config.borrow().extra.get("plan.view").and_then(|t| serde_json::from_str::<(f64, f64, f64)>(t).ok()) {
            self.map.set_view(tm::LatLon::new(lat, lon), zoom);
        }
        self.root.connect_unmap(w.click(|p| {
            commit_pending();
            let c = p.map.center();
            let v = serde_json::to_string(&(c.lat, c.lon, p.map.zoom())).unwrap_or_default();
            if p.ctx.config.borrow().extra.get("plan.view") != Some(&v) {
                p.ctx.save_config(|c| _ = c.extra.insert("plan.view".into(), v));
            }
        }));
        self.set_tab(Tab::Mission);
    }

    /// The page came on screen: settings may have changed on another page.
    fn shown(self: &Rc<Self>) {
        self.apply_source();
        self.map.set_offline(self.ctx.config.borrow().offline);
        self.map.set_user_agent(&self.ctx.config.borrow().user_agent);
        *self.terrain.borrow_mut() = terrain(&self.ctx);
        self.sync();
    }
    pub fn apply_source(&self) {
        match map_source(&self.ctx.config.borrow()) {
            Ok(s) => self.map.set_source(s),
            Err(e) => self.ctx.error(&e),
        }
    }

    pub fn set_prefs(&self, f: impl FnOnce(&mut Prefs)) {
        let mut p = self.prefs.borrow().clone();
        f(&mut p);
        if p != *self.prefs.borrow() {
            let text = serde_json::to_string(&p).unwrap_or_default();
            *self.prefs.borrow_mut() = p;
            self.ctx.save_config(|c| _ = c.extra.insert("plan.settings".into(), text));
        }
    }
    pub fn defaults(&self) -> Defaults {
        let p = self.prefs.borrow();
        Defaults { altitude: p.altitude, frame: p.frame }
    }
    /// The connected vehicle's kind, or the one chosen for planning.
    pub fn vehicle(&self) -> Vehicle {
        match self.ctx.state().map(|s| s.class) {
            Some(VehicleClass::Copter) => Vehicle::Copter,
            Some(VehicleClass::Plane) => Vehicle::Plane,
            Some(VehicleClass::Rover) => Vehicle::Rover,
            Some(VehicleClass::Sub) => Vehicle::Sub,
            _ => self.prefs.borrow().vehicle,
        }
    }
    pub fn flies(&self) -> bool {
        matches!(self.vehicle(), Vehicle::Copter | Vehicle::Plane)
    }

    // Changing the plan ------------------------------------------------------------------------------------------

    /// Changes the plan or the selection, then updates everything that shows them.
    pub fn change<R>(self: &Rc<Self>, f: impl FnOnce(&mut Doc) -> R) -> R {
        let r = f(&mut self.doc.borrow_mut());
        self.sync();
        r
    }
    pub fn undo(self: &Rc<Self>) {
        commit_pending();
        self.drawing.set(None);
        self.change(Doc::undo);
    }
    pub fn redo(self: &Rc<Self>) {
        commit_pending();
        self.drawing.set(None);
        self.change(Doc::redo);
    }

    fn select_rows(self: &Rc<Self>, rows: BTreeSet<usize>) {
        commit_pending();
        self.change(|d| {
            d.selection.mission = rows;
            d.end_merge();
        });
    }
    /// Selects an item and shows it on the map.
    pub fn show_item(self: &Rc<Self>, i: usize) {
        commit_pending();
        if self.tab.get() != Tab::Mission {
            self.set_tab(Tab::Mission);
        }
        let place = self.change(|d| {
            d.selection.mission = BTreeSet::from([i]);
            d.mission().get(i).and_then(MissionItem::location)
        });
        if let Some(p) = place.map(to_map).filter(|p| !self.map.visible_bounds().contains(*p)) {
            self.map.fly_to(p, None);
        }
    }
    fn drop_row(self: &Rc<Self>, from: usize, before: usize) {
        self.change(|d| {
            if !d.selection.mission.contains(&from) {
                d.selection.mission = BTreeSet::from([from]);
            }
            d.move_selected(before);
        });
    }

    /// Inserts a command. `at`: index, or behind the selection.
    pub fn insert(self: &Rc<Self>, command: u16, pos: Option<LatLon>, at: Option<usize>) {
        commit_pending();
        let title = commands::info(command).map_or("item", |i| i.title);
        let item = new_item(command, pos, self.defaults());
        let first = self.doc.borrow().mission().len() < 2;
        let takeoff = first && command != NAV_TAKEOFF && commands::has_location(command, item.frame) && self.flies() && self.prefs.borrow().add_takeoff;
        self.ensure_home(pos);
        let mut items = vec![item];
        if takeoff {
            items.insert(0, new_item(NAV_TAKEOFF, None, self.defaults()));
        }
        self.change(|d| {
            let at = at.unwrap_or_else(|| d.insertion_index());
            d.insert_mission(&format!("insert {}", title.to_lowercase()), at, items);
        });
    }
    /// Inserts a jump to an item, given by its number before the insertion.
    pub fn insert_jump(self: &Rc<Self>, at: usize, target: usize) {
        self.change(|d| {
            let at = at.clamp(1, d.mission().len());
            let target = target + usize::from(target >= at);
            let jump = MissionItem::command(commands::DO_JUMP, [target as f32 - at as f32, 1.0, 0.0, 0.0]);
            d.insert_mission("insert jump", at, vec![jump]);
        });
    }
    /// Without a vehicle the first place of a mission also becomes home.
    fn ensure_home(self: &Rc<Self>, pos: Option<LatLon>) {
        let (None, Some(p)) = (self.doc.borrow().content().home(), pos) else { return };
        if self.ctx.state().and_then(|s| s.home).is_none() {
            self.set_home(p, None);
            self.ctx.toast("Home was set here. Drag it to where you will start.");
        }
    }
    /// Without an altitude, asks the terrain data for one.
    pub fn set_home(self: &Rc<Self>, p: LatLon, altitude: Option<f32>) {
        self.change(|d| d.edit("move home", None, |c, _| {
            let h = &mut Arc::make_mut(&mut c.mission)[0];
            h.set_position(p);
            h.frame = commands::FRAME_GLOBAL;
            if let Some(a) = altitude {
                h.z = a;
            }
        }));
        if altitude.is_none() {
            self.home_altitude_from_terrain();
        }
    }
    pub fn home_altitude_from_terrain(self: &Rc<Self>) {
        let Some(p) = self.doc.borrow().content().home() else { return };
        let (t, w) = (self.terrain.borrow().clone(), Rc::downgrade(self));
        self.ctx.run(move || t.lookup(p), move |c, r| {
            let Some(me) = w.upgrade() else { return };
            let e = match r {
                Ok(Some(z)) => {
                    // Still the same home?
                    if me.doc.borrow().content().home().is_some_and(|h| h.distance_to(p) < 0.1) {
                        me.change(|d| d.set_home_altitude(z as f32));
                    }
                    return;
                }
                Ok(None) => "there is no terrain data here".to_string(),
                Err(e) => e.to_string(),
            };
            c.error(&format!("Set the altitude of home by hand: {e}"));
        });
    }
    pub fn delete_selected(self: &Rc<Self>) {
        commit_pending();
        match self.tab.get() {
            Tab::Mission => {
                let lost = self.change(Doc::delete_selected);
                if !lost.is_empty() {
                    let l = lost.iter().map(u16::to_string).collect::<Vec<_>>().join(", ");
                    self.ctx.toast(&format!("Jump {l} lost its target and now goes to the item that followed it"));
                }
            }
            Tab::Fence => {
                self.drawing.set(None);
                self.change(|d| d.edit("delete fence zone", None, |c, s| if let Some(i) = s.fence.take() { Arc::make_mut(&mut c.fence).remove(i); }));
            }
            Tab::Rally => self.change(|d| d.edit("delete rally points", None, |c, s| {
                let mut i = 0;
                Arc::make_mut(&mut c.rally).retain(|_| { i += 1; !s.rally.contains(&(i - 1)) });
                let r: &mut Vec<MissionItem> = Arc::make_mut(&mut c.rally);
                typhon_plan::renumber(r, 0);
                s.rally.clear();
            })),
            Tab::Survey => self.change(|d| d.edit("clear survey area", None, |c, _| c.shape = Arc::default())),
        }
    }
    pub fn select_all(self: &Rc<Self>) {
        let tab = self.tab.get();
        self.change(|d| match tab {
            Tab::Mission => d.selection.mission = (1..d.mission().len()).collect(),
            Tab::Rally => d.selection.rally = (0..d.content().rally.len()).collect(),
            _ => {}
        });
    }

    // Tabs and tools ---------------------------------------------------------------------------------------------

    pub fn set_tab(self: &Rc<Self>, t: Tab) {
        commit_pending();
        self.finish_zone();
        self.tab.set(t);
        for (x, b) in &self.w.tabs {
            if *x == t && !b.is_active() {
                b.set_active(true);
            }
        }
        self.w.pages.set_visible_child_name(match t { Tab::Mission => "mission", Tab::Fence => "fence", Tab::Rally => "rally", Tab::Survey => "survey" });
        crate::layout::fill_tools(self);
        self.set_mode(if t == Tab::Fence { Mode::Select } else { Mode::Add });
    }
    pub fn set_mode(self: &Rc<Self>, m: Mode) {
        self.finish_zone();
        if m != Mode::Measure && self.mode.get() == Mode::Measure {
            self.measure.borrow_mut().clear();
        }
        self.mode.set(m);
        self.map.set_tool(if m == Mode::Select { tm::Tool::Pan } else { tm::Tool::Add });
        crate::layout::show_mode(self);
        self.sync();
    }
    fn hint(&self) -> String {
        let shape = self.doc.borrow().content().shape.len();
        let pattern = self.doc.borrow().content().survey.pattern;
        match (self.mode.get(), self.tab.get()) {
            (Mode::Measure, _) => "Click to measure. Escape ends.".into(),
            (Mode::Area(_), _) if self.drawing.get().is_some() => "Click the next corner. Enter or a click on the first corner closes the area.".into(),
            (Mode::Area(_), _) => "Click the corners of the area".into(),
            (Mode::Circle(_), _) => "Click the centre, then drag the edge handle to size it".into(),
            (Mode::ReturnPoint, _) => "Click where to go after a breach".into(),
            (Mode::Add, Tab::Survey) if shape < pattern.points_needed() || (pattern.is_ring() && shape < 4) => pattern.hint().into(),
            (Mode::Add, Tab::Rally) if self.doc.borrow().content().rally.is_empty() => "Click to add a rally point".into(),
            (Mode::Add, Tab::Mission) if self.doc.borrow().mission().len() < 2 => "Click the map to add waypoints, or read the mission from a vehicle".into(),
            _ => String::new(),
        }
    }
    /// Ends the drawing of an area. One with too few corners goes away.
    pub fn finish_zone(self: &Rc<Self>) {
        let Some(i) = self.drawing.take() else { return };
        self.change(|d| d.edit("draw area", Some("zone"), |c, s| {
            if matches!(c.fence.get(i), Some(FenceZone::Polygon { vertices, .. }) if vertices.len() < 3) {
                Arc::make_mut(&mut c.fence).remove(i);
                s.fence = None;
            }
        }));
    }
    pub fn escape(self: &Rc<Self>) {
        if self.drawing.get().is_some() {
            self.finish_zone();
            self.sync();
        } else if self.mode.get() != Mode::Select {
            self.set_mode(Mode::Select);
        } else {
            self.change(|d| d.selection = Default::default());
        }
    }

    // Map --------------------------------------------------------------------------------------------------------

    pub fn map_event(self: &Rc<Self>, e: &MapEvent) {
        match e {
            MapEvent::Clicked { pos, item, modifiers } => {
                commit_pending();
                self.clicked(from_map(*pos), *item, *modifiers);
            }
            MapEvent::Activated { item: MapItem::Waypoint(_), .. } => self.editor.focus(),
            MapEvent::SecondaryClicked { pos, at, item } => {
                commit_pending();
                self.open_menu(from_map(*pos), *at, *item);
            }
            MapEvent::AddRequested { pos, .. } => {
                commit_pending();
                self.add_at(from_map(*pos));
            }
            MapEvent::ItemsMoved { moves } => self.moved(moves),
            MapEvent::VertexInserted { after, pos } => {
                let p = from_map(*pos);
                match *after {
                    MapItem::FenceVertex { fence, vertex } => self.edit_zone_on_map(fence, "add corner", |z| if let FenceZone::Polygon { vertices, .. } = z {
                        vertices.insert((vertex + 1).min(vertices.len()), p);
                    }),
                    MapItem::SurveyVertex(i) => self.change(|d| d.edit("add corner", None, |c, _| {
                        let s = Arc::make_mut(&mut c.shape);
                        s.insert((i + 1).min(s.len()), p);
                    })),
                    _ => {}
                }
            }
            MapEvent::FenceRadiusChanged { fence, radius_m } => {
                let r = radius_m.round().max(1.0);
                self.edit_zone_on_map(*fence, "resize circle", |z| if let FenceZone::Circle { radius_m, .. } = z { *radius_m = r });
            }
            MapEvent::BoxSelected { items, extend, .. } => {
                let (ways, tab) = (self.waypoints.borrow().clone(), self.tab.get());
                self.change(|d| {
                    let new = |f: &dyn Fn(&MapItem) -> Option<usize>| items.iter().filter_map(f).collect::<BTreeSet<_>>();
                    let into = |old: &mut BTreeSet<usize>, mut new: BTreeSet<usize>| if *extend { old.append(&mut new) } else { *old = new };
                    match tab {
                        Tab::Mission => into(&mut d.selection.mission, new(&|i| match i { MapItem::Waypoint(i) => ways.get(*i).copied(), _ => None })),
                        Tab::Rally => into(&mut d.selection.rally, new(&|i| match i { MapItem::Rally(i) => Some(*i), _ => None })),
                        _ => {}
                    }
                });
            }
            MapEvent::PointerMoved(p) => ui::set_text(&self.w.pointer, &p.map_or(String::new(), |p| crate::coords::format(from_map(p)))),
            MapEvent::AttributionActivated(url) => {
                gtk::UriLauncher::new(url).launch(Some(&self.ctx.window), gio::Cancellable::NONE, |_| ());
            }
            _ => {}
        }
    }

    fn edit_zone_on_map(self: &Rc<Self>, map_index: usize, label: &str, f: impl FnOnce(&mut FenceZone)) {
        let Some(i) = self.zones.borrow().get(map_index).copied() else { return };
        self.change(|d| d.edit(label, None, |c, s| {
            if let Some(z) = Arc::make_mut(&mut c.fence).get_mut(i) {
                f(z);
                s.fence = Some(i);
            }
        }));
    }

    fn clicked(self: &Rc<Self>, pos: LatLon, item: Option<MapItem>, m: Modifiers) {
        let tab = self.tab.get();
        let ours = match item {
            Some(MapItem::Waypoint(_) | MapItem::MissionLeg(_)) => tab == Tab::Mission && self.mode.get() != Mode::Measure,
            Some(MapItem::FenceVertex { .. } | MapItem::FenceCenter(_) | MapItem::FenceRadius(_)) => tab == Tab::Fence,
            Some(MapItem::Rally(_)) => tab == Tab::Rally,
            Some(MapItem::SurveyVertex(_)) => tab == Tab::Survey,
            Some(MapItem::Home) => tab == Tab::Mission && self.mode.get() != Mode::Measure && self.doc.borrow().mission().len() > 1,
            _ => false,
        };
        // A foreign item under the pointer must not swallow a point that is being added.
        if !ours && self.mode.get() != Mode::Select {
            return self.add_at(pos);
        }
        match item {
            Some(MapItem::Waypoint(i) | MapItem::MissionLeg(i)) if ours => {
                let Some(i) = self.waypoints.borrow().get(i).copied() else { return };
                self.change(|d| pick(&mut d.selection.mission, i, m));
            }
            Some(MapItem::Home) if ours => self.change(|d| d.selection.mission = BTreeSet::from([0])),
            Some(MapItem::Rally(i)) if ours => self.change(|d| pick(&mut d.selection.rally, i, m)),
            Some(MapItem::FenceVertex { fence, vertex }) if ours => {
                let zone = self.zones.borrow().get(fence).copied();
                if self.drawing.get().is_some() && self.drawing.get() == zone {
                    if vertex == 0 {
                        self.finish_zone();
                    }
                    return self.sync();
                }
                self.change(|d| d.selection.fence = zone);
            }
            Some(MapItem::FenceCenter(f) | MapItem::FenceRadius(f)) if ours => {
                let zone = self.zones.borrow().get(f).copied();
                self.change(|d| d.selection.fence = zone);
            }
            None => self.change(|d| match tab {
                // Inside a zone counts as a click on it.
                Tab::Fence => d.selection.fence = zone_at(&d.content().fence, pos),
                _ => d.selection = Default::default(),
            }),
            _ => {}
        }
    }

    fn add_at(self: &Rc<Self>, p: LatLon) {
        match (self.mode.get(), self.tab.get()) {
            (Mode::Measure, _) => {
                self.measure.borrow_mut().push(p);
                self.sync();
            }
            (Mode::Area(inclusion), _) => {
                let i = self.drawing.get();
                let n = self.change(|d| d.edit("draw area", None, |c, s| {
                    let f = Arc::make_mut(&mut c.fence);
                    match i.and_then(|i| f.get_mut(i)) {
                        Some(FenceZone::Polygon { vertices, .. }) => {
                            vertices.push(p);
                            i
                        }
                        _ => {
                            f.push(FenceZone::Polygon { inclusion, vertices: vec![p] });
                            s.fence = Some(f.len() - 1);
                            s.fence
                        }
                    }
                }));
                self.drawing.set(n);
                self.sync();
            }
            (Mode::Circle(inclusion), _) => {
                self.change(|d| d.edit("add circle", None, |c, s| {
                    let f = Arc::make_mut(&mut c.fence);
                    f.push(FenceZone::Circle { inclusion, center: p, radius_m: 100.0 });
                    s.fence = Some(f.len() - 1);
                }));
                self.set_mode(Mode::Select);
            }
            (Mode::ReturnPoint, _) => {
                self.set_return_point(p);
                self.set_mode(Mode::Select);
            }
            (_, Tab::Rally) => self.add_rally(p),
            (_, Tab::Survey) => self.change(|d| {
                let centre = d.content().survey.pattern.is_centre();
                d.edit("draw survey", None, |c, _| {
                    let s = Arc::make_mut(&mut c.shape);
                    if centre {
                        s.clear();
                    }
                    s.push(p);
                });
            }),
            _ => {
                // On a leg: between its two ends.
                let px = self.map.viewport().project(to_map(p));
                let leg = match self.map.item_at(px) {
                    Some(MapItem::MissionLeg(i)) => self.waypoints.borrow().get(i).copied(),
                    _ => None,
                };
                self.insert(NAV_WAYPOINT, Some(p), leg);
            }
        }
    }
    pub fn add_rally(self: &Rc<Self>, p: LatLon) {
        let def = self.defaults();
        self.change(|d| d.edit("add rally point", None, |c, s| {
            let r = Arc::make_mut(&mut c.rally);
            r.push(model::rally_point(p, def));
            typhon_plan::renumber(r, 0);
            s.rally = BTreeSet::from([r.len() - 1]);
        }));
    }
    pub fn set_return_point(self: &Rc<Self>, p: LatLon) {
        self.change(|d| d.edit("set return point", None, |c, s| {
            let f = Arc::make_mut(&mut c.fence);
            let i = f.iter().position(|z| matches!(z, FenceZone::ReturnPoint(_)));
            match i {
                Some(i) => f[i] = FenceZone::ReturnPoint(p),
                None => f.push(FenceZone::ReturnPoint(p)),
            }
            s.fence = i.or(Some(f.len() - 1));
        }));
    }

    fn moved(self: &Rc<Self>, moves: &[(MapItem, tm::LatLon)]) {
        commit_pending();
        let (ways, zones) = (self.waypoints.borrow().clone(), self.zones.borrow().clone());
        let corridor = self.showing_corridor();
        let mut home = None;
        let mut places = false;
        self.change(|d| d.edit(if moves.len() > 1 { "move items" } else { "move item" }, None, |c, s| {
            for (item, to) in moves {
                let to = from_map(*to);
                match *item {
                    MapItem::Waypoint(i) => {
                        let Some(i) = ways.get(i).copied() else { continue };
                        if let Some(m) = Arc::make_mut(&mut c.mission).get_mut(i) {
                            m.set_position(to);
                            if moves.len() == 1 {
                                s.mission = BTreeSet::from([i]);
                            }
                        }
                    }
                    MapItem::Home => home = Some(to),
                    MapItem::FenceVertex { fence, vertex } => {
                        let Some(i) = zones.get(fence).copied() else { continue };
                        if let Some(FenceZone::Polygon { vertices, .. }) = Arc::make_mut(&mut c.fence).get_mut(i) {
                            if let Some(v) = vertices.get_mut(vertex) {
                                *v = to;
                            }
                        }
                        s.fence = Some(i);
                    }
                    MapItem::FenceCenter(f) => {
                        let Some(i) = zones.get(f).copied() else { continue };
                        if let Some(FenceZone::Circle { center, .. }) = Arc::make_mut(&mut c.fence).get_mut(i) {
                            *center = to;
                        }
                        s.fence = Some(i);
                    }
                    MapItem::Rally(i) => {
                        if let Some(r) = Arc::make_mut(&mut c.rally).get_mut(i) {
                            r.set_position(to);
                        }
                        if moves.len() == 1 {
                            s.rally = BTreeSet::from([i]);
                        }
                    }
                    MapItem::SurveyVertex(i) => {
                        if let Some(v) = Arc::make_mut(&mut c.shape).get_mut(i) {
                            *v = to;
                        }
                    }
                    MapItem::MeasurePoint(i) if corridor => {
                        if let Some(v) = Arc::make_mut(&mut c.shape).get_mut(i) {
                            *v = to;
                        }
                    }
                    MapItem::MeasurePoint(i) => {
                        if let Some(v) = self.measure.borrow_mut().get_mut(i) {
                            *v = to;
                        }
                    }
                    MapItem::UserPoint(RETURN_ID) => {
                        for z in Arc::make_mut(&mut c.fence) {
                            if let FenceZone::ReturnPoint(p) = z {
                                *p = to;
                            }
                        }
                    }
                    MapItem::UserPoint(CENTRE_ID) => {
                        if let Some(v) = Arc::make_mut(&mut c.shape).first_mut() {
                            *v = to;
                        }
                    }
                    MapItem::UserPoint(i) => {
                        if let Some(p) = self.places.borrow_mut().get_mut(i as usize) {
                            p.pos = to;
                            places = true;
                        }
                    }
                    _ => {}
                }
            }
        }));
        if places {
            self.save_places();
        }
        if let Some(h) = home {
            self.set_home(h, None);
        }
    }
    pub fn save_places(self: &Rc<Self>) {
        let text = serde_json::to_string(&*self.places.borrow()).unwrap_or_default();
        self.ctx.save_config(|c| _ = c.extra.insert("plan.places".into(), text));
        self.sync();
    }

    /// Mission item shown as a waypoint of the map.
    pub fn item_of(&self, waypoint: usize) -> Option<usize> {
        self.waypoints.borrow().get(waypoint).copied()
    }
    pub fn zone_of(&self, fence: usize) -> Option<usize> {
        self.zones.borrow().get(fence).copied()
    }

    fn vehicle_state(self: &Rc<Self>, s: Option<&VehicleState>) {
        let id = s.map(|s| s.id);
        if self.vehicle_seen.replace(id) != id {
            self.doc.borrow_mut().forget_vehicle();
            self.sync();
        }
        let Some(s) = s else {
            if let Some(v) = self.vehicle_drawn.take() {
                self.map.remove_vehicle(v);
            }
            return;
        };
        if let Some(h) = s.home.filter(|_| self.doc.borrow().content().home().is_none()) {
            self.change(|d| d.set_home_quietly(LatLon::new(h.0, h.1), h.2));
        }
        if let (Some(lat), Some(lon)) = (s.lat, s.lon) {
            let id = u32::from(s.id.sys) << 8 | u32::from(s.id.comp);
            let kind = match s.class {
                VehicleClass::Plane => tm::VehicleKind::Plane,
                VehicleClass::Rover => tm::VehicleKind::Rover,
                VehicleClass::Sub => tm::VehicleKind::Sub,
                _ => tm::VehicleKind::Copter,
            };
            let mut v = tm::Vehicle::new(id, tm::LatLon::new(lat, lon), kind);
            v.heading_deg = s.heading.map(f64::from);
            v.stale = s.link_lost();
            v.selected = true;
            if let Some(old) = self.vehicle_drawn.replace(Some(id)).filter(|o| *o != id) {
                self.map.remove_vehicle(old);
            }
            self.map.update_vehicle(v);
            if !self.placed_view.replace(true) && self.doc.borrow().content().is_empty() && (lat, lon) != (0.0, 0.0) {
                self.map.set_view(tm::LatLon::new(lat, lon), 16.5);
            }
        }
        // Progress is shown only when the vehicle flies what is on the screen.
        let current = s.wp_current.filter(|_| self.doc.borrow().matches_vehicle(PlanKind::Mission) == Some(true));
        if self.current.replace(current.map(usize::from)) != current.map(usize::from) {
            self.sync_map();
        }
    }

    // Keeping the views in step ----------------------------------------------------------------------------------

    pub fn sync(self: &Rc<Self>) {
        let (rev, selection) = (self.doc.borrow().revision(), self.doc.borrow().selection.clone());
        let changed = self.seen_revision.replace(rev) != rev;
        let selected = self.seen_selection.replace(selection.clone()) != selection;
        if changed {
            self.sync_rows();
        }
        self.sync_map();
        if changed || selected {
            self.table.set_selected(&selection.mission, selected);
            self.profile.set_selected(selection.mission.last().copied());
        }
        self.editor.sync(self);
        match self.tab.get() {
            Tab::Fence => self.fence_panel.sync(self),
            Tab::Rally => self.rally_panel.sync(self),
            Tab::Survey => self.survey_panel.sync(self),
            Tab::Mission => {}
        }
        self.sync_bar();
        if changed {
            self.analyse();
            self.autosave_later();
        }
        self.sync_survey();
    }

    fn sync_rows(&self) {
        let d = self.doc.borrow();
        let (items, report) = (d.mission(), self.report.borrow());
        let dist = model::distances(items, self.vehicle());
        let mut rows: Vec<RowText> = items.iter().zip(&dist).enumerate().map(|(i, (m, d))| RowText {
            number: if i == 0 { "Home".into() } else { i.to_string() },
            command: if i == 0 { if m.location().is_some() { "Start position".into() } else { "Not set".into() } } else { summary(m, self.vehicle()) },
            altitude: altitude_text(m, i == 0),
            distance: d.map_or(String::new(), pattern::meters),
            problem: String::new(),
            error: false,
            minor: i == 0 || !commands::is_nav(m.command),
        }).collect();
        for (_, issue) in report.issues.iter().filter(|(k, i)| *k == PlanKind::Mission && i.severity >= Severity::Warning) {
            let Some(r) = issue.item.and_then(|i| rows.get_mut(i)) else { continue };
            if !r.problem.is_empty() {
                r.problem.push('\n');
            }
            r.problem.push_str(&issue.message);
            r.error |= issue.severity == Severity::Error;
        }
        self.table.set_rows(rows);
    }

    pub fn showing_corridor(&self) -> bool {
        self.tab.get() == Tab::Survey && self.mode.get() != Mode::Measure && self.doc.borrow().content().survey.pattern == Pattern::Corridor
    }

    fn sync_map(&self) {
        let d = self.doc.borrow();
        let (c, tab) = (d.content(), self.tab.get());
        self.map.set_editable(tm::Editable {
            mission: tab == Tab::Mission, home: tab == Tab::Mission, fence: tab == Tab::Fence, rally: tab == Tab::Rally, survey: tab == Tab::Survey,
            measure: self.showing_corridor() || self.mode.get() == Mode::Measure, guided: false, user_points: true,
        });
        let vehicle = self.vehicle();
        let mut ways = Vec::with_capacity(c.mission.len());
        let mut mission = tm::Mission { link_home: true, ..Default::default() };
        for (i, m) in c.mission.iter().enumerate().skip(1) {
            let Some(p) = m.location() else { continue };
            ways.push(i);
            mission.waypoints.push(tm::Waypoint { pos: to_map(p), label: i.to_string(), kind: kind_on_map(m, vehicle), selected: tab == Tab::Mission && d.selection.mission.contains(&i) });
        }
        mission.current = self.current.get().and_then(|c| ways.iter().position(|i| *i == c));
        *self.waypoints.borrow_mut() = ways;
        self.map.set_mission(mission);
        self.map.set_home(c.home().map(to_map));

        let mut zones = vec![];
        let mut fences = vec![];
        for (i, z) in c.fence.iter().enumerate() {
            let (shape, inclusion) = match z {
                FenceZone::Polygon { inclusion, vertices } => (tm::FenceShape::Polygon(all_to_map(vertices)), *inclusion),
                FenceZone::Circle { inclusion, center, radius_m } => (tm::FenceShape::Circle { center: to_map(*center), radius_m: *radius_m }, *inclusion),
                FenceZone::ReturnPoint(_) => continue,
            };
            zones.push(i);
            fences.push(tm::Fence { shape, inclusion, selected: tab == Tab::Fence && d.selection.fence == Some(i) });
        }
        *self.zones.borrow_mut() = zones;
        self.map.set_fences(fences);
        self.map.set_rally_points(c.rally.iter().enumerate().map(|(i, r)| tm::RallyPoint { pos: to_map(r.position()), selected: tab == Tab::Rally && d.selection.rally.contains(&i) }).collect());

        // Imported outlines share the survey layer: the map has no layer of its own for them.
        let mut survey = tm::Survey::default();
        for s in self.imported.borrow().iter() {
            match &s.geometry {
                Geometry::Polygon { outer, holes } => for r in std::iter::once(outer).chain(holes) {
                    survey.lines.push(r.iter().chain(r.first()).copied().map(to_map).collect());
                },
                Geometry::Line(l) => survey.lines.push(l.iter().map(|p| to_map(p.position)).collect()),
                Geometry::Point(_) => {}
            }
        }
        let mut points: Vec<tm::UserPoint> = vec![];
        let mut point = |id: u64, p: LatLon, label: &str, color: tm::Color| points.push(tm::UserPoint { id, pos: to_map(p), label: label.into(), color, selected: false });
        if tab == Tab::Survey {
            if let Ok(g) = &*self.preview.borrow() {
                survey.lines.extend(g.lines.iter().map(|l| all_to_map(l)));
            }
            if c.survey.pattern.is_ring() {
                survey.polygon = all_to_map(&c.shape);
            } else if let Some(p) = c.shape.first().filter(|_| c.survey.pattern.is_centre()) {
                point(CENTRE_ID, *p, "Centre", tm::overlay::ACCENT);
            }
        }
        self.map.set_survey((survey != tm::Survey::default()).then_some(survey));
        for z in c.fence.iter() {
            if let FenceZone::ReturnPoint(p) = z {
                point(RETURN_ID, *p, "Fence return", tm::overlay::OK);
            }
        }
        for (i, p) in self.places.borrow().iter().enumerate() {
            point(i as u64, p.pos, &p.name, tm::overlay::GUIDED);
        }
        for (i, s) in self.imported.borrow().iter().enumerate() {
            if let Geometry::Point(p) = &s.geometry {
                // Far from the ids of places, so that these do not react to clicks.
                point(1 << 32 | i as u64, p.position, s.name.as_deref().unwrap_or("Point"), tm::overlay::DIM);
            }
        }
        self.map.set_user_points(points);
        self.map.set_measure(if self.showing_corridor() { all_to_map(&c.shape) } else { all_to_map(&self.measure.borrow()) });
    }

    pub fn sync_bar(self: &Rc<Self>) {
        let d = self.doc.borrow();
        let set_tip = |b: &gtk::Button, on: Option<&str>, what: &str| {
            b.set_sensitive(on.is_some());
            b.set_tooltip_text(Some(&on.map_or(format!("Nothing to {}", what.to_lowercase()), |l| format!("{what} {l}"))));
        };
        set_tip(&self.w.undo, d.undo_label(), "Undo");
        set_tip(&self.w.redo, d.redo_label(), "Redo");
        let kind = self.tab.get().kind();
        let connected = self.ctx.state().is_some();
        for (b, what) in [(&self.w.read, "Read"), (&self.w.write, "Write")] {
            b.set_sensitive(connected);
            b.set_tooltip_text(Some(&if connected { format!("{what} the {} {} the vehicle", model::kind_name(kind), if what == "Read" { "from" } else { "to" }) } else { "Connect a vehicle first".into() }));
        }
        let pending: Vec<&str> = model::KINDS.iter().filter(|k| d.not_uploaded(**k)).map(|k| model::kind_name(*k)).collect();
        let here = d.not_uploaded(kind);
        if here && connected { self.w.write.add_css_class("suggested-action") } else { self.w.write.remove_css_class("suggested-action") }
        let unsaved = d.unsaved() && !d.content().is_empty();
        let name = self.file.borrow().as_ref().and_then(|f| f.file_name()).map(|n| n.to_string_lossy().into_owned());
        let mut t = vec![match (&name, unsaved) {
            (Some(n), true) => format!("{n}, unsaved changes"),
            (Some(n), false) => n.clone(),
            (None, true) => "Not saved".into(),
            (None, false) => "Empty plan".into(),
        }];
        if connected && !pending.is_empty() {
            t.push(format!("Not on the vehicle: {}", pending.join(", ")));
        } else if connected && d.matches_vehicle(kind) == Some(true) {
            t.push("Same as on the vehicle".into());
        }
        let t = t.join(" · ");
        ui::set_text(&self.w.state, &t);
        self.w.state.set_tooltip_text(Some(&t));
        ui::set_level(&self.w.state, if unsaved || (connected && !pending.is_empty()) { "warn" } else { "dim" });
        let hint = { drop(d); self.hint() };
        ui::set_text(&self.w.hint, &hint);
        self.w.hint.set_visible(!hint.is_empty());
        self.default_altitude.set(f64::from(self.prefs.borrow().altitude));
        self.default_frame.set(FRAMES.iter().position(|f| *f == self.prefs.borrow().frame));
        self.vehicle_choice.set(Some(self.vehicle() as usize));
        self.vehicle_choice.widget.set_sensitive(!connected);
    }

    pub fn analysis_input(&self) -> analysis::Input {
        let (d, p) = (self.doc.borrow(), self.prefs.borrow());
        let c = d.content();
        let fence_union = self.ctx.vehicle().and_then(|v| v.param("FENCE_OPTIONS")).is_some_and(|p| p.value as u32 & 2 != 0);
        analysis::Input {
            revision: d.revision(), mission: c.mission.clone(), fence: c.fence.clone(), rally: c.rally.clone(), vehicle: self.vehicle(),
            speeds: Speeds { cruise_ms: p.speed, climb_ms: p.climb, descent_ms: p.descent }, min_clearance_m: p.clearance, fence_union,
            terrain: self.terrain.borrow().clone(),
        }
    }
    pub fn analyse(self: &Rc<Self>) {
        let w = Rc::downgrade(self);
        self.analysis.submit(&self.ctx, self.analysis_input(), move |r| if let Some(p) = w.upgrade() { p.analysed(r) });
    }
    fn analysed(self: &Rc<Self>, r: Report) {
        if r.revision != self.doc.borrow().revision() {
            return;
        }
        self.fetch_terrain(&r.missing);
        let note = if r.missing.is_empty() { String::new() } else { self.terrain_note.borrow().clone() };
        self.profile.set(r.profile.clone(), r.marks.clone(), self.prefs.borrow().clearance, note);
        let s = &r.stats;
        let n = self.doc.borrow().mission().len() - 1;
        let mut t = match n { 0 => "No items".into(), 1 => "1 item".into(), n => format!("{n} items") };
        if s.distance_m > 0.5 {
            t += &format!(" · {} · {}{}", pattern::meters(s.distance_m), pattern::minutes(s.time_s), if s.endless { " and on" } else { "" });
        }
        if let Some(d) = s.max_distance_from_home_m.filter(|d| *d > 0.5) {
            t += &format!(" · up to {} from home", pattern::meters(d));
        }
        ui::set_text(&self.w.summary, &t);
        self.w.summary.set_tooltip_text(Some(&t));
        *self.report.borrow_mut() = r;
        self.sync_rows();
        crate::layout::fill_issues(self);
        self.editor.sync(self);
    }
    fn fetch_terrain(self: &Rc<Self>, missing: &[LatLon]) {
        let wait = self.terrain_retry.get().is_some_and(|t| t.elapsed().as_secs() < 30);
        if missing.is_empty() || self.fetching.get() || wait {
            return;
        }
        if self.ctx.config.borrow().offline {
            *self.terrain_note.borrow_mut() = "No terrain data here (offline)".into();
            return;
        }
        *self.terrain_note.borrow_mut() = "Downloading terrain data…".into();
        self.fetching.set(true);
        let (t, points, w) = (self.terrain.borrow().clone(), missing.to_vec(), Rc::downgrade(self));
        self.ctx.run(move || std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| t.prefetch(&points).map_err(|e| e.to_string()))).unwrap_or_else(|_| Err("internal error".into())), move |_, r| {
            let Some(p) = w.upgrade() else { return };
            p.fetching.set(false);
            if let Err(e) = r {
                eprintln!("typhon: terrain: {e}");
                p.terrain_retry.set(Some(std::time::Instant::now()));
                *p.terrain_note.borrow_mut() = "Terrain data could not be downloaded".into();
            }
            p.analyse();
        });
    }

    fn sync_survey(self: &Rc<Self>) {
        if self.tab.get() != Tab::Survey {
            return;
        }
        let input: SurveyInput = { let d = self.doc.borrow(); let c = d.content(); (c.survey.clone(), c.shape.clone(), c.home()) };
        if self.survey_seen.borrow().as_ref() == Some(&input) {
            return;
        }
        let text = serde_json::to_string(&input.0).unwrap_or_default();
        if self.survey_seen.borrow().as_ref().is_some_and(|s| s.0 != input.0) {
            self.ctx.save_config(|c| _ = c.extra.insert("plan.survey".into(), text));
        }
        *self.survey_seen.borrow_mut() = Some(input.clone());
        let w = Rc::downgrade(self);
        self.survey_job.submit(&self.ctx, input, move |g| if let Some(p) = w.upgrade() {
            *p.preview.borrow_mut() = g;
            p.survey_panel.sync(&p);
            p.sync_map();
        });
    }
    /// Puts the generated pattern into the mission.
    pub fn accept_survey(self: &Rc<Self>) {
        commit_pending();
        // Generated again, so that it never lags behind the settings.
        let (settings, shape, home, empty) = { let d = self.doc.borrow(); let c = d.content(); (c.survey.clone(), c.shape.clone(), c.home(), c.mission.len() < 2) };
        let first = shape.first().copied();
        let (w, flies) = (Rc::downgrade(self), self.flies());
        self.ctx.run(move || pattern::generate(&settings, &shape, home).map(|g| pattern::block(&g, &settings, empty, flies)), move |c, r| {
            let Some(p) = w.upgrade() else { return };
            match r {
                Ok(items) => {
                    let n = items.len();
                    p.ensure_home(first);
                    p.change(|d| {
                        let at = d.insertion_index();
                        d.insert_mission("insert survey", at, items);
                        d.selection.mission = (at..at + n).collect();
                    });
                    p.set_tab(Tab::Mission);
                    p.set_mode(Mode::Select);
                    c.toast(&format!("{n} items added to the mission. They are selected."));
                }
                Err(e) => c.error(&e),
            }
        });
    }

    fn autosave_later(self: &Rc<Self>) {
        if self.saving_soon.replace(true) {
            return;
        }
        let w = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(1500), move || {
            let Some(p) = w.upgrade() else { return };
            p.saving_soon.set(false);
            let d = p.doc.borrow();
            let (c, a, file) = (d.content().clone(), p.autosave.clone(), p.file.borrow().clone());
            let keep = (d.unsaved() && !c.is_empty()) || !c.shape.is_empty();
            p.ctx.run(move || if keep { a.write(&c, file.as_deref()) } else { a.clear(); Ok(()) }, |c, r| if let Err(e) = r { c.error(&format!("The plan is not backed up: {e}")) });
        });
    }
}

fn pick(s: &mut BTreeSet<usize>, i: usize, m: Modifiers) {
    if m.ctrl {
        if !s.remove(&i) {
            s.insert(i);
        }
    } else if let Some(from) = s.first().copied().filter(|_| m.shift) {
        *s = (from.min(i)..=from.max(i)).collect();
    } else {
        *s = BTreeSet::from([i]);
    }
}

/// The smallest zone around a point.
fn zone_at(zones: &[FenceZone], p: LatLon) -> Option<usize> {
    let size = |z: &FenceZone| match z {
        FenceZone::Polygon { vertices, .. } if typhon_plan::geo::point_in_polygon(p, vertices) => Some(typhon_plan::geo::polygon_area(vertices)),
        FenceZone::Circle { center, radius_m, .. } if center.distance_to(p) <= *radius_m => Some(std::f64::consts::PI * radius_m * radius_m),
        _ => None,
    };
    zones.iter().enumerate().filter_map(|(i, z)| Some((i, size(z)?))).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(i, _)| i)
}

fn kind_on_map(m: &MissionItem, v: Vehicle) -> tm::WaypointKind {
    use commands::*;
    // Copters circle only for "turns"; planes and boats on every loiter.
    let radius = |r: f32| (r != 0.0).then_some(f64::from(r.abs()));
    match m.command {
        NAV_TAKEOFF | NAV_VTOL_TAKEOFF => tm::WaypointKind::Takeoff,
        NAV_LAND | NAV_VTOL_LAND | NAV_PAYLOAD_PLACE => tm::WaypointKind::Land,
        NAV_LOITER_TURNS => tm::WaypointKind::Loiter { radius_m: radius(m.params[2]), clockwise: m.params[2] >= 0.0 },
        NAV_LOITER_UNLIM if v == Vehicle::Plane => tm::WaypointKind::Loiter { radius_m: radius(m.params[2]), clockwise: m.params[2] >= 0.0 },
        NAV_LOITER_TO_ALT if v == Vehicle::Plane => tm::WaypointKind::Loiter { radius_m: radius(m.params[1]), clockwise: m.params[1] >= 0.0 },
        NAV_LOITER_TIME | NAV_LOITER_UNLIM | NAV_LOITER_TO_ALT => tm::WaypointKind::Loiter { radius_m: None, clockwise: true },
        c if !is_nav(c) => tm::WaypointKind::Roi,
        _ => tm::WaypointKind::Nav,
    }
}

/// "Loiter time 10 s", "Jump to 3, 2 times".
pub fn summary(m: &MissionItem, v: Vehicle) -> String {
    let Some(info) = commands::info(m.command) else { return format!("Command {}", m.command) };
    if m.command == commands::DO_JUMP {
        let n = m.params[1];
        return format!("Jump to {:.0}, {}", m.params[0], if n < 0.0 { "forever".into() } else if n == 1.0 { "once".into() } else { format!("{n:.0} times") });
    }
    let value = (0..4).filter_map(|n| Some((info.field(n, v)?, m.params[n]))).find_map(|(f, p)| {
        if let Some(c) = f.choices.iter().find(|c| c.0 as f32 == p) {
            return (!commands::is_nav(m.command) && f.choices.len() < 4 && m.command != commands::DO_CHANGE_SPEED).then(|| c.1.to_lowercase());
        }
        (p != 0.0 && p.is_finite()).then(|| format!("{} {}", (p * 100.0).round() / 100.0, f.units).trim().to_string())
    });
    match value {
        Some(t) => format!("{} {t}", info.title),
        None => info.title.into(),
    }
}
fn altitude_text(m: &MissionItem, home: bool) -> String {
    let Some(f) = AltitudeFrame::from_mav(m.frame).filter(|_| commands::has_location(m.command, m.frame)) else { return String::new() };
    if home && m.location().is_none() {
        return String::new();
    }
    let z = (m.z * 10.0).round() / 10.0;
    match f {
        AltitudeFrame::Relative => format!("{z} m"),
        AltitudeFrame::Absolute => format!("{z} m sea"),
        AltitudeFrame::Terrain => format!("{z} m gnd"),
    }
}

fn terrain(ctx: &Ctx) -> Arc<Terrain> {
    let c = ctx.config.borrow();
    let dir = typhon_plan::terrain::default_cache_dir().unwrap_or_else(|| std::env::temp_dir().join("typhon-terrain"));
    Arc::new(if c.offline { Terrain::new(dir, Offline) } else { Terrain::new(dir, HttpSource::with_options("https://terrain.ardupilot.org", &c.user_agent, Resolution::Srtm3)) })
}

pub const SOURCES: [(&str, &str); 5] = [
    ("osm", "OpenStreetMap"), ("mapbox-satellite", "Mapbox satellite"), ("mapbox-hybrid", "Mapbox satellite with roads"), ("esri", "Esri imagery"), ("custom", "Custom server"),
];
pub fn map_source(c: &typhon_core::config::Config) -> Result<tm::TileSource, String> {
    let token = || match c.mapbox_token.trim() {
        "" => Err("Mapbox maps need an access token in the settings".to_string()),
        t => Ok(tm::Secret::new(t)),
    };
    Ok(match c.map_source.as_str() {
        "mapbox-satellite" => tm::TileSource::mapbox(tm::MapboxStyle::Satellite, token()?),
        "mapbox-hybrid" => tm::TileSource::mapbox(tm::MapboxStyle::SatelliteStreets, token()?),
        "esri" => tm::TileSource::esri_world_imagery(),
        "custom" => {
            let s = tm::TileSource::xyz("Custom map", &c.map_url_template, "").map_err(|e| e.to_string())?;
            if c.map_url_template.contains("{token}") { s.with_token(tm::Secret::new(c.mapbox_token.trim())) } else { s }
        }
        _ => tm::TileSource::openstreetmap(),
    })
}
