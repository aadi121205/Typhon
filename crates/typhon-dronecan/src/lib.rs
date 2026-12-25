//! DroneCAN: frames, transfers and the messages needed to list, set up and update nodes. No I/O.
//!
//! Messages are encoded for classic CAN (8 byte frames, "tail array optimisation"). Data type signatures and layouts are
//! those of the public DSDL (github.com/dronecan/DSDL); the tests compare with frames made by pydronecan.
pub mod msg;
mod transfer;

pub use msg::*;
pub use transfer::{encode_transfer, transfer_crc, CanId, Frame, Reassembler, Transfer, MAX_PAYLOAD, MAX_SESSIONS, SESSION_TIMEOUT};

/// A DroneCAN data type: its number, and the signature that seeds the transfer CRC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataType { pub id: u16, pub signature: u64, pub service: bool, pub name: &'static str }
const fn dt(id: u16, signature: u64, service: bool, name: &'static str) -> DataType { DataType { id, signature, service, name } }

pub const NODE_STATUS: DataType = dt(341, 0x0f0868d0c1a7c6f1, false, "NodeStatus");
pub const ALLOCATION: DataType = dt(1, 0x0b2a812620a11d40, false, "dynamic_node_id.Allocation");
pub const ESC_STATUS: DataType = dt(1034, 0xa9af28aea2fbb254, false, "esc.Status");
pub const FIX2: DataType = dt(1063, 0xca41e7000f37435f, false, "gnss.Fix2");
pub const GET_NODE_INFO: DataType = dt(1, 0xee468a8121c46a9e, true, "GetNodeInfo");
pub const RESTART_NODE: DataType = dt(5, 0x569e05394a3017f0, true, "RestartNode");
pub const EXECUTE_OPCODE: DataType = dt(10, 0x3b131ac5eb69d2cd, true, "param.ExecuteOpcode");
pub const GET_SET: DataType = dt(11, 0xa7b622f939d1a4d5, true, "param.GetSet");
pub const BEGIN_FIRMWARE_UPDATE: DataType = dt(40, 0xb7d725df72724126, true, "file.BeginFirmwareUpdate");
pub const FILE_GET_INFO: DataType = dt(45, 0x5004891ee8a27531, true, "file.GetInfo");
pub const FILE_READ: DataType = dt(48, 0x8dcdca939f33f678, true, "file.Read");

pub const TYPES: [DataType; 11] = [NODE_STATUS, ALLOCATION, ESC_STATUS, FIX2, GET_NODE_INFO, RESTART_NODE, EXECUTE_OPCODE, GET_SET, BEGIN_FIRMWARE_UPDATE, FILE_GET_INFO, FILE_READ];

pub fn data_type(id: u16, service: bool) -> Option<DataType> { TYPES.iter().copied().find(|t| t.id == id && t.service == service) }

/// Name for traffic displays; also knows common types that are not decoded here.
pub fn type_name(id: u16, service: bool) -> Option<&'static str> {
    if let Some(t) = data_type(id, service) { return Some(t.name); }
    let t: &[(u16, &str)] = if service { &[(6, "GetTransportStats"), (7, "AccessCommandShell"), (46, "file.GetDirectoryEntryInfo")] } else {
        &[(4, "GlobalTimeSync"), (1000, "ahrs.MagneticFieldStrength"), (1001, "ahrs.MagneticFieldStrength2"), (1003, "ahrs.RawIMU"), (1010, "actuator.ArrayCommand"), (1011, "actuator.Status"), (1027, "air_data.RawAirData"), (1028, "air_data.StaticPressure"), (1029, "air_data.StaticTemperature"), (1030, "esc.RawCommand"), (1031, "esc.RPMCommand"), (1036, "esc.StatusExtended"), (1050, "range_sensor.Measurement"), (1060, "gnss.Fix"), (1061, "gnss.Auxiliary"), (1062, "gnss.RTCMStream"), (1081, "indication.LightsCommand"), (1090, "power.CircuitStatus"), (1091, "power.PrimaryPowerSupplyStatus"), (1092, "power.BatteryInfo"), (1100, "safety.ArmingStatus"), (16370, "debug.KeyValue"), (16383, "debug.LogMessage"), (20003, "ardupilot.gnss.Heading"), (20004, "ardupilot.gnss.Status"), (20000, "ardupilot.indication.SafetyState"), (20001, "ardupilot.indication.Button"), (20007, "ardupilot.indication.NotifyState")] };
    t.iter().find(|x| x.0 == id).map(|x| x.1)
}
