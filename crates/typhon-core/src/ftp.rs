//! MAVLink FTP client: burst reads with gap repair, writes, directory listing.
use crate::frame::Frame;
use crate::{Error, Progress, Result, Vehicle};
use std::collections::BTreeMap;
use std::sync::{mpsc::Receiver, Arc};
use std::time::{Duration, Instant};

const FTP: u32 = 110;
#[derive(Debug, Clone, PartialEq)]
pub struct DirEntry { pub name: String, pub is_dir: bool, pub size: u64 }

struct Reply { op: u8, req: u8, seq: u16, session: u8, burst_done: bool, offset: u32, data: Vec<u8> }
fn parse(f: &Frame) -> Reply {
    let n = (f.u8(3 + 4) as usize).min(239);
    Reply { seq: f.u16(3), session: f.u8(5), op: f.u8(6), req: f.u8(8), burst_done: f.u8(9) != 0, offset: f.u32(11), data: (0..n).map(|i| f.u8(15 + i)).collect() }
}
fn nak(d: &[u8]) -> &'static str {
    match d.first() { Some(2) => match d.get(1) { Some(2) => "no such file", Some(13) => "permission denied", Some(28) => "storage full", _ => "file error on the vehicle" }, Some(4) => "invalid session", Some(5) => "no free sessions", Some(6) => "end of file", Some(7) => "unknown command", Some(8) => "file already exists", Some(9) => "file is protected", Some(10) => "file not found", _ => "failed" }
}

/// The next free sequence number. ArduPilot answers a repeated number with its previous reply, so sessions take disjoint
/// ranges, and the first one depends on the clock because an earlier process may have used the low numbers.
fn first_seq() -> u16 {
    use std::sync::{atomic::{AtomicU16, Ordering}, OnceLock}; static BASE: OnceLock<u16> = OnceLock::new(); static NEXT: AtomicU16 = AtomicU16::new(0);
    let b = *BASE.get_or_init(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u16).unwrap_or(1)); b.wrapping_add(NEXT.fetch_add(4099, Ordering::Relaxed))
}
pub struct Ftp<'a> { v: &'a Vehicle, rx: Receiver<Arc<Frame>>, seq: u16 }
impl<'a> Ftp<'a> {
    pub fn new(v: &'a Vehicle) -> Self { Self { rx: v.hub.tap(Some(v.id.sys), &[FTP]), v, seq: first_seq() } }
    fn send(&mut self, op: u8, session: u8, offset: u32, size: u8, data: &[u8]) -> u16 {
        self.seq = self.seq.wrapping_add(1);
        let mut p = [0u8; 254]; p[1] = self.v.id.sys; p[2] = self.v.id.comp;
        p[3..5].copy_from_slice(&self.seq.to_le_bytes()); p[5] = session; p[6] = op; p[7] = size; p[11..15].copy_from_slice(&offset.to_le_bytes());
        p[15..15 + data.len()].copy_from_slice(data);
        self.v.hub.send_raw(self.v.id.sys, FTP, &p); self.seq
    }
    fn call(&mut self, what: &str, op: u8, session: u8, offset: u32, size: u8, data: &[u8]) -> Result<Reply> {
        for _ in 0..5 {
            let s = self.send(op, session, offset, size, data); let end = Instant::now() + Duration::from_millis(700);
            while let Ok(f) = self.rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                let r = parse(&f); if r.req != op || r.seq != s.wrapping_add(1) { continue; }
                return if r.op == 128 { Ok(r) } else { Err(Error::Rejected { what: what.into(), result: nak(&r.data), reason: String::new() }) };
            }
        }
        Err(Error::Timeout(what.into()))
    }
    pub fn read(&mut self, path: &str, progress: Progress) -> Result<Vec<u8>> {
        if path.len() > 238 { return Err(Error::Invalid("path too long".into())); }
        let _ = self.call("reset file transfer", 2, 0, 0, 0, &[]);
        let r = self.call(path, 4, 0, 0, path.len() as u8, path.as_bytes())?;
        let session = r.session; let size = if r.data.len() >= 4 { u32::from_le_bytes([r.data[0], r.data[1], r.data[2], r.data[3]]) as usize } else { 0 };
        let mut got: BTreeMap<u32, Vec<u8>> = BTreeMap::new(); let mut done = false; let mut have = 0u64;
        // ArduPilot reports a size of up to 1 MiB for generated files such as @PARAM; the real end is the EOF NAK.
        let mut next = 0u32; let mut idle = 0;
        self.send(15, session, 0, 239, &[]);
        while !done {
            match self.rx.recv_timeout(Duration::from_millis(500)) {
                Ok(f) => {
                    let r = parse(&f); if r.req != 15 || r.session != session { continue; }
                    idle = 0;
                    if r.op == 129 { if r.data.first() == Some(&6) || r.data.first() == Some(&2) { done = true; } else { return Err(Error::Rejected { what: path.into(), result: nak(&r.data), reason: String::new() }); } continue; }
                    let end = r.offset + r.data.len() as u32; next = next.max(end); let fin = r.burst_done;
                    if let std::collections::btree_map::Entry::Vacant(e) = got.entry(r.offset) { have += r.data.len() as u64; e.insert(r.data); }
                    if !progress(have, size as u64) { let _ = self.call("close", 1, session, 0, 0, &[]); return Err(Error::Cancelled); }
                    if fin { self.send(15, session, next, 239, &[]); }
                }
                Err(_) => { idle += 1; if idle > 10 { return Err(Error::Timeout(path.into())); } self.send(15, session, next, 239, &[]); }
            }
        }
        // Repair holes left by lost packets.
        let mut out = Vec::with_capacity(next as usize);
        while (out.len() as u32) < next {
            let at = out.len() as u32;
            if let Some((o, d)) = got.range(..=at).next_back() { let skip = (at - o) as usize; if skip < d.len() { out.extend_from_slice(&d[skip..]); continue; } }
            let want = got.range(at..).next().map(|(o, _)| o - at).unwrap_or(next - at).min(239) as u8;
            let r = self.call(path, 5, session, at, want, &[])?; if r.data.is_empty() { return Err(Error::Io(format!("{path}: hole at byte {at}"))); }
            out.extend_from_slice(&r.data);
        }
        let _ = self.call("close", 1, session, 0, 0, &[]);
        Ok(out)
    }
    pub fn write(&mut self, path: &str, data: &[u8], progress: Progress) -> Result<()> {
        if path.len() > 238 { return Err(Error::Invalid("path too long".into())); }
        let _ = self.call("reset file transfer", 2, 0, 0, 0, &[]);
        let s = self.call(path, 6, 0, 0, path.len() as u8, path.as_bytes())?.session;
        for (i, c) in data.chunks(239).enumerate() {
            self.call(path, 7, s, (i * 239) as u32, c.len() as u8, c)?;
            if !progress(((i * 239) + c.len()) as u64, data.len() as u64) { let _ = self.call("close", 1, s, 0, 0, &[]); return Err(Error::Cancelled); }
        }
        self.call("close", 1, s, 0, 0, &[]).map(|_| ())
    }
    pub fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let mut v = vec![];
        loop {
            match self.call(path, 3, 0, v.len() as u32, path.len() as u8, path.as_bytes()) {
                Ok(r) => { let n = v.len(); for e in r.data.split(|b| *b == 0).filter(|e| !e.is_empty()) {
                    let t = String::from_utf8_lossy(&e[1..]); let (name, size) = t.split_once('\t').unwrap_or((&t, "0"));
                    v.push(DirEntry { name: name.into(), is_dir: e[0] == b'D', size: size.parse().unwrap_or(0) }); }
                    if v.len() == n { return Ok(v); } }
                Err(Error::Rejected { result: "end of file", .. }) => return Ok(v),
                Err(e) => return Err(e),
            }
        }
    }
    /// For operations that must not run twice: repeats keep their number, so the vehicle only repeats its answer.
    fn call_once(&mut self, what: &str, op: u8, data: &[u8]) -> Result<()> {
        if data.len() > 239 { return Err(Error::Invalid("path too long".into())); }
        let before = self.seq;
        for _ in 0..5 {
            self.seq = before; let s = self.send(op, 0, 0, data.len() as u8, data); let end = Instant::now() + Duration::from_millis(700);
            while let Ok(f) = self.rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                let r = parse(&f); if r.req != op || r.seq != s.wrapping_add(1) { continue; }
                return if r.op == 128 { Ok(()) } else { Err(Error::Rejected { what: what.into(), result: nak(&r.data), reason: String::new() }) };
            }
        }
        Err(Error::Timeout(what.into()))
    }
    pub fn mkdir(&mut self, path: &str) -> Result<()> { self.call_once(path, 9, path.as_bytes()) }
    pub fn rename(&mut self, from: &str, to: &str) -> Result<()> { let mut d = from.as_bytes().to_vec(); d.push(0); d.extend(to.as_bytes()); self.call_once(from, 13, &d) }
    pub fn remove(&mut self, path: &str) -> Result<()> { self.call(path, 8, 0, 0, path.len() as u8, path.as_bytes()).map(|_| ()) }
}
