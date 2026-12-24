//! Flight mode tables (from ArduPilot's mode.h files), used until the vehicle reports its own list via AVAILABLE_MODES.
use crate::state::VehicleClass;
pub const COPTER: &[(u32, &str)] = &[(0, "STABILIZE"), (1, "ACRO"), (2, "ALT_HOLD"), (3, "AUTO"), (4, "GUIDED"), (5, "LOITER"), (6, "RTL"), (7, "CIRCLE"), (9, "LAND"), (11, "DRIFT"), (13, "SPORT"), (14, "FLIP"), (15, "AUTOTUNE"), (16, "POSHOLD"), (17, "BRAKE"), (18, "THROW"), (19, "AVOID_ADSB"), (20, "GUIDED_NOGPS"), (21, "SMART_RTL"), (22, "FLOWHOLD"), (23, "FOLLOW"), (24, "ZIGZAG"), (25, "SYSTEMID"), (26, "AUTOROTATE"), (27, "AUTO_RTL"), (28, "TURTLE")];
pub const PLANE: &[(u32, &str)] = &[(0, "MANUAL"), (1, "CIRCLE"), (2, "STABILIZE"), (3, "TRAINING"), (4, "ACRO"), (5, "FBWA"), (6, "FBWB"), (7, "CRUISE"), (8, "AUTOTUNE"), (10, "AUTO"), (11, "RTL"), (12, "LOITER"), (13, "TAKEOFF"), (14, "AVOID_ADSB"), (15, "GUIDED"), (17, "QSTABILIZE"), (18, "QHOVER"), (19, "QLOITER"), (20, "QLAND"), (21, "QRTL"), (22, "QAUTOTUNE"), (23, "QACRO"), (24, "THERMAL"), (25, "LOITERALTQLAND"), (26, "AUTOLAND")];
pub const ROVER: &[(u32, &str)] = &[(0, "MANUAL"), (1, "ACRO"), (3, "STEERING"), (4, "HOLD"), (5, "LOITER"), (6, "FOLLOW"), (7, "SIMPLE"), (8, "DOCK"), (9, "CIRCLE"), (10, "AUTO"), (11, "RTL"), (12, "SMART_RTL"), (15, "GUIDED")];
pub const SUB: &[(u32, &str)] = &[(0, "STABILIZE"), (1, "ACRO"), (2, "ALT_HOLD"), (3, "AUTO"), (4, "GUIDED"), (7, "CIRCLE"), (9, "SURFACE"), (16, "POSHOLD"), (19, "MANUAL"), (20, "MOTOR_DETECT"), (21, "SURFTRAK")];
pub const TRACKER: &[(u32, &str)] = &[(0, "MANUAL"), (1, "STOP"), (2, "SCAN"), (3, "SERVO_TEST"), (4, "GUIDED"), (10, "AUTO")];
pub fn table(c: VehicleClass) -> &'static [(u32, &'static str)] {
    match c { VehicleClass::Copter => COPTER, VehicleClass::Plane => PLANE, VehicleClass::Rover => ROVER, VehicleClass::Sub => SUB, VehicleClass::Tracker => TRACKER, VehicleClass::Unknown => &[] }
}
/// Compare mode names ignoring case, spaces, dashes and underscores ("Alt Hold" == "ALT_HOLD").
pub fn same(a: &str, b: &str) -> bool {
    let n = |s: &str| s.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase()).collect::<String>();
    n(a) == n(b)
}
