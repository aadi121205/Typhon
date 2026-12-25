//! Decides what deserves the pilot's attention. Plain logic; `messages.rs` shows it and `speech.rs` says it.
use crate::rules::{Condition, Rule};
use std::collections::HashMap;
use typhon_core::{VehicleId, VehicleState};
use typhon_widgets::Level;

#[derive(Debug, Clone, PartialEq)]
pub struct Alert {
    /// A new alert with the same key replaces the old one.
    pub key: String,
    pub level: Level,
    pub text: String,
    pub speak: String,
    /// Stays until the user has seen it. Others go by themselves.
    pub sticky: bool,
}
#[derive(Debug, Clone, PartialEq)]
pub enum Change { Raise(Alert), /// The condition has ended.
    Over(String) }

const BATTERY_LOW: u8 = 25;
const BATTERY_CRITICAL: u8 = 15;
/// EKF trouble must last this long; single bad samples happen in turns.
const EKF_SECONDS: f64 = 1.5;

struct Seen { mode: String, armed: bool, lost: bool, battery: u8, ekf_since: Option<f64>, ekf: bool, failsafe: bool, fence: bool }
#[derive(Default)]
struct Watched { since: Option<f64>, raised: Option<f64> }
#[derive(Default)]
pub struct Monitor { seen: HashMap<VehicleId, Seen>, rules: Vec<(Rule, Condition)>, watched: HashMap<(VehicleId, usize), Watched> }

fn rule_key(id: VehicleId, i: usize) -> String { format!("{}/{}/rule{i}", id.sys, id.comp) }
fn spoken(mode: &str) -> String { match mode { "RTL" => "return to launch".into(), "SMART_RTL" => "smart return to launch".into(), "FBWA" => "fly by wire A".into(), "FBWB" => "fly by wire B".into(), m => m.replace('_', " ").to_lowercase() } }

/// Pre-arm complaints repeat every 30 s on the ground. They belong in the list and the top bar, not in the pilot's face.
pub fn is_prearm(text: &str) -> bool { text.starts_with("PreArm:") || text.starts_with("Arm:") }
/// MAVLink severity 0 (emergency) to 3 (error).
pub fn is_critical(severity: u8, text: &str) -> bool { !is_prearm(text) && (severity <= 3 || text.to_lowercase().contains("failsafe")) }

impl Monitor {
    /// Takes the user's warnings, leaving out any that cannot be read. Returns the alerts of the old ones to clear.
    pub fn set_rules(&mut self, rules: Vec<Rule>) -> Vec<Change> {
        let over = self.watched.iter().filter(|(_, w)| w.raised.is_some()).map(|((id, i), _)| Change::Over(rule_key(*id, *i))).collect();
        self.watched.clear();
        self.rules = rules.into_iter().filter_map(|r| crate::rules::parse(&r.when).ok().map(|c| (r, c))).collect();
        over
    }
    fn judge(&mut self, s: &VehicleState, name: &str, now: f64, out: &mut Vec<Change>) {
        for (i, (r, c)) in self.rules.iter().enumerate() {
            let w = self.watched.entry((s.id, i)).or_default();
            if !c.holds(s) {
                w.since = None;
                if w.raised.take().is_some() { out.push(Change::Over(rule_key(s.id, i))); }
                continue;
            }
            let since = *w.since.get_or_insert(now);
            if now - since < r.hold_s || w.raised.is_some_and(|t| r.repeat_s <= 0.0 || now - t < r.repeat_s) { continue; }
            w.raised = Some(now);
            let text = if r.text.is_empty() { r.when.clone() } else { r.text.clone() };
            let speak = if r.speak { format!("{name}{text}") } else { String::new() };
            out.push(Change::Raise(Alert { key: rule_key(s.id, i), level: r.severity(), text: format!("{name}{text}"), speak, sticky: r.severity() >= Level::Warn }));
        }
    }
    /// `now` in seconds from any origin. `name` is empty with one vehicle, otherwise like "Vehicle 2: ".
    pub fn update(&mut self, s: &VehicleState, name: &str, now: f64) -> Vec<Change> {
        let id = s.id; let mut out = vec![];
        let key = |k: &str| format!("{}/{}/{k}", id.sys, id.comp);
        let mut raise = |k: &str, level, text: String, speak: String, sticky| out.push(Change::Raise(Alert { key: key(k), level, text: format!("{name}{text}"), speak: format!("{name}{speak}"), sticky }));
        let mut over = vec![];
        let Some(p) = self.seen.get_mut(&id) else {
            // The first look is the starting point, not news. Bad conditions are reported from the next one on.
            self.seen.insert(id, Seen { mode: s.mode.clone(), armed: s.armed, lost: false, battery: 0, ekf_since: None, ekf: false, failsafe: false, fence: false });
            return out;
        };
        let lost = s.link_lost();
        if lost != p.lost {
            p.lost = lost;
            if lost { raise("link", Level::Danger, "Link lost".into(), "link lost".into(), true); } else { over.push("link"); raise("linkback", Level::Ok, "Link is back".into(), "link recovered".into(), false); }
        }
        // Values are old now; judging them would only repeat old news.
        if !lost {
            if s.armed != p.armed { p.armed = s.armed; if s.armed { raise("arm", Level::Warn, "Armed".into(), "armed".into(), false); } else { raise("arm", Level::Ok, "Disarmed".into(), "disarmed".into(), false); } }
            if s.mode != p.mode { p.mode = s.mode.clone(); raise("mode", Level::Ok, format!("Mode {}", s.mode), format!("mode {}", spoken(&s.mode)), false); }
            // MAV_STATE 5 is critical, 6 emergency: ArduPilot reports a failsafe this way.
            let fs = matches!(s.system_status, 5 | 6);
            if fs != p.failsafe { p.failsafe = fs; if fs { raise("failsafe", Level::Danger, format!("Failsafe, mode {}", s.mode), "failsafe".into(), true); } else { over.push("failsafe"); } }
            let fence = s.fence_breached == Some(true);
            if fence != p.fence { p.fence = fence; if fence { raise("fence", Level::Danger, "Fence breached".into(), "fence breached".into(), true); } else { over.push("fence"); } }
            if let Some(b) = s.battery().and_then(|b| b.remaining_pct) {
                let stage = if b <= BATTERY_CRITICAL { 2 } else if b <= BATTERY_LOW { 1 } else { 0 };
                if stage > p.battery {
                    p.battery = stage; let v = s.battery().and_then(|b| b.voltage).map(|v| format!(", {v:.1} V")).unwrap_or_default();
                    if stage == 2 { raise("battery", Level::Danger, format!("Battery critical: {b}%{v}"), format!("battery critical, {b} percent"), true); } else { raise("battery", Level::Warn, format!("Battery low: {b}%{v}"), format!("battery low, {b} percent"), true); }
                } else if p.battery > 0 && b > BATTERY_LOW + 10 { p.battery = 0; over.push("battery"); }
            }
            let bad = s.armed && s.ekf.as_ref().is_some_and(|e| e.worst() >= 0.8 || (e.flags != 0 && !e.has_position()));
            if !bad { p.ekf_since = None; if std::mem::take(&mut p.ekf) { over.push("ekf"); } }
            else if now - *p.ekf_since.get_or_insert(now) >= EKF_SECONDS && !p.ekf { p.ekf = true; raise("ekf", Level::Danger, "EKF trouble: the position estimate is unreliable".into(), "E K F trouble".into(), true); }
        }
        out.extend(over.into_iter().map(|k| Change::Over(key(k))));
        if !lost { self.judge(s, name, now, &mut out); }
        out
    }
    /// Forgets vehicles that are gone and returns the keys their alerts may have.
    pub fn keep(&mut self, ids: &[VehicleId]) -> Vec<Change> {
        let gone: Vec<_> = self.seen.keys().filter(|k| !ids.contains(k)).copied().collect();
        let mut out: Vec<Change> = gone.iter().flat_map(|id| { self.seen.remove(id); ["link", "failsafe", "fence", "battery", "ekf"].map(|k| Change::Over(format!("{}/{}/{k}", id.sys, id.comp))) }).collect();
        self.watched.retain(|(id, i), w| { let go = gone.contains(id); if go && w.raised.is_some() { out.push(Change::Over(rule_key(*id, *i))); } !go });
        out
    }
}
pub fn waypoint(id: VehicleId, name: &str, seq: u16) -> Alert { Alert { key: format!("{}/{}/wp", id.sys, id.comp), level: Level::Ok, text: format!("{name}Waypoint {seq} reached"), speak: format!("{name}waypoint {seq}"), sticky: false } }
pub fn text(id: VehicleId, name: &str, text: &str) -> Alert { Alert { key: format!("{}/{}/text/{text}", id.sys, id.comp), level: Level::Danger, text: format!("{name}{text}"), speak: format!("{name}{text}"), sticky: true } }

#[cfg(test)]
mod tests {
    use super::*;
    use typhon_core::state::{Battery, Ekf};
    fn st() -> VehicleState { let mut s = VehicleState::new(VehicleId { sys: 1, comp: 1 }); s.mode = "LOITER".into(); s }
    fn texts(c: &[Change]) -> Vec<String> { c.iter().map(|c| match c { Change::Raise(a) => a.text.clone(), Change::Over(k) => format!("over {k}") }).collect() }
    #[test]
    fn mode_and_arming_are_news_only_when_they_change() {
        let mut m = Monitor::default(); let mut s = st();
        assert!(m.update(&s, "", 0.0).is_empty());
        assert!(m.update(&s, "", 1.0).is_empty());
        s.mode = "RTL".into(); s.armed = true;
        assert_eq!(texts(&m.update(&s, "Vehicle 1: ", 2.0)), ["Vehicle 1: Armed", "Vehicle 1: Mode RTL"]);
        assert!(m.update(&s, "", 3.0).is_empty());
    }
    #[test]
    fn battery_warns_once_per_stage_and_recovers_after_a_swap() {
        let mut m = Monitor::default(); let mut s = st(); m.update(&s, "", 0.0);
        let mut at = |p: u8| { s.batteries = vec![Battery { remaining_pct: Some(p), voltage: Some(22.2), ..Default::default() }]; texts(&m.update(&s, "", 1.0)) };
        assert!(at(26).is_empty());
        assert_eq!(at(25), ["Battery low: 25%, 22.2 V"]);
        assert!(at(26).is_empty()); assert!(at(24).is_empty());
        assert_eq!(at(15), ["Battery critical: 15%, 22.2 V"]);
        assert!(at(16).is_empty()); assert!(at(3).is_empty());
        assert_eq!(at(98), ["over 1/1/battery"]);
        assert_eq!(at(10).len(), 1);
    }
    #[test]
    fn link_loss_silences_stale_values() {
        let mut m = Monitor::default(); let mut s = st(); m.update(&s, "", 0.0);
        s.heartbeat_age = 4.0; s.mode = "RTL".into();
        assert_eq!(texts(&m.update(&s, "", 1.0)), ["Link lost"]);
        assert!(m.update(&s, "", 2.0).is_empty());
        s.heartbeat_age = 0.1;
        assert_eq!(texts(&m.update(&s, "", 3.0)), ["Link is back", "Mode RTL", "over 1/1/link"]);
    }
    #[test]
    fn ekf_trouble_must_last_and_counts_only_when_armed() {
        let mut m = Monitor::default(); let mut s = st(); m.update(&s, "", 0.0);
        s.ekf = Some(Ekf { velocity: 1.2, ..Default::default() });
        for t in 1..5 { assert!(m.update(&s, "", t as f64).is_empty()); }
        s.armed = true; m.update(&s, "", 5.0);
        assert!(m.update(&s, "", 6.0).is_empty());
        assert_eq!(m.update(&s, "", 7.0).len(), 1);
        assert!(m.update(&s, "", 8.0).is_empty());
        s.ekf = Some(Ekf { flags: 0x33f, ..Default::default() });
        assert_eq!(texts(&m.update(&s, "", 9.0)), ["over 1/1/ekf"]);
    }
    #[test]
    fn failsafe_state() {
        let mut m = Monitor::default(); let mut s = st(); s.system_status = 4; m.update(&s, "", 0.0);
        s.system_status = 5;
        assert_eq!(texts(&m.update(&s, "", 1.0)), ["Failsafe, mode LOITER"]);
        assert_eq!(m.keep(&[]).len(), 5);
    }
    #[test]
    fn own_rules_wait_repeat_and_end() {
        let mut m = Monitor::default(); let mut s = st(); s.alt_rel = Some(10.0);
        m.set_rules(vec![Rule { when: "alt_rel > 120".into(), text: "Too high".into(), hold_s: 2.0, repeat_s: 10.0, ..Default::default() }, Rule { when: "nonsense".into(), ..Default::default() }, Rule { when: "alt_rel > 120".into(), speak: false, hold_s: 0.0, repeat_s: 0.0, level: "info".into(), ..Default::default() }]);
        m.update(&s, "", 0.0);
        s.alt_rel = Some(130.0);
        assert_eq!(texts(&m.update(&s, "", 1.0)), ["alt_rel > 120"]);
        assert!(m.update(&s, "", 2.5).is_empty());
        let c = m.update(&s, "", 3.0);
        assert!(matches!(&c[..], [Change::Raise(a)] if a.text == "Too high" && a.speak == "Too high" && a.level == Level::Warn && a.sticky));
        assert!(m.update(&s, "", 12.0).is_empty());
        assert_eq!(texts(&m.update(&s, "", 13.0)), ["Too high"]);
        s.alt_rel = Some(100.0);
        assert_eq!(texts(&m.update(&s, "", 14.0)), ["over 1/1/rule0", "over 1/1/rule1"]);
        s.alt_rel = Some(130.0); m.update(&s, "", 15.0);
        assert_eq!(m.keep(&[]).len(), 5 + 1);
    }
    #[test]
    fn prearm_is_not_critical() {
        assert!(!is_critical(2, "PreArm: GPS 1: Bad fix"));
        assert!(is_critical(2, "EKF variance"));
        assert!(is_critical(4, "Radio Failsafe - Continuing Auto"));
        assert!(!is_critical(6, "Mission: 3 WP"));
    }
}
