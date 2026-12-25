//! Drag the parts of the on-screen display to where the pilot wants them.
//!
//! Positions are the `OSDn_item_X`/`_Y` parameters; edits are staged in the page's form and written with it.
use crate::form::{actions, dropdown, named_button, View};
use gtk4 as gtk;
use gtk::{gdk, glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use typhon_core::VehicleState;
use typhon_ui::ui;

/// One part of the display: its sample text and the cells it covers relative to its position.
#[derive(Debug, Clone, Copy)]
struct Shape { dx: i32, dy: i32, w: i32, h: i32 }
fn line(w: i32) -> Shape { Shape { dx: 0, dy: 0, w, h: 1 } }

/// Units letters for OSD_UNITS: height, speed.
fn units(u: u8) -> (&'static str, &'static str) { match u { 1 => ("f", "M"), 2 => ("m", "s"), 3 => ("f", "K"), _ => ("m", "k") } }

/// Sample text with the width that ArduPilot's format string gives it. `live` values replace the made-up ones.
fn sample(item: &str, u: u8, s: Option<&VehicleState>) -> String {
    let (alt_u, spd_u) = units(u);
    let feet = if alt_u == "f" { 3.28084 } else { 1.0 };
    let speed = |ms: f32| ms * match spd_u { "M" => 2.23694, "s" => 1.0, "K" => 1.94384, _ => 3.6 };
    let alt = s.and_then(|s| s.alt_rel).map_or(120.0, |a| a * feet) as i32;
    let bat = s.and_then(|s| s.battery());
    let volt = bat.and_then(|b| b.voltage).unwrap_or(16.2);
    let amps = bat.and_then(|b| b.current).unwrap_or(12.3);
    let used = bat.and_then(|b| b.consumed_mah).unwrap_or(850);
    let gs = speed(s.and_then(|s| s.groundspeed).unwrap_or(12.0)) as i32;
    let aspd = speed(s.and_then(|s| s.airspeed).unwrap_or(14.0)) as i32;
    let home = s.and_then(|s| s.distance_home()).map_or(245.0, |d| d * feet as f64);
    let deg = |v: Option<f32>, d: i32| v.map_or(d, |v| v.round() as i32);
    match item {
        "ALTITUDE" => format!("{alt:4}{alt_u}"),
        "BAT_VOLT" | "BAT2_VLT" => format!("B{volt:4.1}V"),
        "RESTVOLT" => format!("R{volt:4.1}V"),
        "AVGCELLV" | "ACRVOLT" => "B3.92V".into(),
        "CELLVOLT" => "3.92V".into(),
        "RSSI" => format!("R{:2}", s.and_then(|s| s.rc_rssi).map_or(87, |r| (r as u32 * 99 / 254) as u8)),
        "LINK_Q" => "Q99".into(),
        "CURRENT" | "CURRENT2" => format!("{amps:4.1}A"),
        "BATUSED" | "BAT2USED" => format!("{used:4}m"),
        "SATS" => format!("SS{:2}", s.and_then(|s| s.gps.as_ref()).and_then(|g| g.sats).unwrap_or(14)),
        "FLTMODE" => { let m = s.map(|s| s.mode.as_str()).filter(|m| !m.is_empty()).unwrap_or("LOIT"); format!("{:<4}*", m.chars().take(4).collect::<String>()) }
        "MESSAGE" => format!("{:<26}", s.and_then(|s| s.messages.back()).map_or("Messages appear here".into(), |m| m.text.chars().filter(|c| c.is_ascii_graphic() || *c == ' ').take(26).collect::<String>())),
        "GSPEED" => format!("G>{gs:3}{spd_u}"),
        "HOME" => format!("H^{:4.0}{alt_u}", home),
        "HOMEDIST" => format!("H{:4.0}{alt_u}", home),
        "HOMEDIR" => "^".into(),
        "HEADING" => format!("{:3}°", deg(s.and_then(|s| s.heading), 353)),
        "THROTTLE" => format!("{:3}%", s.and_then(|s| s.throttle).unwrap_or(45)),
        "COMPASS" => "W-.-N-.-E".chars().take(9).collect(),
        "WIND" => format!("W>{:3}{spd_u}", 4),
        "ASPEED" | "ASPD1" | "ASPD2" => format!("A{aspd:4}{spd_u}"),
        "VSPEED" => { let c = s.and_then(|s| s.climb).unwrap_or(1.0); format!("{}{:2}{spd_u}", if c < 0.0 { 'v' } else { '^' }, c.abs().round() as i32) }
        "ESCTEMP" | "TEMP" | "BTEMP" | "ATEMP" => " 42C".into(),
        "ESCRPM" => "4.20kR".into(),
        "RPM" => "4200R".into(),
        "ESCAMPS" => format!("{amps:4.1}A"),
        "GPSLAT" => format!("T{:12.7}", s.and_then(|s| s.lat).unwrap_or(-35.3632621)),
        "GPSLONG" => format!("G{:12.7}", s.and_then(|s| s.lon).unwrap_or(149.1652374)),
        "ROLL" => format!("R{:3}°", deg(s.and_then(|s| s.roll), 2).abs()),
        "PITCH" => format!("P{:3}°", deg(s.and_then(|s| s.pitch), 5).abs()),
        "HDOP" => format!("HD{:3.2}", s.and_then(|s| s.gps.as_ref()).and_then(|g| g.hdop).unwrap_or(0.8).min(9.99)),
        "WAYPOINT" => format!("W 3^ 120{alt_u}"),
        "XTRACK" => format!("X   2{alt_u}"),
        "DIST" => format!("D1240{alt_u}"),
        "FLTIME" => "F 12:34".into(),
        "CLIMBEFF" => "^E1.2m".into(),
        "EFF" => "E120m".into(),
        "CLK" => "C12:34".into(),
        "CRSSHAIR" => "+".into(),
        "POWER" => format!("{:4.0}W", (volt * amps).min(9999.0)),
        "BATTBAR" => "[||||]".into(),
        "ARMING" => if s.is_some_and(|s| s.armed) { "ARMED   " } else { "DISARMED" }.into(),
        "PLUSCODE" => "4RPF12+AB34".into(),
        "CALLSIGN" => "CALLSIGN".into(),
        "VTX_PWR" => " 200m".into(),
        "TER_HGT" => format!("{alt:4}{alt_u}T"),
        "FENCE" => "#".into(),
        "RNGF" => format!("r 1.5{alt_u}"),
        "RC_PWR" => "100mW".into(),
        "RSSIDBM" => "R -70d".into(),
        "RC_SNR" => "S 12d".into(),
        "RC_ANT" => "A1".into(),
        "RC_LQ" => "Q 2:99".into(),
        "HORIZON" => "-+-".into(),
        other => other.chars().take(8).collect(),
    }
}

/// Cells covered by an item. `sidebar` is (OSD_SB_H_OFS, OSD_SB_V_EXT).
fn shape(item: &str, sidebar: (i32, i32)) -> Shape {
    match item {
        "HORIZON" => Shape { dx: -4, dy: -4, w: 9, h: 9 },
        "COMPASS" => Shape { dx: -4, dy: 0, w: 9, h: 1 },
        "SIDEBARS" => Shape { dx: 0, dy: 0, w: 17 + sidebar.0.clamp(0, 20) + 4, h: 7 + 2 * sidebar.1.clamp(0, 9) },
        "STATS" => Shape { dx: 0, dy: 0, w: 7, h: 6 },
        _ => line(sample(item, 0, None).chars().count() as i32),
    }
}
/// Parts that are drawn across others on purpose.
fn background(item: &str) -> bool { matches!(item, "HORIZON" | "SIDEBARS" | "CRSSHAIR") }
/// ArduPilot does not draw these itself; it only tells their positions to goggles that ask over MSP (DJI).
fn msp_only(item: &str) -> bool { matches!(item, "CRSSHAIR" | "HOMEDIST" | "HOMEDIR" | "POWER" | "CELLVOLT" | "BATTBAR" | "ARMING") }

/// Whether MSP goggles are set up, which is what makes the MSP-only items mean something.
fn uses_msp(get: impl Fn(&str) -> Option<f32>) -> bool { get("OSD_TYPE") == Some(3.0) || (0..=9).any(|n| matches!(get(&format!("SERIAL{n}_PROTOCOL")).map(|v| v as i32), Some(32 | 33))) }

/// Columns and rows for OSDn_TXT_RES.
fn grid(res: u8) -> (i32, i32) { match res { 1 => (50, 18), 2 => (60, 22), 3 => (53, 20), _ => (30, 16) } }

#[derive(Debug, Clone, PartialEq)]
struct Item { name: String, on: bool, x: i32, y: i32 }
/// Cells (x0, y0, x1, y1), ends excluded.
type Cells = (i32, i32, i32, i32);
fn rect(i: &Item, s: Shape) -> Cells { (i.x + s.dx, i.y + s.dy, i.x + s.dx + s.w, i.y + s.dy + s.h) }

/// Keep the whole item on the screen where it fits; otherwise at least its position.
fn clamp_pos(x: i32, y: i32, s: Shape, cols: i32, rows: i32) -> (i32, i32) {
    let one = |v: i32, d: i32, len: i32, max: i32| if len <= max { v.clamp(-d, max - len - d) } else { v.clamp(0, max - 1) }.max(0);
    (one(x, s.dx, s.w, cols), one(y, s.dy, s.h, rows))
}

/// Items that collide or leave the screen: their names, and one sentence each.
fn problems(items: &[Item], cols: i32, rows: i32, sidebar: (i32, i32)) -> (Vec<String>, Vec<String>) {
    let on: Vec<(&Item, Cells)> = items.iter().filter(|i| i.on).map(|i| (i, rect(i, shape(&i.name, sidebar)))).collect();
    let (mut bad, mut say) = (vec![], vec![]);
    for (i, r) in &on { if r.0 < 0 || r.1 < 0 || r.2 > cols || r.3 > rows { bad.push(i.name.clone()); say.push(format!("{} goes off the screen", i.name)); } }
    for (n, (a, ra)) in on.iter().enumerate() {
        for (b, rb) in on.iter().skip(n + 1) {
            if background(&a.name) || background(&b.name) { continue; }
            if ra.0 < rb.2 && rb.0 < ra.2 && ra.1 < rb.3 && rb.1 < ra.3 { bad.push(a.name.clone()); bad.push(b.name.clone()); say.push(format!("{} and {} overlap", a.name, b.name)); }
        }
    }
    (bad, say)
}

/// Topmost item under a cell; of several, the smallest.
fn hit(items: &[Item], cx: i32, cy: i32, sidebar: (i32, i32)) -> Option<usize> {
    items.iter().enumerate().filter(|(_, i)| i.on).filter_map(|(n, i)| { let s = shape(&i.name, sidebar); let r = rect(i, s); (cx >= r.0 && cx < r.2 && cy >= r.1 && cy < r.3).then_some((s.w * s.h, n)) }).min().map(|x| x.1)
}

/// Cell size and left edge of the grid inside an area.
fn geometry(w: f64, h: f64, cols: i32, rows: i32) -> (f64, f64, f64) {
    let aspect = if cols == 30 { 0.70 } else { 0.64 };
    let cw = (w / cols as f64).min(h * aspect / rows as f64);
    (cw, cw / aspect, ((w - cw * cols as f64) / 2.0).max(0.0))
}

/// Parameters of a screen item, as the vehicle names them.
fn name(screen: u8, item: &str, part: &str) -> String { format!("OSD{screen}_{item}_{part}") }
/// The items a screen really has, in the order of their names.
fn item_names<'a>(params: impl Iterator<Item = &'a String> + Clone, screen: u8) -> Vec<String> {
    let prefix = format!("OSD{screen}_"); let all: std::collections::HashSet<&str> = params.clone().map(|s| s.as_str()).collect();
    params.filter_map(|p| p.strip_prefix(&prefix)?.strip_suffix("_EN")).filter(|i| all.contains(name(screen, i, "X").as_str()) && all.contains(name(screen, i, "Y").as_str())).map(str::to_string).collect()
}

// Kept here so that they survive the rebuilds that follow new documentation or parameters.
thread_local!(static SCREEN: Cell<u8> = const { Cell::new(1) });
thread_local!(static SELECTED: RefCell<Option<String>> = const { RefCell::new(None) });

struct Ed { f: Rc<crate::form::Form>, screen: u8, names: Vec<String>, live: RefCell<Option<VehicleState>>, texts: RefCell<Vec<String>> }
impl Ed {
    fn selected(&self) -> Option<String> { SELECTED.with_borrow(Clone::clone) }
    fn select(&self, n: Option<String>) { SELECTED.set(n); }
    fn get(&self, p: &str, d: f32) -> f32 { self.f.value(p).unwrap_or(d) }
    fn items(&self) -> Vec<Item> { self.names.iter().map(|n| Item { name: n.clone(), on: self.get(&name(self.screen, n, "EN"), 0.0) != 0.0, x: self.get(&name(self.screen, n, "X"), 0.0) as i32, y: self.get(&name(self.screen, n, "Y"), 0.0) as i32 }).collect() }
    fn grid(&self) -> (i32, i32) { grid(self.get(&format!("OSD{}_TXT_RES", self.screen), 0.0) as u8) }
    fn sidebar(&self) -> (i32, i32) { (self.get("OSD_SB_H_OFS", 0.0) as i32, self.get("OSD_SB_V_EXT", 0.0) as i32) }
    fn units(&self) -> u8 { self.get("OSD_UNITS", 0.0) as u8 }
    fn samples(&self) -> Vec<String> { let l = self.live.borrow(); self.names.iter().map(|n| sample(n, self.units(), l.as_ref())).collect() }
    fn place(&self, item: &str, x: i32, y: i32) {
        let (c, r) = self.grid(); let (x, y) = clamp_pos(x, y, shape(item, self.sidebar()), c, r);
        let (px, py) = (name(self.screen, item, "X"), name(self.screen, item, "Y"));
        if self.get(&px, 0.0) as i32 != x || self.get(&py, 0.0) as i32 != y { self.f.stage_all([(px, x as f32), (py, y as f32)]); }
    }
    fn draw(&self, cr: &gtk::cairo::Context, w: f64, h: f64, focused: bool) {
        let (cols, rows) = self.grid(); let (cw, ch, left) = geometry(w, h, cols, rows); let (gw, gh) = (cw * cols as f64, ch * rows as f64);
        // The preview stands for video, so it is dark in both themes.
        cr.set_source_rgb(0.11, 0.13, 0.15); cr.rectangle(left, 0.0, gw, gh); let _ = cr.fill();
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.07); cr.set_line_width(1.0);
        for i in 0..=cols { let x = (left + i as f64 * cw).floor() + 0.5; cr.move_to(x, 0.0); cr.line_to(x, gh); }
        for i in 0..=rows { let y = (i as f64 * ch).floor() + 0.5; cr.move_to(left, y); cr.line_to(left + gw, y); }
        let _ = cr.stroke();
        cr.select_font_face("monospace", gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Bold); cr.set_font_size((ch * 0.82).min(cw * 1.55));
        let text = |x: i32, y: i32, t: &str| for (n, c) in t.chars().enumerate() {
            let col = x + n as i32; if col < 0 || col >= cols || y < 0 || y >= rows { continue; }
            let s = c.to_string(); let Ok(e) = cr.text_extents(&s) else { continue };
            cr.move_to(left + col as f64 * cw + (cw - e.x_advance()) / 2.0, y as f64 * ch + ch * 0.79); let _ = cr.show_text(&s);
        };
        if cols == 30 {
            cr.set_source_rgba(1.0, 0.8, 0.3, 0.55); cr.set_dash(&[4.0, 4.0], 0.0); cr.move_to(left, 13.0 * ch); cr.line_to(left + gw, 13.0 * ch); let _ = cr.stroke(); cr.set_dash(&[], 0.0);
        }
        let items = self.items(); let samples = self.samples(); let sb = self.sidebar(); let (bad, _) = problems(&items, cols, rows, sb); let sel = self.selected();
        // Backgrounds first.
        for pass in [true, false] {
            for (i, t) in items.iter().zip(&samples) {
                if !i.on || background(&i.name) != pass { continue; }
                let s = shape(&i.name, sb); let r = rect(i, s); let chosen = sel.as_deref() == Some(&i.name); let wrong = bad.contains(&i.name);
                let (bx, by, bw, bh) = (left + r.0 as f64 * cw, r.1 as f64 * ch, s.w as f64 * cw, s.h as f64 * ch);
                if wrong { cr.set_source_rgba(1.0, 0.42, 0.38, 0.35); cr.rectangle(bx, by, bw, bh); let _ = cr.fill(); }
                if chosen { cr.set_source_rgba(0.29, 0.64, 1.0, 0.30); cr.rectangle(bx, by, bw, bh); let _ = cr.fill(); }
                if chosen || s.h > 1 { if chosen { cr.set_source_rgb(0.29, 0.64, 1.0); cr.set_line_width(2.0); } else { cr.set_source_rgba(1.0, 1.0, 1.0, 0.25); cr.set_line_width(1.0); } cr.rectangle(bx, by, bw, bh); let _ = cr.stroke(); }
                cr.set_source_rgb(0.95, 0.96, 0.97);
                match i.name.as_str() {
                    "HORIZON" => text(i.x - 1, i.y, t),
                    "SIDEBARS" => for k in 0..s.h { text(i.x, i.y + k, "|"); text(i.x + s.w - 5, i.y + k, "|"); },
                    "STATS" => for (k, l) in ["  MAX", "G  42k", " 31.5A", "  120m", "H 245m", "D1240m"].iter().enumerate() { text(i.x, i.y + k as i32, l); },
                    "COMPASS" => text(i.x - 4, i.y, t),
                    _ => text(i.x, i.y, t),
                }
            }
        }
        if focused { cr.set_source_rgb(0.29, 0.64, 1.0); cr.set_line_width(2.0); cr.rectangle(left + 1.0, 1.0, gw - 2.0, gh - 2.0); let _ = cr.stroke(); }
    }
}

fn label_of(item: &str) -> String { if msp_only(item) { format!("{item} (MSP)") } else { item.into() } }

fn canvas(v: &Rc<View>, ed: &Rc<Ed>, to: &gtk::Box) -> gtk::DrawingArea {
    let a = gtk::DrawingArea::builder().content_height(330).content_width(480).hexpand(true).focusable(true).build(); a.set_widget_name("osd-canvas"); a.add_css_class("card-body");
    a.update_property(&[gtk::accessible::Property::Label("Preview of the on-screen display. Drag an item, or select it and use the arrow keys.")]);
    { let e = ed.clone(); a.set_draw_func(move |a, cr, w, h| e.draw(cr, w as f64, h as f64, a.has_focus())); }
    // What is being dragged, and where it was.
    let held: Rc<RefCell<Option<(String, i32, i32)>>> = Default::default();
    let drag = gtk::GestureDrag::new();
    { let (e, held, f) = (ed.clone(), held.clone(), v.f.clone()); let w = a.downgrade(); drag.connect_drag_begin(move |_, x, y| {
        let Some(a) = w.upgrade() else { return }; a.grab_focus(); let (c, r) = e.grid(); let (cw, ch, left) = geometry(a.width() as f64, a.height() as f64, c, r);
        let items = e.items(); let got = hit(&items, ((x - left) / cw).floor() as i32, (y / ch).floor() as i32, e.sidebar());
        *held.borrow_mut() = got.map(|n| (items[n].name.clone(), items[n].x, items[n].y)); e.select(got.map(|n| items[n].name.clone())); f.refresh();
    }); }
    { let (e, held) = (ed.clone(), held.clone()); let w = a.downgrade(); drag.connect_drag_update(move |_, ox, oy| {
        let Some(a) = w.upgrade() else { return }; let Some((n, x, y)) = held.borrow().clone() else { return }; let (c, r) = e.grid(); let (cw, ch, _) = geometry(a.width() as f64, a.height() as f64, c, r);
        e.place(&n, x + (ox / cw).round() as i32, y + (oy / ch).round() as i32);
    }); }
    a.add_controller(drag);
    let keys = gtk::EventControllerKey::new();
    { let (e, f) = (ed.clone(), v.f.clone()); keys.connect_key_pressed(move |_, k, _, m| {
        let Some(n) = e.selected() else { return glib::Propagation::Proceed };
        let step = if m.contains(gdk::ModifierType::SHIFT_MASK) { 5 } else { 1 };
        let (dx, dy) = match k { gdk::Key::Left => (-step, 0), gdk::Key::Right => (step, 0), gdk::Key::Up => (0, -step), gdk::Key::Down => (0, step), gdk::Key::Delete => { f.stage(&name(e.screen, &n, "EN"), 0.0); return glib::Propagation::Stop; } _ => return glib::Propagation::Proceed };
        let (x, y) = (e.get(&name(e.screen, &n, "X"), 0.0) as i32, e.get(&name(e.screen, &n, "Y"), 0.0) as i32); e.place(&n, x + dx, y + dy); glib::Propagation::Stop
    }); }
    a.add_controller(keys);
    { let w = a.downgrade(); let k = gtk::EventControllerFocus::new(); let w2 = w.clone(); k.connect_enter(move |_| if let Some(a) = w.upgrade() { a.queue_draw() }); k.connect_leave(move |_| if let Some(a) = w2.upgrade() { a.queue_draw() }); a.add_controller(k); }
    to.append(&a); a
}

pub fn build(v: &Rc<View>) {
    let screens: Vec<u8> = (1..=4).filter(|n| v.m.has(&format!("OSD{n}_ENABLE")) || !item_names(v.m.params.borrow().keys(), *n).is_empty()).collect();
    if v.m.get("OSD_TYPE") == Some(0.0) || screens.is_empty() {
        let c = v.card("The on-screen display is off", "Choose the kind of display that is wired, write it, and restart the autopilot. The screens and their items appear after that.");
        v.row(&c, &["OSD_TYPE"], "Display", ""); if screens.is_empty() { return; }
    }
    let first = SCREEN.get(); let first = if screens.contains(&first) { first } else { screens[0] };
    // Each screen is a view of its own inside this one, built when it is chosen.
    let pick = ui::hbox(0); pick.add_css_class("linked"); pick.set_halign(gtk::Align::Start); v.root.append(&pick);
    let host = ui::vbox(0); v.root.append(&host);
    let shown: Rc<RefCell<Option<Rc<View>>>> = Default::default();
    let show = { let (f, host, shown, screens) = (v.f.clone(), host.downgrade(), shown.clone(), screens.clone()); Rc::new(move |n: u8| {
        let Some(host) = host.upgrade() else { return }; SCREEN.set(n); while let Some(w) = host.first_child() { host.remove(&w); }
        let sub = View::new(&f, false); one_screen(&sub, &screens, n); host.append(&sub.root); *shown.borrow_mut() = Some(sub.clone()); sub.run_sync();
    }) };
    let mut group: Option<gtk::ToggleButton> = None;
    for n in &screens {
        let b = gtk::ToggleButton::with_label(&format!("Screen {n}")); b.set_widget_name(&format!("osd-screen:{n}")); b.set_group(group.as_ref()); b.set_active(*n == first); group.get_or_insert_with(|| b.clone());
        let (show, n) = (show.clone(), *n); b.connect_toggled(move |b| if b.is_active() { let show = show.clone(); glib::idle_add_local_once(move || show(n)); }); pick.append(&b);
    }
    show(first);
    let s = shown.clone(); v.on_sync(move || { let x = s.borrow().clone(); if let Some(x) = x { x.run_sync(); } });
    v.on_state(move |c, st| { let x = shown.borrow().clone(); if let Some(x) = x { x.run_state(c, st); } });
}

/// The firmware lists the items of a screen only while the screen is on.
fn screen_on(v: &View, screen: u8) -> bool { v.m.get(&format!("OSD{screen}_ENABLE")) != Some(0.0) }

fn one_screen(v: &Rc<View>, screens: &[u8], screen: u8) {
    if !screen_on(v, screen) {
        let c = v.card(&format!("Screen {screen} is off"), "Switch it on and press Write. Its items appear here after that.");
        v.row(&c, &[&format!("OSD{screen}_ENABLE")], "Use this screen", ""); return;
    }
    let msp = uses_msp(|n| v.m.get(n));
    let names = item_names(v.m.params.borrow().keys(), screen).into_iter().filter(|n| msp || !msp_only(n)).collect();
    let ed = Rc::new(Ed { f: v.f.clone(), screen, names, live: Default::default(), texts: Default::default() });
    let c = v.card("Layout", "Drag an item, or click it and use the arrow keys (Shift: five cells; Delete: hide). Samples show live values where there are any. Nothing is sent until you press Write.");
    let area = canvas(v, &ed, &c);
    let chosen = ui::wrapped("", &["card-body", "numeric"]); chosen.set_widget_name("osd-selected"); c.append(&chosen);
    let warn = ui::wrapped("", &["card-body"]); warn.set_widget_name("osd-warn"); c.append(&warn);
    let others: Vec<u8> = screens.iter().copied().filter(|n| *n != screen && screen_on(v, *n)).collect();
    let from = dropdown(&others.iter().map(|n| format!("Screen {n}")).collect::<Vec<_>>()); from.set_widget_name("osd-from"); from.set_valign(gtk::Align::Center);
    let (e, f, o, d) = (ed.clone(), v.f.clone(), others.clone(), from.clone());
    let copy = named_button("osd-copy", "Copy layout from", &[], move |_| {
        let Some(src) = o.get(d.selected() as usize).copied() else { return };
        let changes: Vec<(String, f32)> = e.names.iter().flat_map(|n| ["EN", "X", "Y"].map(|p| (name(e.screen, n, p), f.value(&name(src, n, p))))).filter_map(|(n, v)| Some((n, v?))).collect();
        f.stage_all(changes);
    });
    let (e, f, m) = (ed.clone(), v.f.clone(), v.m.clone());
    let reset = named_button("osd-reset", "Reset this screen", &[], move |_| {
        let changes: Vec<(String, f32)> = e.names.iter().flat_map(|n| ["EN", "X", "Y"].map(|p| name(e.screen, n, p))).filter_map(|n| Some((n.clone(), m.param(&n)?.default?))).collect();
        if changes.is_empty() { m.ctx().error("The vehicle did not report default values"); } else { f.stage_all(changes); }
    });
    reset.set_tooltip_text(Some("Stage the firmware's default items and positions"));
    actions(&c, &[copy.upcast_ref(), from.upcast_ref(), reset.upcast_ref()]); if others.is_empty() { copy.set_visible(false); from.set_visible(false); }

    let list = v.card("Items", if msp { "Tick what should be on this screen. Items marked MSP are shown only by goggles that ask over MSP." } else { "Tick what should be on this screen." });
    let flow = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).homogeneous(true).min_children_per_line(3).max_children_per_line(5).build(); flow.add_css_class("card-body"); list.append(&flow);
    for n in &ed.names {
        let b = gtk::CheckButton::with_label(&label_of(n)); b.set_widget_name(&format!("osd-item:{n}")); let p = name(screen, n, "EN"); let quiet = Rc::new(Cell::new(false));
        { let (e, f, p, q, n) = (ed.clone(), v.f.clone(), p.clone(), quiet.clone(), n.clone()); b.connect_toggled(move |b| if !q.get() {
            if b.is_active() { e.select(Some(n.clone())); let (x, y) = (e.get(&name(e.screen, &n, "X"), 0.0) as i32, e.get(&name(e.screen, &n, "Y"), 0.0) as i32); e.place(&n, x, y); }
            f.stage(&p, b.is_active() as u8 as f32);
        }); }
        let (f, w) = (v.f.clone(), b.downgrade()); v.on_sync(move || if let Some(b) = w.upgrade() { let on = f.value(&p).is_some_and(|v| v != 0.0); if b.is_active() != on { quiet.set(true); b.set_active(on); quiet.set(false); } });
        flow.append(&b);
    }
    let top = v.card("This screen", "A transmitter switch chooses which screen is shown.");
    v.row(&top, &[&format!("OSD{screen}_ENABLE")], "Use this screen", "");
    v.row(&top, &[&format!("OSD{screen}_CHAN_MIN")], "Shown when the screen switch is above", "");
    v.row(&top, &[&format!("OSD{screen}_CHAN_MAX")], "and below", "");
    v.row(&top, &[&format!("OSD{screen}_TXT_RES")], "Text grid", "HD grids work only with DisplayPort (OSD_TYPE 5).");

    let units = v.card("Units and battery", "These apply to every screen.");
    v.row(&units, &["OSD_UNITS"], "Units", ""); v.row(&units, &["OSD_CELL_COUNT"], "Battery cells", ""); v.row(&units, &["OSD_SW_METHOD"], "Screen switch works by", ""); v.row(&units, &["OSD_CHAN"], "Screen switch channel", "");

    let (e, a) = (ed.clone(), area.downgrade());
    v.on_sync(move || {
        let (cols, rows) = e.grid(); let items = e.items(); let (_, say) = problems(&items, cols, rows, e.sidebar());
        let more = say.len().saturating_sub(4);
        let t = if say.is_empty() { "No items overlap or leave the screen.".into() } else { format!("! {}{}", say.iter().take(4).cloned().collect::<Vec<_>>().join(". "), if more > 0 { format!(" … and {more} more") } else { String::new() }) };
        ui::set_text(&warn, &t); ui::set_level(&warn, if say.is_empty() { "dim" } else { "warn" });
        let sel = e.selected().and_then(|n| items.iter().find(|i| i.name == n).cloned());
        ui::set_text(&chosen, &sel.map_or_else(|| format!("{cols} × {rows} cells. Nothing selected."), |i| format!("{}: column {}, line {}{}", i.name, i.x, i.y, if i.on { "" } else { " (hidden)" })));
        if let Some(a) = a.upgrade() { a.queue_draw(); }
    });
    let (e, a) = (ed.clone(), area.downgrade());
    v.on_state(move |_, s| {
        *e.live.borrow_mut() = s.cloned(); let t = e.samples();
        if *e.texts.borrow() != t { *e.texts.borrow_mut() = t; if let Some(a) = a.upgrade() { a.queue_draw(); } }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(n: &str, x: i32, y: i32) -> Item { Item { name: n.into(), on: true, x, y } }
    #[test] fn widths_match_the_firmware_formats() {
        for (n, w) in [("ALTITUDE", 5), ("BAT_VOLT", 6), ("MESSAGE", 26), ("HOME", 7), ("GSPEED", 6), ("GPSLAT", 13), ("HDOP", 6), ("WAYPOINT", 9), ("FLTIME", 7), ("PLUSCODE", 11)] { assert_eq!(shape(n, (0, 0)).w, w, "{n}"); }
        assert_eq!((shape("HORIZON", (0, 0)).w, shape("SIDEBARS", (0, 2)).h), (9, 11));
        // No sample may be wider than its box on a made-up extreme.
        for u in 0..4 { assert_eq!(sample("ALTITUDE", u, None).chars().count(), 5); }
    }
    #[test] fn overlap_and_edges() {
        let (bad, say) = problems(&[item("ALTITUDE", 2, 1), item("SATS", 5, 1), item("HORIZON", 5, 4), item("MESSAGE", 10, 14), Item { on: false, ..item("RSSI", 2, 1) }], 30, 16, (0, 0));
        assert_eq!(say, ["MESSAGE goes off the screen", "ALTITUDE and SATS overlap"]); assert!(bad.contains(&"SATS".into()));
        assert!(problems(&[item("ALTITUDE", 2, 1), item("SATS", 7, 1)], 30, 16, (0, 0)).1.is_empty());
    }
    #[test] fn positions_stay_on_screen() {
        assert_eq!(clamp_pos(40, 20, shape("ALTITUDE", (0, 0)), 30, 16), (25, 15));
        assert_eq!(clamp_pos(-3, -1, shape("ALTITUDE", (0, 0)), 30, 16), (0, 0));
        assert_eq!(clamp_pos(0, 0, shape("HORIZON", (0, 0)), 30, 16), (4, 4));
        assert_eq!(clamp_pos(99, 0, shape("SIDEBARS", (20, 0)), 30, 16).0, 29);
    }
    #[test] fn picking() {
        let v = [item("HORIZON", 14, 8), item("ALTITUDE", 12, 8)];
        assert_eq!(hit(&v, 13, 8, (0, 0)), Some(1)); assert_eq!(hit(&v, 14, 5, (0, 0)), Some(0)); assert_eq!(hit(&v, 0, 0, (0, 0)), None);
    }
    #[test] fn only_what_the_vehicle_has() {
        let p: Vec<String> = ["OSD1_ALTITUDE_EN", "OSD1_ALTITUDE_X", "OSD1_ALTITUDE_Y", "OSD1_ENABLE", "OSD1_LINK_Q_EN", "OSD1_LINK_Q_X", "OSD1_LINK_Q_Y", "OSD1_BROKEN_EN", "OSD2_SATS_EN", "OSD_TYPE"].map(String::from).into();
        assert_eq!(item_names(p.iter(), 1), ["ALTITUDE", "LINK_Q"]); assert!(item_names(p.iter(), 2).is_empty());
    }
    #[test] fn msp_items_only_with_msp() {
        assert!(!uses_msp(|n| (n == "OSD_TYPE").then_some(1.0))); assert!(uses_msp(|n| (n == "OSD_TYPE").then_some(3.0))); assert!(uses_msp(|n| (n == "SERIAL2_PROTOCOL").then_some(33.0)));
    }
    #[test] fn grids_fit() {
        for res in 0..4 { let (c, r) = grid(res); let (cw, ch, left) = geometry(700.0, 330.0, c, r); assert!(cw * c as f64 <= 700.1 && ch * r as f64 <= 330.1 && left >= 0.0); }
    }
}
