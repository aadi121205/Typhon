//! Head-up display: horizon, tapes and vehicle state.

use crate::draw::{pt, rect, Canvas, Font, TextCache};
use crate::math::{self, Eased};
use crate::palette::alpha;
use crate::{Level, Palette};
use gtk4::{gdk::RGBA, glib, prelude::*, subclass::prelude::*};
use std::cell::{Cell, RefCell};

/// GPS fix type, in increasing quality.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GpsFix {
    NoGps,
    NoFix,
    Fix2D,
    Fix3D,
    Dgps,
    RtkFloat,
    RtkFixed,
}

impl GpsFix {
    pub fn label(self) -> &'static str {
        match self {
            GpsFix::NoGps => "NO GPS",
            GpsFix::NoFix => "NO FIX",
            GpsFix::Fix2D => "2D",
            GpsFix::Fix3D => "3D",
            GpsFix::Dgps => "DGPS",
            GpsFix::RtkFloat => "RTK FLT",
            GpsFix::RtkFixed => "RTK FIX",
        }
    }
}

/// Which speed the left tape shows. The other one goes underneath it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SpeedSource {
    /// Copter and rover.
    #[default]
    Ground,
    /// Plane.
    Air,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum LinkState {
    /// Never connected, or disconnected on purpose.
    #[default]
    Disconnected,
    Connected,
    /// Heartbeats stopped `age_s` seconds ago. Everything is drawn as stale.
    Lost {
        age_s: f64,
    },
}

/// A warning for the centre of the display, such as a failsafe or a pre-arm failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HudMessage {
    pub level: Level,
    pub text: String,
}

/// Groups of values whose telemetry has stopped arriving.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HudStale {
    pub attitude: bool,
    pub heading: bool,
    pub speed: bool,
    pub altitude: bool,
    pub battery: bool,
    pub gps: bool,
    pub status: bool,
    pub navigation: bool,
}

impl HudStale {
    pub const ALL: HudStale = HudStale {
        attitude: true,
        heading: true,
        speed: true,
        altitude: true,
        battery: true,
        gps: true,
        status: true,
        navigation: true,
    };
}

/// Everything the HUD shows. Metres, metres per second, degrees, volts, amperes, percent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HudData {
    pub link: LinkState,
    pub stale: HudStale,
    /// Positive is right wing down.
    pub roll: Option<f64>,
    /// Positive is nose up.
    pub pitch: Option<f64>,
    pub heading: Option<f64>,
    /// Direction of travel over the ground; with `climb` and `groundspeed` it places the flight-path marker.
    pub course: Option<f64>,
    pub airspeed: Option<f64>,
    pub groundspeed: Option<f64>,
    pub speed_source: SpeedSource,
    /// Altitude above home.
    pub altitude: Option<f64>,
    pub climb: Option<f64>,
    pub target_heading: Option<f64>,
    pub target_speed: Option<f64>,
    pub target_altitude: Option<f64>,
    pub throttle: Option<f64>,
    pub mode: Option<String>,
    pub armed: Option<bool>,
    pub battery_voltage: Option<f64>,
    pub battery_current: Option<f64>,
    pub battery_remaining: Option<f64>,
    /// Overrides the level derived from `battery_remaining` (25 % warns, 15 % is critical).
    pub battery_level: Option<Level>,
    pub gps_fix: Option<GpsFix>,
    pub gps_satellites: Option<u32>,
    pub gps_hdop: Option<f64>,
    /// Direction the wind comes from.
    pub wind_direction: Option<f64>,
    pub wind_speed: Option<f64>,
    pub ekf: Level,
    pub vibration: Level,
    pub waypoint: Option<u32>,
    pub waypoint_distance: Option<f64>,
    /// Failsafes and pre-arm failures. The most severe are shown first.
    pub messages: Vec<HudMessage>,
}

impl HudData {
    /// Rounds away changes that would not move a pixel, and turns NaN into unknown.
    fn normalised(mut self) -> Self {
        let q = math::quantise;
        self.roll = q(self.roll, 0.05).map(math::wrap_180);
        self.pitch = q(self.pitch, 0.05);
        self.heading = q(self.heading, 0.1).map(math::wrap_360);
        self.course = q(self.course, 0.5).map(math::wrap_360);
        for v in [
            &mut self.airspeed,
            &mut self.groundspeed,
            &mut self.altitude,
        ] {
            *v = q(*v, 0.02);
        }
        self.climb = q(self.climb, 0.05);
        self.target_heading = q(self.target_heading, 0.5);
        self.target_speed = q(self.target_speed, 0.1);
        self.target_altitude = q(self.target_altitude, 0.1);
        self.throttle = q(self.throttle, 1.0);
        self.battery_voltage = q(self.battery_voltage, 0.1);
        self.battery_current = q(self.battery_current, 0.1);
        self.battery_remaining = q(self.battery_remaining, 1.0);
        self.gps_hdop = q(self.gps_hdop, 0.1);
        self.wind_direction = q(self.wind_direction, 2.0);
        self.wind_speed = q(self.wind_speed, 0.1);
        self.waypoint_distance = q(self.waypoint_distance, 1.0);
        if let LinkState::Lost { age_s } = &mut self.link {
            *age_s = if age_s.is_finite() {
                age_s.floor().max(0.0)
            } else {
                0.0
            };
            self.stale = HudStale::ALL;
        }
        if self.link == LinkState::Disconnected {
            // Leftover values must not look like a live vehicle.
            self = HudData {
                speed_source: self.speed_source,
                ..HudData::default()
            };
        }
        self.messages.sort_by_key(|m| std::cmp::Reverse(m.level));
        self
    }
}

fn battery_level(d: &HudData) -> Level {
    d.battery_level.unwrap_or(match d.battery_remaining {
        None => Level::Unknown,
        Some(p) if p <= 15.0 => Level::Danger,
        Some(p) if p <= 25.0 => Level::Warn,
        Some(_) => Level::Ok,
    })
}

fn gps_level(d: &HudData) -> Level {
    match d.gps_fix {
        None => Level::Unknown,
        Some(f) if f < GpsFix::Fix3D => Level::Danger,
        Some(_)
            if d.gps_satellites.is_some_and(|n| n < 8) || d.gps_hdop.is_some_and(|h| h > 1.5) =>
        {
            Level::Warn
        }
        Some(_) => Level::Ok,
    }
}

/// Display units: shown value = SI value * factor.
#[derive(Clone, Debug, PartialEq)]
pub struct HudUnits {
    pub speed_factor: f64,
    pub speed_label: String,
    pub altitude_factor: f64,
    pub altitude_label: String,
}

impl Default for HudUnits {
    fn default() -> Self {
        Self {
            speed_factor: 1.0,
            speed_label: "m/s".into(),
            altitude_factor: 1.0,
            altitude_label: "m".into(),
        }
    }
}

/// Where things go for a given size.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Layout {
    w: f32,
    /// Scale for text and fittings: 1 at 340x216.
    u: f32,
    heading_h: f32,
    strip_h: f32,
    /// Second status strip with battery, GPS, EKF and vibration.
    second_strip: bool,
    /// Wind and waypoint boxes.
    corners: bool,
    speed_w: f32,
    alt_w: f32,
    /// Top and height of the horizon between the heading tape and the strips.
    y: f32,
    h: f32,
    cx: f32,
    cy: f32,
    radius: f32,
}

impl Layout {
    fn new(w: f32, h: f32) -> Self {
        let u = (w / 340.0)
            .min(h / 216.0)
            .max(0.1)
            .powf(0.7)
            .clamp(0.9, 2.2);
        let (heading_h, strip_h) = ((24.0 * u).round(), (20.0 * u).round());
        let second_strip = h >= 230.0;
        let bottom = strip_h * if second_strip { 2.0 } else { 1.0 };
        let zone = (h - heading_h - bottom).max(1.0);
        let (speed_w, alt_w) = ((52.0 * u).round(), (58.0 * u).round());
        let inner = (w - speed_w - alt_w).max(1.0);
        Layout {
            w,
            u,
            heading_h,
            strip_h,
            second_strip,
            corners: zone >= 130.0 * u,
            speed_w,
            alt_w,
            y: heading_h,
            h: zone,
            cx: (speed_w + inner / 2.0).round(),
            cy: (heading_h + zone / 2.0).round(),
            radius: (zone * 0.41).min(inner * 0.42),
        }
    }

    fn inner(&self) -> f32 {
        self.w - self.speed_w - self.alt_w
    }

    /// Rows available for messages below the aircraft symbol.
    fn message_rows(&self) -> usize {
        let top = self.cy + 24.0 * self.u;
        let bottom = self.y + self.h - if self.corners { 20.0 * self.u } else { 2.0 };
        (((bottom - top) / (19.0 * self.u)).floor() as usize).clamp(1, 4)
    }
}

struct TapeSpec<'a> {
    x: f32,
    w: f32,
    left: bool,
    shown: Option<f64>,
    actual: Option<f64>,
    target: Option<f64>,
    header: String,
    footer: Option<(String, RGBA)>,
    /// Pixels per displayed unit.
    ppu: f64,
    floor: Option<f64>,
    stale: bool,
    layout: &'a Layout,
}

mod imp {
    use super::*;

    pub struct Hud {
        pub data: RefCell<HudData>,
        pub units: RefCell<HudUnits>,
        pub cache: TextCache,
        pub roll: Cell<Eased>,
        pub pitch: Cell<Eased>,
        pub heading: Cell<Eased>,
        pub speed: Cell<Eased>,
        pub altitude: Cell<Eased>,
        pub climb: Cell<Eased>,
        pub tau: Cell<f64>,
        pub last_sample: Cell<i64>,
        pub last_frame: Cell<Option<i64>>,
        pub ticking: Cell<bool>,
        pub draws: Cell<u64>,
    }

    impl Default for Hud {
        fn default() -> Self {
            Self {
                data: RefCell::default(),
                units: RefCell::default(),
                cache: TextCache::default(),
                roll: Cell::new(Eased::new(true, 0.04)),
                pitch: Cell::new(Eased::new(false, 0.04)),
                heading: Cell::new(Eased::new(true, 0.1)),
                speed: Cell::new(Eased::new(false, 0.02)),
                altitude: Cell::new(Eased::new(false, 0.02)),
                climb: Cell::new(Eased::new(false, 0.05)),
                tau: Cell::new(0.04),
                last_sample: Cell::new(0),
                last_frame: Cell::new(None),
                ticking: Cell::new(false),
                draws: Cell::new(0),
            }
        }
    }

    impl Hud {
        pub fn eased(&self) -> [&Cell<Eased>; 6] {
            [
                &self.roll,
                &self.pitch,
                &self.heading,
                &self.speed,
                &self.altitude,
                &self.climb,
            ]
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Hud {
        const NAME: &'static str = "TyphonHud";
        type Type = super::Hud;
        type ParentType = gtk4::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("hud");
            klass.set_accessible_role(gtk4::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for Hud {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_overflow(gtk4::Overflow::Hidden);
            obj.update_property(&[gtk4::accessible::Property::Label("Flight display, no data")]);
        }
    }

    impl WidgetImpl for Hud {
        fn measure(&self, orientation: gtk4::Orientation, _: i32) -> (i32, i32, i32, i32) {
            if orientation == gtk4::Orientation::Horizontal {
                (300, 420, -1, -1)
            } else {
                (190, 280, -1, -1)
            }
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let obj = self.obj();
            let (w, h) = (obj.width() as f32, obj.height() as f32);
            if w < 1.0 || h < 1.0 {
                return;
            }
            self.draws.set(self.draws.get() + 1);
            let c = Canvas {
                s: snapshot,
                cache: &self.cache,
                widget: obj.upcast_ref(),
                pal: Palette::current(),
            };
            self.draw(&c, &Layout::new(w, h));
        }

        fn system_setting_changed(&self, setting: &gtk4::SystemSetting) {
            self.parent_system_setting_changed(setting);
            self.cache.clear();
            self.obj().queue_draw();
        }
    }

    /// Mixes towards grey of the same brightness.
    fn greyed(c: RGBA) -> RGBA {
        let y = 0.3 * c.red() + 0.59 * c.green() + 0.11 * c.blue();
        let m = |v: f32| v * 0.12 + y * 0.88;
        RGBA::new(m(c.red()), m(c.green()), m(c.blue()), 1.0)
    }

    impl Hud {
        fn draw(&self, c: &Canvas, l: &Layout) {
            let d = &*self.data.borrow();
            let units = &*self.units.borrow();
            self.attitude(c, l, d);
            self.speed_tape(c, l, d, units);
            self.altitude_tape(c, l, d, units);
            self.heading_tape(c, l, d);
            self.corners(c, l, d, units);
            self.messages(c, l, d);
            self.strips(c, l, d);
            if let LinkState::Lost { age_s } = d.link {
                let h = 20.0 * l.u;
                c.fill(l.speed_w, l.y, l.inner(), h, c.pal.danger);
                let text = format!("LINK LOST {age_s:02.0}s");
                let font = Font::mono(13.0 * l.u);
                c.text_fit(
                    font,
                    &text,
                    l.cx,
                    l.y + h / 2.0,
                    0.5,
                    0.5,
                    l.inner() - 4.0,
                    c.pal.on_fill,
                );
            }
        }

        fn attitude(&self, c: &Canvas, l: &Layout, d: &HudData) {
            let p = &c.pal;
            let u = l.u;
            let (Some(roll), Some(pitch)) = (self.roll.get().get(), self.pitch.get().get()) else {
                // A level horizon would look like a level aircraft, so draw none.
                c.fill(0.0, l.y, l.w, l.h, p.raised);
                let text = if d.link == LinkState::Disconnected {
                    "NO LINK"
                } else {
                    "NO ATTITUDE"
                };
                let font = Font::mono(14.0 * u);
                let (tw, th) = c.measure(font, text);
                let (bw, bh) = (tw + 16.0 * u, th + 8.0 * u);
                c.panel(l.cx - bw / 2.0, l.cy - bh / 2.0, bw, bh, p.panel, p.dim);
                c.text(font, text, l.cx, l.cy, 0.5, 0.5, p.text);
                return;
            };
            let stale = d.stale.attitude;
            let (sky, ground) = if stale {
                (greyed(p.sky), greyed(p.ground))
            } else {
                (p.sky, p.ground)
            };
            let ink = if stale { alpha(p.text, 0.55) } else { p.text };
            let ppd = l.h / 42.0;
            let reach = l.radius * 0.76;

            c.s.push_clip(&rect(0.0, l.y, l.w, l.h));
            c.s.save();
            c.s.translate(&pt(l.cx, l.cy));
            c.s.rotate(-roll as f32);
            // Keep a sliver of sky or ground in view so that up is always visible.
            let limit = l.h * 0.42;
            let horizon = (pitch as f32 * ppd).clamp(-limit, limit);
            let far = l.w + l.h;
            c.fill(-far, -2.0 * far, 2.0 * far, 2.0 * far + horizon, sky);
            c.fill(-far, horizon, 2.0 * far, 2.0 * far, ground);
            c.fill(-far, horizon - 1.0, 2.0 * far, 2.0, ink);

            let font = Font::mono(11.0 * u);
            for t in math::ticks(-90.0, 90.0, 5.0) {
                let y = (pitch - t) as f32 * ppd;
                if t == 0.0 || y.abs() > reach {
                    continue;
                }
                let major = (t / 10.0).fract() == 0.0;
                let half = if major { 30.0 * u } else { 14.0 * u };
                let lw = 1.5f32.max(1.3 * u);
                if t > 0.0 {
                    c.fill(-half, y - lw / 2.0, 2.0 * half, lw, ink);
                } else {
                    let (dash, gap) = (5.0 * u, 3.0 * u);
                    let mut x = 0.0;
                    while x < half {
                        let len = dash.min(half - x);
                        c.fill(x, y - lw / 2.0, len, lw, ink);
                        c.fill(-x - len, y - lw / 2.0, len, lw, ink);
                        x += dash + gap;
                    }
                }
                if major {
                    // Hooks point to the horizon.
                    let hook = 5.0 * u;
                    let hy = if t > 0.0 { y } else { y - hook };
                    c.fill(-half, hy, lw, hook, ink);
                    c.fill(half - lw, hy, lw, hook, ink);
                    // Further out the numbers would run into the bank scale.
                    if y.abs() < l.radius * 0.62 {
                        let label = format!("{:.0}", t.abs());
                        c.text(font, &label, -half - 4.0 * u, y, 1.0, 0.5, ink);
                        c.text(font, &label, half + 4.0 * u, y, 0.0, 0.5, ink);
                    }
                }
                if t.abs() == 45.0 || t.abs() == 65.0 {
                    // Unusual attitude: chevrons pointing to the horizon.
                    let s = if t > 0.0 { 1.0 } else { -1.0 };
                    let v = [
                        (-18.0 * u, y - 6.0 * u * s),
                        (0.0, y + 8.0 * u * s),
                        (18.0 * u, y - 6.0 * u * s),
                    ];
                    c.stroke(&v, false, 6.0 * u, p.on_fill);
                    c.stroke(&v, false, 3.5 * u, p.danger);
                }
            }
            if let (Some(vz), Some(gs), Some(course), Some(hdg), false) = (
                d.climb,
                d.groundspeed,
                d.course,
                d.heading,
                stale || d.stale.speed,
            ) {
                let y = (pitch - vz.atan2(gs).to_degrees()) as f32 * ppd;
                let x = math::wrap_180(course - hdg) as f32 * ppd;
                if gs > 1.5 && x.hypot(y) < reach {
                    let r = 5.0 * u;
                    c.ring(x, y, r, 1.8 * u, ink);
                    c.fill(x - r - 5.0 * u, y - 0.8 * u, 5.0 * u, 1.6 * u, ink);
                    c.fill(x + r, y - 0.8 * u, 5.0 * u, 1.6 * u, ink);
                    c.fill(x - 0.8 * u, y - r - 4.0 * u, 1.6 * u, 4.0 * u, ink);
                }
            }
            c.s.restore();

            // Bank scale, fixed to the aircraft; the inner pointer stays with the sky.
            let r = l.radius;
            let arc: Vec<_> = (-60..=60)
                .step_by(4)
                .map(|a| {
                    let a = (a as f32).to_radians();
                    (l.cx + r * a.sin(), l.cy - r * a.cos())
                })
                .collect();
            c.stroke(&arc, false, 1.5 * u, ink);
            for a in [-60, -45, -30, -20, -10, 10, 20, 30, 45, 60] {
                let len = if a % 30 == 0 { 9.0 * u } else { 5.0 * u };
                c.s.save();
                c.s.translate(&pt(l.cx, l.cy));
                c.s.rotate(a as f32);
                c.fill(-0.75 * u, -r - len, 1.5 * u, len, ink);
                c.s.restore();
            }
            let s = 6.0 * u;
            let top = l.cy - r;
            c.polygon(
                &[
                    (l.cx, top),
                    (l.cx - s, top - 1.4 * s),
                    (l.cx + s, top - 1.4 * s),
                ],
                ink,
            );
            c.s.save();
            c.s.translate(&pt(l.cx, l.cy));
            c.s.rotate(-roll as f32);
            let tri = [(0.0, -r + 1.5 * u), (-s, -r + 1.6 * s), (s, -r + 1.6 * s)];
            let fill = if stale { greyed(p.path) } else { p.path };
            c.stroke(&tri, true, 2.0 * u, Palette::LIGHT.text);
            c.polygon(&tri, fill);
            c.s.restore();

            let wing = [
                (-24.0, 0.0),
                (-9.0, 0.0),
                (0.0, 7.0),
                (9.0, 0.0),
                (24.0, 0.0),
            ]
            .map(|(x, y)| (l.cx + x * u, l.cy + y * u));
            c.stroke(&wing, false, 5.0 * u, Palette::LIGHT.text);
            c.stroke(&wing, false, 2.8 * u, fill);
            if stale && !matches!(d.link, LinkState::Lost { .. }) {
                self.tag(c, l.cx, l.y + 10.0 * u, u, "ATTITUDE STALE");
            }
            c.s.pop();
        }

        /// A small amber flag that says a value is old.
        fn tag(&self, c: &Canvas, x: f32, y: f32, u: f32, text: &str) {
            let font = Font::mono(10.0 * u);
            let (w, h) = c.measure(font, text);
            c.fill(
                x - w / 2.0 - 3.0 * u,
                y - h / 2.0,
                w + 6.0 * u,
                h,
                c.pal.warn,
            );
            c.text(font, text, x, y, 0.5, 0.5, c.pal.on_fill);
        }

        fn tape(&self, c: &Canvas, t: TapeSpec) {
            let (p, l, u) = (&c.pal, t.layout, t.layout.u);
            let (x, y, w, h) = (t.x, l.y, t.w, l.h);
            c.fill(x, y, w, h, alpha(p.panel, 0.88));
            let edge = if t.left { x + w - 1.0 } else { x };
            c.fill(edge, y, 1.0, h, p.line);
            let ink = if t.stale { alpha(p.dim, 0.6) } else { p.text };
            let inner = |d: f32, len: f32| if t.left { x + w - d - len } else { x + d };
            let cap = 15.0 * u;
            let small = Font::mono(10.0 * u);
            let rows = if t.target.is_some() { 2.0 } else { 1.0 };
            let foot = if t.footer.is_some() { cap } else { 0.0 };

            if let Some(v) = t.shown {
                let (top, bottom) = (y + cap * rows, y + h - foot);
                c.s.push_clip(&rect(x, top, w, bottom - top));
                let (minor, n) = math::tape_steps(t.ppu, 30.0 * u as f64);
                let font = Font::mono(11.0 * u);
                for k in math::tape_ticks(v, (h / 2.0) as f64, t.ppu, minor, n) {
                    if t.floor.is_some_and(|f| k.value < f - 1e-6) {
                        continue;
                    }
                    let ty = l.cy - k.offset as f32;
                    let len = if k.major { 8.0 * u } else { 4.0 * u };
                    c.fill(inner(0.0, len), ty - 0.5, len, 1.0, ink);
                    // A label half hidden by the readout or cut by the end of the tape could be misread.
                    let clear =
                        (ty - l.cy).abs() > 19.0 * u && ty > top + 6.0 * u && ty < bottom - 6.0 * u;
                    if k.major && clear {
                        let decimals = math::step_decimals(minor * n as f64);
                        let label = math::fmt(Some(k.value), decimals);
                        c.text(
                            font,
                            &label,
                            inner(11.0 * u, 0.0),
                            ty,
                            if t.left { 1.0 } else { 0.0 },
                            0.5,
                            ink,
                        );
                    }
                }
                c.s.pop();
                if let Some(target) = t.target {
                    // Held at the end of the tape when the target is out of view.
                    let ty = (l.cy - ((target - v) * t.ppu) as f32)
                        .clamp(top + 6.0 * u, bottom - 6.0 * u);
                    let s = if t.left { 1.0 } else { -1.0 };
                    let e = if t.left { x + w } else { x };
                    let bug = [
                        (e, ty - 7.0 * u),
                        (e - 7.0 * u * s, ty - 7.0 * u),
                        (e - 2.5 * u * s, ty),
                        (e - 7.0 * u * s, ty + 7.0 * u),
                        (e, ty + 7.0 * u),
                    ];
                    c.polygon(&bug, if t.stale { p.dim } else { p.guided });
                    c.stroke(&bug, true, 1.0, Palette::LIGHT.text);
                }
            }

            let bh = 24.0 * u;
            let (bx, bw) = (x + 1.0, w - 2.0);
            c.panel(
                bx,
                l.cy - bh / 2.0,
                bw,
                bh,
                p.bg,
                if t.stale { p.dim } else { p.text },
            );
            let text = math::fmt_readout(t.actual);
            let mut font = Font::mono(15.0 * u);
            let tw = c.measure(font, &text).0;
            if tw > bw - 6.0 {
                font = Font::mono(font.px() * (bw - 6.0) / tw);
            }
            c.text(
                font,
                &text,
                x + w / 2.0,
                l.cy,
                0.5,
                0.5,
                if t.stale { p.dim } else { p.text },
            );

            if t.stale {
                self.tag(c, x + w / 2.0, y + cap / 2.0, u, "STALE");
            } else {
                c.text_fit(
                    small,
                    &t.header,
                    x + w / 2.0,
                    y + cap / 2.0,
                    0.5,
                    0.5,
                    w - 2.0,
                    p.dim,
                );
            }
            if let Some(target) = t.target {
                let text = format!("\u{2192}{}", math::fmt_readout(Some(target)));
                let ink = if t.stale { p.dim } else { p.guided_text };
                c.text_fit(
                    small,
                    &text,
                    x + w / 2.0,
                    y + cap * 1.4,
                    0.5,
                    0.5,
                    w - 2.0,
                    ink,
                );
            }
            if let Some((text, ink)) = t.footer {
                let ink = if t.stale { p.dim } else { ink };
                c.text_fit(
                    small,
                    &text,
                    x + w / 2.0,
                    y + h - cap / 2.0,
                    0.5,
                    0.5,
                    w - 2.0,
                    ink,
                );
            }
        }

        fn speed_tape(&self, c: &Canvas, l: &Layout, d: &HudData, units: &HudUnits) {
            let k = units.speed_factor;
            let (name, actual, other, second) = match d.speed_source {
                SpeedSource::Ground => ("GS", d.groundspeed, "AS", d.airspeed),
                SpeedSource::Air => ("AS", d.airspeed, "GS", d.groundspeed),
            };
            let footer = format!("{other} {}", math::fmt_readout(second.map(|v| v * k)));
            self.tape(
                c,
                TapeSpec {
                    x: 0.0,
                    w: l.speed_w,
                    left: true,
                    shown: self.speed.get().get().map(|v| v * k),
                    actual: actual.map(|v| v * k),
                    target: d.target_speed.map(|v| v * k),
                    header: format!("{name} {}", units.speed_label),
                    footer: Some((footer, c.pal.text)),
                    ppu: l.h as f64 / (20.0 * k),
                    floor: Some(0.0),
                    stale: d.stale.speed,
                    layout: l,
                },
            );
        }

        fn altitude_tape(&self, c: &Canvas, l: &Layout, d: &HudData, units: &HudUnits) {
            let (k, p, u) = (units.altitude_factor, &c.pal, l.u);
            let bar = (7.0 * u).round();
            let climb = d.climb;
            let sinking = climb.is_some_and(|v| v < -5.0);
            let arrow = match climb {
                Some(v) if v >= 0.05 => "\u{2191}",
                Some(v) if v <= -0.05 => "\u{2193}",
                _ => "VS ",
            };
            let shown_climb = match climb {
                Some(v) => math::fmt(Some(v.abs() * k), 1),
                None => math::DASH.into(),
            };
            let footer = format!("{arrow}{shown_climb}{}", if sinking { "!" } else { "" });
            self.tape(
                c,
                TapeSpec {
                    x: l.w - l.alt_w,
                    w: l.alt_w - bar,
                    left: false,
                    shown: self.altitude.get().get().map(|v| v * k),
                    actual: d.altitude.map(|v| v * k),
                    target: d.target_altitude.map(|v| v * k),
                    header: format!("ALT {}", units.altitude_label),
                    footer: Some((footer, if sinking { p.warn } else { p.text })),
                    ppu: l.h as f64 / (40.0 * k),
                    floor: None,
                    stale: d.stale.altitude,
                    layout: l,
                },
            );
            // Climb rate, full scale 10 m/s.
            let x = l.w - bar;
            c.fill(x, l.y, bar, l.h, p.panel);
            c.fill(x, l.y, 1.0, l.h, p.line);
            for v in [-1.0, -0.5, 0.5, 1.0f32] {
                c.fill(x + 1.0, l.cy - v * l.h * 0.46 - 0.5, bar, 1.0, p.dim);
            }
            if let Some(v) = self.climb.get().get() {
                let len = (v / 10.0).clamp(-1.0, 1.0) as f32 * l.h * 0.46;
                let ink = match () {
                    _ if d.stale.altitude => p.dim,
                    _ if sinking => p.warn,
                    _ => p.ok,
                };
                c.fill(x + 1.0, l.cy.min(l.cy - len), bar - 1.0, len.abs(), ink);
            }
            c.fill(x + 1.0, l.cy - 1.0, bar, 2.0, p.text);
        }

        fn heading_tape(&self, c: &Canvas, l: &Layout, d: &HudData) {
            let (p, u, h) = (&c.pal, l.u, l.heading_h);
            c.fill(0.0, 0.0, l.w, h, p.panel);
            c.fill(0.0, h - 1.0, l.w, 1.0, p.line);
            let stale = d.stale.heading;
            let ink = if stale { alpha(p.dim, 0.6) } else { p.text };
            let ppd = 3.6 * u;
            if let Some(v) = self.heading.get().get() {
                c.s.push_clip(&rect(0.0, 0.0, l.w, h));
                let font = Font::mono(11.0 * u);
                for k in math::tape_ticks(v, l.w as f64, ppd as f64, 5.0, 3) {
                    let x = l.cx + k.offset as f32;
                    let len = if k.major { 6.0 * u } else { 4.0 * u };
                    c.fill(x - 0.5, h - 1.0 - len, 1.0, len, ink);
                    if k.major && (x - l.cx).abs() > 38.0 * u && x > 12.0 * u && x < l.w - 12.0 * u
                    {
                        c.text(
                            font,
                            &math::heading_label(k.value),
                            x,
                            h * 0.36,
                            0.5,
                            0.5,
                            ink,
                        );
                    }
                }
                if let Some(t) = d.target_heading {
                    let s = 6.0 * u;
                    let x = (l.cx + math::wrap_180(t - v) as f32 * ppd).clamp(s, l.w - s);
                    let bug = [
                        (x - s, h - 1.0),
                        (x - s, h - 1.0 - s),
                        (x, h - 1.0 - 0.35 * s),
                        (x + s, h - 1.0 - s),
                        (x + s, h - 1.0),
                    ];
                    c.polygon(&bug, if stale { p.dim } else { p.guided });
                    c.stroke(&bug, true, 1.0, Palette::LIGHT.text);
                }
                c.s.pop();
            }
            let bw = 46.0 * u;
            c.panel(
                l.cx - bw / 2.0,
                0.0,
                bw,
                h - 1.0,
                p.bg,
                if stale { p.dim } else { p.text },
            );
            let text = math::fmt_heading(d.heading);
            c.text(
                Font::mono(15.0 * u),
                &text,
                l.cx,
                h / 2.0,
                0.5,
                0.5,
                if stale { p.dim } else { p.text },
            );
            if stale {
                self.tag(c, l.cx + bw / 2.0 + 24.0 * u, h / 2.0, u, "STALE");
            }
        }

        fn corners(&self, c: &Canvas, l: &Layout, d: &HudData, units: &HudUnits) {
            if !l.corners {
                return;
            }
            let (p, u) = (&c.pal, l.u);
            let ink = if d.stale.navigation { p.dim } else { p.text };
            let font = Font::mono(11.0 * u);
            let h = 17.0 * u;
            let y = l.y + l.h - h - 2.0;
            let pad = 4.0 * u;
            let mut left = 0.0;
            if let Some(speed) = d.wind_speed {
                let text = math::fmt(Some(speed * units.speed_factor), 1);
                let tw = c.measure(font, &text).0;
                let icon = 12.0 * u;
                let w = tw + icon + 3.0 * pad;
                let x = l.speed_w + 2.0;
                c.panel(x, y, w, h, alpha(p.panel, 0.88), p.line);
                if let (Some(from), Some(hdg)) = (d.wind_direction, d.heading) {
                    // The arrow flies with the wind, relative to the nose.
                    c.s.save();
                    c.s.translate(&pt(x + pad + icon / 2.0, y + h / 2.0));
                    c.s.rotate(math::wrap_180(from + 180.0 - hdg) as f32);
                    let r = icon / 2.0;
                    c.polygon(
                        &[(0.0, -r), (r * 0.7, r), (0.0, r * 0.45), (-r * 0.7, r)],
                        ink,
                    );
                    c.s.restore();
                } else {
                    c.text(font, "~", x + pad + icon / 2.0, y + h / 2.0, 0.5, 0.5, ink);
                }
                c.text(font, &text, x + w - pad, y + h / 2.0, 1.0, 0.5, ink);
                left = w + 4.0;
            }
            if d.waypoint.is_some() || d.waypoint_distance.is_some() {
                let n = d.waypoint.map_or(math::DASH.into(), |n| n.to_string());
                let dist = match d.waypoint_distance.map(|v| v * units.altitude_factor) {
                    Some(v) if v >= 10_000.0 && units.altitude_factor == 1.0 => {
                        format!("{:.1}km", v / 1000.0)
                    }
                    v => format!("{}{}", math::fmt(v, 0), units.altitude_label),
                };
                let text = format!("WP{n} {dist}");
                let w = c.measure(font, &text).0 + 2.0 * pad;
                if left + w + 6.0 <= l.inner() {
                    let x = l.w - l.alt_w - 2.0 - w;
                    c.panel(x, y, w, h, alpha(p.panel, 0.88), p.line);
                    c.text(font, &text, x + pad, y + h / 2.0, 0.0, 0.5, ink);
                }
            }
        }

        fn messages(&self, c: &Canvas, l: &Layout, d: &HudData) {
            if d.messages.is_empty() {
                return;
            }
            let (p, u) = (&c.pal, l.u);
            let rows = l.message_rows();
            let font = Font::sans(12.0 * u).bold();
            let (h, icon, pad) = (18.0 * u, 11.0 * u, 5.0 * u);
            let max = l.inner() - 8.0;
            for (i, m) in d.messages.iter().take(rows).enumerate() {
                let hidden = d.messages.len() - rows.min(d.messages.len());
                let more = if i + 1 == rows && hidden > 0 {
                    format!("  +{hidden}")
                } else {
                    String::new()
                };
                let more_w = if more.is_empty() {
                    0.0
                } else {
                    c.measure(font, &more).0
                };
                let text = c.fit(font, &m.text, max - icon - 3.0 * pad - more_w) + &more;
                let w = c.measure(font, &text).0 + icon + 3.0 * pad;
                let (x, y) = (l.cx - w / 2.0, l.cy + 24.0 * u + i as f32 * (h + u));
                let level = p.level(m.level);
                let (fill, ink, mark) = if m.level == Level::Danger {
                    (level, p.on_fill, level)
                } else {
                    (p.panel, p.text, p.panel)
                };
                c.panel(x, y, w, h, fill, level);
                let badge = if m.level == Level::Danger {
                    p.on_fill
                } else {
                    level
                };
                c.level_icon(x + pad, y + (h - icon) / 2.0, icon, m.level, badge, mark);
                c.text(
                    font,
                    &text,
                    x + 2.0 * pad + icon,
                    y + h / 2.0,
                    0.0,
                    0.5,
                    ink,
                );
            }
        }

        fn strips(&self, c: &Canvas, l: &Layout, d: &HudData) {
            let (p, u, h) = (&c.pal, l.u, l.strip_h);
            let font = Font::mono(12.0 * u);
            let pad = 6.0 * u;
            let mut y = l.y + l.h;
            c.fill(0.0, y, l.w, h * 2.0 + 2.0, p.panel);
            c.fill(0.0, y, l.w, 1.0, p.line);
            if l.second_strip {
                self.vitals(c, l, d, y);
                y += h;
            }
            let mid = y + h / 2.0;
            let (arm, arm_ink, arm_fill) = match d.armed {
                Some(true) if d.stale.status => ("ARMED?", p.dim, None),
                Some(true) => ("ARMED", p.on_fill, Some(p.danger)),
                Some(false) => ("DISARMED", p.dim, None),
                None => (math::DASH, p.dim, None),
            };
            let aw = c.measure(font, arm).0 + 2.0 * pad;
            if let Some(f) = arm_fill {
                c.fill(l.cx - aw / 2.0, y + 2.0, aw, h - 3.0, f);
            }
            c.text(font, arm, l.cx, mid, 0.5, 0.5, arm_ink);
            let side = l.cx - aw / 2.0 - 2.0 * pad;
            let ink = if d.stale.status { p.dim } else { p.text };
            c.text_fit(
                font,
                d.mode.as_deref().unwrap_or(math::DASH),
                pad,
                mid,
                0.0,
                0.5,
                side,
                ink,
            );
            let thr = match d.throttle {
                Some(t) => format!("THR {t:.0}%"),
                None => format!("THR {}", math::DASH),
            };
            c.text_fit(font, &thr, l.w - pad, mid, 1.0, 0.5, side, ink);
        }

        /// Battery, GPS, EKF and vibration. Drops detail, then healthy items, until the rest fits.
        fn vitals(&self, c: &Canvas, l: &Layout, d: &HudData, y: f32) {
            let (p, u, h) = (&c.pal, l.u, l.strip_h);
            let font = Font::mono(11.0 * u);
            let volts = format!("{}V", math::fmt(d.battery_voltage, 1));
            let percent = format!("{}%", math::fmt(d.battery_remaining, 0));
            let fix = d.gps_fix.map_or(math::DASH, |f| f.label());
            let sats = d
                .gps_satellites
                .map_or(math::DASH.into(), |n| n.to_string());
            let mut items: Vec<([String; 3], Level, bool)> = vec![
                (
                    [
                        format!("{volts} {}A {percent}", math::fmt(d.battery_current, 1)),
                        format!("{volts} {percent}"),
                        if d.battery_remaining.is_some() {
                            percent.clone()
                        } else {
                            volts.clone()
                        },
                    ],
                    battery_level(d),
                    d.stale.battery,
                ),
                (
                    [
                        format!("GPS {fix} {sats} {}", math::fmt(d.gps_hdop, 1)),
                        format!("{fix} {sats}"),
                        fix.to_owned(),
                    ],
                    gps_level(d),
                    d.stale.gps,
                ),
                (
                    ["EKF".into(), "EKF".into(), "EKF".into()],
                    d.ekf,
                    d.stale.status,
                ),
                (
                    ["VIBE".into(), "VIB".into(), "VIB".into()],
                    d.vibration,
                    d.stale.status,
                ),
            ];
            let icon = 10.0 * u;
            let width = |t: &str| c.measure(font, t).0 + icon + 3.0 * u;
            let gap = 8.0 * u;
            let mut detail = 0;
            let widths = loop {
                let widths: Vec<f32> = items.iter().map(|(t, ..)| width(&t[detail])).collect();
                if widths.iter().sum::<f32>() + gap * (items.len() + 1) as f32 <= l.w
                    || items.len() <= 1
                {
                    break widths;
                }
                if detail < 2 {
                    detail += 1;
                } else if let Some(i) = items.iter().rposition(|(_, level, _)| *level < Level::Warn)
                {
                    items.remove(i);
                } else {
                    items.pop();
                }
            };
            let space = (l.w - widths.iter().sum::<f32>()) / (items.len() + 1) as f32;
            let mut x = space;
            for ((text, level, stale), w) in items.iter().zip(widths) {
                let level = if *stale { Level::Unknown } else { *level };
                c.level_icon(
                    x,
                    y + (h - icon) / 2.0,
                    icon,
                    level,
                    p.level(level),
                    p.panel,
                );
                let ink = if *stale { p.dim } else { p.text };
                c.text(
                    font,
                    &text[detail],
                    x + icon + 3.0 * u,
                    y + h / 2.0,
                    0.0,
                    0.5,
                    ink,
                );
                x += w + space;
            }
        }
    }
}

glib::wrapper! {
    /// The primary flight display. Give it a [`HudData`] whenever telemetry arrives; it glides between samples on the
    /// frame clock and does not redraw while nothing changes.
    pub struct Hud(ObjectSubclass<imp::Hud>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl Default for Hud {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl Hud {
    pub fn new() -> Self {
        Self::default()
    }

    /// Shows a new telemetry sample.
    pub fn set_data(&self, data: HudData) {
        let imp = self.imp();
        let data = data.normalised();
        if *imp.data.borrow() == data {
            return;
        }
        let now = glib::monotonic_time();
        let interval = (now - imp.last_sample.replace(now)) as f64 / 1e6;
        imp.tau.set((interval * 0.4).clamp(0.015, 0.08));

        let speed = match data.speed_source {
            SpeedSource::Ground => data.groundspeed,
            SpeedSource::Air => data.airspeed,
        };
        let targets = [
            data.roll,
            data.pitch,
            data.heading,
            speed,
            data.altitude,
            data.climb,
        ];
        let glide = self.is_mapped() && self.settings().is_gtk_enable_animations();
        let mut moving = false;
        for (cell, v) in imp.eased().into_iter().zip(targets) {
            let mut e = cell.get();
            e.set(v);
            if !glide {
                e.snap();
            }
            moving |= e.moving();
            cell.set(e);
        }
        {
            let old = imp.data.borrow();
            if (&old.mode, old.armed, &old.link, &old.messages)
                != (&data.mode, data.armed, &data.link, &data.messages)
            {
                self.update_property(&[gtk4::accessible::Property::Label(&describe(&data))]);
            }
        }
        imp.data.replace(data);
        self.queue_draw();
        if moving {
            self.start_gliding();
        }
    }

    /// The last sample, after rounding.
    pub fn data(&self) -> HudData {
        self.imp().data.borrow().clone()
    }

    pub fn set_units(&self, units: HudUnits) {
        let ok = |f: f64| f.is_finite() && f > 0.0;
        if ok(units.speed_factor)
            && ok(units.altitude_factor)
            && *self.imp().units.borrow() != units
        {
            self.imp().units.replace(units);
            self.queue_draw();
        }
    }

    /// Number of times the widget has drawn itself, for performance checks.
    pub fn draw_count(&self) -> u64 {
        self.imp().draws.get()
    }

    fn start_gliding(&self) {
        let imp = self.imp();
        if imp.ticking.replace(true) {
            return;
        }
        imp.last_frame.set(None);
        self.add_tick_callback(|hud, clock| {
            let imp = hud.imp();
            let now = clock.frame_time();
            let dt = match imp.last_frame.replace(Some(now)) {
                Some(t) => (now - t) as f64 / 1e6,
                None => 1.0 / 60.0,
            };
            let mut moving = false;
            for cell in imp.eased() {
                let mut e = cell.get();
                moving |= e.step(dt, imp.tau.get());
                cell.set(e);
            }
            hud.queue_draw();
            if moving {
                glib::ControlFlow::Continue
            } else {
                imp.ticking.set(false);
                glib::ControlFlow::Break
            }
        });
    }
}

/// One sentence for screen readers, refreshed only when the state (not the numbers) changes.
fn describe(d: &HudData) -> String {
    let link = match d.link {
        LinkState::Disconnected => return "Flight display, not connected".into(),
        LinkState::Lost { .. } => ", link lost",
        LinkState::Connected => "",
    };
    let armed = match d.armed {
        Some(true) => "armed",
        Some(false) => "disarmed",
        None => "arming state unknown",
    };
    let mut s = format!(
        "Flight display{link}, mode {}, {armed}",
        d.mode.as_deref().unwrap_or("unknown")
    );
    for m in &d.messages {
        s.push_str(&format!(", {}: {}", m.level.describe(), m.text));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_fits_from_small_to_large() {
        for (w, h) in [
            (300.0, 190.0),
            (320.0, 240.0),
            (340.0, 216.0),
            (420.0, 280.0),
            (1280.0, 720.0),
            (1920.0, 1080.0),
        ] {
            let l = Layout::new(w, h);
            let strips = l.strip_h * if l.second_strip { 2.0 } else { 1.0 };
            assert!((l.y + l.h + strips - h).abs() < 0.5);
            assert!(l.inner() >= 150.0, "{w}x{h} {l:?}");
            assert!(l.cy - l.radius - 10.0 * l.u >= l.y, "{w}x{h} {l:?}");
            assert!(l.cx - l.radius >= l.speed_w && l.cx + l.radius <= w - l.alt_w);
        }
        let l = Layout::new(420.0, 280.0);
        assert_eq!((l.heading_h, l.speed_w), (28.0, 60.0));
    }

    #[test]
    fn invisible_changes_and_nan_are_ignored() {
        let base = HudData {
            link: LinkState::Connected,
            roll: Some(10.0),
            ..Default::default()
        };
        let near = HudData {
            roll: Some(10.01),
            ..base.clone()
        };
        assert_eq!(base.clone().normalised(), near.normalised());
        let nan = HudData {
            roll: Some(f64::NAN),
            ..base
        };
        assert_eq!(nan.normalised().roll, None);
    }

    #[test]
    fn lost_link_is_stale_and_disconnected_shows_nothing() {
        let d = HudData {
            link: LinkState::Lost { age_s: 4.7 },
            altitude: Some(10.0),
            ..Default::default()
        }
        .normalised();
        assert_eq!(d.stale, HudStale::ALL);
        assert_eq!(d.link, LinkState::Lost { age_s: 4.0 });
        let d = HudData {
            altitude: Some(10.0),
            armed: Some(true),
            ..Default::default()
        }
        .normalised();
        assert_eq!((d.altitude, d.armed), (None, None));
    }

    #[test]
    fn levels() {
        let mut d = HudData {
            battery_remaining: Some(25.0),
            ..Default::default()
        };
        assert_eq!(battery_level(&d), Level::Warn);
        d.battery_remaining = Some(15.0);
        assert_eq!(battery_level(&d), Level::Danger);
        d.battery_level = Some(Level::Ok);
        assert_eq!(battery_level(&d), Level::Ok);
        assert_eq!(gps_level(&d), Level::Unknown);
        d.gps_fix = Some(GpsFix::Fix3D);
        d.gps_satellites = Some(12);
        assert_eq!(gps_level(&d), Level::Ok);
        d.gps_hdop = Some(2.0);
        assert_eq!(gps_level(&d), Level::Warn);
        d.gps_fix = Some(GpsFix::Fix2D);
        assert_eq!(gps_level(&d), Level::Danger);
    }

    #[test]
    fn worst_message_first() {
        let m = |level, t: &str| HudMessage {
            level,
            text: t.into(),
        };
        let d = HudData {
            link: LinkState::Connected,
            messages: vec![
                m(Level::Warn, "a"),
                m(Level::Danger, "b"),
                m(Level::Warn, "c"),
            ],
            ..Default::default()
        }
        .normalised();
        let order: Vec<_> = d.messages.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(order, ["b", "a", "c"]);
    }
}
