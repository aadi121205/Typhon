//! KML and GPX export for viewing plans in other programs.
use super::{FileError, Plan};
use crate::commands::{self, AltitudeFrame};
use crate::fence::{self, FenceZone};
use crate::geo::{destination, LatLon};
use crate::path::{home, home_altitude, resolve_altitude};
use std::fmt::Write;

const XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n";

fn ring_text(points: &[LatLon]) -> String {
    points.iter().chain(points.first()).map(|p| format!("{:.7},{:.7},0 ", p.lon, p.lat)).collect()
}

/// The mission as a path with one placemark per located item, plus fence zones and rally points.
pub fn to_kml(plan: &Plan) -> Result<String, FileError> {
    let mut out = format!("{XML}<kml xmlns=\"http://www.opengis.net/kml/2.2\">\n<Document>\n<name>Plan</name>\n");
    let points: Vec<_> = plan.mission.iter().enumerate()
        .filter_map(|(i, it)| Some((i, it, it.location()?, AltitudeFrame::from_mav(it.frame)?))).collect();
    let mode = |f| if f == AltitudeFrame::Absolute { "absolute" } else { "relativeToGround" };
    // One path has one altitude mode, so mixed plans are resolved to sea level where home is known.
    let start = usize::from(home(&plan.mission).is_some());
    let path: Vec<_> = points.iter().filter(|(i, it, ..)| *i >= start && commands::is_nav(it.command)).collect();
    if let Some((.., first)) = path.first() {
        let uniform = path.iter().all(|(.., f)| f == first);
        let amsl = home_altitude(&plan.mission);
        let mode = if uniform { mode(*first) } else { "absolute" };
        let coords: String = path.iter().map(|(_, it, p, f)| {
            let z = it.z as f64;
            let alt = if uniform { z } else { resolve_altitude(z, *f, None, amsl, None).unwrap_or(z) };
            format!("{:.7},{:.7},{alt} ", p.lon, p.lat)
        }).collect();
        _ = writeln!(out, "<Placemark><name>Mission</name><LineString><altitudeMode>{mode}</altitudeMode><coordinates>{coords}</coordinates></LineString></Placemark>");
    }
    for (i, it, p, f) in &points {
        let name = if *i < start { "Home".to_string() } else { format!("{i} {}", commands::name(it.command)) };
        _ = writeln!(out, "<Placemark><name>{name}</name><Point><altitudeMode>{}</altitudeMode><coordinates>{:.7},{:.7},{}</coordinates></Point></Placemark>", mode(*f), p.lon, p.lat, it.z);
    }
    let zones = fence::from_items(&plan.fence).map_err(|e| FileError::CannotSave { format: "KML", reason: e.to_string() })?;
    for zone in &zones {
        let (inclusion, ring) = match zone {
            FenceZone::Polygon { inclusion, vertices } => (*inclusion, vertices.clone()),
            FenceZone::Circle { inclusion, center, radius_m } => {
                (*inclusion, (0..72).map(|i| destination(*center, i as f64 * 5.0, *radius_m)).collect())
            }
            FenceZone::ReturnPoint(p) => {
                _ = writeln!(out, "<Placemark><name>Fence return point</name><Point><coordinates>{:.7},{:.7},0</coordinates></Point></Placemark>", p.lon, p.lat);
                continue;
            }
        };
        let name = if inclusion { "Inclusion fence" } else { "Exclusion fence" };
        _ = writeln!(out, "<Placemark><name>{name}</name><Polygon><outerBoundaryIs><LinearRing><coordinates>{}</coordinates></LinearRing></outerBoundaryIs></Polygon></Placemark>", ring_text(&ring));
    }
    for (i, r) in plan.rally.iter().enumerate() {
        _ = writeln!(out, "<Placemark><name>Rally {}</name><Point><altitudeMode>relativeToGround</altitudeMode><coordinates>{:.7},{:.7},{}</coordinates></Point></Placemark>", i + 1, r.lon(), r.lat(), r.z);
    }
    out.push_str("</Document>\n</kml>\n");
    Ok(out)
}

/// The mission as a GPX route, with home and rally points as waypoints. GPX elevations are above sea level, so they
/// are left out where that is unknown.
pub fn to_gpx(plan: &Plan) -> String {
    let mut out = format!("{XML}<gpx version=\"1.1\" creator=\"Typhon\" xmlns=\"http://www.topografix.com/GPX/1/1\">\n");
    let amsl = home_altitude(&plan.mission);
    let start = usize::from(home(&plan.mission).is_some());
    let mut route = String::new();
    let rally = plan.rally.iter().enumerate().map(|(i, it)| ("wpt", format!("Rally {}", i + 1), it));
    let mission = plan.mission.iter().enumerate().map(|(i, it)| {
        if i < start { ("wpt", "Home".to_string(), it) } else { ("rtept", format!("{i} {}", commands::name(it.command)), it) }
    });
    for (tag, name, it) in mission.chain(rally) {
        if tag == "rtept" && !commands::is_nav(it.command) {
            continue;
        }
        let (Some(p), Some(f)) = (it.location(), AltitudeFrame::from_mav(it.frame)) else { continue };
        let ele = resolve_altitude(it.z as f64, f, None, amsl, None).map(|a| format!("<ele>{a:.2}</ele>")).unwrap_or_default();
        let line = format!("<{tag} lat=\"{:.7}\" lon=\"{:.7}\">{ele}<name>{name}</name></{tag}>\n", p.lat, p.lon);
        if tag == "wpt" { out.push_str(&line) } else { route.push_str(&line) }
    }
    // The schema wants waypoints before routes.
    if !route.is_empty() {
        _ = write!(out, "<rte><name>Mission</name>\n{route}</rte>\n");
    }
    out.push_str("</gpx>\n");
    out
}
