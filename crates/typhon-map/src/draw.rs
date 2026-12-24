//! Drawing of overlays into a `GtkSnapshot`. Symbols and labels are recorded once as render nodes and reused.

use crate::geo::{format_distance, scale_bar, LatLon, Px, PxRect, Viewport};
use crate::geom::{clip_polygon, clip_segment, dash_polyline, Trail};
use crate::hit::{midpoint_handles, path_indices};
use crate::overlay::*;
use crate::source::Attribution;
use gtk4::{cairo, gdk, glib, graphene, gsk, pango, prelude::*, Snapshot};
use std::collections::HashMap;

pub(crate) fn rgba(c: Color) -> gdk::RGBA {
    gdk::RGBA::new(c.r, c.g, c.b, c.a)
}

fn pt(p: Px) -> graphene::Point {
    graphene::Point::new(p.x as f32, p.y as f32)
}

pub(crate) fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> graphene::Rect {
    graphene::Rect::new(x0 as f32, y0 as f32, (x1 - x0) as f32, (y1 - y0) as f32)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum MarkShape {
    /// Numbered waypoint.
    Disc,
    Square,
    Dot,
    Home,
    Guided,
    Handle,
    MidHandle,
    Arrow,
    Pin,
    Traffic,
    TrafficNoHeading,
    Vehicle(VehicleKind),
    VehicleNoHeading,
    Halo,
}

impl MarkShape {
    /// Shapes made of paths are turned into textures; the others consist of rounded rectangles, which are cheap.
    fn uses_paths(self) -> bool {
        !matches!(self, Self::Disc | Self::Square | Self::Dot | Self::Handle | Self::MidHandle | Self::Halo)
    }
}

/// Draws a small symbol once into a texture of twice the display density, so that it stays sharp when rotated.
fn rasterise(node: &gsk::RenderNode, widget: &gtk4::Widget) -> Option<gsk::RenderNode> {
    let b = node.bounds();
    let scale = f64::from(widget.scale_factor().clamp(1, 4)) * 2.0;
    let (x0, y0) = (f64::from(b.x()).floor() - 1.0, f64::from(b.y()).floor() - 1.0);
    let (x1, y1) = (f64::from(b.x() + b.width()).ceil() + 1.0, f64::from(b.y() + b.height()).ceil() + 1.0);
    let (w, h) = (((x1 - x0) * scale) as i32, ((y1 - y0) * scale) as i32);
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, w, h).ok()?;
    {
        let cr = cairo::Context::new(&surface).ok()?;
        cr.scale(scale, scale);
        cr.translate(-x0, -y0);
        node.draw(&cr);
    }
    surface.flush();
    let stride = surface.stride();
    let data = surface.data().ok()?.to_vec();
    // Cairo stores native-endian ARGB words.
    let format = if cfg!(target_endian = "little") {
        gdk::MemoryFormat::B8g8r8a8Premultiplied
    } else {
        gdk::MemoryFormat::A8r8g8b8Premultiplied
    };
    let texture = gdk::MemoryTexture::new(w, h, format, &glib::Bytes::from_owned(data), stride as usize);
    let s = Snapshot::new();
    s.append_texture(&texture, &rect(x0, y0, x1, y1));
    s.to_node()
}

/// Colours as bits, so that they can be part of a cache key.
fn bits(c: Color) -> [u8; 4] {
    [c.r, c.g, c.b, c.a].map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct TextKey {
    text: String,
    size: u8,
    bold: bool,
    color: [u8; 4],
}

const CASING: f64 = 2.4;

type Text = (Option<gsk::RenderNode>, f64, f64);

/// Shared state for drawing: caches of labels and symbols.
#[derive(Default)]
pub(crate) struct Painter {
    texts: HashMap<TextKey, Text>,
    marks: HashMap<(MarkShape, [u8; 4]), Option<gsk::RenderNode>>,
}

/// What one drawing pass needs.
pub(crate) struct Pass<'a> {
    pub widget: &'a gtk4::Widget,
    pub snap: &'a Snapshot,
    pub view: Viewport,
}

impl Pass<'_> {
    fn clip(&self) -> PxRect {
        self.view.rect().grown(12.0)
    }

    fn visible(&self, p: Px, margin: f64) -> bool {
        self.view.rect().grown(margin).contains(p)
    }

    fn node_at(&self, node: &gsk::RenderNode, at: Px, rotate_deg: f64) {
        self.snap.save();
        self.snap.translate(&pt(at));
        if rotate_deg != 0.0 {
            self.snap.rotate(rotate_deg as f32);
        }
        self.snap.append_node(node);
        self.snap.restore();
    }

    fn disc(&self, at: Px, r: f64, color: Color) {
        rounded(self.snap, rect(at.x - r, at.y - r, at.x + r, at.y + r), r, color);
    }

    /// A line of quads instead of a stroked `GskPath`: GSK rasterises paths on the CPU over their whole bounds, which
    /// takes tens of milliseconds for lines across a large window, while plain rectangles are drawn by the GPU.
    fn segment(&self, a: Px, b: Px, width: f64, cap: f64, color: &gdk::RGBA) {
        let len = a.distance(b);
        let h = width / 2.0;
        if (a.y - b.y).abs() < 0.01 {
            let (x0, x1) = (a.x.min(b.x), a.x.max(b.x));
            self.snap.append_color(color, &rect(x0 - cap, a.y - h, x1 + cap, a.y + h));
        } else if (a.x - b.x).abs() < 0.01 {
            let (y0, y1) = (a.y.min(b.y), a.y.max(b.y));
            self.snap.append_color(color, &rect(a.x - h, y0 - cap, a.x + h, y1 + cap));
        } else {
            self.snap.save();
            self.snap.translate(&pt(a));
            self.snap.rotate((b.y - a.y).atan2(b.x - a.x).to_degrees() as f32);
            self.snap.append_color(color, &rect(-cap, -h, len + cap, h));
            self.snap.restore();
        }
    }

    fn solid(&self, points: &[Px], width: f64, color: Color) {
        let (clip, c) = (self.clip(), rgba(color));
        for w in points.windows(2) {
            if let Some((a, b)) = clip_segment(w[0], w[1], &clip) {
                // The overlap closes the outside of the corners.
                self.segment(a, b, width, width * 0.4, &c);
            }
        }
    }

    fn dashed(&self, points: &[Px], width: f64, dash: (f64, f64), color: Color) {
        let c = rgba(color);
        dash_polyline(points, &self.clip(), dash, |a, b| self.segment(a, b, width, 0.0, &c));
    }

    /// Dark casing below a bright line: readable on imagery and on light maps. It is opaque, because the segments
    /// overlap.
    fn cased(&self, points: &[Px], width: f64, dash: Option<(f64, f64)>, color: Color) {
        self.solid(points, width + CASING, BG);
        match dash {
            Some(d) => self.dashed(points, width, d, color),
            None => self.solid(points, width, color),
        }
    }

    /// A circle on the ground. Large ones become clipped polylines, because coordinates far outside of the view lose
    /// precision.
    fn circle(&self, center: Px, r: f64, width: f64, dash: Option<(f64, f64)>, color: Color) {
        if !r.is_finite() || r < 0.5 {
            return;
        }
        let bounds = PxRect { x0: center.x - r, y0: center.y - r, x1: center.x + r, y1: center.y + r };
        if !bounds.intersects(&self.clip()) {
            return;
        }
        if r > 3000.0 || dash.is_some() {
            self.cased(&circle_points(center, r), width, dash, color);
            return;
        }
        for (w, c) in [(width + CASING, BG), (width, color)] {
            let g = r + w / 2.0;
            let area = rect(center.x - g, center.y - g, center.x + g, center.y + g);
            let outline = gsk::RoundedRect::from_rect(area, g as f32);
            self.snap.append_border(&outline, &[w as f32; 4], &[rgba(c); 4]);
        }
    }

    fn fill_circle(&self, center: Px, r: f64, color: Color) {
        if r > 3000.0 {
            self.fill_polygon(&circle_points(center, r), color);
        } else if r > 0.5 && self.visible(center, r) {
            self.disc(center, r, color);
        }
    }

    fn fill_polygon(&self, points: &[Px], color: Color) {
        let c = clip_polygon(points, &self.clip());
        if c.len() < 3 {
            return;
        }
        let clip = self.clip();
        if c.len() == 4 && c.iter().all(|p| (p.x == clip.x0 || p.x == clip.x1) && (p.y == clip.y0 || p.y == clip.y1)) {
            // The view lies completely inside.
            self.snap.append_color(&rgba(color), &rect(clip.x0, clip.y0, clip.x1, clip.y1));
            return;
        }
        let b = gsk::PathBuilder::new();
        for (i, p) in c.iter().enumerate() {
            if i == 0 {
                b.move_to(p.x as f32, p.y as f32);
            } else {
                b.line_to(p.x as f32, p.y as f32);
            }
        }
        b.close();
        self.snap.append_fill(&b.to_path(), gsk::FillRule::EvenOdd, &rgba(color));
    }
}

fn circle_points(center: Px, r: f64) -> Vec<Px> {
    // Keeps the deviation from the true circle below half a pixel.
    let n = ((std::f64::consts::PI * (r).sqrt()).ceil() as usize).clamp(64, 4096);
    (0..=n)
        .map(|i| {
            let (s, c) = (i as f64 / n as f64 * std::f64::consts::TAU).sin_cos();
            Px::new(center.x + r * s, center.y - r * c)
        })
        .collect()
}

fn rounded(snap: &Snapshot, r: graphene::Rect, radius: f64, color: Color) {
    snap.push_rounded_clip(&gsk::RoundedRect::from_rect(r, radius as f32));
    snap.append_color(&rgba(color), &r);
    snap.pop();
}

fn polygon(points: &[(f32, f32)]) -> gsk::Path {
    let b = gsk::PathBuilder::new();
    for (i, (x, y)) in points.iter().enumerate() {
        if i == 0 {
            b.move_to(*x, *y);
        } else {
            b.line_to(*x, *y);
        }
    }
    b.close();
    b.to_path()
}

/// Mirrors the right half of an outline (from the nose to the tail) to the left.
fn symmetric(right: &[(f32, f32)]) -> gsk::Path {
    let mut all = right.to_vec();
    all.extend(right.iter().rev().filter(|p| p.0 != 0.0).map(|(x, y)| (-x, *y)));
    polygon(&all)
}

fn copter_body() -> gsk::Path {
    symmetric(&[(0.0, -18.0), (7.5, 8.0), (0.0, 4.0)])
}

fn vehicle_path(kind: VehicleKind) -> gsk::Path {
    let b = gsk::PathBuilder::new();
    match kind {
        VehicleKind::Copter => {
            for (x, y) in [(-10.5, -9.5), (10.5, -9.5), (-10.5, 9.5), (10.5, 9.5)] {
                b.add_circle(&graphene::Point::new(x, y), 5.6);
            }
            b.add_path(&copter_body());
        }
        VehicleKind::Plane => b.add_path(&symmetric(&[
            (0.0, -18.0),
            (2.6, -13.0),
            (2.8, -5.0),
            (19.0, 2.0),
            (19.0, 6.0),
            (2.8, 3.0),
            (2.0, 11.0),
            (7.5, 15.0),
            (7.5, 18.0),
            (0.0, 16.0),
        ])),
        VehicleKind::Rover => {
            for (x, y) in [(-10.0, -9.0), (10.0, -9.0), (-10.0, 9.0), (10.0, 9.0)] {
                let r = graphene::Rect::new(x - 2.5, y - 5.0, 5.0, 10.0);
                b.add_rounded_rect(&gsk::RoundedRect::from_rect(r, 2.0));
            }
            b.add_path(&symmetric(&[(0.0, -18.0), (6.5, -10.0), (6.5, 14.0), (0.0, 14.0)]));
        }
        VehicleKind::Sub => b.add_path(&symmetric(&[
            (0.0, -18.0),
            (4.0, -15.0),
            (6.5, -9.0),
            (6.5, 6.0),
            (3.0, 13.0),
            (9.0, 15.0),
            (9.0, 18.0),
            (0.0, 18.0),
        ])),
    }
    b.to_path()
}

fn draw_mark(s: &Snapshot, shape: MarkShape, color: Color) {
    let o = Px::new(0.0, 0.0);
    let disc = |r: f64, c: Color| rounded(s, rect(-r, -r, r, r), r, c);
    let square = |r: f64, c: Color| rounded(s, rect(-r, -r, r, r), 4.0, c);
    let outline = |path: &gsk::Path, w: f32, c: Color| {
        let st = gsk::Stroke::new(w);
        st.set_line_join(gsk::LineJoin::Round);
        st.set_line_cap(gsk::LineCap::Round);
        s.append_stroke(path, &st, &rgba(c));
    };
    let shape_cased = |path: &gsk::Path, w: f32| {
        outline(path, w, BG.alpha(0.92 * color.a));
        s.append_fill(path, gsk::FillRule::Winding, &rgba(color));
    };
    match shape {
        MarkShape::Disc => {
            disc(12.0, BG.alpha(0.88));
            disc(10.0, color);
        }
        MarkShape::Square => {
            square(12.0, BG.alpha(0.88));
            square(10.0, color);
        }
        MarkShape::Dot => {
            disc(5.0, BG.alpha(0.88));
            disc(3.4, color);
        }
        MarkShape::Handle => {
            disc(7.5, BG.alpha(0.9));
            disc(6.0, color);
            disc(3.2, TEXT);
        }
        MarkShape::MidHandle => {
            disc(6.0, BG.alpha(0.75));
            disc(4.6, TEXT.alpha(0.85));
            disc(2.4, color);
        }
        MarkShape::Halo => {
            disc(17.0, color.alpha(0.35));
            disc(14.5, color);
        }
        MarkShape::Home => {
            disc(13.0, BG.alpha(0.92));
            let house =
                polygon(&[(0.0, -8.0), (8.0, -0.5), (5.5, -0.5), (5.5, 6.5), (-5.5, 6.5), (-5.5, -0.5), (-8.0, -0.5)]);
            s.append_fill(&house, gsk::FillRule::Winding, &rgba(color));
            s.append_color(&rgba(BG), &rect(-1.8, 1.5, 1.8, 6.5));
        }
        MarkShape::Guided => {
            let b = gsk::PathBuilder::new();
            b.add_circle(&pt(o), 9.0);
            for (dx, dy) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                b.move_to(dx * 5.5, dy * 5.5);
                b.line_to(dx * 14.0, dy * 14.0);
            }
            let p = b.to_path();
            outline(&p, 5.4, BG.alpha(0.85));
            outline(&p, 2.6, color);
            disc(2.2, color);
        }
        MarkShape::Arrow => shape_cased(&polygon(&[(0.0, -6.5), (5.5, 5.0), (0.0, 2.5), (-5.5, 5.0)]), 3.0),
        MarkShape::Pin => {
            let b = gsk::PathBuilder::new();
            b.move_to(0.0, 0.0);
            b.cubic_to(-3.0, -7.0, -9.0, -10.0, -9.0, -17.0);
            b.cubic_to(-9.0, -29.0, 9.0, -29.0, 9.0, -17.0);
            b.cubic_to(9.0, -10.0, 3.0, -7.0, 0.0, 0.0);
            b.close();
            shape_cased(&b.to_path(), 3.0);
            rounded(s, rect(-3.5, -20.5, 3.5, -13.5), 3.5, BG);
        }
        MarkShape::Traffic => shape_cased(
            &symmetric(&[(0.0, -11.0), (1.8, -3.0), (11.0, 3.0), (11.0, 5.0), (1.8, 3.0), (4.0, 9.0), (0.0, 8.0)]),
            3.0,
        ),
        MarkShape::TrafficNoHeading => {
            shape_cased(&polygon(&[(0.0, -8.0), (8.0, 0.0), (0.0, 8.0), (-8.0, 0.0)]), 3.0);
        }
        MarkShape::Vehicle(kind) => {
            shape_cased(&vehicle_path(kind), 3.6);
            if kind == VehicleKind::Copter {
                // Four rotors look alike in every direction: a light arrow shows the heading.
                outline(&copter_body(), 2.4, BG.alpha(0.92 * color.a));
                s.append_fill(&copter_body(), gsk::FillRule::Winding, &rgba(TEXT.alpha(color.a)));
            }
        }
        MarkShape::VehicleNoHeading => {
            disc(12.0, BG.alpha(0.92 * color.a));
            disc(10.0, color);
            disc(4.0, BG.alpha(color.a));
        }
    }
}

impl Painter {
    fn mark(&mut self, pass: &Pass, shape: MarkShape, color: Color, at: Px, rotate: f64) {
        if self.marks.len() > 512 {
            self.marks.clear();
        }
        let node = self.marks.entry((shape, bits(color))).or_insert_with(|| {
            let s = Snapshot::new();
            draw_mark(&s, shape, color);
            let node = s.to_node()?;
            if shape.uses_paths() { rasterise(&node, pass.widget) } else { Some(node) }
        });
        if let Some(n) = node {
            pass.node_at(n, at, rotate);
        }
    }

    fn text(&mut self, pass: &Pass, text: &str, size: u8, bold: bool, color: Color) -> Text {
        let key = TextKey { text: text.chars().take(80).collect(), size, bold, color: bits(color) };
        if let Some(t) = self.texts.get(&key) {
            return t.clone();
        }
        if self.texts.len() > 4096 {
            self.texts.clear();
        }
        let layout = pass.widget.create_pango_layout(Some(&key.text));
        let mut font = pass.widget.pango_context().font_description().unwrap_or_default();
        font.set_absolute_size(f64::from(size) * f64::from(pango::SCALE));
        font.set_weight(if bold { pango::Weight::Bold } else { pango::Weight::Medium });
        layout.set_font_description(Some(&font));
        let (w, h) = layout.pixel_size();
        let s = Snapshot::new();
        s.append_layout(&layout, &rgba(color));
        let t = (s.to_node(), f64::from(w), f64::from(h));
        self.texts.insert(key, t.clone());
        t
    }

    fn centered(&mut self, pass: &Pass, text: &str, size: u8, color: Color, at: Px) {
        if let (Some(n), w, h) = self.text(pass, text, size, true, color) {
            // Whole pixels keep small text crisp.
            pass.node_at(&n, Px::new((at.x - w / 2.0).round(), (at.y - h / 2.0).round()), 0.0);
        }
    }

    /// A label on a dark plate, centred horizontally with its top at `at.y`.
    fn plate(&mut self, pass: &Pass, text: &str, color: Color, at: Px, border: Option<Color>) {
        if text.is_empty() {
            return;
        }
        if let (Some(n), w, h) = self.text(pass, text, 12, true, color) {
            let (x, y) = ((at.x - w / 2.0).round(), at.y.round());
            let r = |g: f64| rect(x - 6.0 - g, y - g, x + w + 6.0 + g, y + h + 3.0 + g);
            if let Some(b) = border {
                rounded(pass.snap, r(1.5), 6.5, b);
            }
            rounded(pass.snap, r(0.0), 5.0, PANEL.alpha(if border.is_some() { 1.0 } else { 0.86 }));
            pass.node_at(&n, Px::new(x, y + 1.0), 0.0);
        }
    }

    /// Returns the number of line segments.
    pub fn trails(pass: &Pass, trails: &mut [(u32, Trail)], vehicles: &[Vehicle], tail: bool) -> usize {
        let mut segments = 0;
        for (id, trail) in trails {
            let color = vehicles.iter().find(|v| v.id == *id).map_or(PATH, |v| v.color);
            let mut lines = Vec::new();
            trail.project(&pass.view, tail, |line| lines.push(line.to_vec()));
            segments += lines.iter().map(Vec::len).sum::<usize>();
            // All casings first, so that they do not cover the line where it crosses itself.
            lines.iter().for_each(|l| pass.solid(l, 2.2 + CASING, BG));
            lines.iter().for_each(|l| pass.solid(l, 2.2, color));
        }
        segments
    }

    pub fn fences(&mut self, pass: &Pass, o: &Overlays, e: &Editable) {
        let v = &pass.view;
        for f in &o.fences {
            let color = if f.inclusion { OK } else { DANGER };
            let width = if f.selected { 4.0 } else { 2.6 };
            let dash = (!f.inclusion).then_some((9.0, 5.0));
            match &f.shape {
                FenceShape::Polygon(ring) => {
                    let ring: Vec<_> = ring.iter().copied().filter(LatLon::is_valid).collect();
                    let px = v.project_path(ring.iter().copied().chain(ring.first().copied()));
                    if !f.inclusion {
                        pass.fill_polygon(&px, color.alpha(0.2));
                    }
                    pass.cased(&px, width, dash, color);
                }
                FenceShape::Circle { center, radius_m } => {
                    let (c, r) = (v.project(*center), v.metres_to_px(*radius_m, center.lat));
                    if !f.inclusion {
                        pass.fill_circle(c, r, color.alpha(0.2));
                    }
                    pass.circle(c, r, width, dash, color);
                }
            }
            if e.fence {
                match &f.shape {
                    FenceShape::Polygon(ring) => self.ring_handles(pass, ring, color),
                    FenceShape::Circle { center, radius_m } => {
                        for p in [*center, center.offset(90.0, *radius_m)] {
                            let q = v.project(p);
                            if pass.visible(q, 10.0) {
                                self.mark(pass, MarkShape::Handle, color, q, 0.0);
                            }
                        }
                    }
                }
            }
        }
    }

    fn ring_handles(&mut self, pass: &Pass, ring: &[LatLon], color: Color) {
        for (_, p) in midpoint_handles(ring, &pass.view) {
            if pass.visible(p, 10.0) {
                self.mark(pass, MarkShape::MidHandle, color, p, 0.0);
            }
        }
        for p in ring {
            let q = pass.view.project(*p);
            if pass.visible(q, 10.0) {
                self.mark(pass, MarkShape::Handle, color, q, 0.0);
            }
        }
    }

    pub fn survey(&mut self, pass: &Pass, o: &Overlays, e: &Editable) {
        let Some(s) = &o.survey else { return };
        let v = &pass.view;
        let px = v.project_path(s.polygon.iter().copied().chain(s.polygon.first().copied()));
        pass.fill_polygon(&px, ACCENT.alpha(0.14));
        let lines: Vec<_> = s.lines.iter().map(|l| v.project_path(l.iter().copied())).collect();
        lines.iter().for_each(|l| pass.solid(l, 3.0, PANEL));
        lines.iter().for_each(|l| pass.solid(l, 1.4, TEXT));
        pass.cased(&px, 2.4, None, ACCENT);
        if e.survey {
            self.ring_handles(pass, &s.polygon, ACCENT);
        }
    }

    pub fn mission(&mut self, pass: &Pass, o: &Overlays) {
        let v = &pass.view;
        let m = &o.mission;
        let idx: Vec<usize> = path_indices(o).collect();
        let px = v.project_path(idx.iter().map(|i| m.waypoints[*i].pos));

        if let (Some(home), Some(first), true) = (o.home, px.first(), m.link_home) {
            pass.cased(&[v.project(home), *first], 1.8, Some((7.0, 6.0)), PATH);
        }
        for w in &m.waypoints {
            if let WaypointKind::Loiter { radius_m: Some(r), .. } = w.kind {
                pass.circle(v.project(w.pos), v.metres_to_px(r.abs(), w.pos.lat), 1.8, None, PATH);
            }
        }
        pass.cased(&px, 2.6, None, PATH);
        // The leg being flown.
        if let Some(k) = m.current.and_then(|c| idx.iter().position(|i| *i == c)).filter(|k| *k > 0) {
            pass.solid(&px[k - 1..=k], 3.0, OK);
        }
        for (k, w) in px.windows(2).enumerate() {
            let len = w[0].distance(w[1]);
            let mid = w[0].lerp(w[1], 0.5);
            if len < 64.0 || !pass.visible(mid, 10.0) {
                continue;
            }
            let angle = (w[1].x - w[0].x).atan2(w[0].y - w[1].y).to_degrees();
            let color = if m.current == idx.get(k + 1).copied() { OK } else { PATH };
            self.mark(pass, MarkShape::Arrow, color, mid, angle);
        }
        for w in &m.waypoints {
            if let WaypointKind::Loiter { radius_m: Some(r), clockwise } = w.kind {
                let (c, r) = (v.project(w.pos), v.metres_to_px(r.abs(), w.pos.lat));
                let top = Px::new(c.x, c.y - r);
                if r > 24.0 && pass.visible(top, 10.0) {
                    self.mark(pass, MarkShape::Arrow, PATH, top, if clockwise { 90.0 } else { -90.0 });
                }
            }
        }

        // Crowded waypoints shrink to dots, so that the numbers that remain are readable. Important ones go first.
        let rank = |i: usize| {
            let w = &m.waypoints[i];
            (m.current != Some(i), !w.selected, w.kind == WaypointKind::Nav, !i.is_multiple_of(10), !i.is_multiple_of(5), i)
        };
        let mut order: Vec<(usize, Px)> = (0..m.waypoints.len())
            .map(|i| (i, v.project(m.waypoints[i].pos)))
            .filter(|(_, p)| pass.visible(*p, 20.0))
            .collect();
        order.sort_by_key(|(i, _)| rank(*i));
        let mut taken: HashMap<(i32, i32), Vec<Px>> = HashMap::new();
        const GAP: f64 = 25.0;
        let mut full = Vec::new();
        for (i, p) in order {
            let cell = ((p.x / GAP).floor() as i32, (p.y / GAP).floor() as i32);
            let crowded = (-1..=1).any(|dx| {
                (-1..=1).any(|dy| {
                    let near = taken.get(&(cell.0 + dx, cell.1 + dy));
                    near.is_some_and(|l| l.iter().any(|q| q.distance(p) < GAP))
                })
            });
            let w = &m.waypoints[i];
            let color = match () {
                () if w.selected => ACCENT,
                () if m.current == Some(i) => OK,
                () if w.kind == WaypointKind::Roi => GUIDED,
                () => PATH,
            };
            if crowded && !w.selected && m.current != Some(i) {
                self.mark(pass, MarkShape::Dot, color, p, 0.0);
            } else {
                taken.entry(cell).or_default().push(p);
                full.push((i, p, color));
            }
        }
        for (i, p, color) in full.into_iter().rev() {
            let w = &m.waypoints[i];
            if m.current == Some(i) || w.selected {
                self.mark(pass, MarkShape::Halo, if w.selected { TEXT } else { OK }, p, 0.0);
            }
            let square = matches!(w.kind, WaypointKind::Takeoff | WaypointKind::Land | WaypointKind::Roi);
            self.mark(pass, if square { MarkShape::Square } else { MarkShape::Disc }, color, p, 0.0);
            let size = if w.label.chars().count() > 2 { 10 } else { 12 };
            self.centered(pass, &w.label, size, BG, p);
        }
    }

    pub fn points(&mut self, pass: &Pass, o: &Overlays) {
        let v = &pass.view;
        for r in &o.rally {
            let p = v.project(r.pos);
            if pass.visible(p, 20.0) {
                if r.selected {
                    self.mark(pass, MarkShape::Halo, TEXT, p, 0.0);
                }
                self.mark(pass, MarkShape::Square, if r.selected { ACCENT } else { OK }, p, 0.0);
                self.centered(pass, "R", 13, BG, p);
            }
        }
        if let Some(p) = o.home.map(|h| v.project(h)).filter(|p| pass.visible(*p, 20.0)) {
            self.mark(pass, MarkShape::Home, TEXT, p, 0.0);
        }
        if let Some(p) = o.guided.map(|h| v.project(h)).filter(|p| pass.visible(*p, 20.0)) {
            self.mark(pass, MarkShape::Guided, GUIDED, p, 0.0);
        }
        for u in &o.points {
            let p = v.project(u.pos);
            if pass.visible(p, 60.0) {
                self.mark(pass, MarkShape::Pin, if u.selected { ACCENT } else { u.color }, p, 0.0);
                self.plate(pass, &u.label, TEXT, Px::new(p.x, p.y + 4.0), None);
            }
        }
        if !o.measure.is_empty() {
            self.measure(pass, &o.measure);
        }
    }

    fn measure(&mut self, pass: &Pass, points: &[LatLon]) {
        let px = pass.view.project_path(points.iter().copied());
        pass.cased(&px, 2.2, Some((8.0, 5.0)), TEXT);
        for p in &px {
            if pass.visible(*p, 10.0) {
                pass.disc(*p, 5.5, BG);
                pass.disc(*p, 3.8, TEXT);
            }
        }
        let mut total = 0.0;
        for (i, w) in points.windows(2).enumerate() {
            let d = w[0].distance_m(w[1]);
            total += d;
            let mid = px[i].lerp(px[i + 1], 0.5);
            if points.len() > 2 && px[i].distance(px[i + 1]) > 90.0 && pass.visible(mid, 60.0) {
                self.plate(pass, &format_distance(d), DIM, Px::new(mid.x, mid.y + 8.0), None);
            }
        }
        if let (Some(end), true) = (px.last(), points.len() > 1) {
            let bearing = points[points.len() - 2].bearing_deg(points[points.len() - 1]);
            let text = format!("{}  {bearing:03.0}\u{b0}", format_distance(total));
            self.plate(pass, &text, TEXT, Px::new(end.x, end.y + 10.0), None);
        }
    }

    pub fn traffic(&mut self, pass: &Pass, o: &Overlays) {
        for t in &o.traffic {
            let p = pass.view.project(t.pos);
            if !pass.visible(p, 60.0) {
                continue;
            }
            let color = match t.threat {
                TrafficThreat::None => TEXT,
                TrafficThreat::Near => WARN,
                TrafficThreat::Danger => DANGER,
            };
            match t.heading_deg {
                Some(h) => self.mark(pass, MarkShape::Traffic, color, p, h),
                None => self.mark(pass, MarkShape::TrafficNoHeading, color, p, 0.0),
            }
            self.plate(pass, &t.label, color, Px::new(p.x, p.y + 14.0), None);
        }
    }

    pub fn vehicles(&mut self, pass: &Pass, o: &Overlays) {
        let mut order: Vec<&Vehicle> = o.vehicles.iter().filter(|v| v.pos.is_valid()).collect();
        order.sort_by_key(|v| v.selected);
        for t in order {
            let p = pass.view.project(t.pos);
            if !pass.visible(p, 200.0) {
                continue;
            }
            let color = if t.stale { DIM.alpha(0.6) } else { t.color };
            if let Some((n, e)) = t.velocity_ne.filter(|(n, e)| !t.stale && n.is_finite() && e.is_finite()) {
                // Ten seconds of flight, within limits that stay readable at every zoom.
                let speed = n.hypot(e);
                let len = pass.view.metres_to_px(speed * 10.0, t.pos.lat).clamp(30.0, 160.0);
                if speed > 0.5 {
                    let (dx, dy) = (e / speed, -n / speed);
                    let at = |l: f64| Px::new(p.x + dx * l, p.y + dy * l);
                    pass.cased(&[p, at(len)], 2.2, None, TEXT);
                    self.mark(pass, MarkShape::Arrow, TEXT, at(len), dx.atan2(-dy).to_degrees());
                }
            }
            if t.selected {
                pass.circle(p, 24.0, 2.0, None, if t.stale { DIM } else { TEXT });
            }
            match t.heading_deg.filter(|h| h.is_finite()) {
                Some(h) => self.mark(pass, MarkShape::Vehicle(t.kind), color, p, h),
                None => self.mark(pass, MarkShape::VehicleNoHeading, color, p, 0.0),
            }
            let y = p.y + if t.selected { 29.0 } else { 22.0 };
            let (fg, border) = if t.stale { (DIM, None) } else { (TEXT, t.selected.then_some(t.color)) };
            self.plate(pass, &t.label, fg, Px::new(p.x, y), border);
        }
    }

    pub fn selection_box(&mut self, pass: &Pass, r: &PxRect) {
        let area = rect(r.x0, r.y0, r.x1, r.y1);
        pass.snap.append_color(&rgba(ACCENT.alpha(0.16)), &area);
        let edge = gsk::RoundedRect::from_rect(area, 0.0);
        pass.snap.append_border(&edge, &[1.5; 4], &[rgba(ACCENT); 4]);
    }

    /// Scale bar and attribution. Returns the clickable areas of the attribution.
    pub fn chrome(&mut self, pass: &Pass, attribution: &[Attribution], insets: Insets) -> Vec<(PxRect, String)> {
        let v = &pass.view;
        let bottom = v.height - insets.bottom;
        let mut bar_right = insets.left;
        let lat = v.center.to_latlon().lat;
        if let Some((m, w)) = scale_bar(v.metres_per_px(lat), 120.0) {
            let text = format_distance(m);
            if let (Some(n), tw, th) = self.text(pass, &text, 11, true, TEXT) {
                let (x, y) = (insets.left + 10.0, bottom - 10.0);
                let plate = rect(x - 6.0, y - th - 9.0, x + w.max(tw) + 6.0, y + 5.0);
                rounded(pass.snap, plate, 5.0, PANEL.alpha(0.8));
                pass.node_at(&n, Px::new((x + (w - tw).max(0.0) / 2.0).round(), y - th - 6.0), 0.0);
                pass.snap.append_color(&rgba(TEXT), &rect(x, y - 1.0, x + w, y + 1.0));
                pass.snap.append_color(&rgba(TEXT), &rect(x, y - 5.0, x + 2.0, y + 1.0));
                pass.snap.append_color(&rgba(TEXT), &rect(x + w - 2.0, y - 5.0, x + w, y + 1.0));
                bar_right = x + w.max(tw) + 6.0;
            }
        }

        // Attribution, wrapped from the bottom right.
        let right = v.width - insets.right - 4.0;
        let room = (right - bar_right - 24.0).max(120.0);
        type Row = (f64, Vec<(Text, Option<String>)>);
        let mut rows: Vec<Row> = vec![(0.0, vec![])];
        let mut height: f64 = 14.0;
        for a in attribution {
            let t = self.text(pass, &a.text, 11, false, if a.url.is_some() { TEXT } else { DIM });
            height = height.max(t.2);
            let w = t.1 + 8.0;
            if rows.last().is_some_and(|r| r.0 > 0.0 && r.0 + w > room) {
                rows.push((0.0, vec![]));
            }
            if let Some(row) = rows.last_mut() {
                row.0 += w;
                row.1.push((t, a.url.clone()));
            }
        }
        let mut links = Vec::new();
        let n = rows.len();
        for (i, (width, parts)) in rows.into_iter().enumerate() {
            if parts.is_empty() {
                continue;
            }
            let y1 = bottom - 4.0 - (n - 1 - i) as f64 * (height + 4.0);
            let mut x = right - width;
            pass.snap.append_color(&rgba(PANEL.alpha(0.8)), &rect(x, y1 - height - 4.0, right, y1));
            for ((node, w, h), url) in parts {
                if let Some(node) = node {
                    pass.node_at(&node, Px::new((x + 4.0).round(), (y1 - 2.0 - h).round()), 0.0);
                }
                if let Some(u) = url {
                    links.push((PxRect { x0: x, y0: y1 - height - 4.0, x1: x + w + 8.0, y1 }, u));
                }
                x += w + 8.0;
            }
        }
        links
    }
}

/// Space at the edges of the widget that is covered by other controls. The scale bar and the attribution stay clear
/// of it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Insets {
    pub left: f64,
    pub right: f64,
    pub bottom: f64,
}
