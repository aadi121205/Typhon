//! `loginfo LOG [EXPRESSION | --csv MESSAGE]`: summary, analysis and timing of a `.bin`, `.log` or `.tlog`.

use std::collections::BTreeMap;
use std::time::Instant;

use typhon_logs::{DataflashLog, Error, SpectrumOptions, Tlog};

fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(path) = args.first() else {
        eprintln!("usage: loginfo LOG [EXPRESSION | --csv MESSAGE]");
        std::process::exit(2);
    };
    let start = Instant::now();
    if path.to_lowercase().ends_with(".tlog") {
        let log = Tlog::open(path)?;
        let mut counts: BTreeMap<(u8, u8, u32), usize> = BTreeMap::new();
        let mut it = log.iter();
        let mut times = None;
        for r in it.by_ref() {
            *counts.entry((r.sysid, r.compid, r.msgid)).or_default() += 1;
            times = Some((times.map_or(r.time_us, |t: (u64, u64)| t.0), r.time_us));
        }
        println!(
            "{} frames, {} bytes skipped, {:.0?}",
            counts.values().sum::<usize>(),
            it.skipped_bytes(),
            start.elapsed()
        );
        if let Some((a, b)) = times {
            println!("UTC {:.3} to {:.3}", a as f64 * 1e-6, b as f64 * 1e-6);
        }
        for ((sys, comp, id), n) in counts {
            println!("  {sys:3}/{comp:<3} msgid {id:<6} {n}");
        }
        return Ok(());
    }

    let log = DataflashLog::open(path)?;
    let indexed = start.elapsed();
    match args.get(1).map(String::as_str) {
        Some("--csv") => {
            let name = args.get(2).map(String::as_str).unwrap_or("MSG");
            return log.write_csv(name, None, &mut std::io::stdout().lock());
        }
        Some(expression) => {
            for (t, v) in log.eval(expression)? {
                println!("{t:.6} {v}");
            }
            return Ok(());
        }
        None => {}
    }

    println!(
        "{:?}, {} messages, {} of {} bytes skipped",
        log.kind(),
        log.message_count(),
        log.skipped_bytes(),
        log.size()
    );
    println!("firmware {:?}, vehicle {:?}", log.firmware(), log.vehicle());
    println!(
        "time {:?}, UTC of start {:?}",
        log.time_range(),
        log.start_utc()
    );
    println!(
        "armed {:?}\nflying {:?}",
        log.armed_periods(),
        log.flight_periods()
    );
    println!(
        "{} parameters, {} changes, {} track points",
        log.params().len(),
        log.param_changes().len(),
        log.gps_track(None).len()
    );
    for m in log.message_types() {
        print!("{} {}", m.name, m.count);
        if !m.instances.is_empty() {
            print!(" {:?}", m.instances);
        }
        print!("; ");
    }
    println!("\n");
    for m in log.modes() {
        println!(
            "{:9.1} mode {} ({})",
            m.time.unwrap_or(0.0),
            m.name,
            m.reason.unwrap_or("-")
        );
    }
    for e in log.errors() {
        println!(
            "{:9.1} error {}: {}",
            e.time.unwrap_or(0.0),
            e.subsystem_name,
            e.description
        );
    }
    let started = Instant::now();
    let checks = log.analyze();
    let analysed = started.elapsed();
    println!();
    for c in checks {
        println!(
            "{:<14} {:<22} {}",
            format!("{:?}", c.status),
            c.name,
            c.message
        );
        for e in c.evidence {
            let time = e.time.map(|t| format!(" at {t:.1} s")).unwrap_or_default();
            println!("{:<37} {} = {:.2} {}{time}", "", e.label, e.value, e.unit);
        }
    }
    let started = Instant::now();
    match log.gyro_spectrum(&SpectrumOptions::default()) {
        Err(e) => println!("\nspectrum: {e}"),
        Ok(spectra) => {
            for s in spectra {
                println!(
                    "\ngyro {} from {:?} at {:.0} Hz, {} x {} samples",
                    s.instance, s.source, s.sample_rate_hz, s.windows, s.window
                );
                for (axis, name) in ["X", "Y", "Z"].iter().enumerate() {
                    let peaks: Vec<_> = s
                        .peaks(axis, 1.0, 3)
                        .iter()
                        .map(|p| format!("{:.1} Hz ({:.2e})", p.frequency_hz, p.psd))
                        .collect();
                    println!("  {name}: {}", peaks.join(", "));
                }
            }
        }
    }
    println!(
        "\nindex {indexed:.0?}, analysis {analysed:.0?}, spectrum {:.0?}",
        started.elapsed()
    );
    Ok(())
}
