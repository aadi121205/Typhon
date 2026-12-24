//! Edits that keep DO_JUMP pointing at the same item.
//!
//! Every function renumbers the list. The first item keeps its number, so both a full mission (home is item 0) and
//! a list that starts at item 1 work.
use crate::commands::{has_location, is_nav, AltitudeFrame, DO_JUMP, NAV_LAND, NAV_RETURN_TO_LAUNCH, NAV_TAKEOFF, NAV_VTOL_LAND, NAV_VTOL_TAKEOFF};
use crate::geo::{LatLon, LocalFrame};
use crate::item::{renumber, MissionItem};
use std::collections::HashMap;
use std::ops::Range;

/// An item with the number it had before the edit; `None` for new items.
type Tracked = (Option<u16>, MissionItem);

/// Runs `edit` on the list, then renumbers it and moves jump targets along with their items. Returns the numbers
/// (after the edit) of jumps whose target was removed; those now point at the item that took the target's place.
fn with_jumps(items: &mut Vec<MissionItem>, edit: impl FnOnce(&mut Vec<Tracked>)) -> Vec<u16> {
    let first = items.first().map_or(0, |i| i.seq);
    renumber(items, first);
    let end = first as usize + items.len();
    let mut list: Vec<Tracked> = items.drain(..).map(|i| (Some(i.seq), i)).collect();
    edit(&mut list);
    let numbered = || list.iter().enumerate().map(|(i, (old, _))| (*old, (first as usize + i) as f32));
    let moved: HashMap<u16, f32> = numbered().filter_map(|(old, new)| Some((old?, new))).collect();
    // For removed targets: the new number of the nearest surviving item that used to follow.
    let after = |t: u16| moved.iter().filter(|(old, _)| **old > t).min_by_key(|(old, _)| **old).map(|(_, new)| *new);
    let mut lost = Vec::new();
    let mut out: Vec<MissionItem> = Vec::with_capacity(list.len());
    for (i, (old, item)) in list.iter().enumerate() {
        let mut item = item.clone();
        let p1 = item.params[0];
        // Targets outside the list were already invalid and stay as they are, as do jumps being inserted.
        if old.is_some() && item.command == DO_JUMP && p1 >= first as f32 && (p1 as usize) < end {
            match moved.get(&(p1 as u16)) {
                Some(new) => item.params[0] = *new,
                None => {
                    lost.push((first as usize + i) as u16);
                    item.params[0] = after(p1 as u16).unwrap_or((first as usize + list.len()).saturating_sub(1) as f32);
                }
            }
        }
        out.push(item);
    }
    renumber(&mut out, first);
    *items = out;
    lost
}

/// Inserts before `index` (clamped to the end). DO_JUMP targets among `new` must already use the resulting numbers.
pub fn insert(items: &mut Vec<MissionItem>, index: usize, new: Vec<MissionItem>) {
    with_jumps(items, |l| {
        let at = index.min(l.len());
        l.splice(at..at, new.into_iter().map(|i| (None, i)));
    });
}

/// Inserts a self-contained block, such as a survey, whose own DO_JUMP targets count from 0 at its first item.
pub fn insert_block(items: &mut Vec<MissionItem>, index: usize, mut block: Vec<MissionItem>) {
    let base = items.first().map_or(0, |i| i.seq) as usize + index.min(items.len());
    for item in block.iter_mut().filter(|i| i.command == DO_JUMP) {
        item.params[0] += base as f32;
    }
    insert(items, index, block);
}

/// Removes the given indices; ones out of range are ignored. Returns the numbers of jumps that lost their target.
pub fn remove(items: &mut Vec<MissionItem>, indices: &[usize]) -> Vec<u16> {
    let gone: std::collections::HashSet<usize> = indices.iter().copied().collect();
    with_jumps(items, |l| {
        let mut i = 0;
        l.retain(|_| {
            i += 1;
            !gone.contains(&(i - 1))
        });
    })
}

/// Moves one item so that it ends up at index `to`. Returns false, changing nothing, for an index out of range.
pub fn move_item(items: &mut Vec<MissionItem>, from: usize, to: usize) -> bool {
    if from >= items.len() || to >= items.len() {
        return false;
    }
    with_jumps(items, |l| {
        let item = l.remove(from);
        l.insert(to, item);
    });
    true
}

/// Reverses the flight order of a range (clamped). DO and CONDITION commands stay on the leg they were on, so a
/// camera switched on between two waypoints is still on between them.
pub fn reverse(items: &mut Vec<MissionItem>, range: Range<usize>) {
    let range = clamp(range, items.len());
    with_jumps(items, |l| {
        let part = &mut l[range];
        part.reverse();
        for run in part.chunk_by_mut(|a, b| !is_nav(a.1.command) && !is_nav(b.1.command)) {
            run.reverse();
        }
    });
}

/// The part of a mission that can sensibly be reversed: after home and takeoff, before landing or return.
pub fn reversible_range(items: &[MissionItem]) -> Range<usize> {
    let start = items.iter().rposition(|i| matches!(i.command, NAV_TAKEOFF | NAV_VTOL_TAKEOFF)).map(|i| i + 1)
        .unwrap_or(usize::from(crate::path::home(items).is_some()));
    let end = items.iter().skip(start)
        .position(|i| matches!(i.command, NAV_LAND | NAV_VTOL_LAND | NAV_RETURN_TO_LAUNCH) || i.command == crate::commands::DO_LAND_START)
        .map_or(items.len(), |i| i + start);
    start..end
}

fn clamp(r: Range<usize>, len: usize) -> Range<usize> {
    let end = r.end.min(len);
    r.start.min(end)..end
}

/// Adds `delta_m` to the altitude of the located items in the range.
pub fn offset_altitude(items: &mut [MissionItem], range: Range<usize>, delta_m: f32) {
    for item in located(items, range) {
        item.z += delta_m;
    }
}

/// Sets the altitude, and optionally the frame, of the located items in the range.
pub fn set_altitude(items: &mut [MissionItem], range: Range<usize>, altitude_m: f32, frame: Option<AltitudeFrame>) {
    for item in located(items, range) {
        item.z = altitude_m;
        if let Some(f) = frame {
            item.frame = f.to_mav();
        }
    }
}

/// Items with a location command, including those at 0/0 whose altitude still counts.
fn located(items: &mut [MissionItem], range: Range<usize>) -> impl Iterator<Item = &mut MissionItem> {
    let range = clamp(range, items.len());
    items[range].iter_mut().filter(|i| AltitudeFrame::from_mav(i.frame).is_some() && has_location(i.command, i.frame))
}

/// Applies `f` to (east, north) metres from `center`. Items without a position, or at 0/0, are left alone.
fn transform(items: &mut [MissionItem], range: Range<usize>, center: LatLon, f: impl Fn((f64, f64)) -> (f64, f64)) {
    let frame = LocalFrame::new(center);
    let range = clamp(range, items.len());
    for item in &mut items[range] {
        if let Some(p) = item.location() {
            item.set_position(frame.to_latlon(f(frame.to_xy(p))));
        }
    }
}

/// Rotates clockwise about `center`.
pub fn rotate(items: &mut [MissionItem], range: Range<usize>, center: LatLon, degrees: f64) {
    let (s, c) = degrees.to_radians().sin_cos();
    transform(items, range, center, |(e, n)| (e * c + n * s, n * c - e * s));
}

pub fn scale(items: &mut [MissionItem], range: Range<usize>, center: LatLon, factor: f64) {
    transform(items, range, center, |(e, n)| (e * factor, n * factor));
}

/// Shifts by metres east and north.
pub fn translate(items: &mut [MissionItem], range: Range<usize>, east_m: f64, north_m: f64) {
    let Some(center) = centroid(items, range.clone()) else { return };
    transform(items, range, center, |(e, n)| (e + east_m, n + north_m));
}

/// Mean position of the located items in the range.
pub fn centroid(items: &[MissionItem], range: Range<usize>) -> Option<LatLon> {
    let points: Vec<_> = items[clamp(range, items.len())].iter().filter_map(MissionItem::location).collect();
    crate::geo::mean(&points)
}
