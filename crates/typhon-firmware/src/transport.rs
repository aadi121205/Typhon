//! Byte transport used by the bootloader and radio code, and its serial port implementation.

use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::fs::{Mode, OFlags};
use rustix::termios::{self, OptionalActions, QueueSelector};
use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Time since an arbitrary fixed moment in this process.
pub fn monotonic() -> Duration {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed()
}

/// A serial-like byte stream. Time goes through the transport so that simulations run instantly.
pub trait Transport {
    /// Read what is available, waiting up to `timeout` for the first byte. `Ok(0)` means nothing came.
    /// A device that went away is an error.
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize>;
    fn write_all(&mut self, data: &[u8]) -> io::Result<()>;
    /// Discard received bytes that have not been read.
    fn clear_input(&mut self) -> io::Result<()>;
    /// Change speed once everything written so far has left.
    fn set_baud(&mut self, baud: u32) -> io::Result<()>;
    fn now(&self) -> Duration {
        monotonic()
    }
    fn sleep(&mut self, time: Duration) {
        std::thread::sleep(time);
    }
}

impl<T: Transport + ?Sized> Transport for Box<T> {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        (**self).read(buf, timeout)
    }
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        (**self).write_all(data)
    }
    fn clear_input(&mut self) -> io::Result<()> {
        (**self).clear_input()
    }
    fn set_baud(&mut self, baud: u32) -> io::Result<()> {
        (**self).set_baud(baud)
    }
    fn now(&self) -> Duration {
        (**self).now()
    }
    fn sleep(&mut self, time: Duration) {
        (**self).sleep(time)
    }
}

/// A Linux serial port in raw 8N1 mode without flow control, locked against other openers.
#[derive(Debug)]
pub struct SerialPort {
    fd: OwnedFd,
    baud: u32,
    /// When the bytes written so far should have left the UART.
    sent_by: Duration,
}

const WRITE_TIMEOUT: Duration = Duration::from_secs(2);

fn unplugged() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "the device was unplugged")
}

impl SerialPort {
    pub fn open(path: impl AsRef<Path>, baud: u32) -> io::Result<Self> {
        let flags = OFlags::RDWR | OFlags::NOCTTY | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let fd = rustix::fs::open(path.as_ref(), flags, Mode::empty())?;
        if !termios::isatty(&fd) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a serial port",
            ));
        }
        termios::ioctl_tiocexcl(&fd)?;
        let mut port = Self {
            fd,
            baud,
            sent_by: Duration::ZERO,
        };
        port.configure(baud)?;
        termios::tcflush(&port.fd, QueueSelector::IOFlush)?;
        Ok(port)
    }

    fn configure(&mut self, baud: u32) -> io::Result<()> {
        use termios::ControlModes as C;
        let mut t = termios::tcgetattr(&self.fd)?;
        t.make_raw();
        t.control_modes |= C::CLOCAL | C::CREAD;
        t.control_modes &= !(C::CRTSCTS | C::CSTOPB | C::PARENB);
        t.set_speed(baud)?;
        termios::tcsetattr(&self.fd, OptionalActions::Now, &t)?;
        self.baud = baud;
        Ok(())
    }

    /// Wait until the port is ready for `what`. `Ok(false)` on timeout.
    fn wait(&self, what: PollFlags, timeout: Duration) -> io::Result<bool> {
        let deadline = monotonic() + timeout;
        loop {
            let left = deadline.saturating_sub(monotonic());
            let spec = Timespec {
                tv_sec: left.as_secs() as _,
                tv_nsec: left.subsec_nanos() as _,
            };
            let mut fds = [PollFd::new(&self.fd, what)];
            match poll(&mut fds, Some(&spec)) {
                Ok(0) => return Ok(false),
                Ok(_) => {
                    let got = fds[0].revents();
                    if got.intersects(what) {
                        return Ok(true);
                    }
                    return Err(unplugged());
                }
                Err(rustix::io::Errno::INTR) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
}

impl Transport for SerialPort {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        if buf.is_empty() || !self.wait(PollFlags::IN, timeout)? {
            return Ok(0);
        }
        match rustix::io::read(&self.fd, buf) {
            // Readable but empty means the device hung up.
            Ok(0) => Err(unplugged()),
            Ok(n) => Ok(n),
            Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => Ok(0),
            Err(rustix::io::Errno::IO | rustix::io::Errno::NXIO | rustix::io::Errno::NODEV) => {
                Err(unplugged())
            }
            Err(e) => Err(e.into()),
        }
    }

    fn write_all(&mut self, mut data: &[u8]) -> io::Result<()> {
        let on_wire =
            Duration::from_secs_f64(data.len() as f64 * 10.0 / f64::from(self.baud.max(1)));
        self.sent_by = self.sent_by.max(monotonic()) + on_wire;
        while !data.is_empty() {
            if !self.wait(PollFlags::OUT, WRITE_TIMEOUT)? {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the port does not accept data",
                ));
            }
            match rustix::io::write(&self.fd, data) {
                Ok(n) => data = &data[n..],
                Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => {}
                Err(rustix::io::Errno::IO | rustix::io::Errno::NXIO | rustix::io::Errno::NODEV) => {
                    return Err(unplugged())
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    fn clear_input(&mut self) -> io::Result<()> {
        Ok(termios::tcflush(&self.fd, QueueSelector::IFlush)?)
    }

    fn set_baud(&mut self, baud: u32) -> io::Result<()> {
        // tcdrain() can block forever on a device that stopped reading, so wait by the clock.
        let left = self.sent_by.saturating_sub(monotonic());
        if !left.is_zero() {
            std::thread::sleep(left + Duration::from_millis(10));
        }
        self.configure(baud)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::pty;
    use std::os::unix::ffi::OsStrExt;

    /// Exercises the serial code on a pseudo-terminal; no hardware is involved.
    #[test]
    fn works_on_a_pty() {
        let master = pty::openpt(pty::OpenptFlags::RDWR | pty::OpenptFlags::NOCTTY).unwrap();
        pty::grantpt(&master).unwrap();
        pty::unlockpt(&master).unwrap();
        let name = pty::ptsname(&master, Vec::new()).unwrap();
        let path = Path::new(std::ffi::OsStr::from_bytes(name.as_bytes())).to_owned();
        let mut port = SerialPort::open(&path, 115_200).unwrap();

        let mut buf = [0; 16];
        assert_eq!(port.read(&mut buf, Duration::from_millis(5)).unwrap(), 0);
        port.write_all(b"\x21\x20\r\n\x03").unwrap();
        let n = rustix::io::read(&master, &mut buf).unwrap();
        assert_eq!(
            &buf[..n],
            b"\x21\x20\r\n\x03",
            "raw mode passes control bytes through"
        );
        rustix::io::write(&master, b"\x12\x10\r").unwrap();
        assert_eq!(port.read(&mut buf, Duration::from_secs(1)).unwrap(), 3);
        assert_eq!(&buf[..3], b"\x12\x10\r");
        port.set_baud(921_600).unwrap();
        rustix::io::write(&master, b"old").unwrap();
        port.clear_input().unwrap();
        assert_eq!(port.read(&mut buf, Duration::from_millis(5)).unwrap(), 0);
        drop(master);
        assert!(
            port.read(&mut buf, Duration::from_secs(1)).is_err(),
            "hang-up is an error"
        );
        assert!(SerialPort::open("/dev/null", 57_600).is_err());
    }
}
