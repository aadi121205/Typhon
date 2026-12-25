//! `typhon can`: DroneCAN devices, reached through the autopilot.
use crate::{bar, out, s, Cx, Res};
use clap::{Args, Subcommand};
use serde_json::json;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use typhon_core::can::{self, value_text, Can, Node, NodeInfo, NodeParam};

#[derive(Args)]
pub struct Bus {
    /// CAN bus of the autopilot (1 is CAN1)
    #[arg(long, default_value_t = 1)]
    bus: u8,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// Devices on the bus
    List { #[command(flatten)] bus: Bus },
    /// Everything a device says about itself
    Info { node: u8, #[command(flatten)] bus: Bus },
    /// Parameters of a device
    Params { node: u8, /// Only names containing this
        filter: Option<String>, #[command(flatten)] bus: Bus },
    /// Change parameters of a device
    Set { node: u8, #[arg(required = true, value_name = "NAME=VALUE")] values: Vec<String>, /// Also keep them over a restart
        #[arg(long)] save: bool, #[command(flatten)] bus: Bus },
    /// Keep a device's parameters over a restart
    Save { node: u8, #[command(flatten)] bus: Bus },
    /// Restart a device
    Restart { node: u8, #[command(flatten)] bus: Bus },
    /// Put a device's parameters back to their defaults
    Reset { node: u8, #[command(flatten)] bus: Bus },
    /// Send new firmware (.bin) to a device
    Update { node: u8, file: PathBuf, #[command(flatten)] bus: Bus },
    /// Count the messages on the bus
    Monitor { /// How long to count
        #[arg(long, default_value_t = 3.0)] seconds: f32, /// Count again and again, until interrupted
        #[arg(long)] watch: bool, #[command(flatten)] bus: Bus },
}

fn open(cx: &Cx, bus: &Bus) -> Result<Can, String> { Can::open(&cx.vehicle()?, bus.bus).map_err(s) }
/// Open the bus and wait until `node` has been heard.
fn find(cx: &Cx, bus: &Bus, node: u8) -> Result<(Can, Node), String> {
    let c = open(cx, bus)?; let end = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(n) = c.node(node).filter(|n| n.info.is_some() || Instant::now() >= end) { return Ok((c, n)); }
        if Instant::now() >= end {
            let seen: Vec<String> = c.nodes().iter().map(|n| n.id.to_string()).collect();
            return Err(format!("no node {node} on CAN bus {}{}", bus.bus, if seen.is_empty() { "; nothing at all was heard on it".into() } else { format!("; present: {}", seen.join(", ")) }));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
fn health(h: u8) -> &'static str { ["ok", "warning", "error", "critical"][(h & 3) as usize] }
fn mode(n: &Node) -> &'static str { if !n.online { return "offline"; } match n.status.mode { 0 => "operational", 1 => "starting", 2 => "maintenance", 3 => "updating", 7 => "offline", _ => "?" } }
fn hex(b: &[u8]) -> String { b.iter().map(|b| format!("{b:02x}")).collect() }
fn software(i: &NodeInfo) -> String { format!("{}.{}{}", i.sw_major, i.sw_minor, if i.sw_flags & 1 != 0 { format!(" ({:08x})", i.vcs_commit) } else { String::new() }) }
fn uptime(secs: u32) -> String { if secs >= 3600 { format!("{} h {} min", secs / 3600, secs / 60 % 60) } else if secs >= 60 { format!("{} min {} s", secs / 60, secs % 60) } else { format!("{secs} s") } }
fn node_json(n: &Node) -> serde_json::Value {
    let i = n.info.as_ref();
    json!({ "id": n.id, "name": i.map(|i| &i.name), "online": n.online, "health": health(n.status.health), "mode": mode(n), "uptime_s": n.status.uptime_sec, "vendor_status": n.status.vendor_code,
        "software": i.map(|i| format!("{}.{}", i.sw_major, i.sw_minor)), "vcs_commit": i.filter(|i| i.sw_flags & 1 != 0).map(|i| format!("{:08x}", i.vcs_commit)), "image_crc": i.filter(|i| i.sw_flags & 2 != 0).map(|i| format!("{:016x}", i.image_crc)),
        "hardware": i.map(|i| format!("{}.{}", i.hw_major, i.hw_minor)), "unique_id": i.map(|i| hex(&i.unique_id)) })
}
fn param_json(p: &NodeParam) -> serde_json::Value {
    fn v(x: &can::Value) -> serde_json::Value { match x { can::Value::Empty => serde_json::Value::Null, can::Value::Int(i) => json!(i), can::Value::Real(r) => json!(r), can::Value::Bool(b) => json!(b), can::Value::Str(t) => json!(t) } }
    json!({ "name": p.name, "value": v(&p.value), "default": v(&p.default), "min": v(&p.min), "max": v(&p.max) })
}
fn print(v: &serde_json::Value) { out!("{v}"); }

pub fn run(cx: &Cx, c: Cmd) -> Res {
    match c {
        Cmd::List { bus } => {
            let v = cx.vehicle()?; let c = Can::open(&v, bus.bus).map_err(s)?; let nodes = c.discover(Duration::from_secs(3));
            if cx.json { print(&nodes.iter().map(node_json).collect()); return Ok(()); }
            let check = format!("Check that devices are powered, that CAN H and L are not swapped, that both ends of the bus are terminated, and CAN_P{}_BITRATE (usually 1000000).", bus.bus);
            if nodes.is_empty() { out!("No devices heard on CAN bus {}.\n{check}", bus.bus); return Ok(()); }
            out!("{:>4}  {:<36} {:<12} {:<9} {:<18} {:<8} UPTIME", "NODE", "NAME", "MODE", "HEALTH", "SOFTWARE", "HARDWARE");
            for n in &nodes {
                let i = n.info.as_ref();
                out!("{:>4}  {:<36} {:<12} {:<9} {:<18} {:<8} {}", n.id, i.map_or("?", |i| &i.name), mode(n), health(n.status.health), i.map_or("?".into(), software), i.map_or("?".into(), |i| format!("{}.{}", i.hw_major, i.hw_minor)), uptime(n.status.uptime_sec));
            }
            // ArduPilot is a node itself: alone, it means nothing else is heard.
            if nodes.len() == 1 && v.read_param("CAN_D1_UC_NODE").is_ok_and(|p| p.value == nodes[0].id as f32) { out!("That is the autopilot itself; no other device is heard. {check}"); }
            if c.allocation_requests() { out!("A device without a node number is asking for one (CAN_D1_UC_NODE and the autopilot's address server give it)."); }
        }
        Cmd::Info { node, bus } => {
            let (c, _) = find(cx, &bus, node)?; c.info(node).map_err(s)?; let n = c.node(node).ok_or("the node is gone")?;
            if cx.json { print(&node_json(&n)); return Ok(()); }
            let i = n.info.as_ref().ok_or("the node did not say who it is")?;
            for (k, v) in [("Node", node.to_string()), ("Name", i.name.clone()), ("Mode", mode(&n).into()), ("Health", health(n.status.health).into()), ("Uptime", uptime(n.status.uptime_sec)), ("Vendor status", format!("0x{:04x}", n.status.vendor_code)),
                ("Software", software(i)), ("Hardware", format!("{}.{}", i.hw_major, i.hw_minor)), ("Unique id", hex(&i.unique_id))] { out!("{k:<14} {v}"); }
            if i.sw_flags & 2 != 0 { out!("{:<14} {:016x}", "Image CRC", i.image_crc); }
        }
        Cmd::Params { node, filter, bus } => {
            let (c, _) = find(cx, &bus, node)?;
            let mut progress = bar("Parameters"); let all = c.params(node, &mut progress).map_err(s)?; if std::io::stderr().is_terminal() { eprint!("\r\x1b[K"); }
            let want = filter.map(|f| f.to_ascii_uppercase()); let sel: Vec<_> = all.iter().filter(|p| want.as_ref().is_none_or(|f| p.name.to_ascii_uppercase().contains(f))).collect();
            if cx.json { print(&sel.iter().map(|p| param_json(p)).collect()); return Ok(()); }
            for p in sel {
                let d = value_text(&p.default);
                out!("{:<28} {:<16}{}", p.name, value_text(&p.value), if d.is_empty() || p.default == p.value { String::new() } else { format!("default {d}") });
            }
        }
        Cmd::Set { node, values, save, bus } => {
            let pairs: Vec<(&str, &str)> = values.iter().map(|a| a.split_once('=').ok_or_else(|| format!("'{a}': write NAME=VALUE"))).collect::<Result<_, _>>()?;
            let (c, _) = find(cx, &bus, node)?;
            // Read and check everything before anything is written.
            let todo = pairs.iter().map(|(n, t)| { let p = c.get_param(node, n)?; let v = can::parse_value(&p, t)?; Ok((p, v)) }).collect::<typhon_core::Result<Vec<_>>>().map_err(s)?;
            let list = todo.iter().map(|(p, v)| format!("{} {} -> {}", p.name, value_text(&p.value), value_text(v))).collect::<Vec<_>>().join(", ");
            cx.confirm(&format!("Change node {node}: {list}?"))?;
            let mut done = vec![];
            for (p, v) in todo { done.push(c.set_value(node, &p, v).map_err(s)?); }
            if save { c.save(node).map_err(s)?; }
            if cx.json { print(&json!({ "node": node, "saved": save, "parameters": done.iter().map(param_json).collect::<Vec<_>>() })); return Ok(()); }
            for p in &done { out!("{} = {}", p.name, value_text(&p.value)); }
            out!("{}", if save { "Written and saved. Some settings take effect after a restart of the device." } else { "Written but not saved: `typhon can save` keeps them over a restart." });
        }
        Cmd::Save { node, bus } => { let (c, _) = find(cx, &bus, node)?; cx.confirm(&format!("Save the parameters of node {node}?"))?; c.save(node).map_err(s)?; done(cx, node, "saved", "Saved."); }
        Cmd::Restart { node, bus } => { let (c, _) = find(cx, &bus, node)?; cx.confirm(&format!("Restart node {node}?"))?; c.restart(node).map_err(s)?; done(cx, node, "restarting", "Restarting."); }
        Cmd::Reset { node, bus } => { let (c, _) = find(cx, &bus, node)?; cx.confirm(&format!("Put EVERY parameter of node {node} back to its default?"))?; c.erase(node).map_err(s)?; done(cx, node, "reset", "Defaults restored. Restart the device to use them."); }
        Cmd::Update { node, file, bus } => {
            let data = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            can::check_firmware(&data, None).map_err(s)?;
            let (c, n) = find(cx, &bus, node)?;
            can::check_firmware(&data, n.info.as_ref()).map_err(s)?;
            let who = n.info.as_ref().map_or(String::new(), |i| format!(" ({}, software {})", i.name, software(i)));
            cx.confirm(&format!("Replace the firmware of node {node}{who} with {} ({} bytes)? Keep it powered until this is done.", file.display(), data.len()))?;
            let mut progress = bar("Sending");
            let i = c.update_firmware(node, data, &mut progress).map_err(s)?;
            if cx.json { print(&json!({ "node": node, "name": i.name, "software": format!("{}.{}", i.sw_major, i.sw_minor), "vcs_commit": format!("{:08x}", i.vcs_commit) })); } else { out!("Node {node} is running again: {} {}", i.name, software(&i)); }
        }
        Cmd::Monitor { seconds, watch, bus } => {
            let c = open(cx, &bus)?; c.show_all(true);
            let secs = seconds.clamp(0.5, 3600.0); let mut before = c.traffic(); let mut at = Instant::now();
            loop {
                std::thread::sleep(Duration::from_secs_f32(secs));
                let now = c.traffic(); let dt = at.elapsed().as_secs_f32(); at = Instant::now();
                let rows: Vec<_> = now.iter().map(|t| { let old = before.iter().find(|o| (o.source, o.service, o.type_id) == (t.source, t.service, t.type_id)); (t, (t.transfers - old.map_or(0, |o| o.transfers)) as f32 / dt, (t.bytes - old.map_or(0, |o| o.bytes)) as f32 / dt) }).collect();
                if cx.json {
                    print(&rows.iter().map(|(t, hz, b)| json!({ "node": t.source, "type": t.type_id, "service": t.service, "name": t.name, "hz": hz, "bytes_per_s": b })).collect());
                } else {
                    if watch { out!("\x1b[H\x1b[2J"); }
                    out!("{:>4}  {:>6}  {:<40} {:>8} {:>9}", "NODE", "TYPE", "NAME", "PER SEC", "BYTES/S");
                    for (t, hz, b) in &rows { out!("{:>4}  {:>6}  {:<40} {:>8.1} {:>9.0}", t.source, t.type_id, format!("{}{}", t.name.unwrap_or("?"), if t.service { " (service)" } else { "" }), hz, b); }
                    if rows.is_empty() { out!("Nothing heard."); }
                }
                before = now;
                if !watch { break; }
            }
        }
    }
    Ok(())
}
fn done(cx: &Cx, node: u8, what: &str, text: &str) { if cx.json { print(&json!({ "node": node, "result": what })); } else { out!("{text}"); } }
