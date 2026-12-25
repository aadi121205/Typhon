//! DroneCAN over MAVLink: CAN frames tunnelled through the autopilot.
//!
//! `Can::open` asks ArduPilot (MAV_CMD_CAN_FORWARD) to copy a bus to us as CAN_FRAME messages and to put ours on it.
//! ArduPilot stops after 5 s without a new request, so a thread repeats it every second, keeps the node table and answers
//! file reads during a firmware update. Everything that changes a node is refused while the vehicle is armed.
use crate::hub::command_long;
use crate::{Error, Frame, Progress, Result, Vehicle};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use typhon_dronecan as dc;
pub use typhon_dronecan::{type_name, NodeInfo, NodeStatus, Value, HEALTH_CRITICAL, HEALTH_ERROR, HEALTH_OK, HEALTH_WARNING, MODE_INITIALIZATION, MODE_MAINTENANCE, MODE_OFFLINE, MODE_OPERATIONAL, MODE_SOFTWARE_UPDATE};

pub const MAV_CMD_CAN_FORWARD: u16 = 32000;
const CAN_FRAME: u32 = 386;
const CANFD_FRAME: u32 = 387;
const CAN_FILTER_MODIFY: u32 = 388;
const EFF: u32 = 1 << 31;
/// A node that has been silent this long is shown as gone (the DroneCAN offline timeout).
pub const OFFLINE_AFTER: Duration = Duration::from_secs(3);
/// Our own node number, the one tools normally use; the next lower free one if it is taken.
const OUR_ID: u8 = 127;
const MAX_FIRMWARE: usize = 16 << 20;
const MAX_PARAMS: u16 = 4096;

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub id: u8, pub status: NodeStatus, /// None until the node has answered GetNodeInfo.
    pub info: Option<NodeInfo>, /// Seconds since the node was last heard.
    pub age: f32, pub online: bool, /// Times the node was seen to start again since the bus was opened.
    pub restarts: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NodeParam { pub index: u16, pub name: String, pub value: Value, pub default: Value, pub min: Value, pub max: Value }

/// Counted transfers of one type from one node.
#[derive(Debug, Clone, PartialEq)]
pub struct Traffic { pub source: u8, pub type_id: u16, pub service: bool, pub name: Option<&'static str>, pub transfers: u64, pub frames: u64, pub bytes: u64 }

struct Entry { status: NodeStatus, info: Option<NodeInfo>, seen: Instant, restarts: u32, asked: u32 }
struct Serve { node: u8, path: String, data: Arc<Vec<u8>>, high: usize, last_read: Option<Instant>, eof: Option<Instant> }
#[derive(Default)]
struct State {
    nodes: BTreeMap<u8, Entry>, traffic: BTreeMap<(u8, bool, u16), (u64, u64, u64)>, pending: HashMap<(u8, u16, u8), Sender<Vec<u8>>>,
    tids: HashMap<(u8, u16, bool), u8>, serve: Option<Serve>, self_id: u8, taken: BTreeSet<u8>, frames: u64, asking: Option<Instant>,
}
struct Inner { v: Vehicle, bus: u8, stop: AtomicBool, show_all: AtomicBool, generation: AtomicU64, st: Mutex<State>, tx: Mutex<()> }

/// An open CAN bus. Dropping it asks the autopilot to stop forwarding.
pub struct Can { i: Arc<Inner>, thread: Option<std::thread::JoinHandle<()>> }
impl Drop for Can { fn drop(&mut self) { self.i.stop.store(true, Relaxed); if let Some(t) = self.thread.take() { let _ = t.join(); } } }

/// Message and service numbers ArduPilot should forward when only node management is wanted (0 is allocation requests).
const WANTED: [u16; 11] = [0, 1, 5, 10, 11, 40, 45, 48, 341, 1034, 1063];

impl Can {
    /// Start forwarding bus `bus` (1 is CAN1).
    pub fn open(v: &Vehicle, bus: u8) -> Result<Can> {
        if !(1..=9).contains(&bus) { return Err(Error::Invalid(format!("there is no CAN bus {bus}; buses are counted from 1"))); }
        let rx = v.hub.tap(Some(v.id.sys), &[CAN_FRAME, CANFD_FRAME]);
        // Answers do not say which bus they are for, so a late answer to an earlier "stop" could pass for this one. Ask twice.
        for _ in 0..2 {
            v.command("CAN forwarding", MAV_CMD_CAN_FORWARD, [bus as f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]).map_err(|e| match e {
                Error::Rejected { result: "failed", .. } => Error::Invalid(format!("CAN bus {bus} is not running on the vehicle. Set CAN_P{bus}_DRIVER=1 and CAN_D1_PROTOCOL=1, then restart the autopilot.")),
                e => e,
            })?;
        }
        let i = Arc::new(Inner { v: v.clone(), bus, stop: AtomicBool::new(false), show_all: AtomicBool::new(false), generation: AtomicU64::new(0), st: Mutex::new(State { self_id: OUR_ID, ..Default::default() }), tx: Mutex::new(()) });
        i.send_filter(&WANTED);
        let k = i.clone(); let thread = std::thread::Builder::new().name("can".into()).spawn(move || k.run(rx))?;
        Ok(Can { i, thread: Some(thread) })
    }
    pub fn bus(&self) -> u8 { self.i.bus }
    /// Forward everything on the bus, not only what node management needs. More traffic on a slow link.
    pub fn show_all(&self, all: bool) { self.i.show_all.store(all, Relaxed); self.i.send_filter(if all { &[] } else { &WANTED }); }
    /// Changes when the node table changes.
    pub fn generation(&self) -> u64 { self.i.generation.load(Relaxed) }
    /// CAN frames received from the vehicle.
    pub fn frames(&self) -> u64 { self.i.lock().frames }
    /// A device without a node number is asking for one.
    pub fn allocation_requests(&self) -> bool { self.i.lock().asking.is_some_and(|t| t.elapsed() < OFFLINE_AFTER) }
    pub fn nodes(&self) -> Vec<Node> { self.i.lock().nodes.iter().map(|(id, e)| node(*id, e)).collect() }
    pub fn node(&self, id: u8) -> Option<Node> { self.i.lock().nodes.get(&id).map(|e| node(id, e)) }
    pub fn traffic(&self) -> Vec<Traffic> {
        self.i.lock().traffic.iter().map(|(&(source, service, type_id), &(transfers, frames, bytes))| Traffic { source, type_id, service, name: type_name(type_id, service), transfers, frames, bytes }).collect()
    }
    /// Wait until the bus has been heard: nodes send their status every second.
    pub fn discover(&self, wait: Duration) -> Vec<Node> {
        let end = Instant::now() + wait;
        loop {
            std::thread::sleep(Duration::from_millis(100));
            let n = self.nodes();
            // Stop early once every node found has introduced itself and there has been time for all to be heard.
            if Instant::now() >= end || (end.saturating_duration_since(Instant::now()) < wait / 2 && !n.is_empty() && n.iter().all(|n| n.info.is_some())) { return n; }
        }
    }

    /// Ask a node who it is.
    pub fn info(&self, id: u8) -> Result<NodeInfo> {
        let r = self.i.call(id, dc::GET_NODE_INFO, &[], Duration::from_millis(600), 4)?;
        let info = NodeInfo::decode(&r).ok_or_else(|| bad(id))?; self.i.got_info(id, info.clone()); Ok(info)
    }
    fn get_set(&self, id: u8, index: u16, value: Value, name: &str) -> Result<dc::GetSetResponse> {
        let r = self.i.call(id, dc::GET_SET, &dc::GetSetRequest { index, value, name: name.into() }.encode(), Duration::from_millis(600), 5)?;
        dc::GetSetResponse::decode(&r).ok_or_else(|| bad(id))
    }
    /// All parameters of a node. `progress` is called with the number read so far; the total is not known (0).
    pub fn params(&self, id: u8, progress: Progress) -> Result<Vec<NodeParam>> {
        let mut out = vec![];
        for index in 0..MAX_PARAMS {
            let r = self.get_set(id, index, Value::Empty, "")?;
            if r.name.is_empty() { break; }
            out.push(param(index, r));
            if !progress(out.len() as u64, 0) { return Err(Error::Cancelled); }
        }
        Ok(out)
    }
    pub fn get_param(&self, id: u8, name: &str) -> Result<NodeParam> {
        let r = self.get_set(id, 0, Value::Empty, check_name(name)?)?;
        if r.name != name { return Err(Error::Invalid(format!("node {id} has no parameter {name}"))); }
        Ok(param(0, r))
    }
    /// Set a parameter from text, in the node's own type, and check what the node answers.
    pub fn set_param(&self, id: u8, name: &str, text: &str) -> Result<NodeParam> {
        let now = self.get_param(id, name)?; let value = parse_value(&now, text)?; self.set_value(id, &now, value)
    }
    /// Set a parameter read before. The value is kept in the node's memory until `save`.
    pub fn set_value(&self, id: u8, now: &NodeParam, value: Value) -> Result<NodeParam> {
        self.i.guard()?;
        let r = self.get_set(id, 0, value.clone(), check_name(&now.name)?)?;
        if r.name != now.name { return Err(Error::Rejected { what: now.name.clone(), result: "not accepted", reason: format!("node {id} has no such parameter") }); }
        let kept = match (&value, &r.value) { (Value::Real(a), Value::Real(b)) => (a - b).abs() <= a.abs() * 1e-6, (a, b) => a == b };
        if !kept { return Err(Error::Rejected { what: now.name.clone(), result: "not accepted", reason: format!("the node kept {}", value_text(&r.value)) }); }
        Ok(NodeParam { value: r.value, ..now.clone() })
    }
    fn opcode(&self, id: u8, opcode: u8, what: &str) -> Result<()> {
        self.i.guard()?;
        // Writing flash can take a while.
        let r = self.i.call(id, dc::EXECUTE_OPCODE, &dc::ExecuteOpcodeRequest { opcode, argument: 0 }.encode(), Duration::from_secs(3), 2)?;
        if dc::ExecuteOpcodeResponse::decode(&r).ok_or_else(|| bad(id))?.ok { Ok(()) } else { Err(Error::Rejected { what: format!("node {id}: {what}"), result: "refused", reason: String::new() }) }
    }
    /// Keep the parameters over a restart.
    pub fn save(&self, id: u8) -> Result<()> { self.opcode(id, dc::OPCODE_SAVE, "save parameters") }
    /// Put every parameter of the node back to its default.
    pub fn erase(&self, id: u8) -> Result<()> { self.opcode(id, dc::OPCODE_ERASE, "reset parameters") }
    pub fn restart(&self, id: u8) -> Result<()> {
        self.i.guard()?;
        let r = self.i.call(id, dc::RESTART_NODE, &dc::encode_restart_request(), Duration::from_secs(1), 2)?;
        if dc::decode_restart_response(&r) == Some(true) { Ok(()) } else { Err(Error::Rejected { what: format!("node {id}: restart"), result: "refused", reason: String::new() }) }
    }

    /// Send new firmware (`.bin`) to a node and wait for it to run again. `progress` is (bytes sent, size); returning
    /// false stops serving the file, which leaves the node waiting in its bootloader for another update.
    pub fn update_firmware(&self, id: u8, data: Vec<u8>, progress: Progress) -> Result<NodeInfo> {
        self.i.guard()?;
        let n = self.node(id).filter(|n| n.online).ok_or_else(|| Error::Invalid(format!("node {id} is not on the bus")))?;
        check_firmware(&data, n.info.as_ref())?;
        let size = data.len();
        let path = format!("fw{:04x}.bin", dc::transfer_crc(0, &data));
        {
            let mut st = self.i.lock();
            if st.serve.is_some() { return Err(Error::Invalid("another node is being updated".into())); }
            st.serve = Some(Serve { node: id, path: path.clone(), data: Arc::new(data), high: 0, last_read: None, eof: None });
        }
        let r = self.serve(id, &path, size, progress);
        self.i.lock().serve = None;
        r?;
        if let Some(e) = self.i.lock().nodes.get_mut(&id) { e.info = None; e.asked = 0; }
        self.info(id)
    }
    fn serve(&self, id: u8, path: &str, size: usize, progress: Progress) -> Result<()> {
        let started = Instant::now();
        let source_node_id = self.i.lock().self_id;
        let req = dc::BeginFirmwareUpdateRequest { source_node_id, path: path.into() }.encode();
        let reading = || self.i.lock().serve.as_ref().is_some_and(|s| s.last_read.is_some());
        match self.i.call(id, dc::BEGIN_FIRMWARE_UPDATE, &req, Duration::from_secs(1), 3) {
            Ok(r) => { let r = dc::BeginFirmwareUpdateResponse::decode(&r).ok_or_else(|| bad(id))?;
                if r.error != dc::UPDATE_OK && r.error != dc::UPDATE_IN_PROGRESS { return Err(Error::Rejected { what: format!("node {id}: firmware update"), result: if r.error == dc::UPDATE_INVALID_MODE { "not possible now" } else { "refused" }, reason: r.message }); } }
            // Some nodes restart into their bootloader before answering.
            Err(_) if reading() => {}
            Err(e) => return Err(e),
        }
        let mut advanced = (0, Instant::now());
        let eof = loop {
            std::thread::sleep(Duration::from_millis(100));
            let (high, last, eof) = self.i.lock().serve.as_ref().map(|s| (s.high, s.last_read, s.eof)).unwrap_or((0, None, None));
            if !progress(high as u64, size as u64) { return Err(Error::Cancelled); }
            if let Some(t) = eof { break t; }
            if high > advanced.0 { advanced = (high, Instant::now()); }
            // A node that keeps asking for the same part is not getting it.
            if high > 0 && advanced.1.elapsed() > Duration::from_secs(30) { return Err(Error::Timeout(format!("node {id} has not moved past {high} of {size} bytes; too much is lost on the way. Use a faster link to the autopilot (USB)"))); }
            match last {
                None if started.elapsed() > Duration::from_secs(20) => return Err(Error::Timeout(format!("node {id} accepted the update but never asked for the file"))),
                Some(t) if t.elapsed() > Duration::from_secs(20) => return Err(Error::Timeout(format!("node {id} stopped reading the file at {high} of {size} bytes"))),
                _ => {}
            }
        };
        // All sent. The bootloader checks and starts the new program.
        loop {
            std::thread::sleep(Duration::from_millis(100));
            let back = self.i.lock().nodes.get(&id).is_some_and(|e| e.seen > eof + Duration::from_secs(1) && e.status.mode == MODE_OPERATIONAL);
            if back { return Ok(()); }
            if eof.elapsed() > Duration::from_secs(60) { return Err(Error::Timeout(format!("all data was sent, but node {id} has not reported that it is running again; if it stays in its bootloader, the file was not right for it"))); }
            if !progress(size as u64, size as u64) { return Err(Error::Cancelled); }
        }
    }
}

fn node(id: u8, e: &Entry) -> Node { let age = e.seen.elapsed(); Node { id, status: e.status, info: e.info.clone(), age: age.as_secs_f32(), online: age < OFFLINE_AFTER, restarts: e.restarts } }
fn param(index: u16, r: dc::GetSetResponse) -> NodeParam { NodeParam { index, name: r.name, value: r.value, default: r.default, min: r.min, max: r.max } }
fn bad(id: u8) -> Error { Error::Invalid(format!("node {id} sent an answer that cannot be read")) }
fn check_name(n: &str) -> Result<&str> { if n.is_empty() || n.len() > 92 || !n.is_ascii() { Err(Error::Invalid(format!("'{n}' is not a parameter name"))) } else { Ok(n) } }

/// A value as text; empty for `Empty`.
pub fn value_text(v: &Value) -> String {
    match v { Value::Empty => String::new(), Value::Int(i) => i.to_string(), Value::Real(r) => crate::params::format_value(*r), Value::Bool(b) => (*b as u8).to_string(), Value::Str(s) => s.clone() }
}
fn number(v: &Value) -> Option<f64> { match v { Value::Int(i) => Some(*i as f64), Value::Real(r) => Some(*r as f64), _ => None } }

/// Read text as a value of the parameter's type, within its range.
pub fn parse_value(p: &NodeParam, text: &str) -> Result<Value> {
    let t = text.trim(); let no = |what: &str| Error::Invalid(format!("{}: '{t}' is not {what}", p.name));
    let v = match p.value {
        Value::Int(_) => Value::Int(t.parse().map_err(|_| no("a whole number"))?),
        Value::Real(_) => Value::Real(t.replace(',', ".").parse::<f32>().ok().filter(|v| v.is_finite()).ok_or_else(|| no("a number"))?),
        Value::Bool(_) => Value::Bool(match t.to_ascii_lowercase().as_str() { "1" | "true" | "on" | "yes" => true, "0" | "false" | "off" | "no" => false, _ => return Err(no("0 or 1")) }),
        Value::Str(_) => { if text.len() > 128 { return Err(Error::Invalid(format!("{}: text of at most 128 bytes", p.name))); } Value::Str(text.into()) }
        Value::Empty => return Err(Error::Invalid(format!("{}: the node gives no type for it", p.name))),
    };
    if let (Some(x), Some(min), Some(max)) = (number(&v), number(&p.min), number(&p.max)) {
        if min < max && (x < min || x > max) { return Err(Error::Invalid(format!("{}: {t} is outside {} to {}", p.name, value_text(&p.min), value_text(&p.max)))); }
    }
    Ok(v)
}

/// The board a firmware image was built for, from the descriptor ArduPilot puts in it.
pub fn firmware_board(data: &[u8]) -> Option<u16> {
    for (sig, at) in [([0x40u8, 0xa2, 0xe4, 0xf1, 0x64, 0x68, 0x91, 0x06], 26usize), ([0x41, 0xa3, 0xe5, 0xf2, 0x65, 0x69, 0x92, 0x07], 102)] {
        if let Some(p) = data.windows(8).position(|w| w == sig) { let b = data.get(p + at..p + at + 2)?; return Some(u16::from_le_bytes([b[0], b[1]])); }
    }
    None
}
/// Refuse files that are plainly not a firmware image, or are for another board.
pub fn check_firmware(data: &[u8], info: Option<&NodeInfo>) -> Result<()> {
    let wrong = |w: &str| Err(Error::Invalid(w.into()));
    if data.is_empty() { return wrong("the firmware file is empty"); }
    if data.len() > MAX_FIRMWARE { return wrong("the file is larger than any node firmware"); }
    if data.starts_with(b"{") { return wrong("this is an .apj file; CAN nodes need the .bin file"); }
    if data.starts_with(b":1") || data.starts_with(b":0") { return wrong("this is a .hex file; CAN nodes need the .bin file"); }
    if data.starts_with(b"\x7fELF") || data.starts_with(b"PK\x03\x04") || data.starts_with(&[0x1f, 0x8b]) { return wrong("this is not a .bin firmware file"); }
    if let (Some(b), Some(i)) = (firmware_board(data), info) {
        let have = u16::from_be_bytes([i.hw_major, i.hw_minor]);
        // Only ArduPilot's own naming says that the hardware version is the board number.
        if have != 0 && have != b && i.name.starts_with("org.ardupilot.") { return Err(Error::Invalid(format!("this firmware is for board {b}, but the node is board {have} ({})", i.name))); }
    }
    Ok(())
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> { self.st.lock().unwrap_or_else(|e| e.into_inner()) }
    fn changed(&self) { self.generation.fetch_add(1, Relaxed); }
    fn guard(&self) -> Result<()> {
        let s = self.v.state()?;
        if s.armed { return Err(Error::Invalid("the vehicle is armed. Disarm it before changing a CAN device.".into())); }
        if s.heartbeat_age > 5.0 { return Err(Error::Invalid("nothing heard from the vehicle for some seconds, so it is not known whether it is armed".into())); }
        Ok(())
    }
    fn send_filter(&self, ids: &[u16]) {
        let mut p = [0u8; 37];
        for (i, v) in ids.iter().take(16).enumerate() { p[i * 2..i * 2 + 2].copy_from_slice(&v.to_le_bytes()); }
        // operation 0 is "replace"; an empty list removes the filter.
        p[32] = self.v.id.sys; p[33] = self.v.id.comp; p[34] = self.bus; p[36] = ids.len().min(16) as u8;
        self.v.hub.send_raw(self.v.id.sys, CAN_FILTER_MODIFY, &p);
    }
    fn send_frames(&self, frames: &[dc::Frame]) {
        let _keep_together = self.tx.lock().unwrap_or_else(|e| e.into_inner());
        for (i, f) in frames.iter().enumerate() {
            let mut p = [0u8; 16];
            p[..4].copy_from_slice(&(f.id | EFF).to_le_bytes()); p[4] = self.v.id.sys; p[5] = self.v.id.comp; p[6] = self.bus - 1; p[7] = f.data.len() as u8; p[8..8 + f.data.len()].copy_from_slice(&f.data);
            self.v.hub.send_raw(self.v.id.sys, CAN_FRAME, &p);
            // ArduPilot buffers only about 20 frames.
            if i % 4 == 3 { std::thread::sleep(Duration::from_millis(1)); }
        }
    }
    /// One service request, repeated until answered.
    fn call(&self, node: u8, t: dc::DataType, payload: &[u8], wait: Duration, tries: u32) -> Result<Vec<u8>> {
        if !(1..=127).contains(&node) { return Err(Error::Invalid(format!("{node} is not a node number (1 to 127)"))); }
        let (tx, rx) = channel(); let mut keys = vec![]; let mut out = Err(Error::Invalid(format!("node {node} did not answer the {} request", t.name)));
        for _ in 0..tries {
            let (tid, source) = {
                let mut st = self.lock();
                // A new number each try: nodes drop a repeat of the last one.
                let n = st.tids.entry((node, t.id, true)).or_insert_with(|| crate::now_us() as u8 & 31); *n = (*n + 1) & 31; let tid = *n;
                st.pending.insert((node, t.id, tid), tx.clone()); keys.push((node, t.id, tid)); (tid, st.self_id)
            };
            self.send_frames(&dc::encode_transfer(dc::CanId::Service { priority: 24, type_id: t.id as u8, request: true, dest: node, source }, t.signature, tid, payload));
            match rx.recv_timeout(wait) { Ok(r) => { out = Ok(r); break; } Err(RecvTimeoutError::Timeout) => {} Err(RecvTimeoutError::Disconnected) => break }
            if self.stop.load(Relaxed) { break; }
        }
        let mut st = self.lock(); for k in keys { st.pending.remove(&k); }
        out
    }
    fn got_info(&self, id: u8, info: NodeInfo) {
        if let Some(e) = self.lock().nodes.get_mut(&id) { if e.info.as_ref() != Some(&info) { e.info = Some(info); self.changed(); } }
    }

    fn run(&self, rx: Receiver<Arc<Frame>>) {
        let mut join = dc::Reassembler::default(); let mut last = Instant::now() - Duration::from_secs(1);
        while !self.stop.load(Relaxed) {
            match rx.recv_timeout(Duration::from_millis(100)) { Ok(f) => self.receive(&f, &mut join), Err(RecvTimeoutError::Timeout) => {} Err(RecvTimeoutError::Disconnected) => break }
            if last.elapsed() < Duration::from_secs(1) { continue; }
            last = Instant::now();
            let id = self.v.id;
            self.v.hub.send_raw(id.sys, 76, &command_long(id, MAV_CMD_CAN_FORWARD, [self.bus as f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 0));
            // The autopilot forgets the filter when it restarts.
            self.send_filter(if self.show_all.load(Relaxed) { &[] } else { &WANTED });
            join.expire(Instant::now());
            // Ask new nodes who they are, without waiting here for the answer.
            let ask: Vec<(u8, u8, u8)> = {
                let mut st = self.lock(); let source = st.self_id; let mut ask = vec![]; let busy = st.serve.as_ref().map(|s| s.node);
                for (n, e) in st.nodes.iter_mut() { if e.info.is_none() && e.asked < 15 && e.seen.elapsed() < OFFLINE_AFTER && busy != Some(*n) { e.asked += 1; ask.push((*n, (e.asked as u8 ^ crate::now_us() as u8) & 31, source)); } }
                ask
            };
            for (dest, tid, source) in ask { self.send_frames(&dc::encode_transfer(dc::CanId::Service { priority: 30, type_id: dc::GET_NODE_INFO.id as u8, request: true, dest, source }, dc::GET_NODE_INFO.signature, tid, &[])); }
            // A node going offline is a change too.
            if self.lock().nodes.values().any(|e| (OFFLINE_AFTER..OFFLINE_AFTER + Duration::from_millis(1100)).contains(&e.seen.elapsed())) { self.changed(); }
        }
        self.send_filter(&[]);
        self.v.hub.send_raw(self.v.id.sys, 76, &command_long(self.v.id, MAV_CMD_CAN_FORWARD, [0.0; 7], 0));
    }

    fn receive(&self, f: &Frame, join: &mut dc::Reassembler) {
        // CAN_FRAME: id u32, target system, target component, bus, length, data.
        let (raw, len, max) = (f.u32(0), f.u8(7) as usize, if f.msgid == CANFD_FRAME { 64 } else { 8 });
        if f.comp != self.v.id.comp || f.u8(6) != self.bus - 1 || raw & EFF == 0 || raw & 0x6000_0000 != 0 || len == 0 || len > max { return; }
        let data: Vec<u8> = (0..len).map(|i| f.u8(8 + i)).collect();
        let can = dc::CanId::decode(raw & 0x1fff_ffff);
        {
            let mut st = self.lock(); st.frames += 1;
            if let dc::CanId::Anonymous { .. } = can { st.asking = Some(Instant::now()); }
            else if st.traffic.len() < 2048 || st.traffic.contains_key(&(can.source(), can.is_service(), can.type_id())) {
                let t = st.traffic.entry((can.source(), can.is_service(), can.type_id())).or_default(); t.1 += 1; t.2 += len as u64; if data[len - 1] & 0x40 != 0 { t.0 += 1; }
            }
        }
        let Some(t) = join.push(raw & 0x1fff_ffff, &data, f.msgid == CANFD_FRAME, Instant::now()) else { return };
        match t.id {
            dc::CanId::Message { type_id, source, .. } if type_id == dc::NODE_STATUS.id => {
                let Some(status) = NodeStatus::decode(&t.payload) else { return };
                let mut st = self.lock();
                // We never send a status, so one from our number is another tool: move out of its way.
                if source >= 100 { st.taken.insert(source); }
                if source == st.self_id { if let Some(free) = (100..=OUR_ID).rev().find(|i| !st.taken.contains(i)) { st.self_id = free; } }
                let e = st.nodes.entry(source).or_insert_with(|| { self.changed(); Entry { status, info: None, seen: Instant::now(), restarts: 0, asked: 0 } });
                if status.uptime_sec < e.status.uptime_sec { e.restarts += 1; e.info = None; e.asked = 0; }
                if (status.health, status.mode, status.vendor_code) != (e.status.health, e.status.mode, e.status.vendor_code) || e.seen.elapsed() >= OFFLINE_AFTER { self.changed(); }
                e.status = status; e.seen = Instant::now();
            }
            dc::CanId::Service { type_id, request: false, dest, source, .. } => {
                let tx = { let st = self.lock(); if dest != st.self_id { return; } st.pending.get(&(source, type_id as u16, t.transfer_id)).cloned() };
                if type_id as u16 == dc::GET_NODE_INFO.id { if let Some(i) = NodeInfo::decode(&t.payload) { self.got_info(source, i); } }
                if let Some(tx) = tx { let _ = tx.send(t.payload); }
            }
            dc::CanId::Service { type_id, request: true, dest, source, priority } => {
                if dest != self.lock().self_id { return; }
                let Some((t_type, reply)) = self.file_request(type_id as u16, source, &t.payload) else { return };
                self.send_frames(&dc::encode_transfer(dc::CanId::Service { priority, type_id, request: false, dest: source, source: dest }, t_type.signature, t.transfer_id, &reply));
            }
            _ => {}
        }
    }
    /// file.Read and file.GetInfo, only for the node being updated and only for its firmware.
    fn file_request(&self, type_id: u16, from: u8, payload: &[u8]) -> Option<(dc::DataType, Vec<u8>)> {
        let mut st = self.lock();
        if type_id == dc::FILE_READ.id {
            let q = dc::ReadRequest::decode(payload)?;
            let Some(s) = st.serve.as_mut().filter(|s| s.node == from && s.path == q.path) else { return Some((dc::FILE_READ, dc::ReadResponse { error: dc::FILE_NOT_FOUND, data: vec![] }.encode())) };
            let at = q.offset.min(s.data.len() as u64) as usize; let end = (at + dc::FILE_CHUNK).min(s.data.len());
            s.high = s.high.max(end); s.last_read = Some(Instant::now()); if end - at < dc::FILE_CHUNK { s.eof.get_or_insert_with(Instant::now); }
            Some((dc::FILE_READ, dc::ReadResponse { error: dc::FILE_OK, data: s.data[at..end].to_vec() }.encode()))
        } else if type_id == dc::FILE_GET_INFO.id {
            let path = dc::decode_get_info_request(payload)?;
            let r = match st.serve.as_ref().filter(|s| s.node == from && s.path == path) { Some(s) => dc::GetInfoResponse { size: s.data.len() as u64, error: dc::FILE_OK, entry_type: 9 }, None => dc::GetInfoResponse { size: 0, error: dc::FILE_NOT_FOUND, entry_type: 0 } };
            Some((dc::FILE_GET_INFO, r.encode()))
        } else { None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn p(value: Value, min: Value, max: Value) -> NodeParam { NodeParam { index: 0, name: "P".into(), value, default: Value::Empty, min, max } }
    #[test]
    fn values_from_text() {
        let i = p(Value::Int(1), Value::Int(0), Value::Int(10));
        assert_eq!(parse_value(&i, " 7 "), Ok(Value::Int(7))); for t in ["11", "-1", "1.5", "x", ""] { assert!(parse_value(&i, t).is_err(), "{t}"); }
        assert_eq!(parse_value(&p(Value::Real(0.0), Value::Empty, Value::Empty), "0,25"), Ok(Value::Real(0.25)));
        assert!(parse_value(&p(Value::Real(0.0), Value::Empty, Value::Empty), "nan").is_err());
        assert_eq!(parse_value(&p(Value::Bool(false), Value::Empty, Value::Empty), "on"), Ok(Value::Bool(true)));
        assert_eq!(parse_value(&p(Value::Str("a".into()), Value::Empty, Value::Empty), "b c"), Ok(Value::Str("b c".into())));
        assert!(parse_value(&p(Value::Empty, Value::Empty, Value::Empty), "1").is_err());
    }
    #[test]
    fn firmware_files() {
        let mut d = vec![0u8; 200]; d[40..48].copy_from_slice(&[0x40, 0xa2, 0xe4, 0xf1, 0x64, 0x68, 0x91, 0x06]); d[66..68].copy_from_slice(&1069u16.to_le_bytes());
        assert_eq!(firmware_board(&d), Some(1069)); assert_eq!(firmware_board(&d[..67]), None);
        let mut i = NodeInfo { hw_major: 4, hw_minor: 45, name: "org.ardupilot.f303".into(), ..Default::default() }; assert_eq!(check_firmware(&d, Some(&i)), Ok(()));
        i.hw_minor = 46; assert!(check_firmware(&d, Some(&i)).unwrap_err().to_string().contains("1069"));
        i.name = "com.other.node".into(); assert_eq!(check_firmware(&d, Some(&i)), Ok(()));
        for bad in [&b""[..], b"{\"magic\":1}", b":10000000", b"\x7fELF\x01"] { assert!(check_firmware(bad, None).is_err()); }
    }
}
