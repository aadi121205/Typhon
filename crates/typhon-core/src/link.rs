//! Byte transports: serial, TCP, UDP, and log replay. Each link has a reader and a writer thread and reconnects by itself.
use std::collections::HashMap;
use std::fmt;
use std::io;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Mutex;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkSpec {
    Serial { path: PathBuf, baud: u32 },
    Tcp { host: String, port: u16 },
    /// Listen; vehicles are answered at the address they send from.
    UdpIn { bind: String, port: u16 },
    UdpOut { host: String, port: u16 },
    Replay { path: PathBuf },
}

impl fmt::Display for LinkSpec {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Serial { path, baud } => write!(f, "serial:{}:{baud}", path.display()),
            Self::Tcp { host, port } => write!(f, "tcp:{host}:{port}"),
            Self::UdpIn { bind, port } => write!(f, "udpin:{bind}:{port}"),
            Self::UdpOut { host, port } => write!(f, "udpout:{host}:{port}"),
            Self::Replay { path } => write!(f, "replay:{}", path.display()),
        }
    }
}

impl FromStr for LinkSpec {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let s = s.trim();
        let hp = |r: &str, dh: &str, dp: u16| -> Result<(String, u16), String> {
            match r.rsplit_once(':') {
                Some((h, p)) => Ok((if h.is_empty() { dh.into() } else { h.trim_matches(['[', ']']).to_string() }, p.parse().map_err(|_| format!("bad port in '{s}'"))?)),
                None => match r.parse::<u16>() { Ok(p) => Ok((dh.into(), p)), Err(_) if r.is_empty() => Ok((dh.into(), dp)), Err(_) => Ok((r.into(), dp)) },
            }
        };
        let serial = |r: &str| -> Result<Self, String> {
            let (p, b) = match r.rsplit_once([':', ',']) {
                Some((p, b)) if !b.is_empty() && b.chars().all(|c| c.is_ascii_digit()) => (p, b.parse().map_err(|_| format!("bad baud rate '{b}'"))?),
                _ => (r, 115_200),
            };
            Ok(Self::Serial { path: p.into(), baud: b })
        };
        if s.starts_with("/dev/") { return serial(s); }
        let (k, r) = s.split_once(':').ok_or_else(|| format!("'{s}' is not a connection; try udp:14550, tcp:127.0.0.1:5760 or /dev/ttyACM0:115200"))?;
        match k.to_ascii_lowercase().as_str() {
            "serial" => serial(r),
            "tcp" => { let (host, port) = hp(r, "127.0.0.1", 5760)?; Ok(Self::Tcp { host, port }) }
            "udp" | "udpin" => { let (bind, port) = hp(r, "0.0.0.0", 14550)?; Ok(Self::UdpIn { bind, port }) }
            "udpout" => { let (host, port) = hp(r, "127.0.0.1", 14550)?; Ok(Self::UdpOut { host, port }) }
            "replay" | "file" => Ok(Self::Replay { path: r.into() }),
            _ => Err(format!("unknown connection type '{k}' (use serial, tcp, udp, udpout or replay)")),
        }
    }
}

pub(crate) enum Conn {
    Stream(OwnedFd),
    Udp { sock: UdpSocket, fixed: Option<SocketAddr>, peers: Mutex<HashMap<u8, SocketAddr>> },
}

fn poll(fd: RawFd, ev: i16, ms: i32) -> io::Result<bool> {
    let mut p = libc::pollfd { fd, events: ev, revents: 0 };
    match unsafe { libc::poll(&mut p, 1, ms) } {
        -1 => { let e = io::Error::last_os_error(); if e.kind() == io::ErrorKind::Interrupted { Ok(false) } else { Err(e) } }
        0 => Ok(false),
        _ if p.revents & (libc::POLLERR | libc::POLLNVAL) != 0 => Err(io::Error::new(io::ErrorKind::BrokenPipe, "device closed")),
        _ => Ok(true),
    }
}

impl Conn {
    pub fn open(spec: &LinkSpec) -> io::Result<Conn> {
        match spec {
            LinkSpec::Serial { path, baud } => open_serial(path, *baud).map(Conn::Stream),
            LinkSpec::Tcp { host, port } => {
                let mut last = io::Error::new(io::ErrorKind::NotFound, "no address found");
                for a in (host.as_str(), *port).to_socket_addrs()? {
                    match TcpStream::connect_timeout(&a, Duration::from_secs(3)) {
                        Ok(s) => { s.set_nodelay(true)?; s.set_nonblocking(true)?; return Ok(Conn::Stream(s.into())); }
                        Err(e) => last = e,
                    }
                }
                Err(last)
            }
            LinkSpec::UdpIn { bind, port } => {
                let sock = UdpSocket::bind((bind.as_str(), *port))?;
                Ok(Conn::Udp { sock, fixed: None, peers: Default::default() })
            }
            LinkSpec::UdpOut { host, port } => {
                let a = (host.as_str(), *port).to_socket_addrs()?.next().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no address found"))?;
                let sock = UdpSocket::bind(if a.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })?;
                Ok(Conn::Udp { sock, fixed: Some(a), peers: Default::default() })
            }
            LinkSpec::Replay { .. } => Err(io::Error::new(io::ErrorKind::Unsupported, "replay links have no device")),
        }
    }
    fn fd(&self) -> RawFd { match self { Conn::Stream(f) => f.as_raw_fd(), Conn::Udp { sock, .. } => sock.as_raw_fd() } }

    /// Ok(None) on timeout.
    pub fn read(&self, buf: &mut [u8], ms: i32) -> io::Result<Option<(usize, Option<SocketAddr>)>> {
        if !poll(self.fd(), libc::POLLIN, ms)? { return Ok(None); }
        match self {
            Conn::Stream(f) => {
                let n = unsafe { libc::read(f.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
                match n {
                    0 => Err(io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed by the other side")),
                    n if n > 0 => Ok(Some((n as usize, None))),
                    _ => { let e = io::Error::last_os_error(); if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) { Ok(None) } else { Err(e) } }
                }
            }
            Conn::Udp { sock, .. } => match sock.recv_from(buf) {
                Ok((n, a)) => Ok(Some((n, Some(a)))),
                // An ICMP "port unreachable" from an earlier send; the peer may come back.
                Err(e) if matches!(e.kind(), io::ErrorKind::ConnectionRefused | io::ErrorKind::Interrupted) => Ok(None),
                Err(e) => Err(e),
            },
        }
    }
    pub fn learn(&self, sys: u8, a: SocketAddr) {
        if let Conn::Udp { fixed: None, peers, .. } = self { peers.lock().unwrap().insert(sys, a); }
    }
    pub fn write(&self, data: &[u8], target: u8) -> io::Result<()> {
        match self {
            Conn::Stream(f) => {
                let mut d = data;
                while !d.is_empty() {
                    if !poll(f.as_raw_fd(), libc::POLLOUT, 1000)? { return Err(io::Error::new(io::ErrorKind::TimedOut, "write timed out")); }
                    let n = unsafe { libc::write(f.as_raw_fd(), d.as_ptr().cast(), d.len()) };
                    if n < 0 { let e = io::Error::last_os_error(); if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) { continue; } return Err(e); }
                    d = &d[n as usize..];
                }
                Ok(())
            }
            Conn::Udp { sock, fixed: Some(a), .. } => { let _ = sock.send_to(data, a); Ok(()) }
            Conn::Udp { sock, peers, .. } => {
                let p = peers.lock().unwrap();
                if let Some(a) = p.get(&target) { let _ = sock.send_to(data, a); return Ok(()); }
                let mut all: Vec<_> = p.values().collect(); all.sort(); all.dedup();
                for a in all { let _ = sock.send_to(data, a); }
                Ok(())
            }
        }
    }
}

fn open_serial(path: &std::path::Path, baud: u32) -> io::Result<OwnedFd> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "bad path"))?;
    let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDWR | libc::O_NOCTTY | libc::O_NONBLOCK | libc::O_CLOEXEC) };
    if fd < 0 {
        let e = io::Error::last_os_error();
        return Err(if e.kind() == io::ErrorKind::PermissionDenied { io::Error::new(e.kind(), format!("no permission to open {}; add your user to the 'dialout' group", path.display())) } else { e });
    }
    let own = unsafe { OwnedFd::from_raw_fd(fd) };
    unsafe {
        if libc::ioctl(fd, libc::TIOCEXCL) != 0 { return Err(io::Error::last_os_error()); }
        let mut t: libc::termios2 = std::mem::zeroed();
        if libc::ioctl(fd, libc::TCGETS2, &mut t) != 0 { return Err(io::Error::last_os_error()); }
        t.c_iflag = 0; t.c_oflag = 0; t.c_lflag = 0;
        t.c_cflag = libc::CS8 | libc::CREAD | libc::CLOCAL | libc::BOTHER;
        t.c_ispeed = baud; t.c_ospeed = baud;
        t.c_cc[libc::VMIN] = 0; t.c_cc[libc::VTIME] = 0;
        if libc::ioctl(fd, libc::TCSETS2, &t) != 0 { return Err(io::Error::last_os_error()); }
    }
    Ok(own)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_specs() {
        for (i, o) in [("udp:14550", "udpin:0.0.0.0:14550"), ("tcp:10.0.0.2", "tcp:10.0.0.2:5760"), ("/dev/ttyACM0", "serial:/dev/ttyACM0:115200"),
            ("/dev/ttyUSB0,57600", "serial:/dev/ttyUSB0:57600"), ("udpout:10.0.0.1:14551", "udpout:10.0.0.1:14551")] {
            let s: LinkSpec = i.parse().unwrap(); assert_eq!(s.to_string(), o); assert_eq!(o.parse::<LinkSpec>().unwrap(), s);
        }
        assert!("banana".parse::<LinkSpec>().is_err()); assert!("tcp:x:99999".parse::<LinkSpec>().is_err());
    }
}
