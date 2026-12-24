//! Function, end points and direction of every output, with live values.
use crate::form::View;
use gtk4 as gtk;
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;
use typhon_ui::ui;
use typhon_widgets::{ServoBars, ServoChannel};

pub fn build(v: &Rc<View>) {
    let n = (1..=32).take_while(|i| v.m.has(&format!("SERVO{i}_FUNCTION"))).count();
    let c = v.card("Live", "What the autopilot sends to each output now."); let bars = ServoBars::new(); let bb = ui::vbox(0); bb.add_css_class("card-body"); bb.append(&bars); c.append(&bb);
    let t = v.card("Outputs", "Set the end points so that a servo never pushes against its stop. For motors use the ESC section instead."); let g = gtk::Grid::builder().row_spacing(6).column_spacing(8).build(); g.add_css_class("card-body"); g.add_css_class("outputs"); t.append(&g);
    for (i, (h, w)) in [("", 1), ("Function", 1), ("Lowest", 1), ("Rest", 1), ("Highest", 1), ("Reverse", 1)].iter().enumerate() { g.attach(&ui::label(h, &["dim", "caption"]), i as i32, 0, *w, 1); }
    let names: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(vec![String::new(); n]));
    for i in 1..=n {
        let r = i as i32; let l = ui::label(&i.to_string(), &["numeric"]); l.set_width_chars(3); g.attach(&l, 0, r, 1, 1); let p = |s: &str| format!("SERVO{i}_{s}"); let f = p("FUNCTION"); let meta = v.m.meta(&f); let w = v.control(&f, meta.as_ref()); w.set_hexpand(true); w.set_size_request(170, -1); g.attach(&w, 1, r, 1, 1);
        for (k, s) in ["MIN", "TRIM", "MAX"].iter().enumerate() { let e = v.number(&p(s), None); e.set_size_request(76, -1); e.set_hexpand(false); if let Some(u) = e.last_child() { u.set_visible(false); }
            if let Some(x) = e.first_child().and_downcast::<gtk::Entry>() { x.set_width_chars(5); } g.attach(&e, 2 + k as i32, r, 1, 1); }
        if v.m.has(&p("REVERSED")) { let s = v.switch(&p("REVERSED")); s.set_widget_name(&format!("param:{}", p("REVERSED"))); s.set_halign(gtk::Align::Start); g.attach(&s, 5, r, 1, 1); }
        let (form, l, names) = (v.f.clone(), l.downgrade(), names.clone()); v.on_sync(move || { let Some(l) = l.upgrade() else { return }; let ch = ["FUNCTION", "MIN", "TRIM", "MAX", "REVERSED"].iter().any(|s| form.is_staged(&format!("SERVO{i}_{s}"))); if ch { l.add_css_class("changed-cell") } else { l.remove_css_class("changed-cell") } let x = form.m.get(&f).unwrap_or(0.0); names.borrow_mut()[i - 1] = if x == 0.0 { String::new() } else { meta.as_ref().and_then(|m| m.value_name(x as f64).map(|s| s.to_string())).unwrap_or_else(|| format!("Function {x:.0}")) }; });
    }
    let m = v.m.clone(); v.on_state(move |_, s| { let names = names.borrow(); let used = names.iter().rposition(|x| !x.is_empty()).map_or(8, |i| i + 1).max(8).min(n); bars.set_channels(&(0..used).map(|i| { let g = |k: &str| m.get(&format!("SERVO{}_{k}", i + 1)); ServoChannel { number: i as u8 + 1, label: names[i].clone(), value: s.and_then(|s| s.servos.get(i).copied()).filter(|v| *v > 0), min: g("MIN").map(|v| v as u16), trim: g("TRIM").map(|v| v as u16), max: g("MAX").map(|v| v as u16), reversed: g("REVERSED").is_some_and(|v| v != 0.0) } }).collect::<Vec<_>>()); });
    let o = v.card("All outputs", ""); for (k, t) in [("SERVO_RATE", "Update rate for servos"), ("SERVO_AUTO_TRIM", "Learn the rest positions in flight"), ("SERVO_32_ENABLE", "Use outputs 17 to 32"), ("SERVO_GPIO_MASK", "Outputs used as on/off pins")] { v.row(&o, &[k], t, ""); }
}
