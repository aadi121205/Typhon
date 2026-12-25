//! The CAN tunnel against a pretend autopilot on UDP with pretend DroneCAN nodes behind it.
use std::collections::VecDeque;
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use typhon_core::can::{Can, Value, MODE_OPERATIONAL, MODE_SOFTWARE_UPDATE};
use typhon_core::frame::{self, Decoder};
use typhon_core::{Error, Hub, Vehicle};
use typhon_dronecan as dc;

#[derive(Clone)]
struct Param { name: &'static str, value: Value, default: Value, min: Value, max: Value }
struct Update { server: u8, path: String, got: Vec<u8>, tid: u8, asked: Instant, done: Option<Instant> }
struct Node {
    id: u8, name: &'static str, board: u16, booted: Instant, silent: bool, params: Vec<Param>, saved: u32, restarts: u32, update: Option<Update>, flashed: Vec<u8>,
    join: dc::Reassembler, sent_status: Instant, last_tid: Vec<(u16, u8)>,
}
impl Node {
    fn new(id: u8, name: &'static str) -> Self {
        let int = |name, v: i64, min: i64, max: i64| Param { name, value: Value::Int(v), default: Value::Int(v), min: Value::Int(min), max: Value::Int(max) };
        let mut params = vec![int("CAN_NODE", id as i64, 0, 127), int("GPS_TYPE", 1, 0, 25), Param { name: "COMPASS_SCALE", value: Value::Real(1.0), default: Value::Real(1.0), min: Value::Real(0.5), max: Value::Real(1.5) }];
        params.push(Param { name: "LABEL", value: Value::Str("front".into()), default: Value::Str("".into()), min: Value::Empty, max: Value::Empty });
        Node { id, name, board: 1069, booted: Instant::now(), silent: false, params, saved: 0, restarts: 0, update: None, flashed: vec![], join: Default::default(), sent_status: Instant::now() - Duration::from_secs(1), last_tid: vec![] }
    }
    fn status(&self) -> dc::NodeStatus { dc::NodeStatus { uptime_sec: 100 + self.booted.elapsed().as_secs() as u32 - if self.restarts > 0 { 100 } else { 0 }, mode: if self.update.is_some() { MODE_SOFTWARE_UPDATE } else { MODE_OPERATIONAL }, vendor_code: 0x2a, ..Default::default() } }
    fn reply(&self, t: dc::DataType, to: u8, tid: u8, payload: &[u8]) -> Vec<dc::Frame> { dc::encode_transfer(dc::CanId::Service { priority: 24, type_id: t.id as u8, request: false, dest: to, source: self.id }, t.signature, tid, payload) }
    fn request(&self, t: dc::DataType, to: u8, tid: u8, payload: &[u8]) -> Vec<dc::Frame> { dc::encode_transfer(dc::CanId::Service { priority: 24, type_id: t.id as u8, request: true, dest: to, source: self.id }, t.signature, tid, payload) }
    fn read_next(&mut self) -> Vec<dc::Frame> {
        let Some(u) = self.update.as_mut() else { return vec![] }; u.asked = Instant::now(); u.tid = (u.tid + 1) & 31;
        let (server, tid, q) = (u.server, u.tid, dc::ReadRequest { offset: u.got.len() as u64, path: u.path.clone() });
        self.request(dc::FILE_READ, server, tid, &q.encode())
    }
    fn tick(&mut self) -> Vec<dc::Frame> {
        if self.silent { return vec![]; }
        let mut out = vec![];
        if let Some(t) = self.update.as_ref().and_then(|u| u.done) { if t.elapsed() > Duration::from_millis(600) { self.flashed = self.update.take().map(|u| u.got).unwrap_or_default(); self.booted = Instant::now(); self.restarts += 1; } }
        if self.sent_status.elapsed() > Duration::from_millis(200) { self.sent_status = Instant::now(); out.extend(dc::encode_transfer(dc::CanId::Message { priority: 16, type_id: 341, source: self.id }, dc::NODE_STATUS.signature, 0, &self.status().encode())); }
        if self.update.as_ref().is_some_and(|u| u.done.is_none() && u.asked.elapsed() > Duration::from_millis(250)) { out.extend(self.read_next()); }
        out
    }
    fn receive(&mut self, f: &dc::Frame) -> Vec<dc::Frame> {
        if self.silent { return vec![]; }
        let dc::CanId::Service { type_id, request, dest, source, .. } = dc::CanId::decode(f.id) else { return vec![] };
        if dest != self.id { return vec![]; }
        let Some(t) = self.join.push(f.id, &f.data, false, Instant::now()) else { return vec![] };
        let ty = type_id as u16;
        if !request {
            let Some(u) = self.update.as_mut().filter(|u| u.done.is_none() && ty == dc::FILE_READ.id && t.transfer_id == u.tid) else { return vec![] };
            let r = dc::ReadResponse::decode(&t.payload).unwrap(); if r.error != dc::FILE_OK { self.update = None; return vec![]; }
            u.got.extend_from_slice(&r.data);
            if r.data.len() < 256 { u.done = Some(Instant::now()); return vec![]; }
            return self.read_next();
        }
        // Like real nodes: a repeated transfer number is ignored.
        match self.last_tid.iter_mut().find(|x| x.0 == ty) { Some(x) if x.1 == t.transfer_id => return vec![], Some(x) => x.1 = t.transfer_id, None => self.last_tid.push((ty, t.transfer_id)) }
        let (tid, p) = (t.transfer_id, &t.payload[..]);
        match ty {
            1 => { let mut i = dc::NodeInfo { status: self.status(), sw_major: 1, sw_minor: 2 + self.restarts as u8, sw_flags: 1, vcs_commit: 0xabc, hw_major: (self.board >> 8) as u8, hw_minor: self.board as u8, name: self.name.into(), ..Default::default() }; i.unique_id[15] = self.id; self.reply(dc::GET_NODE_INFO, source, tid, &i.encode()) }
            11 => {
                let q = dc::GetSetRequest::decode(p).unwrap();
                let at = if q.name.is_empty() { Some(q.index as usize).filter(|i| *i < self.params.len()) } else { self.params.iter().position(|x| x.name == q.name) };
                let r = match at { Some(i) => { let x = &mut self.params[i]; if q.value != Value::Empty { x.value = q.value; } dc::GetSetResponse { value: x.value.clone(), default: x.default.clone(), min: x.min.clone(), max: x.max.clone(), name: x.name.into() } } None => Default::default() };
                self.reply(dc::GET_SET, source, tid, &r.encode())
            }
            10 => { let q = dc::ExecuteOpcodeRequest::decode(p).unwrap(); if q.opcode == dc::OPCODE_SAVE { self.saved += 1; } else { for x in &mut self.params { x.value = x.default.clone(); } } self.reply(dc::EXECUTE_OPCODE, source, tid, &dc::ExecuteOpcodeResponse { argument: 0, ok: true }.encode()) }
            5 => { let ok = dc::decode_restart_request(p) == Some(dc::RESTART_MAGIC); if ok { self.booted = Instant::now(); self.restarts += 1; } self.reply(dc::RESTART_NODE, source, tid, &dc::encode_restart_response(ok)) }
            40 => {
                let q = dc::BeginFirmwareUpdateRequest::decode(p).unwrap();
                let busy = self.update.is_some(); if !busy { self.update = Some(Update { server: q.source_node_id, path: q.path, got: vec![], tid: 0, asked: Instant::now() - Duration::from_secs(1), done: None }); }
                self.reply(dc::BEGIN_FIRMWARE_UPDATE, source, tid, &dc::BeginFirmwareUpdateResponse { error: if busy { dc::UPDATE_IN_PROGRESS } else { 0 }, message: String::new() }.encode())
            }
            _ => vec![],
        }
    }
}

#[derive(Default)]
struct World { nodes: Vec<Node>, armed: bool, lose_every: u32, count: u32, forward: Option<f32>, filter: Vec<u16>, other_tool: bool }
impl World {
    fn lost(&mut self) -> bool { self.count += 1; self.lose_every > 0 && self.count.is_multiple_of(self.lose_every) }
}

struct Sim { world: Arc<Mutex<World>>, stop: Arc<AtomicBool>, _hub: Hub, v: Vehicle }
impl Drop for Sim { fn drop(&mut self) { self.stop.store(true, Relaxed); } }

fn sim(nodes: Vec<Node>) -> Sim {
    let sock = UdpSocket::bind("127.0.0.1:0").unwrap(); let port = sock.local_addr().unwrap().port(); sock.set_read_timeout(Some(Duration::from_millis(5))).unwrap();
    let world = Arc::new(Mutex::new(World { nodes, ..Default::default() })); let stop = Arc::new(AtomicBool::new(false));
    let (w, s) = (world.clone(), stop.clone());
    std::thread::spawn(move || {
        let mut dec = Decoder::default(); let mut peer = None; let mut buf = [0u8; 2048]; let mut seq = 0u8; let mut beat = Instant::now() - Duration::from_secs(1); let mut bus: VecDeque<dc::Frame> = Default::default(); let mut tool = Instant::now();
        while !s.load(Relaxed) {
            if let Ok((n, a)) = sock.recv_from(&mut buf) { peer = Some(a); dec.push(&buf[..n]); }
            let Some(peer) = peer else { continue };
            let mut w = w.lock().unwrap(); let mut out = vec![]; let mut send = |id: u32, p: &[u8], out: &mut Vec<Vec<u8>>| { seq = seq.wrapping_add(1); out.push(frame::encode(seq, 1, 1, id, p, None)); };
            if beat.elapsed() > Duration::from_millis(300) { beat = Instant::now(); send(0, &[0, 0, 0, 0, 2, 3, if w.armed { 0x81 } else { 1 }, 4, 3], &mut out); }
            while let Some(f) = dec.next(0, 0) {
                match f.msgid {
                    76 if f.u16(28) == 32000 => { let p = f.f32(0); w.forward = Some(p); let mut a = [0u8; 10]; a[..2].copy_from_slice(&32000u16.to_le_bytes()); a[2] = if p > 1.0 { 4 } else { 0 }; a[8] = 255; a[9] = 190; send(77, &a, &mut out); }
                    388 => { assert_eq!((f.u8(32), f.u8(34), f.u8(35)), (1, 1, 0)); w.filter = (0..f.u8(36) as usize).map(|i| f.u16(i * 2)).collect(); }
                    386 => {
                        assert_eq!((f.u8(4), f.u8(6)), (1, 0)); assert!(f.u32(0) & 0x8000_0000 != 0, "extended frame flag");
                        if w.lost() { continue; }
                        let c = dc::Frame { id: f.u32(0) & 0x1fff_ffff, data: (0..f.u8(7) as usize).map(|i| f.u8(8 + i)).collect() };
                        for n in &mut w.nodes { bus.extend(n.receive(&c)); }
                    }
                    _ => {}
                }
            }
            for n in &mut w.nodes { bus.extend(n.tick()); }
            if w.other_tool && tool.elapsed() > Duration::from_millis(200) { tool = Instant::now(); bus.extend(dc::encode_transfer(dc::CanId::Message { priority: 16, type_id: 341, source: 127 }, dc::NODE_STATUS.signature, 0, &dc::NodeStatus::default().encode())); }
            while let Some(c) = bus.pop_front() {
                if w.forward.is_none_or(|b| b != 1.0) || w.lost() { continue; }
                let mut p = [0u8; 16]; p[..4].copy_from_slice(&(c.id | 0x8000_0000).to_le_bytes()); p[4] = 255; p[5] = 190; p[7] = c.data.len() as u8; p[8..8 + c.data.len()].copy_from_slice(&c.data);
                send(386, &p, &mut out);
            }
            drop(w);
            for (i, d) in out.iter().enumerate() { let _ = sock.send_to(d, peer); if i % 32 == 31 { std::thread::sleep(Duration::from_millis(1)); } }
        }
    });
    let hub = Hub::new(); hub.connect(format!("udpout:127.0.0.1:{port}").parse().unwrap());
    let v = hub.wait_vehicle(Some(1), Duration::from_secs(5)).expect("no vehicle");
    Sim { world, stop, _hub: hub, v }
}
fn two() -> Sim { sim(vec![Node::new(42, "org.ardupilot.f303-gps"), Node::new(43, "org.ardupilot.esc")]) }
fn open(s: &Sim) -> Can { let c = Can::open(&s.v, 1).unwrap(); let n = c.discover(Duration::from_secs(4)); assert_eq!(n.len(), s.world.lock().unwrap().nodes.len(), "{n:?}"); c }
fn until(what: &str, mut f: impl FnMut() -> bool) { let end = Instant::now() + Duration::from_secs(8); while !f() { assert!(Instant::now() < end, "timed out: {what}"); std::thread::sleep(Duration::from_millis(50)); } }
fn image(n: usize, board: u16) -> Vec<u8> { let mut d: Vec<u8> = (0..n).map(|i| (i * 7 % 251) as u8).collect(); d[100..108].copy_from_slice(&[0x40, 0xa2, 0xe4, 0xf1, 0x64, 0x68, 0x91, 0x06]); d[126..128].copy_from_slice(&board.to_le_bytes()); d }

#[test]
fn list_read_and_change() {
    let s = two(); let c = open(&s);
    let n = c.node(42).unwrap(); assert!(n.online && n.status.vendor_code == 0x2a && n.status.mode == MODE_OPERATIONAL);
    let i = n.info.unwrap(); assert_eq!((i.name.as_str(), i.hw_major, i.hw_minor, i.sw_major, i.unique_id[15]), ("org.ardupilot.f303-gps", 4, 45, 1, 42));
    until("filter", || s.world.lock().unwrap().filter.contains(&341));
    let p = c.params(42, &mut |_, _| true).unwrap(); assert_eq!(p.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["CAN_NODE", "GPS_TYPE", "COMPASS_SCALE", "LABEL"]); assert_eq!(p[2].max, Value::Real(1.5));
    assert_eq!(c.set_param(42, "GPS_TYPE", "2").unwrap().value, Value::Int(2));
    assert_eq!(c.set_param(42, "COMPASS_SCALE", "1.25").unwrap().value, Value::Real(1.25));
    assert_eq!(c.set_param(42, "LABEL", "rear left mast").unwrap().value, Value::Str("rear left mast".into()));
    assert!(matches!(c.set_param(42, "GPS_TYPE", "26"), Err(Error::Invalid(_))));
    assert!(c.set_param(42, "NOPE", "1").unwrap_err().to_string().contains("no parameter NOPE"));
    c.save(42).unwrap(); assert_eq!(s.world.lock().unwrap().nodes[0].saved, 1);
    c.erase(42).unwrap(); assert_eq!(c.get_param(42, "GPS_TYPE").unwrap().value, Value::Int(1));
    c.restart(42).unwrap(); until("restart seen", || c.node(42).is_some_and(|n| n.restarts == 1 && n.info.is_some_and(|i| i.sw_minor == 3)));
    assert!(matches!(c.params(42, &mut |n, _| n < 2), Err(Error::Cancelled)));
    assert!(c.traffic().iter().any(|t| t.source == 42 && t.name == Some("NodeStatus") && t.transfers > 0));
    drop(c); until("stop asked", || { let w = s.world.lock().unwrap(); w.forward == Some(0.0) && w.filter.is_empty() });
    assert!(Can::open(&s.v, 2).err().unwrap().to_string().contains("CAN_P2_DRIVER"));
    assert!(Can::open(&s.v, 0).is_err());
}

#[test]
fn lost_frames_are_asked_for_again() {
    let s = two(); let c = open(&s);
    s.world.lock().unwrap().lose_every = 23;
    for _ in 0..3 {
        assert_eq!(c.params(43, &mut |_, _| true).unwrap().len(), 4);
        assert_eq!(c.set_param(43, "GPS_TYPE", "5").unwrap().value, Value::Int(5));
    }
    // Firmware too: lost read requests and answers are repeated by the node. One answer is about 38 frames.
    s.world.lock().unwrap().lose_every = 89;
    let fw = image(3000, 1069); c.update_firmware(43, fw.clone(), &mut |_, _| true).unwrap();
    assert_eq!(s.world.lock().unwrap().nodes[1].flashed, fw);
}

#[test]
fn a_node_that_disappears() {
    let s = two(); let c = open(&s);
    let g = c.generation(); s.world.lock().unwrap().nodes[1].silent = true;
    until("offline", || c.node(43).is_some_and(|n| !n.online));
    assert!(c.node(42).unwrap().online); std::thread::sleep(Duration::from_millis(1200)); assert_ne!(c.generation(), g);
    assert!(c.params(43, &mut |_, _| true).unwrap_err().to_string().contains("node 43 did not answer"));
    assert!(c.update_firmware(43, image(1000, 1069), &mut |_, _| true).unwrap_err().to_string().contains("not on the bus"));
}

#[test]
fn nothing_changes_while_armed() {
    let s = two(); let c = open(&s);
    s.world.lock().unwrap().armed = true; until("armed", || s.v.state().is_ok_and(|x| x.armed));
    let p = c.get_param(42, "GPS_TYPE").unwrap();
    for r in [c.set_value(42, &p, Value::Int(3)).map(|_| ()), c.save(42), c.erase(42), c.restart(42), c.update_firmware(42, image(1000, 1069), &mut |_, _| true).map(|_| ())] { assert!(r.unwrap_err().to_string().contains("armed")); }
    let w = s.world.lock().unwrap(); assert_eq!((w.nodes[0].saved, w.nodes[0].restarts), (0, 0)); assert!(w.nodes[0].update.is_none() && w.nodes[0].params[1].value == Value::Int(1));
}

#[test]
fn firmware_update_and_cancel() {
    let s = two(); let c = open(&s);
    assert!(c.update_firmware(42, image(2000, 9), &mut |_, _| true).unwrap_err().to_string().contains("board 9"));
    assert!(s.world.lock().unwrap().nodes[0].update.is_none());
    // Stopped by the user: the node gets an error for its next read and gives up.
    let r = c.update_firmware(42, image(200_000, 1069), &mut |at, _| at < 2000); assert_eq!(r, Err(Error::Cancelled));
    until("node gave up", || s.world.lock().unwrap().nodes[0].update.is_none() && s.world.lock().unwrap().nodes[0].flashed.is_empty());
    // A size that is a multiple of 256 ends with an empty read.
    let fw = image(5120, 1069); let mut seen = (0, 0);
    let info = c.update_firmware(42, fw.clone(), &mut |a, b| { seen = (a, b); true }).unwrap();
    assert_eq!((seen, info.sw_minor), ((5120, 5120), 3));
    assert_eq!(s.world.lock().unwrap().nodes[0].flashed, fw);
}

#[test]
fn another_tool_has_our_number() {
    let s = two(); s.world.lock().unwrap().other_tool = true;
    let c = Can::open(&s.v, 1).unwrap(); c.discover(Duration::from_secs(3));
    until("other tool seen", || c.node(127).is_some());
    assert_eq!(c.get_param(42, "GPS_TYPE").unwrap().value, Value::Int(1));
    // The node answers whoever asked: only a different number of ours gets through after the collision.
    c.update_firmware(42, image(600, 1069), &mut |_, _| true).unwrap();
}
