//! Search the parameter documentation.
//!
//! `cargo run -p typhon-firmware --example pdefsearch -- <vehicle> [version, or "latest"] <words...>`

use typhon_firmware::manifest::{Vehicle, Version};
use typhon_firmware::pdef::{ParamDb, DEFAULT_MAX_AGE};
use typhon_firmware::{CancelToken, Client};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [vehicle, version, words @ ..] = args.as_slice() else {
        return Err("usage: pdefsearch <vehicle> <version|latest> <words...>".into());
    };
    let vehicle: Vehicle = vehicle.parse()?;
    let version: Option<Version> = if version == "latest" {
        None
    } else {
        Some(version.parse()?)
    };
    let client = Client::new()?;
    let start = std::time::Instant::now();
    let (db, source) = ParamDb::fetch(
        &client,
        vehicle,
        version,
        DEFAULT_MAX_AGE,
        &mut |_, _| {},
        &CancelToken::new(),
    )?;
    let name = source
        .version
        .map_or("development version".into(), |v| v.to_string());
    let exact = if source.exact {
        ""
    } else {
        ", not the version asked for"
    };
    eprintln!(
        "{} parameters, {name}{exact}, {} ({:.2?})",
        db.len(),
        source.cached.describe(),
        start.elapsed()
    );
    let query = words.join(" ");
    let start = std::time::Instant::now();
    let found = db.search(&query, 12);
    eprintln!("searched in {:.2?}", start.elapsed());
    for p in found {
        let range = p
            .range
            .map_or(String::new(), |(a, b)| format!(" [{a} to {b}]"));
        println!(
            "{:18} {}{range} {}",
            p.name,
            p.display_name,
            p.units.as_deref().unwrap_or("")
        );
    }
    Ok(())
}
