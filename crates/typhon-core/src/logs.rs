//! Onboard dataflash log listing, download and erase.
use crate::{Error, Progress, Result, Vehicle};
use std::io::{Seek, SeekFrom, Write};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct LogEntry { pub id: u16, pub size: u32, pub time_utc: Option<u32> }
const CHUNK: u32 = 90;

impl Vehicle {
    /// Stop a log transfer. ArduPilot answers no log request while it still sends to a program that was killed.
    fn end_logs(&self) { self.hub.send_raw(self.id.sys, 122, &[self.id.sys, self.id.comp]); }
    pub fn list_logs(&self) -> Result<Vec<LogEntry>> {
        let rx = self.hub.tap(Some(self.id.sys), &[118]); let mut v: Vec<LogEntry> = vec![]; let mut total = None; let mut tries = 0;
        let ask = |a: u16, b: u16| { let (a, b) = (a.to_le_bytes(), b.to_le_bytes()); self.hub.send_raw(self.id.sys, 117, &[a[0], a[1], b[0], b[1], self.id.sys, self.id.comp]) };
        self.end_logs(); ask(0, 0xffff);
        loop {
            match rx.recv_timeout(Duration::from_millis(1500)) {
                Ok(f) => {
                    let (time, size, id, n) = (f.u32(0), f.u32(4), f.u16(8), f.u16(10)); total = Some(n as usize); if n == 0 { return Ok(v); }
                    if !v.iter().any(|l| l.id == id) { v.push(LogEntry { id, size, time_utc: (time > 0).then_some(time) }); }
                    if v.len() >= n as usize { break; }
                }
                Err(_) => { tries += 1; if tries > 4 { if total.is_some() && !v.is_empty() { break; } return Err(Error::Timeout("log list".into())); } self.end_logs(); ask(0, 0xffff); }
            }
        }
        v.sort_by_key(|l| l.id); Ok(v)
    }
    pub fn download_log(&self, log: &LogEntry, path: &std::path::Path, progress: Progress) -> Result<()> {
        if log.size == 0 { return Err(Error::Invalid("this log is empty".into())); }
        let part = path.with_extension("part"); let mut out = std::fs::File::create(&part)?; self.end_logs(); let r = self.pull(log, &mut out, progress);
        // The program may exit right after this, so give the link time to send it.
        self.end_logs(); std::thread::sleep(Duration::from_millis(60));
        match r { Ok(()) => { out.sync_all()?; std::fs::rename(&part, path)?; Ok(()) } Err(e) => { let _ = std::fs::remove_file(&part); Err(e) } }
    }
    fn pull(&self, log: &LogEntry, out: &mut std::fs::File, progress: Progress) -> Result<()> {
        let rx = self.hub.tap(Some(self.id.sys), &[120]); let n = log.size.div_ceil(CHUNK) as usize; let mut have = vec![false; n]; let (mut got, mut first) = (0usize, 0usize);
        let ask = |ofs: u32, cnt: u32| { let mut p = [0u8; 12]; p[..4].copy_from_slice(&ofs.to_le_bytes()); p[4..8].copy_from_slice(&cnt.to_le_bytes()); p[8..10].copy_from_slice(&log.id.to_le_bytes()); p[10] = self.id.sys; p[11] = self.id.comp; self.hub.send_raw(self.id.sys, 119, &p) };
        let mut buf = std::io::BufWriter::with_capacity(1 << 16, out); let mut pos = 0u64; ask(0, log.size); let (mut stalls, mut last_ui) = (0, Instant::now());
        while got < n {
            match rx.recv_timeout(Duration::from_millis(if stalls == 0 { 400 } else { 1000 })) {
                Ok(f) => {
                    let (ofs, id, c) = (f.u32(0), f.u16(4), f.u8(6).min(90) as usize); let i = (ofs / CHUNK) as usize;
                    if id != log.id || ofs % CHUNK != 0 || i >= n || have[i] || c == 0 { continue; }
                    let want = (log.size - ofs).min(CHUNK) as usize; if c < want { continue; }
                    let d: [u8; 90] = std::array::from_fn(|k| f.u8(7 + k));
                    if pos != ofs as u64 { buf.seek(SeekFrom::Start(ofs as u64))?; } buf.write_all(&d[..want])?; pos = ofs as u64 + want as u64;
                    have[i] = true; got += 1; stalls = 0;
                    if last_ui.elapsed().as_millis() > 50 || got == n { last_ui = Instant::now(); if !progress((got as u64 * CHUNK as u64).min(log.size as u64), log.size as u64) { return Err(Error::Cancelled); } }
                }
                Err(_) => {
                    stalls += 1; if stalls > 12 { return Err(Error::Timeout(format!("log {}", log.id))); }
                    if !progress((got as u64 * CHUNK as u64).min(log.size as u64), log.size as u64) { return Err(Error::Cancelled); }
                    while first < n && have[first] { first += 1; } let mut e = first; while e < n && !have[e] { e += 1; }
                    ask(first as u32 * CHUNK, (e - first) as u32 * CHUNK);
                }
            }
        }
        buf.flush()?; Ok(())
    }
    /// Deletes every log on the vehicle.
    pub fn erase_logs(&self) { self.hub.send_raw(self.id.sys, 121, &[self.id.sys, self.id.comp]); }
}
