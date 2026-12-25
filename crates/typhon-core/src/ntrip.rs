//! RTK corrections: NTRIP client and RTCM injection (GPS_RTCM_DATA).
use crate::Hub;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Split RTCM bytes into GPS_RTCM_DATA payloads: flags, len, data[180].
pub fn rtcm_payloads(data: &[u8], seq: u8) -> Vec<Vec<u8>> {
    if data.len() > 720 { return data.chunks(180).map(|c| pack(0, c)).collect(); }
    let frag = data.len() > 180; let mut v: Vec<Vec<u8>> = data.chunks(180).enumerate().map(|(i, c)| pack((seq & 31) << 3 | (i as u8) << 1 | frag as u8, c)).collect();
    // A fragmented message whose last piece is full needs an empty piece to mark the end.
    if frag && data.len() % 180 == 0 && v.len() < 4 { v.push(pack((seq & 31) << 3 | (v.len() as u8) << 1 | 1, &[])); }
    v
}
fn pack(flags: u8, c: &[u8]) -> Vec<u8> { let mut p = vec![0u8; 182]; p[0] = flags; p[1] = c.len() as u8; p[2..2 + c.len()].copy_from_slice(c); p }

/// Split off complete RTCM3 frames (0xD3, 10-bit length, CRC-24Q).
pub fn take_rtcm(buf: &mut Vec<u8>) -> Vec<Vec<u8>> {
    let mut out = vec![]; let mut i = 0;
    while i + 6 <= buf.len() {
        if buf[i] != 0xD3 || buf[i + 1] & 0xFC != 0 { i += 1; continue; }
        let n = 6 + (((buf[i + 1] & 3) as usize) << 8 | buf[i + 2] as usize); if i + n > buf.len() { break; }
        let f = &buf[i..i + n]; let c = crc24(&f[..n - 3]); if [(c >> 16) as u8, (c >> 8) as u8, c as u8] == f[n - 3..] { out.push(f.to_vec()); i += n; } else { i += 1; }
    }
    buf.drain(..i); out
}
fn crc24(d: &[u8]) -> u32 { d.iter().fold(0, |mut c, b| { c ^= (*b as u32) << 16; for _ in 0..8 { c <<= 1; if c & 0x1000000 != 0 { c ^= 0x1864CFB; } } c }) & 0xFFFFFF }

#[derive(Clone)]
pub struct NtripConfig { pub host: String, pub port: u16, pub mountpoint: String, pub user: String, pub password: String }
pub struct Ntrip { stop: Arc<AtomicBool>, pub bytes: Arc<AtomicU64>, pub status: Arc<Mutex<String>> }
impl Drop for Ntrip { fn drop(&mut self) { self.stop.store(true, Relaxed); } }
static SEQ: AtomicU8 = AtomicU8::new(0);

impl Hub {
    /// Send one RTCM message to every vehicle.
    pub fn inject_rtcm(&self, msg: &[u8]) { for p in rtcm_payloads(msg, SEQ.fetch_add(1, Relaxed)) { self.inner.send_raw(None, 233, &p); } }
    /// Stream corrections until the returned handle is dropped. The caster gets the first vehicle's position (GGA), which network mountpoints need.
    pub fn start_ntrip(&self, c: NtripConfig) -> Ntrip {
        let n = Ntrip { stop: Default::default(), bytes: Default::default(), status: Arc::new(Mutex::new("Connecting".into())) }; let (stop, bytes, status) = (n.stop.clone(), n.bytes.clone(), n.status.clone());
        let weak = Arc::downgrade(&self._guard); let inner = self.inner.clone();
        std::thread::spawn(move || while !stop.load(Relaxed) && weak.strong_count() > 0 {
            let r = session(&c, &stop, &bytes, &status, &|| { let v = inner.vehicles.read().unwrap(); v.values().find_map(|e| Some((e.state.lat?, e.state.lon?, e.state.alt_msl?))) }, &|m| for p in rtcm_payloads(m, SEQ.fetch_add(1, Relaxed)) { inner.send_raw(None, 233, &p); });
            if let Err(e) = r { *status.lock().unwrap() = e; } for _ in 0..50 { if stop.load(Relaxed) { break; } std::thread::sleep(Duration::from_millis(100)); }
        });
        n
    }
}
type Pos<'a> = &'a dyn Fn() -> Option<(f64, f64, f32)>;
fn session(c: &NtripConfig, stop: &AtomicBool, bytes: &AtomicU64, status: &Mutex<String>, pos: Pos, send: &dyn Fn(&[u8])) -> Result<(), String> {
    let e = |x: std::io::Error| format!("NTRIP: {x}"); let mut s = TcpStream::connect((c.host.as_str(), c.port)).map_err(e)?; s.set_read_timeout(Some(Duration::from_secs(1))).map_err(e)?;
    // One write: some casters read the request only once.
    let req = format!("GET /{} HTTP/1.0\r\nHost: {}\r\nUser-Agent: NTRIP {}\r\nAuthorization: Basic {}\r\nConnection: close\r\n\r\n", c.mountpoint, c.host, typhon_plan::USER_AGENT, b64(format!("{}:{}", c.user, c.password).as_bytes())); s.write_all(req.as_bytes()).map_err(e)?;
    let mut buf = vec![]; let mut b = [0u8; 4096]; let mut header = true; let mut idle = 0; let mut gga = std::time::Instant::now() - Duration::from_secs(60);
    while !stop.load(Relaxed) {
        if !header && gga.elapsed().as_secs() >= 10 { if let Some(p) = pos() { let _ = s.write_all(gga_line(p).as_bytes()); } gga = std::time::Instant::now(); }
        match s.read(&mut b) {
            Ok(0) => return Err("NTRIP: caster closed the connection".into()),
            Ok(n) => { idle = 0; buf.extend_from_slice(&b[..n]); bytes.fetch_add(n as u64, Relaxed); }
            Err(x) if matches!(x.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => { idle += 1; if idle > 30 { return Err("NTRIP: no data for 30 s".into()); } continue; }
            Err(x) => return Err(e(x)),
        }
        if header {
            let Some(p) = buf.windows(2).position(|w| w == b"\r\n") else { if buf.len() > 8192 { return Err("NTRIP: bad reply".into()); } continue };
            let line = String::from_utf8_lossy(&buf[..p]).into_owned(); if line.contains("401") { return Err("NTRIP: wrong user name or password".into()); }
            if line.starts_with("SOURCETABLE") { return Err(format!("NTRIP: mountpoint '{}' not found", c.mountpoint)); } if !line.contains("200") { return Err(format!("NTRIP: {line}")); }
            header = false; *status.lock().unwrap() = "Receiving corrections".into();
        }
        for m in take_rtcm(&mut buf) { send(&m); }
    }
    Ok(())
}
fn gga_line((lat, lon, alt): (f64, f64, f32)) -> String {
    let t = crate::now_us() / 1_000_000 % 86400; let dm = |v: f64| (v.abs().trunc(), v.abs().fract() * 60.0); let ((a, am), (o, om)) = (dm(lat), dm(lon));
    let b = format!("GPGGA,{:02}{:02}{:02}.00,{a:02.0}{am:07.4},{},{o:03.0}{om:07.4},{},1,12,1.0,{alt:.1},M,0.0,M,,", t / 3600, t / 60 % 60, t % 60, if lat < 0.0 { 'S' } else { 'N' }, if lon < 0.0 { 'W' } else { 'E' });
    format!("${b}*{:02X}\r\n", b.bytes().fold(0, |c, x| c ^ x))
}
fn b64(d: &[u8]) -> String { const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"; d.chunks(3).map(|c| { let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32; (0..4).map(|i| if i <= c.len() { T[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' }).collect::<String>() }).collect() }

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn base64() { assert_eq!(b64(b"user:pw"), "dXNlcjpwdw=="); assert_eq!(b64(b"abc"), "YWJj"); }
    #[test] fn fragments() { let p = rtcm_payloads(&[1; 200], 5); assert_eq!((p.len(), p[0][0], p[1][0], p[1][1]), (2, 41, 43, 20)); assert_eq!(rtcm_payloads(&[1; 360], 0).len(), 3); assert_eq!(rtcm_payloads(&[1; 50], 0)[0][0] & 1, 0); }
    #[test] fn rtcm_split() { let mut f = vec![0xD3, 0, 2, 7, 8]; let c = crc24(&f); f.extend([(c >> 16) as u8, (c >> 8) as u8, c as u8]); let mut b = vec![0xD3, 9]; b.extend(&f); b.extend(&f[..4]); assert_eq!(take_rtcm(&mut b), vec![f.clone()]); assert_eq!(b.len(), 4); }
    #[test] fn gga() { let g = gga_line((-35.5, 149.25, 584.0)); assert!(g.contains(",3530.0000,S,14915.0000,E,1,"), "{g}"); }
}
