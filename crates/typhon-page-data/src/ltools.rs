//! The Tools tab of the Logs page: compass fit, spectrogram, step response, comparison, photo tagging and exports.
//! Everything slow runs on a worker thread with progress and a Cancel button; one job at a time.
use crate::common::{self, clear, file_name, named, sig};
use crate::fftplot::{step, AXES};
use crate::heatmap::{HeatMap, Overlay};
use crate::logdata::Open;
use crate::table::{styled, Select, Table};
use gtk::{cairo, prelude::*};
use gtk4 as gtk;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{
    atomic::{AtomicBool, Ordering::Relaxed},
    Arc,
};
use typhon_logs::{
    kmz, param_differences, Align, DataflashLog, GeotagPlan, MagFit, MagFitOptions, Matching,
    NotchSuggestion, ParamDifference, Sensor, Spectrogram, StepAnalysis,
};
use typhon_ui::{ui, Ctx};
use typhon_widgets::{Axis, LogPlot, LogSeries, Palette};

const LOGS: &[(&str, &[&str])] = &[("Dataflash logs", &["bin", "BIN", "log", "LOG"])];

struct Job {
    bar: gtk::ProgressBar,
    label: gtk::Label,
    root: gtk::Box,
    cancel: RefCell<Option<Arc<AtomicBool>>>,
}

pub struct Tools {
    ctx: Rc<Ctx>,
    pub root: gtk::Box,
    pages: gtk::Stack,
    open: RefCell<Option<Rc<Open>>>,
    /// Changes with every opened log; late results for an older one are dropped.
    turn: Cell<u32>,
    job: Job,
    // Compass
    mag_full: gtk::CheckButton,
    mag_motor: gtk::CheckButton,
    mag_out: gtk::Box,
    mag: RefCell<Option<Rc<MagFit>>>,
    // Spectrogram
    heat: HeatMap,
    sensor: gtk::DropDown,
    imu: gtk::DropDown,
    axis: gtk::DropDown,
    top: gtk::DropDown,
    overlay: gtk::DropDown,
    spectra: RefCell<Vec<Rc<Spectrogram>>>,
    notch: RefCell<Option<NotchSuggestion>>,
    notch_text: gtk::Label,
    notch_buttons: gtk::Box,
    quiet: Cell<bool>,
    // Step response
    step_out: gtk::Box,
    // Compare
    second: RefCell<Option<(PathBuf, Arc<DataflashLog>)>>,
    second_label: gtk::Label,
    signal: gtk::Entry,
    align: gtk::DropDown,
    /// Holds the overlay; a plot exists only while there is something to compare.
    overlay_box: gtk::Box,
    compare_note: gtk::Label,
    differences: RefCell<Vec<ParamDifference>>,
    diff_table: RefCell<Option<Table>>,
    diff_box: gtk::Box,
    // Geotag
    photos: RefCell<Option<PathBuf>>,
    photos_label: gtk::Label,
    matching: gtk::DropDown,
    offset: gtk::SpinButton,
    plan: RefCell<Option<Arc<GeotagPlan>>>,
    geo_text: gtk::Label,
    geo_write: gtk::Button,
}

fn row() -> gtk::Box {
    let r = ui::hbox(8);
    r.add_css_class("tool-row");
    r
}

/// A scrolled column with margins, the usual body of a tool.
fn body() -> (gtk::ScrolledWindow, gtk::Box) {
    let v = ui::vbox(10);
    ui::margins(&v, 12);
    (ui::scroll(&v), v)
}

fn stem(o: &Open) -> String {
    o.path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn write_file(path: &Path, data: &[u8], log: &Path) -> Result<(), String> {
    // Never over the log that is being read.
    if path.exists() && path.canonicalize().ok() == log.canonicalize().ok() {
        return Err("that is the log itself".into());
    }
    std::fs::write(path, data).map_err(|e| e.to_string())
}

impl Tools {
    pub fn new(ctx: &Rc<Ctx>) -> Rc<Self> {
        let check = |t: &str| {
            let b = gtk::CheckButton::with_label(t);
            b.set_active(true);
            b
        };
        let pick = |v: &[&str], name: &str, tip: &str| {
            let d = gtk::DropDown::from_strings(v);
            d.set_tooltip_text(Some(tip));
            named(d, name)
        };
        let job_root = row();
        let job = Job {
            bar: gtk::ProgressBar::builder()
                .hexpand(true)
                .valign(gtk::Align::Center)
                .build(),
            label: named(ui::label("", &["dim"]), "tool-job"),
            root: job_root,
            cancel: Default::default(),
        };
        let t = Rc::new(Tools {
            ctx: ctx.clone(),
            root: ui::vbox(0),
            pages: gtk::Stack::builder().hexpand(true).vexpand(true).build(),
            open: Default::default(),
            turn: Cell::new(0),
            job,
            mag_full: check("Fit diagonals and off-diagonals"),
            mag_motor: check("Fit motor compensation"),
            mag_out: named(ui::vbox(12), "mag-result"),
            mag: Default::default(),
            heat: HeatMap::new(),
            sensor: pick(&["Gyro", "Accelerometer"], "spec-sensor", "Sensor"),
            imu: pick(&[], "spec-imu", "Which IMU"),
            axis: pick(&AXES, "spec-axis", "Axis"),
            top: pick(
                &["All frequencies", "To 500 Hz", "To 250 Hz", "To 100 Hz"],
                "spec-top",
                "Frequency range",
            ),
            overlay: pick(
                &["Throttle", "Motor rpm", "No overlay"],
                "spec-overlay",
                "Drawn over the map",
            ),
            spectra: Default::default(),
            notch: Default::default(),
            notch_text: named(ui::wrapped("", &[]), "notch-text"),
            notch_buttons: ui::hbox(8),
            quiet: Cell::new(false),
            step_out: named(ui::vbox(12), "step-result"),
            second: Default::default(),
            second_label: ui::label("No second log chosen", &["dim"]),
            signal: named(
                gtk::Entry::builder()
                    .text("ATT.Roll")
                    .width_chars(14)
                    .hexpand(true)
                    .css_classes(["mono"])
                    .tooltip_text("Signal to overlay, as MESSAGE.Field or an expression")
                    .build(),
                "compare-signal",
            ),
            align: pick(
                &["At arming", "At take-off", "At log start"],
                "compare-align",
                "Moment both logs call zero",
            ),
            overlay_box: ui::vbox(0),
            compare_note: named(ui::wrapped("", &["dim"]), "compare-note"),
            differences: Default::default(),
            diff_table: Default::default(),
            diff_box: ui::vbox(0),
            photos: Default::default(),
            photos_label: ui::label("No folder chosen", &["dim"]),
            matching: pick(
                &[
                    "Match automatically",
                    "Match in order",
                    "Camera clock offset",
                ],
                "geo-matching",
                "How photos are matched to camera triggers",
            ),
            offset: gtk::SpinButton::with_range(-200_000.0, 200_000.0, 1.0),
            plan: Default::default(),
            geo_text: named(ui::wrapped("", &[]), "geo-text"),
            geo_write: named(
                gtk::Button::builder()
                    .label("Write tagged copies…")
                    .css_classes(["suggested-action"])
                    .sensitive(false)
                    .build(),
                "geo-write",
            ),
        });
        t.build();
        t
    }

    fn build(self: &Rc<Self>) {
        let side = gtk::StackSidebar::new();
        side.set_stack(&self.pages);
        side.set_width_request(140);
        let columns = ui::hbox(0);
        columns.append(&side);
        columns.append(&self.pages);
        columns.set_vexpand(true);
        self.root.append(&columns);
        let j = &self.job;
        j.root.append(&j.label);
        j.root.append(&j.bar);
        let p = self.clone();
        j.root.append(&named(
            ui::button("Cancel", &[], move |_| p.cancel()),
            "tool-cancel",
        ));
        j.root.set_visible(false);
        self.root.append(&j.root);
        self.compass_page();
        self.spectrogram_page();
        self.step_page();
        self.compare_page();
        self.geotag_page();
        self.export_page();
        self.actions();
    }

    fn actions(self: &Rc<Self>) {
        let g = gtk::gio::SimpleActionGroup::new();
        macro_rules! action {
            ($name:literal, |$p:ident, $v:ident| $body:expr) => {{
                let $p = self.clone();
                common::action(&g, $name, move |$v| $body);
            }};
        }
        action!("page", |p, v| p.pages.set_visible_child_name(v));
        action!("magfit-save", |p, v| p.save_magfit(Path::new(v)));
        action!("notch-save", |p, v| p.save_notch(Path::new(v)));
        action!("compare-open", |p, v| p.open_second(Path::new(v)));
        action!("geotag-folder", |p, v| p.set_photos(Path::new(v)));
        action!("geotag-write", |p, v| p.write_geotag(Path::new(v)));
        action!("report", |p, v| p.save_report(Path::new(v)));
        action!("earth", |p, v| p.save_earth(Path::new(v)));
        self.root.insert_action_group("tools", Some(&g));
        self.root.set_widget_name("logs-tools");
    }

    /// A new log: forget the results of the last one.
    pub fn set_log(self: &Rc<Self>, o: Rc<Open>) {
        self.cancel();
        self.turn.set(self.turn.get() + 1);
        *self.open.borrow_mut() = Some(o);
        *self.mag.borrow_mut() = None;
        clear(&self.mag_out);
        self.spectra.borrow_mut().clear();
        *self.notch.borrow_mut() = None;
        self.heat.update(|d| d.spectrogram = None);
        ui::set_text(&self.notch_text, "");
        self.notch_buttons.set_visible(false);
        clear(&self.step_out);
        *self.plan.borrow_mut() = None;
        ui::set_text(&self.geo_text, "");
        self.geo_write.set_sensitive(false);
        self.compare();
    }

    fn log(&self) -> Option<Rc<Open>> {
        self.open.borrow().clone()
    }

    fn cancel(&self) {
        if let Some(flag) = self.job.cancel.borrow_mut().take() {
            flag.store(true, Relaxed);
        }
        self.job.root.set_visible(false);
    }

    /// Run `work` on a worker thread with progress. A newer job or log, or Cancel, drops the result.
    fn run<T: Send + 'static>(
        self: &Rc<Self>,
        what: &str,
        // `work` reports progress from 0 to 1 and stops when told false.
        work: impl FnOnce(&dyn Fn(f64) -> bool) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&Rc<Self>, T) + 'static,
    ) {
        self.cancel();
        let flag = Arc::new(AtomicBool::new(false));
        *self.job.cancel.borrow_mut() = Some(flag.clone());
        ui::set_text(&self.job.label, what);
        self.job.bar.set_fraction(0.0);
        self.job.root.set_visible(true);
        let (p, q, f, g) = (self.clone(), self.clone(), flag.clone(), flag.clone());
        let turn = self.turn.get();
        self.ctx.run_progress(
            move |say: &dyn Fn(f64)| {
                work(&|v| {
                    say(v);
                    !f.load(Relaxed)
                })
            },
            move |_, v: f64| {
                if !g.load(Relaxed) {
                    q.job.bar.set_fraction(v.clamp(0.0, 1.0));
                }
            },
            move |c, r| {
                if flag.load(Relaxed) || p.turn.get() != turn {
                    return;
                }
                p.job.cancel.borrow_mut().take();
                p.job.root.set_visible(false);
                match r {
                    Ok(v) => done(&p, v),
                    Err(e) => c.error(&e),
                }
            },
        );
    }
}

// Compass calibration from the log
impl Tools {
    fn compass_page(self: &Rc<Self>) {
        let (s, v) = body();
        v.append(&ui::wrapped(
            "Calibrates the compass from this flight: the log needs a full turn, and banking in several directions for \
             a full fit. Nothing is changed on the vehicle until you say so.",
            &["dim"],
        ));
        let r = ui::hbox(12);
        r.append(&self.mag_full);
        r.append(&self.mag_motor);
        v.append(&r);
        let p = self.clone();
        let go = named(
            ui::button("Fit compass", &["suggested-action"], move |_| {
                p.fit_compass()
            }),
            "mag-go",
        );
        go.set_halign(gtk::Align::Start);
        v.append(&go);
        v.append(&self.mag_out);
        self.pages.add_titled(&s, Some("compass"), "Compass fit");
    }

    fn fit_compass(self: &Rc<Self>) {
        let Some(o) = self.log() else { return };
        clear(&self.mag_out);
        let options = MagFitOptions {
            no_elliptical: !self.mag_full.is_active(),
            no_motor: !self.mag_motor.is_active(),
            ..Default::default()
        };
        let log = o.log.clone();
        let p = self.clone();
        // A refusal is a result: it stays on the page rather than passing by in a toast.
        self.run(
            "Fitting the compass…",
            move |step| Ok(log.magfit(&options, step)),
            move |_, r| match r {
                Ok(fit) => p.show_magfit(Rc::new(fit)),
                Err(why) => p
                    .mag_out
                    .append(&named(ui::wrapped(&why, &["warn"]), "mag-refused")),
            },
        );
    }

    fn show_magfit(self: &Rc<Self>, fit: Rc<MagFit>) {
        let v = &self.mag_out;
        clear(v);
        let e = &fit.earth;
        v.append(&ui::wrapped(
            &format!(
                "Earth field here: {:.0} mG, declination {:.1}°, inclination {:.1}°",
                e.strength, e.declination_deg, e.inclination_deg
            ),
            &["dim"],
        ));
        for c in &fit.compasses {
            v.append(&ui::label(
                &format!("Compass {}", c.instance + 1),
                &["heading"],
            ));
            let better = c.after.mean < c.before.mean;
            v.append(&ui::wrapped(
                &format!(
                    "Field error {:.0} mG now, {:.0} mG with the new values (95% below {:.0} then {:.0}), from {} samples",
                    c.before.mean, c.after.mean, c.before.p95, c.after.p95, c.samples
                ),
                &[if better { "ok" } else { "warn" }],
            ));
            for n in &c.notes {
                v.append(&ui::wrapped(n, &["warn"]));
            }
            let grid = gtk::FlowBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .homogeneous(true)
                .max_children_per_line(4)
                .min_children_per_line(2)
                .column_spacing(16)
                .build();
            for (name, value) in &c.params {
                grid.append(&ui::label(&format!("{name}  {value}"), &["mono"]));
            }
            v.append(&grid);
        }
        for (i, why) in &fit.rejected {
            v.append(&ui::wrapped(
                &format!("Compass {} not fitted: {why}", i + 1),
                &["warn"],
            ));
        }
        let r = ui::hbox(8);
        let p = self.clone();
        r.append(&named(
            ui::button("Save .param…", &[], move |_| {
                let Some(o) = p.log() else { return };
                let q = p.clone();
                common::save_file(
                    &p.ctx,
                    "Save compass parameters",
                    &format!("{}-compass.param", stem(&o)),
                    move |f| q.save_magfit(&f),
                );
            }),
            "mag-save",
        ));
        let p = self.clone();
        r.append(&named(
            ui::button("Stage on vehicle…", &[], move |_| {
                if let Some(f) = p.mag.borrow().as_ref() {
                    p.stage(f.params(), "compass calibration");
                }
            }),
            "mag-stage",
        ));
        v.append(&r);
        *self.mag.borrow_mut() = Some(fit);
    }

    fn save_magfit(self: &Rc<Self>, f: &Path) {
        let Some(fit) = self.mag.borrow().clone() else {
            return self.ctx.error("Fit the compass first");
        };
        self.save(f, fit.param_text().into_bytes());
    }

    /// Hand values to the Params page, which writes them only after the user has reviewed them.
    fn stage(self: &Rc<Self>, values: Vec<(String, f64)>, what: &str) {
        let Some(v) = self
            .ctx
            .vehicle()
            .filter(|_| !common::only_replay(&self.ctx))
        else {
            return self
                .ctx
                .error("Connect the vehicle first, or save the file and load it later");
        };
        let id = v.id;
        self.ctx.confirm(
            &format!("Stage {} values for vehicle {}?", values.len(), id.sys),
            &format!(
                "The {what} appears as staged edits on the Params page. Nothing is written until you choose \
                 “Review and write…” there. Do this only if the log came from this vehicle."
            ),
            "Stage",
            false,
            move |c| {
                crate::params::stage_later(
                    id,
                    values.iter().map(|(n, v)| (n.clone(), *v as f32)).collect(),
                );
                c.show_page("params");
            },
        );
    }

    fn save(self: &Rc<Self>, f: &Path, data: Vec<u8>) {
        let Some(o) = self.log() else { return };
        let (path, log, name) = (f.to_path_buf(), o.path.clone(), file_name(f));
        self.ctx.run(
            move || write_file(&path, &data, &log),
            move |c, r| match r {
                Ok(()) => c.toast(&format!("{name} saved")),
                Err(e) => c.error(&format!("{name} not saved: {e}")),
            },
        );
    }
}

// Spectrogram and notch
impl Tools {
    fn spectrogram_page(self: &Rc<Self>) {
        let v = ui::vbox(0);
        let r = row();
        r.append(&self.sensor);
        r.append(&self.imu);
        r.append(&self.axis);
        let p = self.clone();
        r.append(&named(
            ui::button("Compute", &["suggested-action"], move |_| {
                p.compute_spectrogram()
            }),
            "spec-go",
        ));
        v.append(&r);
        let r = row();
        r.append(&self.top);
        r.append(&self.overlay);
        v.append(&r);
        v.append(&self.heat.area);
        let n = ui::vbox(6);
        ui::margins(&n, 10);
        n.append(&self.notch_text);
        let p = self.clone();
        self.notch_buttons.append(&named(
            ui::button("Save notch .param…", &[], move |_| {
                let Some(o) = p.log() else { return };
                let q = p.clone();
                common::save_file(
                    &p.ctx,
                    "Save notch parameters",
                    &format!("{}-notch.param", stem(&o)),
                    move |f| q.save_notch(&f),
                );
            }),
            "notch-save",
        ));
        let p = self.clone();
        self.notch_buttons.append(&named(
            ui::button("Stage on vehicle…", &[], move |_| {
                if let Some(n) = p.notch.borrow().as_ref() {
                    p.stage(n.params.clone(), "notch suggestion");
                }
            }),
            "notch-stage",
        ));
        self.notch_buttons.set_visible(false);
        n.append(&self.notch_buttons);
        let s = gtk::ScrolledWindow::builder()
            .child(&n)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(170)
            .build();
        v.append(&s);
        self.pages
            .add_titled(&v, Some("spectrogram"), "Spectrogram");
        for d in [&self.imu, &self.axis, &self.top, &self.overlay] {
            let p = self.clone();
            d.connect_selected_notify(move |_| {
                if !p.quiet.get() {
                    p.show_spectrogram()
                }
            });
        }
        let p = self.clone();
        self.sensor.connect_selected_notify(move |_| {
            if !p.spectra.borrow().is_empty() {
                p.compute_spectrogram()
            }
        });
    }

    fn compute_spectrogram(self: &Rc<Self>) {
        let Some(o) = self.log() else { return };
        let sensor = if self.sensor.selected() == 1 {
            Sensor::Accel
        } else {
            Sensor::Gyro
        };
        self.spectra.borrow_mut().clear();
        self.heat.update(|d| d.spectrogram = None);
        ui::set_text(&self.notch_text, "");
        self.notch_buttons.set_visible(false);
        let log = o.log.clone();
        let p = self.clone();
        self.run(
            "Computing the spectrogram…",
            move |step| {
                Ok(log.spectrogram(sensor, 512, step).map(|all| {
                    let notch = all.first().map(|s| log.notch_suggestion(s));
                    (all, notch, log.throttle_series(), log.motor_hz_series())
                }))
            },
            move |_, r| match r {
                Err(e) => ui::set_text(
                    &p.notch_text,
                    &format!(
                        "No spectrogram: {e}. Set INS_LOG_BAT_MASK to 1, reboot and fly again."
                    ),
                ),
                Ok((all, notch, throttle, motor)) => {
                    let zero = p.log().map(|o| o.range.0).unwrap_or(0.0);
                    p.quiet.set(true);
                    let names: Vec<String> =
                        all.iter().map(|s| format!("IMU {}", s.instance)).collect();
                    let names: Vec<&str> = names.iter().map(String::as_str).collect();
                    p.imu.set_model(Some(&gtk::StringList::new(&names)));
                    p.quiet.set(false);
                    *p.spectra.borrow_mut() = all.into_iter().map(Rc::new).collect();
                    p.heat.update(|d| {
                        d.throttle = throttle;
                        d.motor_hz = motor;
                        d.zero = zero;
                    });
                    if let Some(n) = &notch {
                        let mut t = n.reasons.join("\n");
                        for (k, v) in &n.params {
                            t += &format!("\n{k}  {v}");
                        }
                        ui::set_text(&p.notch_text, &t);
                        p.notch_buttons.set_visible(!n.params.is_empty());
                    }
                    *p.notch.borrow_mut() = notch;
                    p.show_spectrogram();
                }
            },
        );
    }

    fn show_spectrogram(&self) {
        let spectra = self.spectra.borrow();
        let s = spectra.get(self.imu.selected() as usize).cloned();
        let axis = (self.axis.selected() as usize).min(2);
        let max_hz = [None, Some(500.0), Some(250.0), Some(100.0)]
            .get(self.top.selected() as usize)
            .copied()
            .flatten();
        let overlay = [Overlay::Throttle, Overlay::Rpm, Overlay::Nothing]
            .get(self.overlay.selected() as usize)
            .copied()
            .unwrap_or_default();
        self.heat.update(|d| {
            d.spectrogram = s;
            d.axis = axis;
            d.max_hz = max_hz;
            d.overlay = overlay;
        });
    }

    fn save_notch(self: &Rc<Self>, f: &Path) {
        let text: String = self
            .notch
            .borrow()
            .iter()
            .flat_map(|n| &n.params)
            .map(|(k, v)| format!("{k} {v}\n"))
            .collect();
        if text.is_empty() {
            return self.ctx.error("There is no notch suggestion to save");
        }
        self.save(f, text.into_bytes());
    }
}

// Step response
impl Tools {
    fn step_page(self: &Rc<Self>) {
        let (s, v) = body();
        v.append(&ui::wrapped(
            "How the rate controllers answer a step, estimated from the flight (as PID-Analyzer does). It needs RATE \
             messages at 100 Hz or more and some quick stick input. A response that overshoots much suggests less P or \
             more D; a slow one, more P.",
            &["dim"],
        ));
        let p = self.clone();
        let go = named(
            ui::button("Estimate", &["suggested-action"], move |_| p.compute_step()),
            "step-go",
        );
        go.set_halign(gtk::Align::Start);
        v.append(&go);
        v.append(&self.step_out);
        self.pages.add_titled(&s, Some("step"), "Step response");
    }

    fn compute_step(self: &Rc<Self>) {
        let Some(o) = self.log() else { return };
        clear(&self.step_out);
        let log = o.log.clone();
        let p = self.clone();
        self.run(
            "Estimating the step response…",
            move |step| Ok(log.step_response(step)),
            move |_, r| match r {
                Ok(a) => p.show_step(a),
                Err(e) => p.step_out.append(&ui::wrapped(&e, &["warn"])),
            },
        );
    }

    fn show_step(&self, a: StepAnalysis) {
        clear(&self.step_out);
        let ms = |v: Option<f64>| {
            v.map(|v| format!("{:.0} ms", v * 1000.0))
                .unwrap_or_else(|| "–".into())
        };
        for r in a.axes {
            self.step_out.append(&named(
                ui::wrapped(
                    &format!(
                        "{}: overshoot {:.0}%, rise {}, delay {}  ({} windows)",
                        r.axis,
                        r.overshoot_percent,
                        ms(r.rise_time_s),
                        ms(r.delay_s),
                        r.windows
                    ),
                    &["heading"],
                ),
                &format!("step-{}", r.axis),
            ));
            self.step_out.append(&step_plot(r.response));
        }
        for (axis, why) in a.missing {
            self.step_out
                .append(&ui::wrapped(&format!("{axis}: {why}"), &["warn"]));
        }
    }
}

/// A response curve with a line at 1.
fn step_plot(points: Vec<(f64, f64)>) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .hexpand(true)
        .content_height(130)
        .content_width(260)
        .build();
    area.set_draw_func(move |_, c: &cairo::Context, w, h| {
        let p = Palette::current();
        let set = |k: gtk::gdk::RGBA| {
            c.set_source_rgba(
                k.red() as f64,
                k.green() as f64,
                k.blue() as f64,
                k.alpha() as f64,
            )
        };
        set(p.panel);
        let _ = c.paint();
        let (l, r, t, b) = (34.0, 8.0, 8.0, 20.0);
        let (pw, ph) = (w as f64 - l - r, h as f64 - t - b);
        let Some(&(end, _)) = points.last() else {
            return;
        };
        let top = points.iter().map(|q| q.1).fold(1.25, f64::max).min(3.0);
        let x = |v: f64| l + v / end * pw;
        let y = |v: f64| t + (top - v.clamp(0.0, top)) / top * ph;
        c.set_font_size(11.0);
        c.set_line_width(1.0);
        for v in [0.0, 0.5, 1.0] {
            set(if v == 1.0 { p.dim } else { p.line });
            c.move_to(l, y(v).round() + 0.5);
            c.line_to(l + pw, y(v).round() + 0.5);
            let _ = c.stroke();
            set(p.dim);
            c.move_to(6.0, y(v) + 4.0);
            let _ = c.show_text(&format!("{v:.1}"));
        }
        let st = step(end * 1000.0, pw / 80.0);
        let mut ms = 0.0;
        while ms < end * 1000.0 - st * 0.4 {
            set(p.dim);
            c.move_to(x(ms / 1000.0) - 6.0, h as f64 - 6.0);
            let _ = c.show_text(&format!("{ms:.0}"));
            ms += st;
        }
        c.move_to(l + pw - 16.0, h as f64 - 6.0);
        let _ = c.show_text("ms");
        set(p.accent);
        c.set_line_width(2.0);
        c.move_to(x(0.0), y(0.0));
        for q in &points {
            c.line_to(x(q.0), y(q.1));
        }
        let _ = c.stroke();
    });
    area
}

type Compared = (Vec<ParamDifference>, Result<[LogSeries; 2], String>);

// Two logs
impl Tools {
    fn compare_page(self: &Rc<Self>) {
        let v = ui::vbox(0);
        let r = row();
        let p = self.clone();
        r.append(&ui::button("Second log…", &[], move |_| {
            let q = p.clone();
            common::open_file(&p.ctx, "Log to compare with", LOGS, move |f| {
                q.open_second(&f)
            });
        }));
        self.second_label
            .set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        self.second_label.set_hexpand(true);
        r.append(&self.second_label);
        v.append(&r);
        let r = row();
        r.append(&self.signal);
        r.append(&self.align);
        v.append(&r);
        let p = self.clone();
        self.signal.connect_activate(move |_| p.compare());
        let p = self.clone();
        self.align.connect_selected_notify(move |_| p.compare());
        ui::margins(&self.compare_note, 8);
        v.append(&self.compare_note);
        self.overlay_box.set_vexpand(true);
        v.append(&self.overlay_box);
        self.diff_box.set_vexpand(true);
        v.append(&self.diff_box);
        self.pages.add_titled(&v, Some("compare"), "Compare");
    }

    fn open_second(self: &Rc<Self>, f: &Path) {
        let path = f.to_path_buf();
        let p = self.clone();
        self.run(
            "Reading the second log…",
            move |_| {
                let log =
                    DataflashLog::open(&path).map_err(|e| format!("{}: {e}", file_name(&path)))?;
                Ok((path, Arc::new(log)))
            },
            move |_, second| {
                ui::set_text(&p.second_label, &file_name(&second.0));
                *p.second.borrow_mut() = Some(second);
                p.compare();
            },
        );
    }

    fn compare(self: &Rc<Self>) {
        clear(&self.overlay_box);
        clear(&self.diff_box);
        *self.diff_table.borrow_mut() = None;
        let second = self
            .second
            .borrow()
            .as_ref()
            .map(|s| (file_name(&s.0), s.1.clone()));
        let (Some(o), Some((name, second))) = (self.log(), second) else {
            ui::set_text(
                &self.compare_note,
                "Choose a second log to overlay a signal and list the parameters that differ.",
            );
            return;
        };
        let align = [Align::Arming, Align::Takeoff, Align::Start]
            .get(self.align.selected() as usize)
            .copied()
            .unwrap_or_default();
        let signal = self.signal.text().trim().to_string();
        let (first, first_name) = (o.log.clone(), file_name(&o.path));
        let p = self.clone();
        self.run(
            "Comparing…",
            move |_| {
                let series = |log: &DataflashLog, label: String| -> Result<LogSeries, String> {
                    let d = log
                        .aligned_series(&signal, align)
                        .map_err(|e| format!("{label}: {e}"))?;
                    let (t, v): (Vec<f64>, Vec<f64>) = d.into_iter().unzip();
                    LogSeries::new(&format!("{signal} ({label})"), "", t, v)
                        .map_err(|e| format!("{label}: {e}"))
                };
                let both = series(&first, first_name).and_then(|a| Ok([a, series(&second, name)?]));
                Ok::<Compared, String>((param_differences(&first, &second), both))
            },
            move |_, (differences, series)| {
                let n = match differences.len() {
                    1 => "1 parameter differs".to_string(),
                    n => format!("{n} parameters differ"),
                };
                match series {
                    Ok(series) => {
                        let plot = LogPlot::new();
                        plot.set_vexpand(true);
                        plot.set_size_request(-1, 150);
                        for s in series {
                            plot.add_series(s, Axis::Left);
                        }
                        plot.reset_view();
                        clear(&p.overlay_box);
                        p.overlay_box.append(&plot);
                        ui::set_text(
                            &p.compare_note,
                            &format!("{n}. Time is counted from the same moment in both logs."),
                        );
                    }
                    Err(e) => ui::set_text(&p.compare_note, &format!("{e}. {n}.")),
                }
                *p.differences.borrow_mut() = differences;
                p.show_differences();
            },
        );
    }

    fn show_differences(self: &Rc<Self>) {
        clear(&self.diff_box);
        let t = Table::new(Select::None);
        let d = Rc::new(self.differences.borrow().clone());
        let show = |v: Option<f64>| {
            v.map(|v| sig(v as f32 as f64))
                .unwrap_or_else(|| "–".into())
        };
        {
            let d = d.clone();
            t.text("Parameter", -150, false, move |i| {
                styled(d.get(i).map(|d| d.name.clone()).unwrap_or_default(), "mono")
            });
        }
        {
            let d = d.clone();
            t.text("This log", 100, true, move |i| {
                styled(d.get(i).map(|d| show(d.first)).unwrap_or_default(), "mono")
            });
        }
        {
            let d = d.clone();
            t.text("Second", 100, true, move |i| {
                styled(d.get(i).map(|d| show(d.second)).unwrap_or_default(), "mono")
            });
        }
        t.set_len(d.len());
        self.diff_box.append(&t.root);
        *self.diff_table.borrow_mut() = Some(t);
    }
}

// Photos
impl Tools {
    fn geotag_page(self: &Rc<Self>) {
        let (s, v) = body();
        v.append(&ui::wrapped(
            "Puts the position of each camera trigger into copies of the photos. The originals are never changed.",
            &["dim"],
        ));
        let r = ui::hbox(8);
        let p = self.clone();
        r.append(&ui::button("Photo folder…", &[], move |_| {
            let q = p.clone();
            pick_folder(&p.ctx, "Folder with the photos", move |f| q.set_photos(&f));
        }));
        self.photos_label
            .set_ellipsize(gtk::pango::EllipsizeMode::Start);
        self.photos_label.set_hexpand(true);
        r.append(&self.photos_label);
        v.append(&r);
        let r = ui::hbox(8);
        r.append(&self.matching);
        self.offset.set_tooltip_text(Some("Camera clock minus UTC, seconds. A camera on local time east of Greenwich is positive."));
        self.offset.set_visible(false);
        r.append(&self.offset);
        let p = self.clone();
        r.append(&named(
            ui::button("Match", &["suggested-action"], move |_| p.plan_geotag()),
            "geo-match",
        ));
        v.append(&r);
        let p = self.clone();
        self.matching
            .connect_selected_notify(move |d| p.offset.set_visible(d.selected() == 2));
        v.append(&self.geo_text);
        let p = self.clone();
        self.geo_write.set_halign(gtk::Align::Start);
        self.geo_write.connect_clicked(move |_| {
            let q = p.clone();
            pick_folder(&p.ctx, "Folder for the tagged copies", move |f| {
                q.write_geotag(&f)
            });
        });
        v.append(&self.geo_write);
        self.pages.add_titled(&s, Some("geotag"), "Geotag photos");
    }

    fn set_photos(self: &Rc<Self>, f: &Path) {
        ui::set_text(&self.photos_label, &f.display().to_string());
        *self.photos.borrow_mut() = Some(f.to_path_buf());
        self.plan_geotag();
    }

    fn plan_geotag(self: &Rc<Self>) {
        let Some(o) = self.log() else { return };
        let Some(folder) = self.photos.borrow().clone() else {
            return self.ctx.error("Choose the photo folder first");
        };
        let matching = match self.matching.selected() {
            1 => Matching::Order,
            2 => Matching::Offset(self.offset.value()),
            _ => Matching::Auto,
        };
        *self.plan.borrow_mut() = None;
        self.geo_write.set_sensitive(false);
        let log = o.log.clone();
        let p = self.clone();
        self.run(
            "Reading the photos…",
            move |_| Ok(log.geotag_plan(&folder, matching)),
            move |_, r| match r {
                Err(e) => ui::set_text(&p.geo_text, &e),
                Ok(plan) => {
                    let mut t = format!(
                        "{} photos, {} camera events ({}). {} photos matched {}.",
                        plan.photos,
                        plan.events,
                        plan.source,
                        plan.tagged.len(),
                        plan.method
                    );
                    for n in &plan.notes {
                        t += &format!("\n{n}");
                    }
                    for x in plan.unmatched_photos.iter().take(20) {
                        t += &format!("\nNo position: {}", file_name(x));
                    }
                    if plan.unmatched_photos.len() > 20 {
                        t += &format!("\n… and {} more", plan.unmatched_photos.len() - 20);
                    }
                    if !plan.unused_events.is_empty() {
                        t += &format!(
                            "\nCamera events without a photo: {}",
                            plan.unused_events.len()
                        );
                    }
                    ui::set_text(&p.geo_text, &t);
                    p.geo_write.set_sensitive(!plan.tagged.is_empty());
                    *p.plan.borrow_mut() = Some(Arc::new(plan));
                }
            },
        );
    }

    fn write_geotag(self: &Rc<Self>, out: &Path) {
        let Some(plan) = self.plan.borrow().clone() else {
            return self.ctx.error("Match the photos first");
        };
        let out = out.to_path_buf();
        let before = self.geo_text.text().to_string();
        let p = self.clone();
        self.run(
            "Writing tagged copies…",
            move |step| {
                let done = plan.write(&out, &|i, n| step(i as f64 / n.max(1) as f64))?;
                Ok((done, out))
            },
            move |_, (done, out)| {
                let mut t = format!(
                    "{before}\n{} tagged copies, positions.csv and positions.kml written to {}",
                    done.written,
                    out.display()
                );
                for (f, e) in done.failed.iter().take(10) {
                    t += &format!("\nFailed: {}: {e}", file_name(f));
                }
                ui::set_text(&p.geo_text, &t);
            },
        );
    }
}

fn pick_folder(ctx: &Rc<Ctx>, title: &str, then: impl FnOnce(PathBuf) + 'static) {
    let d = gtk::FileDialog::builder().title(title).modal(true).build();
    let c = ctx.clone();
    d.select_folder(
        Some(&ctx.window),
        gtk::gio::Cancellable::NONE,
        move |r| match r {
            Ok(f) => match f.path() {
                Some(p) => then(p),
                None => c.error("Only folders on this computer can be used"),
            },
            Err(e)
                if e.matches(gtk::DialogError::Dismissed)
                    || e.matches(gtk::DialogError::Cancelled) => {}
            Err(e) => c.error(&format!("No folder chosen: {e}")),
        },
    );
}

// Report and Google Earth
impl Tools {
    fn export_page(self: &Rc<Self>) {
        let (s, v) = body();
        let button = |text: &str, name: &str, f: fn(&Rc<Self>)| {
            let p = self.clone();
            let b = named(ui::button(text, &[], move |_| f(&p)), name);
            b.set_halign(gtk::Align::Start);
            b
        };
        v.append(&ui::label("Flight report", &["heading"]));
        v.append(&ui::wrapped(
            "One page with the figures of the flight, modes, warnings and plots. It opens in any browser and loads nothing from the internet. A name ending in .txt gives plain text.",
            &["dim"],
        ));
        v.append(&button("Save report…", "report-save", |p| {
            let Some(o) = p.log() else { return };
            let q = p.clone();
            common::save_file(
                &p.ctx,
                "Save flight report",
                &format!("{}-report.html", stem(&o)),
                move |f| q.save_report(&f),
            );
        }));
        v.append(&ui::label("Google Earth", &["heading"]));
        v.append(&ui::wrapped(
            "The path in 3D coloured by flight mode, with events, the mission and time stamps.",
            &["dim"],
        ));
        v.append(&button("Save KMZ or KML…", "earth-save", |p| {
            let Some(o) = p.log() else { return };
            let q = p.clone();
            common::save_file(
                &p.ctx,
                "Save for Google Earth",
                &format!("{}.kmz", stem(&o)),
                move |f| q.save_earth(&f),
            );
        }));
        self.pages
            .add_titled(&s, Some("export"), "Report and Earth");
    }

    fn save_report(self: &Rc<Self>, f: &Path) {
        let Some(o) = self.log() else { return };
        let text = f.extension().is_some_and(|e| e.eq_ignore_ascii_case("txt"));
        let (log, name, path, input) = (o.log.clone(), stem(&o), f.to_path_buf(), o.path.clone());
        let saved = file_name(f);
        let c = self.ctx.clone();
        self.run(
            "Writing the report…",
            move |_| {
                let data = if text {
                    log.flight_summary().text()
                } else {
                    log.report_html(&name)
                };
                write_file(&path, data.as_bytes(), &input)
                    .map_err(|e| format!("Report not saved: {e}"))
            },
            move |_, ()| c.toast(&format!("{saved} saved")),
        );
    }

    fn save_earth(self: &Rc<Self>, f: &Path) {
        let Some(o) = self.log() else { return };
        let zip = !f.extension().is_some_and(|e| e.eq_ignore_ascii_case("kml"));
        let (log, name, path, input) = (o.log.clone(), stem(&o), f.to_path_buf(), o.path.clone());
        let saved = file_name(f);
        let c = self.ctx.clone();
        self.run(
            "Writing the Google Earth file…",
            move |_| {
                let kml = log
                    .flight_kml(&name)
                    .map_err(|e| format!("Not saved: {e}"))?;
                let data = if zip { kmz(&kml)? } else { kml.into_bytes() };
                write_file(&path, &data, &input).map_err(|e| format!("Not saved: {e}"))
            },
            move |_, ()| c.toast(&format!("{saved} saved")),
        );
    }
}
