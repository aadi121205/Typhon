//! Parameter files of Mission Planner, MAVProxy, ArduPilot defaults and QGroundControl.
use super::FileError;
use std::collections::BTreeMap;
use std::fmt::Write;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ParamFile {
    /// Sorted by name. When a file repeats a name the last value counts.
    pub values: BTreeMap<String, f64>,
    /// Things in the file that were skipped or repeated.
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamStyle {
    /// `NAME,VALUE`
    MissionPlanner,
    /// `NAME             VALUE`
    MavProxy,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParamDiff {
    pub name: String,
    pub left: Option<f64>,
    pub right: Option<f64>,
}

fn number(s: &str) -> Option<f64> {
    let (sign, digits) = s.strip_prefix('-').map_or((1.0, s), |d| (-1.0, d));
    if let Some(hex) = digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X")) {
        return u32::from_str_radix(hex, 16).ok().map(|v| sign * v as f64);
    }
    s.parse().ok().filter(|v: &f64| v.is_finite())
}

fn is_name(s: &str) -> bool {
    s.len() <= 16 && s.starts_with(|c: char| c.is_ascii_alphabetic()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub(super) fn parse_line(line: &str) -> Option<(&str, f64)> {
    let code = line.split('#').next().unwrap_or("");
    let f: Vec<&str> = code.split([',', ' ', '\t', '=']).filter(|s| !s.is_empty()).collect();
    let (name, value) = match f[..] {
        [name, value] => (name, value),
        // ArduPilot defaults files mark some parameters read-only.
        [name, value, note] if note.starts_with('@') => (name, value),
        // QGroundControl: vehicle, component, name, value, type and, in newer files, the default.
        [vehicle, component, name, value, kind] | [vehicle, component, name, value, kind, _] => {
            let _: (u8, u8, u8) = (vehicle.parse().ok()?, component.parse().ok()?, kind.parse().ok()?);
            (name, value)
        }
        _ => return None,
    };
    Some((name, number(value)?)).filter(|_| is_name(name))
}

/// Lines that are not parameters are skipped with a warning. Fails when there is no parameter at all.
pub fn parse_params(text: &str) -> Result<ParamFile, FileError> {
    let mut out = ParamFile::default();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('@') {
            out.warnings.push(format!("Line {}: skipped \"{}\"", n + 1, line.chars().take(80).collect::<String>()));
            continue;
        }
        let Some((name, value)) = parse_line(line) else {
            out.warnings.push(format!("Line {}: not a parameter: \"{}\"", n + 1, line.chars().take(80).collect::<String>()));
            continue;
        };
        let old = out.values.insert(name.to_ascii_uppercase(), value);
        if old.is_some_and(|o| !same(o, value)) {
            out.warnings.push(format!("Line {}: {name} appears more than once; the last value counts", n + 1));
        }
    }
    if out.values.is_empty() {
        return Err(FileError::Invalid("the file holds no parameters".into()));
    }
    Ok(out)
}

pub fn to_param_text<'a>(values: impl IntoIterator<Item = (&'a str, f64)>, style: ParamStyle) -> String {
    let mut out = String::new();
    for (name, value) in values {
        // Parameters are 32-bit floats; this prints 0.1 rather than 0.10000000149011612.
        let value = value as f32;
        _ = match style {
            ParamStyle::MissionPlanner => writeln!(out, "{name},{value}"),
            ParamStyle::MavProxy => writeln!(out, "{name:<16} {value}"),
        };
    }
    out
}

/// Equal within what 32-bit floats and files with six decimals can express.
fn same(a: f64, b: f64) -> bool {
    a as f32 == b as f32 || (a - b).abs() <= (1e-6 * a.abs().max(b.abs())).max(5e-7)
}

/// Parameters that differ or exist on one side only, sorted by name.
pub fn diff_params(left: &BTreeMap<String, f64>, right: &BTreeMap<String, f64>) -> Vec<ParamDiff> {
    let names: std::collections::BTreeSet<&String> = left.keys().chain(right.keys()).collect();
    names.into_iter().filter_map(|name| {
        let (l, r) = (left.get(name).copied(), right.get(name).copied());
        let equal = matches!((l, r), (Some(l), Some(r)) if same(l, r));
        (!equal).then(|| ParamDiff { name: name.clone(), left: l, right: r })
    }).collect()
}
