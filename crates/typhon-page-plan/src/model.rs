//! The plan being edited: content, selection, undo history and what is saved or on the vehicle. No GTK.
use crate::pattern::Settings;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};
use typhon_plan::commands::{self, AltitudeFrame, Vehicle, NAV_LAND, NAV_RALLY_POINT, NAV_RETURN_TO_LAUNCH, NAV_TAKEOFF, NAV_WAYPOINT};
use typhon_plan::fence::{self, FenceZone};
use typhon_plan::{edit, path, renumber, LatLon, MissionItem, PlanKind};

pub const KINDS: [PlanKind; 3] = [PlanKind::Mission, PlanKind::Fence, PlanKind::Rally];
pub fn kind_name(k: PlanKind) -> &'static str {
    match k {
        PlanKind::Mission => "mission",
        PlanKind::Fence => "fence",
        PlanKind::Rally => "rally points",
    }
}

/// Everything that undo restores. Cloning is cheap.
#[derive(Clone)]
pub struct Content {
    /// Item 0 is always home; 0/0 means not set.
    pub mission: Arc<Vec<MissionItem>>,
    pub fence: Arc<Vec<FenceZone>>,
    pub rally: Arc<Vec<MissionItem>>,
    /// Points that a survey is generated from: an area, a path or a centre.
    pub shape: Arc<Vec<LatLon>>,
    pub survey: Settings,
}

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Selection {
    pub mission: BTreeSet<usize>,
    pub fence: Option<usize>,
    pub rally: BTreeSet<usize>,
}

/// Unlike `==`, a NaN parameter equals itself.
pub fn same_item(a: &MissionItem, b: &MissionItem) -> bool {
    a.command == b.command && a.frame == b.frame && a.x == b.x && a.y == b.y && a.autocontinue == b.autocontinue
        && a.z.to_bits() == b.z.to_bits() && a.params.iter().zip(&b.params).all(|(a, b)| a.to_bits() == b.to_bits())
}
pub fn same_items(a: &[MissionItem], b: &[MissionItem]) -> bool {
    std::ptr::eq(a, b) || (a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_item(a, b)))
}

pub fn no_home() -> MissionItem {
    MissionItem::global(NAV_WAYPOINT, commands::FRAME_GLOBAL, 0.0, 0.0, 0.0)
}

impl Default for Content {
    fn default() -> Self {
        Self { mission: Arc::new(vec![no_home()]), fence: Arc::default(), rally: Arc::default(), shape: Arc::default(), survey: Settings::default() }
    }
}

impl Content {
    /// Same plan, whatever the survey tool shows.
    fn same_plan(&self, o: &Self) -> bool {
        same_items(&self.mission, &o.mission) && self.fence == o.fence && same_items(&self.rally, &o.rally)
    }
    fn same(&self, o: &Self) -> bool {
        self.same_plan(o) && self.shape == o.shape && self.survey == o.survey
    }
    /// In the form that goes to the vehicle. A mission without items is empty, home or not.
    pub fn items(&self, k: PlanKind) -> Vec<MissionItem> {
        match k {
            PlanKind::Mission if self.mission.len() < 2 => vec![],
            PlanKind::Mission => self.mission.to_vec(),
            PlanKind::Fence => fence::to_items(&self.fence),
            PlanKind::Rally => self.rally.to_vec(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.mission.len() < 2 && self.fence.is_empty() && self.rally.is_empty()
    }
    pub fn home(&self) -> Option<LatLon> {
        path::home(&self.mission).flatten()
    }
}

struct Step {
    label: String,
    content: Content,
    selection: Selection,
}

const MAX_UNDO: usize = 500;
/// Edits with the same key within this time are one undo step.
const MERGE: Duration = Duration::from_millis(1500);

pub struct Doc {
    now: Content,
    pub selection: Selection,
    undo: Vec<Step>,
    redo: Vec<Step>,
    merge: Option<(String, Instant)>,
    saved: Content,
    on_vehicle: [Option<Vec<MissionItem>>; 3],
    revision: u64,
}

impl Default for Doc {
    fn default() -> Self {
        let now = Content::default();
        Self { saved: now.clone(), now, selection: Default::default(), undo: vec![], redo: vec![], merge: None, on_vehicle: Default::default(), revision: 1 }
    }
}

/// Where new waypoints get their altitude.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Defaults {
    pub altitude: f32,
    pub frame: AltitudeFrame,
}

impl Doc {
    pub fn content(&self) -> &Content {
        &self.now
    }
    /// Changes with every change of the content.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn mission(&self) -> &[MissionItem] {
        &self.now.mission
    }

    /// Runs `f` as one undoable step. `key` merges quick repetitions, such as typing in a field.
    pub fn edit<R>(&mut self, label: &str, key: Option<&str>, f: impl FnOnce(&mut Content, &mut Selection) -> R) -> R {
        let before = Step { label: label.into(), content: self.now.clone(), selection: self.selection.clone() };
        let r = f(&mut self.now, &mut self.selection);
        self.clamp();
        if self.now.same(&before.content) {
            // Keeps pointer equality, which makes later comparisons quick.
            self.now = before.content;
            return r;
        }
        self.revision += 1;
        self.redo.clear();
        let merges = key.is_some() && self.merge.as_ref().is_some_and(|(k, t)| Some(k.as_str()) == key && t.elapsed() < MERGE);
        if !merges || self.undo.is_empty() {
            self.undo.push(before);
            if self.undo.len() > MAX_UNDO {
                self.undo.remove(0);
            }
        }
        self.merge = key.map(|k| (k.to_string(), Instant::now()));
        r
    }
    fn clamp(&mut self) {
        let (m, r) = (self.now.mission.len(), self.now.rally.len());
        self.selection.mission.retain(|i| *i < m);
        self.selection.rally.retain(|i| *i < r);
        self.selection.fence = self.selection.fence.filter(|i| *i < self.now.fence.len());
    }
    /// The next edit starts a new undo step.
    pub fn end_merge(&mut self) {
        self.merge = None;
    }
    pub fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|s| s.label.as_str())
    }
    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|s| s.label.as_str())
    }
    fn swap(&mut self, step: Step) -> Step {
        self.merge = None;
        self.revision += 1;
        let old = Step { label: step.label, content: std::mem::replace(&mut self.now, step.content), selection: std::mem::replace(&mut self.selection, step.selection) };
        self.clamp();
        old
    }
    pub fn undo(&mut self) -> bool {
        let Some(s) = self.undo.pop() else { return false };
        let s = self.swap(s);
        self.redo.push(s);
        true
    }
    pub fn redo(&mut self) -> bool {
        let Some(s) = self.redo.pop() else { return false };
        let s = self.swap(s);
        self.undo.push(s);
        true
    }

    /// Takes over the vehicle's home: not an edit, so neither undoable nor a reason to save.
    pub fn set_home_quietly(&mut self, p: LatLon, altitude: f32) {
        let clean = !self.unsaved();
        let h = &mut Arc::make_mut(&mut self.now.mission)[0];
        h.set_position(p);
        h.z = altitude;
        self.revision += 1;
        if clean {
            self.saved = self.now.clone();
        }
    }
    /// Completes the last edit, which moved home, instead of adding a step.
    pub fn set_home_altitude(&mut self, altitude: f32) {
        Arc::make_mut(&mut self.now.mission)[0].z = altitude;
        self.revision += 1;
    }
    pub fn set_survey_quietly(&mut self, s: Settings) {
        self.now.survey = s;
        self.revision += 1;
    }

    pub fn mark_saved(&mut self) {
        self.saved = self.now.clone();
    }
    /// Differs from the file, or was never saved.
    pub fn unsaved(&self) -> bool {
        !self.now.same_plan(&self.saved)
    }
    /// `None`: what is on the vehicle is unknown.
    pub fn set_on_vehicle(&mut self, k: PlanKind, items: Option<Vec<MissionItem>>) {
        self.on_vehicle[k as usize] = items;
    }
    pub fn forget_vehicle(&mut self) {
        self.on_vehicle = Default::default();
    }
    /// `None` when unknown. The home position does not count: the vehicle sets its own.
    pub fn matches_vehicle(&self, k: PlanKind) -> Option<bool> {
        let there = self.on_vehicle[k as usize].as_ref()?;
        let here = self.now.items(k);
        let skip = usize::from(k == PlanKind::Mission);
        // Fence and rally points have nothing to continue to, and ArduPilot reports the flag as it likes.
        let same = |(a, b): (&MissionItem, &MissionItem)| same_item(a, &MissionItem { autocontinue: if k == PlanKind::Mission { b.autocontinue } else { a.autocontinue }, ..b.clone() });
        Some(there.len() == here.len() && here.iter().zip(there).skip(skip).all(same))
    }
    /// Has content that is not known to be on the vehicle.
    pub fn not_uploaded(&self, k: PlanKind) -> bool {
        match self.matches_vehicle(k) {
            Some(same) => !same,
            None => !self.now.items(k).is_empty(),
        }
    }

    /// Where a new mission item goes: behind the selection, else at the end but before a final return or landing.
    pub fn insertion_index(&self) -> usize {
        let n = self.now.mission.len();
        let at = self.selection.mission.last().map_or(n, |i| i + 1);
        let last = self.now.mission.last().filter(|_| n > 1).map(|i| i.command);
        let ends = |c| last == Some(c);
        if at == n && (ends(NAV_RETURN_TO_LAUNCH) || (self.selection.mission.is_empty() && ends(NAV_LAND))) { n - 1 } else { at }
    }

    /// Inserts items whose own jumps count from 0 at the first of them, and selects the last.
    pub fn insert_mission(&mut self, label: &str, at: usize, items: Vec<MissionItem>) {
        let n = items.len();
        self.edit(label, None, |c, s| {
            let at = at.clamp(1, c.mission.len());
            edit::insert_block(Arc::make_mut(&mut c.mission), at, items);
            s.mission = BTreeSet::from([at + n - 1]);
        });
    }
    /// Removes the selected mission items. Returns the numbers of jumps that lost their target.
    pub fn delete_selected(&mut self) -> Vec<u16> {
        let gone: Vec<usize> = self.selection.mission.iter().copied().filter(|i| *i > 0).collect();
        if gone.is_empty() {
            return vec![];
        }
        self.edit(if gone.len() == 1 { "delete item" } else { "delete items" }, None, |c, s| {
            let lost = edit::remove(Arc::make_mut(&mut c.mission), &gone);
            // Select the neighbour, so that repeated Delete works.
            let next = gone[0].min(c.mission.len() - 1);
            s.mission = if next > 0 { BTreeSet::from([next]) } else { BTreeSet::new() };
            lost
        })
    }
    /// Moves the selected items as one block so that it starts before the item now at `before`.
    pub fn move_selected(&mut self, before: usize) {
        let picked: Vec<usize> = self.selection.mission.iter().copied().filter(|i| *i > 0).collect();
        let before = before.clamp(1, self.now.mission.len());
        if picked.is_empty() {
            return;
        }
        self.edit("move items", None, |c, s| {
            let items = Arc::make_mut(&mut c.mission);
            let (above, below): (Vec<usize>, Vec<usize>) = picked.iter().partition(|i| **i < before);
            // From the target outwards, so that indices still to come stay valid.
            for (n, i) in above.iter().rev().enumerate() {
                edit::move_item(items, *i, before - 1 - n);
            }
            for (n, i) in below.iter().enumerate() {
                edit::move_item(items, *i, before + n);
            }
            let first = before - above.len();
            s.mission = (first..first + picked.len()).collect();
        });
    }
    /// One place up or down.
    pub fn nudge_selected(&mut self, down: bool) {
        let s = &self.selection.mission;
        let (Some(first), Some(last)) = (s.iter().copied().find(|i| *i > 0), s.last().copied()) else { return };
        if down && last + 1 < self.now.mission.len() {
            self.move_selected(last + 2);
        } else if !down && first > 1 {
            self.move_selected(first - 1);
        }
    }
    /// Applies `f` to the selected items, or to all when nothing is selected. Home is left alone.
    pub fn each(&mut self, label: &str, key: Option<&str>, f: impl Fn(&mut MissionItem)) {
        self.edit(label, key, |c, s| {
            let picked: Vec<usize> = s.mission.iter().copied().filter(|i| *i > 0).collect();
            let items = Arc::make_mut(&mut c.mission);
            if picked.is_empty() {
                items.iter_mut().skip(1).for_each(f);
            } else {
                picked.iter().for_each(|i| f(&mut items[*i]));
            }
        });
    }
    pub fn selected_or_all(&self) -> usize {
        match self.selection.mission.iter().filter(|i| **i > 0).count() {
            0 => self.now.mission.len() - 1,
            n => n,
        }
    }

    /// Takes over a plan from a file or a vehicle as one undoable step. Only the given kinds change.
    pub fn replace(&mut self, label: &str, mission: Option<Vec<MissionItem>>, fence: Option<Vec<FenceZone>>, rally: Option<Vec<MissionItem>>) {
        self.edit(label, None, |c, s| {
            if let Some(m) = mission {
                c.mission = Arc::new(with_home(m, c.mission.first()));
                s.mission.clear();
            }
            if let Some(f) = fence {
                c.fence = Arc::new(f);
                s.fence = None;
            }
            if let Some(mut r) = rally {
                renumber(&mut r, 0);
                c.rally = Arc::new(r);
                s.rally.clear();
            }
        });
    }
}

/// Makes item 0 home. An empty list, or one without a home, gets `old`.
pub fn with_home(mut m: Vec<MissionItem>, old: Option<&MissionItem>) -> Vec<MissionItem> {
    if path::home(&m).is_none() {
        m.insert(0, old.cloned().unwrap_or_else(no_home));
        // Lists that start at item 1 keep their numbers, and so their jumps.
        if m.get(1).is_some_and(|i| i.seq == 0) {
            for i in m.iter_mut().skip(1).filter(|i| i.command == commands::DO_JUMP) {
                i.params[0] += 1.0;
            }
        }
    }
    renumber(&mut m, 0);
    m
}

/// A new item at `pos`. Commands without a location ignore it.
pub fn new_item(command: u16, pos: Option<LatLon>, d: Defaults) -> MissionItem {
    let info = commands::info(command);
    let mut params = [0.0; 4];
    for (p, i) in params.iter_mut().zip(info.map(|i| i.params).unwrap_or_default()) {
        *p = i.map_or(0.0, |i| i.default);
    }
    if !commands::has_location(command, d.frame.to_mav()) {
        let mut item = MissionItem::command(command, params);
        let int = |p: Option<commands::ParamInfo>| p.map_or(0, |p| p.default as i32);
        if let Some(i) = info {
            (item.x, item.y, item.z) = (int(i.x), int(i.y), i.z.map_or(0.0, |p| p.default));
        }
        return item;
    }
    // ArduPilot takes off and changes altitude where it is.
    let p = pos.filter(|_| !matches!(command, NAV_TAKEOFF | commands::NAV_VTOL_TAKEOFF)).unwrap_or(LatLon::new(0.0, 0.0));
    let z = if matches!(command, NAV_LAND | commands::NAV_VTOL_LAND) { 0.0 } else { d.altitude };
    let frame = if z == 0.0 && d.frame == AltitudeFrame::Absolute { AltitudeFrame::Relative } else { d.frame };
    let mut item = MissionItem::global(command, frame.to_mav(), p.lat, p.lon, z);
    item.params = params;
    item
}

/// Changes the command of an item, keeping place and altitude where they still mean something.
pub fn change_command(item: &mut MissionItem, command: u16, d: Defaults) {
    let had = commands::has_location(item.command, item.frame);
    let mut new = new_item(command, item.location(), d);
    if had && commands::has_location(command, item.frame) {
        (new.x, new.y, new.frame) = (item.x, item.y, item.frame);
        if item.z != 0.0 && new.z != 0.0 {
            new.z = item.z;
        }
    }
    new.seq = item.seq;
    *item = new;
}

pub fn rally_point(p: LatLon, d: Defaults) -> MissionItem {
    MissionItem::global(NAV_RALLY_POINT, d.frame.to_mav(), p.lat, p.lon, d.altitude)
}

/// Horizontal distance from the previous located item, for the table.
pub fn distances(items: &[MissionItem], vehicle: Vehicle) -> Vec<Option<f64>> {
    let mut last = path::home(items).flatten();
    items.iter().enumerate().map(|(i, item)| {
        if i == 0 || !commands::is_nav(item.command) {
            return None;
        }
        let here = match item.command {
            NAV_RETURN_TO_LAUNCH => path::home(items).flatten(),
            // Climbs where it is.
            NAV_TAKEOFF if vehicle != Vehicle::Plane => return None,
            _ => item.location(),
        }?;
        last.replace(here).map(|l| l.distance_to(here))
    }).collect()
}

/// Something the vehicle stored differently from what was sent.
#[derive(Debug, Clone, PartialEq)]
pub struct Difference {
    pub item: usize,
    pub what: String,
}

/// Compares what was sent with what came back. Rounding by ArduPilot's storage and fields that the command does not
/// use are not differences, nor is home, which the vehicle sets itself.
pub fn compare(kind: PlanKind, sent: &[MissionItem], back: &[MissionItem], vehicle: Vehicle) -> Vec<Difference> {
    let mut out = vec![];
    if sent.len() != back.len() {
        out.push(Difference { item: sent.len().min(back.len()), what: format!("{} items sent, {} on the vehicle", sent.len(), back.len()) });
    }
    for (i, (a, b)) in sent.iter().zip(back).enumerate().skip(usize::from(kind == PlanKind::Mission)) {
        let mut add = |what: String| out.push(Difference { item: i, what });
        if a.command != b.command {
            add(format!("{} became {}", commands::name(a.command), commands::name(b.command)));
            continue;
        }
        let info = commands::info(a.command);
        if commands::has_location(a.command, a.frame) {
            if (a.x - b.x).abs() > 1 || (a.y - b.y).abs() > 1 {
                add(format!("position moved {:.2} m", a.position().distance_to(b.position())));
            }
            // Fence items have no altitude.
            if kind != PlanKind::Fence {
                if (a.z - b.z).abs() > 0.011 + a.z.abs() * 1e-5 {
                    add(format!("altitude {} became {}", a.z, b.z));
                }
                if AltitudeFrame::from_mav(a.frame) != AltitudeFrame::from_mav(b.frame) {
                    add(format!("altitude frame {} became {}", a.frame, b.frame));
                }
            }
        }
        for n in 0..4 {
            let (p, q) = (a.params[n], b.params[n]);
            let used = match kind {
                PlanKind::Mission => info.is_none_or(|c| c.field(n, vehicle).is_some()),
                PlanKind::Fence => n == 0,
                PlanKind::Rally => false,
            };
            let close = (p - q).abs() <= 0.011 + p.abs() * 1e-5 || (p.is_nan() && (q.is_nan() || q == 0.0));
            if used && !close {
                let label = info.and_then(|c| c.params[n]).map_or(format!("parameter {}", n + 1), |f| f.label.to_lowercase());
                add(format!("{label} {p} became {q}"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use typhon_plan::commands::DO_JUMP;

    pub const D: Defaults = Defaults { altitude: 50.0, frame: AltitudeFrame::Relative };
    fn wp(n: f64) -> MissionItem {
        new_item(NAV_WAYPOINT, Some(LatLon::new(1.0 + n * 0.001, 2.0)), D)
    }
    fn doc(n: usize) -> Doc {
        let mut d = Doc::default();
        d.insert_mission("add", 1, (1..=n).map(|i| wp(i as f64)).collect());
        d
    }
    fn order(d: &Doc) -> Vec<i64> {
        d.mission().iter().skip(1).map(|i| ((i.lat() - 1.0) * 1000.0).round() as i64).collect()
    }

    #[test]
    fn undo_redo_and_merge() {
        let mut d = doc(3);
        assert_eq!((d.mission().len(), d.selection.mission.last()), (4, Some(&3)));
        for z in [10.0, 20.0, 30.0] {
            d.each("altitude", Some("z"), |i| i.z = z);
        }
        assert_eq!(d.mission()[3].z, 30.0);
        assert!(d.undo());
        assert_eq!(d.mission()[3].z, 50.0, "typing is one step");
        assert!(d.redo() && !d.redo());
        assert_eq!(d.mission()[3].z, 30.0);
        d.edit("nothing", None, |_, _| ());
        assert_eq!(d.undo_label(), Some("altitude"));
        assert!(d.undo() && d.undo() && !d.undo());
        assert!(!d.unsaved());
    }

    #[test]
    fn nan_does_not_look_edited() {
        let mut d = doc(1);
        d.each("nan", None, |i| i.params[3] = f32::NAN);
        d.mark_saved();
        d.set_on_vehicle(PlanKind::Mission, Some(d.content().items(PlanKind::Mission)));
        assert!(!d.unsaved() && !d.not_uploaded(PlanKind::Mission));
        let r = d.revision();
        d.edit("same", None, |c, _| Arc::make_mut(&mut c.mission).len());
        assert_eq!(d.revision(), r);
    }

    #[test]
    fn jumps_survive_moves_and_deletes() {
        let mut d = doc(5);
        d.insert_mission("jump", 6, vec![MissionItem::command(DO_JUMP, [0.0, 2.0, 0.0, 0.0])]);
        // insert_block counts from the block itself; point it at item 4.
        d.edit("target", None, |c, _| Arc::make_mut(&mut c.mission)[6].params[0] = 4.0);
        d.selection.mission = BTreeSet::from([1, 3]);
        d.move_selected(6);
        assert_eq!(order(&d)[..5], [2, 4, 5, 1, 3]);
        assert_eq!(d.selection.mission, BTreeSet::from([4, 5]));
        assert_eq!(d.mission()[6].params[0], 2.0);
        d.selection.mission = BTreeSet::from([1]);
        assert!(d.delete_selected().is_empty());
        assert_eq!(d.mission()[5].params[0], 1.0);
        d.selection.mission = BTreeSet::from([1]);
        assert_eq!(d.delete_selected(), [4]);
    }

    #[test]
    fn moves_up_and_down() {
        let mut d = doc(4);
        d.selection.mission = BTreeSet::from([3, 4]);
        d.nudge_selected(true);
        assert_eq!(order(&d), [1, 2, 3, 4]);
        d.nudge_selected(false);
        assert_eq!(order(&d), [1, 3, 4, 2]);
        d.nudge_selected(false);
        d.nudge_selected(false);
        assert_eq!((order(&d), d.selection.mission.first()), (vec![3, 4, 1, 2], Some(&1)));
        d.nudge_selected(true);
        assert_eq!(order(&d), [1, 3, 4, 2]);
        d.move_selected(1);
        assert_eq!(order(&d), [3, 4, 1, 2]);
        assert!(d.mission().iter().enumerate().all(|(i, m)| m.seq as usize == i));
    }

    #[test]
    fn insertion_point() {
        let mut d = doc(2);
        assert_eq!(d.insertion_index(), 3);
        d.insert_mission("rtl", 3, vec![new_item(NAV_RETURN_TO_LAUNCH, None, D)]);
        assert_eq!(d.insertion_index(), 3, "a point behind the final return is useless");
        d.selection.mission = BTreeSet::from([1]);
        assert_eq!(d.insertion_index(), 2);
        d.selection.mission.clear();
        assert_eq!(d.insertion_index(), 3);
    }

    #[test]
    fn uploaded_state() {
        let mut d = doc(2);
        assert!(d.not_uploaded(PlanKind::Mission) && !d.not_uploaded(PlanKind::Fence));
        let mut there = d.content().items(PlanKind::Mission);
        there[0].x = 77;
        d.set_on_vehicle(PlanKind::Mission, Some(there));
        assert_eq!(d.matches_vehicle(PlanKind::Mission), Some(true));
        d.each("z", None, |i| i.z += 1.0);
        assert!(d.not_uploaded(PlanKind::Mission));
        d.undo();
        assert!(!d.not_uploaded(PlanKind::Mission));
    }

    #[test]
    fn commands_keep_their_place() {
        let mut i = wp(5.0);
        i.z = 77.0;
        let p = i.location();
        change_command(&mut i, commands::NAV_LOITER_TURNS, D);
        assert_eq!((i.location(), i.z, i.params[0]), (p, 77.0, 1.0));
        change_command(&mut i, NAV_LAND, D);
        assert_eq!((i.location(), i.z), (p, 0.0));
        change_command(&mut i, NAV_RETURN_TO_LAUNCH, D);
        assert_eq!((i.location(), i.frame), (None, commands::FRAME_MISSION));
        assert_eq!(new_item(NAV_TAKEOFF, p, D).location(), None);
    }

    #[test]
    fn readback_comparison() {
        let mut sent = doc(3).content().items(PlanKind::Mission);
        sent[2].params = [1.0, 33.0, 0.0, f32::NAN];
        let mut back = sent.clone();
        back[0].x += 500;
        back[1].z += 0.004;
        back[2].params = [1.0, 0.0, 0.0, 0.0];
        assert_eq!(compare(PlanKind::Mission, &sent, &back, Vehicle::Copter), []);
        back[1].z = 51.0;
        back[2].params[0] = 0.0;
        back[3].x += 100;
        let d = compare(PlanKind::Mission, &sent, &back, Vehicle::Copter);
        assert_eq!(d.iter().map(|d| d.item).collect::<Vec<_>>(), [1, 2, 3], "{d:?}");
        assert_eq!(compare(PlanKind::Mission, &sent, &back[..2], Vehicle::Copter)[0].item, 2);
    }

    #[test]
    fn missing_home_is_added_and_jumps_shift() {
        let items = vec![new_item(NAV_TAKEOFF, None, D), wp(1.0), MissionItem::command(DO_JUMP, [1.0, 1.0, 0.0, 0.0])];
        let m = with_home(items, None);
        assert_eq!((m.len(), m[3].params[0], m[3].seq), (4, 2.0, 3));
        assert_eq!(with_home(vec![], None).len(), 1);
    }
    #[test]
    fn a_fence_read_back_matches_though_the_vehicle_drops_autocontinue() {
        let mut d = Doc::default();
        let mut item = MissionItem::global(5004, 0, -35.0, 149.0, 0.0);
        item.params[0] = 100.0;
        d.edit("x", None, |c, _| c.fence = Arc::new(typhon_plan::fence::from_items(&[item]).unwrap()));
        let mut there = d.content().items(PlanKind::Fence);
        there.iter_mut().for_each(|i| i.autocontinue = false);
        d.set_on_vehicle(PlanKind::Fence, Some(there));
        assert_eq!(d.matches_vehicle(PlanKind::Fence), Some(true));
    }
}
