//! Several vehicles at once: a compact list and commands to all that are ticked.
use crate::procedures as pr;
use gtk::prelude::*;
use gtk4 as gtk;
fn down(p: &gtk::glib::WeakRef<gtk::Popover>) { if let Some(p) = p.upgrade() { p.popdown(); } }
use std::cell::RefCell;
use std::rc::Rc;
use typhon_core::{Result, Vehicle, VehicleId, VehicleState};
use typhon_ui::{ui, Ctx};

struct Row { id: VehicleId, root: gtk::Box, tick: gtk::CheckButton, name: gtk::Button, mode: gtk::Label, battery: gtk::Label, alt: gtk::Label, armed: gtk::Label }
pub struct Swarm { pub root: gtk::Box, list: gtk::Box, rows: RefCell<Vec<Row>>, ctx: Rc<Ctx>, send: gtk::MenuButton }

/// "Vehicle 2: mode RTL: denied" lines, or None when all agreed.
pub fn summary(what: &str, results: &[(u8, Result<()>)]) -> std::result::Result<String, String> {
    let bad: Vec<_> = results.iter().filter_map(|(n, r)| r.as_ref().err().map(|e| format!("vehicle {n}: {e}"))).collect(); let ok = results.len() - bad.len();
    if bad.is_empty() { Ok(format!("{what}: all {ok} vehicles")) } else { Err(format!("{what}: {ok} of {} vehicles; {}", results.len(), bad.join("; "))) }
}
/// Every vehicle gets its own thread, so that one that does not answer cannot delay the others.
pub fn send_all(v: Vec<Vehicle>, f: impl Fn(&Vehicle) -> Result<()> + Send + Sync + 'static) -> Vec<(u8, Result<()>)> {
    std::thread::scope(|s| { let f = &f; let h: Vec<_> = v.iter().map(|v| (v.id.sys, s.spawn(move || f(v)))).collect(); h.into_iter().map(|(n, h)| (n, h.join().unwrap_or_else(|_| Err(typhon_core::Error::Invalid("internal error".into()))))).collect() })
}
/// Modes that all of these vehicles have.
pub fn common(lists: &[Vec<String>]) -> Vec<String> { let Some(f) = lists.first() else { return vec![] }; f.iter().filter(|m| lists.iter().all(|l| l.contains(m))).cloned().collect() }

impl Swarm {
    pub fn new(ctx: &Rc<Ctx>) -> Rc<Self> {
        let root = ui::vbox(4); root.add_css_class("map-overlay"); root.add_css_class("fly-swarm"); root.set_halign(gtk::Align::Start); root.set_visible(false); root.set_widget_name("fly-swarm");
        let list = ui::vbox(0); let sc = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(170).child(&list).build(); root.append(&sc);
        let send = gtk::MenuButton::builder().label("Send to ticked…").css_classes(["fly-small"]).build(); send.set_widget_name("fly-swarm-send"); root.append(&send);
        let me = Rc::new(Self { root, list, rows: Default::default(), ctx: ctx.clone(), send }); let w = Rc::downgrade(&me); me.send.set_create_popup_func(move |b| if let Some(s) = w.upgrade() { b.set_popover(Some(&s.menu())); }); me
    }
    fn ticked(&self) -> Vec<Vehicle> { self.rows.borrow().iter().filter(|r| r.tick.is_active()).map(|r| self.ctx.hub.vehicle(r.id)).collect() }
    fn menu(self: &Rc<Self>) -> gtk::Popover {
        let pop = gtk::Popover::new(); let b = ui::vbox(6); let v = self.ticked();
        if v.is_empty() { b.append(&ui::label("Tick the vehicles first", &["dim"])); pop.set_child(Some(&b)); return pop; }
        let g = gtk::Grid::builder().column_homogeneous(true).row_spacing(6).column_spacing(6).build();
        let add = |i: i32, name: &str, id: &str, danger: bool, f: fn(&Vehicle) -> Result<()>| { let (w, p, n) = (Rc::downgrade(self), pop.downgrade(), name.to_string()); let x = ui::button(name, &[], move |_| { down(&p); if let Some(s) = w.upgrade() { s.ask(&n, danger, f); } }); x.set_widget_name(id); g.attach(&x, i % 2, i / 2, 1, 1); };
        add(0, "RTL", "fly-swarm-rtl", false, pr::rtl); add(1, "Hold", "fly-swarm-hold", false, pr::hold); add(2, "Arm", "fly-swarm-arm", true, |v| v.arm(false)); add(3, "Disarm", "fly-swarm-disarm", true, |v| if v.state()?.airborne() { Err(typhon_core::Error::Invalid("is flying".into())) } else { v.disarm(false) }); b.append(&g);
        let m = common(&v.iter().map(|v| v.modes().into_iter().map(|m| m.1).collect()).collect::<Vec<_>>());
        if !m.is_empty() { let r = ui::hbox(6); let d = gtk::DropDown::from_strings(&m.iter().map(String::as_str).collect::<Vec<_>>()); d.set_hexpand(true); r.append(&d); let (w, p) = (Rc::downgrade(self), pop.downgrade()); r.append(&ui::button("Set mode", &[], move |_| { down(&p); if let (Some(s), Some(n)) = (w.upgrade(), m.get(d.selected() as usize).cloned()) { s.ask(&format!("Mode {n}"), false, move |v| v.set_mode(&n)); } })); b.append(&r); }
        pop.set_child(Some(&b)); pop
    }
    fn ask(self: &Rc<Self>, what: &str, danger: bool, f: impl Fn(&Vehicle) -> Result<()> + Send + Sync + 'static) {
        let v = self.ticked(); if v.is_empty() { return; }
        let names = v.iter().map(|v| match self.ctx.hub.snapshot(v.id) { Some(s) => format!("Vehicle {}: {:?}, {}{}", v.id.sys, s.class, s.mode, if s.armed { ", armed" } else { "" }), None => format!("Vehicle {}", v.id.sys) }).collect::<Vec<_>>().join("\n"); let w = what.to_string();
        self.ctx.confirm(&format!("{what} for {} vehicles?", v.len()), &names, what, danger, move |c| c.run(move || send_all(v, f), move |c, r| match summary(&w, &r) { Ok(t) => c.toast(&t), Err(t) => c.error(&t) }));
    }
    fn sync(self: &Rc<Self>, ids: &[VehicleId]) {
        if self.rows.borrow().iter().map(|r| r.id).eq(ids.iter().copied()) { return; }
        // A vehicle keeps its tick when others come and go.
        let off: Vec<_> = self.rows.borrow().iter().filter(|r| !r.tick.is_active()).map(|r| r.id).collect(); for r in self.rows.take() { self.list.remove(&r.root); }
        *self.rows.borrow_mut() = ids.iter().map(|id| {
            let root = ui::hbox(8); let tick = gtk::CheckButton::builder().active(!off.contains(id)).tooltip_text("Include in commands to several vehicles").build(); let l = |n: i32| { let l = ui::label("", &["numeric"]); l.set_width_chars(n); l };
            let (c, i) = (self.ctx.clone(), *id); let name = ui::button("", &["flat", "fly-small"], move |_| c.select(i)); name.set_tooltip_text(Some("Show and control this vehicle")); name.set_widget_name(&format!("fly-select-{}", id.sys));
            let (mode, battery, alt, armed) = (l(9), l(4), l(6), l(8)); battery.set_xalign(1.0); alt.set_xalign(1.0);
            root.append(&tick); root.append(&name); for x in [&mode, &battery, &alt, &armed] { root.append(x); } self.list.append(&root); Row { id: *id, root, tick, name, mode, battery, alt, armed }
        }).collect();
    }
    pub fn update(self: &Rc<Self>, states: &[Rc<VehicleState>]) {
        let ids: Vec<_> = states.iter().map(|s| s.id).collect(); self.root.set_visible(ids.len() > 1); if ids.len() < 2 { self.sync(&[]); return; } self.sync(&ids); let sel = self.ctx.vehicle().map(|v| v.id);
        for (r, s) in self.rows.borrow().iter().zip(states) {
            let n = format!("{} {:?}", s.id.sys, s.class); if r.name.label().as_deref() != Some(&n) { r.name.set_label(&n); } let on = sel == Some(s.id); if r.name.has_css_class("fly-now") != on { if on { r.name.add_css_class("fly-now") } else { r.name.remove_css_class("fly-now") } }
            let lost = s.link_lost(); ui::set_text(&r.mode, &s.mode); let b = s.battery().and_then(|b| b.remaining_pct); ui::set_text(&r.battery, &b.map(|p| format!("{p}%")).unwrap_or("–".into())); ui::set_level(&r.battery, if lost { "dim" } else { match b { Some(0..=15) => "danger", Some(16..=25) => "warn", _ => "" } });
            ui::set_text(&r.alt, &format!("{} m", ui::num(s.alt_rel, 0))); ui::set_level(&r.alt, if lost { "dim" } else { "" }); ui::set_level(&r.mode, if lost { "dim" } else { "" });
            ui::set_text(&r.armed, if lost { "LOST" } else if s.armed { "ARMED" } else { "disarmed" }); ui::set_level(&r.armed, if lost || s.armed { "danger" } else { "dim" });
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn results_name_the_vehicle_that_refused() {
        let e = || Err(typhon_core::Error::Invalid("denied".into()));
        assert_eq!(summary("RTL", &[(1, Ok(())), (2, Ok(()))]), Ok("RTL: all 2 vehicles".into()));
        assert_eq!(summary("RTL", &[(1, Ok(())), (2, e())]), Err("RTL: 1 of 2 vehicles; vehicle 2: denied".into()));
    }
    #[test]
    fn only_shared_modes_are_offered() { let l = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>(); assert_eq!(common(&[l("AUTO RTL LOITER"), l("MANUAL RTL AUTO")]), ["AUTO", "RTL"]); assert!(common(&[]).is_empty()); }
}
