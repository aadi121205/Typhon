//! List firmware builds.
//!
//! `cargo run -p typhon-firmware --example fwlist -- [vehicle] [board] [official|beta|dev|stable] [format]`

use typhon_firmware::manifest::{Format, Manifest, Query, DEFAULT_MAX_AGE};
use typhon_firmware::{CancelToken, Client};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let query = Query {
        vehicle: args.next().map(|a| a.parse()).transpose()?,
        text: args.next(),
        release: args.next().map(|a| a.parse()).transpose()?,
        format: Some(args.next().map_or(Ok(Format::Apj), |a| a.parse())?),
        ..Default::default()
    };
    let client = Client::new()?;
    let mut last = 0;
    let mut progress = |done: u64, total: Option<u64>| {
        if done >= last + 500_000 || Some(done) == total {
            eprintln!(
                "downloaded {done} of {} bytes",
                total.map_or("?".into(), |t| t.to_string())
            );
            last = done;
        }
    };
    let start = std::time::Instant::now();
    let (manifest, cached) =
        Manifest::fetch(&client, DEFAULT_MAX_AGE, &mut progress, &CancelToken::new())?;
    eprintln!(
        "{} builds, {} skipped, {} ({:.2?})",
        manifest.len(),
        manifest.skipped,
        cached.describe(),
        start.elapsed()
    );
    let start = std::time::Instant::now();
    let found = manifest.query(&query);
    eprintln!("{} match ({:.2?})", found.len(), start.elapsed());
    for fw in found.iter().take(40) {
        println!(
            "{:8} {:8} {:14} {:24} {:>5} {}",
            fw.vehicle,
            fw.release,
            fw.version_str,
            fw.platform,
            fw.board_id.map_or("-".into(), |b| b.to_string()),
            fw.url
        );
    }
    Ok(())
}
