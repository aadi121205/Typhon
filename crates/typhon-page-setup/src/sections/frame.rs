//! Frame class and type, with a drawing of the motors.
use crate::diagram::{place, spin, Diagram};
use crate::form::View;
use crate::logic::layout;
use gtk4 as gtk;
use gtk::prelude::*;
use std::rc::Rc;
use typhon_ui::ui;

pub fn build(v: &Rc<View>) {
    if v.m.facts(|f| f.rover()) { let c = v.card("Type of vehicle", "Skid steering and omni drives are set by the functions of the servo outputs and the frame type."); v.row(&c, &["FRAME_CLASS"], "Vehicle", ""); v.row(&c, &["FRAME_TYPE"], "Omni or legged frame", "Leave at Undefined for normal and skid steering."); return; }
    if v.m.facts(|f| f.plane()) {
        let c = v.card("Wing and tail", "ArduPlane learns the shape of a fixed wing (normal tail, V-tail, elevons) from the functions given to the servo outputs."); v.row(&c, &["Q_ENABLE"], "Lift motors for vertical take-off (QuadPlane)", "Switching this on adds the settings for the lift motors after a moment.");
        if !v.m.facts(|f| f.quadplane()) { return; }
    }
    let Some(class) = v.m.pick(&["FRAME_CLASS", "Q_FRAME_CLASS"]) else { return }; let class = if v.m.facts(|f| f.plane()) { "Q_FRAME_CLASS" } else { class }; let kind = if class == "Q_FRAME_CLASS" { "Q_FRAME_TYPE" } else { "FRAME_TYPE" };
    let c = v.card("Motor layout", "Number inside each circle: output that the motor is connected to. The arrow shows which way it turns; the red triangle points forward.");
    v.row(&c, &[class], "Number of motors", "");
    let b = ui::hbox(20); b.add_css_class("card-body"); let d = Diagram::new(250, false); d.area.set_widget_name("frame-diagram"); let words = ui::label("", &["numeric"]); words.set_valign(gtk::Align::Center); b.append(&d.area); b.append(&words); c.append(&b);
    let none = ui::wrapped("There is no drawing for this frame. See its page in the ArduPilot wiki for the motor order.", &["dim"]); none.add_css_class("card-body"); c.append(&none);
    let flow = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).homogeneous(true).min_children_per_line(3).max_children_per_line(8).row_spacing(6).column_spacing(6).build(); let fc = v.card("Arrangement", "Pick the drawing that matches where your motors are connected and how they turn."); let fb = ui::vbox(0); fb.add_css_class("card-body"); fb.append(&flow); fc.append(&fb);
    let types: Vec<(u8, String)> = v.m.meta(kind).map(|m| m.values.iter().map(|(n, t)| (*n as u8, t.replace("MOTOR_FRAME_TYPE_", "").replace('_', " "))).collect()).filter(|t: &Vec<_>| !t.is_empty()).unwrap_or_else(|| [(0, "Plus"), (1, "X"), (2, "V"), (3, "H"), (12, "BetaFlight X"), (13, "DJI X"), (14, "Clockwise X")].map(|(n, t)| (n, t.to_string())).to_vec());
    let shown = std::cell::Cell::new(u8::MAX); let choices: Rc<std::cell::RefCell<Vec<(u8, gtk::Button)>>> = Default::default(); let f = v.f.clone(); let (fl, card) = (flow.clone(), fc.clone());
    v.on_sync(move || {
        let (k, t) = (f.value(class).unwrap_or(0.0) as u8, f.value(kind).unwrap_or(0.0) as u8);
        if shown.replace(k) != k {
            fl.remove_all(); choices.borrow_mut().clear();
            for (n, name) in &types { let drawn = crate::frames_data::LAYOUTS.iter().any(|l| l.0 == k && (l.1 == *n)); if !drawn { continue; } let dg = Diagram::new(92, false); dg.set(layout(k, *n)); let x = ui::vbox(2); x.append(&dg.area); let l = ui::label(name, &["caption"]); l.set_xalign(0.5); x.append(&l); let b = gtk::Button::builder().child(&x).css_classes(["frame-choice"]).build(); b.set_widget_name(&format!("frame-type:{n}")); let (g, n) = (f.clone(), *n); b.connect_clicked(move |_| g.stage(kind, n as f32)); fl.append(&b); choices.borrow_mut().push((n, b)); }
            card.set_visible(!choices.borrow().is_empty());
        }
        for (n, b) in choices.borrow().iter() { if *n == t { b.add_css_class("selected") } else { b.remove_css_class("selected") } }
        let m = layout(k, t); d.set(m); none.set_visible(m.is_none()); b.set_visible(m.is_some());
        ui::set_text(&words, &m.map(|m| { let mut v: Vec<_> = m.iter().collect(); v.sort_by_key(|m| m.0); v.iter().map(|m| format!("{:>2}  {}, {}", m.0, place(m), if k == 7 && m.0 == 7 { "tail servo" } else { spin(m.3) })).collect::<Vec<_>>().join("\n") }).unwrap_or_default());
    });
}
