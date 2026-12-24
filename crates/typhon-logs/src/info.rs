//! Parameters, modes, events, messages, GPS track, versions.

use std::collections::{BTreeMap, HashMap};

use crate::dataflash::{DataflashLog, Row};
use crate::format::Value;
use crate::names::*;
use crate::series::Sample;

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Param {
    pub name: String,
    /// Last value logged.
    pub value: f64,
    /// Firmware default, logged since ArduPilot 4.3.
    pub default: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ParamChange {
    pub time: Option<f64>,
    pub name: String,
    pub old: f64,
    pub new: f64,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ModeChange {
    pub time: Option<f64>,
    pub number: Option<i64>,
    /// ArduPilot name such as `ALT_HOLD`, or `Mode 42` if unknown.
    pub name: String,
    pub reason_code: Option<i64>,
    pub reason: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Event {
    pub time: Option<f64>,
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct LogError {
    pub time: Option<f64>,
    pub subsystem: i64,
    pub code: i64,
    pub subsystem_name: String,
    pub description: String,
    /// The entry reports the end of a problem, not a new one.
    pub resolved: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct TextMessage {
    pub time: Option<f64>,
    pub text: String,
}

/// Degrees, metres above mean sea level.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct TrackPoint {
    pub time: f64,
    pub lat: f64,
    pub lon: f64,
    pub alt: Option<f64>,
}

impl Row<'_> {
    /// Scaled, finite number by field name.
    pub(crate) fn num(&self, field: &str) -> Option<f64> {
        self.get(field)?.as_f64().filter(|v| v.is_finite())
    }
    pub(crate) fn int(&self, field: &str) -> Option<i64> {
        self.raw(field).map(|v| v as i64)
    }
}

/// GPS minus UTC in whole seconds. No leap second has been added since 2017.
fn leap_seconds(gps_seconds: f64) -> f64 {
    match gps_seconds {
        s if s >= 1_167_264_018.0 => 18.0, // 2017-01-01
        s if s >= 1_119_744_017.0 => 17.0, // 2015-07-01
        s if s >= 1_025_136_016.0 => 16.0, // 2012-07-01
        _ => 15.0,
    }
}

impl DataflashLog {
    /// Final value of every parameter, by name.
    pub fn params(&self) -> Vec<Param> {
        let mut all: BTreeMap<String, Param> = BTreeMap::new();
        for (row, name, value) in self.param_rows() {
            let default = row.num("Default");
            all.insert(
                name.clone(),
                Param {
                    name,
                    value,
                    default,
                },
            );
        }
        all.into_values().collect()
    }

    pub fn param(&self, name: &str) -> Option<f64> {
        self.param_rows()
            .filter(|p| p.1 == name)
            .last()
            .map(|p| p.2)
    }

    /// Changes during the log. The dump at the start, and later dumps of equal values, are not changes.
    pub fn param_changes(&self) -> Vec<ParamChange> {
        let mut current: HashMap<String, f64> = HashMap::new();
        let mut out = Vec::new();
        for (row, name, new) in self.param_rows() {
            if let Some(old) = current.insert(name.clone(), new) {
                if old != new {
                    out.push(ParamChange {
                        time: row.time(),
                        name,
                        old,
                        new,
                    });
                }
            }
        }
        out
    }

    fn param_rows(&self) -> impl Iterator<Item = (Row<'_>, String, f64)> {
        self.rows("PARM", None).filter_map(|r| {
            Some((
                r,
                r.text("Name").filter(|n| !n.is_empty())?,
                r.num("Value")?,
            ))
        })
    }

    /// Vehicle type from the VER message or the firmware banner.
    pub fn vehicle(&self) -> Option<Vehicle> {
        self.rows("VER", None)
            .find_map(|r| Vehicle::from_build_type(r.int("BU")?))
            .or_else(|| {
                self.rows("VER", None)
                    .find_map(|r| Vehicle::from_banner(&r.text("FWS")?))
            })
            .or_else(|| {
                self.messages()
                    .iter()
                    .find_map(|m| Vehicle::from_banner(&m.text))
            })
    }

    /// Firmware banner, e.g. `ArduCopter V4.6.2 (1a2b3c4d)`.
    pub fn firmware(&self) -> Option<String> {
        self.rows("VER", None)
            .find_map(|r| r.text("FWS").filter(|s| !s.is_empty()))
            .or_else(|| {
                self.messages()
                    .into_iter()
                    .map(|m| m.text)
                    .find(|t| Vehicle::from_banner(t).is_some())
            })
    }

    /// Mode changes, starting with the first mode logged.
    pub fn modes(&self) -> Vec<ModeChange> {
        let vehicle = self.vehicle();
        let mut out: Vec<ModeChange> = Vec::new();
        for r in self.rows("MODE", None) {
            let logged_name = r.text("Mode");
            let number = r.int("ModeNum").or_else(|| r.int("Mode"));
            if number.is_none() && logged_name.is_none() {
                continue;
            }
            let name = number
                .and_then(|n| mode_name(vehicle?, n).map(str::to_string))
                .or(logged_name)
                .unwrap_or_else(|| format!("Mode {}", number.unwrap_or_default()));
            // The mode is logged again whenever a log is (re)started.
            if out
                .last()
                .is_some_and(|m| m.number == number && m.name == name)
            {
                continue;
            }
            let reason_code = r.int("Rsn");
            out.push(ModeChange {
                time: r.time(),
                number,
                name,
                reason_code,
                reason: reason_code.and_then(mode_reason_name),
            });
        }
        out
    }

    /// `EV` messages.
    pub fn events(&self) -> Vec<Event> {
        self.rows("EV", None)
            .filter_map(|r| {
                let id = r.int("Id")?;
                let name = event_name(id).map_or_else(|| format!("Event {id}"), str::to_string);
                Some(Event {
                    time: r.time(),
                    id,
                    name,
                })
            })
            .collect()
    }

    /// `ERR` messages.
    pub fn errors(&self) -> Vec<LogError> {
        let vehicle = self.vehicle();
        self.rows("ERR", None)
            .filter_map(|r| {
                let (subsystem, code) = (r.int("Subsys")?, r.int("ECode")?);
                let mut description = error_code_name(subsystem, code)
                    .map_or_else(|| format!("Code {code}"), str::to_string);
                if subsystem == 10 {
                    if let Some(mode) = vehicle.and_then(|v| mode_name(v, code)) {
                        description = format!("Could not enter mode {mode}");
                    }
                } else if subsystem == 24 {
                    description = format!("Lane {code} became primary");
                }
                Some(LogError {
                    time: r.time(),
                    subsystem,
                    code,
                    subsystem_name: error_subsystem_name(subsystem)
                        .map_or_else(|| format!("Subsystem {subsystem}"), str::to_string),
                    description,
                    resolved: code == 0 && !matches!(subsystem, 10 | 24),
                })
            })
            .collect()
    }

    /// `MSG` texts. Texts over 64 characters, which ArduPilot 4.7 and later split up, are joined again.
    pub fn messages(&self) -> Vec<TextMessage> {
        let mut out: Vec<TextMessage> = Vec::new();
        let mut last = None;
        for r in self.rows("MSG", None) {
            let Some(text) = r.text("Message") else {
                continue;
            };
            let part = r.int("ID").zip(r.int("Seq"));
            if let (Some((id, seq)), Some((last_id, last_seq)), Some(m)) =
                (part, last, out.last_mut())
            {
                if id == last_id && seq == last_seq + 1 {
                    m.text.push_str(&text);
                    last = part;
                    continue;
                }
            }
            last = part;
            out.push(TextMessage {
                time: r.time(),
                text,
            });
        }
        out
    }

    /// Positions with a 3D fix. `instance` `None` selects the first receiver that ever had one.
    pub fn gps_track(&self, instance: Option<i64>) -> Vec<TrackPoint> {
        let mut chosen = instance;
        let mut out = Vec::new();
        for r in self.rows("GPS", instance) {
            let this = r
                .fmt
                .instance_field
                .and_then(|i| r.number(i))
                .map(|n| n as i64);
            if chosen.is_some() && this != chosen {
                continue;
            }
            if r.raw("Status").is_some_and(|s| s < 3.0) {
                continue;
            }
            let (Some(time), Some(lat), Some(lon)) = (r.time(), r.num("Lat"), r.num("Lng")) else {
                continue;
            };
            if (lat == 0.0 && lon == 0.0) || lat.abs() > 90.0 || lon.abs() > 180.0 {
                continue;
            }
            chosen = this;
            out.push(TrackPoint {
                time,
                lat,
                lon,
                alt: r.num("Alt"),
            });
        }
        out
    }

    /// UTC of autopilot boot as seconds since 1970, from the first GPS time with a 3D fix. Add a log time to get the
    /// UTC of that moment.
    pub fn boot_utc(&self) -> Option<f64> {
        self.rows("GPS", None)
            .filter(|r| r.raw("Status").is_none_or(|s| s >= 3.0))
            .find_map(|r| {
                let week = r
                    .raw("GWk")
                    .or_else(|| r.raw("Week"))
                    .filter(|w| *w > 0.0)?;
                let ms = r.raw("GMS").or_else(|| r.raw("TimeMS"))?;
                let gps = week * 604_800.0 + ms / 1000.0;
                Some(315_964_800.0 + gps - leap_seconds(gps) - r.time()?)
            })
    }

    /// UTC of the first message, seconds since 1970.
    pub fn start_utc(&self) -> Option<f64> {
        Some(self.boot_utc()? + self.time_range()?.0)
    }

    /// When the vehicle was armed, from `ARM` messages and arming events. `None` if the log says nothing about it. A
    /// period that is still open at the end of the log ends with it.
    pub fn armed_periods(&self) -> Option<Vec<(f64, f64)>> {
        let mut changes: Vec<(f64, bool)> = Vec::new();
        for r in self.rows("ARM", None) {
            changes.extend(r.time().zip(r.raw("ArmState").map(|s| s != 0.0)));
        }
        for r in self.rows("EV", None) {
            changes.extend(r.time().zip(match r.int("Id") {
                Some(10) => Some(true),
                Some(11) => Some(false),
                _ => None,
            }));
        }
        // Without LOG_DISARMED logging starts on arming, often too late for the arming event itself. A take-off (28)
        // without any arming event shows that this happened.
        if changes.is_empty() && self.rows("EV", None).any(|r| r.int("Id") == Some(28)) {
            return self.time_range().map(|r| vec![r]);
        }
        // For the same reason a log that opens with "disarmed" began while armed.
        self.periods(changes, true)
    }

    /// When the vehicle was flying: land detector events on copters, `STAT.isFlying` on planes, otherwise armed and
    /// more than 3 m above home. `None` if that cannot be told.
    pub fn flight_periods(&self) -> Option<Vec<(f64, f64)>> {
        let events = self.rows("EV", None).filter_map(|r| {
            // Disarming ends a flight as well: the landed event may come after it, or never.
            let flying = match r.int("Id")? {
                28 => true,
                18 | 11 => false,
                _ => return None,
            };
            Some((r.time()?, flying))
        });
        let mut changes: Vec<(f64, bool)> = events.collect();
        if !changes.iter().any(|c| c.1) {
            changes = self
                .rows("STAT", None)
                .filter_map(|r| Some((r.time()?, r.raw("isFlying")? != 0.0)))
                .collect();
        }
        if !changes.is_empty() {
            return self.periods(changes, false);
        }
        if self
            .vehicle()
            .is_some_and(|v| matches!(v, Vehicle::Rover | Vehicle::Sub | Vehicle::Tracker))
        {
            return None;
        }
        let armed = self.armed_periods()?;
        let altitude = self.altitude()?;
        let changes = altitude
            .iter()
            .map(|&(t, alt)| (t, alt > 3.0 && within(&armed, t)))
            .collect();
        self.periods(changes, false)
    }

    /// Height above home (or above the boot position).
    pub(crate) fn altitude(&self) -> Option<Vec<Sample>> {
        [
            ("POS", "RelHomeAlt"),
            ("CTUN", "Alt"),
            ("CTUN", "BAlt"),
            ("CTUN", "BarAlt"),
            ("BARO", "Alt"),
        ]
        .iter()
        .find_map(|(m, f)| self.series(m, None, f).ok().filter(|s| !s.is_empty()))
    }

    fn periods(&self, mut changes: Vec<(f64, bool)>, on_at_start: bool) -> Option<Vec<(f64, f64)>> {
        let (start, end) = self.time_range()?;
        changes.sort_by(|a, b| a.0.total_cmp(&b.0));
        let first = changes.first()?;
        let mut since = (on_at_start && !first.1).then_some(start);
        let mut out = Vec::new();
        for (t, on) in changes {
            match (on, since) {
                (true, None) => since = Some(t),
                (false, Some(s)) => {
                    out.push((s, t));
                    since = None;
                }
                _ => {}
            }
        }
        out.extend(since.map(|s| (s, end)));
        Some(out)
    }
}

pub(crate) fn within(periods: &[(f64, f64)], t: f64) -> bool {
    periods.iter().any(|p| (p.0..=p.1).contains(&t))
}

impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Value::Int(v) => v.fmt(f),
            Value::UInt(v) => v.fmt(f),
            Value::Float(v) => v.fmt(f),
            Value::Text(s) => s.fmt(f),
            Value::Array(a) => write!(f, "{a:?}"),
        }
    }
}
