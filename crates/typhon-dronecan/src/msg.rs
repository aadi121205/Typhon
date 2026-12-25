//! Serialisation. DroneCAN stores a number as its little endian bytes, each written most significant bit first; a last
//! part of fewer than 8 bits holds the low bits of the last byte. Decoders give None for anything that does not fit.

/// Writes fields of any width.
#[derive(Default)]
pub struct Writer { data: Vec<u8>, bits: usize }
impl Writer {
    fn push(&mut self, bit: bool) { if self.bits.is_multiple_of(8) { self.data.push(0); } if bit { self.data[self.bits / 8] |= 0x80 >> (self.bits % 8); } self.bits += 1; }
    pub fn uint(&mut self, v: u64, width: u32) {
        let mut done = 0;
        while done < width { let n = (width - done).min(8); let byte = (v >> done) as u8; for i in (0..n).rev() { self.push(byte >> i & 1 != 0); } done += n; }
    }
    pub fn bytes(&mut self, b: &[u8]) { for x in b { self.uint(*x as u64, 8); } }
    pub fn done(self) -> Vec<u8> { self.data }
}

pub struct Reader<'a> { data: &'a [u8], at: usize }
impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self { Reader { data, at: 0 } }
    pub fn left(&self) -> usize { (self.data.len() * 8).saturating_sub(self.at) }
    pub fn uint(&mut self, width: u32) -> Option<u64> {
        if width > 64 || width as usize > self.left() { return None; }
        let (mut v, mut done) = (0u64, 0);
        while done < width { let n = (width - done).min(8); let mut byte = 0u64; for _ in 0..n { byte = byte << 1 | (self.data[self.at / 8] >> (7 - self.at % 8) & 1) as u64; self.at += 1; } v |= byte << done; done += n; }
        Some(v)
    }
    pub fn int(&mut self, width: u32) -> Option<i64> { let v = self.uint(width)?; let s = 64 - width.max(1); Some(((v << s) as i64) >> s) }
    pub fn skip(&mut self, width: u32) -> Option<()> { self.uint(width).map(|_| ()) }
    pub fn bytes(&mut self, n: usize) -> Option<Vec<u8>> { if n > self.left() / 8 { return None; } (0..n).map(|_| self.uint(8).map(|v| v as u8)).collect() }
    /// The array at the end of a message: everything that is left, up to `max` bytes.
    pub fn rest(&mut self, max: usize) -> Option<Vec<u8>> { let n = self.left() / 8; if n > max { return None; } self.bytes(n) }
}
fn text(b: Vec<u8>) -> String { String::from_utf8_lossy(&b).into_owned() }
fn cut(s: &str, max: usize) -> &[u8] { &s.as_bytes()[..s.len().min(max)] }

pub fn f16_to_f32(h: u16) -> f32 {
    let (s, e, m) = ((h as u32 & 0x8000) << 16, (h >> 10) as u32 & 31, h as u32 & 0x3ff);
    match e { 0 => { let v = m as f32 / 16_777_216.0; if s != 0 { -v } else { v } } 31 => f32::from_bits(s | 0x7f80_0000 | m << 13), _ => f32::from_bits(s | (e + 112) << 23 | m << 13) }
}
pub fn f32_to_f16(f: f32) -> u16 {
    let b = f.to_bits(); let (s, e, m) = ((b >> 16) as u16 & 0x8000, ((b >> 23) & 255) as i32 - 112, b & 0x7f_ffff);
    if f.is_nan() { 0x7fff } else if e >= 31 { s | 0x7c00 } else if e <= 0 { s | (f.abs() * 16_777_216.0) as u16 } else { s | (e as u16) << 10 | (m >> 13) as u16 }
}

pub const HEALTH_OK: u8 = 0;
pub const HEALTH_WARNING: u8 = 1;
pub const HEALTH_ERROR: u8 = 2;
pub const HEALTH_CRITICAL: u8 = 3;
pub const MODE_OPERATIONAL: u8 = 0;
pub const MODE_INITIALIZATION: u8 = 1;
pub const MODE_MAINTENANCE: u8 = 2;
pub const MODE_SOFTWARE_UPDATE: u8 = 3;
pub const MODE_OFFLINE: u8 = 7;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct NodeStatus { pub uptime_sec: u32, pub health: u8, pub mode: u8, pub sub_mode: u8, pub vendor_code: u16 }
impl NodeStatus {
    fn write(&self, w: &mut Writer) { w.uint(self.uptime_sec as u64, 32); w.uint(self.health as u64, 2); w.uint(self.mode as u64, 3); w.uint(self.sub_mode as u64, 3); w.uint(self.vendor_code as u64, 16); }
    fn read(r: &mut Reader) -> Option<Self> { Some(NodeStatus { uptime_sec: r.uint(32)? as u32, health: r.uint(2)? as u8, mode: r.uint(3)? as u8, sub_mode: r.uint(3)? as u8, vendor_code: r.uint(16)? as u16 }) }
    pub fn encode(&self) -> Vec<u8> { let mut w = Writer::default(); self.write(&mut w); w.done() }
    pub fn decode(d: &[u8]) -> Option<Self> { Self::read(&mut Reader::new(d)) }
}

/// Answer to GetNodeInfo.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NodeInfo {
    pub status: NodeStatus, pub sw_major: u8, pub sw_minor: u8, /// Bit 0: `vcs_commit` is valid; bit 1: `image_crc` is.
    pub sw_flags: u8, pub vcs_commit: u32, pub image_crc: u64, pub hw_major: u8, pub hw_minor: u8, pub unique_id: [u8; 16], pub certificate: Vec<u8>, pub name: String,
}
impl NodeInfo {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default(); self.status.write(&mut w);
        for (v, n) in [(self.sw_major as u64, 8), (self.sw_minor as u64, 8), (self.sw_flags as u64, 8), (self.vcs_commit as u64, 32), (self.image_crc, 64), (self.hw_major as u64, 8), (self.hw_minor as u64, 8)] { w.uint(v, n); }
        w.bytes(&self.unique_id); let c = &self.certificate[..self.certificate.len().min(255)]; w.uint(c.len() as u64, 8); w.bytes(c); w.bytes(cut(&self.name, 80)); w.done()
    }
    pub fn decode(d: &[u8]) -> Option<Self> {
        let mut r = Reader::new(d); let status = NodeStatus::read(&mut r)?;
        let (sw_major, sw_minor, sw_flags, vcs_commit, image_crc) = (r.uint(8)? as u8, r.uint(8)? as u8, r.uint(8)? as u8, r.uint(32)? as u32, r.uint(64)?);
        let (hw_major, hw_minor) = (r.uint(8)? as u8, r.uint(8)? as u8); let unique_id = r.bytes(16)?.try_into().ok()?;
        let n = r.uint(8)? as usize; let certificate = r.bytes(n)?;
        Some(NodeInfo { status, sw_major, sw_minor, sw_flags, vcs_commit, image_crc, hw_major, hw_minor, unique_id, certificate, name: text(r.rest(80)?) })
    }
}

/// A node parameter value. `Empty` means "not given".
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Value { #[default] Empty, Int(i64), Real(f32), Bool(bool), Str(String) }
impl Value {
    fn write(&self, w: &mut Writer) {
        match self { Value::Empty => w.uint(0, 3), Value::Int(v) => { w.uint(1, 3); w.uint(*v as u64, 64) } Value::Real(v) => { w.uint(2, 3); w.uint(v.to_bits() as u64, 32) } Value::Bool(v) => { w.uint(3, 3); w.uint(*v as u64, 8) }
            Value::Str(s) => { w.uint(4, 3); let b = cut(s, 128); w.uint(b.len() as u64, 8); w.bytes(b) } }
    }
    fn read(r: &mut Reader) -> Option<Self> {
        Some(match r.uint(3)? { 0 => Value::Empty, 1 => Value::Int(r.int(64)?), 2 => Value::Real(f32::from_bits(r.uint(32)? as u32)), 3 => Value::Bool(r.uint(8)? != 0), 4 => { let n = r.uint(8)? as usize; if n > 128 { return None; } Value::Str(text(r.bytes(n)?)) } _ => return None })
    }
    /// The narrower type of a minimum or maximum: only Empty, Int and Real.
    fn write_numeric(&self, w: &mut Writer) { match self { Value::Int(v) => { w.uint(1, 2); w.uint(*v as u64, 64) } Value::Real(v) => { w.uint(2, 2); w.uint(v.to_bits() as u64, 32) } _ => w.uint(0, 2) } }
    fn read_numeric(r: &mut Reader) -> Option<Self> { Some(match r.uint(2)? { 0 => Value::Empty, 1 => Value::Int(r.int(64)?), 2 => Value::Real(f32::from_bits(r.uint(32)? as u32)), _ => return None }) }
}

/// Read (value Empty) or set a parameter, by name, or by index when the name is empty.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GetSetRequest { pub index: u16, pub value: Value, pub name: String }
impl GetSetRequest {
    pub fn encode(&self) -> Vec<u8> { let mut w = Writer::default(); w.uint(self.index as u64, 13); self.value.write(&mut w); w.bytes(cut(&self.name, 92)); w.done() }
    pub fn decode(d: &[u8]) -> Option<Self> { let mut r = Reader::new(d); Some(GetSetRequest { index: r.uint(13)? as u16, value: Value::read(&mut r)?, name: text(r.rest(92)?) }) }
}
/// An empty name means there is no such parameter.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GetSetResponse { pub value: Value, pub default: Value, pub max: Value, pub min: Value, pub name: String }
impl GetSetResponse {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default(); for v in [&self.value, &self.default] { w.uint(0, 5); v.write(&mut w); } for v in [&self.max, &self.min] { w.uint(0, 6); v.write_numeric(&mut w); } w.bytes(cut(&self.name, 92)); w.done()
    }
    pub fn decode(d: &[u8]) -> Option<Self> {
        let mut r = Reader::new(d); r.skip(5)?; let value = Value::read(&mut r)?; r.skip(5)?; let default = Value::read(&mut r)?; r.skip(6)?; let max = Value::read_numeric(&mut r)?; r.skip(6)?; let min = Value::read_numeric(&mut r)?;
        Some(GetSetResponse { value, default, max, min, name: text(r.rest(92)?) })
    }
}

pub const OPCODE_SAVE: u8 = 0;
pub const OPCODE_ERASE: u8 = 1;
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExecuteOpcodeRequest { pub opcode: u8, pub argument: i64 }
impl ExecuteOpcodeRequest {
    pub fn encode(&self) -> Vec<u8> { let mut w = Writer::default(); w.uint(self.opcode as u64, 8); w.uint(self.argument as u64, 48); w.done() }
    pub fn decode(d: &[u8]) -> Option<Self> { let mut r = Reader::new(d); Some(ExecuteOpcodeRequest { opcode: r.uint(8)? as u8, argument: r.int(48)? }) }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExecuteOpcodeResponse { pub argument: i64, pub ok: bool }
impl ExecuteOpcodeResponse {
    pub fn encode(&self) -> Vec<u8> { let mut w = Writer::default(); w.uint(self.argument as u64, 48); w.uint(self.ok as u64, 1); w.done() }
    pub fn decode(d: &[u8]) -> Option<Self> { let mut r = Reader::new(d); Some(ExecuteOpcodeResponse { argument: r.int(48)?, ok: r.uint(1)? != 0 }) }
}

pub const RESTART_MAGIC: u64 = 0xACCE_551B_1E;
pub fn encode_restart_request() -> Vec<u8> { let mut w = Writer::default(); w.uint(RESTART_MAGIC, 40); w.done() }
pub fn decode_restart_request(d: &[u8]) -> Option<u64> { Reader::new(d).uint(40) }
pub fn encode_restart_response(ok: bool) -> Vec<u8> { let mut w = Writer::default(); w.uint(ok as u64, 1); w.done() }
pub fn decode_restart_response(d: &[u8]) -> Option<bool> { Reader::new(d).uint(1).map(|v| v != 0) }

#[derive(Debug, Clone, PartialEq)]
pub struct BeginFirmwareUpdateRequest { pub source_node_id: u8, pub path: String }
impl BeginFirmwareUpdateRequest {
    pub fn encode(&self) -> Vec<u8> { let mut w = Writer::default(); w.uint(self.source_node_id as u64, 8); w.bytes(cut(&self.path, 200)); w.done() }
    pub fn decode(d: &[u8]) -> Option<Self> { let mut r = Reader::new(d); Some(BeginFirmwareUpdateRequest { source_node_id: r.uint(8)? as u8, path: text(r.rest(200)?) }) }
}
pub const UPDATE_OK: u8 = 0;
pub const UPDATE_INVALID_MODE: u8 = 1;
pub const UPDATE_IN_PROGRESS: u8 = 2;
#[derive(Debug, Clone, PartialEq)]
pub struct BeginFirmwareUpdateResponse { pub error: u8, pub message: String }
impl BeginFirmwareUpdateResponse {
    pub fn encode(&self) -> Vec<u8> { let mut w = Writer::default(); w.uint(self.error as u64, 8); w.bytes(cut(&self.message, 127)); w.done() }
    pub fn decode(d: &[u8]) -> Option<Self> { let mut r = Reader::new(d); Some(BeginFirmwareUpdateResponse { error: r.uint(8)? as u8, message: text(r.rest(127)?) }) }
}

pub const FILE_OK: i16 = 0;
pub const FILE_NOT_FOUND: i16 = 2;
pub const FILE_IO_ERROR: i16 = 5;
pub const FILE_CHUNK: usize = 256;
#[derive(Debug, Clone, PartialEq)]
pub struct ReadRequest { pub offset: u64, pub path: String }
impl ReadRequest {
    pub fn encode(&self) -> Vec<u8> { let mut w = Writer::default(); w.uint(self.offset, 40); w.bytes(cut(&self.path, 200)); w.done() }
    pub fn decode(d: &[u8]) -> Option<Self> { let mut r = Reader::new(d); Some(ReadRequest { offset: r.uint(40)?, path: text(r.rest(200)?) }) }
}
/// Fewer than `FILE_CHUNK` bytes means the end of the file.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadResponse { pub error: i16, pub data: Vec<u8> }
impl ReadResponse {
    pub fn encode(&self) -> Vec<u8> { let mut w = Writer::default(); w.uint(self.error as u64, 16); w.bytes(&self.data[..self.data.len().min(FILE_CHUNK)]); w.done() }
    pub fn decode(d: &[u8]) -> Option<Self> { let mut r = Reader::new(d); Some(ReadResponse { error: r.int(16)? as i16, data: r.rest(FILE_CHUNK)? }) }
}
pub fn encode_get_info_request(path: &str) -> Vec<u8> { cut(path, 200).to_vec() }
pub fn decode_get_info_request(d: &[u8]) -> Option<String> { Some(text(Reader::new(d).rest(200)?)) }
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GetInfoResponse { pub size: u64, pub error: i16, pub entry_type: u8 }
impl GetInfoResponse {
    pub fn encode(&self) -> Vec<u8> { let mut w = Writer::default(); w.uint(self.size, 40); w.uint(self.error as u64, 16); w.uint(self.entry_type as u64, 8); w.done() }
    pub fn decode(d: &[u8]) -> Option<Self> { let mut r = Reader::new(d); Some(GetInfoResponse { size: r.uint(40)?, error: r.int(16)? as i16, entry_type: r.uint(8)? as u8 }) }
}

/// dynamic_node_id.Allocation, decoded for display only.
#[derive(Debug, Clone, PartialEq)]
pub struct Allocation { pub node_id: u8, pub first_part: bool, pub unique_id: Vec<u8> }
impl Allocation {
    pub fn decode(d: &[u8]) -> Option<Self> { let mut r = Reader::new(d); Some(Allocation { node_id: r.uint(7)? as u8, first_part: r.uint(1)? != 0, unique_id: r.rest(16)? }) }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EscStatus { pub error_count: u32, /// Volts, amps, kelvin.
    pub voltage: f32, pub current: f32, pub temperature: f32, pub rpm: i32, pub power_pct: u8, pub index: u8 }
impl EscStatus {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default(); w.uint(self.error_count as u64, 32); for v in [self.voltage, self.current, self.temperature] { w.uint(f32_to_f16(v) as u64, 16); }
        w.uint(self.rpm as u64, 18); w.uint(self.power_pct as u64, 7); w.uint(self.index as u64, 5); w.done()
    }
    pub fn decode(d: &[u8]) -> Option<Self> {
        let mut r = Reader::new(d); let error_count = r.uint(32)? as u32; let mut f = || r.uint(16).map(|v| f16_to_f32(v as u16)); let (voltage, current, temperature) = (f()?, f()?, f()?);
        Some(EscStatus { error_count, voltage, current, temperature, rpm: r.int(18)? as i32, power_pct: r.uint(7)? as u8, index: r.uint(5)? as u8 })
    }
}

/// The position part of gnss.Fix2.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fix2 { pub lat: f64, pub lon: f64, /// Metres.
    pub alt_msl: f64, pub sats: u8, /// 0 none, 1 time only, 2 2D, 3 3D.
    pub status: u8, pub mode: u8, pub sub_mode: u8 }
impl Fix2 {
    pub fn decode(d: &[u8]) -> Option<Self> {
        let mut r = Reader::new(d); r.skip(56)?; r.skip(56)?; r.skip(3)?; r.skip(13)?; r.skip(8)?;
        let (lon, lat) = (r.int(37)? as f64 * 1e-8, r.int(37)? as f64 * 1e-8); r.skip(27)?; let alt_msl = r.int(27)? as f64 * 1e-3; for _ in 0..3 { r.skip(32)?; }
        Some(Fix2 { lat, lon, alt_msl, sats: r.uint(6)? as u8, status: r.uint(2)? as u8, mode: r.uint(4)? as u8, sub_mode: r.uint(6)? as u8 })
    }
}
