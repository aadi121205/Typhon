//! Decides which tile to work on next: priorities, cancellation, connection limits, backoff and negative caching.
//! Pure state, driven by the worker threads in `engine`. No GTK, no I/O.

use crate::tiles::TileId;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// A tile of one source variant (`source` is an interned number).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TileKey {
    pub source: u32,
    pub id: TileId,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Want {
    pub key: TileKey,
    /// Lower is more urgent.
    pub priority: f64,
    /// Take it from the disk cache if it is there, but do not download it.
    pub disk_only: bool,
    /// An old copy is already on screen; only a check with the server is needed.
    pub have_stale: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Disk,
    Net,
}

#[derive(Clone, Copy, Debug)]
struct Wanted {
    priority: f64,
    disk_only: bool,
    stage: Stage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskOutcome {
    Fresh,
    Stale,
    Miss,
    KnownMissing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetOutcome {
    /// Downloaded, or confirmed as unchanged.
    Ok,
    /// The server does not have this tile.
    Missing,
    /// Credentials refused.
    Rejected,
    /// Too many requests, with the wait the server asked for.
    Throttled(Option<Duration>),
    /// No connection to the server.
    Unreachable,
    /// A fault of this tile only: server error or damaged image.
    Failed,
}

#[derive(Debug)]
struct Host {
    active: usize,
    errors: u32,
    hold_until: Option<Instant>,
}

#[derive(Debug, Default)]
pub struct Scheduler {
    wanted: HashMap<TileKey, Wanted>,
    inflight: HashSet<TileKey>,
    failures: HashMap<TileKey, (u32, Instant)>,
    missing: HashMap<TileKey, Instant>,
    hosts: HashMap<String, Host>,
    host: String,
    limit: usize,
    offline: bool,
}

const MISSING_FOR: Duration = Duration::from_secs(600);
const REJECTED_FOR: Duration = Duration::from_secs(60);
const MAX_REMEMBERED: usize = 20_000;

fn backoff(count: u32, max_s: u64) -> Duration {
    Duration::from_secs((1u64 << count.saturating_sub(1).min(10)).min(max_s))
}

impl Scheduler {
    /// Selects the host that serves all wanted tiles. An empty host means a local source without network.
    pub fn set_host(&mut self, host: &str, limit: usize) {
        self.host = host.to_owned();
        self.limit = limit;
        self.wanted.clear();
    }

    pub fn set_offline(&mut self, offline: bool) {
        self.offline = offline;
        if !offline {
            // The user expects an immediate new attempt.
            self.hosts.values_mut().for_each(|h| {
                h.hold_until = None;
                h.errors = 0;
            });
            self.failures.clear();
        }
    }

    pub fn is_offline(&self) -> bool {
        self.offline
    }

    /// Replaces the wish list. Tiles that are no longer in it are not started any more.
    pub fn set_wanted(&mut self, list: impl IntoIterator<Item = Want>, now: Instant) {
        if self.missing.len() > MAX_REMEMBERED {
            self.missing.retain(|_, until| *until > now);
        }
        if self.failures.len() > MAX_REMEMBERED {
            self.failures.clear();
        }
        let old = std::mem::take(&mut self.wanted);
        for w in list {
            if self.missing.get(&w.key).is_some_and(|until| *until > now) {
                continue;
            }
            let stage = match old.get(&w.key) {
                Some(o) => o.stage,
                None if w.have_stale => Stage::Net,
                None => Stage::Disk,
            };
            if stage == Stage::Net && w.disk_only {
                continue;
            }
            let priority = if w.have_stale { w.priority + 1e6 } else { w.priority };
            self.wanted.insert(w.key, Wanted { priority, disk_only: w.disk_only, stage });
        }
    }

    pub fn is_wanted(&self, key: TileKey) -> bool {
        self.wanted.contains_key(&key)
    }

    /// Tiles still to come, without optional ones.
    pub fn pending(&self) -> usize {
        self.wanted.values().filter(|w| !w.disk_only).count()
    }

    fn best(&self, stage: Stage, ready: impl Fn(&TileKey) -> bool) -> Option<TileKey> {
        self.wanted
            .iter()
            .filter(|(k, w)| w.stage == stage && !self.inflight.contains(k) && ready(k))
            .min_by(|a, b| a.1.priority.total_cmp(&b.1.priority))
            .map(|(k, _)| *k)
    }

    pub fn take_disk(&mut self) -> Option<TileKey> {
        let k = self.best(Stage::Disk, |_| true)?;
        self.inflight.insert(k);
        Some(k)
    }

    pub fn finish_disk(&mut self, key: TileKey, outcome: DiskOutcome, now: Instant) {
        self.inflight.remove(&key);
        if outcome == DiskOutcome::KnownMissing || (outcome == DiskOutcome::Miss && self.host.is_empty()) {
            self.missing.insert(key, now + MISSING_FOR);
        }
        let network = !self.host.is_empty();
        let Some(w) = self.wanted.get_mut(&key) else { return };
        match outcome {
            DiskOutcome::Miss if network && !w.disk_only => w.stage = Stage::Net,
            DiskOutcome::Stale if network && !w.disk_only => {
                w.stage = Stage::Net;
                w.priority += 1e6;
            }
            _ => {
                self.wanted.remove(&key);
            }
        }
    }

    /// The next download, or the time at which to look again if everything is waiting for a backoff.
    pub fn take_net(&mut self, now: Instant) -> Result<TileKey, Option<Instant>> {
        if self.offline || self.host.is_empty() {
            return Err(None);
        }
        if let Some(h) = self.hosts.get(&self.host) {
            if h.active >= self.limit {
                return Err(None);
            }
            if let Some(until) = h.hold_until.filter(|u| *u > now) {
                return Err(self.wanted.values().any(|w| w.stage == Stage::Net).then_some(until));
            }
        }
        let ready = |k: &TileKey| self.failures.get(k).is_none_or(|(_, until)| *until <= now);
        match self.best(Stage::Net, ready) {
            Some(k) => {
                self.inflight.insert(k);
                let new = Host { active: 0, errors: 0, hold_until: None };
                self.hosts.entry(self.host.clone()).or_insert(new).active += 1;
                Ok(k)
            }
            None => Err(self
                .wanted
                .iter()
                .filter(|(k, w)| w.stage == Stage::Net && !self.inflight.contains(k))
                .filter_map(|(k, _)| self.failures.get(k).map(|(_, until)| *until))
                .min()),
        }
    }

    pub fn finish_net(&mut self, key: TileKey, host: &str, outcome: NetOutcome, now: Instant) {
        self.inflight.remove(&key);
        if let Some(h) = self.hosts.get_mut(host) {
            h.active = h.active.saturating_sub(1);
            // Requests that were already running when the host was put on hold do not extend the hold.
            let held = h.hold_until.is_some_and(|u| u > now);
            match outcome {
                NetOutcome::Ok | NetOutcome::Missing => {
                    h.errors = 0;
                    h.hold_until = None;
                }
                NetOutcome::Rejected => h.hold_until = Some(now + REJECTED_FOR),
                NetOutcome::Throttled(wait) if !held => {
                    h.errors += 1;
                    let wait = wait.unwrap_or_else(|| backoff(h.errors + 1, 60));
                    h.hold_until = Some(now + wait.clamp(Duration::from_secs(1), Duration::from_secs(600)));
                }
                NetOutcome::Unreachable if !held => {
                    h.errors += 1;
                    h.hold_until = Some(now + backoff(h.errors, 30));
                }
                _ => {}
            }
        }
        match outcome {
            NetOutcome::Ok => {
                self.wanted.remove(&key);
                self.failures.remove(&key);
            }
            NetOutcome::Missing => {
                self.wanted.remove(&key);
                self.missing.insert(key, now + MISSING_FOR);
            }
            NetOutcome::Failed => {
                let f = self.failures.entry(key).or_insert((0, now));
                f.0 += 1;
                f.1 = now + backoff(f.0, 120);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(x: u32) -> TileKey {
        TileKey { source: 1, id: TileId::new(10, x, 0) }
    }
    fn want(x: u32, priority: f64) -> Want {
        Want { key: key(x), priority, disk_only: false, have_stale: false }
    }
    fn to_net(s: &mut Scheduler, now: Instant) {
        while let Some(k) = s.take_disk() {
            s.finish_disk(k, DiskOutcome::Miss, now);
        }
    }

    #[test]
    fn priority_limit_and_cancellation() {
        let now = Instant::now();
        let mut s = Scheduler::default();
        s.set_host("h", 2);
        s.set_wanted([want(1, 3.0), want(2, 1.0), want(3, 2.0), want(4, 9.0)], now);
        assert_eq!(s.take_disk(), Some(key(2)));
        s.finish_disk(key(2), DiskOutcome::Miss, now);
        to_net(&mut s, now);
        assert_eq!(s.take_net(now), Ok(key(2)));
        assert_eq!(s.take_net(now), Ok(key(3)));
        assert_eq!(s.take_net(now), Err(None));
        // The view moved: tile 1 is dropped, 4 stays, running downloads still count against the limit.
        s.set_wanted([want(4, 1.0)], now);
        assert!(!s.is_wanted(key(1)) && s.take_net(now).is_err());
        s.finish_net(key(2), "h", NetOutcome::Ok, now);
        assert_eq!(s.take_net(now), Ok(key(4)));
        s.finish_net(key(4), "h", NetOutcome::Ok, now);
        assert_eq!(s.pending(), 0);
    }

    #[test]
    fn tile_backoff_grows_and_does_not_block_others() {
        let now = Instant::now();
        let mut s = Scheduler::default();
        s.set_host("h", 4);
        s.set_wanted([want(1, 1.0), want(2, 2.0)], now);
        to_net(&mut s, now);
        assert_eq!(s.take_net(now), Ok(key(1)));
        s.finish_net(key(1), "h", NetOutcome::Failed, now);
        assert_eq!(s.take_net(now), Ok(key(2)));
        s.finish_net(key(2), "h", NetOutcome::Ok, now);
        assert_eq!(s.take_net(now), Err(Some(now + Duration::from_secs(1))));
        let later = now + Duration::from_secs(1);
        assert_eq!(s.take_net(later), Ok(key(1)));
        s.finish_net(key(1), "h", NetOutcome::Failed, later);
        assert_eq!(s.take_net(later), Err(Some(later + Duration::from_secs(2))));
    }

    #[test]
    fn host_holds() {
        let now = Instant::now();
        let mut s = Scheduler::default();
        s.set_host("h", 4);
        s.set_wanted((0..6).map(|i| want(i, f64::from(i))), now);
        to_net(&mut s, now);
        for _ in 0..4 {
            s.take_net(now).unwrap();
        }
        // Four simultaneous connection errors are one outage, not four.
        for i in 0..4 {
            s.finish_net(key(i), "h", NetOutcome::Unreachable, now);
        }
        assert_eq!(s.take_net(now), Err(Some(now + Duration::from_secs(1))));
        let t = now + Duration::from_secs(1);
        let k = s.take_net(t).unwrap();
        s.finish_net(k, "h", NetOutcome::Throttled(Some(Duration::from_secs(7))), t);
        assert_eq!(s.take_net(t), Err(Some(t + Duration::from_secs(7))));
        s.set_offline(true);
        assert_eq!(s.take_net(t), Err(None));
        s.set_offline(false);
        assert!(s.take_net(t).is_ok());
    }

    #[test]
    fn negative_cache_stale_and_disk_only() {
        let now = Instant::now();
        let mut s = Scheduler::default();
        s.set_host("h", 4);
        s.set_wanted([want(1, 1.0), Want { disk_only: true, ..want(2, 0.0) }, want(3, 2.0)], now);
        assert_eq!(s.take_disk(), Some(key(2)));
        s.finish_disk(key(2), DiskOutcome::Miss, now);
        assert!(!s.is_wanted(key(2)));
        s.take_disk();
        s.finish_disk(key(1), DiskOutcome::Stale, now);
        s.take_disk();
        s.finish_disk(key(3), DiskOutcome::Miss, now);
        // The missing tile comes before the check of the stale one.
        assert_eq!(s.take_net(now), Ok(key(3)));
        s.finish_net(key(3), "h", NetOutcome::Missing, now);
        s.set_wanted([want(3, 1.0), Want { have_stale: true, ..want(1, 1.0) }], now);
        assert!(!s.is_wanted(key(3)));
        assert_eq!(s.take_disk(), None);
        assert_eq!(s.take_net(now), Ok(key(1)));
        s.set_wanted([want(3, 1.0)], now + MISSING_FOR);
        assert!(s.is_wanted(key(3)));
    }
}
