//! The map widget: view state, animation, input and layer caching.

use crate::cache::{default_cache_dir, Lru};
use crate::draw::{rect, rgba, Insets, Painter, Pass};
use crate::engine::{Engine, Loaded, PrefetchError, PrefetchProgress, TileStatus, DEFAULT_USER_AGENT};
use crate::geo::{Bounds, FlyPath, LatLon, Px, PxRect, Viewport};
use crate::geom::Trail;
use crate::hit::{hit_test, items_in_rect};
use crate::overlay::*;
use crate::sched::{TileKey, Want};
use crate::source::TileSource;
use crate::tiles::{tile_level, tile_rect, visible_tiles, TileId};
use gtk4::subclass::prelude::*;
use gtk4::{gdk, glib, gsk, prelude::*, Snapshot};
use std::cell::{RefCell, RefMut};
use std::collections::BTreeSet;
use std::ops::RangeInclusive;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

const DRAG_THRESHOLD_PX: f64 = 5.0;
const DEFAULT_TRAIL_LIMIT: usize = 50_000;
/// Tile pixels accepted per frame. Bounds the texture uploads: 16 tiles of 256 pixels or 4 of 512.
const PIXELS_PER_FRAME: i64 = 1 << 20;

/// Settings fixed at creation.
#[derive(Clone, Debug)]
pub struct MapConfig {
    pub cache_dir: PathBuf,
    pub user_agent: String,
    /// Limit for decoded tiles in memory.
    pub memory_bytes: usize,
    /// The disk cache is reduced to this size once at start. `None` leaves it alone.
    pub disk_bytes: Option<u64>,
}

impl Default for MapConfig {
    fn default() -> Self {
        Self {
            cache_dir: default_cache_dir(),
            user_agent: DEFAULT_USER_AGENT.to_owned(),
            memory_bytes: 256 << 20,
            disk_bytes: Some(2 << 30),
        }
    }
}

/// What a primary-button click or drag does on the empty map.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tool {
    /// Drag pans, click selects.
    #[default]
    Pan,
    /// Click reports [`MapEvent::AddRequested`]; dragging still pans.
    Add,
    /// Drag draws a selection box (also with Shift in the other tools).
    BoxSelect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

/// What the user did, or what changed. Handlers may call any method of the map.
#[derive(Clone, Debug, PartialEq)]
pub enum MapEvent {
    Clicked { pos: LatLon, item: Option<MapItem>, modifiers: Modifiers },
    /// Double click on an item. (On the empty map a double click zooms.)
    Activated { item: MapItem, pos: LatLon },
    /// Right click or long press. `at` is in widget coordinates, for placing a menu.
    SecondaryClicked { pos: LatLon, at: Px, item: Option<MapItem> },
    /// Click with [`Tool::Add`]. A click on an existing item reports `Clicked` instead.
    AddRequested { pos: LatLon, modifiers: Modifiers },
    /// A drag was released: the dragged item first, then the rest of the selection if it moved along.
    ItemsMoved { moves: Vec<(MapItem, LatLon)> },
    /// A midpoint handle was dragged: insert a vertex behind `after`, a `FenceVertex` or `SurveyVertex`.
    VertexInserted { after: MapItem, pos: LatLon },
    FenceRadiusChanged { fence: usize, radius_m: f64 },
    /// `extend`: Ctrl was held, add to the selection.
    BoxSelected { bounds: Bounds, items: Vec<MapItem>, extend: bool },
    /// Following started, or ended because of a manual pan, a programmed view change or a removed vehicle.
    FollowChanged(Option<u32>),
    ViewChanged,
    /// `None` when the pointer left the map.
    PointerMoved(Option<LatLon>),
    TileStatusChanged(TileStatus),
    /// Click on a part of the attribution: open this address in a browser.
    AttributionActivated(String),
}

type Handler = Rc<dyn Fn(&MapView, &MapEvent)>;

/// Drawing layers, bottom to top. Each keeps its render node until its data or the view changes, so an update of the
/// vehicle position repaints only the area around the vehicle.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Layer {
    Tiles,
    Areas,
    Trails,
    TrailTails,
    Mission,
    Points,
    Traffic,
    Vehicles,
    Chrome,
}

const LAYERS: [Layer; 9] = [
    Layer::Tiles,
    Layer::Areas,
    Layer::Trails,
    Layer::TrailTails,
    Layer::Mission,
    Layer::Points,
    Layer::Traffic,
    Layer::Vehicles,
    Layer::Chrome,
];

#[derive(Clone, Copy)]
enum Anim {
    /// Pixels per second.
    Kinetic { vx: f64, vy: f64 },
    Zoom { target: f64, anchor: Px },
    Fly { path: FlyPath, elapsed: f64, duration: f64 },
    /// Moves to the followed vehicle.
    Glide,
}

enum Drag {
    Pressed { start: Px, item: Option<MapItem>, boxed: bool, pan_only: bool },
    Pan { last: Px, samples: Vec<(Instant, Px)> },
    Item { item: MapItem, preview: Box<Overlays>, to: LatLon },
    Box { start: Px, end: Px },
}

struct CachedTile {
    texture: gdk::Texture,
    fresh: bool,
}

/// Long trails need thousands of rectangles. They are drawn once into a texture that is larger than the view; panning
/// only moves it, and zooming scales it until the zoom rests.
struct TrailImage {
    texture: gdk::Texture,
    /// The view that it shows, including the margin.
    view: Viewport,
}

/// Trails with fewer segments are drawn directly.
const HEAVY_TRAIL_SEGMENTS: usize = 600;
const TRAIL_MARGIN_PX: f64 = 256.0;
const ZOOM_REST: Duration = Duration::from_millis(140);

struct Inner {
    engine: Option<Engine>,
    memory: Lru<TileKey, CachedTile>,
    source: Option<Arc<TileSource>>,
    serial: u32,
    scale: f64,
    status: TileStatus,

    view: Viewport,
    max_zoom: f64,
    pending_fit: Option<(Bounds, f64, f64)>,
    follow: Option<u32>,
    anim: Option<Anim>,
    last_tick_us: Option<i64>,
    animate: bool,

    overlays: Overlays,
    trails: Vec<(u32, Trail)>,
    trail_limit: usize,
    trail_image: Option<TrailImage>,
    trail_heavy: bool,
    /// The image on screen is scaled and has to be replaced when the zoom rests.
    trail_scaled: bool,
    zoomed_at: Option<Instant>,
    editable: Editable,
    tool: Tool,
    insets: Insets,

    painter: Painter,
    nodes: [Option<Option<gsk::RenderNode>>; LAYERS.len()],
    links: Vec<(PxRect, String)>,

    pointer: Option<Px>,
    drag: Option<Drag>,
    pinch: Option<(f64, Px)>,
    last_click: Option<(Instant, Px)>,

    // Effects to carry out when the borrow ends.
    events: Vec<MapEvent>,
    view_changed: bool,
    tiles_changed: bool,
    redraw: bool,
    more_tiles: bool,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            engine: None,
            memory: Lru::new(MapConfig::default().memory_bytes),
            source: None,
            serial: 0,
            scale: 1.0,
            status: TileStatus::default(),
            view: Viewport::new(LatLon::new(0.0, 0.0), 2.0, 0.0, 0.0),
            max_zoom: 22.0,
            pending_fit: None,
            follow: None,
            anim: None,
            last_tick_us: None,
            animate: true,
            overlays: Overlays::default(),
            trails: Vec::new(),
            trail_limit: DEFAULT_TRAIL_LIMIT,
            trail_image: None,
            trail_heavy: false,
            trail_scaled: false,
            zoomed_at: None,
            editable: Editable::default(),
            tool: Tool::Pan,
            insets: Insets::default(),
            painter: Painter::default(),
            nodes: Default::default(),
            links: Vec::new(),
            pointer: None,
            drag: None,
            pinch: None,
            last_click: None,
            events: Vec::new(),
            view_changed: false,
            tiles_changed: false,
            redraw: false,
            more_tiles: false,
        }
    }
}

impl Inner {
    fn dirty(&mut self, layer: Layer) {
        self.nodes[layer as usize] = None;
        self.redraw = true;
    }

    fn dirty_all(&mut self) {
        self.nodes = Default::default();
        self.redraw = true;
    }

    fn trails_changed(&mut self) {
        self.trail_image = None;
        self.dirty(Layer::Trails);
        self.dirty(Layer::TrailTails);
    }

    fn has_size(&self) -> bool {
        self.view.width > 0.0 && self.view.height > 0.0
    }

    fn set_view(&mut self, v: Viewport) {
        let v = if self.has_size() { v.clamped(self.max_zoom) } else { v };
        if v != self.view {
            if v.zoom != self.view.zoom {
                self.zoomed_at = Some(Instant::now());
            }
            self.view = v;
            self.view_changed = true;
            self.tiles_changed = true;
            self.dirty_all();
        }
    }

    /// Where the running animation ends. Tiles are requested for this view, not for the ones on the way.
    fn goal(&self) -> Viewport {
        let v = match self.anim {
            Some(Anim::Zoom { target, anchor }) => self.view.zoomed_about(target, anchor),
            Some(Anim::Fly { path, .. }) => path.at(1.0),
            _ => self.view,
        };
        v.clamped(self.max_zoom)
    }

    fn level(&self, zoom: f64, source: &TileSource) -> u8 {
        tile_level(zoom, source.tile_size().into(), source.sharp_scale(self.scale), &source.zooms())
    }

    fn request_tiles(&mut self) {
        self.tiles_changed = false;
        let (Some(source), true) = (self.source.clone(), self.has_size()) else { return };
        let goal = self.goal();
        let level = self.level(goal.zoom, &source);
        let ahead = source.may_load_ahead();
        let mut wants = Vec::new();
        let mut coarse = BTreeSet::new();
        for t in visible_tiles(&goal, level, if ahead { 128.0 } else { 0.0 }) {
            let key = TileKey { source: self.serial, id: t.id };
            let have = self.memory.get(&key).map(|t| t.fresh);
            if have != Some(true) {
                let have_stale = have.is_some();
                wants.push(Want { key, priority: t.distance, disk_only: false, have_stale });
            }
            if have.is_none() {
                coarse.extend(t.id.ancestor(3).filter(|a| a.z >= *source.zooms().start()));
            }
        }
        // A few coarse tiles first give a quick preview of the whole area.
        for id in coarse {
            let key = TileKey { source: self.serial, id };
            if self.memory.get(&key).is_none() {
                wants.push(Want { key, priority: -1.0, disk_only: !ahead, have_stale: false });
            }
        }
        if let Some(e) = &self.engine {
            e.request(wants);
        }
        self.update_status();
    }

    fn update_status(&mut self) {
        if let Some(s) = self.engine.as_ref().map(Engine::status) {
            if s != self.status {
                self.status = s.clone();
                self.events.push(MapEvent::TileStatusChanged(s));
            }
        }
    }

    fn collect_tiles(&mut self) {
        let Some(engine) = &self.engine else { return };
        let (items, more) = engine.collect(PIXELS_PER_FRAME);
        self.more_tiles = more;
        let mut show = false;
        for item in items {
            match item {
                Loaded::Texture { key, texture, fresh } => {
                    show |= key.source == self.serial;
                    let bytes = texture.width().max(0) as usize * texture.height().max(0) as usize * 4;
                    self.memory.insert(key, CachedTile { texture, fresh }, bytes);
                }
                Loaded::Confirmed(key) => {
                    if let Some(t) = self.memory.peek_mut(&key) {
                        t.fresh = true;
                    }
                }
            }
        }
        if show {
            self.dirty(Layer::Tiles);
        }
        self.update_status();
    }

    fn apply_source(&mut self) {
        let Some(source) = self.source.clone() else { return };
        if let Some(e) = &self.engine {
            self.serial = e.set_source(source.clone(), source.wants_hidpi_variant(self.scale));
        }
        let native = f64::from(*source.zooms().end()) + (f64::from(source.tile_size()) / 256.0).log2();
        self.max_zoom = (native + 3.0).min(24.0);
        let v = self.view;
        self.set_view(v);
        self.tiles_changed = true;
        self.dirty(Layer::Tiles);
        self.dirty(Layer::Chrome);
    }

    fn set_follow(&mut self, id: Option<u32>) {
        if self.follow != id {
            self.follow = id;
            if matches!(self.anim, Some(Anim::Glide)) || id.is_some() {
                self.anim = id.map(|_| Anim::Glide);
            }
            self.events.push(MapEvent::FollowChanged(id));
        }
    }

    fn followed(&self) -> Option<LatLon> {
        let id = self.follow?;
        self.overlays.vehicles.iter().find(|v| v.id == id).map(|v| v.pos).filter(LatLon::is_valid)
    }

    fn vehicles_changed(&mut self) {
        self.dirty(Layer::Vehicles);
        // Trails take the colour of their vehicle, but that hardly ever changes; see `set_vehicles`.
        if self.follow.is_some_and(|id| !self.overlays.vehicles.iter().any(|v| v.id == id)) {
            self.set_follow(None);
        }
        if let (Some(p), None, None) = (self.followed(), self.anim, &self.drag) {
            let mut v = self.view;
            v.center = p.to_world();
            self.set_view(v);
        }
    }

    fn colors_differ(&self, new: &[Vehicle]) -> bool {
        let old = &self.overlays.vehicles;
        new.len() != old.len() || new.iter().zip(old).any(|(a, b)| a.id != b.id || a.color != b.color)
    }

    fn overlay_changed(&mut self, layers: &[Layer]) {
        for l in layers {
            self.dirty(*l);
        }
        // Keep a running drag on top of the new data; give up if the item is gone.
        if let Some(Drag::Item { item, to, .. }) = self.drag {
            if self.overlays.position(item).is_some() {
                self.drag = Some(self.item_drag(item, to));
            } else {
                self.drag = None;
            }
        }
    }

    fn item_drag(&self, item: MapItem, to: LatLon) -> Drag {
        let mut preview = Box::new(self.overlays.clone());
        for (i, p) in self.overlays.drag_moves(item, to, &self.editable) {
            preview.apply_move(i, p);
        }
        Drag::Item { item, preview, to }
    }

    fn dirty_editable(&mut self) {
        for l in [Layer::Areas, Layer::Mission, Layer::Points] {
            self.dirty(l);
        }
    }

    fn anchor(&self, at: Option<Px>) -> Px {
        let center = Px::new(self.view.width / 2.0, self.view.height / 2.0);
        // While following, the vehicle stays in the centre.
        if self.follow.is_some() { center } else { at.unwrap_or(center) }
    }

    fn zoom_to(&mut self, target: f64, at: Option<Px>, smooth: bool) {
        let anchor = self.anchor(at);
        let target = target.clamp(self.view.min_zoom(), self.max_zoom.max(self.view.min_zoom()));
        if smooth && self.animate {
            self.anim = Some(Anim::Zoom { target, anchor });
            self.tiles_changed = true;
        } else {
            if !matches!(self.anim, Some(Anim::Glide)) {
                self.anim = None;
            }
            let v = self.view.zoomed_about(target, anchor);
            self.set_view(v);
        }
    }

    fn zoom_by(&mut self, delta: f64, at: Option<Px>, smooth: bool) {
        let base = match self.anim {
            Some(Anim::Zoom { target, .. }) if smooth => target,
            _ => self.view.zoom,
        };
        self.zoom_to(base + delta, at, smooth);
    }

    fn go_to(&mut self, target: Viewport) {
        self.set_follow(None);
        let target = target.clamped(self.max_zoom);
        if self.animate && self.has_size() {
            let path = FlyPath::new(self.view, target);
            if path.length > 1e-6 {
                self.anim = Some(Anim::Fly { path, elapsed: 0.0, duration: path.duration_s() });
                self.tiles_changed = true;
                return;
            }
        }
        self.anim = None;
        self.set_view(target);
    }

    fn manual_pan(&mut self, dx: f64, dy: f64) {
        self.set_follow(None);
        let v = self.view.panned(dx, dy);
        self.set_view(v);
    }

    /// Advances the animation. Returns whether it goes on.
    fn step(&mut self, now_us: i64) -> bool {
        let dt = self.last_tick_us.map_or(1.0 / 60.0, |t| (now_us - t) as f64 / 1e6).clamp(0.0, 0.1);
        self.last_tick_us = Some(now_us);
        let v = self.view;
        match self.anim {
            None => {}
            Some(Anim::Kinetic { vx, vy }) => {
                let k = (-dt * 4.5).exp();
                self.set_view(v.panned(vx * dt, vy * dt));
                let (vx, vy) = (vx * k, vy * k);
                self.anim = (vx.hypot(vy) > 12.0).then_some(Anim::Kinetic { vx, vy });
            }
            Some(Anim::Zoom { target, anchor }) => {
                let rest = target - v.zoom;
                if rest.abs() < 0.004 {
                    self.anim = None;
                    self.set_view(v.zoomed_about(target, anchor));
                } else {
                    self.set_view(v.zoomed_about(v.zoom + rest * (1.0 - (-dt * 16.0).exp()), anchor));
                }
            }
            Some(Anim::Fly { path, elapsed, duration }) => {
                let elapsed = elapsed + dt;
                let t = (elapsed / duration).min(1.0);
                // Smoothstep: starts and stops gently.
                let mut next = path.at(t * t * (3.0 - 2.0 * t));
                (next.width, next.height) = (v.width, v.height);
                self.set_view(next);
                self.anim = (t < 1.0).then_some(Anim::Fly { path, elapsed, duration });
            }
            Some(Anim::Glide) => match self.followed() {
                Some(p) => {
                    let target = p.to_world().nearest_to(v.center.x);
                    let (dx, dy) = (target.x - v.center.x, target.y - v.center.y);
                    let px = dx.hypot(dy) * v.world_px();
                    let far = px > 4.0 * v.width.max(v.height);
                    let k = if px < 1.0 || far || !self.animate { 1.0 } else { 1.0 - (-dt * 9.0).exp() };
                    if k == 1.0 {
                        self.anim = None;
                    }
                    let mut next = v;
                    next.center.x += dx * k;
                    next.center.y += dy * k;
                    self.set_view(next);
                }
                // No position yet: wait for the first one without spending frames.
                None => self.anim = None,
            },
        }
        if self.anim.is_none() {
            self.last_tick_us = None;
            // The tiles for the final view, in case the animation was cut short.
            self.tiles_changed = true;
        }
        if self.more_tiles {
            self.collect_tiles();
        }
        self.anim.is_some() || self.more_tiles
    }

    fn hit(&self, at: Px) -> Option<MapItem> {
        hit_test(&self.overlays, &self.editable, &self.view, at)
    }

    fn press(&mut self, at: Px, button: u32, m: Modifiers) {
        if !matches!(self.anim, Some(Anim::Glide)) {
            self.anim = None;
        }
        let primary = button != gdk::BUTTON_MIDDLE;
        let item = if primary { self.hit(at) } else { None };
        let boxed = primary && (m.shift || self.tool == Tool::BoxSelect);
        self.drag = Some(Drag::Pressed { start: at, item, boxed, pan_only: !primary });
    }

    fn drag_to(&mut self, at: Px) {
        if let Some(Drag::Pressed { start, item, boxed, .. }) = self.drag {
            if start.distance(at) < DRAG_THRESHOLD_PX {
                return;
            }
            let item = item.filter(|i| Overlays::is_draggable(*i, &self.editable) && !boxed);
            self.drag = Some(match item {
                Some(i) => self.item_drag(i, self.view.unproject(at)),
                None if boxed => Drag::Box { start, end: at },
                None => {
                    if matches!(self.anim, Some(Anim::Glide)) {
                        self.anim = None;
                    }
                    Drag::Pan { last: start, samples: Vec::new() }
                }
            });
        }
        match &mut self.drag {
            Some(Drag::Pan { last, samples }) => {
                let (dx, dy) = (at.x - last.x, at.y - last.y);
                *last = at;
                let now = Instant::now();
                samples.retain(|(t, _)| now.duration_since(*t) < Duration::from_millis(100));
                samples.push((now, at));
                self.manual_pan(dx, dy);
            }
            Some(Drag::Item { item, .. }) => {
                let item = *item;
                self.drag = Some(self.item_drag(item, self.view.unproject(at)));
                self.dirty_editable();
            }
            Some(Drag::Box { end, .. }) => {
                *end = at;
                self.redraw = true;
            }
            _ => {}
        }
    }

    fn cancel_drag(&mut self) {
        if matches!(self.drag.take(), Some(Drag::Item { .. } | Drag::Box { .. })) {
            self.dirty_editable();
        }
    }

    fn release(&mut self, at: Px, m: Modifiers) {
        self.drag_to(at);
        match self.drag.take() {
            Some(Drag::Pressed { start, item, pan_only: false, .. }) => self.click(start, item, m),
            Some(Drag::Pan { samples, .. }) if self.animate => {
                let now = Instant::now();
                let moving = samples.last().is_some_and(|(t, _)| now.duration_since(*t) < Duration::from_millis(45));
                if let (Some((t0, a)), Some((t1, b)), true) = (samples.first(), samples.last(), moving) {
                    let dt = t1.duration_since(*t0).as_secs_f64();
                    if dt > 0.008 {
                        let (vx, vy) = ((b.x - a.x) / dt, (b.y - a.y) / dt);
                        let speed = vx.hypot(vy);
                        if speed > 80.0 {
                            let k = (6000.0 / speed).min(1.0);
                            self.anim = Some(Anim::Kinetic { vx: vx * k, vy: vy * k });
                        }
                    }
                }
            }
            Some(Drag::Item { item, to, .. }) => {
                self.dirty_editable();
                self.events.push(match item {
                    MapItem::FenceMidpoint { fence, after } => {
                        MapEvent::VertexInserted { after: MapItem::FenceVertex { fence, vertex: after }, pos: to }
                    }
                    MapItem::SurveyMidpoint(i) => {
                        MapEvent::VertexInserted { after: MapItem::SurveyVertex(i), pos: to }
                    }
                    MapItem::FenceRadius(fence) => {
                        let center = self.overlays.position(MapItem::FenceCenter(fence)).unwrap_or(to);
                        MapEvent::FenceRadiusChanged { fence, radius_m: center.distance_m(to).max(1.0) }
                    }
                    _ => MapEvent::ItemsMoved { moves: self.overlays.drag_moves(item, to, &self.editable) },
                });
            }
            Some(Drag::Box { start, end }) => {
                self.redraw = true;
                let r = PxRect::from_points(start, end);
                let (nw, se) =
                    (self.view.unproject(Px::new(r.x0, r.y0)), self.view.unproject(Px::new(r.x1, r.y1)));
                self.events.push(MapEvent::BoxSelected {
                    bounds: Bounds::new(se.lat, nw.lon, nw.lat, se.lon),
                    items: items_in_rect(&self.overlays, &self.editable, &self.view, &r),
                    extend: m.ctrl,
                });
            }
            _ => {}
        }
    }

    fn click(&mut self, at: Px, item: Option<MapItem>, modifiers: Modifiers) {
        if let Some((_, url)) = self.links.iter().find(|(r, _)| r.contains(at)) {
            self.events.push(MapEvent::AttributionActivated(url.clone()));
            return;
        }
        let pos = self.view.unproject(at);
        // A handle between two vertices is not an item of the model: treat a plain click as one on the map.
        let item = item.filter(|i| !matches!(i, MapItem::FenceMidpoint { .. } | MapItem::SurveyMidpoint(_)));
        let blocks_add = item.is_some_and(|i| !matches!(i, MapItem::MissionLeg(_) | MapItem::Vehicle(_)));
        if self.tool == Tool::Add && !blocks_add {
            self.events.push(MapEvent::AddRequested { pos, modifiers });
            return;
        }
        let now = Instant::now();
        let double = self
            .last_click
            .take()
            .is_some_and(|(t, p)| now.duration_since(t) < Duration::from_millis(400) && p.distance(at) < 6.0);
        if double {
            match item {
                Some(item) => self.events.push(MapEvent::Activated { item, pos }),
                None => self.zoom_by(if modifiers.shift { -1.0 } else { 1.0 }, Some(at), true),
            }
        } else {
            self.last_click = Some((now, at));
            self.events.push(MapEvent::Clicked { pos, item, modifiers });
        }
    }

    fn cursor(&self) -> &'static str {
        match &self.drag {
            Some(Drag::Pan { .. } | Drag::Item { .. }) => return "grabbing",
            Some(Drag::Box { .. }) => return "crosshair",
            _ => {}
        }
        let Some(p) = self.pointer else { return "default" };
        if self.links.iter().any(|(r, _)| r.contains(p)) {
            return "pointer";
        }
        match (self.hit(p), self.tool) {
            (Some(i), _) if Overlays::is_draggable(i, &self.editable) => "grab",
            (Some(MapItem::MissionLeg(_)) | None, Tool::Add | Tool::BoxSelect) => "crosshair",
            (Some(_), _) => "pointer",
            (None, Tool::Pan) => "default",
        }
    }

    fn draw_tiles(&mut self, snap: &Snapshot) {
        let Some(source) = self.source.clone() else { return };
        self.memory.tick();
        let v = self.view;
        let level = self.level(v.zoom, &source);
        let first = *source.zooms().start();
        let key = |id: TileId| TileKey { source: self.serial, id };
        let tiles = visible_tiles(&v, level, 0.0);
        // Coarse levels first; finer ones cover them.
        let mut order: BTreeSet<(TileId, i32)> = BTreeSet::new();
        let mut finer: BTreeSet<(TileId, i32)> = BTreeSet::new();
        for t in &tiles {
            if self.memory.contains(&key(t.id)) {
                order.insert((t.id, t.wrap));
                continue;
            }
            let mut up = (1..=level.saturating_sub(first)).filter_map(|k| t.id.ancestor(k));
            order.extend(up.find(|a| self.memory.contains(&key(*a))).map(|a| (a, t.wrap)));
            for c in t.id.children() {
                if self.memory.contains(&key(c)) {
                    finer.insert((c, t.wrap));
                } else {
                    finer.extend(c.children().into_iter().filter(|g| self.memory.contains(&key(*g))).map(|g| (g, t.wrap)));
                }
            }
        }
        for (id, wrap) in order.into_iter().chain(finer) {
            let Some(tile) = self.memory.get(&TileKey { source: self.serial, id }) else { continue };
            let (x0, y0, x1, y1) = tile_rect(&v, id, wrap, self.scale);
            // Not `append_scaled_texture`: it goes through an intermediate image in logical pixels, which leaves seams
            // at half pixels on dense displays.
            snap.append_texture(&tile.texture, &rect(x0, y0, x1, y1));
        }
    }

    fn draw_trails(&mut self, pass: &Pass) {
        self.trail_scaled = false;
        let v = self.view;
        if !self.trail_heavy {
            let snap = Snapshot::new();
            let direct = Pass { widget: pass.widget, snap: &snap, view: v };
            let n = Painter::trails(&direct, &mut self.trails, &self.overlays.vehicles, false);
            self.trail_heavy = n > HEAVY_TRAIL_SEGMENTS;
            if !self.trail_heavy {
                if let Some(node) = snap.to_node() {
                    pass.snap.append_node(&node);
                }
                return;
            }
        }
        let zooming = self.zoomed_at.is_some_and(|t| t.elapsed() < ZOOM_REST);
        let place = |img: &TrailImage| {
            let k = (v.zoom - img.view.zoom).exp2();
            let c = v.world_to_px(img.view.center.nearest_to(v.center.x));
            let (w, h) = (img.view.width * k, img.view.height * k);
            let snap = |p: f64| if k == 1.0 { (p * self.scale).round() / self.scale } else { p };
            let (x, y) = (snap(c.x - w / 2.0), snap(c.y - h / 2.0));
            (k, PxRect { x0: x, y0: y, x1: x + w, y1: y + h })
        };
        let usable = self.trail_image.as_ref().map(place).filter(|(k, r)| {
            let covers = r.x0 <= 0.0 && r.y0 <= 0.0 && r.x1 >= v.width && r.y1 >= v.height;
            covers && (*k == 1.0 || (zooming && (0.6..1.7).contains(k)))
        });
        if usable.is_none() {
            let big = Viewport {
                width: v.width + 2.0 * TRAIL_MARGIN_PX,
                height: v.height + 2.0 * TRAIL_MARGIN_PX,
                ..v
            };
            let snap = Snapshot::new();
            snap.scale(self.scale as f32, self.scale as f32);
            let inner = Pass { widget: pass.widget, snap: &snap, view: big };
            let n = Painter::trails(&inner, &mut self.trails, &self.overlays.vehicles, false);
            self.trail_heavy = n > HEAVY_TRAIL_SEGMENTS / 2;
            let area = rect(0.0, 0.0, big.width * self.scale, big.height * self.scale);
            let renderer = pass.widget.native().and_then(|n| n.renderer());
            self.trail_image = snap
                .to_node()
                .zip(renderer)
                .map(|(node, r)| TrailImage { texture: r.render_texture(&node, Some(&area)), view: big });
        }
        if let Some(img) = &self.trail_image {
            let (k, r) = usable.unwrap_or_else(|| place(img));
            pass.snap.append_texture(&img.texture, &rect(r.x0, r.y0, r.x1, r.y1));
            self.trail_scaled = k != 1.0;
        }
    }

    fn draw(&mut self, widget: &gtk4::Widget, out: &Snapshot) {
        let view = self.view;
        out.append_color(&rgba(BG), &rect(0.0, 0.0, view.width, view.height));
        for layer in LAYERS {
            if self.nodes[layer as usize].is_none() {
                let snap = Snapshot::new();
                self.draw_layer(layer, &Pass { widget, snap: &snap, view });
                self.nodes[layer as usize] = Some(snap.to_node());
            }
            if let Some(Some(node)) = &self.nodes[layer as usize] {
                out.append_node(node);
            }
        }
        if let Some(Drag::Box { start, end }) = self.drag {
            self.painter.selection_box(&Pass { widget, snap: out, view }, &PxRect::from_points(start, end));
        }
    }

    fn draw_layer(&mut self, layer: Layer, pass: &Pass) {
        if layer == Layer::Tiles {
            self.draw_tiles(pass.snap);
            return;
        }
        if layer == Layer::Trails {
            self.draw_trails(pass);
            return;
        }
        // While an item is dragged, the editable layers show the preview.
        let shown = match &self.drag {
            Some(Drag::Item { preview, .. }) => preview,
            _ => &self.overlays,
        };
        let p = &mut self.painter;
        match layer {
            Layer::Tiles | Layer::Trails => {}
            Layer::Areas => {
                p.survey(pass, shown, &self.editable);
                p.fences(pass, shown, &self.editable);
            }
            Layer::TrailTails => {
                Painter::trails(pass, &mut self.trails, &self.overlays.vehicles, true);
            }
            Layer::Mission => p.mission(pass, shown),
            Layer::Points => p.points(pass, shown),
            Layer::Traffic => p.traffic(pass, &self.overlays),
            Layer::Vehicles => p.vehicles(pass, &self.overlays),
            Layer::Chrome => {
                let parts = self.source.as_ref().map(|s| s.attribution()).unwrap_or_default();
                self.links = p.chrome(pass, parts, self.insets);
            }
        }
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct MapView {
        pub(super) inner: RefCell<Inner>,
        pub(super) handlers: RefCell<Vec<Handler>>,
        pub(super) ticking: std::cell::Cell<bool>,
        /// A timer waits for the end of a zoom.
        pub(super) resting: std::cell::Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MapView {
        const NAME: &'static str = "TyphonMapView";
        type Type = super::MapView;
        type ParentType = gtk4::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("typhon-map");
        }
    }

    impl ObjectImpl for MapView {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_focusable(true);
            obj.set_hexpand(true);
            obj.set_vexpand(true);
            obj.set_overflow(gtk4::Overflow::Hidden);
            obj.update_property(&[gtk4::accessible::Property::Label("Map")]);
            obj.add_controllers();
        }
    }

    impl WidgetImpl for MapView {
        fn measure(&self, _: gtk4::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (160, 480, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            self.obj().update(|i| {
                let first = !i.has_size();
                let v = Viewport { width: width.into(), height: height.into(), ..i.view };
                i.set_view(v);
                if let Some((b, padding, max_zoom)) = i.pending_fit.take() {
                    let v = i.view.fitted(&b, padding, max_zoom.min(i.max_zoom));
                    i.set_view(v);
                }
                if first {
                    i.tiles_changed = true;
                }
            });
        }

        fn map(&self) {
            self.parent_map();
            let obj = self.obj();
            let animate = obj.settings().is_gtk_enable_animations();
            obj.update(|i| {
                i.animate = animate;
                i.collect_tiles();
            });
        }

        fn unmap(&self) {
            // Tick callbacks do not run while unmapped; finish what was running.
            self.obj().update(|i| {
                if i.anim.take().is_some() {
                    i.last_tick_us = None;
                }
                i.cancel_drag();
            });
            self.parent_unmap();
        }

        fn snapshot(&self, snapshot: &Snapshot) {
            let obj = self.obj();
            let scale = obj.native().and_then(|n| n.surface()).map_or(1.0, |s| s.scale());
            let mut inner = self.inner.borrow_mut();
            if (inner.scale - scale).abs() > 1e-6 {
                inner.scale = scale;
                drop(inner);
                // The view moved to another monitor: other tiles may fit better. Not during a snapshot.
                let weak = obj.downgrade();
                glib::idle_add_local_once(move || {
                    if let Some(o) = weak.upgrade() {
                        o.update(Inner::apply_source);
                    }
                });
                inner = self.inner.borrow_mut();
                inner.nodes = Default::default();
                inner.trail_image = None;
            }
            inner.draw(obj.upcast_ref(), snapshot);
            if inner.trail_scaled && !self.resting.replace(true) {
                let weak = obj.downgrade();
                glib::timeout_add_local(ZOOM_REST, move || {
                    let Some(o) = weak.upgrade() else { return glib::ControlFlow::Break };
                    if o.imp().inner.borrow().zoomed_at.is_some_and(|t| t.elapsed() < ZOOM_REST) {
                        return glib::ControlFlow::Continue;
                    }
                    o.imp().resting.set(false);
                    o.update(|i| {
                        if i.trail_scaled {
                            i.dirty(Layer::Trails);
                        }
                    });
                    glib::ControlFlow::Break
                });
            }
        }
    }
}

glib::wrapper! {
    /// A slippy map. See the crate documentation.
    pub struct MapView(ObjectSubclass<imp::MapView>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl Default for MapView {
    fn default() -> Self {
        Self::new()
    }
}

fn modifiers(state: gdk::ModifierType) -> Modifiers {
    Modifiers {
        shift: state.contains(gdk::ModifierType::SHIFT_MASK),
        ctrl: state.contains(gdk::ModifierType::CONTROL_MASK),
        alt: state.contains(gdk::ModifierType::ALT_MASK),
    }
}

/// # Creation and events
impl MapView {
    pub fn new() -> Self {
        Self::with_config(MapConfig::default())
    }

    /// Creates the widget and its worker threads. They end when the widget is dropped.
    pub fn with_config(config: MapConfig) -> Self {
        let obj: Self = glib::Object::new();
        let weak = glib::SendWeakRef::from(obj.downgrade());
        let engine = Engine::new(config.cache_dir, &config.user_agent, move || {
            let weak = weak.clone();
            glib::MainContext::default().invoke(move || {
                if let Some(o) = weak.upgrade() {
                    o.update(Inner::collect_tiles);
                }
            });
        });
        if let Some(max) = config.disk_bytes {
            engine.prune(max);
        }
        obj.update(|i| {
            i.memory.set_limit(config.memory_bytes);
            i.engine = Some(engine);
        });
        obj
    }

    /// Adds a handler for everything that the map reports.
    pub fn connect_event(&self, f: impl Fn(&MapView, &MapEvent) + 'static) {
        self.imp().handlers.borrow_mut().push(Rc::new(f));
    }

    /// Changes the state, then redraws, requests tiles, starts animations and reports events as needed. Handlers run
    /// after the borrow has ended, so they may call back into the map.
    fn update<R>(&self, f: impl FnOnce(&mut Inner) -> R) -> R {
        let mut inner = self.imp().inner.borrow_mut();
        let result = f(&mut inner);
        self.settle(inner);
        result
    }

    fn settle(&self, mut inner: RefMut<'_, Inner>) {
        let imp = self.imp();
        if inner.tiles_changed {
            inner.request_tiles();
        }
        let mut events = std::mem::take(&mut inner.events);
        if std::mem::take(&mut inner.view_changed) {
            events.push(MapEvent::ViewChanged);
        }
        let redraw = std::mem::take(&mut inner.redraw);
        let animated = inner.anim.is_some() || inner.more_tiles;
        drop(inner);
        if redraw {
            self.queue_draw();
        }
        if animated && !imp.ticking.replace(true) {
            self.add_tick_callback(|map, clock| {
                let go_on = map.update(|i| i.step(clock.frame_time()));
                if go_on {
                    glib::ControlFlow::Continue
                } else {
                    map.imp().ticking.set(false);
                    glib::ControlFlow::Break
                }
            });
        }
        if !events.is_empty() {
            let handlers = imp.handlers.borrow().clone();
            for e in &events {
                for h in &handlers {
                    h(self, e);
                }
            }
        }
    }

    fn refresh_cursor(&self) {
        let name = self.imp().inner.borrow().cursor();
        if self.cursor().and_then(|c| c.name()).as_deref() != Some(name) {
            self.set_cursor_from_name(Some(name));
        }
    }

    fn add_controllers(&self) {
        let drag = gtk4::GestureDrag::new();
        drag.set_button(0);
        let this = self.downgrade();
        drag.connect_drag_begin(move |g, x, y| {
            let Some(map) = this.upgrade() else { return };
            let button = g.current_button();
            if button == gdk::BUTTON_SECONDARY || button > 3 {
                g.set_state(gtk4::EventSequenceState::Denied);
                return;
            }
            map.grab_focus();
            let m = modifiers(g.current_event_state());
            map.update(|i| i.press(Px::new(x, y), button, m));
        });
        let this = self.downgrade();
        drag.connect_drag_update(move |g, dx, dy| {
            if let (Some(map), Some((x, y))) = (this.upgrade(), g.start_point()) {
                map.update(|i| i.drag_to(Px::new(x + dx, y + dy)));
                map.refresh_cursor();
            }
        });
        let this = self.downgrade();
        drag.connect_drag_end(move |g, dx, dy| {
            if let (Some(map), Some((x, y))) = (this.upgrade(), g.start_point()) {
                let m = modifiers(g.current_event_state());
                map.update(|i| i.release(Px::new(x + dx, y + dy), m));
                map.refresh_cursor();
            }
        });
        let this = self.downgrade();
        drag.connect_cancel(move |_, _| {
            if let Some(map) = this.upgrade() {
                map.update(Inner::cancel_drag);
            }
        });
        self.add_controller(drag);

        let secondary = gtk4::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        let this = self.downgrade();
        secondary.connect_pressed(move |_, _, x, y| {
            if let Some(map) = this.upgrade() {
                map.grab_focus();
                map.secondary(Px::new(x, y));
            }
        });
        self.add_controller(secondary);

        let hold = gtk4::GestureLongPress::builder().touch_only(true).build();
        let this = self.downgrade();
        hold.connect_pressed(move |_, x, y| {
            if let Some(map) = this.upgrade() {
                // The finger is still down: its release must not count as a click.
                map.update(|i| i.drag = None);
                map.secondary(Px::new(x, y));
            }
        });
        self.add_controller(hold);

        let motion = gtk4::EventControllerMotion::new();
        let this = self.downgrade();
        let moved = move |x: f64, y: f64| {
            let Some(map) = this.upgrade() else { return };
            map.update(|i| {
                let p = Px::new(x, y);
                if i.pointer != Some(p) {
                    i.pointer = Some(p);
                    i.events.push(MapEvent::PointerMoved(Some(i.view.unproject(p))));
                }
            });
            map.refresh_cursor();
        };
        let entered = moved.clone();
        motion.connect_enter(move |_, x, y| entered(x, y));
        motion.connect_motion(move |_, x, y| moved(x, y));
        let this = self.downgrade();
        motion.connect_leave(move |_| {
            if let Some(map) = this.upgrade() {
                map.update(|i| {
                    i.pointer = None;
                    i.events.push(MapEvent::PointerMoved(None));
                });
            }
        });
        self.add_controller(motion);

        let scroll = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::VERTICAL);
        let this = self.downgrade();
        scroll.connect_scroll(move |c, _, dy| {
            let Some(map) = this.upgrade() else { return glib::Propagation::Proceed };
            let touchpad = c.unit() == gdk::ScrollUnit::Surface;
            map.update(|i| {
                let at = i.pointer;
                if touchpad {
                    i.zoom_by(-dy * 0.0075, at, false);
                } else {
                    i.zoom_by(-dy * 0.5, at, true);
                }
            });
            glib::Propagation::Stop
        });
        self.add_controller(scroll);

        let pinch = gtk4::GestureZoom::new();
        let this = self.downgrade();
        pinch.connect_begin(move |g, _| {
            if let Some(map) = this.upgrade() {
                let c = g.bounding_box_center().map(|(x, y)| Px::new(x, y));
                map.update(|i| {
                    i.cancel_drag();
                    i.anim = None;
                    i.pinch = Some((i.view.zoom, i.anchor(c)));
                });
            }
        });
        let this = self.downgrade();
        pinch.connect_scale_changed(move |g, factor| {
            if let Some(map) = this.upgrade() {
                let c = g.bounding_box_center().map(|(x, y)| Px::new(x, y));
                map.update(|i| {
                    let (Some((zoom, last)), true) = (i.pinch, factor > 0.0) else { return };
                    let at = i.anchor(c);
                    if i.follow.is_none() {
                        let v = i.view.panned(at.x - last.x, at.y - last.y);
                        i.set_view(v);
                    }
                    i.pinch = Some((zoom, at));
                    i.zoom_to(zoom + factor.log2(), Some(at), false);
                });
            }
        });
        let this = self.downgrade();
        pinch.connect_end(move |_, _| {
            if let Some(map) = this.upgrade() {
                map.update(|i| i.pinch = None);
            }
        });
        self.add_controller(pinch);

        let keys = gtk4::EventControllerKey::new();
        let this = self.downgrade();
        keys.connect_key_pressed(move |_, key, _, state| {
            let Some(map) = this.upgrade() else { return glib::Propagation::Proceed };
            if state.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK) {
                return glib::Propagation::Proceed;
            }
            let step = if state.contains(gdk::ModifierType::SHIFT_MASK) { 240.0 } else { 80.0 };
            use gdk::Key;
            let used = map.update(|i| {
                let mut pan = |dx: f64, dy: f64| {
                    i.anim = None;
                    i.manual_pan(dx, dy);
                };
                match key {
                    Key::Left | Key::KP_Left => pan(step, 0.0),
                    Key::Right | Key::KP_Right => pan(-step, 0.0),
                    Key::Up | Key::KP_Up => pan(0.0, step),
                    Key::Down | Key::KP_Down => pan(0.0, -step),
                    Key::plus | Key::equal | Key::KP_Add => i.zoom_by(1.0, None, true),
                    Key::minus | Key::underscore | Key::KP_Subtract => i.zoom_by(-1.0, None, true),
                    Key::Escape if i.drag.is_some() => i.cancel_drag(),
                    _ => return false,
                }
                true
            });
            if used { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        self.add_controller(keys);
    }

    fn secondary(&self, at: Px) {
        self.update(|i| {
            let (pos, item) = (i.view.unproject(at), i.hit(at));
            i.events.push(MapEvent::SecondaryClicked { pos, at, item });
        });
    }
}

/// # Tiles
impl MapView {
    pub fn set_source(&self, source: TileSource) {
        self.update(|i| {
            if i.source.as_deref() != Some(&source) {
                i.source = Some(Arc::new(source));
                i.apply_source();
            }
        });
    }

    pub fn source(&self) -> Option<Arc<TileSource>> {
        self.imp().inner.borrow().source.clone()
    }

    /// Offline: only the disk cache is used, tiles of any age.
    pub fn set_offline(&self, offline: bool) {
        self.update(|i| {
            if let Some(e) = &i.engine {
                e.set_offline(offline);
            }
            i.tiles_changed = true;
            i.update_status();
        });
    }

    pub fn set_user_agent(&self, user_agent: &str) {
        if let Some(e) = &self.imp().inner.borrow().engine {
            e.set_user_agent(user_agent);
        }
    }

    pub fn set_memory_limit(&self, bytes: usize) {
        self.update(|i| i.memory.set_limit(bytes));
    }

    /// Bytes of decoded tiles in memory.
    pub fn memory_used(&self) -> usize {
        self.imp().inner.borrow().memory.bytes()
    }

    pub fn tile_status(&self) -> TileStatus {
        self.imp().inner.borrow().status.clone()
    }

    /// Downloads an area into the disk cache, if the current source allows it. Returns the number of tiles.
    /// `progress` runs on the main thread; its last call has `finished` set. Set `cancel` to stop.
    pub fn prefetch(
        &self,
        bounds: Bounds,
        zooms: RangeInclusive<u8>,
        mut progress: impl FnMut(PrefetchProgress) + 'static,
        cancel: Arc<AtomicBool>,
    ) -> Result<u64, PrefetchError> {
        let latest: Arc<Mutex<Option<PrefetchProgress>>> = Arc::default();
        let writer = latest.clone();
        let report = move |p: PrefetchProgress| {
            let mut slot = writer.lock().unwrap_or_else(PoisonError::into_inner);
            // Reports of parallel workers may arrive out of order.
            if slot.is_none_or(|old| p.finished || p.done >= old.done) {
                *slot = Some(p);
            }
        };
        let total = {
            let inner = self.imp().inner.borrow();
            let (Some(engine), Some(source)) = (&inner.engine, &inner.source) else {
                return Err(PrefetchError::NoSource);
            };
            let hidpi = source.wants_hidpi_variant(inner.scale);
            engine.prefetch(source.clone(), hidpi, bounds, zooms, report, cancel)?
        };
        glib::timeout_add_local(Duration::from_millis(100), move || {
            let p = latest.lock().unwrap_or_else(PoisonError::into_inner).take();
            if let Some(p) = p {
                progress(p);
                if p.finished {
                    return glib::ControlFlow::Break;
                }
            }
            glib::ControlFlow::Continue
        });
        Ok(total)
    }
}

/// # View
impl MapView {
    pub fn viewport(&self) -> Viewport {
        self.imp().inner.borrow().view
    }

    pub fn center(&self) -> LatLon {
        self.viewport().center.to_latlon()
    }

    pub fn zoom(&self) -> f64 {
        self.viewport().zoom
    }

    pub fn visible_bounds(&self) -> Bounds {
        self.viewport().bounds()
    }

    /// Jumps without animation. Ends following.
    pub fn set_view(&self, center: LatLon, zoom: f64) {
        if !center.is_valid() || !zoom.is_finite() {
            return;
        }
        self.update(|i| {
            i.set_follow(None);
            i.anim = None;
            i.pending_fit = None;
            let v = Viewport { center: center.to_world(), zoom, ..i.view };
            i.set_view(v);
        });
    }

    /// Animated change of zoom about the centre.
    pub fn zoom_by(&self, delta: f64) {
        self.update(|i| i.zoom_by(delta, None, true));
    }

    /// Animated flight to a position. `None` keeps the zoom. Ends following.
    pub fn fly_to(&self, center: LatLon, zoom: Option<f64>) {
        if !center.is_valid() || !zoom.is_none_or(f64::is_finite) {
            return;
        }
        self.update(|i| {
            let v = Viewport { center: center.to_world(), zoom: zoom.unwrap_or(i.view.zoom), ..i.view };
            i.go_to(v);
        });
    }

    /// Shows all of `bounds` with `padding` pixels around it, not closer than `max_zoom`. Works before the widget has
    /// a size, too.
    pub fn fit_bounds(&self, bounds: Bounds, padding: f64, max_zoom: f64) {
        self.update(|i| {
            if i.has_size() {
                let v = i.view.fitted(&bounds, padding, max_zoom.min(i.max_zoom));
                i.go_to(v);
            } else {
                i.pending_fit = Some((bounds, padding, max_zoom));
            }
        });
    }

    /// Fits everything that has a position (vehicles, mission, fences and so on). Returns whether there is anything.
    pub fn fit_all(&self) -> bool {
        let bounds = Bounds::from_points(self.imp().inner.borrow().overlays.positions());
        if let Some(b) = bounds {
            self.fit_bounds(b, 56.0, 18.0);
        }
        bounds.is_some()
    }

    /// Keeps a vehicle in the centre until the user pans.
    pub fn set_follow(&self, vehicle: Option<u32>) {
        self.update(|i| i.set_follow(vehicle));
    }

    pub fn follow(&self) -> Option<u32> {
        self.imp().inner.borrow().follow
    }

    pub fn set_insets(&self, insets: Insets) {
        self.update(|i| {
            if i.insets != insets {
                i.insets = insets;
                i.dirty(Layer::Chrome);
            }
        });
    }
}

/// # Overlays
///
/// Setting equal data costs nothing: the map redraws only when something changed.
impl MapView {
    pub fn set_vehicles(&self, vehicles: Vec<Vehicle>) {
        self.update(|i| {
            if i.overlays.vehicles != vehicles {
                if i.colors_differ(&vehicles) {
                    i.trails_changed();
                }
                i.overlays.vehicles = vehicles;
                i.vehicles_changed();
            }
        });
    }

    /// Adds or replaces one vehicle, by its id.
    pub fn update_vehicle(&self, vehicle: Vehicle) {
        self.update(|i| {
            match i.overlays.vehicles.iter_mut().find(|v| v.id == vehicle.id) {
                Some(v) if *v == vehicle => return,
                Some(v) => {
                    let recolored = v.color != vehicle.color;
                    *v = vehicle;
                    if recolored {
                        i.trails_changed();
                    }
                }
                None => {
                    i.overlays.vehicles.push(vehicle);
                    i.trails_changed();
                }
            }
            i.vehicles_changed();
        });
    }

    pub fn remove_vehicle(&self, id: u32) {
        self.update(|i| {
            i.overlays.vehicles.retain(|v| v.id != id);
            i.vehicles_changed();
        });
    }

    /// Appends to the breadcrumb trail of a vehicle.
    pub fn push_trail(&self, vehicle: u32, pos: LatLon) {
        self.update(|i| {
            let limit = i.trail_limit;
            let at = i.trails.iter().position(|(id, _)| *id == vehicle).unwrap_or_else(|| {
                i.trails.push((vehicle, Trail::new(limit)));
                i.trails.len() - 1
            });
            if let Some(completed) = i.trails[at].1.push(pos) {
                i.dirty(Layer::TrailTails);
                if completed {
                    i.trails_changed();
                }
            }
        });
    }

    /// Replaces a whole trail.
    pub fn set_trail(&self, vehicle: u32, points: &[LatLon]) {
        self.update(|i| {
            let mut t = Trail::new(i.trail_limit);
            for p in points {
                t.push(*p);
            }
            i.trails.retain(|(id, _)| *id != vehicle);
            i.trails.push((vehicle, t));
            i.trails_changed();
        });
    }

    pub fn clear_trail(&self, vehicle: u32) {
        self.update(|i| {
            i.trails.retain(|(id, _)| *id != vehicle);
            i.trails_changed();
        });
    }

    /// Points kept per vehicle (default 50 000). The oldest go first.
    pub fn set_trail_limit(&self, points: usize) {
        self.update(|i| {
            i.trail_limit = points;
            i.trails.iter_mut().for_each(|(_, t)| t.set_limit(points));
            i.trails_changed();
        });
    }

    fn set_overlay<T: PartialEq>(&self, value: T, layers: &[Layer], slot: impl FnOnce(&mut Overlays) -> &mut T) {
        self.update(|i| {
            let slot = slot(&mut i.overlays);
            if *slot != value {
                *slot = value;
                i.overlay_changed(layers);
            }
        });
    }

    pub fn set_home(&self, home: Option<LatLon>) {
        self.set_overlay(home, &[Layer::Points, Layer::Mission], |o| &mut o.home);
    }

    pub fn set_guided_target(&self, target: Option<LatLon>) {
        self.set_overlay(target, &[Layer::Points], |o| &mut o.guided);
    }

    pub fn set_mission(&self, mission: Mission) {
        self.set_overlay(mission, &[Layer::Mission], |o| &mut o.mission);
    }

    /// Index into the waypoint list, not the mission sequence number.
    pub fn set_current_waypoint(&self, index: Option<usize>) {
        self.set_overlay(index, &[Layer::Mission], |o| &mut o.mission.current);
    }

    pub fn set_fences(&self, fences: Vec<Fence>) {
        self.set_overlay(fences, &[Layer::Areas], |o| &mut o.fences);
    }

    pub fn set_rally_points(&self, rally: Vec<RallyPoint>) {
        self.set_overlay(rally, &[Layer::Points], |o| &mut o.rally);
    }

    pub fn set_survey(&self, survey: Option<Survey>) {
        self.set_overlay(survey, &[Layer::Areas], |o| &mut o.survey);
    }

    pub fn set_traffic(&self, traffic: Vec<Traffic>) {
        self.set_overlay(traffic, &[Layer::Traffic], |o| &mut o.traffic);
    }

    /// The measuring line, with its length and the bearing of the last leg.
    pub fn set_measure(&self, points: Vec<LatLon>) {
        self.set_overlay(points, &[Layer::Points], |o| &mut o.measure);
    }

    pub fn set_user_points(&self, points: Vec<UserPoint>) {
        self.set_overlay(points, &[Layer::Points], |o| &mut o.points);
    }

    /// A copy of what is shown, without trails and drag preview.
    pub fn overlays(&self) -> Overlays {
        self.imp().inner.borrow().overlays.clone()
    }
}

/// # Editing
impl MapView {
    /// Chooses which layers can be dragged and show handles.
    pub fn set_editable(&self, editable: Editable) {
        self.update(|i| {
            if i.editable != editable {
                i.editable = editable;
                i.cancel_drag();
                i.dirty(Layer::Areas);
            }
        });
    }

    pub fn editable(&self) -> Editable {
        self.imp().inner.borrow().editable
    }

    pub fn set_tool(&self, tool: Tool) {
        self.update(|i| i.tool = tool);
        self.refresh_cursor();
    }

    pub fn tool(&self) -> Tool {
        self.imp().inner.borrow().tool
    }

    /// The item at a widget position.
    pub fn item_at(&self, at: Px) -> Option<MapItem> {
        self.imp().inner.borrow().hit(at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: LatLon = LatLon::new(-35.363, 149.165);
    const NONE: Modifiers = Modifiers { shift: false, ctrl: false, alt: false };

    /// The state machine works without a display.
    fn state() -> Inner {
        let mut i = Inner { view: Viewport::new(HOME, 16.0, 1000.0, 800.0), ..Default::default() };
        i.overlays.vehicles.push(Vehicle::new(1, HOME.offset(0.0, 100.0), VehicleKind::Copter));
        i.overlays.mission.waypoints = vec![Waypoint::new(HOME.offset(90.0, 300.0), "1")];
        i.editable.mission = true;
        i
    }

    #[test]
    fn manual_pan_ends_following() {
        let mut i = state();
        i.set_follow(Some(1));
        i.anim = None;
        i.vehicles_changed();
        assert!(i.view.center.to_latlon().distance_m(HOME.offset(0.0, 100.0)) < 0.01);
        // Zooming keeps it.
        i.zoom_by(1.0, Some(Px::new(10.0, 10.0)), false);
        assert!(i.follow == Some(1) && i.view.center.to_latlon().distance_m(HOME.offset(0.0, 100.0)) < 0.01);
        i.press(Px::new(300.0, 700.0), 1, NONE);
        i.drag_to(Px::new(302.0, 700.0));
        assert_eq!(i.follow, Some(1));
        i.drag_to(Px::new(340.0, 700.0));
        assert_eq!(i.follow, None);
        assert!(i.events.contains(&MapEvent::FollowChanged(None)));
    }

    #[test]
    fn dragging_a_waypoint_previews_and_reports_once() {
        let mut i = state();
        let start = i.view.project(i.overlays.mission.waypoints[0].pos);
        let end = Px::new(start.x + 60.0, start.y - 30.0);
        i.press(start, 1, NONE);
        i.drag_to(end);
        let Some(Drag::Item { preview, .. }) = &i.drag else { panic!() };
        assert!(i.view.project(preview.mission.waypoints[0].pos).distance(end) < 0.01);
        assert_eq!(i.overlays, state().overlays);
        assert!(i.events.is_empty());
        i.release(end, NONE);
        let [MapEvent::ItemsMoved { moves }] = &i.events[..] else { panic!("{:?}", i.events) };
        assert!(moves.len() == 1 && moves[0].0 == MapItem::Waypoint(0));
        assert_eq!(i.overlays, state().overlays);
    }

    #[test]
    fn clicks_and_tools() {
        let mut i = state();
        let wp = i.view.project(i.overlays.mission.waypoints[0].pos);
        let click = |i: &mut Inner, p| {
            i.press(p, 1, NONE);
            i.release(p, NONE);
            std::mem::take(&mut i.events)
        };
        assert!(matches!(click(&mut i, wp)[..], [MapEvent::Clicked { item: Some(MapItem::Waypoint(0)), .. }]));
        assert!(matches!(click(&mut i, wp)[..], [MapEvent::Activated { item: MapItem::Waypoint(0), .. }]));
        let empty = Px::new(100.0, 700.0);
        assert!(matches!(click(&mut i, empty)[..], [MapEvent::Clicked { item: None, .. }]));
        assert!(click(&mut i, empty).is_empty() && matches!(i.anim, Some(Anim::Zoom { .. })));
        i.tool = Tool::Add;
        assert!(matches!(click(&mut i, empty)[..], [MapEvent::AddRequested { .. }]));
        assert!(matches!(click(&mut i, wp)[..], [MapEvent::Clicked { .. }]));
        i.tool = Tool::BoxSelect;
        i.press(Px::new(wp.x - 50.0, wp.y - 50.0), 1, NONE);
        i.release(Px::new(wp.x + 50.0, wp.y + 50.0), NONE);
        let [MapEvent::BoxSelected { items, .. }] = &i.events[..] else { panic!() };
        assert_eq!(items[..], [MapItem::Waypoint(0)]);
    }

    #[test]
    fn removed_item_ends_its_drag() {
        let mut i = state();
        let start = i.view.project(i.overlays.mission.waypoints[0].pos);
        i.press(start, 1, NONE);
        i.drag_to(Px::new(start.x + 50.0, start.y));
        i.overlays.mission.waypoints.clear();
        i.overlay_changed(&[Layer::Mission]);
        i.release(Px::new(start.x + 60.0, start.y), NONE);
        assert!(i.events.is_empty());
    }

    #[test]
    fn animations_reach_their_goal() {
        let mut i = state();
        i.go_to(Viewport::new(LatLon::new(28.7, 77.1), 14.0, 1000.0, 800.0));
        let mut t = 0;
        let mut steps = 0;
        while i.step(t) {
            t += 16_667;
            steps += 1;
            assert!(steps < 1000);
        }
        assert!(i.view.center.to_latlon().distance_m(LatLon::new(28.7, 77.1)) < 1.0 && i.view.zoom == 14.0);
        i.anim = Some(Anim::Kinetic { vx: 2000.0, vy: 0.0 });
        steps = 0;
        while i.step(t) {
            t += 16_667;
            steps += 1;
            assert!(steps < 1000);
        }
        i.zoom_by(1.0, None, true);
        i.zoom_by(1.0, None, true);
        while i.step(t) {
            t += 16_667;
        }
        assert!((i.view.zoom - 16.0).abs() < 1e-9);
    }
}
