//! Live check of routing, forwarding, serial, NTRIP and signing: `linkcheck PLANE_ADDR ROVER_ADDR THROWAWAY_COPTER_ADDR`. SITL only.
use std::io::{Read, Write};
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};
use typhon_core::{ntrip::NtripConfig, *};
fn wait(s: f32, f: impl Fn() -> bool) -> bool { let e = Instant::now() + Duration::from_secs_f32(s); while !f() { if Instant::now() > e { return false; } std::thread::sleep(Duration::from_millis(30)); } true }
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect(); let mut bad = 0; let mut ck = |n: &str, ok: bool, d: String| { println!("{} {n} {d}", if ok { "ok  " } else { "FAIL" }); bad += !ok as i32; };
    // Two vehicles, mirrored to a second station over one UDP port.
    let h1 = Hub::new(); for x in &a[..2] { h1.connect(x.parse().unwrap()); } let h2 = Hub::new(); h2.set_gcs_sysid(254); h2.connect("udpin:127.0.0.1:14997".parse().unwrap()); h1.forward("udpout:127.0.0.1:14997".parse().unwrap());
    ck("two vehicles", wait(10.0, || h1.vehicle_ids().len() == 2), format!("{:?}", h1.vehicle_ids()));
    ck("both through one forwarded port", wait(10.0, || h2.vehicle_ids().len() == 2), format!("{:?}", h2.vehicle_ids()));
    for id in h2.vehicle_ids() { let v = h2.vehicle(id); let m = if v.state().unwrap().class == VehicleClass::Plane { "CIRCLE" } else { "MANUAL" }; let r = v.set_mode(m); let other = h1.vehicle(id); let seen = wait(3.0, || other.state().unwrap().mode == m); ck("command through forward", r.is_ok() && seen, format!("{id:?} {r:?}")); let p = v.fetch_params(&mut |_, _| true).map(|p| p.len()); ck("params through forward", p.is_ok(), format!("{p:?}")); }
    // NTRIP: fake caster on loopback, corrections must leave as GPS_RTCM_DATA.
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap(); let port = l.local_addr().unwrap().port();
    let caster = std::thread::spawn(move || { let (mut s, _) = l.accept().unwrap(); let mut b = [0u8; 2048]; let n = s.read(&mut b).unwrap(); let req = String::from_utf8_lossy(&b[..n]).into_owned(); s.write_all(b"ICY 200 OK\r\n\r\n").unwrap(); let mut f = vec![0xD3, 0, 200]; f.extend([7u8; 200]); let c = f.iter().fold(0u32, |mut c, b| { c ^= (*b as u32) << 16; for _ in 0..8 { c <<= 1; if c & 0x1000000 != 0 { c ^= 0x1864CFB } } c }); f.extend([(c >> 16) as u8, (c >> 8) as u8, c as u8]); for _ in 0..5 { s.write_all(&f).unwrap(); std::thread::sleep(Duration::from_millis(200)); } s.set_read_timeout(Some(Duration::from_secs(2))).ok(); let n = s.read(&mut b).unwrap_or(0); (req, String::from_utf8_lossy(&b[..n]).into_owned()) });
    let tx0 = h1.links()[0].tx_bytes; let nt = h1.start_ntrip(NtripConfig { host: "127.0.0.1".into(), port, mountpoint: "TEST".into(), user: "u".into(), password: "p".into() }); let (req, gga) = caster.join().unwrap();
    ck("ntrip", nt.bytes.load(Relaxed) >= 1000 && h1.links()[0].tx_bytes > tx0 + 900 && req.starts_with("GET /TEST") && gga.contains("$GPGGA"), format!("{} bytes, gga {:?}", nt.bytes.load(Relaxed), gga.trim())); drop(nt);
    drop(h2); drop(h1); std::thread::sleep(Duration::from_millis(400));
    // Serial: a pseudo-terminal bridged to SITL.
    let (mut m, path) = unsafe { let (mut m, mut s) = (0, 0); let mut n = [0i8; 64]; assert_eq!(libc::openpty(&mut m, &mut s, n.as_mut_ptr().cast(), std::ptr::null_mut(), std::ptr::null_mut()), 0); let mut t: libc::termios = std::mem::zeroed(); libc::cfmakeraw(&mut t); libc::tcsetattr(s, libc::TCSANOW, &t); use std::os::fd::FromRawFd; (std::fs::File::from_raw_fd(m), std::ffi::CStr::from_ptr(n.as_ptr().cast()).to_str().unwrap().to_string()) };
    let mut t = std::net::TcpStream::connect(a[0].rsplit_once("tcp:").unwrap().1).unwrap(); let (mut m2, mut t2) = (m.try_clone().unwrap(), t.try_clone().unwrap()); std::thread::spawn(move || std::io::copy(&mut t, &mut m)); std::thread::spawn(move || { let mut b = [0u8; 512]; while let Ok(n) = m2.read(&mut b) { if t2.write_all(&b[..n]).is_err() { break; } } });
    let h = Hub::new(); h.connect(format!("serial:{path}:921600").parse().unwrap()); let v = h.wait_vehicle(None, Duration::from_secs(8)); let p = v.as_ref().map(|v| v.fetch_params(&mut |_, _| true).map(|p| p.len())); ck("serial (pty)", matches!(p, Some(Ok(n)) if n > 1000), format!("{p:?} {:?}", h.links()[0].state)); drop(v); drop(h);
    // Signing, on a throwaway vehicle. ArduPilot trusts its first port (USB), so enforcement is checked on the second (port + 2).
    if let Some(x) = a.get(2) {
        let h = Hub::new(); h.connect(x.parse().unwrap()); let v = h.wait_vehicle(None, Duration::from_secs(10)).expect("throwaway vehicle"); let k = [42u8; 32]; v.setup_signing(&k); std::thread::sleep(Duration::from_millis(800));
        let (host, port) = x.rsplit_once(':').unwrap(); let r = Hub::new(); r.connect(format!("{host}:{}", port.parse::<u16>().unwrap() + 2).parse().unwrap()); let w = r.wait_vehicle(None, Duration::from_secs(10)).expect("second port");
        let try_mode = |m: &str| w.set_mode(m); let unsigned = try_mode("ALT_HOLD"); r.set_signing_key(Some([1; 32])); let wrong = try_mode("ALT_HOLD"); r.set_signing_key(Some(k)); let signed = try_mode("ALT_HOLD");
        ck("signing enforced", unsigned.is_err() && wrong.is_err() && signed.is_ok(), format!("unsigned {unsigned:?}, wrong key {wrong:?}, right key {signed:?}"));
    }
    std::process::exit(bad);
}
