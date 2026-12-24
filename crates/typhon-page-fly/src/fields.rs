//! Values the user can put in the grid.
use typhon_core::VehicleState;
use typhon_ui::ui::num;

pub struct Field { pub id: &'static str, pub label: &'static str, pub unit: &'static str, pub get: fn(&VehicleState) -> String }
macro_rules! fields { ($($id:literal $label:literal $unit:literal $f:expr;)*) => { pub const FIELDS: &[Field] = &[$(Field { id: $id, label: $label, unit: $unit, get: $f }),*]; } }

const DASH: &str = "–";
fn int<T: std::fmt::Display>(v: Option<T>) -> String { v.map(|v| v.to_string()).unwrap_or_else(|| DASH.into()) }
pub fn clock(s: f64) -> String { let s = s.max(0.0) as u64; if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{:02}:{:02}", s / 60, s % 60) } }
fn dist(v: Option<f64>) -> String { v.map(|d| if d < 10_000.0 { format!("{d:.0}") } else { format!("{:.1}k", d / 1000.0) }).unwrap_or_else(|| DASH.into()) }
fn bearing_home(s: &VehicleState) -> Option<f32> {
    let (h, la, lo) = (s.home?, s.lat?, s.lon?);
    Some(typhon_map::LatLon::new(la, lo).bearing_deg(typhon_map::LatLon::new(h.0, h.1)) as f32)
}
fn per_km(s: &VehicleState) -> Option<f32> { let v = s.groundspeed.filter(|v| *v > 1.0)?; Some(s.battery()?.current? * 1000.0 / 3.6 / v) }

fields! {
    "alt_rel" "Altitude" "m" |s| num(s.alt_rel, 1);
    "gs" "Ground speed" "m/s" |s| num(s.groundspeed, 1);
    "home_dist" "To home" "m" |s| dist(s.distance_home());
    "climb" "Climb" "m/s" |s| num(s.climb, 1);
    "wp_dist" "To waypoint" "m" |s| dist(s.wp_dist.map(f64::from));
    "time" "Armed time" "" |s| clock(s.armed_seconds);
    "airspeed" "Air speed" "m/s" |s| num(s.airspeed, 1);
    "alt_msl" "Above sea" "m" |s| num(s.alt_msl, 1);
    "heading" "Heading" "°" |s| num(s.heading.or(s.yaw), 0);
    "throttle" "Throttle" "%" |s| int(s.throttle);
    "wp" "Waypoint" "" |s| match (s.wp_current, s.wp_total) { (Some(c), Some(t)) => format!("{c}/{t}"), (c, _) => int(c) };
    "home_dir" "Home bearing" "°" |s| num(bearing_home(s), 0);
    "volt" "Battery" "V" |s| num(s.battery().and_then(|b| b.voltage), 2);
    "amp" "Current" "A" |s| num(s.battery().and_then(|b| b.current), 1);
    "batt" "Battery left" "%" |s| int(s.battery().and_then(|b| b.remaining_pct));
    "mah" "Used" "mAh" |s| int(s.battery().and_then(|b| b.consumed_mah));
    "watt" "Power" "W" |s| num(s.battery().and_then(|b| Some(b.voltage? * b.current?)), 0);
    "mah_km" "Per kilometre" "mAh" |s| num(per_km(s), 0);
    "cell" "Lowest cell" "V" |s| num(s.battery().and_then(|b| b.cells.iter().copied().reduce(f32::min)), 2);
    "volt2" "Battery 2" "V" |s| num(s.batteries.get(1).and_then(|b| b.voltage), 2);
    "roll" "Roll" "°" |s| num(s.roll, 1);
    "pitch" "Pitch" "°" |s| num(s.pitch, 1);
    "sats" "Satellites" "" |s| int(s.gps.as_ref().and_then(|g| g.sats));
    "hdop" "HDOP" "" |s| num(s.gps.as_ref().and_then(|g| g.hdop), 2);
    "acc" "GPS accuracy" "m" |s| num(s.gps.as_ref().and_then(|g| g.h_acc_m), 2);
    "sats2" "Satellites 2" "" |s| int(s.gps2.as_ref().and_then(|g| g.sats));
    "wind" "Wind" "m/s" |s| num(s.wind.map(|w| w.1), 1);
    "wind_dir" "Wind from" "°" |s| num(s.wind.map(|w| w.0.rem_euclid(360.0)), 0);
    "range" "Rangefinder" "m" |s| num(s.rangefinder, 2);
    "terrain" "Above ground" "m" |s| num(s.terrain_alt, 1);
    "xtrack" "Off track" "m" |s| num(s.xtrack, 1);
    "alt_err" "Height error" "m" |s| num(s.alt_error, 1);
    "tgt_dir" "Target bearing" "°" |s| num(s.target_bearing, 0);
    "ekf" "EKF variance" "" |s| num(s.ekf.as_ref().map(|e| e.worst()), 2);
    "vibe" "Vibration" "m/s²" |s| num(s.vibration.as_ref().map(|v| v.x.max(v.y).max(v.z)), 0);
    "clips" "Clips" "" |s| int(s.vibration.as_ref().map(|v| v.clips.iter().map(|c| *c as u64).sum::<u64>()));
    "load" "CPU load" "%" |s| num(s.load_pct, 0);
    "link" "Link" "%" |s| num(s.link_quality, 0);
    "rssi" "RC signal" "%" |s| int(s.rc_rssi);
    "radio" "Radio RSSI" "" |s| int(s.radio.as_ref().map(|r| r.rssi));
    "lat" "Latitude" "°" |s| s.lat.map(|v| format!("{v:.6}")).unwrap_or_else(|| DASH.into());
    "lon" "Longitude" "°" |s| s.lon.map(|v| format!("{v:.6}")).unwrap_or_else(|| DASH.into());
}
pub const DEFAULT: &str = "alt_rel,gs,home_dist,climb,wp_dist,time";
pub const MAX: usize = 18;

pub fn find(id: &str) -> Option<&'static Field> { FIELDS.iter().find(|f| f.id == id) }
/// Unknown names, for example from a newer version, are skipped. Never empty.
pub fn parse(s: &str) -> Vec<&'static Field> {
    let v: Vec<_> = s.split(',').filter_map(|x| find(x.trim())).take(MAX).collect();
    if v.is_empty() { DEFAULT.split(',').filter_map(find).collect() } else { v }
}
pub fn join(v: &[&'static Field]) -> String { v.iter().map(|f| f.id).collect::<Vec<_>>().join(",") }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_are_unique_and_unknown_values_are_dashes() {
        let s = VehicleState::new(typhon_core::VehicleId { sys: 1, comp: 1 });
        for (i, f) in FIELDS.iter().enumerate() {
            assert!(!FIELDS[..i].iter().any(|g| g.id == f.id || g.label == f.label), "{}", f.id);
            assert!((f.get)(&s) == DASH || f.id == "time", "{}", f.id);
        }
    }
    #[test]
    fn choice_survives_saving() {
        let v = parse("gs, nonsense,volt");
        assert_eq!(join(&v), "gs,volt");
        assert_eq!(parse("").len(), 6);
        assert_eq!(parse(&"gs,".repeat(100)).len(), MAX);
    }
    #[test]
    fn times() { assert_eq!((clock(65.9), clock(3661.0), clock(-1.0)), ("01:05".into(), "1:01:01".into(), "00:00".into())); }
}
