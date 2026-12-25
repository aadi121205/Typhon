//! A pretend u-blox base receiver on a local TCP port, for tests and examples.
use super::{ubx, value_len, Chip, Demux, Packet};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What the receiver has been told.
#[derive(Debug, Clone, Default)]
pub struct Told {
    /// F9 configuration items.
    pub keys: BTreeMap<u32, u64>,
    /// The layer bits of each CFG-VALSET.
    pub layers: Vec<u8>,
    /// M8 message rates by class and id.
    pub rates: BTreeMap<(u8, u8), u8>,
    pub tmode3: Vec<u8>,
    /// CFG-CFG was received.
    pub saved: bool,
    /// Refuse every setting.
    pub refuse: bool,
}

/// Starts a receiver that surveys one "second" every `second`. Returns its port and what it was told.
pub fn spawn(chip: Chip, second: Duration) -> std::io::Result<(u16, Arc<Mutex<Told>>)> {
    let l = TcpListener::bind("127.0.0.1:0")?;
    let port = l.local_addr()?.port();
    let told = Arc::new(Mutex::new(Told::default()));
    let t = told.clone();
    std::thread::spawn(move || for c in l.incoming() { if let Ok(c) = c { serve(c, chip, second, &t); } });
    Ok((port, told))
}

fn lock(m: &Mutex<Told>) -> std::sync::MutexGuard<'_, Told> { m.lock().unwrap_or_else(|e| e.into_inner()) }

/// Canberra, on the ellipsoid.
const ECEF: [f64; 3] = [-4_472_435.0, 2_669_339.0, -3_670_932.0];

fn serve(mut c: std::net::TcpStream, chip: Chip, second: Duration, told: &Mutex<Told>) {
    let _ = c.set_read_timeout(Some(Duration::from_millis(10)));
    let (mut demux, mut buf) = (Demux::default(), [0u8; 4096]);
    // The survey runs from the moment time mode was switched on.
    let (mut since, mut next, mut epoch) = (None::<Instant>, Instant::now(), 0u32);
    loop {
        match c.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => for p in demux.push(&buf[..n]) {
                let Packet::Ubx { class, id, payload } = p else { continue };
                let mut out = vec![];
                let mut t = lock(told);
                match (class, id) {
                    (0x0a, 0x04) => {
                        let (module, ver) = if chip == Chip::F9 { ("ZED-F9P", "27.31") } else { ("NEO-M8P-2", "20.30") };
                        let mut v = vec![0u8; 40];
                        v[..9].copy_from_slice(b"EXT SIM 1");
                        for s in [format!("FWVER=SIM {ver}"), format!("PROTVER={ver}"), format!("MOD={module}")] { let mut e = s.into_bytes(); e.resize(30, 0); v.extend(e); }
                        out.extend(ubx(0x0a, 0x04, &v));
                    }
                    (0x06, _) => {
                        if t.refuse { out.extend(ubx(0x05, 0x00, &[class, id])); } else {
                            let mut mode = None;
                            match id {
                                0x8a if chip == Chip::F9 && payload.len() >= 4 => {
                                    t.layers.push(payload[1]);
                                    let mut i = 4;
                                    while i + 4 < payload.len() {
                                        let k = u32::from_le_bytes([payload[i], payload[i + 1], payload[i + 2], payload[i + 3]]);
                                        let n = value_len(k);
                                        let mut v = [0u8; 8];
                                        let Some(b) = payload.get(i + 4..i + 4 + n) else { break };
                                        v[..n].copy_from_slice(b);
                                        t.keys.insert(k, u64::from_le_bytes(v));
                                        if k == 0x20030001 { mode = Some(v[0]); }
                                        i += 4 + n;
                                    }
                                }
                                0x01 if payload.len() == 3 => { t.rates.insert((payload[0], payload[1]), payload[2]); }
                                0x71 if chip == Chip::M8P && payload.len() == 40 => { mode = Some(payload[2]); t.tmode3 = payload.clone(); }
                                0x09 => t.saved = true,
                                _ => { out.extend(ubx(0x05, 0x00, &[class, id])); }
                            }
                            if let Some(m) = mode { since = (m != 0).then(Instant::now); }
                            if out.is_empty() { out.extend(ubx(0x05, 0x01, &[class, id])); }
                        }
                    }
                    _ => {}
                }
                drop(t);
                if c.write_all(&out).is_err() { return; }
            },
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => return,
        }
        if Instant::now() < next { continue; }
        next = Instant::now() + second;
        epoch += 1;
        let out = report(chip, &lock(told), since.map(|s| (s.elapsed().as_secs_f64() / second.as_secs_f64()) as u32), epoch);
        if c.write_all(&out).is_err() { return; }
    }
}

/// One epoch of output.
fn report(chip: Chip, t: &Told, seconds: Option<u32>, epoch: u32) -> Vec<u8> {
    let mut out = b"$GNGGA,000000.00,,,,,0,00,99.99,,,,,,*7A\r\n".to_vec();
    let mut pvt = [0u8; 92];
    (pvt[20], pvt[23]) = (3, 17);
    out.extend(ubx(0x01, 0x07, &pvt));
    let (mode, min_s, limit) = match chip {
        Chip::F9 => { let k = |k| t.keys.get(&k).copied().unwrap_or(0); (k(0x20030001) as u8, k(0x40030010) as u32, k(0x40030011) as f64 * 1e-4) }
        Chip::M8P if t.tmode3.len() == 40 => { let u = |i: usize| u32::from_le_bytes([t.tmode3[i], t.tmode3[i + 1], t.tmode3[i + 2], t.tmode3[i + 3]]); (t.tmode3[2], u(24), u(28) as f64 * 1e-4) }
        Chip::M8P => (0, 0, 0.0),
    };
    let Some(seconds) = seconds else { return out };
    let accuracy = 12.0 / (1.0 + seconds as f64);
    let valid = mode == 2 || (mode == 1 && seconds >= min_s && accuracy <= limit);
    if mode == 1 {
        let mut p = [0u8; 40];
        p[8..12].copy_from_slice(&seconds.to_le_bytes());
        for (i, m) in ECEF.iter().enumerate() { p[12 + 4 * i..16 + 4 * i].copy_from_slice(&((m * 100.0) as i32).to_le_bytes()); }
        p[28..32].copy_from_slice(&((accuracy * 1e4) as u32).to_le_bytes());
        p[32..36].copy_from_slice(&seconds.to_le_bytes());
        (p[36], p[37]) = (valid as u8, !valid as u8);
        out.extend(ubx(0x01, 0x3b, &p));
    }
    // (type, payload length, M8 id, F9 USB key). Lengths are typical, large ones need several MAVLink messages.
    for (kind, len, id, key) in [(1005u16, 19, 0x05, 0x209102c0u32), (1074, 230, 0x4a, 0x20910361), (1084, 150, 0x54, 0x20910366), (1094, 170, 0, 0x2091036b), (1124, 200, 0x7c, 0x20910370), (1230, 12, 0xe6, 0x20910306)] {
        let every = match chip { Chip::F9 => t.keys.get(&key).copied().unwrap_or(0) as u32, Chip::M8P => *t.rates.get(&(0xf5, id)).unwrap_or(&0) as u32 };
        if every == 0 || epoch % every != 0 || (kind == 1005 && !valid) { continue; }
        out.extend(rtcm(kind, len));
    }
    out
}

/// A frame of the given message number with a good CRC and nothing else of meaning.
pub fn rtcm(kind: u16, len: usize) -> Vec<u8> {
    let mut f = vec![0xD3, (len >> 8) as u8, len as u8, (kind >> 4) as u8, (kind << 4) as u8];
    f.resize(3 + len.max(2), 0x55);
    let crc = f.iter().fold(0u32, |mut c, b| { c ^= (*b as u32) << 16; for _ in 0..8 { c <<= 1; if c & 0x100_0000 != 0 { c ^= 0x186_4CFB; } } c }) & 0xFF_FFFF;
    f.extend([(crc >> 16) as u8, (crc >> 8) as u8, crc as u8]);
    f
}
