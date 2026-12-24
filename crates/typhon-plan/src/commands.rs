//! Mission, fence and rally commands accepted by ArduPilot, with everything a mission editor needs to label them.
//!
//! Sources: `AP_Mission::mavlink_int_to_mission_cmd`, `AP_Mission::start_command`, `AP_Mission::stored_in_location`,
//! each vehicle's `start_command`, and the MAVLink XML definitions (ArduPilot 4.8-dev, April 2026).
use serde::{Deserialize, Serialize};

pub const NAV_WAYPOINT: u16 = 16;
pub const NAV_LOITER_UNLIM: u16 = 17;
pub const NAV_LOITER_TURNS: u16 = 18;
pub const NAV_LOITER_TIME: u16 = 19;
pub const NAV_RETURN_TO_LAUNCH: u16 = 20;
pub const NAV_LAND: u16 = 21;
pub const NAV_TAKEOFF: u16 = 22;
pub const NAV_CONTINUE_AND_CHANGE_ALT: u16 = 30;
pub const NAV_LOITER_TO_ALT: u16 = 31;
pub const NAV_ARC_WAYPOINT: u16 = 36;
pub const NAV_SPLINE_WAYPOINT: u16 = 82;
pub const NAV_VTOL_TAKEOFF: u16 = 84;
pub const NAV_VTOL_LAND: u16 = 85;
pub const NAV_DELAY: u16 = 93;
pub const NAV_PAYLOAD_PLACE: u16 = 94;
pub const CONDITION_YAW: u16 = 115;
pub const DO_JUMP: u16 = 177;
pub const DO_CHANGE_SPEED: u16 = 178;
pub const DO_SET_HOME: u16 = 179;
pub const DO_LAND_START: u16 = 189;
pub const DO_SET_ROI_LOCATION: u16 = 195;
pub const DO_SET_ROI_NONE: u16 = 197;
pub const DO_MOUNT_CONTROL: u16 = 205;
pub const DO_SET_CAM_TRIGG_DIST: u16 = 206;
pub const NAV_SET_YAW_SPEED: u16 = 213;
pub const JUMP_TAG: u16 = 600;
pub const DO_JUMP_TAG: u16 = 601;
pub const NAV_FENCE_RETURN_POINT: u16 = 5000;
pub const NAV_FENCE_POLYGON_INCLUSION: u16 = 5001;
pub const NAV_FENCE_POLYGON_EXCLUSION: u16 = 5002;
pub const NAV_FENCE_CIRCLE_INCLUSION: u16 = 5003;
pub const NAV_FENCE_CIRCLE_EXCLUSION: u16 = 5004;
pub const NAV_RALLY_POINT: u16 = 5100;
const NAV_SCRIPT_TIME: u16 = 42702;
const NAV_ATTITUDE_TIME: u16 = 42703;

pub const FRAME_GLOBAL: u8 = 0;
pub const FRAME_MISSION: u8 = 2;
pub const FRAME_GLOBAL_RELATIVE_ALT: u8 = 3;
pub const FRAME_GLOBAL_TERRAIN_ALT: u8 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Vehicle {
    Copter,
    /// Fixed wing, including quadplanes.
    Plane,
    Rover,
    Sub,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VehicleSet(u8);

impl VehicleSet {
    pub const NONE: Self = Self(0);
    pub const ALL: Self = Self(15);
    pub const fn contains(self, v: Vehicle) -> bool {
        self.0 & (1 << v as u8) != 0
    }
    pub fn iter(self) -> impl Iterator<Item = Vehicle> {
        [Vehicle::Copter, Vehicle::Plane, Vehicle::Rover, Vehicle::Sub].into_iter().filter(move |v| self.contains(*v))
    }
}
const ALL: VehicleSet = VehicleSet::ALL;
const NONE: VehicleSet = VehicleSet::NONE;
const C: VehicleSet = VehicleSet(1);
const P: VehicleSet = VehicleSet(2);
const CP: VehicleSet = VehicleSet(3);
const R: VehicleSet = VehicleSet(4);
const CR: VehicleSet = VehicleSet(5);
const CPR: VehicleSet = VehicleSet(7);
const CS: VehicleSet = VehicleSet(9);
const CPS: VehicleSet = VehicleSet(11);
const CRS: VehicleSet = VehicleSet(13);

/// When ArduPilot runs the command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandKind {
    /// Holds the mission until complete.
    Nav,
    /// Runs at once, alongside the current leg.
    Do,
    /// Delays the following DO commands.
    Condition,
    Fence,
    Rally,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParamInfo {
    pub label: &'static str,
    /// Empty when dimensionless.
    pub units: &'static str,
    pub default: f32,
    pub description: &'static str,
    /// Known values and their names; empty for free numbers.
    pub choices: &'static [(i32, &'static str)],
    /// Vehicles that read the field. The others ignore it.
    pub vehicles: VehicleSet,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CommandInfo {
    pub id: u16,
    /// MAVLink name without `MAV_CMD_`.
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub kind: CommandKind,
    /// `None` for unused fields.
    pub params: [Option<ParamInfo>; 4],
    pub x: Option<ParamInfo>,
    pub y: Option<ParamInfo>,
    pub z: Option<ParamInfo>,
    /// x and y are a latitude and longitude scaled by 1e7, z an altitude in the item's frame.
    pub has_location: bool,
    /// Vehicles that run the command. Empty when ArduPilot stores it but no vehicle runs it from a mission.
    pub vehicles: VehicleSet,
}

impl CommandInfo {
    /// Field `index` (0..4 = p1..p4, 4 = x, 5 = y, 6 = z) if the vehicle uses it.
    pub fn field(&self, index: usize, vehicle: Vehicle) -> Option<&ParamInfo> {
        let f = match index {
            0..=3 => self.params[index].as_ref(),
            4 => self.x.as_ref(),
            5 => self.y.as_ref(),
            6 => self.z.as_ref(),
            _ => None,
        };
        f.filter(|p| p.vehicles.contains(vehicle))
    }
}

const fn p(label: &'static str, units: &'static str, default: f32, description: &'static str) -> Option<ParamInfo> {
    Some(ParamInfo { label, units, default, description, choices: &[], vehicles: ALL })
}
const fn on(vehicles: VehicleSet, i: Option<ParamInfo>) -> Option<ParamInfo> {
    match i {
        Some(i) => Some(ParamInfo { vehicles, ..i }),
        None => None,
    }
}
const fn pick(label: &'static str, default: f32, choices: &'static [(i32, &'static str)]) -> Option<ParamInfo> {
    Some(ParamInfo { label, units: "", default, description: "", choices, vehicles: ALL })
}
const LAT: Option<ParamInfo> = p("Latitude", "deg", 0.0, "");
const LON: Option<ParamInfo> = p("Longitude", "deg", 0.0, "");
const ALT: Option<ParamInfo> = p("Altitude", "m", 0.0, "In the item's altitude frame");
const N: Option<ParamInfo> = None;

type Fields = [Option<ParamInfo>; 4];
use CommandKind::{Condition, Do, Fence, Nav, Rally};

const fn cmd(
    id: u16, name: &'static str, title: &'static str, kind: CommandKind, vehicles: VehicleSet, params: Fields,
    description: &'static str,
) -> CommandInfo {
    CommandInfo { id, name, title, description, kind, params, x: N, y: N, z: N, has_location: false, vehicles }
}
const fn loc(c: CommandInfo) -> CommandInfo {
    CommandInfo { x: LAT, y: LON, z: ALT, has_location: true, ..c }
}
const fn xyz(c: CommandInfo, x: Option<ParamInfo>, y: Option<ParamInfo>, z: Option<ParamInfo>) -> CommandInfo {
    CommandInfo { x, y, z, ..c }
}

const OFF_ON: &[(i32, &str)] = &[(0, "Off"), (1, "On")];
const DISABLE_ENABLE: &[(i32, &str)] = &[(0, "Disable"), (1, "Enable")];
const ABS_REL: &[(i32, &str)] = &[(0, "Absolute"), (1, "Relative")];
const XTRACK: Option<ParamInfo> = on(P, pick("Exit track", 0.0, &[(0, "From circle centre"), (1, "From exit point")]));
const LOITER_RADIUS: Option<ParamInfo> = p("Radius", "m", 0.0, "Negative turns counter-clockwise; 0 uses the vehicle default");
const SOURCE: &[(i32, &str)] = &[(0, "Default"), (1, "RGB"), (2, "Infrared"), (3, "NDVI")];
const CAMERA: Option<ParamInfo> = p("Camera", "", 0.0, "Camera instance, 0 for all");
const GIMBAL: Option<ParamInfo> = p("Gimbal", "", 0.0, "Gimbal device id, 0 for the primary one");
const JUMP_REPEAT: Option<ParamInfo> = p("Repeat", "", 1.0, "Number of jumps, -1 forever");

static COMMANDS: &[CommandInfo] = &[
    loc(cmd(16, "NAV_WAYPOINT", "Waypoint", Nav, ALL, [
        on(CRS, p("Delay", "s", 0.0, "Time to hold at the waypoint")),
        on(P, p("Acceptance radius", "m", 0.0, "0 uses WP_RADIUS; at most 255")),
        on(P, p("Pass by", "m", 0.0, "Distance to pass beyond the waypoint; at most 255")), N],
        "Fly to a point")),
    loc(cmd(17, "NAV_LOITER_UNLIM", "Loiter forever", Nav, ALL, [N, N, on(P, LOITER_RADIUS), N],
        "Loiter at a point until told otherwise")),
    loc(cmd(18, "NAV_LOITER_TURNS", "Loiter turns", Nav, ALL,
        [p("Turns", "", 1.0, "Fractions below 1 are allowed; at most 255"), N, LOITER_RADIUS, XTRACK],
        "Circle a point a number of times")),
    loc(cmd(19, "NAV_LOITER_TIME", "Loiter time", Nav, ALL,
        [p("Time", "s", 0.0, ""), N, on(P, p("Direction", "", 0.0, "Negative turns counter-clockwise")), XTRACK],
        "Loiter at a point for a time")),
    cmd(20, "NAV_RETURN_TO_LAUNCH", "Return to launch", Nav, ALL, [N, N, N, N], "Return home or to a rally point"),
    loc(cmd(21, "NAV_LAND", "Land", Nav, CPS, [
        on(P, p("Abort altitude", "m", 0.0, "Climb to this altitude when the landing is aborted; 0 uses the takeoff altitude")),
        N, N, on(P, p("Yaw direction", "", 0.0, "Deepstall only: negative turns counter-clockwise"))],
        "Land at a point; 0/0 lands at the current position")),
    loc(cmd(22, "NAV_TAKEOFF", "Takeoff", Nav, CP, [on(P, p("Minimum pitch", "deg", 0.0, "0 uses 4 degrees")), N, N, N],
        "Climb to an altitude from the ground; latitude and longitude are ignored")),
    loc(cmd(30, "NAV_CONTINUE_AND_CHANGE_ALT", "Continue and change altitude", Nav, P,
        [pick("Action", 0.0, &[(0, "Neutral"), (1, "Climb"), (2, "Descend")]), N, N, N],
        "Hold the course while climbing or descending to an altitude")),
    loc(cmd(31, "NAV_LOITER_TO_ALT", "Loiter to altitude", Nav, CP, [N, on(P, LOITER_RADIUS), N, XTRACK],
        "Loiter while changing altitude")),
    loc(cmd(36, "NAV_ARC_WAYPOINT", "Arc waypoint", Nav, C,
        [p("Arc angle", "deg", 90.0, "Angle swept from start to end; negative is counter-clockwise"), N, N, N],
        "Fly a circular arc that ends at this point")),
    loc(cmd(82, "NAV_SPLINE_WAYPOINT", "Spline waypoint", Nav, C, [p("Delay", "s", 0.0, "Time to hold at the waypoint"), N, N, N],
        "Fly to a point along a smooth curve")),
    cmd(83, "NAV_ALTITUDE_WAIT", "Wait for altitude", Nav, P, [
        p("Altitude", "m", 0.0, "Altitude to wait for"), p("Descent speed", "m/s", 0.0, "Also continue when sinking this fast"),
        p("Wiggle time", "s", 0.0, "Interval between control surface wiggles; 0 disables"), N],
        "Wait, controls idle, for an altitude or a descent rate (balloon drops)"),
    loc(cmd(84, "NAV_VTOL_TAKEOFF", "VTOL takeoff", Nav, CP, [N, N, N, N], "Vertical takeoff to an altitude")),
    loc(cmd(85, "NAV_VTOL_LAND", "VTOL land", Nav, CP,
        [on(P, pick("Approach", 0.0, &[(0, "Default"), (1, "Fixed wing spiral"), (2, "Fixed wing approach")])), N, N, N],
        "Vertical landing at a point")),
    loc(cmd(92, "NAV_GUIDED_ENABLE", "Guided enable", Nav, CRS, [pick("Guided", 1.0, OFF_ON), N, N, N],
        "Hand control to a companion computer until its limits are hit")),
    cmd(93, "NAV_DELAY", "Delay", Nav, ALL, [
        p("Time", "s", 0.0, "-1 to wait for the time of day instead"), p("Hour", "UTC", -1.0, "-1 to ignore"),
        p("Minute", "UTC", -1.0, "-1 to ignore"), p("Second", "UTC", -1.0, "-1 to ignore")],
        "Wait before the next navigation command"),
    loc(cmd(94, "NAV_PAYLOAD_PLACE", "Place payload", Nav, CP, [p("Maximum descent", "m", 0.0, "0 for no limit"), N, N, N],
        "Descend until the payload touches down, release it and climb")),
    cmd(112, "CONDITION_DELAY", "Wait time", Condition, ALL, [p("Time", "s", 0.0, ""), N, N, N],
        "Delay the following DO commands by a time"),
    cmd(114, "CONDITION_DISTANCE", "Wait distance", Condition, ALL, [p("Distance", "m", 0.0, ""), N, N, N],
        "Delay the following DO commands until this close to the next waypoint"),
    cmd(115, "CONDITION_YAW", "Yaw", Condition, CS, [
        p("Angle", "deg", 0.0, ""), p("Rate", "deg/s", 0.0, "0 uses the default rate"),
        pick("Direction", 0.0, &[(-1, "Counter-clockwise"), (0, "Shortest"), (1, "Clockwise")]), pick("Angle is", 0.0, ABS_REL)],
        "Point the vehicle at a heading"),
    cmd(177, "DO_JUMP", "Jump", Do, ALL, [p("Target", "", 1.0, "Item number to jump to"), JUMP_REPEAT, N, N],
        "Continue from another item"),
    cmd(178, "DO_CHANGE_SPEED", "Change speed", Do, ALL, [
        on(CP, pick("Type", 1.0, &[(0, "Airspeed"), (1, "Ground speed"), (2, "Climb speed"), (3, "Descent speed")])),
        p("Speed", "m/s", 0.0, ""), on(P, p("Throttle", "%", 0.0, "0 for no change")), N],
        "Change the target speed"),
    loc(cmd(179, "DO_SET_HOME", "Set home", Do, ALL,
        [pick("Use", 1.0, &[(0, "Given position"), (1, "Current position")]), N, N, N], "Move the home position")),
    cmd(181, "DO_SET_RELAY", "Set relay", Do, ALL, [p("Relay", "", 0.0, "Counted from 0"), pick("State", 0.0, OFF_ON), N, N],
        "Switch a relay"),
    cmd(182, "DO_REPEAT_RELAY", "Cycle relay", Do, ALL,
        [p("Relay", "", 0.0, "Counted from 0"), p("Count", "", 1.0, ""), p("Period", "s", 1.0, ""), N],
        "Toggle a relay repeatedly"),
    cmd(183, "DO_SET_SERVO", "Set servo", Do, ALL, [p("Output", "", 9.0, "Servo output number"), p("PWM", "us", 1500.0, ""), N, N],
        "Move a servo"),
    cmd(184, "DO_REPEAT_SERVO", "Cycle servo", Do, ALL, [
        p("Output", "", 9.0, "Servo output number"), p("PWM", "us", 1500.0, ""), p("Count", "", 1.0, ""), p("Period", "s", 1.0, "")],
        "Move a servo back and forth"),
    loc(cmd(188, "DO_RETURN_PATH_START", "Return path start", Do, CP, [N, N, N, N],
        "Marks where a return along the mission may join")),
    loc(cmd(189, "DO_LAND_START", "Landing sequence start", Do, CP, [N, N, N, N],
        "Marks the start of a landing sequence used by failsafes")),
    loc(cmd(191, "DO_GO_AROUND", "Go around", Do, NONE, [N, N, N, N], "Abort a landing; stored but not run from a mission")),
    cmd(193, "DO_PAUSE_CONTINUE", "Pause or continue", Do, NONE, [pick("Action", 0.0, &[(0, "Pause"), (1, "Continue")]), N, N, N],
        "Pause the mission; stored but not run from a mission"),
    cmd(194, "DO_SET_REVERSE", "Reverse", Do, R, [pick("Direction", 0.0, &[(0, "Forward"), (1, "Reverse")]), N, N, N],
        "Drive forwards or backwards"),
    loc(cmd(195, "DO_SET_ROI_LOCATION", "Point at location", Do, ALL, [GIMBAL, N, N, N],
        "Keep the camera or vehicle pointed at a location")),
    cmd(197, "DO_SET_ROI_NONE", "Stop pointing", Do, ALL, [GIMBAL, N, N, N], "Cancel the region of interest"),
    loc(cmd(201, "DO_SET_ROI", "Region of interest", Do, ALL, [N, N, N, N],
        "Point at a location; 0/0/0 cancels. Prefer Point at location")),
    xyz(cmd(202, "DO_DIGICAM_CONFIGURE", "Configure camera", Do, ALL,
        [p("Mode", "", 0.0, ""), p("Shutter speed", "1/s", 0.0, ""), p("Aperture", "f", 0.0, ""), p("ISO", "", 0.0, "")],
        "Set camera options; needs a camera driver that supports it"),
        p("Exposure type", "", 0.0, ""), p("Command id", "", 0.0, ""), p("Engine cut-off", "0.1 s", 0.0, "")),
    xyz(cmd(203, "DO_DIGICAM_CONTROL", "Trigger camera", Do, ALL,
        [p("Session", "", 0.0, ""), p("Zoom position", "", 0.0, ""), p("Zoom step", "", 0.0, ""), p("Focus lock", "", 0.0, "")],
        "Take one picture"), pick("Shoot", 1.0, &[(0, "No"), (1, "Yes")]), p("Command id", "", 0.0, ""), N),
    xyz(cmd(205, "DO_MOUNT_CONTROL", "Gimbal angles", Do, CPS,
        [p("Pitch", "deg", 0.0, "Negative is down"), p("Roll", "deg", 0.0, ""), p("Yaw", "deg", 0.0, ""), N],
        "Point the gimbal"), N, N, pick("Mode", 2.0, &[(2, "Angle targeting")])),
    cmd(206, "DO_SET_CAM_TRIGG_DIST", "Trigger camera by distance", Do, ALL, [
        p("Distance", "m", 0.0, "0 stops triggering"), N, pick("Trigger now", 0.0, &[(0, "No"), (1, "Yes")]), N],
        "Take a picture every given distance"),
    cmd(207, "DO_FENCE_ENABLE", "Fence", Do, ALL, [pick("Action", 1.0, &[(0, "Disable"), (1, "Enable"), (2, "Disable floor")]), N, N, N],
        "Enable or disable the fence"),
    cmd(208, "DO_PARACHUTE", "Parachute", Do, CP, [pick("Action", 0.0, &[(0, "Disable"), (1, "Enable"), (2, "Release")]), N, N, N],
        "Arm or release the parachute"),
    cmd(210, "DO_INVERTED_FLIGHT", "Inverted flight", Do, P, [pick("Attitude", 0.0, &[(0, "Upright"), (1, "Inverted")]), N, N, N],
        "Fly inverted"),
    cmd(211, "DO_GRIPPER", "Gripper", Do, ALL,
        [p("Gripper", "", 1.0, ""), pick("Action", 0.0, &[(0, "Release"), (1, "Grab")]), N, N], "Open or close the gripper"),
    cmd(212, "DO_AUTOTUNE_ENABLE", "Autotune", Do, P, [pick("Autotune", 1.0, DISABLE_ENABLE), N, N, N],
        "Tune the controllers during the mission"),
    cmd(213, "NAV_SET_YAW_SPEED", "Heading and speed", Nav, R,
        [p("Heading", "deg", 0.0, ""), p("Speed", "m/s", 0.0, ""), pick("Heading is", 0.0, ABS_REL), N],
        "Drive at a heading and speed"),
    cmd(215, "DO_SET_RESUME_REPEAT_DIST", "Resume rewind distance", Do, ALL, [p("Distance", "m", 0.0, ""), N, N, N],
        "Rewind this far along the mission when resuming it"),
    cmd(216, "DO_SPRAYER", "Sprayer", Do, CR, [pick("Sprayer", 0.0, OFF_ON), N, N, N], "Switch the sprayer"),
    cmd(217, "DO_SEND_SCRIPT_MESSAGE", "Message to script", Do, ALL,
        [p("Id", "", 0.0, ""), p("Value 1", "", 0.0, ""), p("Value 2", "", 0.0, ""), p("Value 3", "", 0.0, "")],
        "Send numbers to a Lua script"),
    cmd(218, "DO_AUX_FUNCTION", "Auxiliary function", Do, ALL,
        [p("Function", "", 0.0, "RC option number"), pick("Switch", 0.0, &[(0, "Low"), (1, "Middle"), (2, "High")]), N, N],
        "Run an RC switch function"),
    cmd(222, "DO_GUIDED_LIMITS", "Guided limits", Do, CRS, [
        p("Timeout", "s", 0.0, "0 for no limit"), p("Minimum altitude", "m", 0.0, "0 for no limit"),
        p("Maximum altitude", "m", 0.0, "0 for no limit"), p("Horizontal limit", "m", 0.0, "0 for no limit")],
        "Limits for the following Guided enable"),
    cmd(223, "DO_ENGINE_CONTROL", "Engine", Do, P, [
        pick("Engine", 1.0, &[(0, "Stop"), (1, "Start")]), pick("Start type", 0.0, &[(0, "Warm"), (1, "Cold")]),
        p("Height delay", "m", 0.0, "Start only after climbing this far"),
        pick("While disarmed", 0.0, &[(0, "Not allowed"), (1, "Allowed")])], "Start or stop the engine"),
    cmd(531, "SET_CAMERA_ZOOM", "Camera zoom", Do, ALL, [
        pick("Type", 2.0, &[(0, "Step"), (1, "Continuous"), (2, "Percent of range"), (3, "Focal length"), (4, "Field of view")]),
        p("Value", "", 0.0, ""), N, N], "Zoom the camera"),
    cmd(532, "SET_CAMERA_FOCUS", "Camera focus", Do, ALL, [
        pick("Type", 4.0, &[(0, "Step"), (1, "Continuous"), (2, "Percent of range"), (3, "Metres"), (4, "Auto"),
            (5, "Auto, single"), (6, "Auto, continuous")]), p("Value", "", 0.0, ""), N, N], "Focus the camera"),
    cmd(534, "SET_CAMERA_SOURCE", "Camera source", Do, ALL,
        [CAMERA, pick("Primary", 0.0, SOURCE), pick("Secondary", 0.0, SOURCE), N], "Choose the camera's image sensors"),
    cmd(600, "JUMP_TAG", "Jump tag", Do, ALL, [p("Tag", "", 1.0, ""), N, N, N], "Mark a place that Jump to tag can use"),
    cmd(601, "DO_JUMP_TAG", "Jump to tag", Do, ALL, [p("Tag", "", 1.0, ""), JUMP_REPEAT, N, N],
        "Continue from the item with this tag"),
    xyz(cmd(1000, "DO_GIMBAL_MANAGER_PITCHYAW", "Gimbal pitch and yaw", Do, ALL, [
        p("Pitch", "deg", 0.0, "Negative is down"), p("Yaw", "deg", 0.0, ""), p("Pitch rate", "deg/s", 0.0, ""),
        p("Yaw rate", "deg/s", 0.0, "")], "Point the gimbal by angle or rate"),
        pick("Yaw is", 0.0, &[(0, "Relative to vehicle"), (16, "Relative to north")]), N, GIMBAL),
    cmd(2000, "IMAGE_START_CAPTURE", "Start taking pictures", Do, ALL, [
        CAMERA, p("Interval", "s", 0.0, ""), p("Pictures", "", 1.0, "0 for no limit"), p("First number", "", 0.0, "")],
        "Take one or more pictures"),
    cmd(2001, "IMAGE_STOP_CAPTURE", "Stop taking pictures", Do, ALL, [CAMERA, N, N, N], "Stop a picture sequence"),
    cmd(2500, "VIDEO_START_CAPTURE", "Start video", Do, ALL, [p("Stream", "", 0.0, "0 for all"), N, N, N], "Start recording"),
    cmd(2501, "VIDEO_STOP_CAPTURE", "Stop video", Do, ALL, [p("Stream", "", 0.0, "0 for all"), N, N, N], "Stop recording"),
    cmd(3000, "DO_VTOL_TRANSITION", "VTOL transition", Do, P,
        [pick("To", 4.0, &[(3, "Hover"), (4, "Forward flight")]), N, N, N], "Switch a quadplane between hover and forward flight"),
    loc(cmd(5000, "NAV_FENCE_RETURN_POINT", "Fence return point", Fence, ALL, [N, N, N, N],
        "Where to go after a breach")),
    loc(cmd(5001, "NAV_FENCE_POLYGON_VERTEX_INCLUSION", "Inclusion polygon vertex", Fence, ALL, [VERTICES, N, N, N],
        "Vertex of a polygon to stay inside")),
    loc(cmd(5002, "NAV_FENCE_POLYGON_VERTEX_EXCLUSION", "Exclusion polygon vertex", Fence, ALL, [VERTICES, N, N, N],
        "Vertex of a polygon to stay outside")),
    loc(cmd(5003, "NAV_FENCE_CIRCLE_INCLUSION", "Inclusion circle", Fence, ALL, [p("Radius", "m", 100.0, ""), N, N, N],
        "Circle to stay inside")),
    loc(cmd(5004, "NAV_FENCE_CIRCLE_EXCLUSION", "Exclusion circle", Fence, ALL, [p("Radius", "m", 100.0, ""), N, N, N],
        "Circle to stay outside")),
    loc(cmd(5100, "NAV_RALLY_POINT", "Rally point", Rally, ALL, [N, N, N, N], "Alternative place to return to")),
    cmd(42600, "DO_WINCH", "Winch", Do, C, [
        p("Winch", "", 1.0, ""), pick("Action", 1.0, &[(0, "Relax"), (1, "Length"), (2, "Rate")]),
        p("Length", "m", 0.0, "Negative winds in"), p("Rate", "m/s", 0.0, "Negative winds in")], "Run the winch"),
    xyz(cmd(42702, "NAV_SCRIPT_TIME", "Run script", Nav, CPR, [
        p("Command", "", 0.0, "0 to 255"), p("Timeout", "s", 0.0, "0 for none; at most 255"), p("Argument 1", "", 0.0, ""),
        p("Argument 2", "", 0.0, "")], "Hand control to a Lua script until it finishes"),
        p("Argument 3", "", 0.0, "Whole number"), p("Argument 4", "", 0.0, "Whole number"), N),
    xyz(cmd(42703, "NAV_ATTITUDE_TIME", "Hold attitude", Nav, C, [
        p("Time", "s", 0.0, ""), p("Roll", "deg", 0.0, ""), p("Pitch", "deg", 0.0, ""), p("Yaw", "deg", 0.0, "")],
        "Hold an attitude and climb rate for a time"), p("Climb rate", "m/s", 0.0, "Whole number"), N, N),
];
const VERTICES: Option<ParamInfo> = p("Vertices", "", 0.0, "Number of vertices in this polygon, the same for each of them");

/// Every known command, ordered by id.
pub fn all() -> &'static [CommandInfo] {
    COMMANDS
}

/// Commands the vehicle runs from a mission.
pub fn for_vehicle(vehicle: Vehicle) -> impl Iterator<Item = &'static CommandInfo> {
    COMMANDS.iter().filter(move |c| {
        c.vehicles.contains(vehicle) && !matches!(c.kind, CommandKind::Fence | CommandKind::Rally)
    })
}

pub fn info(command: u16) -> Option<&'static CommandInfo> {
    COMMANDS.binary_search_by_key(&command, |c| c.id).ok().and_then(|i| COMMANDS.get(i))
}

/// Finds a command by MAVLink name, with or without `MAV_CMD_`, ignoring case.
pub fn by_name(name: &str) -> Option<&'static CommandInfo> {
    let name = name.strip_prefix("MAV_CMD_").unwrap_or(name);
    COMMANDS.iter().find(|c| c.name.eq_ignore_ascii_case(name))
}

/// MAVLink name without `MAV_CMD_`, or the number for unknown commands.
pub fn name(command: u16) -> String {
    info(command).map_or_else(|| command.to_string(), |c| c.name.to_string())
}

/// Same rule as `AP_Mission::is_nav_cmd`, so it also covers unknown commands.
pub fn is_nav(command: u16) -> bool {
    command <= 95 || matches!(command, NAV_SET_YAW_SPEED | NAV_SCRIPT_TIME | NAV_ATTITUDE_TIME)
}

/// True when x and y hold a position. Unknown commands count as located unless their frame is `MAV_FRAME_MISSION`.
pub fn has_location(command: u16, frame: u8) -> bool {
    info(command).map_or(frame != FRAME_MISSION, |c| c.has_location)
}

/// Integer units of `MissionItem::x`/`y` per file or display unit: 1e7 for global positions, 1e4 for local ones and 1
/// for commands that use the fields as plain numbers.
pub fn xy_scale(command: u16, frame: u8) -> f64 {
    match () {
        _ if !has_location(command, frame) => 1.0,
        _ if is_local_frame(frame) => 1e4,
        _ => 1e7,
    }
}

fn is_local_frame(frame: u8) -> bool {
    matches!(frame, 1 | 4 | 7 | 8 | 9 | 12 | 20 | 21)
}

/// What an altitude is measured from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AltitudeFrame {
    /// Above mean sea level.
    Absolute,
    /// Above home.
    Relative,
    /// Above the ground below the vehicle.
    Terrain,
}

impl AltitudeFrame {
    /// The same mapping as ArduPilot. `None` for frames it rejects.
    pub fn from_mav(frame: u8) -> Option<Self> {
        match frame {
            0 | 2 | 5 => Some(Self::Absolute),
            3 | 6 => Some(Self::Relative),
            10 | 11 => Some(Self::Terrain),
            _ => None,
        }
    }
    pub fn to_mav(self) -> u8 {
        match self {
            Self::Absolute => FRAME_GLOBAL,
            Self::Relative => FRAME_GLOBAL_RELATIVE_ALT,
            Self::Terrain => FRAME_GLOBAL_TERRAIN_ALT,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Absolute => "Above sea level",
            Self::Relative => "Above home",
            Self::Terrain => "Above terrain",
        }
    }
}

/// MAV_FRAME name without `MAV_FRAME_`.
pub fn frame_name(frame: u8) -> Option<&'static str> {
    Some(match frame {
        0 => "GLOBAL",
        1 => "LOCAL_NED",
        2 => "MISSION",
        3 => "GLOBAL_RELATIVE_ALT",
        4 => "LOCAL_ENU",
        5 => "GLOBAL_INT",
        6 => "GLOBAL_RELATIVE_ALT_INT",
        7 => "LOCAL_OFFSET_NED",
        8 => "BODY_NED",
        9 => "BODY_OFFSET_NED",
        10 => "GLOBAL_TERRAIN_ALT",
        11 => "GLOBAL_TERRAIN_ALT_INT",
        12 => "BODY_FRD",
        20 => "LOCAL_FRD",
        21 => "LOCAL_FLU",
        _ => return None,
    })
}
