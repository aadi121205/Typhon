use crate::{out, s, Cx, Res};
use clap::Subcommand;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use typhon_firmware::{apj::Apj, bootloader, manifest::{Format, Manifest, Query, Release, Vehicle, DEFAULT_MAX_AGE}, pdef::ParamDb, ports, CancelToken, Client};

#[derive(Subcommand)]
pub enum Cmd {
    /// List serial ports and what is probably attached
    Ports,
    /// List firmware for a vehicle and board
    List { vehicle: String, board: Option<String>, /// official, beta, dev or stable
        #[arg(short, long, default_value = "official")] release: String },
    /// Download firmware without flashing it
    Download { vehicle: String, board: String, #[arg(short, long, default_value = "official")] release: String, #[arg(short, long)] out: Option<PathBuf> },
    /// Show what an .apj file is for
    Info { file: PathBuf },
    /// Write firmware to the board on a serial port. Everything on the board but its parameters is replaced
    Flash { file: PathBuf, port: PathBuf, /// Flash firmware made for another board. Can leave the board unusable
        #[arg(long)] force_wrong_board: bool },
}
pub fn client(cx: &Cx) -> Result<Client, String> { let c = Client::new().map_err(s)?; Ok(Client::with(&cx.config.user_agent, c.cache_dir())) }
fn dl(label: &str) -> impl FnMut(u64, Option<u64>) + '_ { let mut b = crate::bar(label); move |a, t| { b(a, t.unwrap_or(0)); } }
fn find(cx: &Cx, vehicle: &str, text: Option<String>, release: &str) -> Result<Vec<typhon_firmware::manifest::Firmware>, String> {
    let v: Vehicle = vehicle.parse().map_err(s)?; let r: Release = release.parse().map_err(s)?; let (m, c) = Manifest::fetch(&client(cx)?, DEFAULT_MAX_AGE, &mut dl("Firmware list"), &CancelToken::new()).map_err(s)?; if c.is_offline() { eprintln!("{}", c.describe()); }
    Ok(m.query(&Query { vehicle: Some(v), text, release: Some(r), format: Some(Format::Apj), ..Default::default() }))
}
pub fn run(cx: &Cx, c: Cmd) -> Res {
    match c {
        Cmd::Ports => { let p = ports::list(); if p.is_empty() { out!("No serial ports."); } for x in p { out!("{:<16}{:<32}{}", x.path.display(), x.kind.label(), x.product.unwrap_or_default()); for i in x.issues { out!("  {i}"); } } }
        Cmd::List { vehicle, board, release } => { let f = find(cx, &vehicle, board, &release)?; for x in &f { out!("{:<16}{:<30}{}", x.version_str, x.platform, x.url); } if f.is_empty() { return Err("no matching firmware".into()); } }
        Cmd::Download { vehicle, board, release, out: o } => { let f = find(cx, &vehicle, Some(board.clone()), &release)?; let x = f.iter().find(|x| x.platform.eq_ignore_ascii_case(&board)).or(if f.len() == 1 { f.first() } else { None }).ok_or(if f.is_empty() { format!("no firmware for '{board}'") } else { format!("'{board}' matches several boards: {}", f.iter().map(|x| x.platform.as_str()).take(12).collect::<Vec<_>>().join(", ")) })?; let (_, c) = Apj::download(&client(cx)?, x, &mut dl("Firmware"), &CancelToken::new()).map_err(s)?; let o = o.unwrap_or_else(|| format!("{}-{}-{}.apj", x.vehicle, x.platform, x.version_str).into()); if o.exists() { cx.confirm(&format!("{} exists. Replace it?", o.display()))?; } std::fs::copy(&c.path, &o).map_err(s)?; out!("{} ({})", o.display(), x.version_str); }
        Cmd::Info { file } => { let a = Apj::open(&file).map_err(s)?; out!("{a:#?}"); }
        Cmd::Flash { file, port, force_wrong_board } => {
            let a = Apj::open(&file).map_err(s)?; cx.confirm(&format!("Write {} to the board on {}? Do not unplug it until this finishes.", file.display(), port.display()))?; if force_wrong_board { cx.confirm("Really allow firmware for a different board? It may never start again without a debug probe.")?; }
            let tty = std::io::stderr().is_terminal(); let r = bootloader::flash(&mut bootloader::SystemPorts, &bootloader::Target::Port(port), &a, &Default::default(), &bootloader::UploadOptions { force_wrong_board, ..Default::default() }, &mut |p| if tty { eprint!("\r{:?} {:.0}%\x1b[K", p.stage, p.fraction * 100.0); let _ = std::io::stderr().flush(); }, &CancelToken::new()); if tty { eprintln!(); }
            let r = r.map_err(s)?; out!("Firmware written and verified.{}", if r.reboot_confirmed { "" } else { " Power-cycle the board if it does not start." });
        }
    }
    Ok(())
}
/// Parameter documentation for a vehicle type.
pub fn docs(cx: &Cx, vehicle: &str, version: Option<&str>) -> Result<ParamDb, String> {
    let (d, src) = ParamDb::fetch(&client(cx)?, vehicle.parse().map_err(s)?, version.and_then(|v| v.parse().ok()), DEFAULT_MAX_AGE, &mut dl("Parameter documentation"), &CancelToken::new()).map_err(s)?; if version.is_some() && !src.exact { eprintln!("note: documentation is from a different firmware version"); } Ok(d)
}
