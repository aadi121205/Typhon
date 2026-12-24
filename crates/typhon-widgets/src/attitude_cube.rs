//! Simple 3D view of the vehicle for the accelerometer calibration steps.

use crate::draw::{Canvas, Font, TextCache};
use crate::palette::alpha;
use crate::{Level, Palette};
use gtk4::{gdk::RGBA, glib, prelude::*, subclass::prelude::*};
use std::cell::Cell;

/// The six positions of the ArduPilot accelerometer calibration, in the order it asks for them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CalPose {
    Level,
    LeftSide,
    RightSide,
    NoseDown,
    NoseUp,
    Back,
}

impl CalPose {
    pub const ALL: [CalPose; 6] = [
        CalPose::Level,
        CalPose::LeftSide,
        CalPose::RightSide,
        CalPose::NoseDown,
        CalPose::NoseUp,
        CalPose::Back,
    ];

    pub fn label(self) -> &'static str {
        match self {
            CalPose::Level => "Level",
            CalPose::LeftSide => "On its left side",
            CalPose::RightSide => "On its right side",
            CalPose::NoseDown => "Nose down",
            CalPose::NoseUp => "Nose up",
            CalPose::Back => "On its back",
        }
    }

    /// Roll and pitch in degrees.
    pub fn attitude(self) -> (f64, f64) {
        match self {
            CalPose::Level => (0.0, 0.0),
            CalPose::LeftSide => (-90.0, 0.0),
            CalPose::RightSide => (90.0, 0.0),
            CalPose::NoseDown => (0.0, -90.0),
            CalPose::NoseUp => (0.0, 90.0),
            CalPose::Back => (180.0, 0.0),
        }
    }

    /// Angle in degrees between this pose and an attitude. Yaw does not matter to an accelerometer.
    pub fn error_deg(self, roll: f64, pitch: f64) -> f64 {
        let (r, p) = self.attitude();
        let (a, b) = (gravity(r, p), gravity(roll, pitch));
        (a[0] * b[0] + a[1] * b[1] + a[2] * b[2])
            .clamp(-1.0, 1.0)
            .acos()
            .to_degrees()
    }
}

/// Direction of down in the body frame.
fn gravity(roll: f64, pitch: f64) -> V3 {
    let (sr, cr) = roll.to_radians().sin_cos();
    let (sp, cp) = pitch.to_radians().sin_cos();
    [-sp, sr * cp, cr * cp]
}

type V3 = [f64; 3];

/// Body (forward, right, down) to world (north, east, down).
fn rotate(v: V3, roll: f64, pitch: f64, yaw: f64) -> V3 {
    let (sr, cr) = roll.to_radians().sin_cos();
    let (sp, cp) = pitch.to_radians().sin_cos();
    let (sy, cy) = yaw.to_radians().sin_cos();
    let [x, y, z] = v;
    let (y, z) = (y * cr - z * sr, y * sr + z * cr);
    let (x, z) = (x * cp + z * sp, -x * sp + z * cp);
    [x * cy - y * sy, x * sy + y * cy, z]
}

/// World to screen right, screen up and depth, looking down from behind and to the right of a vehicle facing north.
fn view(v: V3) -> V3 {
    let (sa, ca) = (-38f64).to_radians().sin_cos();
    let (se, ce) = 24f64.to_radians().sin_cos();
    let [n, e, d] = v;
    [
        -sa * n + ca * e,
        ca * se * n + sa * se * e - ce * d,
        ca * ce * n + sa * ce * e + se * d,
    ]
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Skin {
    Top,
    Bottom,
    Side,
    Nose,
    Arm,
    Rotor,
}

struct Face {
    corners: Vec<V3>,
    skin: Skin,
    /// Boxes are closed, so faces turned away are skipped; discs are seen from both sides.
    solid: bool,
}

fn cuboid(out: &mut Vec<Face>, c: V3, half: V3, yaw: f64, skins: [Skin; 6]) {
    let p = |x: f64, y: f64, z: f64| {
        let v = rotate([x * half[0], y * half[1], z * half[2]], 0.0, 0.0, yaw);
        [v[0] + c[0], v[1] + c[1], v[2] + c[2]]
    };
    // Front, back, right, left, bottom, top; wound so that the normal points out.
    let faces = [
        [
            p(1., -1., -1.),
            p(1., 1., -1.),
            p(1., 1., 1.),
            p(1., -1., 1.),
        ],
        [
            p(-1., 1., -1.),
            p(-1., -1., -1.),
            p(-1., -1., 1.),
            p(-1., 1., 1.),
        ],
        [
            p(1., 1., -1.),
            p(-1., 1., -1.),
            p(-1., 1., 1.),
            p(1., 1., 1.),
        ],
        [
            p(-1., -1., -1.),
            p(1., -1., -1.),
            p(1., -1., 1.),
            p(-1., -1., 1.),
        ],
        [
            p(1., -1., 1.),
            p(1., 1., 1.),
            p(-1., 1., 1.),
            p(-1., -1., 1.),
        ],
        [
            p(-1., -1., -1.),
            p(-1., 1., -1.),
            p(1., 1., -1.),
            p(1., -1., -1.),
        ],
    ];
    out.extend(faces.into_iter().zip(skins).map(|(f, skin)| Face {
        corners: f.to_vec(),
        skin,
        solid: true,
    }));
}

fn model() -> Vec<Face> {
    use Skin::*;
    let mut m = Vec::new();
    for (sx, sy) in [(1.0, 1.0), (1.0, -1.0), (-1.0, 1.0), (-1.0, -1.0)] {
        let (x, y) = (0.62 * sx, 0.62 * sy);
        cuboid(
            &mut m,
            [x * 0.62, y * 0.62, 0.0],
            [0.42, 0.05, 0.04],
            if sx == sy { 45.0 } else { -45.0 },
            [Arm; 6],
        );
        let disc = (0..20).map(|i| {
            let a = i as f64 / 20.0 * std::f64::consts::TAU;
            [x + 0.36 * a.cos(), y + 0.36 * a.sin(), -0.12]
        });
        m.push(Face {
            corners: disc.collect(),
            skin: Rotor,
            solid: false,
        });
    }
    cuboid(
        &mut m,
        [0.0, 0.0, 0.0],
        [0.46, 0.24, 0.13],
        0.0,
        [Nose, Side, Side, Side, Bottom, Top],
    );
    // A mast on top tells the right way up.
    cuboid(
        &mut m,
        [-0.2, 0.0, -0.24],
        [0.1, 0.1, 0.11],
        0.0,
        [Side, Side, Side, Side, Bottom, Top],
    );
    m
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct AttitudeCube {
        pub pose: Cell<Option<CalPose>>,
        pub attitude: Cell<Option<(f64, f64, f64)>>,
        pub done: Cell<bool>,
        pub cache: TextCache,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for AttitudeCube {
        const NAME: &'static str = "TyphonAttitudeCube";
        type Type = super::AttitudeCube;
        type ParentType = gtk4::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("attitudecube");
            klass.set_accessible_role(gtk4::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for AttitudeCube {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().set_overflow(gtk4::Overflow::Hidden);
            self.describe();
        }
    }

    impl WidgetImpl for AttitudeCube {
        fn measure(&self, orientation: gtk4::Orientation, _: i32) -> (i32, i32, i32, i32) {
            if orientation == gtk4::Orientation::Horizontal {
                (110, 280, -1, -1)
            } else {
                (100, 240, -1, -1)
            }
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let obj = self.obj();
            let (w, h) = (obj.width() as f32, obj.height() as f32);
            let c = Canvas {
                s: snapshot,
                cache: &self.cache,
                widget: obj.upcast_ref(),
                pal: Palette::current(),
            };
            self.draw(&c, w, h);
        }

        fn system_setting_changed(&self, setting: &gtk4::SystemSetting) {
            self.parent_system_setting_changed(setting);
            self.cache.clear();
            self.obj().queue_draw();
        }
    }

    fn shade(c: RGBA, k: f32) -> RGBA {
        RGBA::new(c.red() * k, c.green() * k, c.blue() * k, c.alpha())
    }

    impl AttitudeCube {
        pub fn describe(&self) {
            let mut text = match self.pose.get() {
                Some(p) => format!("Place the vehicle: {}", p.label()),
                None => "Vehicle attitude".into(),
            };
            if self.done.get() {
                text.push_str(", done");
            }
            self.obj()
                .update_property(&[gtk4::accessible::Property::Label(&text)]);
        }

        fn draw(&self, c: &Canvas, w: f32, h: f32) {
            let p = &c.pal;
            let live = self.attitude.get();
            let error = self
                .pose
                .get()
                .zip(live)
                .map(|(p, a)| p.error_deg(a.0, a.1));
            let two = error.is_some() || self.done.get();
            let caption = if two { 40.0 } else { 22.0 };
            let (cx, cy) = (w / 2.0, (h - caption) * 0.46);
            let scale = (w / 3.4).min((h - caption) / 2.6);
            let project = |v: V3| {
                let s = view(v);
                (cx + s[0] as f32 * scale, cy - s[1] as f32 * scale)
            };

            // Ground, so that down is plain.
            let g = 1.12;
            let ground = [[-g, -g], [-g, g], [g, g], [g, -g]].map(|[n, e]| project([n, e, 0.95]));
            c.polygon(&ground, p.raised);
            for i in -2..=2 {
                let k = i as f64 * g / 2.0;
                c.stroke(
                    &[project([k, -g, 0.95]), project([k, g, 0.95])],
                    false,
                    1.0,
                    p.line,
                );
                c.stroke(
                    &[project([-g, k, 0.95]), project([g, k, 0.95])],
                    false,
                    1.0,
                    p.line,
                );
            }

            let target = self.pose.get().map(|p| p.attitude());
            let solid = live.or(target.map(|(r, p)| (r, p, 0.0)));
            if let Some(at) = solid {
                self.vehicle(c, &project, at);
            }
            if let (Some((r, pt)), Some(live)) = (target, live) {
                // Outline of the pose asked for, turned to the same heading.
                for f in model()
                    .iter()
                    .filter(|f| f.skin == Skin::Rotor || f.skin == Skin::Nose)
                {
                    let pts: Vec<_> = f
                        .corners
                        .iter()
                        .map(|v| project(rotate(*v, r, pt, live.2)))
                        .collect();
                    c.stroke(&pts, true, 2.0, p.accent);
                }
            }

            let font = Font::sans(14.0).bold();
            let y = h - caption;
            let text = match (self.pose.get(), solid) {
                (Some(pose), _) => pose.label(),
                (None, Some(_)) => "Vehicle attitude",
                (None, None) => "No attitude",
            };
            c.text_fit(font, text, cx, y + 10.0, 0.5, 0.5, w - 4.0, p.text);
            if two {
                let (level, note) = match error {
                    _ if self.done.get() => (Level::Ok, "Done".to_owned()),
                    Some(e) if e <= 15.0 => (Level::Ok, "In position, hold still".to_owned()),
                    Some(e) => (Level::Unknown, format!("Turn {e:.0}\u{b0} further")),
                    None => return,
                };
                let font = Font::sans(12.0);
                let note = c.fit(font, &note, w - 22.0);
                let tw = c.measure(font, &note).0 + 16.0;
                c.level_icon(
                    cx - tw / 2.0,
                    y + 23.0,
                    12.0,
                    level,
                    p.level(level),
                    p.panel,
                );
                c.text(
                    font,
                    &note,
                    cx - tw / 2.0 + 16.0,
                    y + 29.0,
                    0.0,
                    0.5,
                    p.text,
                );
            }
        }

        fn vehicle(
            &self,
            c: &Canvas,
            project: &impl Fn(V3) -> (f32, f32),
            (r, pt, yaw): (f64, f64, f64),
        ) {
            let p = &c.pal;
            let mut faces: Vec<_> = model()
                .into_iter()
                .filter_map(|f| {
                    let world: Vec<V3> = f.corners.iter().map(|v| rotate(*v, r, pt, yaw)).collect();
                    let eye: Vec<V3> = world.iter().map(|v| view(*v)).collect();
                    let area: f64 = (0..eye.len())
                        .map(|i| {
                            let (a, b) = (eye[i], eye[(i + 1) % eye.len()]);
                            a[0] * b[1] - b[0] * a[1]
                        })
                        .sum();
                    if f.solid && area <= 0.0 {
                        return None;
                    }
                    let depth = eye.iter().map(|v| v[2]).sum::<f64>() / eye.len() as f64;
                    Some((
                        depth,
                        world.into_iter().map(project).collect::<Vec<_>>(),
                        f.skin,
                    ))
                })
                .collect();
            faces.sort_by(|a, b| b.0.total_cmp(&a.0));
            let edge = if p.dark { p.bg } else { p.text };
            for (_, pts, skin) in faces {
                let fill = match skin {
                    Skin::Top => Palette::DARK.text,
                    Skin::Side => shade(Palette::DARK.dim, 0.85),
                    Skin::Bottom => shade(Palette::DARK.dim, 0.42),
                    Skin::Nose => p.path,
                    Skin::Arm => shade(Palette::DARK.dim, 0.7),
                    Skin::Rotor => alpha(p.accent, 0.30),
                };
                c.polygon(&pts, fill);
                c.stroke(&pts, true, 1.0, edge);
            }
            // Name the front rather than rely on its colour.
            let (nx, ny) = project(rotate([0.95, 0.0, 0.0], r, pt, yaw));
            let font = Font::mono(11.0);
            let (tw, th) = c.measure(font, "NOSE");
            c.fill(
                nx - tw / 2.0 - 3.0,
                ny - th / 2.0,
                tw + 6.0,
                th,
                Palette::LIGHT.path,
            );
            c.text(font, "NOSE", nx, ny, 0.5, 0.5, Palette::LIGHT.text);
        }
    }
}

glib::wrapper! {
    /// Shows which way to place the vehicle and, when the attitude is known, how it lies now: the solid model is the
    /// vehicle, the outline is the pose asked for.
    pub struct AttitudeCube(ObjectSubclass<imp::AttitudeCube>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl Default for AttitudeCube {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl AttitudeCube {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_pose(&self, pose: Option<CalPose>) {
        if self.imp().pose.replace(pose) != pose {
            self.imp().describe();
            self.queue_draw();
        }
    }

    /// Roll, pitch and yaw in degrees. A NaN counts as unknown.
    pub fn set_attitude(&self, rpy: Option<(f64, f64, f64)>) {
        let rpy = rpy.filter(|a| a.0.is_finite() && a.1.is_finite() && a.2.is_finite());
        // Half a degree is about one pixel here.
        let rpy = rpy.map(|(r, p, y)| {
            (
                (r * 2.0).round() / 2.0,
                (p * 2.0).round() / 2.0,
                (y * 2.0).round() / 2.0,
            )
        });
        if self.imp().attitude.replace(rpy) != rpy {
            self.queue_draw();
        }
    }

    pub fn set_done(&self, done: bool) {
        if self.imp().done.replace(done) != done {
            self.imp().describe();
            self.queue_draw();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: V3, b: V3) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-9)
    }

    #[test]
    fn rotations() {
        // Nose up: forward points up.
        assert!(close(
            rotate([1.0, 0.0, 0.0], 0.0, 90.0, 0.0),
            [0.0, 0.0, -1.0]
        ));
        // Roll right: the right side points down.
        assert!(close(
            rotate([0.0, 1.0, 0.0], 90.0, 0.0, 0.0),
            [0.0, 0.0, 1.0]
        ));
        assert!(close(
            rotate([1.0, 0.0, 0.0], 0.0, 0.0, 90.0),
            [0.0, 1.0, 0.0]
        ));
    }

    #[test]
    fn pose_error_ignores_yaw_and_finds_each_pose() {
        for p in CalPose::ALL {
            let (r, t) = p.attitude();
            assert!(p.error_deg(r, t) < 1e-6);
            for q in CalPose::ALL {
                if p != q {
                    assert!(q.error_deg(r, t) > 89.0);
                }
            }
        }
        assert!((CalPose::Level.error_deg(10.0, 0.0) - 10.0).abs() < 1e-9);
        // Inverted by pitching over is still inverted.
        assert!(CalPose::Back.error_deg(0.0, 180.0) < 1e-6);
    }

    #[test]
    fn view_keeps_up_up() {
        assert!(view([0.0, 0.0, -1.0])[1] > 0.0);
        // North points away from the viewer and to the right.
        let n = view([1.0, 0.0, 0.0]);
        assert!(n[0] > 0.0 && n[2] > 0.0);
    }
}
