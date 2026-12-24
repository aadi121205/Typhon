//! Human names for the numbers in logs. Tables follow ArduPilot 4.8 (`AP_Logger.h`, `ModeReason.h`, each vehicle's
//! `mode.h`).

/// Vehicle type a log was written by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum Vehicle {
    Copter,
    Heli,
    Plane,
    Rover,
    Sub,
    Tracker,
    Blimp,
}

impl Vehicle {
    /// From `VER.BU` (`APM_BUILD_*` in AP_Vehicle_Type.h).
    pub(crate) fn from_build_type(n: i64) -> Option<Vehicle> {
        Some(match n {
            1 => Vehicle::Rover,
            2 => Vehicle::Copter,
            3 => Vehicle::Plane,
            4 => Vehicle::Tracker,
            7 => Vehicle::Sub,
            12 => Vehicle::Blimp,
            13 => Vehicle::Heli,
            _ => return None,
        })
    }

    /// From a banner such as "ArduCopter V4.6.0 (abcdef01)".
    pub(crate) fn from_banner(s: &str) -> Option<Vehicle> {
        let word = s.split_whitespace().next()?;
        Some(match word {
            "ArduCopter" | "APM:Copter" => Vehicle::Copter,
            "ArduPlane" | "APM:Plane" => Vehicle::Plane,
            "ArduRover" | "APMrover2" | "Rover" | "APM:Rover" => Vehicle::Rover,
            "ArduSub" => Vehicle::Sub,
            "AntennaTracker" => Vehicle::Tracker,
            "Blimp" => Vehicle::Blimp,
            _ => return None,
        })
    }

    /// Multirotor or helicopter.
    pub fn is_copter(self) -> bool {
        matches!(self, Vehicle::Copter | Vehicle::Heli)
    }
}

/// Flight mode name as ArduPilot spells it, e.g. `ALT_HOLD`.
pub fn mode_name(vehicle: Vehicle, number: i64) -> Option<&'static str> {
    match vehicle {
        Vehicle::Copter | Vehicle::Heli => copter_mode(number),
        Vehicle::Plane => plane_mode(number),
        Vehicle::Rover => rover_mode(number),
        Vehicle::Sub => sub_mode(number),
        Vehicle::Tracker => tracker_mode(number),
        Vehicle::Blimp => blimp_mode(number),
    }
}

fn copter_mode(number: i64) -> Option<&'static str> {
    Some(match number {
        0 => "STABILIZE",
        1 => "ACRO",
        2 => "ALT_HOLD",
        3 => "AUTO",
        4 => "GUIDED",
        5 => "LOITER",
        6 => "RTL",
        7 => "CIRCLE",
        9 => "LAND",
        11 => "DRIFT",
        13 => "SPORT",
        14 => "FLIP",
        15 => "AUTOTUNE",
        16 => "POSHOLD",
        17 => "BRAKE",
        18 => "THROW",
        19 => "AVOID_ADSB",
        20 => "GUIDED_NOGPS",
        21 => "SMART_RTL",
        22 => "FLOWHOLD",
        23 => "FOLLOW",
        24 => "ZIGZAG",
        25 => "SYSTEMID",
        26 => "AUTOROTATE",
        27 => "AUTO_RTL",
        28 => "TURTLE",
        10 => "OF_LOITER",
        _ => return None,
    })
}

fn plane_mode(number: i64) -> Option<&'static str> {
    Some(match number {
        0 => "MANUAL",
        1 => "CIRCLE",
        2 => "STABILIZE",
        3 => "TRAINING",
        4 => "ACRO",
        5 => "FLY_BY_WIRE_A",
        6 => "FLY_BY_WIRE_B",
        7 => "CRUISE",
        8 => "AUTOTUNE",
        10 => "AUTO",
        11 => "RTL",
        12 => "LOITER",
        13 => "TAKEOFF",
        14 => "AVOID_ADSB",
        15 => "GUIDED",
        16 => "INITIALISING",
        17 => "QSTABILIZE",
        18 => "QHOVER",
        19 => "QLOITER",
        20 => "QLAND",
        21 => "QRTL",
        22 => "QAUTOTUNE",
        23 => "QACRO",
        24 => "THERMAL",
        25 => "LOITER_ALT_QLAND",
        26 => "AUTOLAND",
        _ => return None,
    })
}

fn rover_mode(number: i64) -> Option<&'static str> {
    Some(match number {
        0 => "MANUAL",
        1 => "ACRO",
        3 => "STEERING",
        4 => "HOLD",
        5 => "LOITER",
        6 => "FOLLOW",
        7 => "SIMPLE",
        8 => "DOCK",
        9 => "CIRCLE",
        10 => "AUTO",
        11 => "RTL",
        12 => "SMART_RTL",
        15 => "GUIDED",
        16 => "INITIALISING",
        _ => return None,
    })
}

fn sub_mode(number: i64) -> Option<&'static str> {
    Some(match number {
        0 => "STABILIZE",
        1 => "ACRO",
        2 => "ALT_HOLD",
        3 => "AUTO",
        4 => "GUIDED",
        7 => "CIRCLE",
        9 => "SURFACE",
        16 => "POSHOLD",
        19 => "MANUAL",
        20 => "MOTOR_DETECT",
        21 => "SURFTRAK",
        _ => return None,
    })
}

fn tracker_mode(number: i64) -> Option<&'static str> {
    Some(match number {
        0 => "MANUAL",
        1 => "STOP",
        2 => "SCAN",
        3 => "SERVOTEST",
        4 => "GUIDED",
        10 => "AUTO",
        16 => "INITIALISING",
        _ => return None,
    })
}

fn blimp_mode(number: i64) -> Option<&'static str> {
    Some(match number {
        0 => "LAND",
        1 => "MANUAL",
        2 => "VELOCITY",
        3 => "LOITER",
        4 => "RTL",
        _ => return None,
    })
}

/// Why the mode changed (`MODE.Rsn`).
pub fn mode_reason_name(number: i64) -> Option<&'static str> {
    Some(match number {
        0 => "Unknown",
        1 => "RC command",
        2 => "GCS command",
        3 => "Radio failsafe",
        4 => "Battery failsafe",
        5 => "GCS failsafe",
        6 => "EKF failsafe",
        7 => "GPS glitch",
        8 => "Mission end",
        9 => "Throttle land escape",
        10 => "Fence breached",
        11 => "Terrain failsafe",
        12 => "Brake timeout",
        13 => "Flip complete",
        14 => "Avoidance",
        15 => "Avoidance recovery",
        16 => "Throw complete",
        17 => "Terminate",
        18 => "Toy mode",
        19 => "Crash failsafe",
        20 => "Soaring FBW B with motor running",
        21 => "Soaring thermal detected",
        22 => "Soaring thermal estimate deteriorated",
        23 => "VTOL failed transition",
        24 => "VTOL failed takeoff",
        25 => "Failsafe",
        26 => "Initialised",
        27 => "Surface complete",
        28 => "Bad depth",
        29 => "Leak failsafe",
        30 => "Servotest",
        31 => "Startup",
        32 => "Scripting",
        33 => "Unavailable",
        34 => "Autorotation start",
        35 => "Autorotation bailout",
        36 => "Soaring altitude too high",
        37 => "Soaring altitude too low",
        38 => "Soaring drift exceeded",
        39 => "RTL complete switching to VTOL land RTL",
        40 => "RTL complete switching to fixed wing autoland",
        41 => "Mission command",
        42 => "FrSky command",
        43 => "Fence return previous mode",
        44 => "QRTL instead of RTL",
        45 => "Auto RTL exit",
        46 => "Loiter altitude reached QLAND",
        47 => "Loiter altitude in VTOL",
        48 => "Radio failsafe recovery",
        49 => "QLAND instead of RTL",
        50 => "Dead reckoning failsafe",
        51 => "Mode takeoff failsafe",
        52 => "DDS command",
        53 => "Aux function",
        54 => "Fixed wing autoland",
        55 => "Fence reenable",
        _ => return None,
    })
}

/// Name of an `EV.Id`.
pub fn event_name(number: i64) -> Option<&'static str> {
    Some(match number {
        10 => "Armed",
        11 => "Disarmed",
        15 => "Auto armed",
        17 => "Land complete maybe",
        18 => "Land complete",
        19 => "Lost GPS",
        21 => "Flip start",
        22 => "Flip end",
        25 => "Set home",
        26 => "Set simple on",
        27 => "Set simple off",
        28 => "Not landed",
        29 => "Set super simple on",
        30 => "Autotune initialised",
        31 => "Autotune off",
        32 => "Autotune restart",
        33 => "Autotune success",
        34 => "Autotune failed",
        35 => "Autotune reached limit",
        36 => "Autotune pilot testing",
        37 => "Autotune saved gains",
        38 => "Save trim",
        39 => "Save waypoint: add waypoint",
        41 => "Fence enable",
        42 => "Fence disable",
        43 => "Acro trainer off",
        44 => "Acro trainer leveling",
        45 => "Acro trainer limited",
        46 => "Gripper grab",
        47 => "Gripper release",
        49 => "Parachute disabled",
        50 => "Parachute enabled",
        51 => "Parachute released",
        52 => "Landing gear deployed",
        53 => "Landing gear retracted",
        54 => "Motors emergency stopped",
        55 => "Motors emergency stop cleared",
        56 => "Motors interlock disabled",
        57 => "Motors interlock enabled",
        58 => "Rotor runup complete",
        59 => "Rotor speed below critical",
        60 => "EKF altitude reset",
        61 => "Land cancelled by pilot",
        62 => "EKF yaw reset",
        63 => "Avoidance ADSB enable",
        64 => "Avoidance ADSB disable",
        65 => "Avoidance proximity enable",
        66 => "Avoidance proximity disable",
        67 => "GPS primary changed",
        71 => "Zigzag store A",
        72 => "Zigzag store B",
        73 => "Land repo active",
        74 => "Standby enable",
        75 => "Standby disable",
        76 => "Fence altitude max enable",
        77 => "Fence altitude max disable",
        78 => "Fence circle enable",
        79 => "Fence circle disable",
        80 => "Fence altitude min enable",
        81 => "Fence altitude min disable",
        82 => "Fence polygon enable",
        83 => "Fence polygon disable",
        85 => "EKF3 sources set to primary",
        86 => "EKF3 sources set to secondary",
        87 => "EKF3 sources set to tertiary",
        90 => "Airspeed primary changed",
        163 => "Surfaced",
        164 => "Not surfaced",
        165 => "Bottomed",
        166 => "Not bottomed",
        _ => return None,
    })
}

/// Name of an `ERR.Subsys`.
pub fn error_subsystem_name(number: i64) -> Option<&'static str> {
    Some(match number {
        1 => "Main",
        2 => "Radio",
        3 => "Compass",
        4 => "Optical flow",
        5 => "Failsafe radio",
        6 => "Failsafe battery",
        7 => "Failsafe GPS",
        8 => "Failsafe GCS",
        9 => "Failsafe fence",
        10 => "Flight mode",
        11 => "GPS",
        12 => "Crash check",
        13 => "Flip",
        14 => "Autotune",
        15 => "Parachutes",
        16 => "EKF check",
        17 => "Failsafe EKF",
        18 => "Baro",
        19 => "CPU",
        20 => "Failsafe ADSB",
        21 => "Terrain",
        22 => "Navigation",
        23 => "Failsafe terrain",
        24 => "EKF primary",
        25 => "Thrust loss check",
        26 => "Failsafe sensors",
        27 => "Failsafe leak",
        28 => "Pilot input",
        29 => "Failsafe vibration",
        30 => "Internal error",
        31 => "Failsafe dead reckoning",
        _ => return None,
    })
}

/// Meaning of `ERR.ECode` for a subsystem (enum `LogErrorCode`). Codes are only unique within a subsystem.
pub fn error_code_name(subsystem: i64, code: i64) -> Option<&'static str> {
    Some(match (subsystem, code) {
        // The code is the lane now in use, or the mode that could not be entered.
        (24, _) => "Primary lane changed",
        (10, _) => "Could not enter mode",
        (16, 0) => "Variance cleared",
        (16, 2) => "Bad variance",
        (_, 0) => "Resolved",
        (1, 1) => "INS delay",
        (2, 2) => "Late frame",
        // Bit mask of the fences breached (AC_Fence).
        (9, 1) => "Maximum altitude breached",
        (9, 2) => "Circle breached",
        (9, 4) => "Polygon breached",
        (9, 8) => "Minimum altitude breached",
        (9, _) => "Several fences breached",
        (12, 1) => "Crash detected",
        (12, 2) => "Loss of control",
        (13, 2) => "Flip abandoned",
        (15, 2) => "Not deployed: too low",
        (15, 3) => "Not deployed: landed",
        (18, 2) => "Glitch",
        (18, 3) => "Bad depth",
        (11, 2) => "Glitch",
        (21, 2) | (23, 2) => "Missing terrain data",
        (22, 2) => "Failed to set destination",
        (22, 3) => "RTL restarted",
        (22, 4) => "Circle failed to start",
        (22, 5) => "Destination outside fence",
        (22, 6) => "RTL without rangefinder",
        (30, 1) => "Internal errors detected",
        (5..=8 | 17 | 20 | 23 | 25..=27 | 29 | 31, 1) => "Triggered",
        (_, 1) => "Failed to initialise",
        (_, 4) => "Unhealthy",
        _ => return None,
    })
}
