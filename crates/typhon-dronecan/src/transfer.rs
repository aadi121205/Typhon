//! 29 bit identifiers, the tail byte, and splitting and joining transfers.
use crate::{data_type, DataType};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Longest transfer accepted; the largest one used here (a GetNodeInfo answer) is under 400 bytes.
pub const MAX_PAYLOAD: usize = 1024;
/// Transfers that may be half received at the same time.
pub const MAX_SESSIONS: usize = 64;
pub const SESSION_TIMEOUT: Duration = Duration::from_secs(2);

/// One extended CAN frame. `id` holds the 29 identifier bits only, without any flag bits.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame { pub id: u32, pub data: Vec<u8> }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanId {
    Message { priority: u8, type_id: u16, source: u8 },
    /// From a node that has no number yet. Only the low two bits of the type number fit.
    Anonymous { priority: u8, discriminator: u16, type_id: u16 },
    Service { priority: u8, type_id: u8, request: bool, dest: u8, source: u8 },
}
impl CanId {
    pub fn encode(&self) -> u32 {
        match *self {
            CanId::Message { priority, type_id, source } => (priority as u32 & 31) << 24 | (type_id as u32) << 8 | (source as u32 & 127),
            CanId::Anonymous { priority, discriminator, type_id } => (priority as u32 & 31) << 24 | (discriminator as u32 & 0x3fff) << 10 | (type_id as u32 & 3) << 8,
            CanId::Service { priority, type_id, request, dest, source } => (priority as u32 & 31) << 24 | (type_id as u32) << 16 | (request as u32) << 15 | (dest as u32 & 127) << 8 | 0x80 | (source as u32 & 127),
        }
    }
    pub fn decode(id: u32) -> CanId {
        let (priority, source) = ((id >> 24) as u8 & 31, (id & 127) as u8);
        if id & 0x80 != 0 { CanId::Service { priority, type_id: (id >> 16) as u8, request: id & 0x8000 != 0, dest: (id >> 8) as u8 & 127, source } }
        else if source == 0 { CanId::Anonymous { priority, discriminator: (id >> 10) as u16 & 0x3fff, type_id: (id >> 8) as u16 & 3 } }
        else { CanId::Message { priority, type_id: (id >> 8) as u16, source } }
    }
    /// Zero for anonymous frames.
    pub fn source(&self) -> u8 { match *self { CanId::Message { source, .. } | CanId::Service { source, .. } => source, CanId::Anonymous { .. } => 0 } }
    pub fn type_id(&self) -> u16 { match *self { CanId::Message { type_id, .. } | CanId::Anonymous { type_id, .. } => type_id, CanId::Service { type_id, .. } => type_id as u16 } }
    pub fn is_service(&self) -> bool { matches!(self, CanId::Service { .. }) }
    pub fn data_type(&self) -> Option<DataType> { data_type(self.type_id(), self.is_service()) }
}

/// CRC-16-CCITT-FALSE over the signature and then the payload.
pub fn transfer_crc(signature: u64, payload: &[u8]) -> u16 {
    signature.to_le_bytes().iter().chain(payload).fold(0xffffu16, |mut c, b| { c ^= (*b as u16) << 8; for _ in 0..8 { c = if c & 0x8000 != 0 { c << 1 ^ 0x1021 } else { c << 1 }; } c })
}

/// Split one transfer into classic CAN frames.
pub fn encode_transfer(id: CanId, signature: u64, transfer_id: u8, payload: &[u8]) -> Vec<Frame> {
    let (raw, tid) = (id.encode(), transfer_id & 31);
    if payload.len() <= 7 { let mut d = payload.to_vec(); d.push(0xc0 | tid); return vec![Frame { id: raw, data: d }]; }
    let mut all = transfer_crc(signature, payload).to_le_bytes().to_vec(); all.extend_from_slice(payload);
    let n = all.len().div_ceil(7);
    all.chunks(7).enumerate().map(|(i, c)| { let mut d = c.to_vec(); d.push((i == 0) as u8 * 0x80 | (i + 1 == n) as u8 * 0x40 | (i % 2) as u8 * 0x20 | tid); Frame { id: raw, data: d } }).collect()
}

/// A complete, checked transfer.
#[derive(Debug, Clone, PartialEq)]
pub struct Transfer { pub id: CanId, pub transfer_id: u8, pub payload: Vec<u8>, /// Sent as CAN FD: arrays at the end carry their length.
    pub fd: bool }

struct Session { tid: u8, toggle: bool, data: Vec<u8>, at: Instant }

/// Joins frames into transfers. Unknown multi-frame types cannot be checked and are dropped.
#[derive(Default)]
pub struct Reassembler { sessions: HashMap<u32, Session>, /// Transfers thrown away for a bad CRC, being too long, or timing out.
    pub errors: u64 }
impl Reassembler {
    pub fn pending(&self) -> usize { self.sessions.len() }
    pub fn push(&mut self, id: u32, data: &[u8], fd: bool, now: Instant) -> Option<Transfer> {
        let (&tail, body) = data.split_last()?;
        if data.len() > if fd { 64 } else { 8 } { return None; }
        let (sot, eot, toggle, tid) = (tail & 0x80 != 0, tail & 0x40 != 0, tail & 0x20 != 0, tail & 31);
        let can = CanId::decode(id & 0x1fff_ffff);
        let key = id & 0x00ff_ffff;
        if sot {
            if toggle { return None; }
            if eot { self.sessions.remove(&key); return Some(Transfer { id: can, transfer_id: tid, payload: body.to_vec(), fd }); }
            // Only the first of the frames may be anonymous, and a type we cannot check is not worth memory.
            if matches!(can, CanId::Anonymous { .. }) || can.data_type().is_none() { return None; }
            self.expire(now);
            if self.sessions.len() >= MAX_SESSIONS && !self.sessions.contains_key(&key) {
                if let Some(old) = self.sessions.iter().min_by_key(|s| s.1.at).map(|s| *s.0) { self.sessions.remove(&old); self.errors += 1; }
            }
            self.sessions.insert(key, Session { tid, toggle: true, data: body.to_vec(), at: now });
            return None;
        }
        let s = self.sessions.get_mut(&key)?;
        if now.duration_since(s.at) > SESSION_TIMEOUT { self.sessions.remove(&key); self.errors += 1; return None; }
        // A repeated or stray frame is ignored; if one is really missing the CRC fails at the end.
        if s.tid != tid || s.toggle != toggle { return None; }
        if s.data.len() + body.len() > MAX_PAYLOAD + 2 { self.sessions.remove(&key); self.errors += 1; return None; }
        s.data.extend_from_slice(body); s.toggle = !toggle; s.at = now;
        if !eot { return None; }
        let s = self.sessions.remove(&key)?;
        let signature = can.data_type()?.signature;
        if s.data.len() < 2 || transfer_crc(signature, &s.data[2..]) != u16::from_le_bytes([s.data[0], s.data[1]]) { self.errors += 1; return None; }
        Some(Transfer { id: can, transfer_id: tid, payload: s.data[2..].to_vec(), fd })
    }
    pub fn expire(&mut self, now: Instant) {
        let n = self.sessions.len(); self.sessions.retain(|_, s| now.duration_since(s.at) <= SESSION_TIMEOUT); self.errors += (n - self.sessions.len()) as u64;
    }
}
