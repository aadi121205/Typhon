//! A pair of simulated SiK radios on a pseudo-terminal, for trying `typhon radio` without hardware.
//!
//! usage: sik_sim [--encryption] [--no-remote] [--firmware out.ihx]
//! Prints the path of the port, then serves it until killed. `--firmware` also writes a firmware file that
//! the simulated bootloader accepts.
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::{io, pty, termios};
use std::time::{Duration, Instant};
use typhon_firmware::sim::{radio_firmware, SimRadio};
use typhon_firmware::transport::Transport;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |f: &str| args.iter().any(|a| a == f);
    let mut radio = SimRadio::new();
    if has("--encryption") {
        radio = radio.with_encryption();
    }
    if has("--no-remote") {
        radio.state().remote = None;
    }
    if let Some(i) = args.iter().position(|a| a == "--firmware") {
        std::fs::write(&args[i + 1], radio_firmware(8000, false))?;
    }
    let master = pty::openpt(pty::OpenptFlags::RDWR | pty::OpenptFlags::NOCTTY)?;
    pty::grantpt(&master)?;
    pty::unlockpt(&master)?;
    let name = pty::ptsname(&master, Vec::new())?;
    let path = name.to_str()?.to_string();
    // Held open so that a client closing does not hang up the line, and to lift the exclusive lock a client
    // takes, which on a pseudo-terminal would otherwise outlive it.
    let slave = std::fs::OpenOptions::new().read(true).write(true).open(&path)?;
    let mut settings = termios::tcgetattr(&slave)?;
    settings.make_raw();
    settings.set_speed(57_600)?;
    termios::tcsetattr(&slave, termios::OptionalActions::Now, &settings)?;
    println!("{path}");

    let mut port = radio.clone();
    let mut last = Instant::now();
    let mut buf = [0; 512];
    loop {
        let tick = Timespec {
            tv_sec: 0,
            tv_nsec: 5_000_000,
        };
        let mut fds = [PollFd::new(&master, PollFlags::IN)];
        let _ = poll(&mut fds, Some(&tick));
        // Simulated time follows the clock.
        let now = Instant::now();
        port.sleep(now - last);
        last = now;
        termios::ioctl_tiocnxcl(&slave)?;
        if fds[0].revents().contains(PollFlags::IN) {
            let n = io::read(&master, &mut buf)?;
            port.set_baud(termios::tcgetattr(&master)?.output_speed())?;
            port.write_all(&buf[..n])?;
        }
        // Reading with no wait hands out what is due without moving time.
        while let Ok(n @ 1..) = port.read(&mut buf, Duration::ZERO) {
            // Telemetry nobody reads must not block the simulator.
            let mut fds = [PollFd::new(&master, PollFlags::OUT)];
            if poll(&mut fds, Some(&tick)).unwrap_or(0) == 0 {
                break;
            }
            io::write(&master, &buf[..n])?;
        }
    }
}
