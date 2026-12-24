//! What the buttons do, as blocking calls on one vehicle. No GTK here, so tests can fly them directly.
use typhon_core::{Error, Result, Vehicle, VehicleClass, VehicleState};

const LAND_START: u16 = 189;

fn invalid<T>(t: &str) -> Result<T> { Err(Error::Invalid(t.into())) }

/// Shown when the vehicle armed or disarmed between the start and the end of a hold.
pub const CHANGED: &str = "The vehicle armed or disarmed while you held the button. Nothing was sent.";
/// The arm button does only what its label says: `Some(true)` arms, `Some(false)` disarms, `None` sends nothing.
pub fn arm_action(label: &str, armed: bool) -> Option<bool> {
    match (label, armed) {
        ("Arm", false) => Some(true),
        ("Disarm", true) => Some(false),
        _ => None,
    }
}
/// A button whose label does not say "Arm" must never arm, so it refuses a disarmed vehicle.
fn check_arming(armed: bool, allow_arm: bool) -> Result<()> { if armed || allow_arm { Ok(()) } else { invalid(CHANGED) } }
/// In one of a quadplane's hovering modes.
fn hovering(s: &VehicleState) -> bool { s.class == VehicleClass::Plane && s.mode.starts_with('Q') }
fn quadplane(s: &VehicleState) -> bool { (19..=25).contains(&s.mav_type) }

/// The mode that stops the vehicle where it is.
///
/// A copter in LOITER obeys the throttle stick. Without a transmitter, or with its stick down, it would sink to the
/// ground, so BRAKE is used unless the stick is centred.
pub fn hold_mode(s: &VehicleState) -> &'static str {
    match s.class {
        VehicleClass::Copter => if s.rc.get(2).is_some_and(|t| (1350..=1650).contains(t)) { "LOITER" } else { "BRAKE" },
        VehicleClass::Plane => if hovering(s) { "QLOITER" } else { "LOITER" },
        VehicleClass::Sub => "ALT_HOLD",
        VehicleClass::Tracker => "STOP",
        VehicleClass::Rover | VehicleClass::Unknown => "HOLD",
    }
}
pub fn hold(v: &Vehicle) -> Result<()> { v.set_mode(hold_mode(&v.state()?)) }
pub fn rtl(v: &Vehicle) -> Result<()> { v.set_mode("RTL") }

pub fn can_land(c: VehicleClass) -> bool { matches!(c, VehicleClass::Copter | VehicleClass::Plane | VehicleClass::Sub) }
/// `landing_in_mission`: the mission contains a landing sequence (DO_LAND_START).
pub fn land(v: &Vehicle, landing_in_mission: bool) -> Result<()> {
    let s = v.state()?;
    match s.class {
        VehicleClass::Copter => v.set_mode("LAND"),
        VehicleClass::Sub => v.set_mode("SURFACE"),
        VehicleClass::Plane if quadplane(&s) => v.set_mode("QLAND"),
        VehicleClass::Plane if landing_in_mission => v.command("start the landing sequence", LAND_START, [0.0; 7]),
        VehicleClass::Plane => v.set_mode("AUTOLAND"),
        _ => invalid("this vehicle cannot land"),
    }
}

pub fn can_take_off(c: VehicleClass) -> bool { matches!(c, VehicleClass::Copter | VehicleClass::Plane) }
/// Arms when needed, if `allow_arm`. A copter arms in GUIDED and is then told to climb; a plane arms in TAKEOFF and goes by itself.
pub fn takeoff(v: &Vehicle, alt: f32, allow_arm: bool) -> Result<()> {
    let s = v.state()?;
    check_arming(s.armed, allow_arm)?;
    if !can_take_off(s.class) { return invalid("this vehicle cannot take off"); }
    if s.airborne() { return invalid("already flying; use Altitude instead"); }
    if s.class == VehicleClass::Copter {
        if s.mode != "GUIDED" { v.set_mode("GUIDED")?; }
        if !s.armed { v.arm(false)?; }
        v.takeoff(alt)
    } else {
        v.takeoff(alt)?;
        if s.armed { Ok(()) } else { v.arm(false) }
    }
}

/// AUTO, from waypoint `from` or wherever the vehicle left off. Arms a vehicle that is not armed, if `allow_arm`.
pub fn mission(v: &Vehicle, from: Option<u16>, allow_arm: bool) -> Result<()> {
    let s = v.state()?;
    check_arming(s.armed, allow_arm)?;
    if s.class == VehicleClass::Copter && !s.airborne() {
        // A copter refuses to arm in AUTO, and waits there for the start command.
        if !s.armed { if s.mode != "GUIDED" { v.set_mode("GUIDED")?; } v.arm(false)?; }
        if let Some(n) = from { v.set_current(n)?; }
        v.set_mode("AUTO")?;
        return v.mission_start();
    }
    if let Some(n) = from { v.set_current(n)?; }
    if s.mode != "AUTO" { v.set_mode("AUTO")?; }
    if s.armed { Ok(()) } else { v.arm(false) }
}

pub fn go_here(v: &Vehicle, lat: f64, lon: f64, alt: Option<f32>) -> Result<()> {
    let s = v.state()?;
    if !s.armed { return invalid("the vehicle is disarmed"); }
    if s.class == VehicleClass::Copter && !s.airborne() { return invalid("take off first"); }
    v.goto(lat, lon, alt)
}

pub fn gripper(v: &Vehicle, grab: bool) -> Result<()> { v.command("gripper", 211, [1.0, grab as u8 as f32, 0.0, 0.0, 0.0, 0.0, 0.0]) }
pub fn camera_trigger(v: &Vehicle) -> Result<()> { v.command("camera", 203, [0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0]) }
pub fn camera_video(v: &Vehicle, on: bool) -> Result<()> { v.command("camera video", if on { 2500 } else { 2501 }, [0.0; 7]) }
/// Pitch down is negative. Yaw is relative to the vehicle's nose.
pub fn gimbal(v: &Vehicle, pitch: f32, yaw: f32) -> Result<()> {
    match v.command("gimbal", 1000, [pitch, yaw, f32::NAN, f32::NAN, 0.0, 0.0, 0.0]) {
        // Firmware before the gimbal manager.
        Err(Error::Rejected { result: "not supported", .. }) => v.command("gimbal", 205, [pitch, 0.0, yaw, 0.0, 0.0, 0.0, 2.0]),
        r => r,
    }
}
pub fn point_nowhere(v: &Vehicle) -> Result<()> { v.command("stop pointing", 197, [0.0; 7]) }

/// Buttons under the main actions, unless the user picks others.
pub fn default_pins(c: VehicleClass) -> &'static [&'static str] {
    match c {
        VehicleClass::Copter => &["ALT_HOLD", "LOITER", "GUIDED"],
        VehicleClass::Plane => &["FBWA", "CRUISE", "GUIDED"],
        VehicleClass::Rover => &["MANUAL", "STEERING", "GUIDED"],
        VehicleClass::Sub => &["MANUAL", "STABILIZE", "POSHOLD"],
        VehicleClass::Tracker => &["MANUAL", "SCAN", "AUTO"],
        VehicleClass::Unknown => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use typhon_core::VehicleId;
    fn state(c: VehicleClass) -> VehicleState { let mut s = VehicleState::new(VehicleId { sys: 1, comp: 1 }); s.class = c; s }
    #[test]
    fn a_copter_never_loiters_with_the_throttle_down() {
        let mut s = state(VehicleClass::Copter);
        assert_eq!(hold_mode(&s), "BRAKE");
        s.rc = vec![1500, 1500, 1000, 1500];
        assert_eq!(hold_mode(&s), "BRAKE");
        s.rc[2] = 1500;
        assert_eq!(hold_mode(&s), "LOITER");
    }
    #[test]
    fn the_arm_button_does_only_what_it_said() {
        assert_eq!(arm_action("Arm", false), Some(true));
        assert_eq!(arm_action("Disarm", true), Some(false));
        // The vehicle changed during the hold.
        assert_eq!(arm_action("Disarm", false), None);
        assert_eq!(arm_action("Arm", true), None);
        assert_eq!(arm_action("Flying", true), None);
    }
    #[test]
    fn only_a_button_that_says_arm_may_arm() {
        assert!(check_arming(false, true).is_ok());
        assert!(check_arming(true, false).is_ok());
        assert!(check_arming(false, false).is_err_and(|e| e.to_string().contains("Nothing was sent")));
    }
    #[test]
    fn quadplanes_hold_in_the_way_they_fly() {
        let mut s = state(VehicleClass::Plane);
        assert_eq!(hold_mode(&s), "LOITER");
        s.mode = "QHOVER".into();
        assert_eq!(hold_mode(&s), "QLOITER");
    }
    #[test]
    fn every_pinned_and_hold_mode_exists() {
        use VehicleClass::*;
        for c in [Copter, Plane, Rover, Sub, Tracker] {
            let t = typhon_core::modes::table(c);
            for m in default_pins(c).iter().chain([&hold_mode(&state(c))]) { assert!(t.iter().any(|x| x.1 == *m), "{c:?} {m}"); }
        }
    }
}
