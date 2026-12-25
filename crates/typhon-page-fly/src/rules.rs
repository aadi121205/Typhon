//! The user's own warnings, such as `alt_rel > 120` or `sats < 8 while armed`, over the values of the grid.
//! The alerts engine watches them; this file parses and edits them.
use crate::fields::{self, Field};
use gtk4 as gtk;
use libadwaita::{self as adw, prelude::*};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::rc::Rc;
use typhon_core::VehicleState;
use typhon_ui::{ui, Ctx};
use typhon_widgets::Level;

pub const KEY: &str = "fly.warnings";
pub const MAX_RULES: usize = 40;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rule {
    pub when: String,
    pub text: String,
    /// "info", "warn" or "danger".
    pub level: String,
    pub speak: bool,
    /// The condition must hold this long.
    pub hold_s: f64,
    /// Said again this often while it lasts; 0 says it once.
    pub repeat_s: f64,
}
impl Default for Rule { fn default() -> Self { Self { when: String::new(), text: String::new(), level: "warn".into(), speak: true, hold_s: 2.0, repeat_s: 30.0 } } }
impl Rule {
    pub fn severity(&self) -> Level { match self.level.as_str() { "danger" => Level::Danger, "info" => Level::Ok, _ => Level::Warn } }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op { Less, LessEq, More, MoreEq, Equal, NotEqual }
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum While { Always, Armed, Flying, Disarmed }

#[derive(Clone, Copy)]
pub struct Condition { pub field: &'static Field, pub op: Op, pub value: f64, pub when: While }

/// `<value> <comparison> <number> [while armed|flying|disarmed]`.
pub fn parse(s: &str) -> Result<Condition, String> {
    let s = s.trim();
    let (cond, when) = match s.split_once(" while ") {
        Some((c, w)) => (c, match w.trim() { "armed" => While::Armed, "flying" => While::Flying, "disarmed" => While::Disarmed, w => return Err(format!("'while {w}' is not known; use armed, flying or disarmed")) }),
        None => (s, While::Always),
    };
    let at = cond.find(['<', '>', '=', '!']).ok_or("write it as: value < number, for example batt < 30")?;
    let (name, rest) = cond.split_at(at);
    let (op, n) = [("<=", Op::LessEq), (">=", Op::MoreEq), ("==", Op::Equal), ("!=", Op::NotEqual), ("<", Op::Less), (">", Op::More), ("=", Op::Equal)].iter().find_map(|(t, o)| rest.strip_prefix(t).map(|n| (*o, n))).ok_or("use one of < <= > >= == !=")?;
    let name = name.trim();
    let field = fields::find(name).ok_or_else(|| format!("there is no value called '{name}'"))?;
    let value = n.trim().parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(|| format!("'{}' is not a number", n.trim()))?;
    Ok(Condition { field, op, value, when })
}

/// The number behind a grid value, which is shown as "12.3k" or "02:15" or "3/8" at times.
pub fn number(t: &str) -> Option<f64> {
    if let Some((c, _)) = t.split_once('/') { return c.parse().ok(); }
    if t.contains(':') { return t.split(':').try_fold(0.0, |a, p| Some(a * 60.0 + p.parse::<f64>().ok()?)); }
    if let Some(k) = t.strip_suffix('k') { return Some(k.parse::<f64>().ok()? * 1000.0); }
    t.parse().ok().filter(|v: &f64| v.is_finite())
}

impl Condition {
    /// An unknown value is never a reason to warn.
    pub fn holds(&self, s: &VehicleState) -> bool {
        if !match self.when { While::Always => true, While::Armed => s.armed, While::Flying => s.airborne(), While::Disarmed => !s.armed } { return false; }
        let Some(v) = number(&(self.field.get)(s)) else { return false };
        match self.op { Op::Less => v < self.value, Op::LessEq => v <= self.value, Op::More => v > self.value, Op::MoreEq => v >= self.value, Op::Equal => (v - self.value).abs() < 1e-9, Op::NotEqual => (v - self.value).abs() >= 1e-9 }
    }
}

pub fn load(ctx: &Ctx) -> Vec<Rule> {
    ctx.config.borrow().extra.get(KEY).and_then(|s| serde_json::from_str::<Vec<Rule>>(s).ok()).unwrap_or_default().into_iter().take(MAX_RULES).collect()
}

struct Row { root: gtk::Box, when: gtk::Entry, text: gtk::Entry, level: gtk::DropDown, speak: gtk::CheckButton, hold: gtk::SpinButton, repeat: gtk::SpinButton }
impl Row {
    fn rule(&self) -> Rule {
        Rule { when: self.when.text().trim().into(), text: self.text.text().trim().into(), level: LEVELS[self.level.selected().min(2) as usize].0.into(), speak: self.speak.is_active(), hold_s: self.hold.value(), repeat_s: self.repeat.value() }
    }
}
const LEVELS: [(&str, &str); 3] = [("info", "Note"), ("warn", "Warning"), ("danger", "Danger")];

/// The editor. `saved` receives the new list.
pub fn edit(ctx: &Rc<Ctx>, saved: impl Fn(Vec<Rule>) + 'static) {
    let dialog = adw::Dialog::builder().title("Custom warnings").content_width(640).content_height(520).build();
    let list = ui::vbox(8); let rows: Rc<RefCell<Vec<Rc<Row>>>> = Default::default();
    let error = ui::wrapped("", &["danger", "caption"]); error.set_widget_name("fly-rule-error");
    let none = ui::wrapped("No warnings of your own yet. Add one, for example: alt_rel > 120, batt < 30, sats < 8 while armed.", &["dim"]);
    let add_row: Rc<dyn Fn(&Rule)> = {
        let (list, rows, error, none) = (list.clone(), rows.clone(), error.clone(), none.clone());
        Rc::new(move |r: &Rule| {
            let n = rows.borrow().len(); if n >= MAX_RULES { return; }
            let entry = |t: &str, hint: &str, name: String| { let e = gtk::Entry::builder().text(t).placeholder_text(hint).hexpand(true).build(); e.set_widget_name(&name); e };
            let when = entry(&r.when, "batt < 30", format!("fly-rule-when{n}")); let text = entry(&r.text, "What to say (optional)", format!("fly-rule-text{n}"));
            let level = gtk::DropDown::from_strings(&LEVELS.map(|l| l.1)); level.set_selected(LEVELS.iter().position(|l| l.0 == r.level).unwrap_or(1) as u32);
            let speak = gtk::CheckButton::with_label("Speak"); speak.set_active(r.speak);
            let spin = |v: f64, max: f64| { let s = gtk::SpinButton::with_range(0.0, max, 1.0); s.set_value(v); s.set_width_chars(4); s };
            let (hold, repeat) = (spin(r.hold_s, 600.0), spin(r.repeat_s, 3600.0));
            let root = ui::vbox(4); root.add_css_class("fly-joy-row");
            let top = ui::hbox(6); top.append(&when); top.append(&text); root.append(&top);
            let low = ui::hbox(6); low.append(&level); low.append(&speak);
            for (l, w) in [("after, s", &hold), ("again every, s", &repeat)] { low.append(&ui::label(l, &["dim", "caption"])); low.append(w); }
            let space = ui::hbox(0); space.set_hexpand(true); low.append(&space);
            let row = Rc::new(Row { root: root.clone(), when: when.clone(), text, level, speak, hold, repeat });
            let (l2, rows2, me, none2) = (list.downgrade(), Rc::downgrade(&rows), Rc::downgrade(&row), none.clone());
            let del = ui::icon_button("user-trash-symbolic", "Remove this warning", move |_| if let (Some(me), Some(rows2), Some(l2)) = (me.upgrade(), rows2.upgrade(), l2.upgrade()) { l2.remove(&me.root); rows2.borrow_mut().retain(|r| !Rc::ptr_eq(r, &me)); none2.set_visible(rows2.borrow().is_empty()); }); del.add_css_class("flat"); low.append(&del); root.append(&low);
            let e2 = error.clone(); when.connect_changed(move |w| { let t = w.text(); let bad = (!t.trim().is_empty()).then(|| parse(&t).err()).flatten(); e2.set_text(&bad.as_deref().map(|e| format!("{t}: {e}")).unwrap_or_default()); ui::set_level(w, if bad.is_some() { "danger" } else { "" }); });
            list.append(&root); rows.borrow_mut().push(row); none.set_visible(false);
        })
    };
    for r in load(ctx) { add_row(&r); }
    none.set_visible(rows.borrow().is_empty());

    let names = ui::wrapped(&fields::FIELDS.iter().map(|f| if f.unit.is_empty() { format!("{} ({})", f.id, f.label.to_lowercase()) } else { format!("{} ({}, {})", f.id, f.label.to_lowercase(), f.unit) }).collect::<Vec<_>>().join("   "), &["dim", "caption"]);
    let help = gtk::Expander::builder().label("Values you can use").child(&names).build();
    let body = ui::vbox(8); ui::margins(&body, 12); body.append(&none); body.append(&list); body.append(&help);
    let add = { let f = add_row.clone(); ui::button("Add a warning", &[], move |_| f(&Rule::default())) }; add.set_widget_name("fly-rule-add");
    let save = { let (c, rows, d, error) = (ctx.clone(), rows.clone(), dialog.downgrade(), error.clone()); ui::button("Save", &["suggested-action"], move |_| {
        let rules: Vec<Rule> = rows.borrow().iter().map(|r| r.rule()).filter(|r| !r.when.is_empty()).collect();
        if let Some((r, e)) = rules.iter().find_map(|r| parse(&r.when).err().map(|e| (r, e))) { return error.set_text(&format!("{}: {e}", r.when)); }
        match serde_json::to_string(&rules) { Ok(s) => { c.save_config(|c| { c.extra.insert(KEY.into(), s); }); saved(rules); if let Some(d) = d.upgrade() { d.close(); } } Err(e) => error.set_text(&e.to_string()) }
    }) }; save.set_widget_name("fly-rule-save");
    let foot = ui::hbox(8); ui::margins(&foot, 12); foot.set_margin_top(0); foot.append(&add); error.set_hexpand(true); foot.append(&error); foot.append(&save);
    let v = ui::vbox(0); v.add_css_class("fly-dialog"); v.append(&adw::HeaderBar::new()); v.append(&ui::scroll(&body)); v.append(&foot);
    dialog.set_child(Some(&v)); dialog.present(Some(&ctx.window));
}

#[cfg(test)]
mod tests {
    use super::*;
    use typhon_core::state::{Battery, Gps};
    #[test]
    fn conditions_parse_and_judge() {
        let mut s = VehicleState::new(typhon_core::VehicleId { sys: 1, comp: 1 });
        let holds = |c: &str, s: &VehicleState| parse(c).unwrap().holds(s);
        for c in ["alt_rel > 120", "batt<30", "sats < 8 while armed", "home_dist >= 1000", "alt_rel != 0"] { assert!(!holds(c, &s), "{c}: unknown must not warn"); }
        s.alt_rel = Some(120.5); s.batteries = vec![Battery { remaining_pct: Some(29), ..Default::default() }]; s.gps = Some(Gps { sats: Some(7), ..Default::default() });
        assert!(holds("alt_rel > 120", &s) && holds("batt<30", &s) && !holds("batt <= 28", &s) && holds("sats = 7", &s));
        assert!(!holds("sats < 8 while armed", &s) && holds("sats < 8 while disarmed", &s));
        s.armed = true; assert!(holds("sats < 8 while armed", &s));
        s.home = Some((0.0, 0.0, 0.0)); (s.lat, s.lon) = (Some(0.2), Some(0.0));
        assert!(holds("home_dist > 20000", &s), "22.2 km is shown as 22.2k");
        for bad in ["", "alt_rel", "height > 3", "batt < x", "batt < 30 while asleep", "batt ~ 3", "batt < inf"] { assert!(parse(bad).is_err(), "{bad}"); }
        assert_eq!((number("02:05"), number("3/8"), number("–"), number("1:01:01")), (Some(125.0), Some(3.0), None, Some(3661.0)));
    }
}
