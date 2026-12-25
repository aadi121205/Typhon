//! Tune page: gains per axis next to live plots, with AutoTune, first setup and snapshots.
use crate::form::{dropdown, Form, View};
use crate::logic::PidSample;
use crate::model::{Change, Model};
use crate::setup::{reboot_bar, waiting};
use gtk4 as gtk;
use gtk::{glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::time::Duration;
use typhon_core::{Vehicle, VehicleClass, VehicleId};
use typhon_ui::{ui, Ctx};
use typhon_widgets::LivePlot;

/// What an axis shows in the plots.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Angle { None, Roll, Pitch, Yaw }
pub struct Axis {
    pub name: &'static str,
    /// Bit in GCS_PID_MASK and axis number in PID_TUNING.
    pub pid: Option<(u8, u8)>,
    pub unit: &'static str,
    /// The vehicle sends radians.
    pub rad: bool, pub angle: Angle,
    /// Cards: title, help, rows of (names old and new, label, help).
    pub cards: Vec<Card>,
}
type Card = (&'static str, &'static str, Vec<(Vec<String>, String, &'static str)>);

fn gains(p: &str, extra: bool) -> Vec<(Vec<String>, String, &'static str)> { let mut v: Vec<(&str, &str, &str)> = vec![("P", "P", "Force against the present error. Too high: fast oscillation."), ("I", "I", "Force against an error that stays."), ("D", "D", "Damping. Too high: noise and hot motors."), ("FF", "FF", "Force given with the command itself."), ("IMAX", "I limit", "")]; if extra { v.extend([("FLTT", "Target filter", ""), ("FLTE", "Error filter", ""), ("FLTD", "D filter", ""), ("SMAX", "Slew rate limit", "Lowers gains by itself when they oscillate; 0 is off."), ("PDMX", "P+D limit", ""), ("D_FF", "D feed forward", "")]); } v.into_iter().map(|(s, t, h)| (vec![format!("{p}_{s}")], t.to_string(), h)).collect() }
fn row(names: &[&str], t: &str, h: &'static str) -> (Vec<String>, String, &'static str) { (names.iter().map(|s| s.to_string()).collect(), t.into(), h) }

/// Axes for a multicopter, or for the lift motors of a quadplane.
fn copter_axes(q: bool) -> Vec<Axis> {
    let (a, p, m) = if q { ("Q_A", "Q_P", "Q_M") } else { ("ATC", "PSC", "MOT") }; let f = |s: String| s; let n = |v: &[String]| v.to_vec(); let one = |s: String, t: &str, h: &'static str| (vec![s], t.to_string(), h);
    let att = |name: &'static str, pid, code: &str, l: &str, angle| Axis { name, pid: Some(pid), unit: "°/s", rad: true, angle, cards: vec![
        ("Rate", "Tune this first: it turns the motors into a rate of turn.", gains(&format!("{a}_RAT_{code}"), true)),
        ("Angle", "", vec![one(f(format!("{a}_ANG_{code}_P")), "Angle P", "How fast an angle error is taken out."), (n(&[format!("{a}_ACC_{l}_MAX"), format!("{a}_ACCEL_{l}_MAX")]), "Acceleration limit".into(), ""), one(format!("{a}_RATE_{l}_MAX"), "Rate limit", "0 is no limit.")]),
    ] };
    let mut v = vec![att("Roll", (0, 1), "RLL", "R", Angle::Roll), att("Pitch", (1, 2), "PIT", "P", Angle::Pitch), att("Yaw", (2, 3), "YAW", "Y", Angle::Yaw)];
    v[2].cards.push(("Pilot", "", vec![row(&["PILOT_Y_RATE", "Q_PLT_Y_RATE"], "Stick yaw rate", ""), row(&["PILOT_Y_EXPO", "Q_PLT_Y_EXPO"], "Stick expo", ""), row(&["PILOT_Y_RATE_TC", "Q_PLT_Y_RATE_TC"], "Stick smoothing", "")]));
    let pre = |new: &str, old: &str, s: &str| vec![format!("{p}_{new}_{s}"), format!("{p}_{old}_{s}")]; let pid = |new: &str, old: &str, l: &[(&str, &str)]| l.iter().map(|(s, t)| (pre(new, old, s), t.to_string(), "")).collect::<Vec<_>>(); let short = [("P", "P"), ("I", "I"), ("D", "D"), ("FF", "FF"), ("IMAX", "I limit"), ("FLTE", "Error filter"), ("FLTD", "D filter")];
    v.push(Axis { name: "Height", pid: Some((if q { 5 } else { 3 }, 4)), unit: "m/s²", rad: false, angle: Angle::None, cards: vec![("Throttle", "Sets the thrust. A good start is I = hover throttle × 2 and P half of that (values ten times lower in newer firmware).", pid("D_ACC", "ACCZ", &short)), ("Climb rate", "", pid("D_VEL", "VELZ", &short)), ("Height", "", pid("D_POS", "POSZ", &[("P", "P")])), ("Hover", "", vec![one(format!("{m}_THST_HOVER"), "Hover throttle", "Learned in flight."), one(format!("{m}_THST_EXPO"), "Thrust curve", "")])] });
    v.push(Axis { name: "Position", pid: None, unit: "", rad: false, angle: Angle::Roll, cards: vec![("Speed", "Raise only after roll and pitch are tuned.", pid("NE_VEL", "VELXY", &short)), ("Position", "", pid("NE_POS", "POSXY", &[("P", "P")])), ("Missions", "", vec![row(&["WP_SPD", "WPNAV_SPEED", "Q_WP_SPD", "Q_WP_SPEED"], "Speed", ""), row(&["WP_ACC", "WPNAV_ACCEL", "Q_WP_ACC", "Q_WP_ACCEL"], "Acceleration", ""), row(&["WP_ACC_CNR", "WPNAV_ACCEL_C"], "Acceleration in corners", ""), row(&["WP_JERK", "WPNAV_JERK", "Q_WP_JERK"], "Jerk", "")]), ("Loiter", "", vec![row(&["LOIT_SPEED_MS", "LOIT_SPEED", "Q_LOIT_SPEED_MS", "Q_LOIT_SPEED"], "Speed", ""), row(&["LOIT_ACC_MAX_M", "LOIT_ACC_MAX", "Q_LOIT_ACC_MAX_M", "Q_LOIT_ACC_MAX"], "Acceleration", ""), row(&["LOIT_ANG_MAX", "Q_LOIT_ANG_MAX"], "Lean limit", "0 is two thirds of the normal limit."), row(&["LOIT_BRK_ACC_M", "LOIT_BRK_ACCEL", "Q_LOIT_BRK_ACC_M", "Q_LOIT_BRK_ACCEL"], "Braking", ""), row(&["LOIT_BRK_DELAY", "Q_LOIT_BRK_DELAY"], "Delay before braking", "")])] });
    v.push(Axis { name: "Feel", pid: None, unit: "", rad: false, angle: Angle::Roll, cards: vec![("Response to sticks", "", vec![one(format!("{a}_INPUT_TC"), "Smoothing", "0.1 is crisp, 0.2 is soft."), one(format!("{a}_RATE_FF_ENAB"), "Feed forward of rates", ""), row(&["ATC_ANGLE_MAX", "ANGLE_MAX", "Q_ANGLE_MAX", "Q_A_ANGLE_MAX"], "Largest lean angle", ""), one(format!("{a}_THR_MIX_MAX"), "Attitude before height, highest", ""), one(format!("{a}_THR_MIX_MIN"), "Attitude before height, lowest", ""), one(format!("{a}_THR_MIX_MAN"), "Attitude before height, by hand", "")]), ("Battery compensation", "Keeps the tune the same from full to empty.", vec![one(format!("{m}_BAT_VOLT_MAX"), "Full voltage", "0 is off."), one(format!("{m}_BAT_VOLT_MIN"), "Empty voltage", "")])] });
    v
}
fn filters() -> Axis { Axis { name: "Filters", pid: None, unit: "", rad: false, angle: Angle::Roll, cards: vec![("Sensors", "Lower removes more vibration but adds delay.", vec![row(&["INS_GYRO_FILTER"], "Gyro filter", ""), row(&["INS_ACCEL_FILTER"], "Accelerometer filter", "")]), ("Notch filter", "Removes the vibration of the motors. Find its frequency in a log of a hover.", vec![row(&["INS_HNTCH_ENABLE"], "Notch filter", "More settings appear after writing."), row(&["INS_HNTCH_MODE"], "Follows", ""), row(&["INS_HNTCH_FREQ"], "Centre frequency", ""), row(&["INS_HNTCH_BW"], "Bandwidth", ""), row(&["INS_HNTCH_ATT"], "Depth", ""), row(&["INS_HNTCH_REF"], "Reference", "For the throttle mode: hover throttle. For RPM and ESC: 1."), row(&["INS_HNTCH_HMNCS"], "Harmonics", ""), row(&["INS_HNTCH_OPTS"], "Options", ""), row(&["INS_HNTC2_ENABLE"], "Second notch", "")])] } }
fn plane_axes() -> Vec<Axis> {
    let ax = |name: &'static str, pid, p: &str, angle, extra: Vec<_>| Axis { name, pid: Some(pid), unit: "°/s", rad: false, angle, cards: vec![("Rate", "FF does most of the work in a plane: raise it until the achieved rate follows, then P and D.", gains(p, true)), ("Angle", "", extra)] };
    vec![
        ax("Roll", (0, 1), "RLL_RATE", Angle::Roll, vec![row(&["RLL2SRV_TCONST"], "Time constant", "Smaller is sharper."), row(&["RLL2SRV_RMAX"], "Rate limit", "0 is no limit."), row(&["ROLL_LIMIT_DEG", "LIM_ROLL_CD"], "Largest bank angle", "")]),
        ax("Pitch", (1, 2), "PTCH_RATE", Angle::Pitch, vec![row(&["PTCH2SRV_TCONST"], "Time constant", "Smaller is sharper."), row(&["PTCH2SRV_RMAX_UP"], "Rate limit, up", ""), row(&["PTCH2SRV_RMAX_DN"], "Rate limit, down", ""), row(&["PTCH2SRV_RLL"], "Pitch in turns", ""), row(&["PTCH_LIM_MAX_DEG", "LIM_PITCH_MAX"], "Highest pitch", ""), row(&["PTCH_LIM_MIN_DEG", "LIM_PITCH_MIN"], "Lowest pitch", "")]),
        ax("Yaw", (2, 3), "YAW_RATE", Angle::Yaw, vec![row(&["YAW_RATE_ENABLE"], "Yaw rate controller", "Off: the damper below is used, and there is no rate to plot."), row(&["YAW2SRV_SLIP"], "Slip", ""), row(&["YAW2SRV_INT"], "Integrator", ""), row(&["YAW2SRV_DAMP"], "Damping", ""), row(&["YAW2SRV_RLL"], "Yaw in turns", ""), row(&["KFF_RDDRMIX"], "Rudder with aileron", "")]),
        Axis { name: "Height", pid: None, unit: "", rad: false, angle: Angle::Pitch, cards: vec![("Limits (TECS)", "Measure these in flight: full throttle climb, and glide with the motor off.", vec![row(&["TECS_CLMB_MAX"], "Best climb", ""), row(&["TECS_SINK_MIN"], "Sink with motor off", ""), row(&["TECS_SINK_MAX"], "Fastest sink", ""), row(&["TECS_PITCH_MAX"], "Highest pitch", ""), row(&["TECS_PITCH_MIN"], "Lowest pitch", "")]), ("Response", "", vec![row(&["TECS_TIME_CONST"], "Time constant", "Smaller is sharper."), row(&["TECS_SPDWEIGHT"], "Speed or height first", "0 holds height, 2 holds speed, 1 is even."), row(&["TECS_THR_DAMP"], "Throttle damping", ""), row(&["TECS_PTCH_DAMP"], "Pitch damping", ""), row(&["TECS_INTEG_GAIN"], "Integrator", ""), row(&["TECS_RLL2THR"], "Throttle in turns", "")]), ("Speed", "", vec![row(&["AIRSPEED_CRUISE", "TRIM_ARSPD_CM"], "Cruise airspeed", ""), row(&["AIRSPEED_MIN", "ARSPD_FBW_MIN"], "Lowest airspeed", ""), row(&["AIRSPEED_MAX", "ARSPD_FBW_MAX"], "Highest airspeed", ""), row(&["TRIM_THROTTLE"], "Cruise throttle", ""), row(&["THR_SLEWRATE"], "Throttle change limit", "")])] },
        Axis { name: "Navigation", pid: None, unit: "", rad: false, angle: Angle::Roll, cards: vec![("Following a line (L1)", "", vec![row(&["NAVL1_PERIOD"], "Period", "Smaller turns harder. Lower it in steps of 1 until the plane begins to weave, then go back 2."), row(&["NAVL1_DAMPING"], "Damping", ""), row(&["NAVL1_XTRACK_I"], "Correction of a constant offset", ""), row(&["NAVL1_LIM_BANK"], "Bank limit in circles", "")]), ("Steering on the ground", "", gains("STEER2SRV", false).into_iter().chain([row(&["STEER2SRV_TCONST"], "Time constant", "")]).collect())] },
    ]
}
fn rover_axes() -> Vec<Axis> {
    vec![
        Axis { name: "Steering", pid: Some((0, 5)), unit: "°/s", rad: false, angle: Angle::Yaw, cards: vec![("Turn rate", "Start with FF: raise it until the achieved rate matches in steady turns. Then P and I at about a fifth of FF.", gains("ATC_STR_RAT", true)), ("Heading", "", vec![row(&["ATC_STR_ANG_P"], "Angle P", ""), row(&["ATC_STR_RAT_MAX"], "Rate limit", ""), row(&["ATC_STR_ACC_MAX"], "Acceleration limit", ""), row(&["ATC_TURN_MAX_G"], "Sideways force limit", "Prevents rolling over."), row(&["TURN_RADIUS"], "Turning radius", "")])] },
        Axis { name: "Speed", pid: Some((1, 4)), unit: "m/s", rad: false, angle: Angle::None, cards: vec![("Speed", "Set the cruise values first: drive at a steady speed and note the throttle.", gains("ATC_SPEED", true)), ("Cruise", "", vec![row(&["CRUISE_SPEED"], "Speed", ""), row(&["CRUISE_THROTTLE"], "Throttle at that speed", ""), row(&["SPEED_MAX"], "Highest speed", ""), row(&["ATC_ACCEL_MAX"], "Acceleration", ""), row(&["ATC_DECEL_MAX"], "Braking", "0 is the same as acceleration."), row(&["ATC_BRAKE"], "Brake actively", "")])] },
        Axis { name: "Navigation", pid: None, unit: "", rad: false, angle: Angle::Yaw, cards: vec![("Missions", "", vec![row(&["WP_SPEED"], "Speed", ""), row(&["WP_RADIUS"], "Waypoint radius", ""), row(&["WP_ACCEL"], "Acceleration", ""), row(&["WP_JERK"], "Jerk", ""), row(&["WP_PIVOT_ANGLE"], "Turn on the spot above", ""), row(&["WP_PIVOT_RATE"], "Turn rate on the spot", "")]), ("Position", "", ["P", "I", "D", "FF", "IMAX"].iter().map(|s| (vec![format!("PSC_VEL_{s}")], format!("Speed {s}"), "")).chain([row(&["PSC_POS_P"], "Position P", "")]).collect())] },
    ]
}
/// Axes for this vehicle.
pub fn axes(class: VehicleClass, quad: bool) -> Vec<Axis> { match class { VehicleClass::Plane => { let mut v = plane_axes(); if quad { let names = ["VTOL roll", "VTOL pitch", "VTOL yaw", "VTOL height", "VTOL position", "VTOL feel"]; for (mut a, n) in copter_axes(true).into_iter().zip(names) { a.name = n; v.push(a); } } v.push(filters()); v } VehicleClass::Rover => { let mut v = rover_axes(); v.push(filters()); v } _ => { let mut v = copter_axes(false); v.push(filters()); v } } }

const MASK: &str = "GCS_PID_MASK"; const RECORD: &str = "tune.pid_mask_restore";
/// Has the vehicle send one axis of PID data while it is watched, and puts its own setting back afterwards.
struct Watch { m: Rc<Model>, want: Cell<Option<u8>>, applied: Cell<Option<(VehicleId, u8)>>, original: Cell<Option<f32>>, busy: Cell<bool> }
impl Watch {
    fn set(self: &Rc<Self>, bit: Option<u8>) { self.want.set(bit); self.sync(); }
    fn sync(self: &Rc<Self>) {
        let Some(c) = self.m.try_ctx() else { return }; let Some(v) = c.vehicle() else { self.applied.set(None); self.original.set(None); return }; if self.busy.get() || !self.m.ready() { return; }
        if self.applied.get().is_some_and(|a| a.0 != v.id) { self.applied.set(None); self.original.set(None); } let on = self.applied.get().map(|a| a.1); if on == self.want.get() { return; } let Some(now) = self.m.get(MASK) else { return };
        // A record from a run that ended badly holds the vehicle's own value.
        let record = c.config.borrow().extra.get(RECORD).and_then(|r| { let (s, x) = r.split_once(':')?; (s == v.id.sys.to_string()).then(|| x.parse::<f32>().ok())? }); let own = self.original.get().or(record).unwrap_or(now); let want = self.want.get(); self.busy.set(true); let me = self.clone(); let id = v.id;
        let value = want.map_or(own, |b| (1u32 << b) as f32); if want.is_some() { self.original.set(Some(own)); c.save_config(|c| { c.extra.insert(RECORD.into(), format!("{}:{own}", id.sys)); }); }
        c.run(move || -> Result<(), String> { v.set_param(MASK, value).map_err(|e| e.to_string())?; if want.is_some() != on.is_some() { v.message_interval(194, if want.is_some() { 25.0 } else { 0.0 }).map_err(|e| e.to_string())?; for m in [30, 62] { let _ = v.message_interval(m, if want.is_none() && m == 62 { 4.0 } else { 20.0 }); } } Ok(()) }, move |c, r| {
            me.busy.set(false); match r { Ok(()) => { me.applied.set(want.map(|b| (id, b))); if want.is_none() { me.original.set(None); c.save_config(|c| { c.extra.remove(RECORD); }); }
                if me.want.get() != want { me.sync(); } } Err(e) => { if want.is_some() { c.error(&format!("The vehicle does not send tuning data: {e}")); me.want.set(None); } else { c.error(&format!("{MASK} could not be set back to {own}: {e}")); } } }
        });
    }
    /// The window closes: no time to wait for an answer.
    fn restore_now(&self) { let (Some(c), Some((id, _)), Some(own)) = (self.m.try_ctx(), self.applied.get(), self.original.get()) else { return }; let v: Vehicle = c.hub.vehicle(id); let mut b = [0u8; 23]; b[..4].copy_from_slice(&own.to_le_bytes()); b[4] = id.sys; b[5] = id.comp; b[6..6 + MASK.len()].copy_from_slice(MASK.as_bytes()); b[22] = 4; for _ in 0..3 { v.hub.send_raw(id.sys, 23, &b); } std::thread::sleep(Duration::from_millis(60)); self.applied.set(None); }
}

/// Desired and achieved value over the last seconds.
#[derive(Default)]
pub struct Tracking(VecDeque<(f64, f64, f64)>);
impl Tracking {
    pub fn push(&mut self, t: f64, d: f64, a: f64) { self.0.push_back((t, d, a)); while self.0.front().is_some_and(|x| t - x.0 > 5.0 || x.0 > t) { self.0.pop_front(); } }
    /// Mean and largest absolute error.
    pub fn error(&self) -> Option<(f64, f64)> { if self.0.len() < 5 { return None; } let e: Vec<f64> = self.0.iter().map(|x| (x.1 - x.2).abs()).collect(); Some((e.iter().sum::<f64>() / e.len() as f64, e.iter().cloned().fold(0.0, f64::max))) }
}

struct Tune { m: Rc<Model>, form: Rc<Form>, body: gtk::Box, tab: Cell<usize>, axis: Cell<usize>, view: RefCell<Option<Rc<View>>>, plots: gtk::Box, top: LivePlot, terms: LivePlot, angle: gtk::ToggleButton, rate: gtk::ToggleButton, err: gtk::Label, axes: RefCell<Vec<Axis>>, watch: Rc<Watch>, tap: RefCell<Option<(VehicleId, typhon_core::Frames)>>, t0: Cell<Option<u64>>, last_pid: Cell<Option<u64>>, track: RefCell<Tracking>, old: RefCell<HashMap<String, f32>>, series: Cell<[typhon_widgets::SeriesId; 6]> , nav: Cell<[Option<f64>; 3]>, scroll: Cell<f64> }
const TABS: [(&str, &str); 4] = [("gains", "Gains"), ("autotune", "AutoTune"), ("first", "First setup"), ("snapshots", "Snapshots")];

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    crate::css(); let m = Model::shared(ctx); let form = Form::new(&m, true); let root = ui::vbox(0); root.append(&reboot_bar(&m)); let head = ui::hbox(12); head.add_css_class("tune-tabs"); let tabs = ui::hbox(0); tabs.add_css_class("linked"); head.append(&tabs); let body = ui::hbox(0); body.set_vexpand(true); root.append(&head); root.append(&body); root.append(&form.bar);
    let top = LivePlot::new(); top.set_title("Desired and achieved"); let terms = LivePlot::new(); terms.set_title("Parts of the output"); for p in [&top, &terms] { p.set_vexpand(true); p.set_hexpand(true); p.set_time_window(10.0); p.set_capacity(4000); p.set_size_request(260, 120); }
    let series = [top.add_series("Desired", ""), top.add_series("Achieved", ""), terms.add_series("P", ""), terms.add_series("I", ""), terms.add_series("D", ""), terms.add_series("FF", "")];
    let plots = ui::vbox(8); plots.add_css_class("tune-plots"); let bar = ui::hbox(8); let rate = gtk::ToggleButton::with_label("Rate"); rate.set_active(true); rate.set_widget_name("plot-rate"); let angle = gtk::ToggleButton::with_label("Angle"); angle.set_group(Some(&rate)); angle.set_widget_name("plot-angle"); let sw = ui::hbox(0); sw.add_css_class("linked"); sw.append(&rate); sw.append(&angle); bar.append(&sw);
    let win = dropdown(&["5 s".into(), "10 s".into(), "30 s".into(), "60 s".into()]); win.set_selected(1); win.set_tooltip_text(Some("Time shown")); { let (a, b) = (top.clone(), terms.clone()); win.connect_selected_notify(move |w| { let s = [5.0, 10.0, 30.0, 60.0][w.selected().min(3) as usize]; a.set_time_window(s); b.set_time_window(s); }); } bar.append(&win); let pause = gtk::ToggleButton::with_label("Pause"); { let (a, b) = (top.clone(), terms.clone()); pause.connect_toggled(move |p| { a.set_paused(p.is_active()); b.set_paused(p.is_active()); }); } bar.append(&pause); let err = ui::label("", &["dim", "numeric"]); err.set_hexpand(true); err.set_xalign(1.0); err.set_ellipsize(gtk::pango::EllipsizeMode::End); err.set_widget_name("tune-error"); bar.append(&err); plots.append(&bar); plots.append(&top); plots.append(&terms);
    let watch = Rc::new(Watch { m: m.clone(), want: Default::default(), applied: Default::default(), original: Default::default(), busy: Default::default() });
    let p = Rc::new(Tune { m: m.clone(), form: form.clone(), body, tab: Cell::new(0), axis: Cell::new(0), view: Default::default(), plots, top, terms, angle, rate, err, axes: Default::default(), watch: watch.clone(), tap: Default::default(), t0: Default::default(), last_pid: Default::default(), track: Default::default(), old: Default::default(), series: Cell::new(series), nav: Default::default(), scroll: Cell::new(0.0) });
    let mut first: Option<gtk::ToggleButton> = None; for (i, (id, t)) in TABS.iter().enumerate() { let b = gtk::ToggleButton::with_label(t); b.set_widget_name(&format!("tune-tab:{id}")); if let Some(f) = &first { b.set_group(Some(f)); } else { b.set_active(true); first = Some(b.clone()); } let q = p.clone(); b.connect_toggled(move |b| if b.is_active() && q.tab.get() != i { q.tab.set(i); q.rebuild(); }); tabs.append(&b); }
    { let q = p.clone(); p.angle.connect_toggled(move |_| q.restart_plots()); }
    { let q = p.clone(); form.on_change(move || { let v = q.view.borrow().clone(); if let Some(v) = v { v.run_sync(); } }); }
    { let q = p.clone(); m.listen(move |c| match c { Change::Values => { q.form.refresh(); q.markers(); } Change::Shape => { q.form.refresh(); *q.old.borrow_mut() = q.gains_now(); q.rebuild(); } Change::Phase => q.rebuild() }); }
    { let q = p.clone(); ctx.on_state(&root, move |c, s| { q.samples(c, s); let v = q.view.borrow().clone(); if let Some(v) = v { v.run_state(c, s); } }); }
    { let q = p.clone(); root.connect_map(move |_| q.aim()); let q = p.clone(); root.connect_unmap(move |_| { q.watch.set(None); *q.tap.borrow_mut() = None; }); }
    { let w = watch; ctx.window.connect_close_request(move |_| { w.restore_now(); glib::Propagation::Proceed }); }
    p.rebuild(); root.upcast()
}

impl Tune {
    fn gains_now(&self) -> HashMap<String, f32> { self.m.params.borrow().iter().filter(|(n, _)| crate::logic::is_tuning(n)).map(|(n, p)| (n.clone(), p.value)).collect() }
    /// Mark in the plots when a gain changed.
    fn markers(&self) { let new = self.gains_now(); let old = self.old.replace(new.clone()); if old.is_empty() || self.t0.get().is_none() { return; } let t = self.time(typhon_core::now_us()); let mut c: Vec<_> = new.iter().filter(|(n, v)| old.get(*n).is_some_and(|o| !crate::model::same(*o, **v))).collect(); c.sort_by(|a, b| a.0.cmp(b.0)); if c.is_empty() { return; } let l = if c.len() == 1 { format!("{} {}", c[0].0.rsplit('_').next().unwrap_or(""), typhon_core::params::format_value(*c[0].1)) } else { format!("{} changes", c.len()) }; self.top.add_marker(t, &l); self.terms.add_marker(t, &l); }
    fn time(&self, us: u64) -> f64 { let t0 = self.t0.get().unwrap_or_else(|| { self.t0.set(Some(us)); us }); (us as i64 - t0 as i64) as f64 / 1e6 }
    fn rebuild(self: &Rc<Self>) {
        while let Some(w) = self.body.first_child() { self.body.remove(&w); } *self.view.borrow_mut() = None; if !self.m.ready() { let w = waiting(&self.m, false); w.set_hexpand(true); self.body.append(&w); self.aim(); return; }
        if self.tab.get() == 0 { self.gains(); } else { let v = View::new(&self.form, false); match self.tab.get() { 1 => crate::tune_tools::autotune(&v), 2 => crate::tune_tools::first(&v), _ => crate::tune_tools::snapshots(&v) } ui::margins(&v.root, 16); let clamp = libadwaita::Clamp::builder().maximum_size(920).tightening_threshold(700).child(&v.root).build(); let s = gtk::ScrolledWindow::builder().child(&clamp).hscrollbar_policy(gtk::PolicyType::Never).hexpand(true).build(); self.body.append(&s); let c = self.m.ctx(); v.run_state(&c, c.state().as_deref()); *self.view.borrow_mut() = Some(v); }
        self.aim();
    }
    fn gains(self: &Rc<Self>) {
        let (class, quad) = (self.m.class.get(), self.m.facts(|f| f.quadplane())); let list: Vec<Axis> = axes(class, quad).into_iter().filter(|a| a.cards.iter().any(|c| c.2.iter().any(|r| r.0.iter().any(|n| self.m.has(n))))).collect(); let n = self.axis.get().min(list.len().saturating_sub(1)); self.axis.set(n); let left = ui::vbox(8); left.set_width_request(380); left.set_hexpand(false); left.add_css_class("tune-left");
        // A list that wraps: up to thirteen axes on a quadplane.
        let flow = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).max_children_per_line(7).min_children_per_line(3).row_spacing(2).column_spacing(2).homogeneous(false).build(); let mut first: Option<gtk::ToggleButton> = None;
        for (i, a) in list.iter().enumerate() { let b = gtk::ToggleButton::with_label(a.name); b.add_css_class("axis"); b.set_widget_name(&format!("axis:{}", a.name)); if let Some(f) = &first { b.set_group(Some(f)); } else { first = Some(b.clone()); }
            if i == n { b.set_active(true); } let w = Rc::downgrade(self); b.connect_toggled(move |b| if b.is_active() { let w = w.clone(); glib::idle_add_local_once(move || if let Some(q) = w.upgrade() { if q.axis.get() != i { q.axis.set(i); q.scroll.set(0.0); q.rebuild(); } }); }); flow.append(&b); } left.append(&flow);
        let v = View::new(&self.form, true); if let Some(a) = list.get(n) { for (t, h, rows) in &a.cards { let c = v.card(t, h); let mut k = 0; for (names, t, h) in rows { let r: Vec<&str> = names.iter().map(|s| s.as_str()).collect(); k += v.row(&c, &r, t, h) as u32; } if k == 0 { v.root.remove(&c); } } }
        let s = gtk::ScrolledWindow::builder().child(&v.root).hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).build(); left.append(&s); self.body.append(&left); self.plots.set_hexpand(true); self.body.append(&self.plots); { let w = Rc::downgrade(self); let at = self.scroll.get(); let adj = s.vadjustment(); if at > 0.0 { let adj = adj.clone(); glib::idle_add_local_once(move || adj.set_value(at)); } adj.connect_value_changed(move |a| if let Some(q) = w.upgrade() { q.scroll.set(a.value()); }); }
        *self.axes.borrow_mut() = list; *self.view.borrow_mut() = Some(v); let (r, g) = self.axes.borrow().get(n).map_or((false, false), |a| (a.pid.is_some(), a.angle != Angle::None)); self.rate.set_sensitive(r); self.angle.set_sensitive(g); if !r && g { self.angle.set_active(true); } else if r && !g { self.rate.set_active(true); } self.restart_plots();
    }
    fn restart_plots(&self) {
        let l = self.axes.borrow(); let Some(a) = l.get(self.axis.get()) else { return }; let ang = self.angle.is_active(); let unit = if ang { "°" } else { a.unit }; self.top.remove_all_series(); self.terms.clear(); let mut s = self.series.get(); s[0] = self.top.add_series("Desired", unit); s[1] = self.top.add_series("Achieved", unit); self.series.set(s); self.top.set_title(&format!("{} {}", a.name, if ang { "angle" } else if a.unit == "m/s" { "speed" } else if a.unit == "m/s²" { "acceleration" } else { "rate" })); self.terms.set_visible(a.pid.is_some()); self.track.borrow_mut().0.clear(); self.last_pid.set(None);
    }
    /// Ask for the data of the axis on screen.
    fn aim(&self) { let on = self.body.is_mapped() && self.tab.get() == 0 && self.m.ready(); let bit = if on { self.axes.borrow().get(self.axis.get()).and_then(|a| a.pid).map(|p| p.0) } else { None }; self.watch.set(bit); }
    fn samples(self: &Rc<Self>, c: &Rc<Ctx>, s: Option<&typhon_core::VehicleState>) {
        let Some(s) = s else { return }; if self.tab.get() != 0 || !self.m.ready() { /* Nobody reads it now, so it would only fill up. */ self.tap.take(); return; } self.watch.sync(); if self.tap.borrow().as_ref().is_none_or(|t| t.0 != s.id) { *self.tap.borrow_mut() = Some((s.id, c.hub.tap(Some(s.id.sys), &[194, 62, 30]))); return; }
        let l = self.axes.borrow(); let Some(a) = l.get(self.axis.get()) else { return }; let ang = self.angle.is_active(); let [d, x, p, i, dd, ff] = self.series.get(); let tap = self.tap.borrow(); let Some((_, rx)) = tap.as_ref() else { return }; let deg = 57.295_78f64; let vtol = a.rad || (a.unit == "°/s" && self.m.class.get() == VehicleClass::Plane && s.mode.to_uppercase().starts_with('Q')); let k = if vtol && a.unit == "°/s" { deg } else { 1.0 };
        for f in rx.try_iter().take(500) {
            let t = self.time(f.time_us); match f.msgid {
                194 => { let v = PidSample::parse(&f); if a.pid.is_none_or(|q| q.1 != v.axis) { continue; } self.last_pid.set(Some(f.time_us)); if !ang { let (w, g) = (v.desired as f64 * k, v.achieved as f64 * k); self.top.push(d, t, Some(w)); self.top.push(x, t, Some(g)); self.track.borrow_mut().push(t, w, g); } for (id, v) in [(p, v.p), (i, v.i), (dd, v.d), (ff, v.ff)] { self.terms.push(id, t, Some(v as f64)); } }
                62 => self.nav.set([Some(f.f32(0) as f64), Some(f.f32(4) as f64), Some(f.u16(20) as i16 as f64)]),
                30 if ang => { let n = match a.angle { Angle::Roll => 0, Angle::Pitch => 1, _ => 2 }; let g = f.f32(4 + n * 4) as f64 * deg; let mut w = self.nav.get()[n]; let mut g = g; if n == 2 { g = g.rem_euclid(360.0); w = w.map(|w| g + (w - g + 540.0).rem_euclid(360.0) - 180.0); } self.top.push(x, t, Some(g)); self.top.push(d, t, w); if let Some(w) = w { self.track.borrow_mut().push(t, w, g); } }
                _ => {}
            }
        }
        let silent = !ang && a.pid.is_some() && self.last_pid.get().is_none_or(|t| typhon_core::now_us().saturating_sub(t) > 2_000_000); let t = if silent { if self.m.has(MASK) { if s.armed { "No data from this controller in this mode".into() } else { "Data appears when the vehicle is armed".to_string() } } else { "This firmware sends no tuning data".into() } } else { match self.track.borrow().error() { Some((m, x)) => format!("Error over 5 s: mean {m:.1}, largest {x:.1} {}", if ang { "°" } else { a.unit }), None => String::new() } }; ui::set_text(&self.err, &t);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn axes_of_each_vehicle() { let n = |c, q| axes(c, q).iter().map(|a| a.name).collect::<Vec<_>>(); assert!(n(VehicleClass::Copter, false).contains(&"Height")); assert_eq!(n(VehicleClass::Rover, false), ["Steering", "Speed", "Navigation", "Filters"]); assert!(!n(VehicleClass::Plane, false).iter().any(|x| x.starts_with("VTOL"))); assert!(n(VehicleClass::Plane, true).contains(&"VTOL height")); }
    #[test] fn tracking_error() { let mut t = Tracking::default(); assert!(t.error().is_none()); for i in 0..100 { t.push(i as f64 * 0.1, 10.0, if i == 90 { 4.0 } else { 9.0 }); } let (m, x) = t.error().unwrap(); assert!((x - 6.0).abs() < 1e-9 && m > 1.0 && m < 1.2 && t.0.len() <= 51); }
}
