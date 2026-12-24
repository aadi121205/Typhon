//! Shape import from KML, KMZ and GeoJSON.
use super::{FileError, MAX_FILE_BYTES};
use crate::geo::{open_ring, LatLon};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeoPoint {
    pub position: LatLon,
    /// As written in the file; its reference depends on the program that made it.
    pub altitude_m: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Geometry {
    /// Rings come without a repeated closing point.
    Polygon { outer: Vec<LatLon>, holes: Vec<Vec<LatLon>> },
    Line(Vec<GeoPoint>),
    Point(GeoPoint),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    pub name: Option<String>,
    pub geometry: Geometry,
}

fn invalid(what: impl std::fmt::Display) -> FileError {
    FileError::Invalid(what.to_string())
}

fn ring(points: Vec<GeoPoint>) -> Vec<LatLon> {
    let mut r: Vec<LatLon> = points.into_iter().map(|p| p.position).collect();
    r.truncate(open_ring(&r).len());
    r
}

fn geo_point(lon: f64, lat: f64, altitude_m: Option<f64>) -> Result<GeoPoint, FileError> {
    let position = LatLon::new(lat, lon);
    if !position.is_valid() {
        return Err(invalid(format!("position {lat}, {lon} is out of range")));
    }
    Ok(GeoPoint { position, altitude_m: altitude_m.filter(|a| a.is_finite()) })
}

/// `lon,lat[,alt]` tuples separated by blanks. Blanks after commas, which some programs add, are accepted.
fn coordinates(text: &str) -> Result<Vec<GeoPoint>, FileError> {
    let mut tuples: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match tuples.last_mut().filter(|t| t.ends_with(',') || word.starts_with(',')) {
            Some(t) => t.push_str(word),
            None => tuples.push(word.to_string()),
        }
    }
    tuples.iter().map(|t| {
        let bad = || invalid(format!("bad coordinates \"{}\"", t.chars().take(60).collect::<String>()));
        let mut f = t.split(',').map(str::parse::<f64>);
        let (Some(Ok(lon)), Some(Ok(lat))) = (f.next(), f.next()) else { return Err(bad()) };
        geo_point(lon, lat, f.next().and_then(Result::ok))
    }).collect()
}

pub fn parse_kml(text: &str) -> Result<Vec<Shape>, FileError> {
    let doc = roxmltree::Document::parse(text).map_err(invalid)?;
    let mut out = Vec::new();
    let coords_of = |n: roxmltree::Node| {
        let text = n.children().find(|c| c.tag_name().name() == "coordinates").and_then(|c| c.text());
        coordinates(text.unwrap_or(""))
    };
    // Name and geometries of a placemark share the placemark as ancestor; document order keeps them together.
    let mut placemark: Option<(std::ops::Range<usize>, Option<String>)> = None;
    for node in doc.descendants().filter(|n| n.is_element()) {
        let geometry = match node.tag_name().name() {
            "Placemark" => {
                let name = node.children().find(|c| c.tag_name().name() == "name").and_then(|n| n.text());
                placemark = Some((node.range(), name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty())));
                continue;
            }
            "Polygon" => {
                let rings = |boundary: &str| -> Result<Vec<Vec<LatLon>>, FileError> {
                    node.children().filter(|c| c.tag_name().name() == boundary)
                        .flat_map(|b| b.children().filter(|c| c.tag_name().name() == "LinearRing"))
                        .map(|r| coords_of(r).map(ring)).collect()
                };
                let Some(outer) = rings("outerBoundaryIs")?.into_iter().next() else { continue };
                Geometry::Polygon { outer, holes: rings("innerBoundaryIs")? }
            }
            "LinearRing" if !node.parent().is_some_and(|p| p.tag_name().name().ends_with("BoundaryIs")) => {
                Geometry::Polygon { outer: ring(coords_of(node)?), holes: Vec::new() }
            }
            "LineString" => Geometry::Line(coords_of(node)?),
            "Point" => match coords_of(node)?.first() {
                Some(p) => Geometry::Point(*p),
                None => continue,
            },
            "Track" => Geometry::Line(
                node.children().filter(|c| c.tag_name().name() == "coord").filter_map(|c| c.text()).map(|t| {
                    let f: Vec<f64> = t.split_whitespace().filter_map(|v| v.parse().ok()).collect();
                    match f[..] {
                        [lon, lat, ref rest @ ..] => geo_point(lon, lat, rest.first().copied()),
                        _ => Err(invalid("bad track coordinates")),
                    }
                }).collect::<Result<_, _>>()?,
            ),
            _ => continue,
        };
        let empty = match &geometry {
            Geometry::Polygon { outer, .. } => outer.is_empty(),
            Geometry::Line(l) => l.is_empty(),
            Geometry::Point(_) => false,
        };
        if !empty {
            let name = placemark.as_ref().filter(|(r, _)| r.contains(&node.range().start)).and_then(|(_, n)| n.clone());
            out.push(Shape { name, geometry });
        }
    }
    Ok(out)
}

/// Reads the first KML file in the archive.
pub fn parse_kmz(bytes: &[u8]) -> Result<Vec<Shape>, FileError> {
    let kml = crate::archive::unzip_first(bytes, MAX_FILE_BYTES, |n| n.ends_with(".kml"))
        .map_err(invalid)?.ok_or_else(|| invalid("the archive holds no KML file"))?;
    parse_kml(String::from_utf8_lossy(&kml).trim_start_matches('\u{feff}'))
}

pub fn parse_geojson(text: &str) -> Result<Vec<Shape>, FileError> {
    let root: Value = serde_json::from_str(text).map_err(invalid)?;
    let mut out = Vec::new();
    geojson_object(&root, None, &mut out)?;
    Ok(out)
}

/// The recursion is bounded by the nesting limit of the JSON parser.
fn geojson_object(v: &Value, name: Option<&str>, out: &mut Vec<Shape>) -> Result<(), FileError> {
    let children = |key: &str| v.get(key).and_then(Value::as_array).into_iter().flatten();
    let coords = || v.get("coordinates").ok_or_else(|| invalid("a GeoJSON geometry has no coordinates"));
    let parts = || coords()?.as_array().ok_or_else(|| invalid("bad GeoJSON coordinates"));
    let mut push = |geometry| out.push(Shape { name: name.map(str::to_string), geometry });
    match v.get("type").and_then(Value::as_str).unwrap_or("") {
        "FeatureCollection" => children("features").try_for_each(|f| geojson_object(f, None, out)),
        "Feature" => {
            let name = v.get("properties").and_then(|p| p.get("name").or_else(|| p.get("Name"))).and_then(Value::as_str);
            v.get("geometry").filter(|g| !g.is_null()).map_or(Ok(()), |g| geojson_object(g, name, out))
        }
        "GeometryCollection" => children("geometries").try_for_each(|g| geojson_object(g, name, out)),
        "Point" => {
            push(Geometry::Point(position(coords()?)?));
            Ok(())
        }
        "MultiPoint" => positions(coords()?).map(|ps| ps.into_iter().for_each(|p| push(Geometry::Point(p)))),
        "LineString" => positions(coords()?).map(|ps| push(Geometry::Line(ps))),
        "MultiLineString" => parts()?.iter().try_for_each(|l| positions(l).map(|ps| push(Geometry::Line(ps)))),
        "Polygon" => polygon(coords()?).map(&mut push),
        "MultiPolygon" => parts()?.iter().try_for_each(|p| polygon(p).map(&mut push)),
        other => Err(invalid(format!("unknown GeoJSON type \"{}\"", other.chars().take(40).collect::<String>()))),
    }
}

fn position(v: &Value) -> Result<GeoPoint, FileError> {
    let n = |i: usize| v.get(i).and_then(Value::as_f64);
    let (Some(lon), Some(lat)) = (n(0), n(1)) else { return Err(invalid("bad GeoJSON position")) };
    geo_point(lon, lat, n(2))
}

fn positions(v: &Value) -> Result<Vec<GeoPoint>, FileError> {
    v.as_array().ok_or_else(|| invalid("bad GeoJSON coordinates"))?.iter().map(position).collect()
}

fn polygon(v: &Value) -> Result<Geometry, FileError> {
    let rings = v.as_array().ok_or_else(|| invalid("bad GeoJSON polygon"))?;
    let mut rings = rings.iter().map(|r| positions(r).map(ring));
    let outer = rings.next().ok_or_else(|| invalid("a GeoJSON polygon has no rings"))??;
    Ok(Geometry::Polygon { outer, holes: rings.collect::<Result<_, _>>()? })
}
