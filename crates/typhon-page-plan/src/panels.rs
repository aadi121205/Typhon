//! What stands beside the map: the item editor, fence zones, rally points and survey settings.
use crate::fields::{Check, Choice, Form, NumField, RowWidgets};
use crate::model::{change_command, kind_name};
use crate::pattern::{CameraChoice, Corner, Pattern, Settings};
use crate::plan::{PlanPage, Tab, Weakly, FRAMES};
use gtk::prelude::*;
use gtk4 as gtk;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use typhon_core::{VehicleClass, VehicleId};
use typhon_plan::commands::{self, AltitudeFrame, CommandKind, Vehicle};
use typhon_plan::fence::FenceZone;
use typhon_plan::survey::CAMERAS;
use typhon_plan::validate::Severity;
use typhon_plan::{edit, geo, LatLon, MissionItem, PlanKind};
use typhon_ui::ui;

/// Whether a survey setting applies.
type When = fn(&Settings) -> bool;
/// What a button of the bulk editor does with the number beside it.
type BulkAction = Box<dyn Fn(&Rc<PlanPage>, f64)>;

fn scroller(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    ui::margins(child, 10);
    let s = ui::scroll(child);
    s.set_min_content_height(120);
    s
}
fn empty(b: &gtk::Box) {
    while let Some(x) = b.first_child() {
        b.remove(&x);
    }
}
fn frame_index(f: Option<AltitudeFrame>) -> Option<usize> {
    f.and_then(|f| FRAMES.iter().position(|x| *x == f))
}

// Item editor ----------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Shown {
    Nothing,
    Empty,
    Bulk,
    Home,
    Item(u16, Vehicle),
}

type Load = Box<dyn Fn(&MissionItem)>;

pub struct Editor {
    pub root: gtk::ScrolledWindow,
    body: gtk::Box,
    shown: Cell<Shown>,
    title: gtk::Label,
    problems: gtk::Label,
    load: RefCell<Vec<Load>>,
    first: RefCell<Option<NumField>>,
    me: Weak<PlanPage>,
}

impl Editor {
    pub fn new(w: &Weak<PlanPage>) -> Self {
        let body = ui::vbox(6);
        let title = ui::label("", &["heading"]);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        Self { root: scroller(&body), body, shown: Cell::new(Shown::Nothing), title, problems: ui::wrapped("", &[]), load: RefCell::default(), first: RefCell::default(), me: w.clone() }
    }
    /// Puts the cursor into the first field.
    pub fn focus(&self) {
        if let Some(f) = &*self.first.borrow() {
            f.widget().grab_focus();
        }
    }
    /// The number fields and what they are for, for tests.
    pub fn entries(&self) -> Vec<(String, gtk::Entry)> {
        let mut out = vec![];
        let mut c = self.body.first_child();
        while let Some(x) = c {
            if let Some(g) = x.downcast_ref::<gtk::Grid>() {
                for row in 0..20 {
                    if let (Some(l), Some(e)) = (g.child_at(0, row).and_downcast::<gtk::Label>(), g.child_at(1, row).and_downcast::<gtk::Entry>()) {
                        out.push((l.text().into(), e));
                    }
                }
            }
            c = x.next_sibling();
        }
        out
    }

    pub fn sync(&self, p: &Rc<PlanPage>) {
        // No borrow may be held while widgets change: they can commit what is being typed.
        let (mission, picked) = { let d = p.doc.borrow(); (d.content().mission.clone(), d.selection.mission.clone()) };
        let one = (picked.len() == 1).then(|| picked.first().copied()).flatten().and_then(|i| Some((i, mission.get(i)?)));
        let want = match one {
            Some((0, _)) => Shown::Home,
            Some((_, m)) => Shown::Item(m.command, p.vehicle()),
            None if mission.len() < 2 => Shown::Empty,
            None => Shown::Bulk,
        };
        if self.shown.replace(want) != want {
            crate::fields::commit_pending();
            self.load.borrow_mut().clear();
            self.first.take();
            empty(&self.body);
            match want {
                Shown::Home => self.build_home(),
                Shown::Item(c, v) => self.build_item(c, v),
                Shown::Bulk => self.build_bulk(),
                Shown::Empty | Shown::Nothing => self.build_empty(p),
            }
        }
        match one {
            Some((i, m)) => {
                ui::set_text(&self.title, &if i == 0 { "Home".to_string() } else { format!("Item {i}") });
                self.load.borrow().iter().for_each(|l| l(m));
                let r = p.report.borrow();
                let of = || r.issues.iter().filter(|(k, x)| *k == PlanKind::Mission && x.item == Some(i) && x.severity >= Severity::Warning).map(|(_, x)| x);
                ui::set_text(&self.problems, &of().map(|x| x.message.clone()).collect::<Vec<_>>().join("\n"));
                ui::set_level(&self.problems, if of().any(|x| x.severity == Severity::Error) { "danger" } else { "warn" });
                self.problems.set_visible(of().next().is_some());
            }
            None => {
                let n = mission.len() - 1;
                ui::set_text(&self.title, &match picked.iter().filter(|i| **i > 0).count() { 0 if n == 1 => "The only item".into(), 0 => format!("All {n} items"), k => format!("{k} items selected") });
            }
        }
    }

    fn build_empty(&self, p: &Rc<PlanPage>) {
        let b = ui::vbox(8);
        b.append(&ui::label("No mission items", &["heading"]));
        b.append(&ui::wrapped("Click the map to add waypoints. You can also read the mission from the vehicle, open a file, or drop one here.", &["dim"]));
        let w = Rc::downgrade(p);
        b.append(&ui::button("Open a plan…", &[], { let f = w.on(|p| p.open_dialog(false)); move |_| f() }));
        self.body.append(&b);
    }

    fn change_field(w: &Weak<PlanPage>, label: &str, set: impl Fn(&mut MissionItem, f64) + 'static) -> Box<dyn Fn(f64)> {
        let label = label.to_lowercase();
        w.on1(move |p, v| p.change(|d| d.edit(&format!("change {label}"), Some(&label), |c, s| {
            if let Some(m) = s.mission.first().and_then(|i| Arc::make_mut(&mut c.mission).get_mut(*i)) {
                set(m, v);
            }
        })))
    }
    #[allow(clippy::too_many_arguments)]
    fn number(&self, f: &Form, label: &str, unit: &str, tip: &str, n: NumField, get: impl Fn(&MissionItem) -> f64 + 'static, set: impl Fn(&mut MissionItem, f64) + 'static) {
        n.connect(Self::change_field(&self.me, label, set));
        f.row(label, unit, tip, n.widget());
        if self.first.borrow().is_none() {
            *self.first.borrow_mut() = Some(n.clone());
        }
        self.load.borrow_mut().push(Box::new(move |m| n.set(get(m))));
    }
    fn position(&self, f: &Form) {
        fn degrees(v: i32) -> f64 {
            f64::from(v) / 1e7
        }
        let e7 = |v: f64| (v * 1e7).round() as i32;
        self.number(f, "Latitude", "°", "Decimal degrees, or degrees minutes seconds", NumField::angle(90.0), |m| degrees(m.x), move |m, v| m.x = e7(v));
        self.number(f, "Longitude", "°", "Decimal degrees, or degrees minutes seconds", NumField::angle(180.0), |m| degrees(m.y), move |m, v| m.y = e7(v));
    }

    fn build_home(&self) {
        self.body.append(&self.title);
        self.body.append(&ui::wrapped("Where the vehicle starts. Altitudes above home are measured from here. The vehicle sets its own home when it arms.", &["dim"]));
        self.body.append(&self.problems);
        let f = Form::default();
        self.position(&f);
        self.number(&f, "Altitude", "m above sea", "Ground height above mean sea level", NumField::new(1, (-500.0, 9000.0), 1.0), |m| m.z.into(), |m, v| m.z = v as f32);
        self.body.append(&f.grid);
        let row = ui::hbox(8);
        let w = &self.me;
        row.append(&ui::button("Ground altitude", &[], { let f = w.on(|p| p.home_altitude_from_terrain()); move |_| f() }));
        row.append(&ui::button("Use the vehicle's home", &[], { let f = w.on(|p| match p.ctx.state().and_then(|s| s.home) {
            Some((lat, lon, alt)) => p.set_home(LatLon::new(lat, lon), Some(alt)),
            None => p.ctx.error("The vehicle has not reported a home position"),
        }); move |_| f() }));
        self.body.append(&row);
    }

    fn build_item(&self, command: u16, vehicle: Vehicle) {
        self.body.append(&self.title);
        // The commands of this vehicle, navigation first, plus the current one whatever it is.
        let mut list: Vec<(u16, String)> = commands::for_vehicle(vehicle).map(|c| (c.id, c.title.to_string())).collect();
        if !list.iter().any(|c| c.0 == command) {
            list.push((command, commands::info(command).map_or(format!("Command {command}"), |c| c.title.into())));
        }
        list.sort_by_key(|(c, t)| (commands::info(*c).map_or(9, |i| match i.kind { CommandKind::Nav => 0, CommandKind::Do => 1, _ => 2 }), t.clone()));
        let names: Vec<&str> = list.iter().map(|c| c.1.as_str()).collect();
        let ids: Vec<u16> = list.iter().map(|c| c.0).collect();
        let at = ids.iter().position(|c| *c == command);
        let pick = Choice::new(&names, self.me.on1(move |p, i: usize| {
            let Some(c) = ids.get(i).copied() else { return };
            let def = p.defaults();
            p.change(|d| d.edit("change command", None, |k, s| if let Some(m) = s.mission.first().and_then(|i| Arc::make_mut(&mut k.mission).get_mut(*i)) { change_command(m, c, def) }));
        })).searchable();
        pick.set(at);
        let f = Form::default();
        let info = commands::info(command);
        f.row("Command", "", info.map_or("", |i| i.name), &pick.widget);
        self.body.append(&f.grid);
        if let Some(i) = info.filter(|i| !i.description.is_empty()) {
            self.body.append(&ui::wrapped(i.description, &["dim"]));
        }
        self.body.append(&self.problems);
        let f = Form::default();
        let located = info.is_none_or(|i| i.has_location);
        if located {
            self.number(&f, "Altitude", "m", "Measured from what is chosen below", NumField::new(1, (-1000.0, 80_000.0), 5.0), |m| m.z.into(), |m, v| m.z = v as f32);
            let frame = Choice::new(&FRAMES.map(|f| f.label()), self.me.on1(|p, i: usize| p.change(|d| d.each("change altitude reference", None, |m| m.frame = FRAMES[i].to_mav()))));
            f.row("Measured", "", "The altitude number stays the same when this changes", &frame.widget);
            self.load.borrow_mut().push(Box::new(move |m| frame.set(frame_index(AltitudeFrame::from_mav(m.frame)))));
        }
        for n in 0..4 {
            let used = info.map_or(Some(None), |i| i.field(n, vehicle).map(Some));
            match used {
                Some(Some(i)) => self.param(&f, i, move |m| m.params[n].into(), move |m, v| m.params[n] = v as f32),
                // Unknown commands show everything.
                Some(None) => self.number(&f, &format!("Parameter {}", n + 1), "", "", NumField::new(4, (-1e9, 1e9), 1.0), move |m| m.params[n].into(), move |m, v| m.params[n] = v as f32),
                None => {}
            }
        }
        if located {
            self.position(&f);
        } else if let Some(i) = info {
            if let Some(x) = i.field(4, vehicle) { self.param(&f, x, |m| m.x.into(), |m, v| m.x = v as i32); }
            if let Some(y) = i.field(5, vehicle) { self.param(&f, y, |m| m.y.into(), |m, v| m.y = v as i32); }
            if let Some(z) = i.field(6, vehicle) { self.param(&f, z, |m| m.z.into(), |m, v| m.z = v as f32); }
        }
        self.body.append(&f.grid);
    }
    fn param(&self, f: &Form, i: &'static commands::ParamInfo, get: impl Fn(&MissionItem) -> f64 + 'static, set: impl Fn(&mut MissionItem, f64) + 'static) {
        if i.choices.is_empty() {
            return self.number(f, i.label, i.units, i.description, NumField::new(3, (-1e7, 1e7), 1.0), get, set);
        }
        let names: Vec<&str> = i.choices.iter().map(|c| c.1).collect();
        let change = Self::change_field(&self.me, i.label, set);
        let c = Choice::new(&names, move |n| change(f64::from(i.choices[n].0)));
        f.row(i.label, "", i.description, &c.widget);
        self.load.borrow_mut().push(Box::new(move |m| c.set(i.choices.iter().position(|c| f64::from(c.0) == get(m)))));
    }

    fn build_bulk(&self) {
        self.body.append(&self.title);
        self.body.append(&ui::wrapped("Changes apply to these items. Select some in the table or with Shift and drag on the map.", &["dim"]));
        let g = Form::default();
        let row = |label: &str, tip: &str, start: f64, range: (f64, f64), step: f64, button: &str, go: BulkAction| {
            let n = NumField::new(1, range, step);
            n.set(start);
            let b = ui::hbox(8);
            n.widget().set_hexpand(true);
            b.append(n.widget());
            let apply = self.me.on(move |p| if let Some(v) = n.value() { go(p, v) });
            // The click takes the focus from the field, which commits it.
            b.append(&ui::button(button, &[], move |_| {
                crate::fields::commit_pending();
                apply();
            }));
            g.row(label, "", tip, &b);
        };
        row("Altitude, m", "", 50.0, (-1000.0, 80_000.0), 5.0, "Set", Box::new(|p, v| p.each_located("set altitudes", move |m| m.z = v as f32)));
        row("Change altitude by, m", "", 10.0, (-10_000.0, 10_000.0), 5.0, "Add", Box::new(|p, v| p.each_located("change altitudes", move |m| m.z += v as f32)));
        row("Turn, °", "Clockwise about the centre of these items", 90.0, (-360.0, 360.0), 5.0, "Turn", Box::new(|p, v| p.transform("turn items", |i, c| edit::rotate(i, 0..usize::MAX, c, v))));
        row("Resize to, %", "About the centre of these items", 100.0, (1.0, 10_000.0), 10.0, "Resize", Box::new(|p, v| p.transform("resize items", |i, c| edit::scale(i, 0..usize::MAX, c, v / 100.0))));
        row("Move north, m", "Negative moves south", 0.0, (-100_000.0, 100_000.0), 10.0, "Move", Box::new(|p, v| p.transform("move items", |i, _| edit::translate(i, 0..usize::MAX, 0.0, v))));
        row("Move east, m", "Negative moves west", 0.0, (-100_000.0, 100_000.0), 10.0, "Move", Box::new(|p, v| p.transform("move items", |i, _| edit::translate(i, 0..usize::MAX, v, 0.0))));
        let names: Vec<&str> = std::iter::once("Choose…").chain(FRAMES.iter().map(|f| f.label())).collect();
        let frame = Choice::new(&names, self.me.on1(|p, i: usize| if i > 0 { p.each_located("change altitude reference", move |m| m.frame = FRAMES[i - 1].to_mav()) }));
        g.row("Altitudes measured", "", "The altitude numbers stay the same", &frame.widget);
        self.body.append(&g.grid);
        let b = ui::button("Reverse the order", &[], { let f = self.me.on(|p| p.reverse()); move |_| f() });
        b.set_tooltip_text(Some("Fly these items the other way round. Takeoff and landing stay in place."));
        self.body.append(&b);
    }
}

// Lists ----------------------------------------------------------------------------------------------------------

/// A short list of texts with a selection.
struct Picker {
    list: gtk::ListBox,
    rows: RefCell<Vec<String>>,
    quiet: Rc<Cell<bool>>,
}
impl Picker {
    fn new(several: bool, placeholder: &str, f: impl Fn(BTreeSet<usize>) + 'static) -> Self {
        let list = gtk::ListBox::builder().selection_mode(if several { gtk::SelectionMode::Multiple } else { gtk::SelectionMode::Single }).css_classes(["plan-list"]).build();
        let l = ui::wrapped(placeholder, &["dim"]);
        ui::margins(&l, 12);
        list.set_placeholder(Some(&l));
        let quiet = Rc::new(Cell::new(false));
        let q = quiet.clone();
        list.connect_selected_rows_changed(move |l| if !q.get() {
            f(l.selected_rows().iter().map(|r| r.index() as usize).collect());
        });
        Self { list, rows: RefCell::default(), quiet }
    }
    fn set(&self, rows: Vec<String>, selected: &BTreeSet<usize>) {
        self.quiet.set(true);
        let mut old = self.rows.borrow_mut();
        for (i, t) in rows.iter().enumerate() {
            match self.list.row_at_index(i as i32) {
                Some(r) => if let Some(l) = r.child().and_downcast::<gtk::Label>() { ui::set_text(&l, t) },
                None => {
                    let l = ui::label(t, &[]);
                    l.set_ellipsize(gtk::pango::EllipsizeMode::End);
                    self.list.append(&l);
                }
            }
        }
        for i in (rows.len()..old.len()).rev() {
            if let Some(r) = self.list.row_at_index(i as i32) {
                self.list.remove(&r);
            }
        }
        for i in 0..rows.len() {
            if let Some(r) = self.list.row_at_index(i as i32).filter(|r| r.is_selected() != selected.contains(&i)) {
                if selected.contains(&i) { self.list.select_row(Some(&r)) } else { self.list.unselect_row(&r) }
            }
        }
        *old = rows;
        self.quiet.set(false);
    }
}

// Vehicle parameters ---------------------------------------------------------------------------------------------

pub struct ParamSpec {
    name: &'static str,
    label: &'static str,
    unit: &'static str,
    tip: &'static str,
    /// Values by vehicle; empty for numbers.
    choices: fn(VehicleClass) -> &'static [(i32, &'static str)],
    has: fn(VehicleClass) -> bool,
}
const fn number(name: &'static str, label: &'static str, unit: &'static str, tip: &'static str, has: fn(VehicleClass) -> bool) -> ParamSpec {
    ParamSpec { name, label, unit, tip, choices: |_| &[], has }
}
const fn choice(name: &'static str, label: &'static str, tip: &'static str, choices: fn(VehicleClass) -> &'static [(i32, &'static str)]) -> ParamSpec {
    ParamSpec { name, label, unit: "", tip, choices, has: |_| true }
}
const OFF_ON: &[(i32, &str)] = &[(0, "Off"), (1, "On")];
fn any(_: VehicleClass) -> bool {
    true
}
fn not_rover(c: VehicleClass) -> bool {
    c != VehicleClass::Rover
}
/// As documented in ArduPilot's AC_Fence.cpp.
fn fence_actions(c: VehicleClass) -> &'static [(i32, &'static str)] {
    match c {
        VehicleClass::Plane => &[(0, "Report only"), (1, "RTL"), (6, "Guided to the return point"), (7, "Guided, throttle by pilot"), (8, "Autoland, else RTL")],
        VehicleClass::Rover => &[(0, "Report only"), (1, "RTL, else hold"), (2, "Hold"), (3, "SmartRTL, else RTL, else hold"), (4, "SmartRTL, else hold"), (5, "Terminate"), (6, "Loiter, else hold")],
        _ => &[(0, "Report only"), (1, "RTL, else land"), (2, "Land"), (3, "SmartRTL, else RTL, else land"), (4, "Brake, else land"), (5, "SmartRTL, else land")],
    }
}
const FENCE_PARAMS: &[ParamSpec] = &[
    choice("FENCE_ENABLE", "Fence", "The vehicle obeys the fence only when this is on", |_| OFF_ON),
    choice("FENCE_ACTION", "On breach", "What the vehicle does when it crosses the fence", fence_actions),
    number("FENCE_ALT_MAX", "Highest altitude", "m", "", not_rover),
    number("FENCE_RADIUS", "Circle around home", "m", "Used when the fence type includes the circle around home", any),
    number("FENCE_MARGIN", "Margin", "m", "Distance kept to the fence", any),
    number("FENCE_TYPE", "Fence types", "", "Sum of 1 highest altitude, 2 circle around home, 4 areas and circles drawn here, 8 lowest altitude", any),
];
const RALLY_PARAMS: &[ParamSpec] = &[
    number("RALLY_LIMIT_KM", "Farthest rally point", "km", "Rally points farther away than this are ignored. 0 has no limit.", any),
    choice("RALLY_INCL_HOME", "Home counts too", "Home is used when it is nearer than every rally point", |_| OFF_ON),
];

enum ParamWidget {
    Number(NumField),
    Pick(Choice, &'static [(i32, &'static str)]),
}
struct ParamRow {
    spec: &'static ParamSpec,
    widget: ParamWidget,
    /// On the vehicle.
    value: Cell<f32>,
    /// Chosen here and not written yet.
    staged: Cell<Option<f32>>,
}
impl ParamRow {
    fn show(&self) {
        let v = self.staged.get().unwrap_or(self.value.get());
        let w: &gtk::Widget = match &self.widget {
            ParamWidget::Number(n) => { n.set(v.into()); n.widget().upcast_ref() }
            ParamWidget::Pick(c, l) => { c.set(l.iter().position(|x| x.0 as f32 == v)); c.widget.upcast_ref() }
        };
        if self.staged.get().is_some() { w.add_css_class("param-changed") } else { w.remove_css_class("param-changed") }
    }
}

/// A few vehicle parameters that belong to the page. Changes are written together, on request.
pub struct ParamCard {
    pub root: gtk::Box,
    specs: &'static [ParamSpec],
    holder: gtk::Box,
    note: gtk::Label,
    buttons: gtk::Box,
    rows: RefCell<Vec<Rc<ParamRow>>>,
    shown: Cell<Option<VehicleId>>,
}
impl ParamCard {
    fn new(title: &str, specs: &'static [ParamSpec]) -> Rc<Self> {
        let root = ui::vbox(6);
        root.append(&ui::label(title, &["heading"]));
        let (note, holder) = (ui::wrapped("Connect a vehicle to see and change these settings.", &["dim"]), ui::vbox(0));
        let buttons = ui::hbox(8);
        let me = Rc::new(Self { root, specs, holder, note, buttons, rows: RefCell::default(), shown: Cell::new(None) });
        me.root.append(&me.note);
        me.root.append(&me.holder);
        me.root.append(&me.buttons);
        me.buttons.set_visible(false);
        me
    }
    fn wire(self: &Rc<Self>, w: &Weak<PlanPage>) {
        let c = Rc::downgrade(self);
        let write = w.on(move |p| if let Some(c) = c.upgrade() { c.write(p) });
        self.buttons.append(&ui::button("Write to vehicle", &["suggested-action"], move |_| write()));
        let c = Rc::downgrade(self);
        self.buttons.append(&ui::button("Undo changes", &[], move |_| if let Some(c) = c.upgrade() {
            crate::fields::commit_pending();
            c.rows.borrow().iter().for_each(|r| { r.staged.set(None); r.show(); });
            c.buttons.set_visible(false);
        }));
    }
    fn stage(&self, r: &ParamRow, v: f32) {
        r.staged.set((v != r.value.get()).then_some(v));
        r.show();
        self.buttons.set_visible(self.rows.borrow().iter().any(|r| r.staged.get().is_some()));
    }
    /// Reads the values when another vehicle appears.
    fn sync(self: &Rc<Self>, p: &Rc<PlanPage>) {
        let v = p.ctx.vehicle();
        let id = v.as_ref().map(|v| v.id);
        let class = p.ctx.state().map(|s| s.class);
        if self.shown.get() == id || (id.is_some() && class.is_none()) {
            return;
        }
        self.shown.set(id);
        crate::fields::commit_pending();
        empty(&self.holder);
        self.rows.borrow_mut().clear();
        self.buttons.set_visible(false);
        let (Some(v), Some(class)) = (v, class) else {
            self.note.set_visible(true);
            return ui::set_text(&self.note, "Connect a vehicle to see and change these settings.");
        };
        self.note.set_visible(true);
        ui::set_text(&self.note, "Reading…");
        let names: Vec<&'static str> = self.specs.iter().filter(|s| (s.has)(class)).map(|s| s.name).collect();
        let me = self.clone();
        p.ctx.run(move || names.into_iter().map(|n| (n, v.param(n).map(|p| p.value).or_else(|| v.read_param(n).ok().map(|p| p.value)))).collect::<Vec<_>>(), move |_, got| {
            if me.shown.get() == id {
                me.fill(class, &got);
            }
        });
    }
    fn fill(self: &Rc<Self>, class: VehicleClass, got: &[(&'static str, Option<f32>)]) {
        let f = Form::default();
        for (name, value) in got {
            let (Some(spec), Some(value)) = (self.specs.iter().find(|s| s.name == *name), value) else { continue };
            let choices = (spec.choices)(class);
            let row = Rc::new_cyclic(|r: &Weak<ParamRow>| {
                let (c, r) = (Rc::downgrade(self), r.clone());
                let stage = move |v: f32| if let (Some(c), Some(r)) = (c.upgrade(), r.upgrade()) { c.stage(&r, v) };
                let widget = if choices.is_empty() {
                    let n = NumField::new(2, (-1e6, 1e6), 1.0);
                    n.connect(move |v| stage(v as f32));
                    ParamWidget::Number(n)
                } else {
                    ParamWidget::Pick(Choice::new(&choices.iter().map(|c| c.1).collect::<Vec<_>>(), move |i| stage(choices[i].0 as f32)), choices)
                };
                ParamRow { spec, widget, value: Cell::new(*value), staged: Cell::new(None) }
            });
            let tip = if spec.tip.is_empty() { spec.name.to_string() } else { format!("{}\n{}", spec.tip, spec.name) };
            match &row.widget {
                ParamWidget::Number(n) => f.row(spec.label, spec.unit, &tip, n.widget()),
                ParamWidget::Pick(c, _) => f.row(spec.label, spec.unit, &tip, &c.widget),
            };
            row.show();
            self.rows.borrow_mut().push(row);
        }
        let none = self.rows.borrow().is_empty();
        self.note.set_visible(none);
        ui::set_text(&self.note, "The vehicle did not answer. Its firmware may lack these settings.");
        self.holder.append(&f.grid);
    }
    fn write(self: &Rc<Self>, p: &Rc<PlanPage>) {
        crate::fields::commit_pending();
        let Some(v) = p.ctx.vehicle() else { return p.ctx.error("No vehicle connected") };
        let list: Vec<(&'static str, f32)> = self.rows.borrow().iter().filter_map(|r| Some((r.spec.name, r.staged.get()?))).collect();
        self.buttons.set_sensitive(false);
        let (me, id) = (self.clone(), v.id);
        p.ctx.run(move || list.into_iter().map(|(n, x)| (n, v.set_param(n, x).map_err(|e| e.to_string()))).collect::<Vec<_>>(), move |c, done| {
            me.buttons.set_sensitive(true);
            if me.shown.get() != Some(id) {
                return;
            }
            let mut failed = vec![];
            for (n, r) in done {
                match r {
                    Ok(v) => if let Some(row) = me.rows.borrow().iter().find(|r| r.spec.name == n) { row.value.set(v); row.staged.set(None); row.show(); },
                    Err(e) => failed.push(e),
                }
            }
            me.buttons.set_visible(me.rows.borrow().iter().any(|r| r.staged.get().is_some()));
            if failed.is_empty() { c.toast("Settings written to the vehicle") } else { c.error(&format!("Not written: {}", failed.join("; "))) }
        });
    }
    /// Values shown, for tests.
    pub fn values(&self) -> Vec<(&'static str, f32)> {
        self.rows.borrow().iter().map(|r| (r.spec.name, r.staged.get().unwrap_or(r.value.get()))).collect()
    }
    /// Chooses a value as the user would, without writing it.
    pub fn choose(&self, name: &str, v: f32) {
        let r = self.rows.borrow().iter().find(|r| r.spec.name == name).cloned();
        if let Some(r) = r {
            self.stage(&r, v);
        }
    }
    pub fn press_write(&self) {
        if let Some(b) = self.buttons.first_child().and_downcast::<gtk::Button>() {
            b.emit_clicked();
        }
    }
}

// Fence ----------------------------------------------------------------------------------------------------------

pub struct FencePanel {
    pub root: gtk::Box,
    picker: Picker,
    card: gtk::Box,
    title: gtk::Label,
    kind: Choice,
    kind_row: RowWidgets,
    lat: NumField,
    lon: NumField,
    place: RowWidgets,
    place2: RowWidgets,
    radius: NumField,
    radius_row: RowWidgets,
    problems: gtk::Label,
    pub params: Rc<ParamCard>,
}

pub fn zone_text(z: &FenceZone) -> String {
    let side = |i: bool| if i { "Stay in" } else { "Keep out" };
    match z {
        FenceZone::Polygon { inclusion, vertices } => format!("{} area, {} corners, {:.2} ha", side(*inclusion), vertices.len(), geo::polygon_area(vertices) / 1e4),
        FenceZone::Circle { inclusion, radius_m, .. } => format!("{} circle, radius {radius_m:.0} m", side(*inclusion)),
        FenceZone::ReturnPoint(_) => "Return point".into(),
    }
}

impl FencePanel {
    pub fn new(w: &Weak<PlanPage>) -> Self {
        let picker = Picker::new(false, "No fence. Choose a shape on the left of the map and draw it. The fence is separate from the mission: write it from this tab.", w.on1(|p, s: BTreeSet<usize>| {
            crate::fields::commit_pending();
            p.finish_zone();
            p.change(|d| d.selection.fence = s.first().copied());
        }));
        let zone = |f: fn(&mut FenceZone, f64)| w.on1(move |p, v: f64| p.change(|d| d.edit("change fence zone", Some("zone field"), |c, s| {
            if let Some(z) = s.fence.and_then(|i| Arc::make_mut(&mut c.fence).get_mut(i)) {
                f(z, v);
            }
        })));
        fn point(z: &mut FenceZone) -> Option<&mut LatLon> {
            match z {
                FenceZone::Circle { center, .. } => Some(center),
                FenceZone::ReturnPoint(p) => Some(p),
                FenceZone::Polygon { .. } => None,
            }
        }
        let f = Form::default();
        let set_kind = zone(|z, v| match z {
            FenceZone::Polygon { inclusion, .. } | FenceZone::Circle { inclusion, .. } => *inclusion = v == 0.0,
            FenceZone::ReturnPoint(_) => {}
        });
        let kind = Choice::new(&["Stay inside", "Keep out"], move |i| set_kind(i as f64));
        let kind_row = f.row("Vehicle must", "", "", &kind.widget);
        let radius = NumField::new(1, (1.0, 1e6), 10.0);
        radius.connect(zone(|z, v| if let FenceZone::Circle { radius_m, .. } = z { *radius_m = v }));
        let radius_row = f.row("Radius", "m", "", radius.widget());
        let (lat, lon) = (NumField::angle(90.0), NumField::angle(180.0));
        lat.connect(zone(|z, v| if let Some(p) = point(z) { p.lat = v }));
        lon.connect(zone(|z, v| if let Some(p) = point(z) { p.lon = v }));
        let place = f.row("Latitude", "°", "", lat.widget());
        let place2 = f.row("Longitude", "°", "", lon.widget());
        let card = ui::vbox(6);
        let title = ui::label("", &["heading"]);
        let problems = ui::wrapped("", &["danger"]);
        card.append(&title);
        card.append(&problems);
        card.append(&f.grid);
        card.append(&ui::button("Delete", &[], { let f = w.on(|p| p.delete_selected()); move |_| f() }));
        let params = ParamCard::new("Fence settings on the vehicle", FENCE_PARAMS);
        params.wire(w);
        let lower = ui::vbox(14);
        lower.append(&card);
        lower.append(&params.root);
        let root = ui::vbox(0);
        let s = ui::scroll(&picker.list);
        s.set_min_content_height(110);
        root.append(&s);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let s = scroller(&lower);
        s.set_propagate_natural_height(true);
        s.set_vexpand(false);
        root.append(&s);
        Self { root, picker, card, title, kind, kind_row, lat, lon, place, place2, radius, radius_row, problems, params }
    }
    pub fn sync(&self, p: &Rc<PlanPage>) {
        let (fence, sel) = { let d = p.doc.borrow(); (d.content().fence.clone(), d.selection.fence) };
        self.picker.set(fence.iter().map(zone_text).collect(), &sel.into_iter().collect());
        let z = sel.and_then(|i| fence.get(i));
        self.card.set_visible(z.is_some());
        if let Some(z) = z {
            ui::set_text(&self.title, &zone_text(z));
            let inside = match z { FenceZone::Polygon { inclusion, .. } | FenceZone::Circle { inclusion, .. } => Some(*inclusion), _ => None };
            self.kind_row.set_visible(inside.is_some());
            self.kind.set(inside.map(|i| usize::from(!i)));
            let place = match z { FenceZone::Circle { center, .. } => Some(*center), FenceZone::ReturnPoint(p) => Some(*p), _ => None };
            self.place.set_visible(place.is_some());
            self.place2.set_visible(place.is_some());
            if let Some(c) = place {
                self.lat.set(c.lat);
                self.lon.set(c.lon);
            }
            self.radius_row.set_visible(matches!(z, FenceZone::Circle { .. }));
            if let FenceZone::Circle { radius_m, .. } = z {
                self.radius.set(*radius_m);
            }
            let r = p.report.borrow();
            let t: Vec<&str> = r.errors(PlanKind::Fence).filter(|i| i.item == sel).map(|i| i.message.as_str()).collect();
            ui::set_text(&self.problems, &t.join("\n"));
            self.problems.set_visible(!t.is_empty());
        }
        self.params.sync(p);
    }
}

// Rally points ---------------------------------------------------------------------------------------------------

pub struct RallyPanel {
    pub root: gtk::Box,
    picker: Picker,
    card: gtk::Box,
    altitude: NumField,
    frame: Choice,
    lat: NumField,
    lon: NumField,
    place: [RowWidgets; 2],
    pub params: Rc<ParamCard>,
}
impl RallyPanel {
    pub fn new(w: &Weak<PlanPage>) -> Self {
        let picker = Picker::new(true, "No rally points. Click the map to add places where the vehicle may return to instead of home.", w.on1(|p, s| {
            crate::fields::commit_pending();
            p.change(|d| d.selection.rally = s);
        }));
        let item = |label: &'static str, f: fn(&mut MissionItem, f64)| w.on1(move |p, v: f64| p.change(|d| d.edit(label, Some(label), |c, s| {
            let r = Arc::make_mut(&mut c.rally);
            s.rally.iter().for_each(|i| if let Some(m) = r.get_mut(*i) { f(m, v) });
        })));
        let f = Form::default();
        let altitude = NumField::new(1, (-1000.0, 80_000.0), 5.0);
        altitude.connect(item("change rally altitude", |m, v| m.z = v as f32));
        f.row("Altitude", "m", "", altitude.widget());
        let set_frame = item("change altitude reference", |m, v| m.frame = FRAMES[v as usize].to_mav());
        let frame = Choice::new(&FRAMES.map(|f| f.label()), move |i| set_frame(i as f64));
        f.row("Measured", "", "", &frame.widget);
        let (lat, lon) = (NumField::angle(90.0), NumField::angle(180.0));
        lat.connect(item("move rally point", |m, v| m.x = (v * 1e7).round() as i32));
        lon.connect(item("move rally point", |m, v| m.y = (v * 1e7).round() as i32));
        let place = [f.row("Latitude", "°", "", lat.widget()), f.row("Longitude", "°", "", lon.widget())];
        let card = ui::vbox(6);
        card.append(&f.grid);
        card.append(&ui::button("Delete", &[], { let f = w.on(|p| p.delete_selected()); move |_| f() }));
        let params = ParamCard::new("Rally settings on the vehicle", RALLY_PARAMS);
        params.wire(w);
        let lower = ui::vbox(14);
        lower.append(&card);
        lower.append(&params.root);
        let root = ui::vbox(0);
        root.append(&ui::scroll(&picker.list));
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let s = scroller(&lower);
        s.set_propagate_natural_height(true);
        s.set_vexpand(false);
        root.append(&s);
        Self { root, picker, card, altitude, frame, lat, lon, place, params }
    }
    pub fn sync(&self, p: &Rc<PlanPage>) {
        let (rally, sel) = { let d = p.doc.borrow(); (d.content().rally.clone(), d.selection.rally.clone()) };
        let home = p.doc.borrow().content().home();
        let rows = rally.iter().enumerate().map(|(i, r)| {
            let from = AltitudeFrame::from_mav(r.frame).map_or("", |f| f.label());
            let far = home.map_or(String::new(), |h| format!(", {} from home", crate::pattern::meters(h.distance_to(r.position()))));
            format!("{}: {} m {}{far}", i + 1, r.z, from.to_lowercase())
        }).collect();
        self.picker.set(rows, &sel);
        self.card.set_visible(!sel.is_empty());
        if let Some(r) = sel.first().and_then(|i| rally.get(*i)) {
            self.altitude.set(r.z.into());
            self.frame.set(frame_index(AltitudeFrame::from_mav(r.frame)));
            self.lat.set(r.lat());
            self.lon.set(r.lon());
            self.place.iter().for_each(|x| x.set_visible(sel.len() == 1));
        }
        self.params.sync(p);
    }
}

// Survey ---------------------------------------------------------------------------------------------------------

type LoadSettings = Box<dyn Fn(&Settings)>;

pub struct SurveyPanel {
    pub root: gtk::Box,
    load: Vec<LoadSettings>,
    /// Rows that make sense only with some settings.
    rows: Vec<(RowWidgets, When)>,
    stats: gtk::Grid,
    message: gtk::Label,
    pub accept: gtk::Button,
}

fn is_grid(s: &Settings) -> bool {
    matches!(s.pattern, Pattern::Area | Pattern::Corridor)
}
fn is_structure(s: &Settings) -> bool {
    matches!(s.pattern, Pattern::Tower | Pattern::Building)
}
fn is_orbit(s: &Settings) -> bool {
    s.pattern == Pattern::Orbit
}
fn has_camera(s: &Settings) -> bool {
    !is_orbit(s) && s.camera != CameraChoice::None
}

struct SurveyForm {
    w: Weak<PlanPage>,
    form: Form,
    load: Vec<LoadSettings>,
    rows: Vec<(RowWidgets, When)>,
}
impl SurveyForm {
    fn change(&self, set: impl Fn(&mut Settings) + 'static) -> Box<dyn Fn()> {
        self.w.on(move |p| p.change(|d| d.edit("change survey settings", Some("survey"), |c, _| set(&mut c.survey))))
    }
    #[allow(clippy::too_many_arguments)]
    fn number(&mut self, label: &str, unit: &str, tip: &str, field: NumField, when: fn(&Settings) -> bool, get: fn(&Settings) -> f64, set: fn(&mut Settings, f64)) {
        let v = Rc::new(Cell::new(0.0));
        let go = self.change({ let v = v.clone(); move |s| set(s, v.get()) });
        field.connect(move |x| { v.set(x); go(); });
        self.rows.push((self.form.row(label, unit, tip, field.widget()), when));
        self.load.push(Box::new(move |s| field.set(get(s))));
    }
    fn check(&mut self, label: &str, tip: &str, when: fn(&Settings) -> bool, get: fn(&Settings) -> bool, set: fn(&mut Settings, bool)) {
        let v = Rc::new(Cell::new(false));
        let go = self.change({ let v = v.clone(); move |s| set(s, v.get()) });
        let c = Check::new(label, tip, move |x| { v.set(x); go(); });
        self.rows.push((self.form.wide(&c.widget), when));
        self.load.push(Box::new(move |s| c.set(get(s))));
    }
    #[allow(clippy::too_many_arguments)]
    fn choice(&mut self, label: &str, tip: &str, options: &[&str], when: fn(&Settings) -> bool, get: impl Fn(&Settings) -> Option<usize> + 'static, set: impl Fn(&mut Settings, usize) + 'static, search: bool) {
        let v = Rc::new(Cell::new(0));
        let go = self.change({ let v = v.clone(); move |s| set(s, v.get()) });
        let mut c = Choice::new(options, move |x| { v.set(x); go(); });
        if search {
            c = c.searchable();
        }
        self.rows.push((self.form.row(label, "", tip, &c.widget), when));
        self.load.push(Box::new(move |s| c.set(get(s))));
    }
}

impl SurveyPanel {
    pub fn new(w: &Weak<PlanPage>) -> Self {
        let mut f = SurveyForm { w: w.clone(), form: Form::default(), load: vec![], rows: vec![] };
        let n = |d: usize, lo: f64, hi: f64, step: f64| NumField::new(d, (lo, hi), step);
        let always: fn(&Settings) -> bool = |_| true;
        f.choice("Pattern", "", &Pattern::ALL.map(|p| p.1), always, |s| Pattern::ALL.iter().position(|p| p.0 == s.pattern), |s, i| s.pattern = Pattern::ALL[i].0, false);
        let mut cameras: Vec<&str> = vec!["No camera", "Custom camera"];
        cameras.extend(CAMERAS.iter().map(|c| c.0));
        f.choice("Camera", "Sets the spacing of lines and photos", &cameras, |s| !is_orbit(s), |s| match &s.camera {
            CameraChoice::None => Some(0),
            CameraChoice::Custom => Some(1),
            CameraChoice::Named(n) => CAMERAS.iter().position(|c| c.0 == n).map(|i| i + 2),
        }, |s, i| {
            // A custom camera starts from the one chosen before.
            if let (1, Some(c)) = (i, s.camera()) {
                s.custom = c;
            }
            s.camera = match i { 0 => CameraChoice::None, 1 => CameraChoice::Custom, i => CameraChoice::Named(CAMERAS[i - 2].0.into()) };
        }, true);
        let custom: fn(&Settings) -> bool = |s| !is_orbit(s) && s.camera == CameraChoice::Custom;
        f.number("Sensor width", "mm", "", n(2, 0.1, 200.0, 0.1), custom, |s| s.custom.sensor_width_mm, |s, v| s.custom.sensor_width_mm = v);
        f.number("Sensor height", "mm", "", n(2, 0.1, 200.0, 0.1), custom, |s| s.custom.sensor_height_mm, |s, v| s.custom.sensor_height_mm = v);
        f.number("Focal length", "mm", "The real one, not the 35 mm equivalent", n(2, 0.1, 2000.0, 0.1), custom, |s| s.custom.focal_length_mm, |s, v| s.custom.focal_length_mm = v);
        f.number("Picture width", "px", "", n(0, 1.0, 1e5, 100.0), custom, |s| s.custom.image_width_px.into(), |s, v| s.custom.image_width_px = v as u32);
        f.number("Picture height", "px", "", n(0, 1.0, 1e5, 100.0), custom, |s| s.custom.image_height_px.into(), |s, v| s.custom.image_height_px = v as u32);
        f.check("Camera turned by 90°", "The long side of the picture lies along the flight direction", has_camera, |s| s.portrait, |s, v| s.portrait = v);
        f.check("Choose the altitude by ground resolution", "", |s| is_grid(s) && has_camera(s), |s| s.use_gsd, |s, v| {
            // Go on from the altitude in use, so that nothing jumps.
            if let Some(c) = s.camera() {
                if v { s.gsd_cm = (c.gsd_cm(s.altitude) * 100.0).round() / 100.0 } else { s.altitude = c.height_for_gsd(s.gsd_cm).round() }
            }
            s.use_gsd = v;
        });
        f.number("Ground resolution", "cm/px", "", n(2, 0.01, 1000.0, 0.1), |s| is_grid(s) && has_camera(s) && s.use_gsd, |s| s.gsd_cm, |s, v| s.gsd_cm = v);
        f.number("Altitude", "m", "", n(1, 1.0, 10_000.0, 5.0), |s| (is_grid(s) && !(s.use_gsd && has_camera(s))) || is_orbit(s), |s| s.altitude, |s, v| s.altitude = v);
        f.number("Altitude at the end", "m", "Different from the altitude above gives a helix", n(1, 1.0, 10_000.0, 5.0), is_orbit, |s| s.end_altitude, |s, v| s.end_altitude = v);
        f.choice("Measured", "", &FRAMES.map(|f| f.label()), always, |s| frame_index(Some(s.frame)), |s, i| s.frame = FRAMES[i], false);
        f.number("Front overlap", "%", "Between photos along a line. For structures: between rings.", n(0, 0.0, 95.0, 5.0), has_camera, |s| s.front_overlap, |s, v| s.front_overlap = v);
        f.number("Side overlap", "%", "Between neighbouring lines. For structures: between photos of a ring.", n(0, 0.0, 95.0, 5.0), has_camera, |s| s.side_overlap, |s, v| s.side_overlap = v);
        f.number("Spacing", "m", "Between lines, or between rings", n(1, 0.5, 10_000.0, 5.0), |s| !is_orbit(s) && s.camera == CameraChoice::None, |s| s.spacing, |s, v| s.spacing = v);
        f.number("Corridor width", "m", "", n(1, 1.0, 10_000.0, 10.0), |s| s.pattern == Pattern::Corridor, |s| s.corridor_width, |s, v| s.corridor_width = v);
        f.check("Best line direction", "The direction that gives the shortest flight", |s| s.pattern == Pattern::Area, |s| s.auto_angle, |s, v| s.auto_angle = v);
        f.number("Line direction", "°", "Clockwise from north", n(0, -360.0, 360.0, 5.0), |s| s.pattern == Pattern::Area && !s.auto_angle, |s| s.angle, |s, v| s.angle = v);
        f.choice("Start corner", "", &Corner::ALL.map(|c| c.1), is_grid, |s| Corner::ALL.iter().position(|c| c.0 == s.start), |s, i| s.start = Corner::ALL[i].0, false);
        f.number("Lead-in", "m", "Straight flight before each line, to settle after the turn", n(1, 0.0, 5000.0, 5.0), is_grid, |s| s.lead_in, |s, v| s.lead_in = v);
        f.number("Overshoot", "m", "Straight flight past the end of each line", n(1, 0.0, 5000.0, 5.0), is_grid, |s| s.overshoot, |s, v| s.overshoot = v);
        f.number("Margin", "m", "Keeps lines this far inside the edge. Negative extends the area.", n(1, -5000.0, 5000.0, 5.0), |s| s.pattern == Pattern::Area, |s| s.margin, |s, v| s.margin = v);
        f.number("Skip lanes", "", "Leaves lanes out between neighbouring lines and flies them later, for planes with wide turns", n(0, 0.0, 50.0, 1.0), |s| s.pattern == Pattern::Area, |s| s.lane_skip.into(), |s, v| s.lane_skip = v as u32);
        f.check("Crosshatch", "A second pass at right angles", |s| s.pattern == Pattern::Area, |s| s.crosshatch, |s, v| s.crosshatch = v);
        f.check("Cover slanted edges fully", "Lines reach past edges that run at an angle", |s| s.pattern == Pattern::Area, |s| s.full_coverage, |s, v| s.full_coverage = v);
        f.check("Photos also in the turns", "Switches the camera only once", |s| is_grid(s) && has_camera(s), |s| s.continuous, |s, v| s.continuous = v);
        f.number("Radius", "m", "", n(1, 1.0, 100_000.0, 5.0), is_orbit, |s| s.radius, |s, v| s.radius = v);
        f.number("Turns", "", "", n(2, 0.05, 500.0, 1.0), is_orbit, |s| s.turns, |s, v| s.turns = v);
        f.number("Points per turn", "", "", n(0, 3.0, 360.0, 1.0), is_orbit, |s| s.points.into(), |s, v| s.points = v as u32);
        f.number("Start direction", "°", "From the centre, clockwise from north", n(0, -360.0, 360.0, 10.0), is_orbit, |s| s.angle, |s, v| s.angle = v);
        f.check("Spline waypoints", "A smooth curve, Copter only", is_orbit, |s| s.spline, |s, v| s.spline = v);
        f.check("Look at the centre", "", is_orbit, |s| s.look_at_centre, |s, v| s.look_at_centre = v);
        f.number("Centre height", "m", "Height of the point to look at", n(1, -1000.0, 10_000.0, 1.0), |s| is_orbit(s) && s.look_at_centre, |s| s.look_altitude, |s, v| s.look_altitude = v);
        f.number("Tower radius", "m", "", n(1, 0.0, 1000.0, 1.0), |s| s.pattern == Pattern::Tower, |s| s.structure_radius, |s, v| s.structure_radius = v);
        f.number("Distance", "m", "From the surface. The path never comes closer.", n(1, 1.0, 1000.0, 1.0), is_structure, |s| s.distance, |s, v| s.distance = v);
        f.number("Bottom", "m", "Lowest part to photograph", n(1, -100.0, 5000.0, 1.0), is_structure, |s| s.bottom, |s, v| s.bottom = v);
        f.number("Top", "m", "Highest part to photograph", n(1, -100.0, 5000.0, 1.0), is_structure, |s| s.top, |s, v| s.top = v);
        f.check("Begin at the top", "", is_structure, |s| s.from_top, |s, v| s.from_top = v);
        f.check("Clockwise", "", |s| is_orbit(s) || is_structure(s), |s| s.clockwise, |s, v| s.clockwise = v);
        f.number("Speed", "m/s", "", n(1, 0.1, 200.0, 1.0), always, |s| s.speed, |s, v| s.speed = v);
        f.check("Set this speed in the mission", "", always, |s| s.set_speed, |s, v| s.set_speed = v);
        f.check("Add takeoff and return to an empty mission", "", always, |s| s.complete, |s, v| s.complete = v);

        let foot = ui::vbox(8);
        ui::margins(&foot, 10);
        let stats = gtk::Grid::builder().column_spacing(8).row_spacing(2).css_classes(["plan-stats"]).build();
        let message = ui::wrapped("", &["dim"]);
        let accept = ui::button("Add to mission", &["suggested-action"], { let f = w.on(|p| p.accept_survey()); move |_| f() });
        accept.set_hexpand(true);
        let clear = ui::button("Clear drawing", &[], { let f = w.on(|p| if p.tab.get() == Tab::Survey { p.delete_selected() }); move |_| f() });
        foot.append(&stats);
        foot.append(&message);
        let row = ui::hbox(8);
        row.append(&accept);
        row.append(&clear);
        foot.append(&row);
        let root = ui::vbox(0);
        root.append(&scroller(&f.form.grid));
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&foot);
        Self { root, load: f.load, rows: f.rows, stats, message, accept }
    }
    pub fn sync(&self, p: &Rc<PlanPage>) {
        let s = p.doc.borrow().content().survey.clone();
        self.load.iter().for_each(|l| l(&s));
        self.rows.iter().for_each(|(r, when)| r.set_visible(when(&s)));
        while let Some(x) = self.stats.first_child() {
            self.stats.remove(&x);
        }
        let g = p.preview.borrow();
        self.accept.set_sensitive(g.is_ok());
        let (text, level) = match &*g {
            Err(e) => (e.clone(), "dim"),
            Ok(g) => {
                // Two pairs per line.
                for (i, (name, value)) in g.stats.iter().enumerate() {
                    let (row, col) = ((i / 2) as i32, (i % 2) as i32 * 2);
                    let v = ui::label(value, &["numeric"]);
                    v.set_hexpand(true);
                    self.stats.attach(&ui::label(name, &["dim"]), col, row, 1, 1);
                    self.stats.attach(&v, col + 1, row, 1, 1);
                }
                (g.warnings.join("\n"), "warn")
            }
        };
        ui::set_text(&self.message, &text);
        ui::set_level(&self.message, level);
        self.message.set_visible(!text.is_empty());
    }
    pub fn stats_text(&self) -> String {
        let mut t = String::new();
        let mut c = self.stats.first_child();
        while let Some(x) = c {
            if let Some(l) = x.downcast_ref::<gtk::Label>() {
                t += &l.text();
                t.push(' ');
            }
            c = x.next_sibling();
        }
        t
    }
}

/// "mission, fence and rally points"
pub fn names(kinds: &[PlanKind]) -> String {
    let l: Vec<&str> = kinds.iter().map(|k| kind_name(*k)).collect();
    match &l[..] {
        [] => String::new(),
        [a] => a.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}
