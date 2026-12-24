//! Mission, fence and rally transfer.
use crate::{Error, Event, MissionItem, PlanKind, Progress, Result, Vehicle};
use std::time::{Duration, Instant};

fn kind(k: PlanKind) -> u8 { match k { PlanKind::Mission => 0, PlanKind::Fence => 1, PlanKind::Rally => 2 } }
fn result_name(r: u8) -> &'static str { ["accepted", "error", "unsupported frame", "unsupported command", "no space on the vehicle", "invalid item", "invalid parameter 1", "invalid parameter 2", "invalid parameter 3", "invalid parameter 4", "invalid latitude", "invalid longitude", "invalid altitude", "wrong sequence", "denied", "cancelled"].get(r as usize).copied().unwrap_or("refused") }

impl Vehicle {
    /// Mission item 0 is the home position, as in ArduPilot and `.waypoints` files.
    pub fn download_plan(&self, k: PlanKind, progress: Progress) -> Result<Vec<MissionItem>> {
        let (sys, comp, mt) = (self.id.sys, self.id.comp, kind(k)); let rx = self.hub.tap(Some(sys), &[44, 73, 47]); let mut count = None;
        'o: for _ in 0..5 {
            self.hub.send_raw(sys, 43, &[sys, comp, mt]); let end = Instant::now() + Duration::from_millis(1000);
            while let Ok(f) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                if f.msgid == 44 && f.u8(4) == mt { count = Some(f.u16(0) as usize); break 'o; }
                if f.msgid == 47 && f.u8(3) == mt && f.u8(2) != 0 { return Err(Error::Rejected { what: "download".into(), result: result_name(f.u8(2)), reason: String::new() }); }
            }
        }
        let n = count.ok_or_else(|| Error::Timeout("mission download".into()))?; let mut v: Vec<Option<MissionItem>> = vec![None; n]; let mut have = 0;
        let ask = |i: usize| { let s = (i as u16).to_le_bytes(); self.hub.send_raw(sys, 51, &[s[0], s[1], sys, comp, mt]); };
        // Keep several requests in flight: one round trip per item is slow on radio links.
        const WINDOW: usize = 6; let mut next = n.min(WINDOW); (0..next).for_each(ask); let mut idle = 0;
        while have < n {
            match rx.recv_timeout(Duration::from_millis(700)) {
                Ok(f) if f.msgid == 73 && f.u8(37) == mt => {
                    idle = 0; let i = f.u16(28) as usize;
                    if i < n && v[i].is_none() {
                        v[i] = Some(MissionItem { seq: i as u16, command: f.u16(30), frame: f.u8(34), current: f.u8(35) == 1, autocontinue: f.u8(36) != 0, params: [f.f32(0), f.f32(4), f.f32(8), f.f32(12)], x: f.i32(16), y: f.i32(20), z: f.f32(24) });
                        have += 1; if !progress(have as u64, n as u64) { return Err(Error::Cancelled); }
                        if next < n { ask(next); next += 1; }
                    }
                }
                Ok(_) => {}
                Err(_) => { idle += 1; if idle > 8 { return Err(Error::Timeout("mission download".into())); } v.iter().enumerate().take(next).filter(|(_, x)| x.is_none()).take(WINDOW).for_each(|(i, _)| ask(i)); }
            }
        }
        self.hub.send_raw(sys, 47, &[sys, comp, 0, mt]);
        Ok(v.into_iter().flatten().collect())
    }

    pub fn upload_plan(&self, k: PlanKind, items: &[MissionItem], progress: Progress) -> Result<()> {
        let (sys, comp, mt) = (self.id.sys, self.id.comp, kind(k)); let rx = self.hub.tap(Some(sys), &[40, 51, 47]);
        let n = u16::try_from(items.len()).map_err(|_| Error::Invalid("too many items".into()))?;
        if n == 0 { return self.clear_plan(k); }
        let c = n.to_le_bytes(); let start = || self.hub.send_raw(sys, 44, &[c[0], c[1], sys, comp, mt]); start();
        let (mut last, mut tries, mut started) = (Instant::now(), 0, false); let mut resend: Option<u16> = None;
        loop {
            match rx.recv_timeout(Duration::from_millis(400)) {
                Ok(f) if f.msgid == 47 => {
                    if f.u8(3) != mt { continue; }
                    return match f.u8(2) { 0 if !started => continue, 0 => { self.hub.inner.emit(Event::MissionChanged(self.id)); Ok(()) } r => Err(Error::Rejected { what: format!("upload{}", resend.map(|s| format!(" (near item {s})")).unwrap_or_default()), result: result_name(r), reason: String::new() }) };
                }
                Ok(f) => {
                    if f.u8(4) != mt { continue; }
                    let s = f.u16(0); let Some(it) = items.get(s as usize) else { return Err(Error::Invalid(format!("vehicle asked for item {s} of {n}"))) };
                    started = true; resend = Some(s); last = Instant::now(); tries = 0; self.send_item(it, s, mt);
                    if !progress(s as u64 + 1, n as u64) { self.hub.send_raw(sys, 47, &[sys, comp, 15, mt]); return Err(Error::Cancelled); }
                }
                Err(_) if last.elapsed() > Duration::from_millis(1200) => {
                    tries += 1; last = Instant::now(); if tries > 6 { return Err(Error::Timeout("mission upload".into())); }
                    match resend { Some(s) => self.send_item(&items[s as usize], s, mt), None => start() }
                }
                Err(_) => {}
            }
        }
    }
    fn send_item(&self, i: &MissionItem, seq: u16, mt: u8) {
        let mut b = [0u8; 38]; for (j, p) in i.params.iter().enumerate() { b[j * 4..j * 4 + 4].copy_from_slice(&p.to_le_bytes()); }
        b[16..20].copy_from_slice(&i.x.to_le_bytes()); b[20..24].copy_from_slice(&i.y.to_le_bytes()); b[24..28].copy_from_slice(&i.z.to_le_bytes());
        b[28..30].copy_from_slice(&seq.to_le_bytes()); b[30..32].copy_from_slice(&i.command.to_le_bytes()); b[32] = self.id.sys; b[33] = self.id.comp;
        // MAV_FRAME_GLOBAL_INT and friends are deprecated aliases that ArduPilot may refuse in missions.
        b[34] = match i.frame { 5 => 0, 6 => 3, 11 => 10, f => f }; b[35] = i.current as u8; b[36] = i.autocontinue as u8; b[37] = mt;
        self.hub.send_raw(self.id.sys, 73, &b);
    }
    pub fn clear_plan(&self, k: PlanKind) -> Result<()> {
        let rx = self.hub.tap(Some(self.id.sys), &[47]);
        for _ in 0..4 { self.hub.send_raw(self.id.sys, 45, &[self.id.sys, self.id.comp, kind(k)]); if let Ok(f) = rx.recv_timeout(Duration::from_millis(1000)) { return match f.u8(2) { 0 => { self.hub.inner.emit(Event::MissionChanged(self.id)); Ok(()) } r => Err(Error::Rejected { what: "clear".into(), result: result_name(r), reason: String::new() }) }; } }
        Err(Error::Timeout("clear".into()))
    }
}
