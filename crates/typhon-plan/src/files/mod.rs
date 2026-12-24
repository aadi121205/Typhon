//! Plan, parameter and shape files. The format is recognised from the content; the file name only settles the one
//! case where two formats look alike (`.fen` and `.poly`).
mod export;
mod params;
mod qgc;
mod shapes;
mod text;

pub use export::{to_gpx, to_kml};
pub use params::{diff_params, parse_params, to_param_text, ParamDiff, ParamFile, ParamStyle};
pub use qgc::{parse_qgc_plan, to_qgc_plan};
pub use shapes::{parse_geojson, parse_kml, parse_kmz, GeoPoint, Geometry, Shape};
pub use text::{parse_fen, parse_points, parse_rally, parse_waypoints, to_fen, to_poly, to_waypoints};

use crate::commands::Vehicle;
use crate::geo::LatLon;
use crate::item::{MissionItem, PlanKind};
use crate::path;
use std::path::Path;
use thiserror::Error;

/// Larger files are refused.
pub const MAX_FILE_BYTES: u64 = 64 << 20;

#[derive(Debug, Error)]
pub enum FileError {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("the file is larger than {} MB", MAX_FILE_BYTES >> 20)]
    TooLarge,
    #[error("not a mission, fence, rally, parameter, KML, KMZ or GeoJSON file")]
    UnknownFormat,
    /// Lines count from 1.
    #[error("line {line}: {message}")]
    Line { line: usize, message: String },
    #[error("{0}")]
    Invalid(String),
    #[error("cannot save this as {format}: {reason}")]
    CannotSave { format: &'static str, reason: String },
}

fn line_error(index: usize, message: impl Into<String>) -> FileError {
    FileError::Line { line: index + 1, message: message.into() }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Format {
    /// `QGC WPL 110` text, holding a mission, fence or rally points.
    Waypoints,
    QgcPlan,
    /// Mission Planner fence: return point, then a polygon.
    Fen,
    /// Mission Planner polygon.
    Poly,
    /// `RALLY` lines.
    Rally,
    Params,
    Kml,
    Kmz,
    GeoJson,
}

/// Everything a plan file can hold, in the form that goes to the vehicle.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Plan {
    /// Item 0 is home when `path::home` says so.
    pub mission: Vec<MissionItem>,
    pub fence: Vec<MissionItem>,
    pub rally: Vec<MissionItem>,
    pub vehicle: Option<Vehicle>,
    pub cruise_speed_ms: Option<f64>,
    pub hover_speed_ms: Option<f64>,
    /// Polygons (or lines) that surveys in the file were generated from. Not saved.
    pub survey_shapes: Vec<Vec<LatLon>>,
    /// Things in the file that were skipped or look wrong. Show them to the user.
    pub warnings: Vec<String>,
}

impl Plan {
    pub fn items(&self, kind: PlanKind) -> &[MissionItem] {
        match kind {
            PlanKind::Mission => &self.mission,
            PlanKind::Fence => &self.fence,
            PlanKind::Rally => &self.rally,
        }
    }
    pub fn home(&self) -> Option<LatLon> {
        path::home(&self.mission).flatten()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Loaded {
    Plan(Plan),
    /// From a `.poly` file, without a repeated closing point.
    Polygon(Vec<LatLon>),
    Params(ParamFile),
    Shapes(Vec<Shape>),
}

/// Recognises a format from the content. `name` is a file name or extension, used only to tell `.fen` from `.poly`
/// when the points do not settle it.
pub fn detect(bytes: &[u8], name: &str) -> Option<Format> {
    if bytes.starts_with(b"PK\x03\x04") {
        return Some(Format::Kmz);
    }
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim_start_matches('\u{feff}').trim_start();
    if text.starts_with('{') {
        let v: serde_json::Value = serde_json::from_str(text).ok()?;
        return match v.get("fileType").and_then(|t| t.as_str()) {
            Some("Plan") => Some(Format::QgcPlan),
            None if v.get("type").is_some() => Some(Format::GeoJson),
            _ => None,
        };
    }
    if text.starts_with('<') {
        return text.contains("<kml").then_some(Format::Kml);
    }
    if text.starts_with("QGC WPL") {
        return Some(Format::Waypoints);
    }
    let first = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with(['#', '@']))?;
    if first.starts_with("RALLY") && first.split_whitespace().count() >= 4 {
        return Some(Format::Rally);
    }
    if text::point(first).is_some() {
        let points = parse_points(text).ok()?;
        let closed_fence = points.len() >= 5 && points.get(1) == points.last();
        let closed_polygon = points.len() >= 4 && points.first() == points.last();
        let named_fence = name.to_ascii_lowercase().ends_with("fen") || name.to_ascii_lowercase().contains("fence");
        return Some(if closed_fence || (named_fence && !closed_polygon) { Format::Fen } else { Format::Poly });
    }
    params::parse_line(first).is_some().then_some(Format::Params)
}

/// Parses any supported file. See [`detect`] for `name`.
pub fn parse(bytes: &[u8], name: &str) -> Result<Loaded, FileError> {
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(FileError::TooLarge);
    }
    let format = detect(bytes, name).ok_or(FileError::UnknownFormat)?;
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim_start_matches('\u{feff}');
    Ok(match format {
        Format::Waypoints => Loaded::Plan(parse_waypoints(text)?),
        Format::QgcPlan => Loaded::Plan(parse_qgc_plan(text)?),
        Format::Fen => Loaded::Plan(parse_fen(text)?),
        Format::Rally => Loaded::Plan(parse_rally(text)?),
        Format::Poly => {
            let mut points = parse_points(text)?;
            points.truncate(crate::geo::open_ring(&points).len());
            Loaded::Polygon(points)
        }
        Format::Params => Loaded::Params(parse_params(text)?),
        Format::Kml => Loaded::Shapes(parse_kml(text)?),
        Format::Kmz => Loaded::Shapes(parse_kmz(bytes)?),
        Format::GeoJson => Loaded::Shapes(parse_geojson(text)?),
    })
}

pub fn load(path: &Path) -> Result<Loaded, FileError> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    parse(&bytes, &path.file_name().unwrap_or_default().to_string_lossy())
}

/// Saves a plan in the format of the extension: `.plan`, `.kml` and `.gpx` hold the whole plan, `.fen` its fence,
/// and `.waypoints` or `.txt` one kind, given by `kind`.
pub fn save_plan(path: &Path, plan: &Plan, kind: PlanKind) -> Result<(), FileError> {
    let ext = path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    let text = match ext.as_str() {
        "plan" => to_qgc_plan(plan)?,
        "kml" => to_kml(plan)?,
        "gpx" => to_gpx(plan),
        "fen" => to_fen(&plan.fence)?,
        "waypoints" | "txt" => to_waypoints(plan.items(kind)),
        _ => return Err(FileError::Invalid(format!("unknown plan file extension \"{ext}\""))),
    };
    save_text(path, &text)
}

/// Replaces the file in one step, so a crash cannot leave half of it.
pub fn save_text(path: &Path, text: &str) -> Result<(), FileError> {
    Ok(crate::terrain::write_atomic(path, text.as_bytes())?)
}
