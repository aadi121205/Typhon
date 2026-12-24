//! Where everything sits.
use crate::fields::{Choice, Form, NumField};
use crate::model::kind_name;
use crate::panels::{Editor, FencePanel, RallyPanel, SurveyPanel};
use crate::plan::{Mode, PlanPage, Tab, Weakly, Widgets};
use crate::profile::Profile;
use crate::table::Table;
use gtk::prelude::*;
use gtk::gio;
use gtk4 as gtk;
use std::rc::{Rc, Weak};
use typhon_map::MapView;
use typhon_plan::validate::Severity;
use typhon_plan::PlanKind;
use typhon_ui::ui;

fn menu_button(label: &str, tip: &str, model: &gio::Menu) -> gtk::MenuButton {
    gtk::MenuButton::builder().label(label).tooltip_text(tip).menu_model(model).build()
}
fn section(items: &[(&str, &str)]) -> gio::Menu {
    let m = gio::Menu::new();
    items.iter().for_each(|(l, a)| m.append(Some(l), Some(a)));
    m
}

/// Commands that can be inserted, as menu entries.
pub fn insert_menu(p: &PlanPage) -> gio::Menu {
    use typhon_plan::commands::*;
    let v = p.vehicle();
    let part = |l: &[(u16, &str)]| {
        let m = gio::Menu::new();
        for (c, label) in l.iter().filter(|(c, _)| info(*c).is_some_and(|i| i.vehicles.contains(v))) {
            m.append_item(&gio::MenuItem::new(Some(label), Some(&format!("plan.insert(uint16 {c})"))));
        }
        m
    };
    let m = gio::Menu::new();
    m.append_section(None, &part(&[(NAV_WAYPOINT, "Waypoint"), (NAV_SPLINE_WAYPOINT, "Spline waypoint"), (NAV_ARC_WAYPOINT, "Arc waypoint")]));
    m.append_section(None, &part(&[(NAV_TAKEOFF, "Takeoff"), (NAV_VTOL_TAKEOFF, "VTOL takeoff"), (NAV_LAND, "Land"), (NAV_VTOL_LAND, "VTOL land"), (NAV_RETURN_TO_LAUNCH, "Return to launch"), (DO_LAND_START, "Landing sequence start")]));
    m.append_section(None, &part(&[(NAV_LOITER_TIME, "Loiter for a time"), (NAV_LOITER_TURNS, "Circle a number of turns"), (NAV_LOITER_UNLIM, "Loiter forever"), (NAV_LOITER_TO_ALT, "Loiter to altitude"), (NAV_DELAY, "Delay"), (NAV_PAYLOAD_PLACE, "Place payload")]));
    let more = part(&[(DO_CHANGE_SPEED, "Change speed"), (DO_JUMP, "Jump to an item"), (DO_SET_ROI_LOCATION, "Point at this place"), (DO_SET_ROI_NONE, "Stop pointing"), (CONDITION_YAW, "Turn to a heading"),
        (DO_MOUNT_CONTROL, "Gimbal angles"), (DO_SET_CAM_TRIGG_DIST, "Camera by distance"), (203, "Take a photo"), (183, "Set servo"), (181, "Set relay"), (211, "Gripper"), (207, "Fence on or off")]);
    m.append_submenu(Some("Do"), &more);
    m
}

#[allow(clippy::too_many_arguments)]
pub fn build(
    w: &Weak<PlanPage>, map: &MapView, table: &Table, editor: &Editor, fence: &FencePanel, rally: &RallyPanel, survey: &SurveyPanel, profile: &Profile,
    defaults: (&NumField, &Choice, &Choice), large: bool,
) -> (gtk::Box, Widgets) {
    // Toolbar
    let bar = ui::hbox(8);
    bar.add_css_class("plan-bar");
    let tab_box = ui::hbox(0);
    tab_box.add_css_class("linked");
    let mut tabs: Vec<(Tab, gtk::ToggleButton)> = vec![];
    for (t, name) in Tab::ALL {
        let b = gtk::ToggleButton::with_label(name);
        if let Some((_, first)) = tabs.first() {
            b.set_group(Some(first));
        }
        let go = w.on(move |p| if p.tab.get() != t { p.set_tab(t) });
        b.connect_toggled(move |b| if b.is_active() { go() });
        tab_box.append(&b);
        tabs.push((t, b));
    }
    let icon = |name: &str, tip: &str, f: Box<dyn Fn()>| ui::icon_button(name, tip, move |_| f());
    let undo = icon("edit-undo-symbolic", "Undo", Box::new(w.on(|p| p.undo())));
    let redo = icon("edit-redo-symbolic", "Redo", Box::new(w.on(|p| p.redo())));
    let history = ui::hbox(0);
    history.add_css_class("linked");
    history.append(&undo);
    history.append(&redo);
    let file = gio::Menu::new();
    file.append_section(None, &section(&[("Open…", "plan.open"), ("Save", "plan.save"), ("Save as…", "plan.save-as")]));
    file.append_section(None, &section(&[("Show outlines from KML or GeoJSON…", "plan.import"), ("Remove shown outlines", "plan.clear-import")]));
    file.append_section(None, &section(&[("New plan", "plan.clear")]));
    let files = menu_button("File", "Open and save plans", &file);
    let idle = ui::hbox(8);
    let pair = |what: &str, one: Box<dyn Fn()>, all: &str| {
        let b = gtk::Button::with_label(what);
        b.connect_clicked(move |_| one());
        let m = gtk::MenuButton::builder().menu_model(&section(&[(all, &format!("plan.{}-all", what.to_lowercase()))])).tooltip_text(format!("More ways to {}", what.to_lowercase())).build();
        let h = ui::hbox(0);
        h.add_css_class("linked");
        h.append(&b);
        h.append(&m);
        idle.append(&h);
        b
    };
    let read = pair("Read", Box::new(w.on(|p| p.read(&[p.tab.get().kind()]))), "Read mission, fence and rally points");
    let write = pair("Write", Box::new(w.on(|p| p.write(&[p.tab.get().kind()]))), "Write mission, fence and rally points");
    let transfer = ui::hbox(8);
    let transfer_text = ui::label("", &["numeric"]);
    let transfer_bar = gtk::ProgressBar::builder().valign(gtk::Align::Center).width_request(120).build();
    transfer.append(&transfer_text);
    transfer.append(&transfer_bar);
    transfer.append(&ui::button("Cancel", &[], { let f = w.on(|p| p.cancel_transfer()); move |_| f() }));
    transfer.set_visible(false);
    let state = ui::label("", &["dim"]);
    state.set_hexpand(true);
    state.set_xalign(1.0);
    state.set_ellipsize(gtk::pango::EllipsizeMode::End);
    for x in [tab_box.upcast_ref::<gtk::Widget>(), history.upcast_ref(), files.upcast_ref(), idle.upcast_ref(), transfer.upcast_ref(), state.upcast_ref()] {
        bar.append(x);
    }

    // Map
    let overlay = gtk::Overlay::builder().child(map).hexpand(true).vexpand(true).build();
    let tools = ui::vbox(2);
    tools.set_css_classes(&["map-overlay", "plan-tools"]);
    tools.set_halign(gtk::Align::Start);
    tools.set_valign(gtk::Align::Start);
    ui::margins(&tools, 8);
    overlay.add_overlay(&tools);
    let hint = ui::label("", &["map-overlay", "plan-hint"]);
    hint.set_halign(gtk::Align::Center);
    hint.set_valign(gtk::Align::End);
    hint.set_margin_bottom(40);
    hint.set_can_target(false);
    hint.set_wrap(true);
    hint.set_max_width_chars(50);
    overlay.add_overlay(&hint);
    let view = ui::vbox(2);
    view.set_css_classes(&["map-overlay", "plan-tools"]);
    view.set_halign(gtk::Align::End);
    view.set_valign(gtk::Align::Start);
    ui::margins(&view, 8);
    view.append(&icon("zoom-in-symbolic", "Zoom in (+)", Box::new(w.on(|p| p.map.zoom_by(1.0)))));
    view.append(&icon("zoom-out-symbolic", "Zoom out (-)", Box::new(w.on(|p| p.map.zoom_by(-1.0)))));
    view.append(&icon("zoom-fit-best-symbolic", "Show the whole plan", Box::new(w.on(|p| p.fit()))));
    view.append(&icon("find-location-symbolic", "Show the vehicle", Box::new(w.on(|p| p.show_vehicle()))));
    let more = gio::Menu::new();
    more.append_section(None, &section(&[("Measure distance", "plan.measure"), ("Go to coordinates…", "plan.goto"), ("Mark a place here…", "plan.mark-centre")]));
    let maps = gio::Menu::new();
    for (id, name) in crate::plan::SOURCES {
        maps.append(Some(name), Some(&format!("plan.source::{id}")));
    }
    more.append_submenu(Some("Map"), &maps);
    more.append_section(None, &section(&[("Download this area for offline use…", "plan.download")]));
    view.append(&gtk::MenuButton::builder().icon_name("view-more-symbolic").tooltip_text("Map and tools").menu_model(&more).build());
    overlay.add_overlay(&view);

    // Foot
    let foot = ui::hbox(10);
    foot.add_css_class("plan-foot");
    let summary = ui::label("No items", &["numeric"]);
    summary.set_ellipsize(gtk::pango::EllipsizeMode::End);
    summary.set_hexpand(true);
    let pointer = ui::label("", &["dim", "numeric"]);
    let issue_label = ui::label("No problems", &[]);
    let issue_list = ui::vbox(0);
    let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(360).width_request(380).child(&issue_list).build();
    let issues = gtk::MenuButton::builder().child(&issue_label).tooltip_text("Results of the plan checks").popover(&gtk::Popover::builder().child(&scroll).build()).direction(gtk::ArrowType::Up).build();
    let profile_toggle = gtk::ToggleButton::builder().label("Elevation").tooltip_text("Show terrain and altitude along the mission").build();
    foot.append(&summary);
    foot.append(&pointer);
    foot.append(&issues);
    foot.append(&profile_toggle);
    let left = ui::vbox(0);
    left.append(&overlay);
    profile.area.set_content_height(if large { 160 } else { 112 });
    left.append(&profile.area);
    left.append(&foot);

    // Side panel
    let mission = ui::vbox(0);
    let head = ui::hbox(8);
    ui::margins(&head, 8);
    let new_label = ui::label("New items at", &["dim"]);
    new_label.set_tooltip_text(Some("Altitude given to new waypoints and rally points"));
    head.append(&new_label);
    let altitude = defaults.0.widget();
    altitude.set_max_width_chars(6);
    altitude.set_width_chars(5);
    altitude.set_tooltip_text(Some("Altitude of new waypoints and rally points"));
    head.append(altitude);
    head.append(&ui::label("m", &["dim"]));
    defaults.1.widget.set_hexpand(true);
    defaults.1.widget.set_tooltip_text(Some("What the altitude of new items is measured from"));
    head.append(&defaults.1.widget);
    head.append(&settings_button(w, defaults.2));
    let tools_row = ui::hbox(4);
    tools_row.set_margin_start(8);
    tools_row.set_margin_end(8);
    tools_row.set_margin_top(6);
    tools_row.set_margin_bottom(6);
    let add = gtk::MenuButton::builder().label("Insert").tooltip_text("Insert a command behind the selected item").build();
    { let w = w.clone(); add.set_create_popup_func(move |b| if let Some(p) = w.upgrade() { p.menu_at.set(None); b.set_menu_model(Some(&insert_menu(&p))); }); }
    tools_row.append(&add);
    tools_row.append(&icon("go-up-symbolic", "Move up (Alt+Up)", Box::new(w.on(|p| p.nudge(false)))));
    tools_row.append(&icon("go-down-symbolic", "Move down (Alt+Down)", Box::new(w.on(|p| p.nudge(true)))));
    let gap = gtk::Box::builder().hexpand(true).build();
    tools_row.append(&gap);
    tools_row.append(&icon("edit-select-all-symbolic", "Select all items (Ctrl+A)", Box::new(w.on(|p| p.select_all()))));
    tools_row.append(&icon("edit-delete-symbolic", "Delete the selected items (Delete)", Box::new(w.on(|p| p.delete_selected()))));
    let list = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).child(&table.view).build();
    let upper = ui::vbox(0);
    upper.append(&head);
    upper.append(&list);
    upper.append(&tools_row);
    let split = gtk::Paned::builder().orientation(gtk::Orientation::Vertical).start_child(&upper).end_child(&editor.root).resize_start_child(true).resize_end_child(true).shrink_start_child(false).shrink_end_child(false).vexpand(true).build();
    // The table gets a little more than half, whatever the height of the window.
    split.connect_max_position_notify(|s| if s.max_position() > 0 && !s.is_position_set() { s.set_position(s.max_position() * 6 / 10) });
    mission.append(&split);
    let pages = gtk::Stack::builder().hhomogeneous(false).vhomogeneous(false).css_classes(["plan-side"]).build();
    pages.add_named(&mission, Some("mission"));
    pages.add_named(&fence.root, Some("fence"));
    pages.add_named(&rally.root, Some("rally"));
    pages.add_named(&survey.root, Some("survey"));
    pages.set_width_request(if large { 520 } else { 400 });
    let body = gtk::Paned::builder().start_child(&left).end_child(&pages).resize_end_child(false).shrink_start_child(false).shrink_end_child(false).vexpand(true).build();

    let notices = ui::vbox(0);
    let root = ui::vbox(0);
    root.append(&bar);
    root.append(&notices);
    root.append(&body);
    let w = Widgets { tabs, undo, redo, read, write, transfer, transfer_text, transfer_bar, idle, state, overlay, tools, hint, pages, summary, pointer, issues, issue_label, issue_list, profile_toggle, notices };
    (root, w)
}

/// Planning assumptions, in a popover.
fn settings_button(w: &Weak<PlanPage>, vehicle: &Choice) -> gtk::MenuButton {
    let f = Form::default();
    f.row("Vehicle", "", "Decides which commands are offered and how the checks work. Follows the vehicle when one is connected.", &vehicle.widget);
    type Get = fn(&crate::plan::Prefs) -> f64;
    type Set = fn(&mut crate::plan::Prefs, f64);
    let mut fields: Vec<(NumField, Get)> = vec![];
    let rows: [(&str, &str, &str, Get, Set); 4] = [
        ("Speed", "m/s", "Used to estimate the flight time", |p| p.speed, |p, v| p.speed = v),
        ("Climb", "m/s", "Used to estimate the flight time", |p| p.climb, |p, v| p.climb = v),
        ("Descent", "m/s", "Used to estimate the flight time", |p| p.descent, |p, v| p.descent = v),
        ("Clearance", "m", "Warn when the path comes closer to the terrain than this", |p| p.clearance, |p, v| p.clearance = v),
    ];
    for (label, unit, tip, get, set) in rows {
        let n = NumField::new(1, (0.1, 500.0), 1.0);
        n.connect(w.on1(move |p, v| {
            p.set_prefs(|s| set(s, v));
            p.analyse();
        }));
        f.row(label, unit, tip, n.widget());
        fields.push((n, get));
    }
    let takeoff = crate::fields::Check::new("Begin new missions with a takeoff", "", w.on1(|p, on| p.set_prefs(|s| s.add_takeoff = on)));
    f.wide(&takeoff.widget);
    f.grid.set_width_request(260);
    let pop = gtk::Popover::builder().child(&f.grid).css_classes(["plan-side"]).build();
    let load = w.on(move |p| {
        let s = p.prefs.borrow().clone();
        fields.iter().for_each(|(f, get)| f.set(get(&s)));
        takeoff.set(s.add_takeoff);
    });
    pop.connect_show(move |_| load());
    pop.remove_css_class("plan-side");
    gtk::MenuButton::builder().icon_name("emblem-system-symbolic").tooltip_text("Vehicle, speeds and clearance for planning").popover(&pop).build()
}

/// The tool buttons of the current tab.
pub fn fill_tools(p: &Rc<PlanPage>) {
    while let Some(x) = p.w.tools.first_child() {
        p.w.tools.remove(&x);
    }
    let list: &[(Mode, &str, &str)] = match p.tab.get() {
        Tab::Mission => &[(Mode::Select, "Select", "Click to select, drag to move, Shift and drag to select several (Escape)"), (Mode::Add, "Add waypoints", "Click the map to add waypoints, also on a leg (A)")],
        Tab::Fence => &[
            (Mode::Select, "Select", "Click to select, drag corners to move them (Escape)"), (Mode::Area(true), "Stay in area", "Draw an area that the vehicle must not leave"),
            (Mode::Circle(true), "Stay in circle", "Draw a circle that the vehicle must not leave"), (Mode::Area(false), "Keep out area", "Draw an area that the vehicle must not enter"),
            (Mode::Circle(false), "Keep out circle", "Draw a circle that the vehicle must not enter"), (Mode::ReturnPoint, "Return point", "Where to go after a breach, instead of home"),
        ],
        Tab::Rally => &[(Mode::Select, "Select", "Click to select, drag to move (Escape)"), (Mode::Add, "Add rally points", "Click the map to add rally points (A)")],
        Tab::Survey => &[(Mode::Select, "Select", "Drag points to move them (Escape)"), (Mode::Add, "Draw", "Click the map to add points (A)")],
    };
    let w = Rc::downgrade(p);
    for (m, label, tip) in list {
        let b = gtk::ToggleButton::builder().label(*label).tooltip_text(*tip).build();
        if let Some(l) = b.child().and_downcast::<gtk::Label>() {
            l.set_xalign(0.0);
        }
        b.set_widget_name(&format!("{m:?}"));
        let (m, w) = (*m, w.clone());
        b.connect_clicked(move |_| if let Some(p) = w.upgrade() { p.set_mode(m) });
        p.w.tools.append(&b);
    }
}
pub fn show_mode(p: &PlanPage) {
    let name = format!("{:?}", p.mode.get());
    let mut c = p.w.tools.first_child();
    while let Some(x) = c {
        if let Some(b) = x.downcast_ref::<gtk::ToggleButton>() {
            b.set_active(b.widget_name() == name);
        }
        c = x.next_sibling();
    }
}

pub fn fill_issues(p: &Rc<PlanPage>) {
    let r = p.report.borrow();
    let (e, w) = (r.count(Severity::Error), r.count(Severity::Warning));
    let s = |n: usize, t: &str| if n == 1 { format!("1 {t}") } else { format!("{n} {t}s") };
    let (t, level) = match (e, w) {
        (0, 0) => ("No problems".into(), if r.issues.is_empty() { "dim" } else { "" }),
        (0, w) => (s(w, "warning"), "warn"),
        (e, 0) => (s(e, "error"), "danger"),
        (e, w) => (format!("{}, {}", s(e, "error"), s(w, "warning")), "danger"),
    };
    ui::set_text(&p.w.issue_label, &t);
    ui::set_level(&p.w.issue_label, level);
    p.w.issues.set_sensitive(!r.issues.is_empty());
    while let Some(x) = p.w.issue_list.first_child() {
        p.w.issue_list.remove(&x);
    }
    let mut all: Vec<_> = r.issues.iter().collect();
    all.sort_by_key(|(_, i)| std::cmp::Reverse(i.severity));
    const MOST: usize = 100;
    for (k, i) in all.iter().take(MOST) {
        let place = match (k, i.item) {
            (PlanKind::Mission, Some(0)) => "Home: ".into(),
            (PlanKind::Mission, Some(n)) => format!("Item {n}: "),
            (PlanKind::Fence, Some(n)) => format!("Fence zone {}: ", n + 1),
            (PlanKind::Rally, Some(n)) => format!("Rally point {}: ", n + 1),
            (k, None) => if *k == PlanKind::Mission { String::new() } else { format!("{}: ", kind_name(*k)) },
        };
        let l = ui::wrapped(&format!("{place}{}", i.message), &[match i.severity { Severity::Error => "danger", Severity::Warning => "warn", Severity::Info => "dim" }]);
        let b = gtk::Button::builder().child(&l).css_classes(["flat"]).build();
        let (w, k, item) = (Rc::downgrade(p), *k, i.item);
        b.connect_clicked(move |_| {
            let (Some(p), Some(n)) = (w.upgrade(), item) else { return };
            p.w.issues.popdown();
            match k {
                PlanKind::Mission => p.show_item(n),
                PlanKind::Fence => { p.set_tab(Tab::Fence); p.change(|d| d.selection.fence = Some(n)); }
                PlanKind::Rally => { p.set_tab(Tab::Rally); p.change(|d| d.selection.rally = [n].into()); }
            }
        });
        p.w.issue_list.append(&b);
    }
    if all.len() > MOST {
        p.w.issue_list.append(&ui::label(&format!("and {} more", all.len() - MOST), &["dim"]));
    }
}
