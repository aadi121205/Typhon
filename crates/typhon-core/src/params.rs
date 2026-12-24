//! Parameter download (MAVFTP first, classic protocol as fallback), verified writes.
use crate::{ftp::Ftp, Error, Event, Progress, Result, Vehicle};
use serde::Serialize;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Param { pub value: f32, pub default: Option<f32>, /// MAV_PARAM_TYPE
    pub ty: u8, pub index: Option<u16> }
impl Param { pub fn is_int(&self) -> bool { self.ty != 9 && self.ty != 10 } }

/// Shortest text that reads back as the same value.
pub fn format_value(v: f32) -> String { if v == v.trunc() && v.abs() < 1e9 { format!("{}", v as i64) } else { format!("{v}") } }

/// Parse ArduPilot's packed `@PARAM/param.pck` file.
pub fn parse_pck(d: &[u8]) -> Option<BTreeMap<String, Param>> {
    let u16at = |o: usize| Some(u16::from_le_bytes([*d.get(o)?, *d.get(o + 1)?]));
    let magic = u16at(0)?; if magic != 0x671b && magic != 0x671c { return None; }
    let n = u16at(2)?; let mut i = 6; let mut last: Vec<u8> = vec![]; let mut out = BTreeMap::new();
    while i < d.len() {
        if d[i] == 0 { i += 1; continue; }
        let (t, flags) = (d[i] & 15, d[i] >> 4); let b = *d.get(i + 1)?; let (common, len) = ((b & 15) as usize, (b >> 4) as usize + 1); i += 2;
        let mut name = last.get(..common)?.to_vec(); name.extend_from_slice(d.get(i..i + len)?); i += len;
        let (sz, ty) = match t { 1 => (1, 2), 2 => (2, 4), 3 => (4, 6), 4 => (4, 9), _ => return None };
        let val = |o: usize| -> Option<f32> { let b = d.get(o..o + sz)?; Some(match t { 1 => b[0] as i8 as f32, 2 => i16::from_le_bytes([b[0], b[1]]) as f32, 3 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32, _ => f32::from_le_bytes([b[0], b[1], b[2], b[3]]) }) };
        let value = val(i)?; i += sz; let mut default = None;
        if flags & 1 != 0 { default = val(i); default?; i += sz; } else if magic == 0x671c { default = Some(value); }
        out.insert(String::from_utf8_lossy(&name).into_owned(), Param { value, default, ty, index: None }); last = name;
    }
    if out.len() == n as usize { Some(out) } else { None }
}

impl Vehicle {
    /// Parameters known so far, without asking the vehicle.
    pub fn params(&self) -> BTreeMap<String, Param> { self.with_entry(|e| e.params.clone()).unwrap_or_default() }
    pub fn param(&self, name: &str) -> Option<Param> { self.with_entry(|e| e.params.get(name).cloned()).flatten() }

    pub fn fetch_params(&self, progress: Progress) -> Result<BTreeMap<String, Param>> {
        let mut cancelled = false;
        let r = Ftp::new(self).read("@PARAM/param.pck?withdefaults=1", &mut |a, b| { let go = progress(a, b); cancelled |= !go; go });
        if cancelled { return Err(Error::Cancelled); }
        if let Some(p) = r.ok().and_then(|d| parse_pck(&d)) {
            self.with_entry_mut(|e| { e.param_count = p.len() as u16; e.params = p.clone(); });
            self.hub.inner.emit(Event::ParamsChanged(self.id));
            return Ok(p);
        }
        self.fetch_params_classic(progress)
    }
    pub fn fetch_params_classic(&self, progress: Progress) -> Result<BTreeMap<String, Param>> {
        let rx = self.hub.tap(Some(self.id.sys), &[22]); let mut seen = std::collections::BTreeSet::new(); let mut total = 0u16;
        self.hub.send_raw(self.id.sys, 21, &[self.id.sys, self.id.comp]); let mut stalls = 0;
        loop {
            match rx.recv_timeout(Duration::from_millis(1000)) {
                Ok(f) => { if f.u16(4) > 0 { total = f.u16(4); } if f.u16(6) != u16::MAX { seen.insert(f.u16(6)); } stalls = 0; if !progress(seen.len() as u64, total as u64) { return Err(Error::Cancelled); } }
                Err(_) => {
                    stalls += 1; if stalls > 8 { return Err(Error::Timeout("parameters".into())); }
                    if total == 0 { self.hub.send_raw(self.id.sys, 21, &[self.id.sys, self.id.comp]); }
                    for i in (0..total).filter(|i| !seen.contains(i)).take(30) { let mut p = [0u8; 20]; p[..2].copy_from_slice(&(i as i16).to_le_bytes()); p[2] = self.id.sys; p[3] = self.id.comp; self.hub.send_raw(self.id.sys, 20, &p); }
                }
            }
            if total > 0 && seen.len() >= total as usize { break; }
        }
        std::thread::sleep(Duration::from_millis(20));
        Ok(self.params())
    }
    pub fn read_param(&self, name: &str) -> Result<Param> {
        let rx = self.hub.tap(Some(self.id.sys), &[22]);
        for _ in 0..4 {
            let mut p = [0u8; 20]; p[..2].copy_from_slice(&(-1i16).to_le_bytes()); p[2] = self.id.sys; p[3] = self.id.comp; put_name(&mut p[4..20], name)?;
            self.hub.send_raw(self.id.sys, 20, &p); let end = Instant::now() + Duration::from_millis(700);
            while let Ok(f) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) { if f.str(8, 16) == name { return Ok(Param { value: f.f32(0), default: self.param(name).and_then(|p| p.default), ty: f.u8(24), index: None }); } }
        }
        Err(Error::Timeout(format!("parameter {name} (does it exist?)")))
    }
    /// Write and check the value the vehicle reports back.
    pub fn set_param(&self, name: &str, value: f32) -> Result<f32> {
        if !value.is_finite() { return Err(Error::Invalid(format!("{name}: not a number"))); }
        let ty = match self.param(name) { Some(p) => p.ty, None => self.read_param(name)?.ty };
        let rx = self.hub.tap(Some(self.id.sys), &[22]); let mut last = None;
        for _ in 0..4 {
            let mut p = [0u8; 23]; p[..4].copy_from_slice(&value.to_le_bytes()); p[4] = self.id.sys; p[5] = self.id.comp; put_name(&mut p[6..22], name)?; p[22] = ty;
            self.hub.send_raw(self.id.sys, 23, &p); let end = Instant::now() + Duration::from_millis(700);
            while let Ok(f) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                if f.str(8, 16) != name { continue; }
                let v = f.f32(0); if (v - value).abs() <= value.abs() * 1e-6 { return Ok(v); } last = Some(v); break;
            }
        }
        match last { Some(v) => Err(Error::Rejected { what: name.into(), result: "not accepted", reason: format!("vehicle kept {}", format_value(v)) }), None => Err(Error::Timeout(format!("writing {name}"))) }
    }
}
fn put_name(b: &mut [u8], n: &str) -> Result<()> { if n.is_empty() || n.len() > 16 || !n.is_ascii() { return Err(Error::Invalid(format!("'{n}' is not a parameter name"))); } b[..n.len()].copy_from_slice(n.as_bytes()); Ok(()) }

#[cfg(test)]
mod tests {
    #[test]
    fn pck() {
        let d = [0x1c, 0x67, 2, 0, 2, 0, 0x01, 0x20, b'A', b'B', b'C', 5, 0, 0, 0x14, 0x02, b'X', 0, 0, 128, 63, 0, 0, 0, 64];
        let p = super::parse_pck(&d).unwrap(); assert_eq!(p["ABC"].value, 5.0); assert_eq!(p["ABC"].default, Some(5.0)); assert_eq!((p["ABX"].value, p["ABX"].default), (1.0, Some(2.0)));
        for i in 0..d.len() { let _ = super::parse_pck(&d[..i]); }
    }
}
