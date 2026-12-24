//! Button that acts only after being held down.

use crate::draw::{rect, Canvas, Font, TextCache};
use crate::Palette;
use gtk4::{gdk, glib, prelude::*, subclass::prelude::*};
use std::cell::{Cell, RefCell};
use std::sync::OnceLock;

/// Time that may be credited for one frame. If the program stalls while the button is down, a release may be waiting
/// unseen in the queue, so a long gap must not complete the hold.
const MAX_STEP: f64 = 0.1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HoldState {
    Idle,
    Holding,
    /// Confirmed and still held down.
    Confirmed,
}

/// The timing rules, without any GTK.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HoldTimer {
    need: f64,
    held: f64,
    state: HoldState,
}

impl HoldTimer {
    pub fn new(need: f64) -> Self {
        Self {
            need,
            held: 0.0,
            state: HoldState::Idle,
        }
    }

    /// Starts a hold. False if one is already under way or has not been released yet.
    pub fn press(&mut self) -> bool {
        if self.state != HoldState::Idle {
            return false;
        }
        self.held = 0.0;
        self.state = HoldState::Holding;
        true
    }

    /// Ends the hold and returns the state it was in.
    pub fn release(&mut self) -> HoldState {
        self.held = 0.0;
        std::mem::replace(&mut self.state, HoldState::Idle)
    }

    /// Credits `dt` seconds; true exactly once, when the hold completes.
    pub fn step(&mut self, dt: f64) -> bool {
        if self.state != HoldState::Holding {
            return false;
        }
        self.held += if dt.is_finite() {
            dt.clamp(0.0, MAX_STEP)
        } else {
            0.0
        };
        if self.held + 1e-9 >= self.need {
            self.state = HoldState::Confirmed;
            return true;
        }
        false
    }

    pub fn progress(&self) -> f64 {
        match self.state {
            HoldState::Idle => 0.0,
            HoldState::Holding => (self.held / self.need).clamp(0.0, 1.0),
            HoldState::Confirmed => 1.0,
        }
    }
}

mod imp {
    use super::*;

    pub struct HoldButton {
        pub label: RefCell<String>,
        pub sublabel: RefCell<Option<String>>,
        pub(crate) timer: Cell<HoldTimer>,
        pub last_frame: Cell<Option<i64>>,
        pub by_key: Cell<bool>,
        pub cache: TextCache,
    }

    impl Default for HoldButton {
        fn default() -> Self {
            Self {
                label: RefCell::default(),
                sublabel: RefCell::default(),
                timer: Cell::new(HoldTimer::new(1.0)),
                last_frame: Cell::new(None),
                by_key: Cell::new(false),
                cache: TextCache::default(),
            }
        }
    }

    pub const LABEL_PX: f32 = 13.0;
    pub const SUB_PX: f32 = 11.0;

    #[glib::object_subclass]
    impl ObjectSubclass for HoldButton {
        const NAME: &'static str = "TyphonHoldButton";
        type Type = super::HoldButton;
        type ParentType = gtk4::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("holdbutton");
            klass.set_accessible_role(gtk4::AccessibleRole::Button);
        }
    }

    impl ObjectImpl for HoldButton {
        fn signals() -> &'static [glib::subclass::Signal] {
            static SIGNALS: OnceLock<Vec<glib::subclass::Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| {
                ["confirmed", "cancelled", "released"]
                    .map(|n| glib::subclass::Signal::builder(n).build())
                    .into()
            })
        }

        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.add_css_class("hold-button");
            obj.set_focusable(true);
            obj.set_overflow(gtk4::Overflow::Hidden);
            obj.set_cursor_from_name(Some("pointer"));

            let click = gtk4::GestureClick::builder()
                .button(gdk::BUTTON_PRIMARY)
                .build();
            let weak = obj.downgrade();
            click.connect_pressed(move |g, _, _, _| {
                if let Some(o) = weak.upgrade() {
                    g.set_state(gtk4::EventSequenceState::Claimed);
                    o.grab_focus();
                    o.imp().begin(false);
                }
            });
            let weak = obj.downgrade();
            click.connect_released(move |_, _, _, _| {
                if let Some(o) = weak.upgrade() {
                    o.imp().end();
                }
            });
            let weak = obj.downgrade();
            click.connect_cancel(move |_, _| {
                if let Some(o) = weak.upgrade() {
                    o.imp().end();
                }
            });
            let weak = obj.downgrade();
            click.connect_update(move |g, seq| {
                // Sliding off the button is a way out, as with ordinary buttons.
                if let (Some(o), Some((x, y))) = (weak.upgrade(), g.point(seq)) {
                    if !o.contains(x, y) {
                        o.imp().end();
                    }
                }
            });
            obj.add_controller(click);

            let keys = gtk4::EventControllerKey::new();
            let weak = obj.downgrade();
            keys.connect_key_pressed(move |_, key, _, mods| {
                let Some(o) = weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                let other = gdk::ModifierType::CONTROL_MASK
                    | gdk::ModifierType::ALT_MASK
                    | gdk::ModifierType::SUPER_MASK;
                if is_activate(key) && !mods.intersects(other) {
                    // Auto-repeat lands here too and is ignored by the timer.
                    o.imp().begin(true);
                    return glib::Propagation::Stop;
                }
                if key == gdk::Key::Escape && o.is_holding() {
                    o.imp().end();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            let weak = obj.downgrade();
            keys.connect_key_released(move |_, key, _, _| {
                if let Some(o) = weak.upgrade().filter(|_| is_activate(key)) {
                    o.imp().end();
                }
            });
            obj.add_controller(keys);

            let focus = gtk4::EventControllerFocus::new();
            let weak = obj.downgrade();
            focus.connect_leave(move |_| {
                if let Some(o) = weak.upgrade() {
                    o.imp().end();
                }
            });
            obj.add_controller(focus);
            self.describe();
        }
    }

    fn is_activate(key: gdk::Key) -> bool {
        matches!(
            key,
            gdk::Key::space
                | gdk::Key::KP_Space
                | gdk::Key::Return
                | gdk::Key::KP_Enter
                | gdk::Key::ISO_Enter
        )
    }

    impl WidgetImpl for HoldButton {
        fn measure(&self, orientation: gtk4::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let obj = self.obj();
            let size = |font: Font, t: &str| {
                let t = self.cache.get(obj.upcast_ref(), font, t);
                (t.w, t.h)
            };
            let a = size(Font::sans(LABEL_PX).bold(), &self.label.borrow());
            // The widest text the second line can show, so that the button keeps its size during a hold.
            let b = size(Font::sans(SUB_PX), &self.hint());
            let r = size(Font::sans(SUB_PX), RELEASE_HINT);
            if orientation == gtk4::Orientation::Horizontal {
                let n = (a.0.max(b.0).max(r.0) + 24.0).ceil() as i32;
                (n.min(96), n, -1, -1)
            } else {
                let n = (a.1 + b.1 + 6.0).ceil() as i32;
                (n, n, -1, -1)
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
            let ink = obj.color();
            let timer = self.timer.get();
            let sub = if timer.state == HoldState::Holding {
                RELEASE_HINT.to_owned()
            } else {
                self.hint()
            };
            let face = |ink| {
                let label = self.label.borrow();
                let mid = h / 2.0;
                c.text_fit(
                    Font::sans(LABEL_PX).bold(),
                    &label,
                    w / 2.0,
                    mid + 1.0,
                    0.5,
                    1.0,
                    w - 8.0,
                    ink,
                );
                c.text_fit(
                    Font::sans(SUB_PX),
                    &sub,
                    w / 2.0,
                    mid + 1.0,
                    0.5,
                    0.0,
                    w - 8.0,
                    ink,
                );
            };
            face(ink);
            let filled = w * timer.progress() as f32;
            if filled > 0.0 {
                // The same text again in the opposite ink, so that it stays readable at every stage.
                snapshot.push_clip(&rect(0.0, 0.0, filled, h));
                c.fill(0.0, 0.0, filled, h, ink);
                face(c.pal.on_fill);
                snapshot.pop();
            }
        }

        fn system_setting_changed(&self, setting: &gtk4::SystemSetting) {
            self.parent_system_setting_changed(setting);
            self.cache.clear();
            self.obj().queue_resize();
        }

        fn state_flags_changed(&self, old: &gtk4::StateFlags) {
            self.parent_state_flags_changed(old);
            if !self.obj().is_sensitive() {
                self.end();
            }
        }

        fn unmap(&self) {
            self.end();
            self.parent_unmap();
        }
    }

    const RELEASE_HINT: &str = "Release to cancel";

    impl HoldButton {
        fn hint(&self) -> String {
            let need = self.timer.get().need;
            let hold = if need.fract() == 0.0 {
                format!("Hold {need:.0} s")
            } else {
                format!("Hold {need:.1} s")
            };
            match &*self.sublabel.borrow() {
                Some(s) => format!("{s} \u{b7} {hold}"),
                None => hold,
            }
        }

        pub fn describe(&self) {
            let (need, label) = (self.timer.get().need, self.label.borrow());
            let mut text =
                format!("Press and hold for {need} seconds to confirm. Release early to cancel.");
            if let Some(s) = &*self.sublabel.borrow() {
                text = format!("{s}. {text}");
            }
            self.obj().update_property(&[
                gtk4::accessible::Property::Label(&label),
                gtk4::accessible::Property::Description(&text),
            ]);
        }

        pub fn begin(&self, by_key: bool) {
            let obj = self.obj();
            let mut timer = self.timer.get();
            if !obj.is_sensitive() || !timer.press() {
                return;
            }
            self.timer.set(timer);
            self.by_key.set(by_key);
            self.last_frame.set(None);
            obj.update_state(&[gtk4::accessible::State::Busy(true)]);
            obj.queue_draw();
            obj.add_tick_callback(|o, clock| {
                let imp = o.imp();
                let mut timer = imp.timer.get();
                if timer.state != HoldState::Holding {
                    return glib::ControlFlow::Break;
                }
                // The key release would go to another window.
                let active = o
                    .root()
                    .and_downcast::<gtk4::Window>()
                    .is_none_or(|w| w.is_active());
                if imp.by_key.get() && !active {
                    imp.end();
                    return glib::ControlFlow::Break;
                }
                let now = clock.frame_time();
                let dt = imp
                    .last_frame
                    .replace(Some(now))
                    .map_or(0.0, |t| (now - t) as f64 / 1e6);
                let confirmed = timer.step(dt);
                imp.timer.set(timer);
                o.queue_draw();
                if !confirmed {
                    return glib::ControlFlow::Continue;
                }
                o.update_state(&[gtk4::accessible::State::Busy(false)]);
                o.announce(
                    &format!("{} confirmed", o.label()),
                    gtk4::AccessibleAnnouncementPriority::High,
                );
                o.emit_by_name::<()>("confirmed", &[]);
                glib::ControlFlow::Break
            });
        }

        pub fn end(&self) {
            let obj = self.obj();
            let mut timer = self.timer.get();
            let was = timer.release();
            self.timer.set(timer);
            match was {
                HoldState::Idle => {}
                HoldState::Holding => {
                    obj.update_state(&[gtk4::accessible::State::Busy(false)]);
                    obj.announce("Cancelled", gtk4::AccessibleAnnouncementPriority::Medium);
                    obj.queue_draw();
                    obj.emit_by_name::<()>("cancelled", &[]);
                }
                HoldState::Confirmed => {
                    obj.queue_draw();
                    obj.emit_by_name::<()>("released", &[]);
                }
            }
        }
    }
}

glib::wrapper! {
    /// A button for dangerous actions: it must be held for a time (1 s by default) by pointer, touch, Space or Enter.
    ///
    /// Releasing early, sliding off, Escape, losing focus, becoming insensitive or being hidden cancels the hold.
    /// Add the `danger-action` or `ok` class to change its colour.
    pub struct HoldButton(ObjectSubclass<imp::HoldButton>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl HoldButton {
    pub fn new(label: &str) -> Self {
        let b: Self = glib::Object::new();
        b.set_label(label);
        b
    }

    pub fn label(&self) -> String {
        self.imp().label.borrow().clone()
    }

    pub fn set_label(&self, label: &str) {
        self.imp().label.replace(label.to_owned());
        self.imp().describe();
        self.queue_resize();
    }

    /// A short fact shown beside the hold time, such as the return altitude.
    pub fn set_sublabel(&self, text: Option<&str>) {
        self.imp().sublabel.replace(text.map(str::to_owned));
        self.imp().describe();
        self.queue_resize();
    }

    /// Hold time in seconds, 0.2 to 10. Cancels a hold in progress.
    pub fn set_hold_time(&self, seconds: f64) {
        if seconds.is_finite() {
            self.imp().end();
            self.imp()
                .timer
                .set(HoldTimer::new(seconds.clamp(0.2, 10.0)));
            self.imp().describe();
            self.queue_resize();
        }
    }

    pub fn is_holding(&self) -> bool {
        self.imp().timer.get().state == HoldState::Holding
    }

    /// Fraction of the hold completed, 0 to 1.
    pub fn progress(&self) -> f64 {
        self.imp().timer.get().progress()
    }

    /// The hold was completed: do the action.
    pub fn connect_confirmed(&self, f: impl Fn(&Self) + 'static) -> glib::SignalHandlerId {
        self.connect_closure(
            "confirmed",
            false,
            glib::closure_local!(move |b: &Self| f(b)),
        )
    }

    /// The hold ended early.
    pub fn connect_cancelled(&self, f: impl Fn(&Self) + 'static) -> glib::SignalHandlerId {
        self.connect_closure(
            "cancelled",
            false,
            glib::closure_local!(move |b: &Self| f(b)),
        )
    }

    /// The button was let go (or lost focus, or was hidden) after confirming. Use it to stop something that should
    /// run only while held, such as a motor test.
    pub fn connect_released(&self, f: impl Fn(&Self) + 'static) -> glib::SignalHandlerId {
        self.connect_closure(
            "released",
            false,
            glib::closure_local!(move |b: &Self| f(b)),
        )
    }

    /// Starts a hold as if pressed. For demos, screenshots and tests.
    #[doc(hidden)]
    pub fn simulate_press(&self) {
        self.imp().begin(false);
    }

    #[doc(hidden)]
    pub fn simulate_release(&self) {
        self.imp().end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(t: &mut HoldTimer, seconds: f64) -> usize {
        let frames = (seconds * 60.0).round() as usize;
        (0..frames).filter(|_| t.step(1.0 / 60.0)).count()
    }

    #[test]
    fn confirms_once_after_the_full_time() {
        let mut t = HoldTimer::new(1.0);
        assert!(t.press());
        assert_eq!(run(&mut t, 0.95), 0);
        assert!(t.progress() > 0.94 && t.progress() < 0.96);
        assert_eq!(run(&mut t, 2.0), 1);
        // Still held: key repeat must not start another.
        assert!(!t.press());
        assert_eq!(run(&mut t, 2.0), 0);
        assert_eq!(t.release(), HoldState::Confirmed);
        assert!(t.press());
    }

    #[test]
    fn early_release_cancels_and_forgets() {
        let mut t = HoldTimer::new(1.0);
        t.press();
        run(&mut t, 0.9);
        assert_eq!(t.release(), HoldState::Holding);
        assert_eq!(t.progress(), 0.0);
        t.press();
        assert_eq!(run(&mut t, 0.5), 0);
    }

    #[test]
    fn a_stall_does_not_confirm() {
        let mut t = HoldTimer::new(1.0);
        t.press();
        assert!(!t.step(30.0));
        assert!(!t.step(f64::NAN));
        assert!(!t.step(-5.0));
        assert!(t.progress() <= 0.1 + 1e-9);
    }
}
