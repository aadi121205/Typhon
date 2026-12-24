//! Reading positions that people type: decimal degrees, degrees-minutes-seconds, UTM and MGRS.
use typhon_plan::LatLon;

/// Accepts `-35.36, 149.16`, `35°21'48"S 149°9'55"E`, `N 35 21.8 E 149 9.9`, `55H 696000 6085000` and `55HFA9600085000`.
pub fn parse(text: &str) -> Result<LatLon, String> {
    let t = text.trim().to_uppercase();
    if t.is_empty() {
        return Err("Type a position".into());
    }
    if let Some(p) = mgrs(&t).or_else(|| utm(&t)) {
        return p;
    }
    let p = degrees(&t).ok_or("Not a position. Examples: -35.3632, 149.1652 or 35°21'48\"S 149°9'55\"E or 55H 696000 6085000")?;
    if p.is_valid() { Ok(p) } else { Err("Latitude must be within ±90 and longitude within ±180".into()) }
}

/// One latitude or longitude in any of the degree forms.
pub fn parse_angle(text: &str) -> Option<f64> {
    let t = text.trim().to_uppercase();
    let (n, letters) = numbers(&t)?;
    let letter = match letters[..] {
        [] => None,
        [c] => Some(c),
        _ => return None,
    };
    combine(&n, letter.map(|c| matches!(c, 'S' | 'W')))
}

/// Numbers, and the hemisphere letters among them. `None` for any other text.
fn numbers(t: &str) -> Option<(Vec<f64>, Vec<char>)> {
    let mut n = vec![];
    let mut letters = vec![];
    let mut word = String::new();
    for c in t.chars().chain([' ']) {
        if c.is_ascii_digit() || matches!(c, '.' | '-' | '+') {
            word.push(c);
            continue;
        }
        if !word.is_empty() {
            n.push(word.parse().ok()?);
            word.clear();
        }
        match c {
            'N' | 'S' | 'E' | 'W' => letters.push(c),
            _ if c.is_whitespace() || ",;:°º'’′\"”″/".contains(c) => {}
            _ => return None,
        }
    }
    Some((n, letters))
}

/// Degrees, minutes, seconds. `south`: hemisphere letter, if given.
fn combine(n: &[f64], negative: Option<bool>) -> Option<f64> {
    if n.is_empty() || n.len() > 3 || n[1..].iter().any(|v| !(0.0..60.0).contains(v)) {
        return None;
    }
    let size = n[0].abs() + n.get(1).unwrap_or(&0.0) / 60.0 + n.get(2).unwrap_or(&0.0) / 3600.0;
    if n[0].is_sign_negative() && negative.is_some() {
        return None;
    }
    Some(if negative.unwrap_or(n[0].is_sign_negative()) { -size } else { size })
}

fn degrees(t: &str) -> Option<LatLon> {
    let (n, letters) = numbers(t)?;
    if n.is_empty() || n.len() % 2 != 0 {
        return None;
    }
    let (a, b) = n.split_at(n.len() / 2);
    match letters[..] {
        [] => Some(LatLon::new(combine(a, None)?, combine(b, None)?)),
        [x @ ('N' | 'S'), y @ ('E' | 'W')] => Some(LatLon::new(combine(a, Some(x == 'S'))?, combine(b, Some(y == 'W'))?)),
        [x @ ('E' | 'W'), y @ ('N' | 'S')] => Some(LatLon::new(combine(b, Some(y == 'S'))?, combine(a, Some(x == 'W'))?)),
        _ => None,
    }
}

/// Splits `55H...` into zone, band and the rest.
fn zone(t: &str) -> Option<(u32, char, &str)> {
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    let zone: u32 = t.get(..digits)?.parse().ok().filter(|z| (1..=60).contains(z))?;
    let rest = t[digits..].trim_start();
    let band = rest.chars().next().filter(|c| "CDEFGHJKLMNPQRSTUVWX".contains(*c))?;
    Some((zone, band, &rest[1..]))
}

/// `None`: not this format.
fn utm(t: &str) -> Option<Result<LatLon, String>> {
    let (z, band, rest) = zone(t)?;
    let n: Vec<f64> = rest.replace([',', 'E', 'N'], " ").split_whitespace().map(|w| w.trim_end_matches('M').parse()).collect::<Result<_, _>>().ok()?;
    let [e, n] = n[..] else { return None };
    if !(100_000.0..1_000_000.0).contains(&e) || !(0.0..=10_000_000.0).contains(&n) {
        return Some(Err("UTM easting or northing is out of range".into()));
    }
    Some(Ok(from_utm(z, band >= 'N', e, n)))
}

fn mgrs(t: &str) -> Option<Result<LatLon, String>> {
    let (z, band, rest) = zone(t)?;
    let rest: Vec<char> = rest.chars().filter(|c| !c.is_whitespace()).collect();
    let (col, row) = (*rest.first()?, *rest.get(1)?);
    if !col.is_ascii_alphabetic() || !row.is_ascii_alphabetic() || !rest[2..].iter().all(char::is_ascii_digit) {
        return None;
    }
    let digits = &rest[2..];
    if !digits.len().is_multiple_of(2) || digits.len() > 10 {
        return Some(Err("An MGRS position needs the same number of digits for easting and northing".into()));
    }
    let sets = ["ABCDEFGH", "JKLMNPQR", "STUVWXYZ"];
    let bad = || Some(Err(format!("{col}{row} is not a square of zone {z}")));
    let Some(c) = sets[(z as usize - 1) % 3].find(col) else { return bad() };
    let Some(r) = "ABCDEFGHJKLMNPQRSTUV".find(row) else { return bad() };
    let half = digits.len() / 2;
    let part = |d: &[char]| d.iter().collect::<String>().parse::<f64>().unwrap_or(0.0) * 10f64.powi(5 - half as i32);
    let easting = (c as f64 + 1.0) * 1e5 + part(&digits[..half]);
    let r = (r + if z % 2 == 0 { 15 } else { 0 }) % 20;
    let northing = r as f64 * 1e5 + part(&digits[half..]);
    // The letters repeat every 2000 km: take the repetition that lies in the latitude band.
    let south = -80.0 + 8.0 * "CDEFGHJKLMNPQRSTUVWX".find(band)? as f64;
    let north = if band == 'X' { 84.0 } else { south + 8.0 };
    let found = (0..5).map(|k| from_utm(z, band >= 'N', easting, northing + k as f64 * 2e6)).find(|p| (south - 1.0..=north + 1.0).contains(&p.lat));
    Some(found.ok_or_else(|| format!("{col}{row} is not in band {band}")))
}

/// Inverse transverse Mercator (Krüger series to third order, better than a millimetre inside a zone).
fn from_utm(zone: u32, north: bool, easting: f64, northing: f64) -> LatLon {
    const A: f64 = 6_378_137.0;
    const F: f64 = 1.0 / 298.257_223_563;
    let n = F / (2.0 - F);
    let r = A / (1.0 + n) * (1.0 + n * n / 4.0 + n.powi(4) / 64.0);
    let beta = [n / 2.0 - 2.0 / 3.0 * n * n + 37.0 / 96.0 * n.powi(3), n * n / 48.0 + n.powi(3) / 15.0, 17.0 / 480.0 * n.powi(3)];
    let delta = [2.0 * n - 2.0 / 3.0 * n * n - 2.0 * n.powi(3), 7.0 / 3.0 * n * n - 8.0 / 5.0 * n.powi(3), 56.0 / 15.0 * n.powi(3)];
    let xi = (northing - if north { 0.0 } else { 1e7 }) / (0.9996 * r);
    let eta = (easting - 5e5) / (0.9996 * r);
    let (mut x, mut y) = (xi, eta);
    for (j, b) in beta.iter().enumerate() {
        let k = 2.0 * (j as f64 + 1.0);
        x -= b * (k * xi).sin() * (k * eta).cosh();
        y -= b * (k * xi).cos() * (k * eta).sinh();
    }
    let chi = (x.sin() / y.cosh()).asin();
    let lat = chi + delta.iter().enumerate().map(|(j, d)| d * (2.0 * (j as f64 + 1.0) * chi).sin()).sum::<f64>();
    let lon = y.sinh().atan2(x.cos()).to_degrees() + zone as f64 * 6.0 - 183.0;
    LatLon::new(lat.to_degrees(), typhon_plan::geo::wrap_lon(lon))
}

pub fn format(p: LatLon) -> String {
    format!("{:.7}, {:.7}", p.lat, p.lon)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(text: &str, lat: f64, lon: f64, tolerance: f64) {
        let p = parse(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        assert!((p.lat - lat).abs() < tolerance && (p.lon - lon).abs() < tolerance, "{text}: {p:?}");
    }

    #[test]
    fn degrees_forms() {
        near("-35.363262, 149.165237", -35.363262, 149.165237, 1e-9);
        near("-35.363262 149.165237", -35.363262, 149.165237, 1e-9);
        near("35.5 S, 149.25 E", -35.5, 149.25, 1e-9);
        near("35°21'47.7\"S 149°9'54.9\"E", -35.363250, 149.165250, 1e-6);
        near("n 48 51.5 w 2 30", 48.858333, -2.5, 1e-6);
        near("E 2 30, N 48 30", 48.5, 2.5, 1e-9);
        near("-0.5, 0.25", -0.5, 0.25, 1e-12);
        near("-0 30 0, 10 0 0", -0.5, 10.0, 1e-12);
    }

    #[test]
    fn grid_forms() {
        // The CN Tower, and the Eiffel tower: published UTM and MGRS values.
        near("17T 630084 4833438", 43.642567, -79.387139, 1e-5);
        near("17T 630084E 4833438N", 43.642567, -79.387139, 1e-5);
        near("31U DQ 48251 11932", 48.85825, 2.2945, 1e-4);
        near("31UDQ4825111932", 48.85825, 2.2945, 1e-4);
        // Checked against another inverse formula (Snyder).
        near("18SUJ2337106519", 38.889801, -77.036543, 1e-5);
        // Southern hemisphere: both notations agree.
        let a = parse("55H 696650 6084700").unwrap();
        let b = parse("55HFA9665084700").unwrap();
        assert!(a.distance_to(b) < 0.01 && (-36.0..-35.0).contains(&a.lat) && (149.0..150.0).contains(&a.lon), "{a:?} {b:?}");
    }

    #[test]
    fn refuses_nonsense() {
        for t in ["", "hello", "95, 10", "10", "10, 200", "10 70 0, 5 0 0", "1 2 3", "99Z 1 2", "31UDQ123", "35 S 20 N", "-35 S 20 E", "31UIQ1212"] {
            assert!(parse(t).is_err(), "{t}");
        }
        assert_eq!(parse_angle("35 30 S"), Some(-35.5));
        assert_eq!(parse_angle("abc"), None);
    }
}
