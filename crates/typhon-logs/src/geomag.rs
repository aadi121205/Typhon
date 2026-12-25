//! The expected earth magnetic field at a place, as ArduPilot computes it (`AP_Declination`).

use crate::geomag_tables::{DECLINATION, INCLINATION, INTENSITY};

/// Field at a place on the surface.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct EarthField {
    /// North, east and down in milligauss.
    pub ned: [f64; 3],
    pub declination_deg: f64,
    pub inclination_deg: f64,
    /// Total strength in milligauss.
    pub strength: f64,
}

impl EarthField {
    /// From a field vector in milligauss (north, east, down).
    pub fn from_ned(ned: [f64; 3]) -> EarthField {
        let horizontal = ned[0].hypot(ned[1]);
        EarthField {
            ned,
            declination_deg: ned[1].atan2(ned[0]).to_degrees(),
            inclination_deg: ned[2].atan2(horizontal).to_degrees(),
            strength: horizontal.hypot(ned[2]),
        }
    }
}

/// Bilinear interpolation in the IGRF tables; `None` for a place that does not exist.
pub fn earth_field(lat: f64, lon: f64) -> Option<EarthField> {
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return None;
    }
    let row = (((lat + 90.0) / 10.0).floor() as usize).min(17);
    let col = (((lon + 180.0) / 10.0).floor() as usize).min(35);
    let fy = (lat + 90.0) / 10.0 - row as f64;
    let fx = (lon + 180.0) / 10.0 - col as f64;
    let mix = |t: &[[f32; 37]; 19]| {
        let low = t[row][col] as f64 * (1.0 - fx) + t[row][col + 1] as f64 * fx;
        let high = t[row + 1][col] as f64 * (1.0 - fx) + t[row + 1][col + 1] as f64 * fx;
        low * (1.0 - fy) + high * fy
    };
    let (dec, inc, strength) = (
        mix(&DECLINATION),
        mix(&INCLINATION),
        mix(&INTENSITY) * 1000.0,
    );
    let (sd, cd) = dec.to_radians().sin_cos();
    let (si, ci) = inc.to_radians().sin_cos();
    Some(EarthField {
        ned: [strength * ci * cd, strength * ci * sd, strength * si],
        declination_deg: dec,
        inclination_deg: inc,
        strength,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canberra_and_bad_places() {
        // The SITL home: about 12 degrees east, 66 degrees up, 580 mG.
        let f = earth_field(-35.363, 149.165).unwrap();
        assert!((f.declination_deg - 12.3).abs() < 1.0, "{f:?}");
        assert!((f.inclination_deg + 66.0).abs() < 1.5, "{f:?}");
        assert!((f.strength - 580.0).abs() < 20.0, "{f:?}");
        assert!(earth_field(91.0, 0.0).is_none() && earth_field(f64::NAN, 0.0).is_none());
        assert!(earth_field(90.0, 180.0).is_some() && earth_field(-90.0, -180.0).is_some());
        let back = EarthField::from_ned(f.ned);
        assert!((back.declination_deg - f.declination_deg).abs() < 1e-9);
    }
}
