//! Lua scripts on the vehicle.
//!
//! ArduPilot runs every `*.lua` file in one folder, so a script is switched off by renaming it to `*.lua.off`.
//! Changes take effect when scripting restarts, which does not need a reboot.
use crate::ftp::{DirEntry, Ftp};
use crate::{Error, Progress, Result, Vehicle};

pub const BOARD_DIR: &str = "APM/scripts";
pub const SITL_DIR: &str = "scripts";
/// Added to the file name of a script that is switched off.
pub const OFF: &str = ".off";
const MAV_CMD_SCRIPTING: u16 = 42701;
const STOP_AND_RESTART: f32 = 3.0;
/// Larger files are refused: no autopilot has the memory to run them.
pub const MAX_SIZE: usize = 512 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Script { /** Name without the `.off` ending. */ pub name: String, pub enabled: bool, pub size: u64 }
#[derive(Debug, Clone, PartialEq)]
pub struct Folder { pub path: String, /** False until the first upload. */ pub exists: bool, pub scripts: Vec<Script> }

/// The scripts among the entries of a folder, by name.
pub fn scripts_in(entries: &[DirEntry]) -> Vec<Script> {
    let mut v: Vec<Script> = entries.iter().filter(|e| !e.is_dir).filter_map(|e| {
        let (name, enabled) = match e.name.strip_suffix(OFF) { Some(n) => (n, false), None => (e.name.as_str(), true) };
        name.to_ascii_lowercase().ends_with(".lua").then(|| Script { name: name.into(), enabled, size: e.size })
    }).collect();
    v.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()).then(b.enabled.cmp(&a.enabled))); v
}

/// A name the vehicle can store: a plain `.lua` file name.
pub fn valid_name(n: &str) -> Result<()> {
    let bad = |why: &str| Err(Error::Invalid(format!("'{n}' cannot be used as a script name: {why}")));
    if !n.to_ascii_lowercase().ends_with(".lua") || n.len() < 5 { return bad("it must end in .lua"); }
    if n.len() > 60 { return bad("it is longer than 60 characters"); }
    if !n.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) || n.starts_with('.') { return bad("use letters, digits, - _ and . only"); }
    Ok(())
}

fn missing(e: &Error) -> bool { matches!(e, Error::Rejected { result, .. } if ["no such file", "file not found", "file error on the vehicle", "failed"].contains(result)) }
fn is_sim(v: &Vehicle) -> bool { v.param("SIM_SPEEDUP").is_some() || v.read_param("SIM_SPEEDUP").is_ok() }

/// Find the script folder and list it.
pub fn list(v: &Vehicle) -> Result<Folder> {
    let mut f = Ftp::new(v);
    let found = |path: &str, e: Vec<DirEntry>| Folder { path: path.into(), exists: true, scripts: scripts_in(&e) };
    match f.list(BOARD_DIR) { Ok(e) => return Ok(found(BOARD_DIR, e)), Err(e) if !missing(&e) => return Err(e), Err(_) => {} }
    let card = f.list("APM");
    if let Err(e) = &card { if !missing(e) { return Err(e.clone()); } }
    if card.is_ok() { return Ok(Folder { path: BOARD_DIR.into(), exists: false, scripts: vec![] }); }
    match f.list(SITL_DIR) { Ok(e) => return Ok(found(SITL_DIR, e)), Err(e) if !missing(&e) => return Err(e), Err(_) => {} }
    if is_sim(v) { return Ok(Folder { path: SITL_DIR.into(), exists: false, scripts: vec![] }); }
    Err(Error::Invalid("the vehicle has no script folder: is there a working SD card in the autopilot?".into()))
}

fn not_armed(v: &Vehicle, what: &str) -> Result<()> { if v.state()?.armed { Err(Error::Invalid(format!("disarm before {what}"))) } else { Ok(()) } }
fn path(folder: &str, name: &str, enabled: bool) -> String { format!("{folder}/{name}{}", if enabled { "" } else { OFF }) }
fn find<'a>(f: &'a Folder, name: &str) -> Result<&'a Script> { f.scripts.iter().find(|s| s.name == name).ok_or_else(|| Error::Invalid(format!("no script called '{name}' on the vehicle"))) }

pub fn download(v: &Vehicle, name: &str, progress: Progress) -> Result<Vec<u8>> {
    let f = list(v)?; let s = find(&f, name)?;
    Ftp::new(v).read(&path(&f.path, &s.name, s.enabled), progress)
}

/// Write a script and check that all of it arrived. A script that is switched off stays off.
pub fn upload(v: &Vehicle, name: &str, data: &[u8], progress: Progress) -> Result<Script> {
    valid_name(name)?; not_armed(v, "uploading a script")?;
    if data.is_empty() { return Err(Error::Invalid("the file is empty".into())); }
    if data.len() > MAX_SIZE { return Err(Error::Invalid(format!("the file has {} KiB; scripts are limited to {} KiB", data.len() / 1024, MAX_SIZE / 1024))); }
    let f = list(v)?;
    // ArduPilot makes the folder itself when scripting starts, perhaps just now.
    if !f.exists { match Ftp::new(v).mkdir(&f.path) { Err(Error::Rejected { result: "file already exists", .. }) => {} r => r? } }
    let enabled = f.scripts.iter().filter(|s| s.name == name).map(|s| s.enabled).max().unwrap_or(true);
    Ftp::new(v).write(&path(&f.path, name, enabled), data, progress)?;
    let now = list(v)?; let s = now.scripts.iter().find(|s| s.name == name && s.enabled == enabled).cloned();
    match s { Some(s) if s.size == data.len() as u64 => Ok(s), Some(s) => Err(Error::Io(format!("{name}: {} bytes on the vehicle instead of {}; upload it again", s.size, data.len()))), None => Err(Error::Io(format!("{name} is not on the vehicle after the upload"))) }
}

pub fn remove(v: &Vehicle, name: &str) -> Result<()> {
    let f = list(v)?; find(&f, name)?;
    for s in f.scripts.iter().filter(|s| s.name == name) { Ftp::new(v).remove(&path(&f.path, &s.name, s.enabled))?; }
    Ok(())
}

/// Switch a script on or off by renaming it. Scripting has to restart for it to matter.
pub fn set_enabled(v: &Vehicle, name: &str, on: bool) -> Result<()> {
    let f = list(v)?; find(&f, name)?;
    let has = |e: bool| f.scripts.iter().any(|s| s.name == name && s.enabled == e);
    if !has(!on) { return Ok(()); }
    if has(on) { return Err(Error::Invalid(format!("there are two copies of {name}, one on and one off; delete one first"))); }
    Ftp::new(v).rename(&path(&f.path, name, !on), &path(&f.path, name, on))
}

/// Stop all scripts and load them again, without restarting the autopilot.
pub fn restart(v: &Vehicle) -> Result<()> {
    not_armed(v, "restarting scripting")?;
    v.command("restart scripting", MAV_CMD_SCRIPTING, [STOP_AND_RESTART, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0])
}

/// Things that look wrong in a file. These are warnings: only the autopilot can really tell.
pub fn check(data: &[u8], heap: Option<u32>) -> Vec<String> {
    let mut w = vec![];
    if data.is_empty() { return vec!["The file is empty.".into()]; }
    if data.contains(&0) || std::str::from_utf8(data).is_err() { return vec!["This does not look like a Lua script: it is not plain text.".into()]; }
    let text = String::from_utf8_lossy(data); let start = text.trim_start();
    if start.starts_with('<') || start.starts_with('{') || start.starts_with("#!/usr/bin/env python") { w.push("This does not look like a Lua script.".into()); }
    if let Some(h) = heap.filter(|h| *h > 0) {
        if data.len() as u64 * 3 > h as u64 { w.push(format!("The file has {} KiB and the script memory (SCR_HEAP_SIZE) is {} KiB, shared by all scripts. It may not load.", data.len().div_ceil(1024), h / 1024)); }
    }
    if let Some(e) = unbalanced(&text) { w.push(e); }
    w
}

/// First unmatched block or bracket, ignoring comments and strings.
fn unbalanced(t: &str) -> Option<String> {
    let c: Vec<char> = t.chars().collect(); let (mut i, mut line) = (0, 1); let mut open: Vec<(&str, usize)> = vec![];
    // Level of a long bracket `[==[` starting at `i`.
    let long = |i: usize| -> Option<usize> { if c.get(i) != Some(&'[') { return None; } let n = c[i + 1..].iter().take_while(|x| **x == '=').count(); (c.get(i + 1 + n) == Some(&'[')).then_some(n) };
    let skip_long = |mut i: usize, n: usize, line: &mut usize| -> Option<usize> { i += n + 2; while i < c.len() { if c[i] == '\n' { *line += 1; }
        if c[i] == ']' && c[i + 1..].iter().take(n).filter(|x| **x == '=').count() == n && c.get(i + 1 + n) == Some(&']') { return Some(i + n + 2); } i += 1; } None };
    while i < c.len() {
        let x = c[i];
        if x == '\n' { line += 1; i += 1; continue; }
        if x == '-' && c.get(i + 1) == Some(&'-') {
            if let Some(n) = long(i + 2) { let at = line; match skip_long(i + 2, n, &mut line) { Some(j) => i = j, None => return Some(format!("The comment opened on line {at} is not closed.")) } }
            else { while i < c.len() && c[i] != '\n' { i += 1; } }
            continue;
        }
        if let Some(n) = long(i) { let at = line; match skip_long(i, n, &mut line) { Some(j) => { i = j; continue; } None => return Some(format!("The text opened with [[ on line {at} is not closed.")) } }
        if x == '"' || x == '\'' {
            i += 1; while i < c.len() && c[i] != x && c[i] != '\n' { if c[i] == '\\' { i += 1; if c.get(i) == Some(&'\n') { line += 1; } } i += 1; }
            if c.get(i) != Some(&x) { return Some(format!("A text on line {line} is missing its closing quote.")); }
            i += 1; continue;
        }
        if x.is_alphabetic() || x == '_' {
            let s = i; while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') { i += 1; }
            let word: String = c[s..i].iter().collect();
            // `for` and `while` end with their `do`.
            match word.as_str() {
                "function" => open.push(("function", line)), "if" => open.push(("if", line)), "do" => open.push(("do", line)), "repeat" => open.push(("repeat", line)),
                "end" => match open.pop() { Some(("function" | "if" | "do", _)) => {} _ => return Some(format!("The 'end' on line {line} has no matching block.")) },
                "until" => match open.pop() { Some(("repeat", _)) => {} _ => return Some(format!("The 'until' on line {line} has no matching 'repeat'.")) },
                _ => {}
            }
            continue;
        }
        match x {
            '(' => open.push(("(", line)), '[' => open.push(("[", line)), '{' => open.push(("{", line)),
            ')' | ']' | '}' => { let want = match x { ')' => "(", ']' => "[", _ => "{" }; if open.pop().map(|o| o.0) != Some(want) { return Some(format!("The '{x}' on line {line} has no matching bracket.")); } }
            _ => {}
        }
        i += 1;
    }
    open.pop().map(|(what, l)| format!("The '{what}' on line {l} is never closed."))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn e(name: &str, is_dir: bool) -> DirEntry { DirEntry { name: name.into(), is_dir, size: 3 } }
    #[test] fn listing() {
        let s = scripts_in(&[e("b.lua", false), e("A.LUA.off", false), e("modules", true), e("notes.txt", false), e(".", true)]);
        assert_eq!(s.iter().map(|s| (s.name.as_str(), s.enabled)).collect::<Vec<_>>(), [("A.LUA", false), ("b.lua", true)]);
    }
    #[test] fn names() { assert!(valid_name("my_script-2.lua").is_ok()); for n in ["", ".lua", "a.txt", "a/b.lua", "../x.lua", "a b.lua", "ü.lua", &format!("{}.lua", "a".repeat(70))] { assert!(valid_name(n).is_err(), "{n}"); } }
    #[test] fn good_scripts_pass() {
        for s in ["local t = {}\nfunction update()\n  for i = 1, 3 do t[i] = i end\n  while false do end\n  if t then gcs:send_text(6, \"end (\") elseif nil then else end\n  repeat until true\n  return update, 1000\nend\nreturn update()\n",
            "--[[ if ( ]]\nlocal s = [==[ end ]] ]==]\n-- function\nlocal q = 'it\\'s }'\n"] { assert_eq!(check(s.as_bytes(), Some(102400)), Vec::<String>::new(), "{s}"); }
    }
    #[test] fn bad_files_are_noticed() {
        for (s, part) in [("", "empty"), ("\x7fELF\0\0", "plain text"), ("<html></html>", "not look like"), ("function f()\n", "never closed"), ("end", "no matching block"), ("x = (1", "never closed"), ("x = 1)", "no matching bracket"), ("s = 'abc\n", "closing quote"), ("--[[ open", "not closed"), ("until x", "no matching")] {
            let w = check(s.as_bytes(), None); assert!(w.iter().any(|w| w.contains(part)), "{s:?}: {w:?}");
        }
        assert!(check(&b"x = 1\n".repeat(100), Some(1024))[0].contains("SCR_HEAP_SIZE"));
    }
}
