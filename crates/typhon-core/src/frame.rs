//! MAVLink v1/v2 framing. Payloads stay raw, so messages with enum values the generated dialect does not know still work.
use mavlink::dialects::ardupilotmega::MavMessage;
use mavlink::{MavlinkVersion, Message};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone)]
pub struct Frame {
    /// Microseconds since the Unix epoch, when received (or recorded, for replays).
    pub time_us: u64,
    pub link: u32,
    pub v2: bool,
    pub seq: u8,
    pub sys: u8,
    pub comp: u8,
    pub msgid: u32,
    pub payload: Vec<u8>,
    pub raw: Vec<u8>,
}

impl Frame {
    pub fn name(&self) -> &'static str { message_name(self.msgid) }
    pub fn decode(&self) -> Option<MavMessage> {
        let v = if self.v2 { MavlinkVersion::V2 } else { MavlinkVersion::V1 };
        MavMessage::parse(v, self.msgid, &self.payload).ok()
    }
    /// Payload reader that treats bytes cut off by MAVLink 2 truncation as zero.
    pub fn u8(&self, o: usize) -> u8 { self.payload.get(o).copied().unwrap_or(0) }
    pub fn u16(&self, o: usize) -> u16 { u16::from_le_bytes([self.u8(o), self.u8(o + 1)]) }
    pub fn u32(&self, o: usize) -> u32 { u32::from_le_bytes([self.u8(o), self.u8(o + 1), self.u8(o + 2), self.u8(o + 3)]) }
    pub fn i32(&self, o: usize) -> i32 { self.u32(o) as i32 }
    pub fn f32(&self, o: usize) -> f32 { f32::from_bits(self.u32(o)) }
    pub fn str(&self, o: usize, n: usize) -> String {
        let b: Vec<u8> = (o..o + n).map(|i| self.u8(i)).take_while(|c| *c != 0).collect();
        String::from_utf8_lossy(&b).into_owned()
    }
}

pub fn message_name(id: u32) -> &'static str {
    MavMessage::default_message_from_id(id).map(|m| m.message_name()).unwrap_or("UNKNOWN")
}

fn known(id: u32) -> bool { MavMessage::default_message_from_id(id).is_some() }

fn crc(data: &[u8], extra: u8) -> u16 { mavlink::calculate_crc(data, extra) }

/// Incremental decoder. Bad bytes are skipped one at a time so an embedded good frame is never lost.
#[derive(Default)]
pub struct Decoder { buf: Vec<u8>, pos: usize, pub bad_bytes: u64 }

impl Decoder {
    pub fn push(&mut self, data: &[u8]) {
        if self.pos > 4096 || self.pos == self.buf.len() { self.buf.drain(..self.pos); self.pos = 0; }
        self.buf.extend_from_slice(data);
    }
    pub fn next(&mut self, link: u32, time_us: u64) -> Option<Frame> {
        loop {
            let b = &self.buf[self.pos..];
            let first = *b.first()?;
            if first != 0xFD && first != 0xFE { self.pos += 1; self.bad_bytes += 1; continue; }
            let v2 = first == 0xFD;
            let hdr = if v2 { 10 } else { 6 };
            if b.len() < hdr { return None; }
            let len = b[1] as usize;
            let (seq, sys, comp, msgid, sig) = if v2 {
                if b[2] & !1 != 0 { self.pos += 1; self.bad_bytes += 1; continue; }
                (b[4], b[5], b[6], u32::from_le_bytes([b[7], b[8], b[9], 0]), if b[2] & 1 != 0 { 13 } else { 0 })
            } else { (b[2], b[3], b[4], b[5] as u32, 0) };
            let total = hdr + len + 2 + sig;
            if !known(msgid) { self.pos += 1; self.bad_bytes += 1; continue; }
            if b.len() < total { return None; }
            let want = u16::from_le_bytes([b[hdr + len], b[hdr + len + 1]]);
            if crc(&b[1..hdr + len], MavMessage::extra_crc(msgid)) != want { self.pos += 1; self.bad_bytes += 1; continue; }
            let f = Frame { time_us, link, v2, seq, sys, comp, msgid, payload: b[hdr..hdr + len].to_vec(), raw: b[..total].to_vec() };
            self.pos += total;
            return Some(f);
        }
    }
}

pub struct Signer { pub key: [u8; 32], pub link_id: u8, last: u64 }
impl Signer {
    pub fn new(key: [u8; 32]) -> Self { Self { key, link_id: 0, last: 0 } }
    fn stamp(&mut self) -> u64 {
        const EPOCH_2015: u64 = 1_420_070_400;
        let now = crate::now_us().saturating_sub(EPOCH_2015 * 1_000_000) / 10;
        self.last = now.max(self.last + 1);
        self.last
    }
}

/// Encode a MAVLink 2 frame from a full-length payload (trailing zeros are truncated here).
pub fn encode(seq: u8, sys: u8, comp: u8, msgid: u32, payload: &[u8], signer: Option<&mut Signer>) -> Vec<u8> {
    let mut n = payload.len().min(255);
    while n > 1 && payload[n - 1] == 0 { n -= 1; }
    let id = msgid.to_le_bytes();
    let mut v = Vec::with_capacity(n + 25);
    v.extend_from_slice(&[0xFD, n as u8, signer.is_some() as u8, 0, seq, sys, comp, id[0], id[1], id[2]]);
    v.extend_from_slice(&payload[..n]);
    let c = crc(&v[1..], MavMessage::extra_crc(msgid));
    v.extend_from_slice(&c.to_le_bytes());
    if let Some(s) = signer {
        let t = s.stamp().to_le_bytes();
        v.push(s.link_id);
        v.extend_from_slice(&t[..6]);
        let h = Sha256::new().chain_update(s.key).chain_update(&v).finalize();
        v.extend_from_slice(&h[..6]);
    }
    v
}

pub fn encode_message(seq: u8, sys: u8, comp: u8, m: &MavMessage, signer: Option<&mut Signer>) -> Vec<u8> {
    let mut buf = [0u8; 280];
    let n = m.ser(MavlinkVersion::V2, &mut buf);
    encode(seq, sys, comp, m.message_id(), &buf[..n], signer)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip_with_noise_and_split_input() {
        let mut p = vec![0u8; 33]; p[0] = 7; p[30] = 9;
        let a = encode(1, 255, 190, 76, &p, None);
        let b = encode(2, 255, 190, 76, &p, Some(&mut Signer::new([3; 32])));
        let mut s = vec![0xFD, 3, 0xFE, 9]; s.extend(&a); s.extend([1, 2, 0xFD]); s.extend(&b);
        let mut d = Decoder::default(); let mut got = vec![];
        for c in s.chunks(3) { d.push(c); while let Some(f) = d.next(0, 0) { got.push(f) } }
        // The decoder may still be waiting on a false header at the very end; flush it.
        d.push(&[0; 300]); while let Some(f) = d.next(0, 0) { got.push(f) }
        assert_eq!(got.iter().map(|f| f.seq).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(got[0].u8(30), 9); assert_eq!(got[0].u8(32), 0);
    }
    #[test]
    fn random_bytes_never_panic() {
        let mut x = 1u32; let mut d = Decoder::default();
        for _ in 0..2000 { let c: Vec<u8> = (0..37).map(|_| { x = x.wrapping_mul(1664525).wrapping_add(1013904223); if x >> 28 == 0 { 0xFD } else { (x >> 16) as u8 } }).collect(); d.push(&c); while d.next(0, 0).is_some() {} }
    }
}
