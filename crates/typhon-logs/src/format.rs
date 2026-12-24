//! FMT descriptions and field decoding.

use std::sync::OnceLock;

pub(crate) const FMT_TYPE: u8 = 0x80;
pub(crate) const MAGIC: [u8; 2] = [0xA3, 0x95];
pub(crate) const HEADER_LEN: usize = 3;

/// One decoded field.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(untagged)]
pub enum Value {
    Int(i64),
    UInt(u64),
    Float(f64),
    Text(String),
    /// Format character `a`: 32 raw samples.
    Array(Vec<i16>),
}

impl Value {
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(v) => Some(*v as f64),
            Value::UInt(v) => Some(*v as f64),
            Value::Float(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Text(s) => Some(s),
            _ => None,
        }
    }
}

/// Multiplication by a power of ten below one is done as a division, which rounds correctly (12345678 / 1e7).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Scale {
    One,
    Mul(f64),
    Div(f64),
}

impl Scale {
    pub fn from_multiplier(m: f64) -> Scale {
        // 0 is the '-' entry: "no multiplier".
        if m == 0.0 || m == 1.0 || !m.is_finite() {
            return Scale::One;
        }
        let inv = 1.0 / m;
        if m.abs() < 1.0 && (inv - inv.round()).abs() < inv.abs() * 1e-9 {
            Scale::Div(inv.round())
        } else {
            Scale::Mul(m)
        }
    }

    pub fn apply(self, v: f64) -> f64 {
        match self {
            Scale::One => v,
            Scale::Mul(m) => v * m,
            Scale::Div(d) => v / d,
        }
    }
}

/// Size in bytes of a format character, `None` if it is not known.
pub(crate) fn type_size(c: u8) -> Option<usize> {
    Some(match c {
        b'a' | b'Z' => 64,
        b'b' | b'B' | b'M' => 1,
        b'h' | b'H' | b'c' | b'C' | b'g' => 2,
        b'i' | b'I' | b'f' | b'n' | b'e' | b'E' | b'L' => 4,
        b'd' | b'q' | b'Q' => 8,
        b'N' => 16,
        _ => return None,
    })
}

/// Scaling implied by the legacy format characters.
fn implied_scale(c: u8) -> Option<Scale> {
    match c {
        b'c' | b'C' | b'e' | b'E' => Some(Scale::Div(1e2)),
        b'L' => Some(Scale::Div(1e7)),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Field {
    pub name: String,
    pub ty: u8,
    /// Offset from the start of the message, header included.
    pub offset: usize,
    pub unit: Option<String>,
    pub scale: Scale,
}

impl Field {
    pub fn is_text(&self) -> bool {
        matches!(self.ty, b'n' | b'N' | b'Z')
    }
    pub fn is_numeric(&self) -> bool {
        !self.is_text() && self.ty != b'a'
    }
    pub fn is_float(&self) -> bool {
        matches!(self.ty, b'f' | b'd' | b'g')
    }
}

#[derive(Debug)]
pub(crate) struct Format {
    pub type_id: u8,
    pub name: String,
    pub length: usize,
    pub format: String,
    pub columns: String,
    pub fields: Vec<Field>,
    pub instance_field: Option<usize>,
    /// Field index and seconds per unit.
    pub time_field: Option<(usize, f64)>,
    /// Byte offset of every message of this format.
    pub rows: Vec<u64>,
    pub instances: OnceLock<Vec<(i64, usize)>>,
}

impl Format {
    pub fn new(
        type_id: u8,
        name: &str,
        length: usize,
        format: &str,
        columns: &str,
        text: bool,
    ) -> Option<Format> {
        let name_ok =
            !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if !name_ok
            || !format.bytes().all(|b| b.is_ascii_alphabetic())
            || (!text && length < HEADER_LEN)
        {
            return None;
        }
        let mut fields = Vec::new();
        let mut offset = HEADER_LEN;
        for (ty, col) in format.bytes().zip(columns.split(',')) {
            // An unknown character hides every later offset: keep what comes before it.
            let Some(size) = type_size(ty) else { break };
            if !text && offset + size > length {
                break;
            }
            // Text logs hold values that already have the legacy scaling applied.
            let scale = if text {
                Scale::One
            } else {
                implied_scale(ty).unwrap_or(Scale::One)
            };
            fields.push(Field {
                name: col.trim().to_string(),
                ty,
                offset,
                unit: None,
                scale,
            });
            offset += size;
        }
        let numeric = |n: &str| fields.iter().position(|f| f.name == n && f.is_numeric());
        // Logs from before 2015: TimeMS, except in GPS messages where TimeMS is the GPS time of week and T the uptime.
        let time_field = numeric("TimeUS").map(|i| (i, 1e-6)).or_else(|| {
            if numeric("Week").is_some() {
                numeric("T").map(|i| (i, 1e-3))
            } else {
                numeric("TimeMS").map(|i| (i, 1e-3))
            }
        });
        Some(Format {
            type_id,
            name: name.to_string(),
            length,
            format: format.to_string(),
            columns: columns.to_string(),
            fields,
            instance_field: None,
            time_field,
            rows: Vec::new(),
            instances: OnceLock::new(),
        })
    }

    pub fn field_index(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|f| f.name == name)
    }

    /// Apply an FMTU message.
    pub fn apply_units(
        &mut self,
        units: &str,
        mults: &str,
        unit: &dyn Fn(u8) -> Option<String>,
        mult: &dyn Fn(u8) -> Option<f64>,
    ) {
        for (i, id) in units.bytes().enumerate() {
            let Some(field) = self.fields.get_mut(i) else {
                break;
            };
            if id == b'#' {
                if self.instance_field.is_none() && field.is_numeric() && !field.is_float() {
                    self.instance_field = Some(i);
                }
                continue;
            }
            field.unit = unit(id).filter(|u| !u.is_empty());
        }
        for (field, id) in self.fields.iter_mut().zip(mults.bytes()) {
            // Legacy characters keep their implied scale. ArduPilot sets the equal multiplier for them or leaves it
            // blank, so using both would scale twice and using only the multiplier would miss some (GPS.HDop).
            if implied_scale(field.ty).is_none() && field.is_numeric() {
                field.scale = Scale::from_multiplier(mult(id).unwrap_or(1.0));
            }
        }
    }
}

fn bytes_at<const N: usize>(data: &[u8], at: usize) -> Option<[u8; N]> {
    data.get(at..at.checked_add(N)?)?.try_into().ok()
}

/// Raw (unscaled) number of a binary field.
pub(crate) fn binary_number(data: &[u8], at: usize, ty: u8) -> Option<f64> {
    Some(match ty {
        b'b' => bytes_at::<1>(data, at)?[0] as i8 as f64,
        b'B' | b'M' => bytes_at::<1>(data, at)?[0] as f64,
        b'h' | b'c' => i16::from_le_bytes(bytes_at(data, at)?) as f64,
        b'H' | b'C' => u16::from_le_bytes(bytes_at(data, at)?) as f64,
        b'i' | b'e' | b'L' => i32::from_le_bytes(bytes_at(data, at)?) as f64,
        b'I' | b'E' => u32::from_le_bytes(bytes_at(data, at)?) as f64,
        b'f' => f32::from_le_bytes(bytes_at(data, at)?) as f64,
        b'd' => f64::from_le_bytes(bytes_at(data, at)?),
        b'g' => half_to_f64(u16::from_le_bytes(bytes_at(data, at)?)),
        b'q' => i64::from_le_bytes(bytes_at(data, at)?) as f64,
        b'Q' => u64::from_le_bytes(bytes_at(data, at)?) as f64,
        _ => return None,
    })
}

/// Raw value of a binary field, integers kept exact.
pub(crate) fn binary_value(data: &[u8], at: usize, ty: u8) -> Option<Value> {
    Some(match ty {
        b'q' => Value::Int(i64::from_le_bytes(bytes_at(data, at)?)),
        b'Q' => Value::UInt(u64::from_le_bytes(bytes_at(data, at)?)),
        b'n' | b'N' | b'Z' => {
            Value::Text(text_from(data.get(at..at.checked_add(type_size(ty)?)?)?))
        }
        b'a' => {
            let raw = data.get(at..at.checked_add(64)?)?;
            Value::Array(
                raw.chunks_exact(2)
                    .map(|c| i16::from_le_bytes([c[0], c[1]]))
                    .collect(),
            )
        }
        b'f' | b'd' | b'g' => Value::Float(binary_number(data, at, ty)?),
        _ => Value::Int(binary_number(data, at, ty)? as i64),
    })
}

/// Fixed-size C string: ends at the first NUL. UTF-8, else Latin-1 like pymavlink.
pub(crate) fn text_from(raw: &[u8]) -> String {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    let raw = &raw[..end];
    match std::str::from_utf8(raw) {
        Ok(s) => s.to_string(),
        Err(_) => raw.iter().map(|&b| b as char).collect(),
    }
}

pub(crate) fn half_to_f64(h: u16) -> f64 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = ((h >> 10) & 0x1f) as i32;
    let frac = (h & 0x3ff) as f64;
    sign * match exp {
        0 => frac * 2f64.powi(-24),
        31 if frac == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        _ => (1.0 + frac / 1024.0) * 2f64.powi(exp - 15),
    }
}

/// Unit labels used when the log has no UNIT message for an id (AP_Logger/LogStructure.h `log_Units`).
pub(crate) fn default_unit(id: u8) -> Option<&'static str> {
    Some(match id {
        b'A' => "A",
        b'a' => "Ah",
        b'd' => "deg",
        b'b' => "B",
        b'B' => "B/s",
        b'k' => "deg/s",
        b'D' => "deglatitude",
        b'e' => "deg/s/s",
        b'E' => "rad/s",
        b'G' => "Gauss",
        b'h' => "degheading",
        b'i' => "A.s",
        b'J' => "W.s",
        b'l' => "l",
        b'L' => "rad/s/s",
        b'm' => "m",
        b'n' => "m/s",
        b'N' => "N",
        b'o' => "m/s/s",
        b'O' => "degC",
        b'%' => "%",
        b'S' => "satellites",
        b's' => "s",
        b't' => "N.m",
        b'q' => "rpm",
        b'r' => "rad",
        b'U' => "deglongitude",
        b'u' => "ppm",
        b'v' => "V",
        b'P' => "Pa",
        b'w' => "Ohm",
        b'W' => "Watt",
        b'X' => "W.h",
        b'y' => "l/s",
        b'Y' => "us",
        b'z' => "Hz",
        _ => return None,
    })
}

/// Same for multipliers (`log_Multipliers`).
pub(crate) fn default_multiplier(id: u8) -> Option<f64> {
    Some(match id {
        b'2' => 1e2,
        b'1' => 1e1,
        b'0' | b'?' => 1.0,
        b'A' => 1e-1,
        b'B' => 1e-2,
        b'C' => 1e-3,
        b'D' => 1e-4,
        b'E' => 1e-5,
        b'F' => 1e-6,
        b'G' => 1e-7,
        b'I' => 1e-9,
        b'!' => 3.6,
        b'/' => 3600.0,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_floats() {
        for (bits, want) in [
            (0x3c00, 1.0),
            (0xc000, -2.0),
            (0x7bff, 65504.0),
            (0x0001, 2f64.powi(-24)),
            (0x3555, 0.333251953125),
        ] {
            assert_eq!(half_to_f64(bits), want);
        }
        assert!(half_to_f64(0x7e00).is_nan());
        assert_eq!(half_to_f64(0xfc00), f64::NEG_INFINITY);
    }

    #[test]
    fn scales_round_like_division() {
        assert_eq!(Scale::from_multiplier(1e-7), Scale::Div(1e7));
        assert_eq!(Scale::from_multiplier(1e-2), Scale::Div(1e2));
        assert_eq!(Scale::from_multiplier(3.6), Scale::Mul(3.6));
        assert_eq!(Scale::from_multiplier(0.0), Scale::One);
        assert_eq!(
            Scale::from_multiplier(1e-7).apply(-353632621.0),
            -35.3632621
        );
    }
}
