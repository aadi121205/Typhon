//! Line based formats of Mission Planner and MAVProxy.
use super::{line_error, FileError, Plan};
use crate::commands::{xy_scale, DO_JUMP, FRAME_GLOBAL_RELATIVE_ALT, NAV_RALLY_POINT, NAV_WAYPOINT};
use crate::fence::{self, is_fence_command, FenceZone};
use crate::geo::{mean, open_ring, LatLon};
use crate::item::{renumber, MissionItem};
use std::collections::HashMap;
use std::fmt::Write;

/// Lines with content, with their index.
fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.lines().enumerate().map(|(i, l)| (i, l.trim())).filter(|(_, l)| !l.is_empty() && !l.starts_with('#'))
}

/// Parses `QGC WPL 110`. Fence and rally items, which MAVProxy saves in the same format, go to their own lists.
pub fn parse_waypoints(text: &str) -> Result<Plan, FileError> {
    let mut rows = lines(text);
    let header = rows.next().ok_or(FileError::UnknownFormat)?;
    let mut words = header.1.split_whitespace();
    if (words.next(), words.next()) != (Some("QGC"), Some("WPL")) {
        return Err(line_error(header.0, "expected \"QGC WPL 110\""));
    }
    let version = words.next().unwrap_or("");
    if version != "110" {
        return Err(line_error(header.0, format!("unsupported version \"{version}\", expected 110")));
    }
    let mut plan = Plan::default();
    let mut seqs = Vec::new();
    for (n, line) in rows {
        let (seq, item) = parse_row(line).map_err(|m| line_error(n, m))?;
        if is_fence_command(item.command) {
            plan.fence.push(item);
        } else if item.command == NAV_RALLY_POINT {
            plan.rally.push(item);
        } else {
            seqs.push(seq);
            plan.mission.push(item);
        }
    }
    if plan.mission.len() > u16::MAX as usize || plan.fence.len() > u16::MAX as usize {
        return Err(FileError::Invalid("more than 65535 items".into()));
    }
    // A mission normally counts from 0 (home). If the numbers have gaps, jumps follow the items they named.
    if seqs.iter().enumerate().any(|(i, s)| i != *s as usize) {
        plan.warnings.push("Item numbers were not consecutive and have been renumbered".into());
        let index: HashMap<u16, usize> = seqs.iter().enumerate().rev().map(|(i, s)| (*s, i)).collect();
        for item in plan.mission.iter_mut().filter(|i| i.command == DO_JUMP) {
            let target = item.params[0];
            match index.get(&(target as u16)).filter(|_| target >= 0.0) {
                Some(i) => item.params[0] = *i as f32,
                None => plan.warnings.push(format!("A jump goes to item {target}, which does not exist")),
            }
        }
    }
    if plan.mission.first().is_some_and(|h| h.command != NAV_WAYPOINT) {
        plan.warnings.push("The first item, which should be home, is not a waypoint".into());
    }
    renumber(&mut plan.mission, 0);
    renumber(&mut plan.fence, 0);
    renumber(&mut plan.rally, 0);
    Ok(plan)
}

fn parse_row(line: &str) -> Result<(u16, MissionItem), String> {
    let f: Vec<&str> = line.split_whitespace().collect();
    let [seq, current, frame, command, p1, p2, p3, p4, x, y, z, auto, ..] = f[..] else {
        return Err(format!("expected 12 columns, found {}", f.len()));
    };
    fn int<T: TryFrom<i64>>(s: &str, what: &str) -> Result<T, String> {
        // Some programs write whole numbers with decimals.
        let v = s.parse::<i64>().ok().or_else(|| s.parse::<f64>().ok().filter(|v| v.fract() == 0.0).map(|v| v as i64));
        v.and_then(|v| T::try_from(v).ok()).ok_or_else(|| format!("bad {what} \"{s}\""))
    }
    let float = |s: &str| s.parse::<f32>().ok().filter(|v| !v.is_infinite()).ok_or_else(|| format!("bad number \"{s}\""));
    let (frame, command): (u8, u16) = (int(frame, "frame")?, int(command, "command")?);
    let scale = xy_scale(command, frame);
    let coordinate = |s: &str| {
        let v = s.parse::<f64>().ok().map(|v| if v.is_nan() { 0.0 } else { (v * scale).round() });
        v.filter(|v| v.abs() <= i32::MAX as f64).map(|v| v as i32).ok_or_else(|| format!("bad coordinate \"{s}\""))
    };
    let z = float(z)?;
    let item = MissionItem {
        seq: 0,
        frame,
        command,
        current: int::<i64>(current, "current flag")? != 0,
        autocontinue: int::<i64>(auto, "autocontinue flag")? != 0,
        params: [float(p1)?, float(p2)?, float(p3)?, float(p4)?],
        x: coordinate(x)?,
        y: coordinate(y)?,
        z: if z.is_nan() { 0.0 } else { z },
    };
    Ok((int(seq, "item number")?, item))
}

/// Writes `QGC WPL 110`. Works for missions, fences and rally points; reading it back gives identical items.
pub fn to_waypoints(items: &[MissionItem]) -> String {
    let mut out = String::from("QGC WPL 110\n");
    for (i, it) in items.iter().enumerate() {
        let [p1, p2, p3, p4] = it.params;
        let scale = xy_scale(it.command, it.frame);
        let xy = |v: i32| if scale == 1.0 { v.to_string() } else { format!("{:.7}", v as f64 / scale) };
        _ = writeln!(
            out, "{i}\t{}\t{}\t{}\t{p1}\t{p2}\t{p3}\t{p4}\t{}\t{}\t{}\t{}",
            it.current as u8, it.frame, it.command, xy(it.x), xy(it.y), it.z, it.autocontinue as u8
        );
    }
    out
}

/// `lat lon` separated by blanks or a comma.
pub(super) fn point(line: &str) -> Option<LatLon> {
    let mut f = line.split([' ', '\t', ',']).filter(|s| !s.is_empty()).map(|s| s.parse::<f64>().ok());
    let p = LatLon::new(f.next()??, f.next()??);
    (f.next().is_none() && p.is_valid()).then_some(p)
}

/// One `lat lon` per line, as in `.poly` and `.fen` files.
pub fn parse_points(text: &str) -> Result<Vec<LatLon>, FileError> {
    lines(text).map(|(n, l)| point(l).ok_or_else(|| line_error(n, "expected a latitude and a longitude"))).collect()
}

/// Mission Planner fence: the return point, then an inclusion polygon.
pub fn parse_fen(text: &str) -> Result<Plan, FileError> {
    let points = parse_points(text)?;
    let Some((home, polygon)) = points.split_first() else {
        return Err(FileError::Invalid("the fence has no points".into()));
    };
    let vertices = open_ring(polygon).to_vec();
    if vertices.len() < 3 {
        return Err(FileError::Invalid("the fence polygon needs at least 3 points".into()));
    }
    if vertices.len() > u16::MAX as usize {
        return Err(FileError::Invalid("the fence polygon has too many points".into()));
    }
    let zones = [FenceZone::ReturnPoint(*home), FenceZone::Polygon { inclusion: true, vertices }];
    Ok(Plan { fence: fence::to_items(&zones), ..Default::default() })
}

pub fn to_poly(polygon: &[LatLon]) -> String {
    let mut out = String::from("#saved by Typhon\n");
    let ring = open_ring(polygon);
    for p in ring.iter().chain(ring.first()) {
        _ = writeln!(out, "{} {}", p.lat, p.lon);
    }
    out
}

/// Only one inclusion polygon and one return point fit this format. A missing return point becomes the middle of the
/// polygon.
pub fn to_fen(items: &[MissionItem]) -> Result<String, FileError> {
    let fail = |reason: &str| FileError::CannotSave { format: "a .fen file", reason: reason.into() };
    let mut ret = None;
    let mut polygon = None;
    for zone in fence::from_items(items).map_err(|e| fail(&e.to_string()))? {
        let full = match zone {
            FenceZone::ReturnPoint(p) => ret.replace(p).is_some(),
            FenceZone::Polygon { inclusion: true, vertices } => polygon.replace(vertices).is_some(),
            _ => true,
        };
        if full {
            return Err(fail("it can hold only one inclusion polygon and one return point"));
        }
    }
    let polygon = polygon.ok_or_else(|| fail("there is no inclusion polygon"))?;
    let ret = ret.or_else(|| mean(&polygon)).ok_or_else(|| fail("the polygon is empty"))?;
    let body = to_poly(&polygon);
    let (comment, points) = body.split_once('\n').unwrap_or(("", &body));
    Ok(format!("{comment}\n{} {}\n{points}", ret.lat, ret.lon))
}

/// `RALLY lat lon alt break_alt land_dir flags`. Only position and altitude survive in today's protocol.
pub fn parse_rally(text: &str) -> Result<Plan, FileError> {
    let mut plan = Plan::default();
    for (n, line) in lines(text) {
        let bad = || line_error(n, "expected RALLY, latitude, longitude and altitude");
        let f: Vec<&str> = line.split_whitespace().collect();
        let ["RALLY", lat, lon, alt, ..] = f[..] else { return Err(bad()) };
        let p = LatLon::new(lat.parse().map_err(|_| bad())?, lon.parse().map_err(|_| bad())?);
        let alt: f32 = alt.parse().ok().filter(|a: &f32| a.is_finite()).ok_or_else(bad)?;
        if !p.is_valid() {
            return Err(bad());
        }
        plan.rally.push(MissionItem::global(NAV_RALLY_POINT, FRAME_GLOBAL_RELATIVE_ALT, p.lat, p.lon, alt));
    }
    renumber(&mut plan.rally, 0);
    Ok(plan)
}
