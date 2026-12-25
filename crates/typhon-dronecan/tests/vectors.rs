//! Frames made by pydronecan, the reference implementation: decoded, checked field by field, and encoded again.
use std::time::{Duration, Instant};
use typhon_dronecan::*;

const VECTORS: &[(&str, &str)] = &[
    ("status", "1e01552a:040302019defbec3"),
    ("info_req", "1e01aaff:c3"),
    ("info_res", "1e017faa:61fa4d0000000083 1e017faa:0000010703cdab23 1e017faa:3412887766554403 1e017faa:3322110421010223 1e017faa:0304050607080903 1e017faa:0a0b0c0d0e0f1023 1e017faa:006f72672e617203 1e017faa:647570696c6f7423 1e017faa:2e746573745f6e03 1e017faa:6f646563"),
    ("getset_req_idx", "1e0baaff:2c08c3"),
    ("getset_req_int", "1e0baaff:87be0001fbffff83 1e0baaff:ffffffffff475023 1e0baaff:535f5459504543"),
    ("getset_req_real", "1e0baaff:00020000c03f58c3"),
    ("getset_req_bool", "1e0baaff:00030142c3"),
    ("getset_req_str", "1e0baaff:15ba000405686583 1e0baaff:6c6c6f5363"),
    ("getset_res_int", "1e0b7faa:046e012a00000083 1e0b7faa:0000000001000023 1e0b7faa:0000000000000103 1e0b7faa:7f00000000000023 1e0b7faa:0001fdffffffff03 1e0b7faa:ffffff43414e5f23 1e0b7faa:4e4f444543"),
    ("getset_res_real", "1e0b7faa:87e302000010c083 1e0b7faa:0002000020410023 1e0b7faa:4741494e43"),
    ("getset_res_str", "1e0b7faa:fcdb040361626383 1e0b7faa:0000004c41424523 1e0b7faa:4c43"),
    ("getset_res_empty", "1e0b7faa:00000000c3"),
    ("exec_req", "1e0aaaff:01000000000000c3"),
    ("exec_res", "1e0a7faa:feffffffffff80c3"),
    ("restart_req", "1e05aaff:1e1b55ceacc3"),
    ("restart_res", "1e057faa:80c3"),
    ("begin_req", "1e28aaff:2e407f6677313283 1e28aaff:33342e62696e63"),
    ("begin_res", "1e287faa:0262757379c3"),
    ("read_req", "1e30ffaa:3de7785634120083 1e30ffaa:6677313233342e23 1e30ffaa:62696e43"),
    ("read_res", "1e302aff:59b0000000010283 1e302aff:0304050607080923 1e302aff:0a0b0c0d0e0f1003 1e302aff:1112131415161723 1e302aff:18191a1b1c1d1e03 1e302aff:1f20212223242523 1e302aff:262743"),
    ("getinfo_req", "1e2dffaa:3792667731323383 1e2dffaa:342e62696e63"),
    ("getinfo_res", "1e2d2aff:38b140e201000083 1e2d2aff:00000963"),
    ("alloc_anon", "1e48d100:01010203040506c1"),
    ("esc", "1e040a2b:b6a4050000002083 1e040a2b:4c00c1b05c20d123 1e040a2b:db8c43"),
    ("fix2", "1e04272c:70f9000000000083 1e04272c:0000000000000023 1e04272c:0000400012b41603 1e04272c:18791e4789b96f23 1e04272c:f009c24207484003 1e04272c:0000000000000023 1e04272c:0000000000472003 1e04272c:40003d63"),
];

fn frames(name: &str) -> Vec<Frame> {
    VECTORS.iter().find(|v| v.0 == name).unwrap().1.split(' ').map(|f| { let (id, data) = f.split_once(':').unwrap(); Frame { id: u32::from_str_radix(id, 16).unwrap(), data: (0..data.len() / 2).map(|i| u8::from_str_radix(&data[i * 2..i * 2 + 2], 16).unwrap()).collect() } }).collect()
}
fn join(f: &[Frame]) -> Option<Transfer> { let mut r = Reassembler::default(); let now = Instant::now(); let mut out = None; for f in f { out = r.push(f.id, &f.data, false, now); } out }
/// Decode the vector, then check that encoding the same payload gives the same frames.
fn take(name: &str, t: DataType, payload: Vec<u8>) -> Transfer {
    let f = frames(name); let got = join(&f).unwrap_or_else(|| panic!("{name}: not reassembled"));
    assert_eq!(got.payload, payload, "{name}: payload");
    assert_eq!(encode_transfer(got.id, t.signature, got.transfer_id, &payload), f, "{name}: frames");
    assert_eq!(got.id.data_type(), Some(t), "{name}: type");
    got
}
fn payload(name: &str) -> Vec<u8> { join(&frames(name)).unwrap().payload }

#[test]
fn messages_match_the_reference() {
    let p = payload("status"); let s = NodeStatus::decode(&p).unwrap();
    assert_eq!(s, NodeStatus { uptime_sec: 0x01020304, health: 2, mode: 3, sub_mode: 5, vendor_code: 0xbeef });
    assert_eq!(take("status", NODE_STATUS, s.encode()).id, CanId::Message { priority: 30, type_id: 341, source: 42 });

    assert_eq!(take("info_req", GET_NODE_INFO, vec![]).id, CanId::Service { priority: 30, type_id: 1, request: true, dest: 42, source: 127 });
    let i = NodeInfo::decode(&payload("info_res")).unwrap();
    assert_eq!((i.status.uptime_sec, i.sw_major, i.sw_minor, i.sw_flags, i.vcs_commit, i.image_crc), (77, 1, 7, 3, 0x1234abcd, 0x1122334455667788));
    assert_eq!((i.hw_major, i.hw_minor, i.unique_id[0], i.unique_id[15], i.certificate.len(), i.name.as_str()), (4, 0x21, 1, 16, 0, "org.ardupilot.test_node"));
    take("info_res", GET_NODE_INFO, i.encode());
}

#[test]
fn parameters_match_the_reference() {
    let req = |n: &str| GetSetRequest::decode(&payload(n)).unwrap();
    for (name, want) in [("getset_req_idx", GetSetRequest { index: 300, value: Value::Empty, name: String::new() }), ("getset_req_int", GetSetRequest { index: 0, value: Value::Int(-5), name: "GPS_TYPE".into() }),
        ("getset_req_real", GetSetRequest { index: 0, value: Value::Real(1.5), name: "X".into() }), ("getset_req_bool", GetSetRequest { index: 0, value: Value::Bool(true), name: "B".into() }), ("getset_req_str", GetSetRequest { index: 0, value: Value::Str("hello".into()), name: "S".into() })] {
        assert_eq!(req(name), want); take(name, GET_SET, want.encode());
    }
    let res = |n: &str| GetSetResponse::decode(&payload(n)).unwrap();
    for (name, want) in [("getset_res_int", GetSetResponse { value: Value::Int(42), default: Value::Int(0), max: Value::Int(127), min: Value::Int(-3), name: "CAN_NODE".into() }),
        ("getset_res_real", GetSetResponse { value: Value::Real(-2.25), max: Value::Real(10.0), name: "GAIN".into(), ..Default::default() }),
        ("getset_res_str", GetSetResponse { value: Value::Str("abc".into()), name: "LABEL".into(), ..Default::default() }), ("getset_res_empty", GetSetResponse::default())] {
        assert_eq!(res(name), want); take(name, GET_SET, want.encode());
    }
    let e = ExecuteOpcodeRequest { opcode: OPCODE_ERASE, argument: 0 }; assert_eq!(ExecuteOpcodeRequest::decode(&payload("exec_req")), Some(e)); take("exec_req", EXECUTE_OPCODE, e.encode());
    let e = ExecuteOpcodeResponse { argument: -2, ok: true }; assert_eq!(ExecuteOpcodeResponse::decode(&payload("exec_res")), Some(e)); take("exec_res", EXECUTE_OPCODE, e.encode());
    assert_eq!(decode_restart_request(&payload("restart_req")), Some(RESTART_MAGIC)); take("restart_req", RESTART_NODE, encode_restart_request());
    assert_eq!(decode_restart_response(&payload("restart_res")), Some(true)); take("restart_res", RESTART_NODE, encode_restart_response(true));
}

#[test]
fn files_and_the_rest_match_the_reference() {
    let b = BeginFirmwareUpdateRequest { source_node_id: 127, path: "fw1234.bin".into() }; assert_eq!(BeginFirmwareUpdateRequest::decode(&payload("begin_req")), Some(b.clone())); take("begin_req", BEGIN_FIRMWARE_UPDATE, b.encode());
    let b = BeginFirmwareUpdateResponse { error: UPDATE_IN_PROGRESS, message: "busy".into() }; assert_eq!(BeginFirmwareUpdateResponse::decode(&payload("begin_res")), Some(b.clone())); take("begin_res", BEGIN_FIRMWARE_UPDATE, b.encode());
    let q = ReadRequest { offset: 0x012345678, path: "fw1234.bin".into() }; assert_eq!(ReadRequest::decode(&payload("read_req")), Some(q.clone())); take("read_req", FILE_READ, q.encode());
    let r = ReadResponse { error: FILE_OK, data: (0..40).collect() }; assert_eq!(ReadResponse::decode(&payload("read_res")), Some(r.clone())); take("read_res", FILE_READ, r.encode());
    assert_eq!(decode_get_info_request(&payload("getinfo_req")).as_deref(), Some("fw1234.bin")); take("getinfo_req", FILE_GET_INFO, encode_get_info_request("fw1234.bin"));
    let g = GetInfoResponse { size: 123456, error: 0, entry_type: 9 }; assert_eq!(GetInfoResponse::decode(&payload("getinfo_res")), Some(g)); take("getinfo_res", FILE_GET_INFO, g.encode());
    let a = join(&frames("alloc_anon")).unwrap(); assert!(matches!(a.id, CanId::Anonymous { discriminator: 0x1234, type_id: 1, .. })); assert_eq!(a.id.encode(), frames("alloc_anon")[0].id);
    assert_eq!(Allocation::decode(&a.payload), Some(Allocation { node_id: 0, first_part: true, unique_id: vec![1, 2, 3, 4, 5, 6] }));
    let e = EscStatus::decode(&payload("esc")).unwrap(); assert_eq!(e, EscStatus { error_count: 5, voltage: 16.5, current: -2.5, temperature: 300.0, rpm: -12000, power_pct: 55, index: 3 }); take("esc", ESC_STATUS, e.encode());
    let f = Fix2::decode(&payload("fix2")).unwrap(); assert!((f.lat + 35.363262).abs() < 1e-7 && (f.lon - 149.165237).abs() < 1e-7, "{f:?}"); assert_eq!((f.alt_msl, f.sats, f.status, f.mode, f.sub_mode), (584.0, 17, 3, 2, 1));
}

struct Rng(u64);
impl Rng { fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 } fn to(&mut self, n: usize) -> usize { (self.next() % n as u64) as usize } }

/// Whatever is lost, repeated or swapped on the way, a transfer arrives whole or not at all.
#[test]
fn damaged_transfers_never_arrive_wrong() {
    let mut rng = Rng(0x5eed); let (mut whole, mut lost) = (0, 0); let now = Instant::now(); let mut r = Reassembler::default();
    for round in 0..4000u32 {
        let payload: Vec<u8> = (0..rng.to(400)).map(|_| rng.next() as u8).collect(); let id = CanId::Service { priority: 16, type_id: GET_SET.id as u8, request: false, dest: 127, source: 1 + (round % 3) as u8 };
        let mut f = encode_transfer(id, GET_SET.signature, (round % 32) as u8, &payload); let damage = rng.to(5);
        match damage { 1 => { f.remove(rng.to(f.len())); } 2 => { let i = rng.to(f.len()); f.insert(i, f[i].clone()); } 3 if f.len() > 1 => { let i = rng.to(f.len() - 1); f.swap(i, i + 1); } 4 => { let i = rng.to(f.len()); let n = f[i].data.len(); if n > 1 { f[i].data[rng.to(n - 1)] ^= 1 << rng.to(8); } } _ => {} }
        let got: Vec<_> = f.iter().filter_map(|f| r.push(f.id, &f.data, false, now)).collect();
        for t in &got { if t.payload.len() > 7 || damage != 4 { assert_eq!(t.payload, payload, "round {round} damage {damage}"); } }
        if damage == 0 { assert_eq!(got.len(), 1, "round {round}"); whole += 1; } else if got.is_empty() { lost += 1; }
    }
    assert!(whole > 500 && lost > 500 && r.pending() <= MAX_SESSIONS);
}

#[test]
fn memory_and_time_are_limited() {
    let mut r = Reassembler::default(); let now = Instant::now();
    // Far more senders than may be half received.
    for source in 1..=127u8 { for type_id in [1u8, 11, 48] { let id = CanId::Service { priority: 1, type_id, request: false, dest: 2, source }.encode(); r.push(id, &[0, 0, 1, 2, 3, 4, 5, 0x80], false, now); } }
    assert_eq!(r.pending(), MAX_SESSIONS);
    r.expire(now + SESSION_TIMEOUT + Duration::from_millis(1)); assert_eq!(r.pending(), 0);
    // A transfer that never ends is dropped when it grows too long.
    let id = CanId::Message { priority: 1, type_id: 341, source: 3 }.encode(); r.push(id, &[0, 0, 1, 2, 3, 4, 5, 0x80], false, now);
    for i in 0..400 { r.push(id, &[1, 2, 3, 4, 5, 6, 7, if i % 2 == 0 { 0x20 } else { 0 }], false, now); }
    assert_eq!(r.pending(), 0); assert!(r.errors > 0);
    // Too late.
    let f = encode_transfer(CanId::decode(id), NODE_STATUS.signature, 1, &[9; 10]); r.push(f[0].id, &f[0].data, false, now); assert!(r.push(f[1].id, &f[1].data, false, now + Duration::from_secs(3)).is_none());
}

#[test]
fn random_input_never_panics() {
    let mut rng = Rng(7); let mut r = Reassembler::default(); let now = Instant::now();
    for i in 0..300_000 {
        let n = rng.to(if i % 7 == 0 { 70 } else { 10 }); let mut d: Vec<u8> = (0..n).map(|_| rng.next() as u8).collect(); if i % 3 == 0 { if let Some(t) = d.last_mut() { *t &= 0x1f; } }
        let id = rng.next() as u32 & if i % 2 == 0 { 0x1fff_ffff } else { 0x000b_01ff };
        if let Some(t) = r.push(id, &d, i % 11 == 0, now) { decode_all(&t.payload); }
        decode_all(&d);
    }
    for n in 0..600 { decode_all(&vec![0xffu8; n]); decode_all(&vec![0u8; n]); }
}
fn decode_all(d: &[u8]) {
    let _ = (NodeStatus::decode(d), NodeInfo::decode(d), GetSetRequest::decode(d), GetSetResponse::decode(d), ExecuteOpcodeRequest::decode(d), ExecuteOpcodeResponse::decode(d));
    let _ = (decode_restart_request(d), decode_restart_response(d), BeginFirmwareUpdateRequest::decode(d), BeginFirmwareUpdateResponse::decode(d), ReadRequest::decode(d), ReadResponse::decode(d));
    let _ = (decode_get_info_request(d), GetInfoResponse::decode(d), Allocation::decode(d), EscStatus::decode(d), Fix2::decode(d));
}
