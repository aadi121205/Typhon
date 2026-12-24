//! Tile addressing: which tiles a viewport needs, in what order, and their cache paths. No GTK.

use crate::geo::{Bounds, Px, Viewport, World};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

pub const MAX_TILE_ZOOM: u8 = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileId {
    pub z: u8,
    pub x: u32,
    pub y: u32,
}

impl TileId {
    pub fn new(z: u8, x: u32, y: u32) -> Self {
        Self { z, x, y }
    }

    /// The tile `levels` above this one.
    pub fn ancestor(self, levels: u8) -> Option<TileId> {
        let z = self.z.checked_sub(levels)?;
        Some(TileId { z, x: self.x.checked_shr(levels.into())?, y: self.y.checked_shr(levels.into())? })
    }

    pub fn children(self) -> [TileId; 4] {
        let (z, x, y) = (self.z.saturating_add(1), self.x.wrapping_mul(2), self.y.wrapping_mul(2));
        [TileId { z, x, y }, TileId { z, x: x + 1, y }, TileId { z, x, y: y + 1 }, TileId { z, x: x + 1, y: y + 1 }]
    }

    /// `<root>/<source>/z/x/y`. `source` must already be a safe directory name.
    pub fn cache_path(self, root: &Path, source: &str) -> PathBuf {
        root.join(source).join(self.z.to_string()).join(self.x.to_string()).join(self.y.to_string())
    }
}

/// A tile placed on screen. `wrap` is the world copy (0 is the main one).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedTile {
    pub id: TileId,
    pub wrap: i32,
    /// Distance of the tile centre from the viewport centre, in tiles.
    pub distance: f64,
}

/// The tile level that shows a tile pixel nearest to a device pixel.
///
/// `css_size` is the size in logical pixels at which a tile is meant to be shown and `sharp_scale` is the display scale
/// if the source has no high-density variant and may use a deeper level instead, else 1.
pub fn tile_level(zoom: f64, css_size: f64, sharp_scale: f64, range: &RangeInclusive<u8>) -> u8 {
    let z = zoom - (css_size / 256.0).log2() + sharp_scale.max(1.0).log2();
    // The small bias prefers the deeper level at the midpoint, which looks sharper.
    (z + 0.05).round().clamp(f64::from(*range.start()), f64::from(*range.end())) as u8
}

/// Tiles covering the viewport plus `margin` pixels, nearest to the centre first.
pub fn visible_tiles(v: &Viewport, level: u8, margin: f64) -> Vec<PlacedTile> {
    let n = f64::from(1u32 << level.min(MAX_TILE_ZOOM));
    let a = v.px_to_world(Px::new(-margin, -margin));
    let b = v.px_to_world(Px::new(v.width + margin, v.height + margin));
    let (x0, x1) = ((a.x * n).floor() as i64, (b.x * n).ceil() as i64);
    let (y0, y1) = ((a.y * n).floor().max(0.0) as i64, (b.y * n).ceil().min(n) as i64);
    let (cx, cy) = (v.center.x * n, v.center.y * n);
    let n = n as i64;
    let mut out = Vec::new();
    // A display never needs more than this; the limit protects against absurd sizes.
    if (x1 - x0).max(0) * (y1 - y0).max(0) > 8192 {
        return out;
    }
    for y in y0..y1 {
        for x in x0..x1 {
            let id = TileId { z: level, x: x.rem_euclid(n) as u32, y: y as u32 };
            let distance = (x as f64 + 0.5 - cx).hypot(y as f64 + 0.5 - cy);
            out.push(PlacedTile { id, wrap: x.div_euclid(n) as i32, distance });
        }
    }
    out.sort_by(|a, b| a.distance.total_cmp(&b.distance));
    out
}

/// Screen rectangle `(x0, y0, x1, y1)` of a tile. Edges are snapped to device pixels, so neighbours share them exactly.
pub fn tile_rect(v: &Viewport, id: TileId, wrap: i32, scale: f64) -> (f64, f64, f64, f64) {
    let n = f64::from(1u32 << id.z.min(MAX_TILE_ZOOM));
    let snap = |p: f64| (p * scale).round() / scale;
    let at = |x: f64, y: f64| v.world_to_px(World { x: x / n + f64::from(wrap), y: y / n });
    let a = at(id.x.into(), id.y.into());
    let b = at(f64::from(id.x) + 1.0, f64::from(id.y) + 1.0);
    (snap(a.x), snap(a.y), snap(b.x), snap(b.y))
}

/// Tile index ranges covering a bounding box at one level; x may run past the last column (wrap it).
fn bbox_range(bounds: &Bounds, z: u8) -> (std::ops::Range<u64>, std::ops::Range<u64>) {
    let n = f64::from(1u32 << z.min(MAX_TILE_ZOOM));
    let (nw, se) = bounds.world_corners();
    let x0 = (nw.x * n).floor().max(0.0) as u64;
    let x1 = ((se.x * n).floor() as u64 + 1).min(x0 + n as u64);
    let y0 = (nw.y * n).floor().clamp(0.0, n - 1.0) as u64;
    let y1 = ((se.y * n).floor().clamp(0.0, n - 1.0) as u64 + 1).max(y0 + 1);
    (x0..x1.max(x0 + 1), y0..y1)
}

/// How many tiles a prefetch would need.
pub fn count_tiles(bounds: &Bounds, zooms: &RangeInclusive<u8>) -> u64 {
    zooms.clone().fold(0, |sum, z| {
        let (x, y) = bbox_range(bounds, z);
        sum + (x.end - x.start) * (y.end - y.start)
    })
}

/// All tiles of a prefetch, coarse levels first.
pub fn tiles_in_bounds(bounds: Bounds, zooms: RangeInclusive<u8>) -> impl Iterator<Item = TileId> {
    zooms.flat_map(move |z| {
        let (xs, ys) = bbox_range(&bounds, z);
        let n = 1u64 << z.min(MAX_TILE_ZOOM);
        ys.flat_map(move |y| xs.clone().map(move |x| TileId { z, x: (x % n) as u32, y: y as u32 }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geo::LatLon;

    #[test]
    fn covers_viewport_nearest_first() {
        let v = Viewport::new(LatLon::new(-35.363, 149.165), 15.0, 1000.0, 700.0);
        let t = visible_tiles(&v, 15, 0.0);
        assert!((12..=20).contains(&t.len()), "{}", t.len());
        assert!(t.windows(2).all(|w| w[0].distance <= w[1].distance));
        let rects: Vec<_> = t.iter().map(|t| tile_rect(&v, t.id, t.wrap, 1.0)).collect();
        for p in [(0.0, 0.0), (999.0, 0.0), (0.0, 699.0), (999.0, 699.0), (500.0, 350.0)] {
            assert_eq!(rects.iter().filter(|r| p.0 >= r.0 && p.0 < r.2 && p.1 >= r.1 && p.1 < r.3).count(), 1);
        }
    }

    #[test]
    fn edges_are_shared_at_fractional_zoom() {
        let v = Viewport::new(LatLon::new(10.0, 20.0), 12.37, 1333.0, 777.0);
        let a = tile_rect(&v, TileId::new(12, 2275, 1933), 0, 1.5);
        let b = tile_rect(&v, TileId::new(12, 2276, 1933), 0, 1.5);
        assert_eq!(a.2, b.0);
        let parent = tile_rect(&v, TileId::new(11, 1138, 966), 0, 1.5);
        assert_eq!(b.0, parent.0);
    }

    #[test]
    fn wraps_and_keeps_poles_out() {
        let v = Viewport::new(LatLon::new(0.0, 179.9), 3.0, 1200.0, 700.0).clamped(20.0);
        let t = visible_tiles(&v, 3, 0.0);
        assert!(t.iter().any(|t| t.wrap == 1) && t.iter().all(|t| t.id.x < 8 && t.id.y < 8));
    }

    #[test]
    fn levels() {
        let r = 0..=19;
        assert_eq!(tile_level(15.0, 256.0, 1.0, &r), 15);
        assert_eq!(tile_level(15.0, 256.0, 2.0, &r), 16);
        assert_eq!(tile_level(15.0, 512.0, 1.0, &r), 14);
        assert_eq!(tile_level(15.6, 256.0, 1.0, &r), 16);
        assert_eq!(tile_level(22.0, 256.0, 1.0, &r), 19);
    }

    #[test]
    fn family() {
        let t = TileId::new(5, 21, 13);
        assert!(t.children().iter().all(|c| c.ancestor(1) == Some(t)));
        assert_eq!(t.ancestor(6), None);
        assert_eq!(t.cache_path(Path::new("/c"), "osm"), Path::new("/c/osm/5/21/13"));
    }

    #[test]
    fn prefetch_enumeration_matches_count() {
        let b = Bounds::new(-35.38, 149.14, -35.35, 149.18);
        let list: Vec<_> = tiles_in_bounds(b, 10..=15).collect();
        assert_eq!(list.len() as u64, count_tiles(&b, &(10..=15)));
        assert!(list.iter().collect::<std::collections::HashSet<_>>().len() == list.len());
        let anti = Bounds::new(-1.0, 179.0, 1.0, -179.0);
        assert!(tiles_in_bounds(anti, 4..=4).all(|t| t.x == 15 || t.x == 0));
        assert_eq!(count_tiles(&Bounds::new(-90.0, -180.0, 90.0, 180.0), &(0..=0)), 1);
    }
}
