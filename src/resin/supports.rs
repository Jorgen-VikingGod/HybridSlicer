//! Resin supports: finding where the model needs holding, and building the
//! heads, pillars, branches, braces and raft that hold it.

use super::links::{Rod, RodKind, SupportLink, SNAP};
use super::skin::{rounded_skin, Row, SkinBox};
use crate::geom;
use crate::mesh::{make_frustum, make_sphere, Bvh, Mesh};
use crate::profiles::{BracePattern, Bracing, RaftType, ResinPrinter, ResinProcess, TipShape};
use glam::{DVec2, Vec2, Vec3};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use super::raster::{drop_flickers, find_islands, raster_cpu_with, IslandInfo, RasterSpec, Scratch};
use crate::slicing::{plane_segments, PlaneBuckets};

/// Where a support touches the model. Stored in the object's own coordinates
/// so it stays attached as the object moves.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct SupportPoint {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub manual: bool,
    /// Must be held even if that means standing on the model: the start of a
    /// part that would otherwise fall off, or a point placed by hand.
    #[serde(default)]
    pub critical: bool,
    /// Sizes this support keeps whatever the print settings say. Without them
    /// it follows the settings (see `SupportSize`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<SupportSize>,
    /// A short, sturdy support along the low edge of a part standing on an
    /// edge or a corner: thicker than the settings give, so the part can't twist.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tooth: bool,
    /// The spot on another support this one should branch from, chosen by hand. When no
    /// support is near it any more, or the way there is blocked, it stands like any other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attach: Option<[f32; 3]>,
}

/// How thick one support is. The person can keep the sizes of the supports
/// already placed, and then pick another strength for supports added after.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct SupportSize {
    pub tip_diameter: f32,
    pub contact_depth: f32,
    pub pillar_diameter: f32,
    pub base_diameter: f32,
}

impl SupportSize {
    /// The sizes the print settings give now.
    pub fn of(p: &ResinProcess) -> Self {
        SupportSize { tip_diameter: p.tip_diameter, contact_depth: p.contact_depth, pillar_diameter: p.pillar_diameter, base_diameter: p.base_diameter }
    }
}

/// A place to hold, in printing position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub pos: Vec3,
    pub normal: Vec3,
    pub critical: bool,
    /// Sizes of its own; without them the print settings decide.
    pub size: Option<SupportSize>,
    /// Thicker than its sizes say, to steady a part standing on an edge.
    pub tooth: bool,
    /// The spot on another support to branch from, chosen by hand.
    pub attach: Option<Vec3>,
}

impl From<(Vec3, Vec3)> for Target {
    fn from((pos, normal): (Vec3, Vec3)) -> Self {
        Target { pos, normal, critical: true, size: None, tooth: false, attach: None }
    }
}

/// Painted triangles no tip may touch, sorted into a flat grid of cells so a
/// point only checks the triangles near it.
struct KeepOff<'a> {
    mesh: &'a Mesh,
    reach: f32,
    cell: f32,
    grid: ahash::AHashMap<(i32, i32, i32), Vec<u32>>,
}

impl<'a> KeepOff<'a> {
    fn new(mesh: &'a Mesh, blocked: &[bool], reach: f32) -> Self {
        let cell = 2.0f32;
        let mut grid: ahash::AHashMap<(i32, i32, i32), Vec<u32>> = ahash::AHashMap::new();
        for (i, _) in blocked.iter().enumerate().filter(|(i, b)| **b && *i < mesh.t.len()) {
            let [a, b, c] = mesh.tri(i);
            let (lo, hi) = (a.min(b).min(c) - Vec3::splat(reach), a.max(b).max(c) + Vec3::splat(reach));
            let (l, h) = ((lo / cell).floor().as_ivec3(), (hi / cell).floor().as_ivec3());
            for x in l.x..=h.x {
                for y in l.y..=h.y {
                    for z in l.z..=h.z {
                        grid.entry((x, y, z)).or_default().push(i as u32);
                    }
                }
            }
        }
        KeepOff { mesh, reach, cell, grid }
    }
    fn is_empty(&self) -> bool {
        self.grid.is_empty()
    }
    /// Whether a tip at `p` would touch a painted triangle.
    fn touches(&self, p: Vec3) -> bool {
        let k = (p / self.cell).floor().as_ivec3();
        self.grid.get(&(k.x, k.y, k.z)).is_some_and(|list| {
            list.iter().any(|&i| {
                let [a, b, c] = self.mesh.tri(i as usize);
                crate::paint::closest_on_triangle(p, a, b, c).distance(p) < self.reach
            })
        })
    }
}

/// Points already chosen, kept in a flat grid so "is there one close by?"
/// stays quick however many there are.
struct Nearby {
    cell: f32,
    grid: ahash::AHashMap<(i32, i32), Vec<Vec3>>,
}

impl Nearby {
    fn new(cell: f32) -> Self {
        Nearby { cell: cell.max(0.1), grid: ahash::AHashMap::new() }
    }
    fn key(&self, p: Vec3) -> (i32, i32) {
        ((p.x / self.cell).floor() as i32, (p.y / self.cell).floor() as i32)
    }
    fn add(&mut self, p: Vec3) {
        let k = self.key(p);
        self.grid.entry(k).or_default().push(p);
    }
    /// Whether a chosen point lies within `r` sideways and `dz` in height.
    fn any(&self, p: Vec3, r: f32, dz: f32) -> bool {
        let (kx, ky) = self.key(p);
        let reach = (r / self.cell).ceil() as i32;
        for x in kx - reach..=kx + reach {
            for y in ky - reach..=ky + reach {
                if let Some(list) = self.grid.get(&(x, y)) {
                    if list.iter().any(|o| o.truncate().distance(p.truncate()) < r && (o.z - p.z).abs() < dz) {
                        return true;
                    }
                }
            }
        }
        false
    }
    /// Whether a chosen point holds `p`: within `r` of it through space, and
    /// further by `REACH_GROWS` for each mm `p` rises above the point.
    fn holds(&self, p: Vec3, r: f32) -> bool {
        let (kx, ky) = self.key(p);
        let reach = (r / (1.0 - REACH_GROWS) / self.cell).ceil() as i32;
        for x in kx - reach..=kx + reach {
            for y in ky - reach..=ky + reach {
                if let Some(list) = self.grid.get(&(x, y)) {
                    if list.iter().any(|o| o.distance(p) < r + REACH_GROWS * (p.z - o.z).max(0.0)) {
                        return true;
                    }
                }
            }
        }
        false
    }
    /// Whether a chosen point lies within `r` of `p`, measured straight
    /// through space rather than only sideways.
    fn any3(&self, p: Vec3, r: f32) -> bool {
        let (kx, ky) = self.key(p);
        let reach = (r / self.cell).ceil() as i32;
        for x in kx - reach..=kx + reach {
            for y in ky - reach..=ky + reach {
                if let Some(list) = self.grid.get(&(x, y)) {
                    if list.iter().any(|o| o.distance(p) < r) {
                        return true;
                    }
                }
            }
        }
        false
    }
}

/// Whether `point`, on the model's surface, is where a ray coming up from
/// below first enters the solid. A face hidden inside overlapping parts is not.
fn entered_from_air(bvh: &Bvh, point: Vec3, bottom: f32, top: f32) -> bool {
    let mut origin = Vec3::new(point.x, point.y, bottom - 1.0);
    let mut depth = 0i32;
    for _ in 0..64 {
        let Some(hit) = bvh.cast(origin, Vec3::Z, top - origin.z + 1.0) else {
            return false;
        };
        if (hit.point.z - point.z).abs() < 0.02 {
            return depth == 0 && hit.normal.z < 0.0;
        }
        if hit.point.z > point.z {
            return false;
        }
        depth = (depth + if hit.normal.z < 0.0 { 1 } else { -1 }).max(0);
        origin = hit.point + Vec3::Z * 0.01;
    }
    false
}

/// Whether `point` lies inside the model, counted along a ray from below.
fn solid_at(bvh: &Bvh, point: Vec3, bottom: f32) -> bool {
    let mut origin = Vec3::new(point.x, point.y, bottom - 1.0);
    let mut depth = 0i32;
    for _ in 0..64 {
        match bvh.cast(origin, Vec3::Z, point.z - origin.z) {
            Some(hit) => {
                depth = (depth + if hit.normal.z < 0.0 { 1 } else { -1 }).max(0);
                origin = hit.point + Vec3::Z * 0.01;
            }
            None => break,
        }
    }
    depth > 0
}

/// The outer rims of down-facing areas: edges where a face that needs support
/// meets a wall rising from it. Rims are where a layer starts to peel and
/// curl, so they are held first, with a little more density than the inside.
/// A rim where a ledge meets a wall going down is left alone: the wall holds it.
fn rim_points(mesh: &Mesh, bvh: &Bvh, cos_limit: f32, step: f32, inset: f32) -> Vec<Target> {
    let q = |v: Vec3| ((v.x * 1e4).round() as i64, (v.y * 1e4).round() as i64, (v.z * 1e4).round() as i64);
    let normals: Vec<Vec3> = (0..mesh.t.len()).map(|i| mesh.tri_normal(i)).collect();
    let needs = |i: usize| -normals[i].z > cos_limit;
    // Every edge of a face that needs support, and the faces on its other side.
    let mut edges: ahash::AHashMap<((i64, i64, i64), (i64, i64, i64)), (u32, Option<u32>)> = ahash::AHashMap::new();
    let key = |a: Vec3, b: Vec3| {
        let (ka, kb) = (q(a), q(b));
        if ka < kb { (ka, kb) } else { (kb, ka) }
    };
    for (i, t) in mesh.t.iter().enumerate() {
        if !needs(i) {
            continue;
        }
        for k in 0..3 {
            let (a, b) = (mesh.v[t[k] as usize], mesh.v[t[(k + 1) % 3] as usize]);
            edges.insert(key(a, b), (i as u32, None));
        }
    }
    if edges.is_empty() {
        return Vec::new();
    }
    let (mn, mx) = mesh.bounds();
    for (i, t) in mesh.t.iter().enumerate() {
        if needs(i) {
            continue;
        }
        for k in 0..3 {
            let (a, b) = (mesh.v[t[k] as usize], mesh.v[t[(k + 1) % 3] as usize]);
            if let Some(e) = edges.get_mut(&key(a, b)) {
                e.1 = Some(i as u32);
            }
        }
    }
    let mut out: Vec<Target> = Vec::new();
    let mut near = Nearby::new(step);
    let mut list: Vec<_> = edges.into_iter().filter_map(|(_, (face, other))| other.map(|o| (face, o))).collect();
    list.sort_unstable();
    for (face, other) in list {
        let (face, other) = (face as usize, other as usize);
        // Only a sharp rim with a wall going up from it; a smooth surface that
        // gently turns steeper is not one.
        if -normals[other].z > 0.34 {
            continue;
        }
        let ft = mesh.t[face];
        let ot = mesh.t[other];
        let shared: Vec<Vec3> = ft.iter().map(|&c| mesh.v[c as usize]).filter(|v| ot.iter().any(|&o| q(mesh.v[o as usize]) == q(*v))).collect();
        if shared.len() != 2 {
            continue;
        }
        let (a, b) = (shared[0], shared[1]);
        let Some(apex_o) = ot.iter().map(|&c| mesh.v[c as usize]).find(|v| q(*v) != q(a) && q(*v) != q(b)) else { continue };
        let Some(apex_f) = ft.iter().map(|&c| mesh.v[c as usize]).find(|v| q(*v) != q(a) && q(*v) != q(b)) else { continue };
        if apex_o.z <= a.z.max(b.z) + 1e-3 {
            continue;
        }
        // Step in from the rim along the face, so the tip sits fully on it.
        let along = (b - a).normalize_or_zero();
        let to_apex = apex_f - a;
        let inward = (to_apex - along * to_apex.dot(along)).normalize_or_zero();
        // Just outside and below a true rim there is air. Where the model goes
        // on down instead (a ledge built against a wall), it is no rim.
        let outside = (a + b) * 0.5 - Vec3::new(inward.x, inward.y, 0.0).normalize_or_zero() * 0.6 - Vec3::Z * 0.6;
        if solid_at(bvh, outside, mn.z) {
            continue;
        }
        let len = a.distance(b);
        let count = (len / step).floor() as usize;
        for k in 0..=count {
            let t = if count == 0 { 0.5 } else { (k as f32 + 0.5) / (count + 1) as f32 };
            let point = a.lerp(b, t) + inward * inset;
            if point.z <= 0.1 || near.any(point, step * 0.9, step) {
                continue;
            }
            if entered_from_air(bvh, point, mn.z, mx.z) {
                near.add(point);
                out.push(Target { pos: point, normal: normals[face], critical: false, size: None, tooth: false, attach: None });
            }
        }
    }
    out
}

/// The finest layer step `find_points` looks for islands with: fine enough
/// to catch small parts, coarse enough to stay quick on large models.
pub fn island_cell(mesh: &Mesh) -> f32 {
    let (mn, mx) = mesh.bounds();
    0.1f32.max(mn.distance(mx) / 1500.0)
}

/// The pixels the support tool looks at a model with.
#[derive(Clone, Copy, Debug)]
pub struct SpotGrid {
    /// How wide and deep one is (mm).
    pub cell: Vec2,
    /// Edge smoothing samples in one.
    pub samples: u32,
}

/// Square pixels without edge smoothing.
impl From<f32> for SpotGrid {
    fn from(cell: f32) -> Self {
        SpotGrid { cell: Vec2::splat(cell), samples: 1 }
    }
}

/// The pixels for the support tool: the printer's own, drawn the way the print will be, so both
/// see the same parts and the same gaps beside them. A little coarser on large models and for
/// very fine screens, to stay quick.
pub fn spot_grid(mesh: &Mesh, printer: &ResinPrinter, p: &ResinProcess) -> SpotGrid {
    let (mn, mx) = mesh.bounds();
    let pixel = Vec2::new(printer.size_x / printer.res_x.max(1) as f32, printer.size_y / printer.res_y.max(1) as f32).max(Vec2::splat(1e-3));
    let side = pixel.max_element();
    let scale = side.clamp(0.018, 0.1).max(mn.distance(mx) / 3500.0) / side;
    // Within a rounding error of the printer's own means the printer's own.
    let scale = if (scale - 1.0).abs() < 1e-4 { 1.0 } else { scale };
    SpotGrid { cell: pixel * scale, samples: p.aa_samples(printer) }
}

/// Where each part of the model starts in mid-air, with nothing beneath it:
/// its lowest point and the way the surface faces there. Each of these
/// would fall off without a support. `cell` is the size of one step, both
/// across and up: smaller finds smaller parts but takes longer.
pub fn island_starts(mesh: &Mesh, cell: f32) -> Vec<(Vec3, Vec3)> {
    island_scan(mesh, cell.into(), cell, cell, false).found.into_iter().map(|f| (f.low, f.normal)).collect()
}

/// How far above where a part starts the support tool still counts a tip as
/// holding it: its first few layers, at least this many mm.
const FIRST_LAYERS_MM: f32 = 0.5;
/// The same as a number of layers, for coarse layer steps.
const FIRST_LAYERS: f32 = 5.0;

/// One part that starts in mid-air, as the support tool shows it: where a
/// support goes, how big its first layer is, and the band of first layers a
/// tip has to land on to hold it.
#[derive(Clone, Debug, PartialEq)]
pub struct IslandSpot {
    /// Its lowest point, where a support goes.
    pub low: Vec3,
    /// The way the surface faces at `low`.
    pub normal: Vec3,
    /// Area of its first layer, in mm².
    pub area_mm2: f32,
    /// The largest area it reaches in its first `SIZE_MM` before it joins
    /// another part. Tells how much hangs there: the first layer of a round or
    /// pointed part is tiny however big the part is.
    pub size_mm2: f32,
    /// Its first layer seen from above, a little wider all round, as
    /// rectangles (x0, y0, x1, y1) in mm on the plate.
    pub outline: Vec<[f32; 4]>,
    /// Bottom and top of its first layers, in mm.
    pub z0: f32,
    pub z1: f32,
    /// A thin, rounded body around its first layers for the 3D view, about
    /// `SHELL_OUT` wider than the part. Empty in a copy from `placed`.
    pub surface: Vec<[Vec3; 3]>,
    /// The middle of its cap, for pointing the camera at it.
    pub mid: Vec3,
    /// How much of the cap shows from each of `view_turns`, 0 to 1.
    pub clear: Vec<f32>,
    /// The part's own shape in its first layers, and how far it was moved since.
    body: std::sync::Arc<IslandBody>,
    shift: Vec3,
}

/// An island's own shape in its first layers, to tell it from a part close beside it.
#[derive(Debug, PartialEq)]
struct IslandBody {
    low: Vec3,
    /// Bottom of the first layer and the height of each.
    base: f32,
    step: f32,
    cell: f32,
    /// Each layer's rectangles (x0, y0, x1, y1), one per run of pixels.
    layers: Vec<Vec<[f32; 4]>>,
}

impl IslandBody {
    /// Whether `p`, a point on the model's surface, is on this part.
    fn has(&self, p: Vec3) -> bool {
        // The surface may be a pixel off the layer's shape.
        let off = self.cell + 0.05;
        if p.distance(self.low) < off {
            return true;
        }
        // A flat underside at this height only shows in the layer above.
        let upto = (((p.z - self.base) / self.step).max(0.0) as usize + 2).min(self.layers.len());
        self.layers[..upto].iter().flatten().any(|r| p.x >= r[0] - off && p.x <= r[2] + off && p.y >= r[1] - off && p.y <= r[3] + off)
    }
}

/// The directions an island may be looked at from, as the camera's turn and
/// tilt: all the way round, from a little below and from further below.
pub fn view_turns() -> impl Iterator<Item = (f32, f32)> {
    [-0.2f32, -0.5, -0.9].into_iter().flat_map(|pitch| (0..24).map(move |k| (k as f32 * std::f32::consts::TAU / 24.0, pitch)))
}

/// How much of a cap shows from each of `view_turns`, with the model in the way.
fn cap_views(cap: &[[Vec3; 3]], bvh: &Bvh) -> Vec<f32> {
    // As far as the camera stands back from an island, and a little more.
    const FAR: f32 = 40.0;
    let every = cap.len() / 30 + 1;
    view_turns()
        .map(|(yaw, pitch)| {
            let to_eye = Vec3::new(pitch.cos() * yaw.sin(), -pitch.cos() * yaw.cos(), pitch.sin());
            let (mut all, mut seen) = (0.0, 0.0);
            for t in cap.iter().step_by(every) {
                let size = (t[1] - t[0]).cross(t[2] - t[0]).dot(to_eye);
                if size <= 0.0 {
                    continue;
                }
                all += size;
                if !bvh.blocked((t[0] + t[1] + t[2]) / 3.0, to_eye, FAR) {
                    seen += size;
                }
            }
            if all > 0.0 { seen / all } else { 0.0 }
        })
        .collect()
}

impl IslandSpot {
    pub fn severity(&self) -> super::IslandSeverity {
        super::IslandSeverity::of(self.size_mm2)
    }

    /// Whether a support tip at `tip`, on the model's surface, holds this part's first layers.
    /// One on another part close beside it doesn't.
    pub fn held_by(&self, tip: Vec3) -> bool {
        // A quick look first; the part's own shape decides.
        let reach = 0.3;
        tip.z >= self.z0 - reach
            && tip.z <= self.z1
            && self.outline.iter().any(|r| tip.x >= r[0] - reach && tip.x <= r[2] + reach && tip.y >= r[1] - reach && tip.y <= r[3] + reach)
            && self.body.has(tip - self.shift)
    }

    /// The same part with the model moved by `d`.
    pub fn moved(&self, d: Vec3) -> IslandSpot {
        IslandSpot { surface: self.surface.iter().map(|t| t.map(|v| v + d)).collect(), ..self.placed(d) }
    }

    /// The same part with the model moved by `d`, without its cap, which can be large.
    pub fn placed(&self, d: Vec3) -> IslandSpot {
        IslandSpot {
            low: self.low + d,
            normal: self.normal,
            area_mm2: self.area_mm2,
            size_mm2: self.size_mm2,
            outline: self.outline.iter().map(|r| [r[0] + d.x, r[1] + d.y, r[2] + d.x, r[3] + d.y]).collect(),
            z0: self.z0 + d.z,
            z1: self.z1 + d.z,
            surface: Vec::new(),
            mid: self.mid + d,
            clear: self.clear.clone(),
            body: self.body.clone(),
            shift: self.shift + d,
        }
    }

    /// The camera's turn and tilt that show the cap well, turning as little
    /// as possible from `yaw`.
    pub fn best_view(&self, yaw: f32) -> (f32, f32) {
        use std::f32::consts::{PI, TAU};
        let turn = |to: f32| (to - yaw + PI).rem_euclid(TAU) - PI;
        // Mostly clear is good enough: a small gain isn't worth a big turn.
        let worth = |(to, pitch): (f32, f32), clear: f32| clear.min(0.9) - 0.25 * turn(to).abs() / PI - 0.15 * (-0.2 - pitch);
        view_turns()
            .zip(&self.clear)
            .filter(|(_, c)| **c > 0.0)
            .max_by(|a, b| worth(a.0, *a.1).total_cmp(&worth(b.0, *b.1)))
            .map_or((yaw, -0.2), |((to, pitch), _)| (yaw + turn(to), pitch))
    }
}

/// Every part of the model that starts in mid-air, for the support tool.
/// `grid` is the pixels across (`spot_grid`), `step` the step up: the print's layer height
/// finds the same parts the finished print would have.
pub fn island_spots(mesh: &Mesh, grid: impl Into<SpotGrid>, step: f32) -> Vec<IslandSpot> {
    let grid = grid.into();
    let (scan, bvh) = rayon::join(|| island_scan(mesh, grid, step, LOW_REACH_MM, true), || Bvh::quick(mesh));
    let band = (step * FIRST_LAYERS).max(FIRST_LAYERS_MM);
    let grow = (0.3 / scan.cell).ceil().max(Vec2::ONE).as_uvec2();
    let spots = scan.found
        .par_iter()
        .map(|f| {
            let rows = island_rows(&scan.spans[f.layer], f.layer.checked_sub(1).map(|k| scan.spans[k].as_slice()), &f.info);
            let mut outline = outline_rects(&rows, f.info.bbox[1], grow, &scan);
            // The lowest point itself is always inside, so a support there holds it.
            let g = grow.as_vec2() * scan.cell;
            outline.push([f.low.x - g.x, f.low.y - g.y, f.low.x + g.x, f.low.y + g.y]);
            let bottom = scan.zs[f.layer] as f32 - scan.step * 0.5;
            let z0 = f.low.z.min(bottom);
            let z1 = bottom + band;
            let area_mm2 = f.info.area_px as f32 * scan.cell.element_product();
            let free = free_part(&scan, f, &rows);
            let surface = island_cap(&scan, f, &free, (2.0 * area_mm2.sqrt()).max(CAP_REACH), z0);
            let (lo, hi) = surface.iter().flatten().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
            let layers = free.layers.iter().take((band / scan.step).ceil() as usize + 1);
            let body = IslandBody {
                low: f.low,
                base: bottom,
                step: scan.step,
                cell: scan.cell.max_element(),
                layers: layers
                    .map(|part| {
                        part.iter()
                            .map(|(y, s)| {
                                // Rows count down from the top.
                                let y1 = scan.origin.y + (scan.height as f32 - *y as f32) * scan.cell.y;
                                [scan.origin.x + s.0 as f32 * scan.cell.x, y1 - scan.cell.y, scan.origin.x + s.1 as f32 * scan.cell.x, y1]
                            })
                            .collect()
                    })
                    .collect(),
            };
            IslandSpot {
                low: f.low,
                normal: f.normal,
                area_mm2,
                size_mm2: free.size_mm2,
                mid: if surface.is_empty() { f.low } else { (lo + hi) * 0.5 },
                outline,
                z0,
                z1,
                clear: cap_views(&surface, &bvh),
                body: std::sync::Arc::new(body),
                shift: Vec3::ZERO,
                surface,
            }
        })
        .collect();
    // Letting go of the layers and the tree takes a while too; nobody has to wait for it.
    rayon::spawn(move || drop((scan, bvh)));
    spots
}

/// How far the island cap stands out from the part (mm).
const SHELL_OUT: f32 = 0.1;
/// How far up a part's first layers the cap goes around (mm).
const CAP_HEIGHT: f32 = 0.15;
/// How many times thinner the cap's skin is above and below than to the sides, to keep it flat.
const CAP_FLAT: f32 = 3.0;
/// Steps about this size (mm), from layers and pixels, are smoothed out of the cap.
const CAP_SMOOTH: f32 = 0.07;
/// How far sideways from the lowest point the cap reaches at least (mm);
/// more for a large island.
const CAP_REACH: f32 = 1.5;
/// The step the cap is worked out in (mm). Half as long takes eight times the work.
const CAP_VOXEL: f32 = 0.05;

/// A thin, rounded body around a part's first layers, from its lowest height
/// `bottom` to `CAP_HEIGHT` up or to where the part joins the model. Made from
/// the part's own shape in each of those layers, so it follows a leaning part
/// and never hangs beside it. Goes no further than `reach` from the lowest
/// point, and keeps clear of the rest of the model beside it.
fn island_cap(scan: &IslandScan, f: &FoundIsland, free: &FreePart, reach: f32, bottom: f32) -> Vec<[Vec3; 3]> {
    let count = ((CAP_HEIGHT / scan.step).round() as usize).clamp(1, free.layers.len());
    let base = scan.zs[f.layer] as f32 - scan.step * 0.5;
    let (top, join) = (base + count as f32 * scan.step, base + free.layers.len() as f32 * scan.step);
    // The part's spans by layer and row, and the box around them.
    let mut own: Vec<ahash::AHashMap<usize, Vec<(u32, u32)>>> = Vec::with_capacity(free.layers.len());
    let (mut lo, mut hi) = (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN));
    for (i, part) in free.layers.iter().enumerate() {
        let mut rows = ahash::AHashMap::new();
        for (y, s) in part {
            rows.entry(*y).or_insert_with(Vec::new).push(*s);
            if i < count {
                // Rows count down from the top.
                let y1 = scan.origin.y + (scan.height as f32 - *y as f32) * scan.cell.y;
                lo = lo.min(Vec2::new(scan.origin.x + s.0 as f32 * scan.cell.x, y1 - scan.cell.y));
                hi = hi.max(Vec2::new(scan.origin.x + s.1 as f32 * scan.cell.x, y1));
            }
        }
        own.push(rows);
    }
    let centre = f.low.truncate();
    lo = lo.max(centre - reach);
    hi = hi.min(centre + reach);
    // A large part gets a coarser skin, which then has to be thicker.
    let voxel = (hi - lo).max_element().max(0.0) / 160.0;
    let voxel = voxel.max(CAP_VOXEL);
    let out = SHELL_OUT.max(voxel * 1.5);
    // Worked out in a space stretched upwards, where the skin is as thick on every side.
    let real = |z: f32| bottom + z / CAP_FLAT;
    let row_at = |y: f32| (scan.height as f32 - (y - scan.origin.y) / scan.cell.y).max(0.0) as usize;
    let across = |s: &(u32, u32)| (scan.origin.x + s.0 as f32 * scan.cell.x, scan.origin.x + s.1 as f32 * scan.cell.x);
    let solid = |row: &mut Row| {
        let z = real(row.z);
        let half = reach * reach - (row.y - centre.y).powi(2);
        if z < bottom - 1e-4 || z > top + 1e-4 || half <= 0.0 {
            return;
        }
        let half = half.sqrt();
        // Down to the lowest point it has the shape of the first layer.
        let i = (((z - base) / scan.step).max(0.0) as usize).min(count - 1);
        for (a, b) in own[i].get(&row_at(row.y)).into_iter().flatten().map(across) {
            row.fill(a.max(centre.x - half), b.min(centre.x + half));
        }
    };
    // A tip thinner than a voxel may lie between them all: then its lowest point stands for it.
    let tip = |row: &mut Row| {
        if (row.y - centre.y).abs() <= voxel * 0.5 && (0.0..voxel).contains(&row.z) {
            row.fill(centre.x - voxel * 0.5, centre.x + voxel * 0.501);
        }
    };
    let model = |row: &mut Row| {
        let z = real(row.z);
        if z >= join {
            // From here on the part can't be told from the rest of the model.
            return row.fill(f32::MIN, f32::MAX);
        }
        let k = ((z - base) / scan.step + f.layer as f32).floor();
        if k < 0.0 {
            return;
        }
        let (k, y) = (k as usize, row_at(row.y));
        let mine = k.checked_sub(f.layer).and_then(|i| own.get(i)).and_then(|r| r.get(&y));
        for s in scan.spans.get(k).and_then(|l| l.get(y)).into_iter().flatten().filter(|s| !mine.is_some_and(|m| m.contains(s))) {
            let (a, b) = across(s);
            row.fill(a, b);
        }
    };
    let room = out + voxel * 3.0;
    let space = SkinBox { lo: (lo - room).extend(-room), hi: (hi + room).extend((top - bottom) * CAP_FLAT + room), voxel };
    let mut skin = rounded_skin(space, out, CAP_SMOOTH, solid, model);
    if skin.is_empty() {
        // Squeezed in on all sides, it still gets its mark.
        skin = rounded_skin(space, out, CAP_SMOOTH, |row| { solid(row); tip(row) }, |_| ());
    }
    skin.iter().map(|t| t.map(|v| v.truncate().extend(real(v.z)))).collect()
}

/// The supports that hold one island, as automatic supports place them: a
/// tip at its lowest point and the usual small ring around it. Tips of the
/// ring that would land on one of the `others`, islands of their own, are left out.
pub fn island_support(mesh: &Mesh, bvh: &Bvh, spot: &IslandSpot, others: &[IslandSpot], p: &ResinProcess) -> Vec<Target> {
    let mut out = vec![Target { pos: spot.low, normal: spot.normal, critical: true, size: None, tooth: false, attach: None }];
    let ring = island_ring(bvh, spot.low, p.island_ring_count as usize, p.island_ring_radius, mesh.bounds().0.z);
    out.extend(ring.into_iter().filter(|t| !others.iter().any(|o| o.low.distance(spot.low) > 1e-3 && o.held_by(t.pos))));
    out
}

/// A model sliced into coarse layers, and the parts that start in mid-air in them.
struct IslandScan {
    cell: Vec2,
    step: f32,
    /// Where pixel (0, 0) starts, and the number of rows: rows count down from the top.
    origin: Vec2,
    height: u32,
    zs: Vec<f64>,
    spans: Vec<Vec<Vec<(u32, u32)>>>,
    found: Vec<FoundIsland>,
}

struct FoundIsland {
    layer: usize,
    info: IslandInfo,
    low: Vec3,
    normal: Vec3,
}

/// How far up a part is followed to tell how big it is (mm).
const SIZE_MM: f32 = 1.0;
/// How far below the layer a part first shows in its lowest corner may be, for
/// the support tool (mm): a sharp tip is thinner than a pixel for a few layers.
const LOW_REACH_MM: f32 = 0.25;

/// A stretch of a layer: its row, and from which pixel to which.
type Span = (usize, (u32, u32));

/// A part while it hangs free, up to the layer where it joins something else.
struct FreePart {
    /// Its spans in each layer, from its first one on, as far as `SIZE_MM` up.
    layers: Vec<ahash::AHashSet<Span>>,
    /// The largest area it reaches in them, in mm².
    size_mm2: f32,
}

/// The largest area, in pixels, a part reaches in the first `SIZE_MM` before it joins something
/// else. `layer` gives the spans of any layer of the print, `step` mm apart, `count` in all.
pub fn grown_px<L: std::ops::Deref<Target = Vec<Vec<(u32, u32)>>>>(start: usize, info: &IslandInfo, step: f32, count: usize, layer: impl Fn(usize) -> L) -> u64 {
    let below = start.checked_sub(1).map(&layer);
    let rows = island_rows(&layer(start), below.as_ref().map(|l| l.as_slice()), info);
    follow_up(start, info, &rows, step, count, layer).1
}

/// Follow a part up from its first layer, `rows` from `island_rows`.
fn free_part(scan: &IslandScan, f: &FoundIsland, rows: &[Vec<(u32, u32)>]) -> FreePart {
    let (layers, most) = follow_up(f.layer, &f.info, rows, scan.step, scan.spans.len(), |k| &scan.spans[k]);
    FreePart { layers, size_mm2: most as f32 * scan.cell.element_product() }
}

/// A part's spans in each layer while it hangs free, and its largest area in them, in pixels.
fn follow_up<L: std::ops::Deref<Target = Vec<Vec<(u32, u32)>>>>(
    start: usize,
    info: &IslandInfo,
    rows: &[Vec<(u32, u32)>],
    step: f32,
    count: usize,
    spans: impl Fn(usize) -> L,
) -> (Vec<ahash::AHashSet<Span>>, u64) {
    use ahash::AHashSet;
    let touch = |a: &(u32, u32), b: &(u32, u32)| a.0 < b.1 && b.0 < a.1;
    let top = info.bbox[1] as usize;
    let mut layers: Vec<AHashSet<Span>> = vec![rows.iter().enumerate().flat_map(|(y, r)| r.iter().map(move |s| (top + y, *s))).collect()];
    let mut most = info.area_px;
    let last = (start + (SIZE_MM / step).ceil() as usize).min(count - 1);
    'up: for k in start + 1..=last {
        let (layer, below) = (spans(k), spans(k - 1));
        let part = &layers[layers.len() - 1];
        // What lies on the part so far, and everything joined to that in this layer.
        let mut next: AHashSet<Span> = part.iter().flat_map(|(y, s)| layer[*y].iter().filter(move |t| touch(s, t)).map(move |t| (*y, *t))).collect();
        let mut todo: Vec<_> = next.iter().copied().collect();
        while let Some((y, s)) = todo.pop() {
            if below[y].iter().any(|t| touch(&s, t) && !part.contains(&(y, *t))) {
                // It rests on something else from here on.
                break 'up;
            }
            for y2 in [y.wrapping_sub(1), y + 1] {
                for t in layer.get(y2).into_iter().flatten().filter(|t| touch(&s, t)) {
                    if next.insert((y2, *t)) {
                        todo.push((y2, *t));
                    }
                }
            }
        }
        if next.is_empty() {
            break;
        }
        most = most.max(next.iter().map(|(_, s)| (s.1 - s.0) as u64).sum());
        layers.push(next);
    }
    (layers, most)
}

/// `low_reach`: how far down, at least, to look for a part's lowest corner.
/// `as_printed`: on the pixels and layers of the print, which count from the plate's corner, and
/// without the flickers the check after slicing leaves out. Else both count from the model's own
/// corner, so automatic supports don't change with its place on the plate.
fn island_scan(mesh: &Mesh, grid: SpotGrid, step: f32, low_reach: f32, as_printed: bool) -> IslandScan {
    let cell = grid.cell.max(Vec2::splat(0.01));
    let step = step.max(0.01);
    let mut scan = IslandScan { cell, step, origin: Vec2::ZERO, height: 0, zs: Vec::new(), spans: Vec::new(), found: Vec::new() };
    if mesh.is_empty() {
        return scan;
    }
    let (mut mn, mx) = mesh.bounds();
    if as_printed {
        // A hair more, so a corner that is on the grid but for rounding stays on it.
        let down = |v: f32, step: f32| (v / step + 1e-3).floor() * step;
        mn = Vec3::new(down(mn.x, cell.x), down(mn.y, cell.y), down(mn.z, step));
    }
    // Slice coarsely and find every part that starts with nothing beneath it.
    let width = ((mx.x - mn.x) / cell.x).ceil() as u32 + 4;
    let height = ((mx.y - mn.y) / cell.y).ceil() as u32 + 4;
    let spec = RasterSpec {
        width,
        height,
        size_x: width as f32 * cell.x,
        size_y: height as f32 * cell.y,
        samples: grid.samples,
        mirror_x: false,
        mirror_y: false,
    };
    let layer_count = ((mx.z - mn.z) / step).ceil() as usize;
    let zs: Vec<f64> = (0..layer_count).map(|k| (mn.z + (k as f32 + 0.5) * step) as f64).collect();
    let origin = mn.truncate() - cell * 2.0;
    // The true lowest corner of each island is where it first touches down.
    // Corners sorted by height make finding it quick, however many islands exist.
    let sorted = || {
        let mut by_height: Vec<u32> = (0..mesh.v.len() as u32).collect();
        by_height.sort_unstable_by(|a, b| mesh.v[*a as usize].z.total_cmp(&mesh.v[*b as usize].z));
        by_height
    };
    let normals = || {
        let mut corner_normal = vec![Vec3::ZERO; mesh.v.len()];
        for (i, t) in mesh.t.iter().enumerate() {
            let n = mesh.tri_normal(i);
            for c in t {
                corner_normal[*c as usize] += n;
            }
        }
        corner_normal
    };
    let (buckets, (by_height, corner_normal)) = rayon::join(|| PlaneBuckets::new(mesh, &zs), || rayon::join(sorted, normals));
    let spans: Vec<Vec<Vec<(u32, u32)>>> = (0..layer_count)
        .into_par_iter()
        .map_init(|| (Scratch::default(), Vec::new()), |(scratch, segs), k| {
            segs.clear();
            plane_segments(mesh, &buckets.by_plane[k], zs[k], segs);
            for s in segs.iter_mut() {
                s[0] -= origin.x;
                s[2] -= origin.x;
                s[1] -= origin.y;
                s[3] -= origin.y;
            }
            raster_cpu_with(scratch, segs, &[], &spec).spans(width, height)
        })
        .collect();
    let islands: Vec<Vec<IslandInfo>> = (0..layer_count)
        .into_par_iter()
        .map(|k| {
            let mut found = find_islands(&spans[k], if k == 0 { None } else { Some(&spans[k - 1]) });
            if let Some(next) = spans.get(k + 1).filter(|_| as_printed) {
                drop_flickers(&mut found, &spans[k], next);
            }
            found
        })
        .collect();
    // A part only shows once it is a pixel wide, which may be a few thin
    // layers above its lowest corner: look as far down as one step across.
    let reach = step.max(cell.max_element()).max(low_reach);
    let found = islands.into_par_iter().enumerate().flat_map_iter(|(k, list)| {
        let z_hi = zs[k] as f32 + step;
        let z_lo = zs[k] as f32 - reach * 2.0;
        let first = by_height.partition_point(|i| mesh.v[*i as usize].z < z_lo);
        let (by_height, corner_normal, spans, zs) = (&by_height, &corner_normal, &spans, &zs);
        list.into_iter().filter_map(move |isl| {
            let x0 = origin.x + (isl.bbox[0] as f32 - 1.0) * cell.x;
            let x1 = origin.x + (isl.bbox[2] as f32 + 1.0) * cell.x;
            let y0 = origin.y + (height as f32 - isl.bbox[3] as f32 - 1.0) * cell.y;
            let y1 = origin.y + (height as f32 - isl.bbox[1] as f32 + 1.0) * cell.y;
            let in_box = |i: &&u32| {
                let p = mesh.v[**i as usize];
                p.x >= x0 && p.x <= x1 && p.y >= y0 && p.y <= y1
            };
            // Looking further down, a corner may be on another part below. That
            // one shows in the layers under this part's first; a thin tip doesn't.
            let on_another = |i: &&u32| {
                let p = mesh.v[**i as usize];
                let (px, py) = (((p.x - origin.x) / cell.x) as u32, (height as f32 - (p.y - origin.y) / cell.y).max(0.0) as usize);
                let from = (((p.z - mn.z) / step).max(0.0) as usize).saturating_sub(1);
                (from..k).any(|l| (py.saturating_sub(1)..=py + 1).any(|y| spans[l].get(y).is_some_and(|r| r.iter().any(|s| s.0 <= px + 1 && s.1 + 1 > px))))
            };
            let corners = || by_height[first..].iter().take_while(|i| mesh.v[**i as usize].z <= z_hi).filter(in_box);
            let lowest = if low_reach > step.max(cell.max_element()) {
                // Close beside another part every corner may look like that one's: then the lowest in its own first layer.
                corners().find(|i| !on_another(i)).or_else(|| corners().find(|i| mesh.v[**i as usize].z >= zs[k] as f32 - step))
            } else {
                corners().next()
            }
            .copied();
            let i = lowest?;
            let p = mesh.v[i as usize];
            if p.z <= 0.1 {
                return None;
            }
            let n = corner_normal[i as usize].normalize_or_zero();
            let n = if n.z < -0.05 { n } else { -Vec3::Z };
            Some(FoundIsland { layer: k, info: isl, low: p, normal: n })
        })
    });
    scan.found = found.collect();
    scan.origin = origin;
    scan.height = height;
    scan.zs = zs;
    scan.spans = spans;
    scan
}

/// The spans of one island in its layer, row by row from the top of its box.
/// `find_islands` only tells the box and the area, so the spans in the box
/// are grouped into connected pieces again and the piece that matches is kept.
fn island_rows(layer: &[Vec<(u32, u32)>], below: Option<&[Vec<(u32, u32)>]>, isl: &IslandInfo) -> Vec<Vec<(u32, u32)>> {
    let [bx0, by0, bx1, by1] = isl.bbox;
    let rows: Vec<Vec<(u32, u32)>> = (by0..by1).map(|y| layer.get(y as usize).map(|r| r.iter().copied().filter(|s| s.0 >= bx0 && s.1 <= bx1).collect()).unwrap_or_default()).collect();
    // Number every span, then join spans that touch across rows.
    let offsets: Vec<usize> = rows.iter().scan(0, |acc, r| {
        let o = *acc;
        *acc += r.len();
        Some(o)
    }).collect();
    let total: usize = rows.iter().map(|r| r.len()).sum();
    let mut parent: Vec<usize> = (0..total).collect();
    fn root(p: &mut [usize], mut a: usize) -> usize {
        while p[a] != a {
            p[a] = p[p[a]];
            a = p[a];
        }
        a
    }
    for y in 1..rows.len() {
        for (i, a) in rows[y - 1].iter().enumerate() {
            for (j, b) in rows[y].iter().enumerate() {
                if a.0 < b.1 && b.0 < a.1 {
                    let (ra, rb) = (root(&mut parent, offsets[y - 1] + i), root(&mut parent, offsets[y] + j));
                    parent[rb] = ra;
                }
            }
        }
    }
    // The island is the piece with its area that rests on nothing below.
    let mut area = vec![0u64; total];
    let mut resting = vec![false; total];
    for (y, row) in rows.iter().enumerate() {
        let lower = below.and_then(|b| b.get((by0 as usize) + y));
        for (i, s) in row.iter().enumerate() {
            let r = root(&mut parent, offsets[y] + i);
            area[r] += (s.1 - s.0) as u64;
            if lower.is_some_and(|l| l.iter().any(|t| t.0 < s.1 && s.0 < t.1)) {
                resting[r] = true;
            }
        }
    }
    let keep = (0..total).find(|&r| root(&mut parent, r) == r && area[r] == isl.area_px && !resting[r]);
    rows.iter()
        .enumerate()
        .map(|(y, row)| row.iter().enumerate().filter(|(i, _)| keep.is_none_or(|k| root(&mut parent, offsets[y] + i) == k)).map(|(_, s)| *s).collect())
        .collect()
}

/// An island's spans made `grow` pixels wider all round, as rectangles in mm.
/// Rows with the same spans are joined, so a plain shape is only a few rectangles.
fn outline_rects(rows: &[Vec<(u32, u32)>], top_row: u32, grow: glam::UVec2, scan: &IslandScan) -> Vec<[f32; 4]> {
    if rows.iter().all(|r| r.is_empty()) {
        return Vec::new();
    }
    // Widen across inside each row, then let every row reach `grow` rows up and down.
    let widened: Vec<Vec<(u32, u32)>> = rows.iter().map(|r| r.iter().map(|s| (s.0.saturating_sub(grow.x), s.1 + grow.x)).collect()).collect();
    let n = rows.len() + 2 * grow.y as usize;
    let mut grown: Vec<Vec<(u32, u32)>> = vec![Vec::new(); n];
    for (y, r) in widened.iter().enumerate() {
        for g in 0..=2 * grow.y as usize {
            grown[y + g].extend(r.iter().copied());
        }
    }
    for r in &mut grown {
        r.sort_unstable();
        let mut merged: Vec<(u32, u32)> = Vec::with_capacity(r.len());
        for s in r.drain(..) {
            match merged.last_mut() {
                Some(m) if s.0 <= m.1 => m.1 = m.1.max(s.1),
                _ => merged.push(s),
            }
        }
        *r = merged;
    }
    // Rows count down from the top of the picture; the first grown row sits `grow` above the island's first.
    let first = top_row as i64 - grow.y as i64;
    let to_mm = |x: u32, row: i64| Vec2::new(scan.origin.x + x as f32 * scan.cell.x, scan.origin.y + (scan.height as i64 - row) as f32 * scan.cell.y);
    let mut out = Vec::new();
    let mut y = 0;
    while y < n {
        let mut y2 = y + 1;
        while y2 < n && grown[y2] == grown[y] {
            y2 += 1;
        }
        for s in &grown[y] {
            let (a, b) = (to_mm(s.0, first + y2 as i64), to_mm(s.1, first + y as i64));
            out.push([a.x, a.y, b.x, b.y]);
        }
        y = y2;
    }
    // A ragged shape would make many pieces; its box does as well then.
    if out.len() > 48 {
        let lo = out.iter().fold(Vec2::splat(f32::MAX), |m, r| m.min(Vec2::new(r[0], r[1])));
        let hi = out.iter().fold(Vec2::splat(f32::MIN), |m, r| m.max(Vec2::new(r[2], r[3])));
        out = vec![[lo.x, lo.y, hi.x, hi.y]];
    }
    out
}

/// Where the model needs holding: the lowest point of every part that would
/// start in mid-air, with a small ring around it, the rims of down-facing
/// areas, edges that point down, and then the rest of every down-facing
/// surface until enough of it is within reach of a tip. Flat surfaces get the
/// full density; slopes that nearly hold themselves get fewer supports, thin
/// parts and large flat areas get more.
#[cfg(test)]
pub fn find_points(mesh: &Mesh, p: &ResinProcess) -> Vec<Target> {
    find_points_with(mesh, p, &[])
}

/// The settings that decide how many automatic supports a model gets and
/// where. Supports placed with other values here no longer match the settings.
pub fn placement_key(p: &ResinProcess) -> [f32; 8] {
    [p.support_angle, p.support_spacing, p.support_coverage, p.support_flat_extra, p.support_slope_extra, p.support_min_area, p.island_ring_count as f32, p.island_ring_radius]
}

/// Every setting `build_structure` reads: supports are built again when one changes.
pub fn shape_key(p: &ResinProcess) -> String {
    let size = (p.tip_diameter, p.contact_depth, p.tip_length, p.pillar_diameter, p.base_diameter, p.support_auto_size, p.support_max_growth);
    let tip = (p.tip_shape, p.tip_fit, p.tip_lean);
    let branch = (p.branch_merge, p.branch_count, p.branch_lean, p.branch_thickness);
    let foot = (p.base_disc, p.base_cone, p.base_on_raft, p.supports_on_model, p.model_lean);
    let brace = (p.bracing, p.brace_pattern, p.brace_diameter, p.brace_start, p.brace_gap, p.brace_reach, p.brace_from);
    let raft = (p.raft, p.raft_type, p.raft_height, p.raft_margin, p.raft_chamfer, p.raft_vents, p.raft_vent_width, p.raft_vent_pitch);
    let wall = (p.raft_wall_height, p.raft_wall_thickness, p.raft_wall_gap, p.raft_wall_gap_every, p.raft_line_width, p.raft_line_height);
    format!("{size:?}{tip:?}{branch:?}{foot:?}{brace:?}{raft:?}{wall:?}")
}

/// New automatic tips without those closer than `gap` to a support the person
/// kept (placed by hand, or given its own sizes): that spot is held already.
pub fn clear_of_kept(new: Vec<Target>, kept: &[Vec3], gap: f32) -> Vec<Target> {
    new.into_iter().filter(|t| kept.iter().all(|k| k.distance(t.pos) >= gap)).collect()
}

/// Like `find_points`, keeping every tip off the triangles marked in
/// `blocked` (one flag per triangle; empty for none): areas the person
/// painted, such as a face, where no support may touch.
pub fn find_points_with(mesh: &Mesh, p: &ResinProcess, blocked: &[bool]) -> Vec<Target> {
    let mut out: Vec<Target> = Vec::new();
    if mesh.is_empty() {
        return out;
    }
    let keep_off = KeepOff::new(mesh, blocked, p.tip_diameter * 0.5 + 0.2);
    let bvh = Bvh::new(mesh);
    let spacing = p.support_spacing.max(0.5);
    let cos_limit = p.support_angle.to_radians().cos();
    let mut near = Nearby::new(spacing);
    // Undersides too small to be worth a mark. Low points are held all the same.
    let small = small_undersides(mesh, cos_limit, p.support_min_area);
    let on_small = KeepOff::new(mesh, &small, 0.05);
    let skip = |t: &Target| !on_small.is_empty() && on_small.touches(t.pos);

    // Every part that starts in mid-air must be held at its lowest point.
    let (ring_count, ring_r, bottom) = (p.island_ring_count as usize, p.island_ring_radius, mesh.bounds().0.z);
    for (q, n) in island_starts(mesh, island_cell(mesh)) {
        if !near.any(q, 0.6, 0.6) {
            near.add(q);
            out.push(Target { pos: q, normal: n, critical: true, size: None, tooth: false, attach: None });
            // A single tip lets the first layers of a part tear off or wobble;
            // a small ring around it holds them steady.
            for t in island_ring(&bvh, q, ring_count, ring_r, bottom) {
                near.add(t.pos);
                out.push(t);
            }
        }
    }

    // The rims next, a little denser than the rest of the surface.
    let rim_step = spacing * 0.7;
    let inset = (p.tip_diameter * 0.5 + 0.3).min(rim_step * 0.25);
    for t in rim_points(mesh, &bvh, cos_limit, rim_step, inset) {
        if !near.any(t.pos, rim_step * 0.6, spacing) && !skip(&t) {
            near.add(t.pos);
            out.push(t);
        }
    }

    // Edges that point down like a knife's edge: two faces, each steep enough
    // to hold itself, meeting in a ridge that runs nearly flat. No face there
    // needs support, but the ridge itself starts in the air all along.
    // The border of a down-facing area on a rounded part is held like a
    // sharp rim: that is where the layer's outline starts to peel.
    let edge_step = spacing * 0.5;
    // These space themselves out; here they only keep clear of points chosen before.
    for t in down_edge_points(mesh, &bvh, cos_limit, edge_step, rim_step, inset) {
        if !near.any3(t.pos, edge_step * 0.9) && !skip(&t) {
            near.add(t.pos);
            out.push(t);
        }
    }

    // The rest of every underside: tips are added until the area within their
    // reach is covered.
    if !keep_off.is_empty() {
        out.retain(|t| !keep_off.touches(t.pos));
    }
    let blocked: Vec<bool> = if small.is_empty() { blocked.to_vec() } else { small.iter().enumerate().map(|(i, s)| *s || blocked.get(i).copied().unwrap_or(false)).collect() };
    let spots = surface_spots(mesh, &bvh, p, &blocked);
    place_by_coverage(&spots, &mut near, &mut out, p);
    if p.stabilizers {
        mark_teeth(mesh, &mut out, p);
    }
    out
}

/// A model of this volume, in mm³ (20 cm³, about 22 g of resin), or less
/// gets the sizes the settings give.
const SIZE_FROM_VOLUME: f32 = 20_000.0;
/// A model this tall, in mm, or less gets the sizes the settings give.
const SIZE_FROM_HEIGHT: f32 = 60.0;

/// How much thicker supports are for this model: from 1 for a small model up
/// to `most` for a heavy one (growing with the cube root of its volume,
/// so like its width) or a tall one (a third more per 100 mm above 60 mm).
pub fn size_factor(model: &Mesh, most: f32) -> f32 {
    if model.is_empty() {
        return 1.0;
    }
    let (mn, mx) = model.bounds();
    let heavy = (model.volume().abs() / SIZE_FROM_VOLUME).cbrt();
    let tall = 1.0 + (mx.z - mn.z - SIZE_FROM_HEIGHT).max(0.0) / 300.0;
    heavy.max(tall).clamp(1.0, most.max(1.0))
}

/// How wide the part is around a point on its surface: measured through the
/// middle of the part behind the point, in the narrowest direction along the
/// surface. Large for anything wider than a few millimetres.
pub fn free_width(bvh: &Bvh, point: Vec3, normal: Vec3) -> f32 {
    const FAR: f32 = 10.0;
    let n = normal.normalize_or_zero();
    if n == Vec3::ZERO {
        return FAR * 2.0;
    }
    let helper = if n.z.abs() < 0.9 { Vec3::Z } else { Vec3::X };
    let u = n.cross(helper).normalize();
    let w = n.cross(u);
    // Rays starting exactly on a round coordinate, along an edge between two
    // faces, can slip through; from a hair to the side they can't.
    let hair = (u * 0.7 + w * 0.3) * 0.0031;
    let thickness = bvh.cast(point + hair - n * 0.01, -n, FAR * 2.0).map(|h| (h.point - point).dot(-n)).unwrap_or(FAR * 2.0);
    let middle = point + hair - n * (thickness * 0.5).min(FAR) + n.cross(hair) * 0.5;
    let reach = |d: Vec3| bvh.cast(middle, d, FAR).map(|h| h.point.distance(middle)).unwrap_or(FAR);
    (0..4)
        .map(|k| {
            let a = k as f32 / 8.0 * std::f32::consts::TAU;
            let d = u * a.cos() + w * a.sin();
            reach(d) + reach(-d)
        })
        .fold(FAR * 2.0, f32::min)
}

/// How much thicker a tooth's tip and pillar are than the settings give.
pub const TOOTH_THICKER: f32 = 1.5;
/// A part's lowest band counts as standing on an edge or a corner when its
/// down-facing faces lean, on average, further than this from flat.
const TILTED_DEG: f32 = 30.0;

/// Turns the supports along the low edge of each part that stands on an edge
/// or a corner into teeth, up to `stabilizer_height` percent of its height.
/// A part standing on a flat or gently rounded underside is left alone.
fn mark_teeth(mesh: &Mesh, out: &mut [Target], p: &ResinProcess) {
    let share = (p.stabilizer_height / 100.0).clamp(0.0, 1.0);
    if share <= 0.0 {
        return;
    }
    let tilted_cos = TILTED_DEG.to_radians().cos();
    for shell in mesh.split_shells() {
        let (mn, mx) = shell.bounds();
        if mn.z <= 0.1 {
            continue;
        }
        let top = mn.z + share * (mx.z - mn.z);
        // How far the faces in the band lean, weighted by their area.
        let (mut sum, mut area) = (0.0f32, 0.0f32);
        for i in 0..shell.t.len() {
            let n = shell.tri_normal(i);
            let [a, b, c] = shell.tri(i);
            if n.z >= -0.05 || a.z.min(b.z).min(c.z) > top {
                continue;
            }
            let w = (b - a).cross(c - a).length() * 0.5;
            sum += -n.z * w;
            area += w;
        }
        if area <= 0.0 || sum / area > tilted_cos {
            continue;
        }
        let inside = |q: Vec3| q.cmpge(mn - Vec3::splat(0.05)).all() && q.cmple(mx + Vec3::splat(0.05)).all();
        for t in out.iter_mut().filter(|t| t.pos.z <= top && inside(t.pos)) {
            t.tooth = true;
        }
    }
}

/// A small piece of an underside that needs holding.
struct Spot {
    pos: Vec3,
    normal: Vec3,
    /// Its share of the underside's area, in mm².
    area: f32,
    /// How far a tip reaches to hold it, before the rise allowance.
    reach: f32,
}

/// How much further a tip reaches up a slope, per mm the surface rises above
/// it: a layer only adds a narrow strip to a slope, so one tip holds more of it.
const REACH_GROWS: f32 = 0.3;

/// A flat underside smaller than this sticks to the film no more than any other.
const SUCTION_FROM: f32 = 100.0;
/// From this size on, a flat underside gets all of the extra for flat areas.
const SUCTION_FULL: f32 = 1000.0;

/// The undersides that need support, cut into spots about a millimetre apart.
/// Spots hidden inside overlapping parts are left out.
fn surface_spots(mesh: &Mesh, bvh: &Bvh, p: &ResinProcess, blocked: &[bool]) -> Vec<Spot> {
    let (mn, mx) = mesh.bounds();
    let spacing = p.support_spacing.max(0.5);
    let cos_limit = p.support_angle.to_radians().cos();
    let flat_area = flat_patch_areas(mesh);
    let step = (spacing * 0.6 * THIN_DENSITY * 0.5).max(0.2);
    let mut raw: Vec<(Vec3, Vec3, f32, f32, f32)> = Vec::new();
    for i in 0..mesh.t.len() {
        let n = mesh.tri_normal(i);
        let facing_down = -n.z;
        if facing_down <= cos_limit || blocked.get(i).copied().unwrap_or(false) {
            continue;
        }
        let [a, b, c] = mesh.t[i].map(|k| mesh.v[k as usize]);
        if a.z.min(b.z).min(c.z) <= 0.1 {
            continue;
        }
        let longest = a.distance(b).max(b.distance(c)).max(c.distance(a));
        let k = ((longest / step).ceil() as usize).clamp(1, 128);
        let piece = (b - a).cross(c - a).length() * 0.5 / (k * (k + 1) / 2) as f32;
        // Middles of the upright small triangles a k-by-k split makes.
        for u in 0..k {
            for v in 0..k - u {
                let (fu, fv) = ((u as f32 + 1.0 / 3.0) / k as f32, (v as f32 + 1.0 / 3.0) / k as f32);
                let q = a + (b - a) * fu + (c - a) * fv;
                if q.z > 0.1 {
                    raw.push((q, n, piece, flat_area[i], facing_down));
                }
            }
        }
    }
    let extra = (p.support_flat_extra / 100.0).max(0.0);
    let slope = (p.support_slope_extra / 100.0).max(0.0);
    let mut spots: Vec<Spot> = raw
        .into_par_iter()
        .filter(|(q, ..)| entered_from_air(bvh, *q, mn.z, mx.z))
        .map(|(pos, normal, area, flat, facing_down)| {
            // 1 for a flat ceiling, 0 right at the support angle: a slope that
            // nearly holds itself needs its tips further apart.
            let flatness = ((facing_down - cos_limit) / (1.0 - cos_limit).max(1e-3)).clamp(0.0, 1.0);
            let mut reach = spacing * (0.6 + slope * (1.0 - flatness));
            if is_thin(bvh, pos, normal) {
                reach *= THIN_DENSITY;
            }
            // A large flat underside pulls on the film as it lifts: more tips,
            // the extra counted in tips, so the reach shrinks by its square root.
            let suction = ((flat - SUCTION_FROM) / (SUCTION_FULL - SUCTION_FROM)).clamp(0.0, 1.0);
            reach /= (1.0 + extra * suction).sqrt();
            Spot { pos, normal, area, reach }
        })
        .collect();
    // The lowest unheld spot is taken first, since that is where a layer first hangs in the air.
    spots.sort_by(|x, y| x.pos.z.total_cmp(&y.pos.z).then(x.pos.x.total_cmp(&y.pos.x)).then(x.pos.y.total_cmp(&y.pos.y)));
    spots
}

/// For each face, the area of the flat underside it belongs to: faces facing
/// nearly straight down that touch, at about the same height. Zero for the rest.
fn flat_patch_areas(mesh: &Mesh) -> Vec<f32> {
    patch_areas(mesh, 10f32.to_radians().cos())
}

/// The faces of undersides smaller than `least` mm², one flag per face; empty when there are none.
fn small_undersides(mesh: &Mesh, cos_limit: f32, least: f32) -> Vec<bool> {
    if least <= 0.0 {
        return Vec::new();
    }
    let small: Vec<bool> = patch_areas(mesh, cos_limit).iter().map(|a| *a > 0.0 && *a < least).collect();
    if small.contains(&true) { small } else { Vec::new() }
}

/// For each face, the area of the underside it belongs to: touching faces that face down more
/// than `facing`, the cosine of the angle from straight down. Zero for the rest.
fn patch_areas(mesh: &Mesh, facing: f32) -> Vec<f32> {
    let n = mesh.t.len();
    let flat: Vec<bool> = (0..n).map(|i| -mesh.tri_normal(i).z > facing).collect();
    let mut parent: Vec<usize> = (0..n).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    // Faces meet where they share a corner; corners are matched by position,
    // since a loaded model may repeat them.
    let key = |v: Vec3| ((v.x * 1000.0).round() as i64, (v.y * 1000.0).round() as i64, (v.z * 1000.0).round() as i64);
    let mut first: ahash::AHashMap<(i64, i64, i64), usize> = ahash::AHashMap::new();
    for i in (0..n).filter(|&i| flat[i]) {
        for k in mesh.t[i] {
            let v = mesh.v[k as usize];
            match first.get(&key(v)) {
                Some(&j) => {
                    let (a, b) = (root(&mut parent, i), root(&mut parent, j));
                    parent[a] = b;
                }
                None => {
                    first.insert(key(v), i);
                }
            }
        }
    }
    let mut total: ahash::AHashMap<usize, f32> = ahash::AHashMap::new();
    for i in (0..n).filter(|&i| flat[i]) {
        let r = root(&mut parent, i);
        let [a, b, c] = mesh.t[i].map(|k| mesh.v[k as usize]);
        *total.entry(r).or_default() += (b - a).cross(c - a).length() * 0.5;
    }
    (0..n).map(|i| if flat[i] { total[&root(&mut parent, i)] } else { 0.0 }).collect()
}

/// How far apart new tips stand in each pass, as a share of the spacing a
/// spot asks for: a first sparse pass, then up to three that fill the gaps.
/// The last equals the reach itself, so after it every spot is held.
const PASSES: [f32; 4] = [1.5, 1.3, 1.15, 1.0];

/// Adds tips until the share of the underside within reach of one reaches the
/// coverage the settings ask for.
fn place_by_coverage(spots: &[Spot], near: &mut Nearby, out: &mut Vec<Target>, p: &ResinProcess) {
    let total: f32 = spots.iter().map(|s| s.area).sum();
    if total <= 0.0 {
        return;
    }
    let target = (p.support_coverage / 100.0).clamp(0.0, 1.0);
    for (pass, scale) in PASSES.into_iter().enumerate() {
        for s in spots {
            if !near.holds(s.pos, s.reach * scale) {
                near.add(s.pos);
                out.push(Target { pos: s.pos, normal: s.normal, critical: false, size: None, tooth: false, attach: None });
            }
        }
        if pass + 1 < PASSES.len() && covered(spots, near) / total >= target {
            break;
        }
    }
}

/// The area of the spots that have a tip within reach.
fn covered(spots: &[Spot], near: &Nearby) -> f32 {
    spots.iter().filter(|s| near.holds(s.pos, s.reach)).map(|s| s.area).sum()
}

/// The share of a model's undersides within reach of the given tips, from 0 to 1.
#[cfg(test)]
pub fn coverage(mesh: &Mesh, tips: &[Target], p: &ResinProcess) -> f32 {
    if mesh.is_empty() {
        return 1.0;
    }
    let spots = surface_spots(mesh, &Bvh::new(mesh), p, &[]);
    let total: f32 = spots.iter().map(|s| s.area).sum();
    if total <= 0.0 {
        return 1.0;
    }
    let mut near = Nearby::new(p.support_spacing.max(0.5));
    for t in tips {
        near.add(t.pos);
    }
    covered(&spots, &near) / total
}

/// Tips in a ring of `radius` around the lowest point `low` of a part, where
/// the surface is found straight above. A spot where the part rises too
/// steeply, or that is hidden inside the model, is left out: a sharp point
/// whose sides hold themselves keeps its single tip.
fn island_ring(bvh: &Bvh, low: Vec3, count: usize, radius: f32, bottom: f32) -> Vec<Target> {
    if count == 0 || radius <= 0.0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for k in 0..count {
        let a = k as f32 / count as f32 * std::f32::consts::TAU;
        let start = low + Vec3::new(a.cos() * radius, a.sin() * radius, -0.05);
        // Steeper than about 63° the ring would stand on the part's side.
        let Some(hit) = bvh.cast(start, Vec3::Z, radius * 2.0 + 0.05) else { continue };
        // A tip meeting a steep side at a slant would only slide off it.
        if hit.normal.z > -0.5 || !entered_from_air(bvh, hit.point, bottom, hit.point.z + 1.0) {
            continue;
        }
        out.push(Target { pos: hit.point, normal: hit.normal, critical: false, size: None, tooth: false, attach: None });
    }
    out
}

/// How much closer together supports stand on a thin part. Thin parts bend
/// and twist in the peel, and one missing support there loses the part.
const THIN_DENSITY: f32 = 0.7;
/// A part narrower than this, across its underside, counts as thin.
const THIN_PART: f32 = 3.0;

/// Whether the model is thin where `p` sits on its underside: narrower than
/// `THIN_PART` in some direction along the surface.
fn is_thin(bvh: &Bvh, p: Vec3, n: Vec3) -> bool {
    let n = n.normalize_or_zero();
    // A little way into the solid, so sideways rays meet its walls from inside.
    let inside = p - n * 0.2;
    let level = n.cross(Vec3::Z);
    let u = if level.length() > 1e-3 { level.normalize() } else { Vec3::X };
    let w = n.cross(u).normalize_or_zero();
    let across = |d: Vec3| {
        let reach = |d: Vec3| bvh.cast(inside, d, THIN_PART).map(|h| h.point.distance(inside)).unwrap_or(THIN_PART);
        reach(d) + reach(-d)
    };
    across(u) < THIN_PART || across(w) < THIN_PART
}

/// Every edge shared by two faces that both face down: the two faces and,
/// for the second, which of its corners the edge starts at.
fn down_face_pairs(mesh: &Mesh, normals: &[Vec3]) -> Vec<(u32, u32, u8)> {
    let q = |v: Vec3| ((v.x * 1e4).round() as i64, (v.y * 1e4).round() as i64, (v.z * 1e4).round() as i64);
    let mut first: ahash::AHashMap<((i64, i64, i64), (i64, i64, i64)), u32> = ahash::AHashMap::new();
    let mut pairs: Vec<(u32, u32, u8)> = Vec::new();
    for (i, t) in mesh.t.iter().enumerate() {
        if normals[i].z >= 0.0 {
            continue;
        }
        for k in 0..3u8 {
            let (a, b) = (q(mesh.v[t[k as usize] as usize]), q(mesh.v[t[(k as usize + 1) % 3] as usize]));
            let key = if a < b { (a, b) } else { (b, a) };
            match first.get(&key) {
                Some(&j) => pairs.push((j, i as u32, k)),
                None => {
                    first.insert(key, i as u32);
                }
            }
        }
    }
    pairs.sort_unstable();
    pairs
}

/// What one shared edge between two down-facing faces is, for holding it.
enum DownEdge {
    /// A sharp ridge pointing down whose faces each hold themselves, but
    /// which runs flatter than the support angle.
    Knife,
    /// The border of an area that needs support, where the surface turns
    /// smoothly steeper. The first face named is the one that needs holding.
    Rim(u32),
}

/// Points along the edges that point down: knife edges (see `DownEdge`)
/// every `knife_step`, and the outer border of down-facing areas on rounded
/// parts every `rim_step`, moved `inset` onto the face that needs holding.
/// Only convex edges count; in a valley the lower face starts first and holds it.
fn down_edge_points(mesh: &Mesh, bvh: &Bvh, cos_limit: f32, knife_step: f32, rim_step: f32, inset: f32) -> Vec<Target> {
    let normals: Vec<Vec3> = (0..mesh.t.len()).map(|i| mesh.tri_normal(i)).collect();
    let needs = |n: Vec3| -n.z > cos_limit;
    let (mn, mx) = mesh.bounds();
    let mut out = Vec::new();
    let mut near = Nearby::new(knife_step.min(rim_step));
    for (f1, f2, k) in down_face_pairs(mesh, &normals) {
        let (n1, n2) = (normals[f1 as usize], normals[f2 as usize]);
        let t2 = mesh.t[f2 as usize];
        let (a, b) = (mesh.v[t2[k as usize] as usize], mesh.v[t2[(k as usize + 1) % 3] as usize]);
        // Convex: the far corner of one face lies behind the other's plane.
        let far = mesh.v[t2[(k as usize + 2) % 3] as usize];
        if (far - a).dot(n1) > -1e-5 {
            continue;
        }
        let mid_n = (n1 + n2).normalize_or_zero();
        // Sharp, the faces meeting at more than 60 degrees, and the ridge
        // itself facing down within the support angle. Where the faces need
        // support too, the ridge is still where the part first hangs in the air,
        // so it is held all along rather than only as far apart as the faces.
        let knife = n1.dot(n2) <= 0.5 && -mid_n.z > cos_limit;
        let kind = match (needs(n1), needs(n2)) {
            (true, true) | (false, false) if knife => DownEdge::Knife,
            (true, true) | (false, false) => continue,
            (true, false) => DownEdge::Rim(f1),
            (false, true) => DownEdge::Rim(f2),
        };
        // The way from the edge onto a face, square to the edge.
        let along = (b - a).normalize_or_zero();
        let onto = |face: u32| {
            let [p, q, r] = mesh.t[face as usize].map(|c| mesh.v[c as usize]);
            let to_centre = (p + q + r) / 3.0 - a;
            ((to_centre - along * to_centre.dot(along)).normalize_or_zero(), to_centre.length())
        };
        // `probe` is where to look for air below: a ray cast right along a
        // ridge can slip between its two faces, so it looks just beside it.
        let (step, normal, shift, probe) = match kind {
            DownEdge::Knife => (knife_step, mid_n, Vec3::ZERO, onto(f1).0 * 0.05),
            DownEdge::Rim(face) => {
                // Step in from the border along the face, so the tip sits fully on it.
                let (inward, room) = onto(face);
                let shift = inward * inset.min(room);
                (rim_step, normals[face as usize], shift, shift)
            }
        };
        let len = a.distance(b);
        let count = (len / step).floor() as usize;
        for j in 0..=count {
            let t = if count == 0 { 0.5 } else { (j as f32 + 0.5) / (count + 1) as f32 };
            let on_edge = a.lerp(b, t);
            let point = on_edge + shift;
            if point.z <= 0.1 || near.any3(point, step * 0.9) {
                continue;
            }
            if entered_from_air(bvh, on_edge + probe, mn.z, mx.z) {
                near.add(point);
                out.push(Target { pos: point, normal, critical: false, size: None, tooth: false, attach: None });
            }
        }
    }
    out
}

/// The built supports and a little information about them.
#[derive(Clone, Debug, Default)]
pub struct Structure {
    pub mesh: Mesh,
    pub pillars: usize,
    pub branches: usize,
    pub landed_on_model: usize,
    /// Parts that would fall off but have no clear way to hold them.
    pub unreachable: usize,
    /// Where those are: the view marks them, as nothing is built there.
    pub unreachable_at: Vec<Vec3>,
    /// Surface spots left out because no clean path reached them; their
    /// neighbours hold that area.
    pub skipped: usize,
    /// Brace rods between pillars, and struts propping a pillar from the side.
    pub braces: usize,
    pub kickstands: usize,
    /// Tall pillars that full bracing could tie in neither two directions nor
    /// with a kickstand.
    pub unbraced: usize,
    /// The raft is the last part of `mesh`, from this triangle on; without a
    /// raft this is the number of triangles. The view draws it apart, so it
    /// can show see-through from below.
    pub raft_start: usize,
    /// The straight pieces it is made of, to snap to and to click on.
    pub rods: Vec<Rod>,
    /// Which links placed by hand couldn't be built: no support near them, or no clear way.
    pub loose: Vec<usize>,
    /// Touch points that couldn't branch from the support chosen for them.
    pub apart: Vec<Vec3>,
}

/// Split built supports into the supports themselves and their raft, at the
/// triangle `raft_start` (see `Structure`). Each piece keeps only its own corners.
pub fn split_raft(mesh: &Mesh, raft_start: usize) -> (Mesh, Mesh) {
    let piece = |tris: &[[u32; 3]]| {
        let mut map: ahash::AHashMap<u32, u32> = ahash::AHashMap::new();
        let mut m = Mesh::default();
        for t in tris {
            let t = t.map(|c| {
                *map.entry(c).or_insert_with(|| {
                    m.v.push(mesh.v[c as usize]);
                    (m.v.len() - 1) as u32
                })
            });
            m.t.push(t);
        }
        m
    };
    let k = raft_start.min(mesh.t.len());
    (piece(&mesh.t[..k]), piece(&mesh.t[k..]))
}

struct Pillar {
    xy: Vec2,
    top: f32,
    bottom: f32,
    branches: u32,
    /// Heads it holds, its own included: a pillar carrying more is thicker.
    carried: u32,
    /// The joint of the head it was made for; a branch runs from there to the
    /// pillar's top when the two differ.
    head: Vec3,
    /// Radius of the flared foot on the plate.
    base: f32,
    /// Radius at the foot.
    radius: f32,
    /// Radius of its shaft and of its neck, from the support it was built for.
    shaft: f32,
    neck: f32,
}

/// A pillar's radius at its foot when nothing ties it to a neighbour. Tall
/// pillars standing alone sway and bend in the peel, so from 20 mm up they get
/// thicker, up to half as thick again at 50 mm.
pub fn pillar_radius(shaft_r: f32, height: f32) -> f32 {
    shaft_r * (1.0 + ((height - 20.0) / 60.0).clamp(0.0, 0.5))
}

/// A foot at height `z`: a flat disc `disc` high, if any, then narrowing to `shaft_r` up to
/// `height` above `z`.
fn add_foot(out: &mut Mesh, xy: Vec2, z: f32, r: f32, shaft_r: f32, disc: f32, height: f32) {
    if height <= 0.0 {
        return;
    }
    let disc = disc.clamp(0.0, height * 0.95);
    if disc > 0.0 {
        out.append(&make_frustum(xy.extend(z), xy.extend(z + disc), r, r, 14));
    }
    out.append(&make_frustum(xy.extend(z + disc), xy.extend(z + height), r, shaft_r, 14));
}

/// A way down that leans `degrees` from straight down, towards `turn`.
fn lean_way(degrees: f32, turn: f32) -> Vec3 {
    let (s, c) = degrees.to_radians().sin_cos();
    Vec3::new(turn.cos() * s, turn.sin() * s, -c)
}

/// The end of a support at `point` on the model: from the surface, which it sinks into by
/// `depth`, to the joint where it is as thick as the neck.
#[allow(clippy::too_many_arguments)]
fn add_tip(out: &mut Mesh, shape: TipShape, point: Vec3, normal: Vec3, depth: f32, tip_r: f32, joint: Vec3, neck_r: f32) {
    match shape {
        TipShape::Cone => out.append(&make_frustum(point - normal * depth, joint, tip_r, neck_r, 10)),
        TipShape::Ball => {
            // A ball sunk by `depth` that cuts the surface in a circle of the tip's size; no
            // larger than half as wide again, so a shallow one doesn't swell.
            let sunk = depth.max(0.02);
            let r = ((tip_r * tip_r + sunk * sunk) / (2.0 * sunk)).clamp(tip_r, tip_r * 1.5);
            let middle = point + normal * (r - depth);
            out.append(&make_sphere(middle, r, 12, 8));
            out.append(&make_frustum(middle, joint, tip_r * 0.8, neck_r, 10));
        }
    }
}

/// Room kept between any support and the model, so supports never fuse to
/// it anywhere but at their tips.
const CLEARANCE: f32 = 0.5;
/// How much thicker a pillar gets for each head it carries beyond its own,
/// as a share of its shaft, up to `MOST_THICKER`.
const THICKER_PER_HEAD: f32 = 0.1;
const MOST_THICKER: f32 = 1.3;
/// Pillars closer together than this are not braced to each other.
const BRACE_NEAREST: f32 = 3.0;
/// The furthest a short cone right beside its support may lean from upright, in degrees.
const SHORT_LEAN: f32 = 75.0;
/// How squarely a bridge has to leave the surface, as a cosine: about 78° at most.
const BRIDGE_FACING: f32 = 0.2;
/// Two ties count as different directions when they are more than 45° apart.
const TWO_WAYS_COS: f32 = 0.7071;

/// A place on a support that something placed by hand holds on to.
struct Grip {
    /// On the support's middle line.
    at: Vec3,
    pillar: Option<usize>,
    /// How thick what holds on to it may be, as a radius.
    neck: f32,
}

/// The support nearest to `spot`, if one is near enough: a pillar still to be built, or a
/// finished piece that `fits`.
fn grip(rods: &[Rod], pillars: &[Pillar], spot: Vec3, fits: impl Fn(&Rod) -> bool) -> Option<Grip> {
    let mut best: Option<(f32, Grip)> = None;
    let mut look = |rod: &Rod, pillar: Option<usize>, neck: f32| {
        let at = rod.nearest(spot);
        let off = at.distance(spot) - rod.r;
        if off <= SNAP && best.as_ref().is_none_or(|b| off < b.0) {
            best = Some((off, Grip { at, pillar, neck }));
        }
    };
    for (i, pil) in pillars.iter().enumerate() {
        let top = pil.xy.extend(pil.top);
        look(&Rod { a: top, b: pil.xy.extend(pil.bottom), r: pil.shaft, kind: RodKind::Pillar, link: None }, Some(i), pil.neck);
        if pil.head.distance(top) > 1e-3 {
            look(&Rod { a: pil.head, b: top, r: pil.neck, kind: RodKind::Branch, link: None }, None, pil.neck);
        }
    }
    for rod in rods.iter().filter(|r| fits(r)) {
        look(rod, None, rod.r);
    }
    best.map(|b| b.1)
}

/// Build the supports for these contact points alone, with nothing placed between them by hand.
#[cfg(test)]
pub fn build_structure(points: &[Target], model: &Mesh, p: &ResinProcess) -> Structure {
    build_with_links(points, &[], model, p)
}

/// Build everything from contact points and links given in printing position.
///
/// Heads follow the pinhead idea from open-source slicers: a thin tip that
/// sinks only slightly into the surface, then widens to a neck, so it snaps off
/// cleanly. Every rod is checked against the model by its full thickness plus a
/// clearance, so nothing grazes or fuses to the model. Supports only stand on the
/// model when a part would otherwise fall off and there's no path to the plate.
pub fn build_with_links(points: &[Target], links: &[SupportLink], model: &Mesh, p: &ResinProcess) -> Structure {
    let mut s = Structure::default();
    if points.is_empty() && links.is_empty() {
        return s;
    }
    let bvh = Bvh::new(model);
    // Tip, contact depth, shaft, neck and foot of one support: its own kept
    // sizes, or the print settings.
    let grow = if p.support_auto_size { size_factor(model, p.support_max_growth) } else { 1.0 };
    let sizes = |t: &Target| {
        // Kept sizes stay as they are; the settings' sizes grow with the model.
        let s = t.size.unwrap_or_else(|| {
            let s = SupportSize::of(p);
            let half = 1.0 + (grow - 1.0) * 0.5;
            SupportSize { tip_diameter: s.tip_diameter * half, pillar_diameter: s.pillar_diameter * half, base_diameter: s.base_diameter * grow, ..s }
        });
        let thick = if t.tooth { TOOTH_THICKER } else { 1.0 };
        // Under a finger, a sword or an antenna the tip is no wider than the
        // part, so its scar is no bigger than the detail it holds.
        let width = free_width(&bvh, t.pos, t.normal);
        let tip_r = (s.tip_diameter * 0.5 * thick).min(width * (p.tip_fit / 100.0) * 0.5).max(0.05);
        let depth = s.contact_depth.clamp(0.0, 1.0).min(width * 0.25);
        let shaft_r = (s.pillar_diameter * 0.5 * thick).max(tip_r);
        (tip_r, depth, shaft_r, (shaft_r * (p.branch_thickness / 100.0)).max(tip_r * 1.4), s.base_diameter * 0.5)
    };
    let sides = 10;
    // Without a slab under them pillars stand on the plate itself.
    let slab = p.raft && p.raft_type != RaftType::WallOnly;
    let base_z = if slab { p.raft_height * 0.5 } else { 0.0 };
    // Feet stand on the plate, or on top of the raft when they are asked for there.
    let feet_at = if slab { p.base_on_raft.then_some(p.raft_height) } else { Some(0.0) };
    let foot_height = p.base_disc.max(0.0) + p.base_cone.max(0.05);
    // How far a head and a branch may lean.
    let head_lean = p.tip_lean.clamp(0.0, 80.0).to_radians();
    let max_lean = p.branch_lean.clamp(10.0, 75.0).to_radians();

    // A straight rod of radius `r` from a to b stays clear of the model when
    // its centre line and lines along its sides all miss it. `strict` also
    // checks its sides directly (see below).
    let clear_rod = |a: Vec3, b: Vec3, r: f32, strict: bool| -> bool {
        let d = b - a;
        let len = d.length();
        if len < 1e-3 {
            return true;
        }
        let dir = d / len;
        let helper = if dir.z.abs() < 0.9 { Vec3::Z } else { Vec3::X };
        let u = dir.cross(helper).normalize();
        let w = dir.cross(u);
        let reach = r + CLEARANCE;
        if bvh.cast(a, dir, len).is_some() {
            return false;
        }
        let ring: Vec<Vec3> = (0..8)
            .map(|k| {
                let an = k as f32 / 8.0 * std::f32::consts::TAU;
                u * an.cos() + w * an.sin()
            })
            .collect();
        // Lines along the rod's sides catch the model crossing its path. A side
        // line that starts inside the model crosses nothing, though, so casts
        // outward from the centre line also check the rod's sides directly.
        ring.iter().all(|off| bvh.cast(a + *off * reach, dir, len).is_none())
            && (!strict
                || [0.0f32, 0.5, 1.0].iter().all(|t| {
                    let c = a + d * *t;
                    ring.iter().all(|off| bvh.cast(c, *off, reach).is_none())
                }))
    };
    let clear = |a: Vec3, b: Vec3, r: f32| clear_rod(a, b, r, true);
    // A pillar from here straight down to the plate.
    let drops_clear = |from: Vec3, shaft_r: f32| clear(from, Vec3::new(from.x, from.y, base_z), shaft_r);

    // Highest points first, so lower ones can attach to pillars that exist.
    let mut ordered: Vec<Target> = points.to_vec();
    // Those joined to another by hand come last, in the order they were placed: by then what
    // they join is there.
    ordered.sort_by(|a, b| match (a.attach, b.attach) {
        (Some(_), Some(_)) => std::cmp::Ordering::Equal,
        _ => a.attach.is_some().cmp(&b.attach.is_some()).then(b.pos.z.total_cmp(&a.pos.z)),
    });

    let mut pillars: Vec<Pillar> = Vec::new();
    let mut out = Mesh::default();
    for t in ordered {
        let (point, normal) = (t.pos, t.normal.normalize_or_zero());
        let (tip_r, depth, shaft_r, neck_r, base_r) = sizes(&t);
        let hold = t.attach.and_then(|spot| grip(&s.rods, &pillars, spot, Rod::takes_branches));
        // Where a branch from here meets the support chosen by hand: at the spot clicked, or
        // further down a pillar when it would lean too far.
        let meets = |from: Vec3, steep: f32| {
            let g = hold.as_ref()?;
            let most = from.z - from.truncate().distance(g.at.truncate()) / steep.tan();
            match g.pillar {
                Some(i) => {
                    let z = g.at.z.min(most);
                    (z > pillars[i].bottom + shaft_r * 2.0).then(|| g.at.truncate().extend(z))
                }
                None => (g.at.z <= most).then_some(g.at),
            }
        };
        // Right beside that support one short cone is enough.
        let short = meets(point, SHORT_LEAN.to_radians()).filter(|join| {
            let way = (*join - point).normalize_or_zero();
            let start = point + way * (tip_r * 2.0 + CLEARANCE).min(p.tip_length * 0.5);
            point.distance(*join) <= p.tip_length * 2.0 && way.dot(normal) > 0.0 && clear_rod(start, *join, neck_r, false)
        });
        if let Some(join) = short {
            add_tip(&mut out, p.tip_shape, point, normal, depth, tip_r, join, neck_r);
            s.rods.push(Rod { a: point, b: join, r: neck_r, kind: RodKind::Branch, link: None });
            s.branches += 1;
            if let Some(i) = hold.as_ref().and_then(|g| g.pillar) {
                pillars[i].branches += 1;
                pillars[i].carried += 1;
            }
            continue;
        }
        // Leave along the surface's own direction, but never lean further
        // from straight down than the critical angle.
        let flat = Vec3::new(normal.x, normal.y, 0.0);
        let mut dir = if normal.z < -head_lean.cos() {
            normal
        } else if flat.length() > 1e-3 {
            (flat.normalize() * head_lean.sin() - Vec3::Z * head_lean.cos()).normalize()
        } else {
            -Vec3::Z
        };
        if dir == Vec3::ZERO {
            dir = -Vec3::Z;
        }
        let mut tries: Vec<Vec3> = vec![dir, -Vec3::Z];
        let most = p.tip_lean.clamp(0.0, 80.0);
        for lean in [most * 2.0 / 3.0, most] {
            let (sl, cl) = lean.to_radians().sin_cos();
            for k in 0..12 {
                let a = k as f32 / 12.0 * std::f32::consts::TAU;
                tries.push(Vec3::new(a.cos() * sl, a.sin() * sl, -cl));
            }
        }
        // The thin tip may sit right against the surface; from just past it the
        // head must be clear by its full width.
        let head_clear = |d: &Vec3, strict: bool| {
            let start = point + *d * (tip_r * 2.0 + CLEARANCE).min(p.tip_length * 0.5);
            clear_rod(start, point + *d * p.tip_length, neck_r, strict)
        };
        // A part that would fall off may take a head through a tight gap.
        let leave = tries.iter().copied().find(|d| d.dot(normal) > -0.2 && head_clear(d, true));
        let leave = leave.or_else(|| if t.critical { tries.iter().copied().find(|d| d.dot(normal) > -0.2 && head_clear(d, false)) } else { None });
        let Some(leave) = leave else {
            s.unreachable += t.critical as usize;
            s.skipped += (!t.critical) as usize;
            if t.critical {
                s.unreachable_at.push(t.pos);
            }
            continue;
        };
        let mut joint = point + leave * p.tip_length;
        if joint.z < base_z + shaft_r {
            joint.z = base_z + shaft_r;
        }

        // A branch to the support chosen by hand.
        if let Some(join) = meets(joint, max_lean).filter(|join| clear(joint, *join, neck_r)) {
            add_tip(&mut out, p.tip_shape, point, normal, depth, tip_r, joint, neck_r);
            out.append(&make_sphere(joint, neck_r, sides, 5));
            out.append(&make_frustum(joint, join, neck_r, neck_r, sides));
            out.append(&make_sphere(join, neck_r, sides, 5));
            s.rods.push(Rod { a: joint, b: join, r: neck_r, kind: RodKind::Branch, link: None });
            s.branches += 1;
            if let Some(i) = hold.as_ref().and_then(|g| g.pillar) {
                pillars[i].branches += 1;
                pillars[i].carried += 1;
            }
            continue;
        }

        if t.attach.is_some() {
            s.apart.push(point);
        }

        // Find where this head can go before adding anything for it.
        // Option 1: join a nearby pillar with a branch at the critical angle.
        let mut plan: Option<(Vec3, Option<usize>)> = None;
        let mut candidates: Vec<(usize, f32)> = pillars
            .iter()
            .enumerate()
            // A support never hangs off a pillar thinner than its own.
            .filter(|(_, pil)| pil.branches < p.branch_count && pil.shaft >= shaft_r)
            .map(|(i, pil)| (i, pil.xy.distance(joint.truncate())))
            .filter(|(_, d)| *d <= p.branch_merge)
            .collect();
        candidates.sort_by(|a, b| a.1.total_cmp(&b.1));
        for (i, d) in candidates {
            let pil = &pillars[i];
            let join = Vec3::new(pil.xy.x, pil.xy.y, joint.z - d / max_lean.tan());
            if join.z > pil.bottom + shaft_r * 2.0 && join.z < pil.top && clear(joint, join, neck_r) {
                plan = Some((join, Some(i)));
                break;
            }
        }
        // Option 2: meet a neighbour that went straight down halfway, both
        // leaning in, and share one pillar from there. Close to the plate a
        // single branch can't reach the other pillar, but two halves can.
        let mut pair: Option<usize> = None;
        if plan.is_none() && p.branch_count > 0 {
            let mut near_heads: Vec<(usize, f32)> = pillars
                .iter()
                .enumerate()
                .filter(|(_, pil)| pil.carried == 1 && pil.head.z == pil.top && pil.head.truncate() == pil.xy && pil.shaft >= shaft_r * 0.8 && pil.shaft <= shaft_r * 1.25)
                .map(|(i, pil)| (i, pil.xy.distance(joint.truncate())))
                .filter(|(_, d)| *d > 1e-3 && *d <= p.branch_merge)
                .collect();
            near_heads.sort_by(|a, b| a.1.total_cmp(&b.1));
            for (i, d) in near_heads {
                let other = pillars[i].head;
                let half = d * 0.5;
                let meet = ((joint.truncate() + other.truncate()) * 0.5).extend(joint.z.min(other.z) - half / max_lean.tan());
                let wide = shaft_r.max(pillars[i].shaft);
                // Above the flared foot, or just above the raft.
                let lowest = base_z + if slab { 0.0 } else { foot_height } + wide * 2.0;
                if meet.z > lowest && clear(joint, meet, neck_r) && clear(other, meet, pillars[i].neck) && drops_clear(meet, wide) {
                    plan = Some((meet, Some(i)));
                    pair = Some(i);
                    break;
                }
            }
        }
        // Option 3: straight down, or one leaning step to a clear spot first.
        if plan.is_none() {
            if drops_clear(joint, shaft_r) {
                plan = Some((joint, None));
            } else {
                'search: for dist in [1.5f32, 3.0, 5.0, 8.0, 11.0, 15.0] {
                    for k in 0..16 {
                        let an = k as f32 / 16.0 * std::f32::consts::TAU;
                        let cand = joint + Vec3::new(an.cos() * dist, an.sin() * dist, -dist / max_lean.tan());
                        if cand.z < base_z + shaft_r * 2.0 {
                            continue;
                        }
                        if clear(joint, cand, neck_r) && drops_clear(cand, shaft_r) {
                            plan = Some((cand, None));
                            break 'search;
                        }
                    }
                }
            }
        }

        // A spot that only fills in a surface can be skipped; its neighbours
        // hold that area. A part that would fall off can stand on the model.
        let landing = if plan.is_none() {
            if !t.critical || !p.supports_on_model {
                s.unreachable += t.critical as usize;
                s.skipped += (!t.critical) as usize;
                if t.critical {
                    s.unreachable_at.push(t.pos);
                }
                continue;
            }
            // The last resort for a part that would fall off: a tight gap
            // is accepted here, since holding the part matters more.
            let stands = |way: Vec3| match bvh.cast(joint, way, (joint.z + 1.0) / -way.z) {
                Some(hit) if hit.normal.dot(-way) > 0.3 && clear_rod(joint, hit.point - way * (p.tip_length * 0.5), neck_r, false) => Some((hit.point, way)),
                _ => None,
            };
            // Straight down, else the shortest way that leans no more than allowed.
            let leaning = || {
                let most = p.model_lean.clamp(0.0, 60.0);
                let ways = [0.5, 1.0].into_iter().filter(|_| most > 0.0).flat_map(|share| (0..12).map(move |k| lean_way(most * share, k as f32 / 12.0 * std::f32::consts::TAU)));
                ways.filter_map(stands).min_by(|a, b| a.0.distance(joint).total_cmp(&b.0.distance(joint)))
            };
            match stands(-Vec3::Z).or_else(leaning) {
                Some(found) => Some(found),
                None => {
                    s.unreachable += 1;
                    s.unreachable_at.push(t.pos);
                    continue;
                }
            }
        } else {
            None
        };

        // The head: thin tip sinking `depth` into the surface, widening to a neck.
        add_tip(&mut out, p.tip_shape, point, normal, depth, tip_r, joint, neck_r);
        out.append(&make_sphere(joint, neck_r, sides, 5));

        if let Some((ground, way)) = landing {
            // Standing on the model, the foot is another small tip, so it
            // snaps off the same way.
            let knee = ground - way * (p.tip_length * 0.5);
            out.append(&make_frustum(joint, knee, neck_r, neck_r, sides));
            out.append(&make_sphere(knee, neck_r, sides, 5));
            out.append(&make_frustum(knee, ground + way * depth, neck_r, tip_r, sides));
            s.rods.push(Rod { a: joint, b: knee, r: neck_r, kind: RodKind::Branch, link: None });
            s.landed_on_model += 1;
            continue;
        }
        let Some((top, joined)) = plan else { continue };
        if let Some(i) = pair {
            // The neighbour's pillar moves to the meeting point; its own head
            // reaches it with a branch drawn with the pillar below.
            out.append(&make_frustum(joint, top, neck_r, neck_r, sides));
            out.append(&make_sphere(top, neck_r, sides, 5));
            s.rods.push(Rod { a: joint, b: top, r: neck_r, kind: RodKind::Branch, link: None });
            let pil = &mut pillars[i];
            pil.xy = top.truncate();
            pil.top = top.z;
            pil.shaft = pil.shaft.max(shaft_r);
            pil.neck = pil.neck.max(neck_r);
            pil.base = pil.base.max(base_r);
            pil.branches += 1;
            pil.carried += 1;
            s.branches += 1;
            continue;
        }
        if let Some(i) = joined {
            out.append(&make_frustum(joint, top, neck_r, neck_r, sides));
            out.append(&make_sphere(top, neck_r, sides, 5));
            s.rods.push(Rod { a: joint, b: top, r: neck_r, kind: RodKind::Branch, link: None });
            pillars[i].branches += 1;
            pillars[i].carried += 1;
            s.branches += 1;
            continue;
        }
        pillars.push(Pillar {
            xy: top.truncate(),
            top: top.z,
            bottom: base_z,
            branches: 0,
            carried: 1,
            head: joint,
            base: base_r,
            radius: shaft_r,
            shaft: shaft_r,
            neck: neck_r,
        });
        s.pillars += 1;
    }

    // Each pillar, now that it knows what it carries: a branch from the head's
    // joint to the pillar's top if they differ, and a shaft thicker for every
    // head it holds as long as that stays clear of the model.
    for pil in pillars.iter_mut() {
        let top = pil.xy.extend(pil.top);
        if pil.head.distance(top) > 1e-3 {
            out.append(&make_frustum(pil.head, top, pil.neck, pil.neck, sides));
            out.append(&make_sphere(top, pil.neck, sides, 5));
            s.rods.push(Rod { a: pil.head, b: top, r: pil.neck, kind: RodKind::Branch, link: None });
            s.branches += 1;
        }
        let grow = (1.0 + THICKER_PER_HEAD * (pil.carried - 1) as f32).min(MOST_THICKER);
        let grow = if grow > 1.0 && drops_clear(top, pil.shaft * grow) { grow } else { 1.0 };
        pil.shaft *= grow;
        pil.neck *= grow;
    }

    // Cross-bracing keeps tall pillars from swaying in the peel.
    let tall: Vec<bool> = pillars.iter().map(|pil| pil.top - pil.bottom >= p.brace_from).collect();
    // Pillars tied to a neighbour or propped by a kickstand: the ties keep them
    // from swaying, so they stay as thick as their shaft all the way down.
    let mut held = vec![false; pillars.len()];
    let mut kick_feet: Vec<(Vec2, f32)> = Vec::new();
    let tie = |out: &mut Mesh, s: &mut Structure, i: usize, j: usize| -> bool {
        let d = pillars[i].xy.distance(pillars[j].xy);
        let top = pillars[i].top.min(pillars[j].top) - 2.0;
        let mut z = pillars[i].bottom.max(pillars[j].bottom) + p.brace_start.max(0.0);
        let mut left = true;
        let mut built = false;
        let thinner = pillars[i].shaft.min(pillars[j].shaft);
        let brace_r = if p.brace_diameter > 0.0 { (p.brace_diameter * 0.5).min(thinner) } else { pillars[i].neck.min(pillars[j].neck) * 0.7 };
        while z + d < top {
            let ways: &[(usize, usize)] = match p.brace_pattern {
                BracePattern::Zigzag if left => &[(i, j)],
                BracePattern::Zigzag => &[(j, i)],
                BracePattern::Single => &[(i, j)],
                BracePattern::Cross => &[(i, j), (j, i)],
            };
            for &(a, b) in ways {
                let from = Vec3::new(pillars[a].xy.x, pillars[a].xy.y, z);
                let to = Vec3::new(pillars[b].xy.x, pillars[b].xy.y, z + d);
                if clear(from, to, brace_r) {
                    out.append(&make_frustum(from, to, brace_r, brace_r, 8));
                    s.rods.push(Rod { a: from, b: to, r: brace_r, kind: RodKind::Brace, link: None });
                    s.braces += 1;
                    built = true;
                }
            }
            z += d + p.brace_gap.max(0.0);
            left = !left;
        }
        built
    };
    // The foot of a strut leaning at 45° from `height` above the plate, the first of these ways
    // that is clear.
    let strut_foot = |from: Vec3, height: f32, strut_r: f32, ways: Vec<Vec2>| {
        ways.into_iter().find_map(|w| {
            let foot = (from.truncate() + w * height).extend(base_z);
            (clear(from, foot + Vec3::Z * strut_r, strut_r) && drops_clear(foot + Vec3::Z * (strut_r * 2.0), strut_r)).then_some(foot)
        })
    };
    let strut = |out: &mut Mesh, s: &mut Structure, from: Vec3, foot: Vec3, strut_r: f32, base: f32, link: Option<usize>| {
        out.append(&make_frustum(from, foot, strut_r, strut_r * 1.5, sides));
        out.append(&make_sphere(from, strut_r, sides, 5));
        if let Some(z) = feet_at {
            add_foot(out, foot.truncate(), z, base * 0.7, strut_r * 1.5, p.base_disc, foot_height);
        }
        s.rods.push(Rod { a: from, b: foot, r: strut_r, kind: RodKind::Kickstand, link });
        s.kickstands += 1;
    };
    let around = || -> Vec<Vec2> { (0..12).map(|k| Vec2::from_angle(k as f32 / 12.0 * std::f32::consts::TAU)).collect() };
    match p.bracing {
        Bracing::Off => {}
        Bracing::Light => {
            let mut used = vec![0u8; pillars.len()];
            // Two pillars nearest to each other are each other's choice. A zigzag from both
            // sides makes an X; the other patterns are whole with one.
            let mut done: Vec<(usize, usize)> = Vec::new();
            for i in 0..pillars.len() {
                if !tall[i] {
                    continue;
                }
                let mut nearest: Option<(usize, f32)> = None;
                for j in 0..pillars.len() {
                    if i == j || used[j] >= 2 {
                        continue;
                    }
                    let d = pillars[i].xy.distance(pillars[j].xy);
                    if (BRACE_NEAREST..p.brace_reach).contains(&d) && nearest.map(|n| d < n.1).unwrap_or(true) {
                        nearest = Some((j, d));
                    }
                }
                let Some((j, _)) = nearest else { continue };
                if p.brace_pattern != BracePattern::Zigzag {
                    if done.contains(&(i.min(j), i.max(j))) {
                        continue;
                    }
                    done.push((i.min(j), i.max(j)));
                }
                used[i] += 1;
                used[j] += 1;
                if tie(&mut out, &mut s, i, j) {
                    held[i] = true;
                    held[j] = true;
                }
            }
        }
        Bracing::Full => {
            // Each tall pillar picks its nearest neighbours in turn, skipping
            // one that lies along a direction it is already tied in.
            let mut ties: Vec<(usize, usize)> = Vec::new();
            for i in (0..pillars.len()).filter(|&i| tall[i]) {
                let mut near: Vec<(usize, f32)> = (0..pillars.len())
                    .filter(|&j| j != i && pillars[j].top - pillars[j].bottom >= p.brace_from * 0.6)
                    .map(|j| (j, pillars[i].xy.distance(pillars[j].xy)))
                    .filter(|(_, d)| (BRACE_NEAREST..p.brace_reach).contains(d))
                    .collect();
                near.sort_by(|a, b| a.1.total_cmp(&b.1));
                let mut dirs: Vec<Vec2> = ties.iter().filter_map(|&(a, b)| if a == i { Some(b) } else if b == i { Some(a) } else { None }).map(|j| (pillars[j].xy - pillars[i].xy).normalize()).collect();
                for (j, _) in near {
                    if dirs.len() >= 2 {
                        break;
                    }
                    let dir = (pillars[j].xy - pillars[i].xy).normalize();
                    if ties.contains(&(i.min(j), i.max(j))) || dirs.iter().any(|d| d.dot(dir).abs() > TWO_WAYS_COS) {
                        continue;
                    }
                    ties.push((i.min(j), i.max(j)));
                    dirs.push(dir);
                }
            }
            let mut tied: Vec<Vec<Vec2>> = vec![Vec::new(); pillars.len()];
            for (i, j) in ties {
                if tie(&mut out, &mut s, i, j) {
                    held[i] = true;
                    held[j] = true;
                    tied[i].push((pillars[j].xy - pillars[i].xy).normalize());
                    tied[j].push((pillars[i].xy - pillars[j].xy).normalize());
                }
            }
            // A tall pillar not held in two directions gets a kickstand: a strut
            // from half way up, leaning at 45° down to the plate, across the
            // direction it is tied in.
            for i in (0..pillars.len()).filter(|&i| tall[i]) {
                let two_ways = tied[i].iter().any(|a| tied[i].iter().any(|b| a.dot(*b).abs() < TWO_WAYS_COS));
                if two_ways {
                    continue;
                }
                let pil = &pillars[i];
                let height = (pil.top - pil.bottom) * 0.5;
                let from = pil.xy.extend(pil.bottom + height);
                let strut_r = pil.neck * 0.8;
                let across = tied[i].first().map(|d| d.perp());
                let mut ways = around();
                if let Some(a) = across {
                    ways.sort_by(|x, y| y.dot(a).abs().total_cmp(&x.dot(a).abs()));
                }
                match strut_foot(from, height, strut_r, ways) {
                    Some(foot) => {
                        strut(&mut out, &mut s, from, foot, strut_r, pil.base, None);
                        kick_feet.push((foot.truncate(), strut_r * 1.5));
                        held[i] = true;
                    }
                    None => s.unbraced += 1,
                }
            }
        }
    }

    // What was placed by hand between supports and parts of the model.
    for (k, link) in links.iter().enumerate() {
        let built = match *link {
            SupportLink::Bridge { from, from_normal, to, to_normal } => {
                let ends = [(from, from_normal), (to, to_normal)].map(|(p, n)| Target::from((Vec3::from(p), Vec3::from(n).normalize_or_zero())));
                add_bridge(&mut out, &mut s, k, &ends, &sizes, &|a, b, r| clear_rod(a, b, r, false), p)
            }
            SupportLink::Brace { from, to } => {
                let ends = [from, to].map(|e| grip(&s.rods, &pillars, e.into(), Rod::takes_braces));
                match ends {
                    [Some(a), Some(b)] if a.at.distance(b.at) >= 1.0 && (a.pillar.is_none() || a.pillar != b.pillar) => {
                        let thinner = a.neck.min(b.neck);
                        let r = if p.brace_diameter > 0.0 { (p.brace_diameter * 0.5).min(thinner) } else { thinner * 0.7 };
                        let free = clear(a.at, b.at, r);
                        if free {
                            out.append(&make_frustum(a.at, b.at, r, r, 8));
                            s.rods.push(Rod { a: a.at, b: b.at, r, kind: RodKind::Brace, link: Some(k) });
                            s.braces += 1;
                            for i in [a.pillar, b.pillar].into_iter().flatten() {
                                held[i] = true;
                            }
                        }
                        free
                    }
                    _ => false,
                }
            }
            SupportLink::Kickstand { at } => grip(&s.rods, &pillars, at.into(), Rod::takes_braces).is_some_and(|g| {
                let strut_r = g.neck * 0.8;
                let height = g.at.z - base_z;
                // Towards the side that was clicked first, then further and further round.
                let side = (Vec3::from(at) - g.at).truncate().normalize_or_zero();
                let mut ways = around();
                ways.sort_by(|a, b| b.dot(side).total_cmp(&a.dot(side)));
                let foot = if height > strut_r * 4.0 { strut_foot(g.at, height, strut_r, ways) } else { None };
                if let Some(foot) = foot {
                    let base = g.pillar.map_or(p.base_diameter * 0.5, |i| pillars[i].base);
                    strut(&mut out, &mut s, g.at, foot, strut_r, base, Some(k));
                    kick_feet.push((foot.truncate(), strut_r * 1.5));
                    if let Some(i) = g.pillar {
                        held[i] = true;
                    }
                }
                foot.is_some()
            }),
        };
        if !built {
            s.loose.push(k);
        }
    }

    // The shafts down to the plate. One standing on its own gets thicker
    // towards its foot when it is tall, so it doesn't sway in the peel.
    for (pil, &held) in pillars.iter_mut().zip(&held) {
        let top = pil.xy.extend(pil.top);
        let foot = Vec3::new(top.x, top.y, base_z);
        let foot_r = if held { pil.shaft } else { pillar_radius(pil.shaft, top.z - base_z) };
        out.append(&make_frustum(top, foot, pil.neck, foot_r, sides));
        if let Some(z) = feet_at {
            // Flared foot so it grips the build plate.
            add_foot(&mut out, pil.xy, z, pil.base.max(foot_r * 1.5), foot_r, p.base_disc, foot_height.min(top.z - z));
        }
        pil.radius = foot_r;
        s.rods.push(Rod { a: top, b: foot, r: foot_r, kind: RodKind::Pillar, link: None });
    }

    s.raft_start = out.t.len();
    // A raft ties all the feet together on the plate.
    if p.raft && !pillars.is_empty() {
        let feet: Vec<(DVec2, f64)> = pillars
            .iter()
            // A foot on the raft, or between its walls, needs the room its own width takes.
            .map(|pil| (pil.xy, if p.base_on_raft || !slab { pil.radius.max(pil.base - p.raft_margin) } else { pil.radius }))
            .chain(kick_feet.iter().copied())
            .map(|(xy, r)| (DVec2::new(xy.x as f64, xy.y as f64), (r + p.raft_margin) as f64))
            .collect();
        out.append(&build_raft(&feet, (p.base_diameter * 0.5) as f64, &on_the_plate(model, raft_reach(p) + CLEARANCE), p));
    }
    s.mesh = out;
    s
}

/// A bridge from one spot on the model to another, straight across, with a tip at each end. A
/// short one is a single body; a longer one is thicker in the middle. Returns whether there was
/// a clear way for it.
fn add_bridge(out: &mut Mesh, s: &mut Structure, link: usize, ends: &[Target; 2], sizes: &dyn Fn(&Target) -> (f32, f32, f32, f32, f32), clear: &dyn Fn(Vec3, Vec3, f32) -> bool, p: &ResinProcess) -> bool {
    let [a, b] = ends;
    let len = a.pos.distance(b.pos);
    let way = (b.pos - a.pos).normalize_or_zero();
    let (ca, cb) = (way.dot(a.normal), -way.dot(b.normal));
    // It has to leave both surfaces, not run along them or into them.
    if len < 0.5 || ca < BRIDGE_FACING || cb < BRIDGE_FACING {
        return false;
    }
    let ((tip_a, depth_a, shaft_a, neck_a, _), (tip_b, depth_b, shaft_b, neck_b, _)) = (sizes(a), sizes(b));
    let neck = neck_a.min(neck_b);
    // The thin ends may sit right against the surfaces. On a slanted one the full width comes
    // free a little further out.
    let room = |tip: f32, c: f32| ((tip * 2.0 + CLEARANCE).min(p.tip_length * 0.5) + (neck + CLEARANCE) * (1.0 - c * c).max(0.0).sqrt() / c).min(len * 0.4);
    if !clear(a.pos + way * room(tip_a, ca), b.pos - way * room(tip_b, cb), neck) {
        return false;
    }
    let middle = (a.pos + b.pos) * 0.5;
    if len <= p.tip_length * 3.0 {
        add_tip(out, p.tip_shape, a.pos, a.normal, depth_a, tip_a, middle, neck);
        add_tip(out, p.tip_shape, b.pos, b.normal, depth_b, tip_b, middle, neck);
        out.append(&make_sphere(middle, neck, 10, 5));
        s.rods.push(Rod { a: a.pos, b: b.pos, r: neck, kind: RodKind::Bridge, link: Some(link) });
        return true;
    }
    let (ja, jb) = (a.pos + way * p.tip_length, b.pos - way * p.tip_length);
    let shaft = shaft_a.min(shaft_b);
    let wide = if clear(ja, jb, shaft) { shaft } else { neck };
    add_tip(out, p.tip_shape, a.pos, a.normal, depth_a, tip_a, ja, neck);
    add_tip(out, p.tip_shape, b.pos, b.normal, depth_b, tip_b, jb, neck);
    for j in [ja, jb] {
        out.append(&make_sphere(j, neck, 10, 5));
        out.append(&make_frustum(j, middle, neck, wide, 10));
    }
    out.append(&make_sphere(middle, wide, 10, 5));
    s.rods.push(Rod { a: a.pos, b: b.pos, r: wide, kind: RodKind::Bridge, link: Some(link) });
    true
}

/// How high the raft must keep clear of the model.
fn raft_reach(p: &ResinProcess) -> f32 {
    match p.raft_type {
        RaftType::Solid | RaftType::Lines | RaftType::Wall => p.raft_height,
        RaftType::LinesWall => p.raft_height + p.raft_wall_height,
        RaftType::WallOnly => p.raft_wall_height,
    }
}

/// A size in mm for the polygon helpers, without the noise a conversion from f32 leaves
/// (1.2 would become 1.2000000476837158).
fn mm(v: f32) -> f64 {
    (v as f64 * 1e4).round() / 1e4
}

/// What the model covers up to `height` above the plate, grown by the
/// clearance: a raft kept out of it can't fuse to a model standing on the plate.
fn on_the_plate(model: &Mesh, height: f32) -> geom::Region {
    let (mn, _) = model.bounds();
    if model.is_empty() || mn.z > height {
        return Vec::new();
    }
    let steps = 4;
    let zs: Vec<f64> = (0..steps).map(|k| (mn.z.max(0.0) + (height - mn.z.max(0.0)) * (k as f32 + 0.5) / steps as f32) as f64).collect();
    let (loops, _) = crate::slicing::slice_mesh(model, &zs);
    let region: geom::Region = loops.iter().flatten().filter(|l| l.len() >= 3).map(|l| geom::path_from(l)).collect();
    geom::offset_round(&geom::union(&region), CLEARANCE as f64)
}

/// The raft under all pillar feet: a convex outline around them, optionally
/// with a sloped outer edge and round vent holes between the pillars. It keeps
/// out of `keep_clear`, where the model itself stands on the plate.
pub fn build_raft(feet: &[(DVec2, f64)], base_r: f64, keep_clear: &geom::Region, p: &ResinProcess) -> Mesh {
    let circles: geom::Region = feet.iter().map(|(c, r)| geom::circle(*c, *r, 16)).collect();
    let hull = convex_hull(&circles);
    if hull.len() < 3 {
        return Mesh::default();
    }
    let hull_region: geom::Region = vec![geom::path_from(&hull)];
    let h = p.raft_height.max(0.1);

    // Vent holes are round and sit on a staggered grid, which leaves even webs
    // between them and takes out the most resin. They stay clear of every
    // pillar base and of the raft's rim, so the raft keeps its strength where
    // it matters.
    let mut vents: geom::Region = Vec::new();
    if p.raft_vents && p.raft_vent_width > 0.2 && p.raft_type != RaftType::WallOnly {
        let d = p.raft_vent_width as f64;
        let pitch = (p.raft_vent_pitch as f64).max(d + 0.8);
        // A hole whose centre lies inside this inset sits fully inside the rim.
        let rim = geom::offset(&hull_region, -((p.raft_margin as f64).max(1.0) + d * 0.5));
        let inside = geom::EdgeIndex::new(&rim);
        if let (Some((mn, mx)), false) = (geom::bbox(&rim), inside.is_empty()) {
            let keep_out = base_r + 0.8 + d * 0.5;
            let row = pitch * 3f64.sqrt() * 0.5;
            let centre = (mn + mx) * 0.5;
            let rows = ((mx.y - mn.y) * 0.5 / row).ceil() as i64;
            let cols = ((mx.x - mn.x) * 0.5 / pitch).ceil() as i64 + 1;
            for j in -rows..=rows {
                let shift = if j.rem_euclid(2) == 1 { pitch * 0.5 } else { 0.0 };
                for i in -cols..=cols {
                    let c = DVec2::new(centre.x + i as f64 * pitch + shift, centre.y + j as f64 * row);
                    if inside.inside(c) && feet.iter().all(|(f, _)| f.distance(c) > keep_out) {
                        vents.push(geom::circle(c, d * 0.5, 16));
                    }
                }
            }
        }
    }

    // The slope is a few nested slabs, wide and short at the bottom and
    // narrow and tall on top. They overlap, which the slicer reads as one solid.
    let chamfer = (p.raft_chamfer as f64).clamp(0.0, 3.0);
    let steps = if chamfer > 0.05 { ((chamfer / 0.25).ceil() as usize).clamp(2, 6) } else { 1 };
    // A raft of lines: bars across, tied together by a solid rim and a solid
    // disc under every foot. Resin flows between the bars.
    let mut low_bars: geom::Region = Vec::new();
    let lines: Option<geom::Region> = p.raft_type.has_lines().then(|| {
        let gap = (p.raft_vent_width as f64).max(0.5);
        let line = mm(p.raft_line_width).max(0.2);
        let mut bars = geom::stroke(&geom::hatch(&geom::offset(&hull_region, chamfer + 1.0), 0.0, gap + line, 0.0), line * 0.5);
        // Bars lower than the raft: the rim and the discs keep its full height.
        if p.raft_line_height > 0.0 && p.raft_line_height < h {
            low_bars = geom::inter(&hull_region, &bars);
            bars.clear();
        }
        let rim = geom::diff(&geom::offset(&hull_region, chamfer + 1.0), &geom::offset(&hull_region, -RAFT_RIM));
        let discs: geom::Region = feet.iter().map(|(c, r)| geom::circle(*c, *r, 16)).collect();
        geom::union(&[bars, rim, discs].concat())
    });
    let mut mesh = Mesh::default();
    if !low_bars.is_empty() {
        let bars = if keep_clear.is_empty() { low_bars } else { geom::diff(&low_bars, keep_clear) };
        mesh.append(&extrude_region(&bars, 0.0, p.raft_line_height));
    }
    let steps = if p.raft_type == RaftType::WallOnly { 0 } else { steps };
    for k in 0..steps {
        let grow = if steps > 1 { chamfer * (1.0 - k as f64 / (steps - 1) as f64) } else { 0.0 };
        let top = h * (k + 1) as f32 / steps as f32;
        let outline = geom::offset(&hull_region, grow);
        let region = match &lines {
            Some(l) => geom::inter(&outline, l),
            None if vents.is_empty() => outline,
            None => geom::diff(&outline, &vents),
        };
        let region = if keep_clear.is_empty() { region } else { geom::diff(&region, keep_clear) };
        mesh.append(&extrude_region(&region, 0.0, top));
    }
    // A low wall standing on the raft's rim stiffens it against bending in the
    // peel; gaps in it every few millimetres let the resin drain out.
    if p.raft_type.has_wall() && p.raft_wall_height > 0.0 {
        let thick = mm(p.raft_wall_thickness).max(0.2);
        let ring = geom::diff(&hull_region, &geom::offset(&hull_region, -thick));
        let gap = if p.raft_wall_gap > 0.0 { p.raft_wall_gap } else { p.raft_vent_width };
        let gaps = wall_gaps(&hull, (gap as f64).max(0.5), thick, mm(p.raft_wall_gap_every));
        let wall = geom::diff(&ring, &gaps);
        let wall = if keep_clear.is_empty() { wall } else { geom::diff(&wall, keep_clear) };
        let from = if p.raft_type == RaftType::WallOnly { 0.0 } else { h };
        mesh.append(&extrude_region(&wall, (from - 0.01).max(0.0), from + p.raft_wall_height));
    }
    mesh
}

/// Width of the solid rim of a raft of lines, in mm.
const RAFT_RIM: f64 = 1.5;

/// Squares of side `width` centred on the outline every `every` mm along it,
/// big enough to cut through a wall `thick` mm wide.
fn wall_gaps(outline: &[DVec2], width: f64, thick: f64, every: f64) -> geom::Region {
    let n = outline.len();
    let length: f64 = (0..n).map(|i| outline[i].distance(outline[(i + 1) % n])).sum();
    let count = ((length / every.max(width + 0.5)).round() as usize).max(3);
    let step = length / count as f64;
    let (mut out, mut walked, mut next) = (Vec::new(), 0.0, step * 0.5);
    for i in 0..n {
        let (a, b) = (outline[i], outline[(i + 1) % n]);
        let len = a.distance(b);
        while next <= walked + len && out.len() < count {
            let c = a.lerp(b, (next - walked) / len.max(1e-9));
            let half = DVec2::splat(width * 0.5).max(DVec2::splat(thick));
            let along = (b - a).normalize_or_zero();
            // A slot across the wall: `width` along the rim, wider than the wall across it.
            let across = along.perp();
            let corners = [c - along * width * 0.5 - across * half.y * 2.0, c + along * width * 0.5 - across * half.y * 2.0, c + along * width * 0.5 + across * half.y * 2.0, c - along * width * 0.5 + across * half.y * 2.0];
            out.push(geom::path_from(&corners));
            next += step;
        }
        walked += len;
    }
    out
}

/// A good height to lift a model to for its supports: more room under a model
/// with a large footprint, so its supports can branch, join and be braced.
/// Never below the lift set, and at most 15 mm unless more is set.
pub fn auto_lift(model: &Mesh, p: &ResinProcess) -> f32 {
    let least = p.lift_from_plate.max(0.0);
    if model.is_empty() {
        return least;
    }
    let (mn, mx) = model.bounds();
    let footprint = (mx - mn).truncate().length();
    (3.0 + footprint * 0.1).clamp(least, least.max(15.0))
}

/// Stand a flat region (with any holes) up into a solid between two heights.
pub fn extrude_region(region: &geom::Region, z0: f32, z1: f32) -> Mesh {
    let mut m = Mesh::default();
    for isl in geom::islands(region) {
        let signed = |path: &[DVec2]| -> f64 {
            let n = path.len();
            (0..n).map(|i| path[i].perp_dot(path[(i + 1) % n])).sum::<f64>() * 0.5
        };
        let mut outer = geom::path_to_mm(&isl.outer);
        if signed(&outer) < 0.0 {
            outer.reverse();
        }
        let holes: Vec<Vec<DVec2>> = isl
            .holes
            .iter()
            .map(|h| {
                let mut v = geom::path_to_mm(h);
                if signed(&v) > 0.0 {
                    v.reverse();
                }
                v
            })
            .collect();
        // Walls, then lids from the triangulated top.
        for ring in std::iter::once(&outer).chain(holes.iter()) {
            let base = m.v.len() as u32;
            let n = ring.len() as u32;
            for p in ring {
                m.v.push(Vec3::new(p.x as f32, p.y as f32, z0));
            }
            for p in ring {
                m.v.push(Vec3::new(p.x as f32, p.y as f32, z1));
            }
            for i in 0..n {
                let j = (i + 1) % n;
                m.t.push([base + i, base + j, base + n + j]);
                m.t.push([base + i, base + n + j, base + n + i]);
            }
        }
        // Lids. The ear clipper loses track with many holes; see `lid_pieces`.
        let mut pieces: Vec<geom::Island> = Vec::new();
        lid_pieces(geom::Island { outer: geom::path_from(&outer), holes: isl.holes }, 0, &mut pieces);
        for flat in pieces {
            let (pts, tris) = crate::mesh::triangulate(&flat);
            let base = m.v.len() as u32;
            let np = pts.len() as u32;
            for p in &pts {
                m.v.push(Vec3::new(p.x as f32, p.y as f32, z0));
            }
            for p in &pts {
                m.v.push(Vec3::new(p.x as f32, p.y as f32, z1));
            }
            for t in tris {
                m.t.push([base + np + t[0], base + np + t[1], base + np + t[2]]);
                m.t.push([base + t[0], base + t[2], base + t[1]]);
            }
        }
    }
    m
}

/// Cut an island into plain polygons the ear clipper can fill. With only a few
/// holes it is cut into horizontal bands at every hole edge: inside a band no
/// hole is left (each one spans the whole band), so every piece is a plain
/// polygon. With many holes (a vented raft has hundreds) the island is first
/// halved along its longer side until each part holds only a few, so the
/// banding stays cheap. Only the walls matter to the slicer, so the seams
/// between pieces are harmless.
fn lid_pieces(isl: geom::Island, depth: u32, out: &mut Vec<geom::Island>) {
    if isl.holes.is_empty() {
        out.push(isl);
        return;
    }
    let region = isl.region();
    let Some((mn, mx)) = geom::bbox(&region) else {
        return;
    };
    let pad = DVec2::splat(1.0);
    if isl.holes.len() > 4 && depth < 24 {
        let halves = if mx.x - mn.x >= mx.y - mn.y {
            let m = (mn.x + mx.x) * 0.5;
            [geom::rect(mn - pad, DVec2::new(m, mx.y + 1.0)), geom::rect(DVec2::new(m, mn.y - 1.0), mx + pad)]
        } else {
            let m = (mn.y + mx.y) * 0.5;
            [geom::rect(mn - pad, DVec2::new(mx.x + 1.0, m)), geom::rect(DVec2::new(mn.x - 1.0, m), mx + pad)]
        };
        for half in halves {
            for part in geom::islands(&geom::inter(&region, &vec![half])) {
                lid_pieces(part, depth + 1, out);
            }
        }
        return;
    }
    let mut ys: Vec<f64> = region.iter().flatten().map(|p| geom::from_pt(p).y).collect();
    ys.sort_by(|a, b| a.total_cmp(b));
    ys.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
    for w in ys.windows(2) {
        let band = vec![geom::rect(DVec2::new(mn.x - 1.0, w[0]), DVec2::new(mx.x + 1.0, w[1]))];
        out.extend(geom::islands(&geom::inter(&region, &band)));
    }
}

fn convex_hull(region: &geom::Region) -> Vec<DVec2> {
    let mut pts: Vec<DVec2> = region.iter().flatten().map(geom::from_pt).collect();
    pts.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    pts.dedup();
    if pts.len() < 3 {
        return pts;
    }
    let cross = |o: DVec2, a: DVec2, b: DVec2| (a - o).perp_dot(b - o);
    let mut lower: Vec<DVec2> = Vec::new();
    for p in &pts {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], *p) <= 0.0 {
            lower.pop();
        }
        lower.push(*p);
    }
    let mut upper: Vec<DVec2> = Vec::new();
    for p in pts.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], *p) <= 0.0 {
            upper.pop();
        }
        upper.push(*p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::{make_box, make_sphere};
    use glam::Mat4;

    fn proc() -> ResinProcess {
        ResinProcess::default()
    }

    #[test]
    fn floating_box_needs_support_under_it() {
        let m = make_box(Vec3::splat(20.0)).transformed(&Mat4::from_translation(Vec3::new(40.0, 40.0, 6.0)));
        let points = find_points(&m, &proc());
        assert!(points.len() >= 9, "{}", points.len());
        for t in &points {
            assert!((t.pos.z - 6.0).abs() < 0.01);
            assert!(t.normal.z < 0.0, "contact must face downward");
        }
        let s = build_structure(&points, &m, &proc());
        assert!(s.pillars > 0);
        assert!(!s.mesh.is_empty());
        let (_, mx) = s.mesh.bounds();
        assert!(mx.z <= 6.5, "supports stay under the box: {mx:?}");
        let (mn, _) = s.mesh.bounds();
        assert!(mn.z <= 0.01, "supports reach the plate: {mn:?}");
    }

    fn feet() -> Vec<(DVec2, f64)> {
        let mut v = Vec::new();
        for x in 0..4 {
            for y in 0..4 {
                v.push((DVec2::new(10.0 + x as f64 * 12.0, 10.0 + y as f64 * 12.0), 3.5));
            }
        }
        v
    }

    fn solid() -> ResinProcess {
        ResinProcess { raft_vents: false, ..proc() }
    }

    #[test]
    fn plain_raft_is_a_solid_slab() {
        let r = build_raft(&feet(), 2.5, &Vec::new(), &solid());
        let (mn, mx) = r.bounds();
        assert!(mn.z.abs() < 1e-4 && (mx.z - 1.0).abs() < 1e-4);
        // 36 mm square plus the pillar margin on each side, roughly.
        assert!(r.volume() > 1000.0, "{}", r.volume());
    }

    #[test]
    fn vent_holes_remove_raft_but_keep_the_rim_and_pillar_feet() {
        let solid = build_raft(&feet(), 2.5, &Vec::new(), &solid());
        let p = proc();
        assert!(p.raft_vents, "vent holes are on by default");
        let vented = build_raft(&feet(), 2.5, &Vec::new(), &p);
        // Same outline: holes never reach the edge.
        let (a0, a1) = solid.bounds();
        let (b0, b1) = vented.bounds();
        assert!(a0.distance(b0) < 1e-3 && a1.distance(b1) < 1e-3);
        // The volume taken out is a whole number of round holes.
        let hole = geom::path_area_mm2(&geom::circle(DVec2::ZERO, p.raft_vent_width as f64 * 0.5, 16)) as f32 * p.raft_height;
        let holes = (solid.volume() - vented.volume()) / hole;
        assert!(holes > 10.0 && (holes - holes.round()).abs() < 0.02, "{holes} holes");
        // No hole sits on a pillar foot.
        let bvh = Bvh::new(&vented);
        for (f, _) in feet() {
            for side in [DVec2::X, DVec2::Y, -DVec2::X, -DVec2::Y] {
                let q = f + side * (2.5 + 0.7);
                let hit = bvh.cast(Vec3::new(q.x as f32, q.y as f32, 5.0), -Vec3::Z, 10.0);
                assert!(hit.is_some(), "raft is solid next to the foot at {q:?}");
            }
        }
    }

    #[test]
    fn dense_vents_save_a_good_share_of_resin_on_a_large_raft() {
        // A 120 x 70 mm raft with pillars every 15 mm.
        let mut feet = Vec::new();
        for x in 0..9 {
            for y in 0..5 {
                feet.push((DVec2::new(x as f64 * 15.0, y as f64 * 15.0), 3.5));
            }
        }
        let start = std::time::Instant::now();
        let vented = build_raft(&feet, 2.5, &Vec::new(), &proc());
        let took = start.elapsed();
        let solid = build_raft(&feet, 2.5, &Vec::new(), &solid());
        let saved = 1.0 - vented.volume() / solid.volume();
        assert!(saved > 0.2, "saves {:.0} % of the raft", saved * 100.0);
        assert!(took.as_secs_f32() < 2.0, "built in {took:?}");
    }

    #[test]
    fn raft_keeps_clear_of_a_model_standing_on_the_plate() {
        // A block standing on the plate in the middle of the pillar feet.
        let block = make_box(Vec3::new(8.0, 8.0, 10.0)).transformed(&Mat4::from_translation(Vec3::new(22.0, 22.0, 0.0)));
        let keep = on_the_plate(&block, proc().raft_height + CLEARANCE);
        let (mn, mx) = geom::bbox(&keep).unwrap();
        assert!((mn.x - (22.0 - CLEARANCE as f64)).abs() < 0.05 && (mx.y - (30.0 + CLEARANCE as f64)).abs() < 0.05, "{mn:?} {mx:?}");
        let plain = build_raft(&feet(), 2.5, &Vec::new(), &solid());
        let around = build_raft(&feet(), 2.5, &keep, &solid());
        let cut = (8.0 + 2.0 * CLEARANCE) * (8.0 + 2.0 * CLEARANCE) * proc().raft_height;
        assert!((plain.volume() - around.volume() - cut).abs() < cut * 0.03, "{} vs {}", plain.volume() - around.volume(), cut);
        // A model lifted off the plate leaves the raft whole.
        let lifted = block.transformed(&Mat4::from_translation(Vec3::Z * 5.0));
        assert!(on_the_plate(&lifted, proc().raft_height + CLEARANCE).is_empty());
    }

    #[test]
    fn sloped_edge_makes_the_foot_wider_than_the_top() {
        let p = ResinProcess { raft_chamfer: 1.0, ..solid() };
        let r = build_raft(&feet(), 2.5, &Vec::new(), &p);
        let (mn, mx) = r.bounds();
        let (fmn, fmx) = build_raft(&feet(), 2.5, &Vec::new(), &solid()).bounds();
        assert!(mn.x < fmn.x - 0.9 && mx.x > fmx.x + 0.9, "foot grows by the slope");
        // Wider at the bottom than at the top: more resin than the plain slab.
        assert!(r.volume() > build_raft(&feet(), 2.5, &Vec::new(), &solid()).volume());
    }

    /// The share of a slab's underside, sampled every millimetre, that has a tip within 3 mm.
    fn underside_held(slab: &Mesh, tips: &[Target]) -> f32 {
        let mut held = 0;
        let mut all = 0;
        for i in 0..slab.t.len() {
            if slab.tri_normal(i).z > -0.5 {
                continue;
            }
            let [a, b, c] = slab.tri(i);
            for u in 0..40 {
                for v in 0..40 - u {
                    let q = a + (b - a) * ((u as f32 + 0.3) / 40.0) + (c - a) * ((v as f32 + 0.3) / 40.0);
                    all += 1;
                    if tips.iter().any(|t| t.pos.distance(q) < 3.0) {
                        held += 1;
                    }
                }
            }
        }
        held as f32 / all as f32
    }

    #[test]
    fn medium_supports_an_underside_sloping_at_45_degrees() {
        use crate::profiles::SupportPreset;
        // A figure leaning over has broad undersides at about this slope, and
        // they pull on the film like any other.
        let slab = make_box(Vec3::new(40.0, 40.0, 6.0)).transformed(&(Mat4::from_translation(Vec3::new(60.0, 60.0, 40.0)) * Mat4::from_rotation_x(45f32.to_radians()) * Mat4::from_translation(Vec3::new(-20.0, -20.0, -3.0))));
        let mut p = proc();
        SupportPreset::Medium.apply(&mut p);
        let now = underside_held(&slab, &find_points(&slab, &p));
        // Slopes close to the support angle get their tips further apart than
        // a flat ceiling, but most of the underside is still within 3 mm of one.
        assert!(now > 0.65, "{:.0} % held", now * 100.0);
        // The earlier Medium, which started supporting only below 40 degrees,
        // held little more than the slab's edges.
        let before = underside_held(&slab, &find_points(&slab, &ResinProcess { support_angle: 40.0, support_spacing: 5.0, ..p }));
        assert!(before < 0.4 && now > before * 2.0, "{:.0} % held before, {:.0} % now", before * 100.0, now * 100.0);
    }

    #[test]
    fn new_automatic_tips_keep_clear_of_kept_supports() {
        let tip = |x: f32| Target { pos: Vec3::new(x, 0.0, 5.0), normal: Vec3::NEG_Z, critical: false, size: None, tooth: false, attach: None };
        let new = vec![tip(0.0), tip(1.5), tip(4.0), tip(8.0)];
        let kept = [Vec3::new(1.0, 0.0, 5.0)];
        let left: Vec<f32> = clear_of_kept(new, &kept, 2.0).iter().map(|t| t.pos.x).collect();
        assert_eq!(left, vec![4.0, 8.0]);
    }

    #[test]
    fn support_presets_get_heavier() {
        use crate::profiles::SupportPreset;
        let (mut l, mut m, mut h) = (proc(), proc(), proc());
        SupportPreset::Light.apply(&mut l);
        SupportPreset::Medium.apply(&mut m);
        SupportPreset::Heavy.apply(&mut h);
        assert!(l.support_spacing > m.support_spacing && m.support_spacing > h.support_spacing);
        assert!(l.pillar_diameter < m.pillar_diameter && m.pillar_diameter < h.pillar_diameter);
        assert_eq!(SupportPreset::matching(&l), Some(SupportPreset::Light));
        assert_eq!(SupportPreset::matching(&proc()), Some(SupportPreset::Medium));
        h.tip_diameter = 0.4;
        assert_eq!(SupportPreset::matching(&h), None);
        // More supports for the heavier setting on the same model.
        let model = make_box(Vec3::splat(20.0)).transformed(&Mat4::from_translation(Vec3::new(40.0, 40.0, 6.0)));
        SupportPreset::Heavy.apply(&mut h);
        assert!(find_points(&model, &h).len() > find_points(&model, &l).len());
    }

    #[test]
    fn rims_of_a_flat_underside_are_held_all_along() {
        let p = proc();
        let m = make_box(Vec3::new(30.0, 20.0, 10.0)).transformed(&Mat4::from_translation(Vec3::new(40.0, 40.0, 6.0)));
        let points = find_points(&m, &p);
        let step = p.support_spacing * 0.7;
        // Along each of the four bottom edges, supports sit close to the edge
        // and no stretch of it is left without one.
        // (distance from the edge, position along it, start, end)
        type Edge = (fn(&Target) -> f32, fn(&Target) -> f32, f32, f32);
        let edges: [Edge; 4] = [
            (|t| t.pos.y - 40.0, |t| t.pos.x, 40.0, 70.0),
            (|t| 60.0 - t.pos.y, |t| t.pos.x, 40.0, 70.0),
            (|t| t.pos.x - 40.0, |t| t.pos.y, 40.0, 60.0),
            (|t| 70.0 - t.pos.x, |t| t.pos.y, 40.0, 60.0),
        ];
        for (off, along, from, to) in edges {
            let mut xs: Vec<f32> = points.iter().filter(|t| (t.pos.z - 6.0).abs() < 0.01 && off(t) < 1.0).map(along).collect();
            xs.sort_by(|a, b| a.total_cmp(b));
            assert!(xs.len() >= 4, "{xs:?}");
            let mut last = from;
            for x in xs.iter().copied().chain([to]) {
                assert!(x - last <= step * 1.5, "a {:.1} mm stretch of the rim has no support: {xs:?}", x - last);
                last = x;
            }
        }
        // Every point still faces down and sits on the underside.
        assert!(points.iter().all(|t| (t.pos.z - 6.0).abs() < 0.01 && t.normal.z < 0.0));
    }

    #[test]
    fn a_ledge_meeting_a_wall_below_gets_no_rim_supports() {
        // One solid T, standing up: a stem 6 mm wide and arms 30 mm across on
        // top. The arms' undersides meet the stem, which holds them there.
        let r = |x0: f64, y0: f64, x1: f64, y1: f64| geom::rect(DVec2::new(x0, y0), DVec2::new(x1, y1));
        let profile = geom::union(&vec![r(47.0, 0.0, 53.0, 20.0), r(35.0, 20.0, 65.0, 24.0)]);
        // Stand the profile up: its y becomes the height, the extrusion runs along -y.
        let m = extrude_region(&profile, 0.0, 20.0).transformed(&Mat4::from_rotation_x(90f32.to_radians()));
        let (mn, mx) = m.bounds();
        assert!(mn.z.abs() < 1e-3 && (mx.z - 24.0).abs() < 1e-3 && (mn.y + 20.0).abs() < 1e-3, "{mn:?} {mx:?}");
        let bvh = Bvh::new(&m);
        let rims = rim_points(&m, &bvh, proc().support_angle.to_radians().cos(), 3.5, 0.4);
        // The arms' outer ends are rims ...
        assert!(rims.iter().any(|t| (t.pos.x - 35.0).abs() < 1.0), "{rims:?}");
        assert!(rims.iter().any(|t| (t.pos.x - 65.0).abs() < 1.0), "{rims:?}");
        // ... but where the arms meet the stem, away from the front and back, nothing.
        for t in &rims {
            assert!((t.pos.z - 20.0).abs() < 1e-3, "{:?}", t.pos);
            let mid = t.pos.y < -1.5 && t.pos.y > -18.5;
            assert!(!(mid && ((t.pos.x - 47.0).abs() < 1.0 || (t.pos.x - 53.0).abs() < 1.0)), "rim support next to the stem at {:?}", t.pos);
        }
    }

    #[test]
    fn slopes_that_nearly_hold_themselves_get_fewer_supports() {
        let p = proc();
        let size = Vec3::new(60.0, 60.0, 4.0);
        let lift = Mat4::from_translation(Vec3::new(20.0, 20.0, 40.0));
        let tilt = Mat4::from_rotation_x(32f32.to_radians());
        let centre = Mat4::from_translation(-size * 0.5);
        let inner = |frame: Mat4| {
            let m = make_box(size).transformed(&(lift * frame * centre));
            let back = (lift * frame * centre).inverse();
            // Only the inside of the underside, away from its rims.
            find_points(&m, &p)
                .iter()
                .map(|t| back.transform_point3(t.pos))
                .filter(|q| q.z < 0.01 && q.x > 5.0 && q.x < size.x - 5.0 && q.y > 5.0 && q.y < size.y - 5.0)
                .count()
        };
        let flat = inner(Mat4::IDENTITY);
        let sloped = inner(tilt);
        assert!(flat > 40, "{flat}");
        assert!((sloped as f32) < flat as f32 * 0.8, "flat {flat}, sloped {sloped}");
        assert!(sloped > 0, "a slope inside the support angle still gets supports");
    }

    /// The largest stretch of `len` along `axis` from `start` that has no
    /// support point within `reach` of the line.
    fn longest_gap(points: &[Target], start: Vec3, axis: Vec3, len: f32, reach: f32) -> f32 {
        let mut along: Vec<f32> = points
            .iter()
            .filter_map(|t| {
                let s = (t.pos - start).dot(axis);
                let off = (t.pos - start - axis * s).length();
                (off < reach).then_some(s.clamp(0.0, len))
            })
            .collect();
        along.push(0.0);
        along.push(len);
        along.sort_by(f32::total_cmp);
        along.windows(2).map(|w| w[1] - w[0]).fold(0.0, f32::max)
    }

    #[test]
    fn a_thin_arm_is_held_all_along() {
        // 2 mm wide, much narrower than the 5 mm spacing, rising at 20 degrees.
        let p = proc();
        let tilt = Mat4::from_rotation_y(-20f32.to_radians());
        let m = make_box(Vec3::new(40.0, 2.0, 2.0)).transformed(&(Mat4::from_translation(Vec3::new(20.0, 30.0, 8.0)) * tilt));
        let points = find_points(&m, &p);
        let start = Vec3::new(20.0, 31.0, 8.0);
        let axis = tilt.transform_vector3(Vec3::X);
        let gap = longest_gap(&points, start, axis, 40.0 * 0.94, 2.0);
        assert!(gap < p.support_spacing, "gap of {gap} mm along the arm, {} points", points.len());
    }

    #[test]
    fn a_knife_edge_pointing_down_is_held_all_along() {
        // A ridge with steep sides, each holding itself, whose edge runs at 20 degrees.
        let p = proc();
        let mut m = Mesh::default();
        for x in [0.0f32, 40.0] {
            m.v.push(Vec3::new(x, 0.0, 0.0));
            m.v.push(Vec3::new(x, -3.0, 6.0));
            m.v.push(Vec3::new(x, 3.0, 6.0));
        }
        m.t = vec![[0, 1, 2], [3, 5, 4], [0, 4, 1], [0, 3, 4], [0, 5, 3], [0, 2, 5], [1, 5, 2], [1, 4, 5]];
        let tilt = Mat4::from_rotation_y(-20f32.to_radians());
        let m = m.transformed(&(Mat4::from_translation(Vec3::new(20.0, 30.0, 8.0)) * tilt));
        assert!(m.volume() > 0.0, "the ridge is closed and faces outward");
        let points = find_points(&m, &p);
        let axis = tilt.transform_vector3(Vec3::X);
        let gap = longest_gap(&points, Vec3::new(20.0, 30.0, 8.0), axis, 40.0 * 0.94, 0.3);
        assert!(gap < p.support_spacing, "gap of {gap} mm along the edge, {} points", points.len());
        for t in points.iter().filter(|t| !t.critical) {
            assert!(t.normal.z < -0.5, "contacts face down: {:?}", t.normal);
        }
    }

    #[test]
    fn a_curved_underside_is_held_evenly() {
        let p = proc();
        let (c, r) = (Vec3::new(40.0, 40.0, 25.0), 15.0);
        let m = make_sphere(c, r, 96, 48);
        let points = find_points(&m, &p);
        // Every spot of the part that needs holding has a support close by,
        // measured through space, up to its slope's allowance.
        let mut worst: f32 = 0.0;
        for i in 0..200 {
            for j in 0..40 {
                let a = i as f32 / 200.0 * std::f32::consts::TAU;
                let down = (j as f32 + 0.5) / 40.0 * p.support_angle.to_radians();
                let n = Vec3::new(down.sin() * a.cos(), down.sin() * a.sin(), -down.cos());
                let spot = c + n * r;
                let d = points.iter().map(|t| t.pos.distance(spot)).fold(f32::MAX, f32::min);
                worst = worst.max(d);
            }
        }
        assert!(worst < p.support_spacing * 1.2, "a spot {worst} mm from the nearest support ({} points)", points.len());
    }

    fn shapes() -> Vec<(&'static str, Mesh)> {
        let t = |x: f32, y: f32, z: f32| Mat4::from_translation(Vec3::new(x, y, z));
        vec![
            ("flat plate", make_box(Vec3::new(60.0, 60.0, 3.0)).transformed(&t(20.0, 20.0, 6.0))),
            ("sphere", make_sphere(Vec3::new(40.0, 40.0, 25.0), 15.0, 96, 48)),
            ("wing", make_box(Vec3::new(80.0, 20.0, 2.0)).transformed(&(t(10.0, 30.0, 10.0) * Mat4::from_rotation_y(-25f32.to_radians())))),
        ]
    }

    #[test]
    fn coverage_reaches_what_each_strength_asks_for() {
        use crate::profiles::SupportPreset;
        for k in SupportPreset::ALL {
            let mut p = proc();
            k.apply(&mut p);
            for (name, m) in shapes() {
                let tips = find_points(&m, &p);
                let c = coverage(&m, &tips, &p);
                assert!(c * 100.0 >= p.support_coverage - 1e-3, "{name}, {}: {:.1} % covered, {} tips", k.label(), c * 100.0, tips.len());
            }
        }
    }

    #[test]
    fn no_part_of_an_underside_is_left_far_from_a_tip() {
        // Whatever the coverage stops at, a spot is never further from a tip
        // than the first pass's spacing: 1.5 times the reach on a flat ceiling.
        let p = ResinProcess { support_coverage: 80.0, ..proc() };
        let m = make_box(Vec3::new(60.0, 60.0, 3.0)).transformed(&Mat4::from_translation(Vec3::new(20.0, 20.0, 6.0)));
        let tips = find_points(&m, &p);
        let limit = p.support_spacing * 0.6 * 1.5;
        let mut worst: f32 = 0.0;
        for i in 0..=120 {
            for j in 0..=120 {
                let spot = Vec3::new(20.0 + i as f32 * 0.5, 20.0 + j as f32 * 0.5, 6.0);
                worst = worst.max(tips.iter().map(|t| t.pos.distance(spot)).fold(f32::MAX, f32::min));
            }
        }
        assert!(worst <= limit + 0.3, "a spot {worst:.2} mm from the nearest tip, limit {limit:.2}");
    }

    #[test]
    fn simple_shapes_need_fewer_tips_than_a_grid() {
        // A wing rising at 25 degrees: a grid at the spacing over its underside
        // would need its area / (0.866 x spacing²) tips.
        let p = proc();
        let (_, wing) = shapes().remove(2);
        let grid = 80.0 * 20.0 / (0.866 * p.support_spacing * p.support_spacing);
        let tips = find_points(&wing, &p).len();
        assert!((tips as f32) < grid * 0.85, "{tips} tips, a grid needs {grid:.0}");
    }

    #[test]
    fn large_flat_undersides_get_more_tips() {
        let m = make_box(Vec3::new(60.0, 60.0, 3.0)).transformed(&Mat4::from_translation(Vec3::new(20.0, 20.0, 6.0)));
        let plain = find_points(&m, &ResinProcess { support_flat_extra: 0.0, ..proc() }).len();
        let extra = find_points(&m, &ResinProcess { support_flat_extra: 50.0, ..proc() }).len();
        assert!(extra as f32 > plain as f32 * 1.3, "{plain} without, {extra} with");
        // A small flat underside is left as it is.
        let small = make_box(Vec3::new(8.0, 8.0, 3.0)).transformed(&Mat4::from_translation(Vec3::new(20.0, 20.0, 6.0)));
        let a = find_points(&small, &ResinProcess { support_flat_extra: 0.0, ..proc() }).len();
        let b = find_points(&small, &ResinProcess { support_flat_extra: 100.0, ..proc() }).len();
        assert_eq!(a, b);
    }

    #[test]
    fn each_raft_type_has_its_own_shape() {
        let keep = Vec::new();
        let at = |p: &ResinProcess| build_raft(&feet(), 2.5, &keep, p);
        let solid = ResinProcess { raft_vents: false, raft_chamfer: 0.0, ..proc() };
        let lines = ResinProcess { raft_type: RaftType::Lines, ..solid.clone() };
        let wall = ResinProcess { raft_type: RaftType::Wall, ..solid.clone() };
        let (vs, vl, vw) = (at(&solid).volume(), at(&lines).volume(), at(&wall).volume());
        // Feet from (6.5, 6.5) to (49.5, 49.5): a 43 mm square with rounded corners.
        let slab = (43.0 * 43.0 - (4.0 - std::f32::consts::PI) * 3.5 * 3.5) * solid.raft_height;
        assert!((vs - slab).abs() < slab * 0.01, "solid {vs}, about {slab}");
        assert!(vl < vs * 0.8 && vl > vs * 0.4, "lines {vl}, solid {vs}");
        assert!(vw > vs, "wall {vw}, solid {vs}");
        // The wall stands above the raft, broken into one piece per gap.
        let m = at(&wall);
        let mid = solid.raft_height + wall.raft_wall_height * 0.5;
        let (loops, _) = crate::slicing::slice_mesh(&m, &[mid as f64]);
        let region: geom::Region = loops[0].iter().filter(|l| l.len() >= 3).map(|l| geom::path_from(l)).collect();
        let pieces = geom::islands(&geom::union(&region)).len();
        // The raft's outline runs around the feet; one gap every 10 mm along it.
        let circles: geom::Region = feet().iter().map(|(c, r)| geom::circle(*c, *r, 16)).collect();
        let hull = convex_hull(&circles);
        let perimeter: f64 = (0..hull.len()).map(|i| hull[i].distance(hull[(i + 1) % hull.len()])).sum();
        assert!(perimeter > 160.0 && perimeter < 180.0, "{perimeter}");
        assert_eq!(pieces, (perimeter / 10.0).round() as usize);
        let (_, mx) = m.bounds();
        assert!((mx.z - (solid.raft_height + wall.raft_wall_height)).abs() < 1e-3);
    }

    #[test]
    fn automatic_lift_grows_with_the_footprint_and_never_goes_below_the_setting() {
        let p = proc();
        let small = make_box(Vec3::splat(5.0));
        let big = make_box(Vec3::new(100.0, 60.0, 10.0));
        assert_eq!(auto_lift(&small, &p), p.lift_from_plate);
        let l = auto_lift(&big, &p);
        assert!(l > p.lift_from_plate && l <= 15.0, "{l}");
        let high = ResinProcess { lift_from_plate: 20.0, ..p };
        assert_eq!(auto_lift(&big, &high), 20.0);
    }

    #[test]
    fn the_raft_comes_last_and_splits_off_whole() {
        let m = make_box(Vec3::splat(20.0)).transformed(&Mat4::from_translation(Vec3::new(40.0, 40.0, 6.0)));
        let p = proc();
        assert!(p.raft);
        let s = build_structure(&find_points(&m, &p), &m, &p);
        let (body, raft) = split_raft(&s.mesh, s.raft_start);
        assert_eq!(body.t.len() + raft.t.len(), s.mesh.t.len());
        let (lo, hi) = raft.bounds();
        assert!(lo.z.abs() < 1e-4 && (hi.z - p.raft_height).abs() < 1e-4, "{lo:?} {hi:?}");
        assert!(body.bounds().1.z > 5.0, "the pillars stay with the supports");
        assert!((body.volume() + raft.volume() - s.mesh.volume()).abs() < 1e-2 * s.mesh.volume());
    }

    #[test]
    fn tall_pillars_are_thicker() {
        assert_eq!(pillar_radius(0.6, 10.0), 0.6);
        assert_eq!(pillar_radius(0.6, 20.0), 0.6);
        assert!((pillar_radius(0.6, 50.0) - 0.9).abs() < 1e-5);
        assert!((pillar_radius(0.6, 200.0) - 0.9).abs() < 1e-5);
        assert!(pillar_radius(0.6, 35.0) > 0.6 && pillar_radius(0.6, 35.0) < 0.9);
    }

    #[test]
    fn braced_pillars_stay_slim_down_to_the_plate() {
        // A bar 40 mm up held by two supports 14 mm apart: too far to share a
        // pillar, close enough to be braced together.
        let m = make_box(Vec3::new(30.0, 6.0, 4.0)).transformed(&Mat4::from_translation(Vec3::new(30.0, 42.0, 40.0)));
        let heads = [Vec2::new(38.0, 45.0), Vec2::new(52.0, 45.0)];
        let targets: Vec<Target> = heads.iter().map(|xy| Target { pos: xy.extend(40.0), normal: -Vec3::Z, critical: false, size: None, tooth: false, attach: None }).collect();
        // Widest the support gets just above the foot, around each head.
        let foot = |q: &ResinProcess| {
            let s = build_structure(&targets, &m, q);
            heads.iter().map(|xy| s.mesh.v.iter().filter(|v| (v.z - 1.0).abs() < 0.8 && v.truncate().distance(*xy) < 3.0).map(|v| v.truncate().distance(*xy)).fold(0.0f32, f32::max)).fold(0.0f32, f32::max)
        };
        let base = ResinProcess { raft: false, base_diameter: 0.0, support_auto_size: false, ..proc() };
        let shaft = base.pillar_diameter * 0.5;
        let braced = ResinProcess { bracing: Bracing::Light, ..base.clone() };
        let alone = ResinProcess { bracing: Bracing::Off, ..base.clone() };
        let s = build_structure(&targets, &m, &braced);
        assert_eq!(s.pillars, 2);
        assert!(s.braces > 0, "the two pillars are braced");
        let (b, a) = (foot(&braced), foot(&alone));
        // Braced, the shaft is as set down to the plate; alone, a pillar this
        // tall is a quarter thicker or more at its foot.
        assert!((b - shaft).abs() < 0.02, "braced foot {b}, shaft {shaft}");
        assert!(a > shaft * 1.25 && a <= pillar_radius(shaft, 40.0) + 1e-3, "lone foot {a}, shaft {shaft}");
    }

    #[test]
    fn spots_with_no_room_for_a_support_are_reported_where_they_are() {
        // A wide slab hanging 1.2 mm above a block as wide, with supports kept
        // off the model: no pillar reaches the plate from under it.
        let block = make_box(Vec3::new(100.0, 100.0, 10.0)).transformed(&Mat4::from_translation(Vec3::new(10.0, 10.0, 0.0)));
        let slab = make_box(Vec3::new(100.0, 100.0, 3.0)).transformed(&Mat4::from_translation(Vec3::new(10.0, 10.0, 11.2)));
        let mut m = block.clone();
        m.append(&slab);
        let spot = Vec3::new(61.3, 57.7, 11.2);
        let t = Target { pos: spot, normal: -Vec3::Z, critical: true, size: None, tooth: false, attach: None };
        let p = ResinProcess { supports_on_model: false, ..proc() };
        let s = build_structure(&[t], &m, &p);
        assert_eq!((s.unreachable, s.pillars), (1, 0));
        assert_eq!(s.unreachable_at, vec![spot]);
        // With room under it, the same spot is held and nothing is reported.
        let s = build_structure(&[t], &slab, &p);
        assert_eq!((s.unreachable, s.pillars), (0, 1));
        assert!(s.unreachable_at.is_empty());
    }

    #[test]
    fn sphere_gets_its_lowest_point() {
        let m = make_sphere(Vec3::new(30.0, 30.0, 15.0), 10.0, 32, 16);
        let points = find_points(&m, &proc());
        let lowest = points.iter().map(|p| p.pos.z).fold(f32::MAX, f32::min);
        assert!((lowest - 5.0).abs() < 0.2, "{lowest}");
    }

    /// Whether a point lies on the model's surface: a short ray along its
    /// normal, from just outside, meets the model right there.
    fn on_surface(bvh: &Bvh, t: &Target) -> bool {
        let n = t.normal.normalize_or_zero();
        bvh.cast(t.pos + n * 0.2, -n, 0.4).is_some_and(|h| h.point.distance(t.pos) < 0.02)
    }

    /// A tall post on the plate with two blocks floating beside it: one of
    /// 2 × 3 mm at 10 mm up, one of 0.5 × 0.5 mm at 14 mm up.
    fn post_and_floaters() -> Mesh {
        let at = |size: Vec3, p: Vec3| make_box(size).transformed(&Mat4::from_translation(p));
        let mut m = at(Vec3::new(4.0, 4.0, 20.0), Vec3::new(10.0, 10.0, 0.0));
        m.append(&at(Vec3::new(2.0, 3.0, 2.0), Vec3::new(20.0, 12.0, 10.0)));
        m.append(&at(Vec3::new(0.5, 0.5, 1.0), Vec3::new(26.0, 12.0, 14.0)));
        m
    }

    #[test]
    fn island_spots_measure_each_floating_part() {
        let mut spots = island_spots(&post_and_floaters(), 0.1, 0.05);
        spots.sort_by(|a, b| a.low.z.total_cmp(&b.low.z));
        assert_eq!(spots.len(), 2, "{spots:?}");
        let (big, small) = (&spots[0], &spots[1]);
        assert!((big.low.z - 10.0).abs() < 0.01 && (small.low.z - 14.0).abs() < 0.01, "{:?} {:?}", big.low, small.low);
        assert!((big.area_mm2 - 6.0).abs() < 0.6, "{}", big.area_mm2);
        assert!((small.area_mm2 - 0.25).abs() < 0.1, "{}", small.area_mm2);
        assert_eq!(big.severity(), super::super::IslandSeverity::Critical);
        assert_eq!(small.severity(), super::super::IslandSeverity::Minor);
        // The outline covers the block's footprint and only a little more.
        let covers = |s: &IslandSpot, x: f32, y: f32| s.outline.iter().any(|r| x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3]);
        for (x, y) in [(20.05, 12.05), (21.95, 14.95), (21.0, 13.5), (20.05, 14.95)] {
            assert!(covers(big, x, y), "{x},{y} not in {:?}", big.outline);
        }
        for (x, y) in [(19.0, 13.0), (23.0, 13.0), (21.0, 11.0), (21.0, 16.0)] {
            assert!(!covers(big, x, y), "{x},{y} in {:?}", big.outline);
        }
        // Its first layers: from where it starts to half a millimetre up.
        assert!(big.z0 <= 10.0 && big.z0 > 9.9 && (big.z1 - 10.5).abs() < 0.06, "{} {}", big.z0, big.z1);
        assert!((big.mid - Vec3::new(21.0, 13.5, 10.075)).length() < 0.05, "{:?}", big.mid);
    }

    /// Lowest and highest corner of an island's cap.
    fn cap_bounds(s: &IslandSpot) -> (Vec3, Vec3) {
        s.surface.iter().flatten().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(lo, hi), v| (lo.min(*v), hi.max(*v)))
    }

    /// The volume a closed set of triangles holds.
    fn held_volume(tris: &[[Vec3; 3]]) -> f32 {
        tris.iter().map(|t| t[0].dot(t[1].cross(t[2])) / 6.0).sum()
    }

    #[test]
    fn an_island_gets_a_cap_around_its_first_layers() {
        let spots = island_spots(&post_and_floaters(), 0.035, 0.05);
        let big = spots.iter().find(|s| (s.low.z - 10.0).abs() < 0.1).unwrap();
        // The 2 × 3 mm block and its skin: SHELL_OUT to the sides, thinner above and below.
        let (lo, hi) = cap_bounds(big);
        assert!((lo - Vec3::new(20.0 - SHELL_OUT, 12.0 - SHELL_OUT, 10.0 - SHELL_OUT / CAP_FLAT)).abs().max_element() < 0.05, "{lo:?}");
        assert!((hi - Vec3::new(22.0 + SHELL_OUT, 15.0 + SHELL_OUT, 10.0 + CAP_HEIGHT + SHELL_OUT / CAP_FLAT)).abs().max_element() < 0.05, "{hi:?}");
        // Closed and facing out: it holds more than the block does there, and less than the box around it.
        let v = held_volume(&big.surface);
        let size = hi - lo;
        assert!(v > 6.0 * CAP_HEIGHT && v < size.x * size.y * size.z, "{v}");
    }

    #[test]
    fn an_island_close_above_another_part_keeps_its_own_lowest_point() {
        // A ball hanging 0.3 mm above a finely meshed ball that stands on the plate.
        let mut m = make_sphere(Vec3::new(30.0, 30.0, 5.0), 5.0, 96, 96);
        m.append(&make_sphere(Vec3::new(30.0, 30.0, 11.8), 1.5, 48, 48));
        let spots = island_spots(&m, 0.035, 0.05);
        assert_eq!(spots.len(), 1, "{spots:?}");
        let s = &spots[0];
        assert!((s.low.z - 10.3).abs() < 0.02, "{:?}", s.low);
        let (lo, hi) = cap_bounds(s);
        assert!(lo.z > 10.2 && hi.z < 10.6, "{lo:?} {hi:?}");
    }

    #[test]
    fn a_support_on_one_island_leaves_the_one_beside_it_open() {
        let p = proc();
        let at = |size: Vec3, p: Vec3| make_box(size).transformed(&Mat4::from_translation(p));
        // Two blocks hanging 0.15 mm apart, narrow enough for the ring of one to reach the other.
        let mut m = at(Vec3::new(5.0, 5.0, 20.0), Vec3::ZERO);
        m.append(&at(Vec3::new(1.0, 1.0, 3.0), Vec3::new(20.0, 10.0, 10.0)));
        m.append(&at(Vec3::new(1.0, 1.0, 3.0), Vec3::new(21.15, 10.0, 10.1)));
        let mut spots = island_spots(&m, 0.035, 0.05);
        spots.sort_by(|a, b| a.low.x.total_cmp(&b.low.x));
        assert_eq!(spots.len(), 2, "{spots:?}");
        // Also where the blocks are moved to, as on the plate.
        let d = Vec3::new(3.0, -2.0, 1.0);
        let moved: Vec<IslandSpot> = spots.iter().map(|s| s.placed(d)).collect();
        for (x, own, other) in [(20.02, 0, 1), (20.98, 0, 1), (21.17, 1, 0), (22.1, 1, 0)] {
            let tip = Vec3::new(x, 10.5, spots[own].low.z);
            assert!(spots[own].held_by(tip) && !spots[other].held_by(tip), "{tip:?}");
            assert!(moved[own].held_by(tip + d) && !moved[other].held_by(tip + d), "{tip:?} moved");
        }
        let bvh = Bvh::new(&m);
        for (own, other) in [(0, 1), (1, 0)] {
            let tips = island_support(&m, &bvh, &spots[own], &spots, &p);
            assert!(tips.iter().any(|t| spots[own].held_by(t.pos)));
            assert!(!tips.iter().any(|t| spots[other].held_by(t.pos)), "{tips:?}");
        }
    }

    #[test]
    fn a_support_on_a_standing_part_does_not_hold_the_island_beside_it() {
        let at = |size: Vec3, p: Vec3| make_box(size).transformed(&Mat4::from_translation(p));
        let mut m = at(Vec3::new(5.0, 5.0, 20.0), Vec3::new(10.0, 10.0, 0.0));
        m.append(&at(Vec3::new(1.0, 1.0, 3.0), Vec3::new(15.2, 12.0, 10.0)));
        let s = &island_spots(&m, 0.035, 0.05)[0];
        assert!(!s.held_by(Vec3::new(15.0, 12.5, 10.2)) && s.held_by(Vec3::new(15.2, 12.5, 10.2)));
    }

    #[test]
    fn tips_around_a_round_islands_lowest_point_hold_it() {
        let ball = make_sphere(Vec3::new(30.0, 30.0, 20.0), 6.0, 128, 128);
        let s = &island_spots(&ball, 0.035, 0.05)[0];
        for r in [0.0, 0.4, 0.8, 1.1] {
            let z = 20.0 - (36.0f32 - r * r).sqrt();
            assert!(s.held_by(Vec3::new(30.0 + r, 30.0, z)), "{r} mm from the lowest point, {:.2} up", z - s.low.z);
        }
    }

    #[test]
    fn an_islands_cap_leans_with_the_part() {
        // A spike leaning well over: each disc sits around the spike at its own height.
        let spike = make_frustum(Vec3::new(30.0, 30.0, 8.0), Vec3::new(50.0, 30.0, 14.0), 0.02, 2.0, 48);
        let tip = &island_spots(&spike, 0.035, 0.05)[0];
        let bvh = Bvh::new(&spike);
        assert!(!tip.surface.is_empty());
        for v in tip.surface.iter().flatten() {
            // In some direction the model is no further than the rim's corner is.
            let round = |tilt: f32| (0..16).map(move |k| (Vec2::from_angle(k as f32 * std::f32::consts::TAU / 16.0) * tilt.cos()).extend(tilt.sin()));
            let far = SHELL_OUT + 0.08;
            let close = [-0.8, -0.4, 0.0, 0.4, 0.8, 1.57].into_iter().flat_map(round).any(|d| bvh.cast(*v, d, far).is_some());
            assert!(close, "{v:?} hangs in the air");
        }
        // Rounded, not in steps: hardly any upright walls.
        let area = |t: &[Vec3; 3]| (t[1] - t[0]).cross(t[2] - t[0]).length();
        let upright = |t: &[Vec3; 3]| (t[1] - t[0]).cross(t[2] - t[0]).normalize_or_zero().z.abs() < 0.05;
        let (all, walls) = tip.surface.iter().fold((0.0, 0.0), |(a, w), t| (a + area(t), w + if upright(t) { area(t) } else { 0.0 }));
        assert!(walls < all * 0.1, "{walls} of {all} are upright walls");
    }

    #[test]
    fn an_islands_cap_stays_off_the_model_beside_it() {
        let at = |size: Vec3, p: Vec3| make_box(size).transformed(&Mat4::from_translation(p));
        let bounds = |m: &Mesh| {
            let spots = island_spots(m, 0.035, 0.05);
            assert_eq!(spots.len(), 1, "{spots:?}");
            assert!(held_volume(&spots[0].surface) > 0.0);
            cap_bounds(&spots[0])
        };
        // A block hanging beside a standing wall that ends at x = 15, nearer than the cap's rim is wide.
        let mut m = at(Vec3::new(5.0, 5.0, 20.0), Vec3::new(10.0, 10.0, 0.0));
        m.append(&at(Vec3::new(1.0, 1.0, 3.0), Vec3::new(15.08, 12.0, 10.0)));
        let (lo, hi) = bounds(&m);
        assert!(lo.x >= 15.0 && (hi.x - 16.08 - SHELL_OUT).abs() < 0.04, "{lo:?} {hi:?}");
        // A rib 0.1 mm under the overhang it hangs from: the cap doesn't spread over the overhang.
        let mut m = at(Vec3::new(4.0, 4.0, 10.0), Vec3::ZERO);
        m.append(&at(Vec3::new(8.0, 4.0, 2.0), Vec3::new(0.0, 0.0, 10.0)));
        m.append(&at(Vec3::new(0.5, 4.0, 0.1), Vec3::new(6.0, 0.0, 9.9)));
        let (lo, hi) = bounds(&m);
        assert!(lo.x > 5.85 && hi.x < 6.65 && hi.z <= 10.0 + 1e-3, "{lo:?} {hi:?}");
    }

    #[test]
    fn an_island_is_shown_from_a_side_nothing_blocks() {
        // A block in mid-air with a tall wall in front of it.
        let at = |size: Vec3, p: Vec3| make_box(size).transformed(&Mat4::from_translation(p));
        let mut m = at(Vec3::new(2.0, 2.0, 4.0), Vec3::new(20.0, 20.0, 10.0));
        m.append(&at(Vec3::new(40.0, 1.0, 30.0), Vec3::new(1.0, 14.0, 0.0)));
        let spots = island_spots(&m, 0.25, 0.05);
        assert_eq!(spots.len(), 1, "{spots:?}");
        let s = &spots[0];
        let blocked = |(yaw, pitch): (f32, f32)| {
            let to_eye = Vec3::new(pitch.cos() * yaw.sin(), -pitch.cos() * yaw.cos(), pitch.sin());
            Bvh::new(&m).cast(s.mid - Vec3::Z * 0.3, to_eye, 35.0).is_some()
        };
        // From the front (turn 0) the wall is in the way.
        assert!(blocked((0.0, -0.2)));
        let view = s.best_view(0.0);
        assert!(!blocked(view), "{view:?}");
        // From behind nothing is, so the camera stays where it is.
        let behind = s.best_view(std::f32::consts::PI);
        assert!((behind.0 - std::f32::consts::PI).abs() < 0.14 && behind.1 == -0.2, "{behind:?}");
    }

    #[test]
    fn a_pointed_part_counts_by_what_hangs_there_not_by_its_tip() {
        let at = |size: Vec3, p: Vec3| make_box(size).transformed(&Mat4::from_translation(p));
        // A cone: its first layer is a speck, the part above it is not.
        let cone = make_frustum(Vec3::new(30.0, 30.0, 8.0), Vec3::new(30.0, 30.0, 18.0), 0.0, 10.0, 48);
        let tip = &island_spots(&cone, 0.035, 0.05)[0];
        assert!(tip.area_mm2 < 0.15, "{}", tip.area_mm2);
        // After SIZE_MM it is about 1 mm in radius.
        assert!((tip.size_mm2 - 3.3).abs() < 0.5, "{}", tip.size_mm2);
        assert_eq!(tip.severity(), super::super::IslandSeverity::Critical);
        // The same tip that runs into a standing block after 0.2 mm stays a speck.
        let mut m = make_frustum(Vec3::new(30.0, 30.0, 8.0), Vec3::new(30.0, 30.0, 8.2), 0.0, 0.2, 48);
        m.append(&at(Vec3::new(4.0, 4.0, 2.0), Vec3::new(28.0, 28.0, 8.2)));
        m.append(&at(Vec3::new(1.0, 4.0, 10.2), Vec3::new(31.0, 28.0, 0.0)));
        let spots = island_spots(&m, 0.035, 0.05);
        assert_eq!(spots.len(), 1, "{spots:?}");
        assert!(spots[0].size_mm2 < 0.15, "{}", spots[0].size_mm2);
        assert_eq!(spots[0].severity(), super::super::IslandSeverity::Speck);
    }

    #[test]
    fn a_narrow_gap_beside_an_island_is_not_a_join() {
        // A block hanging 0.12 mm beside a wall that stands on the plate.
        let at = |size: Vec3, p: Vec3| make_box(size).transformed(&Mat4::from_translation(p));
        let mut m = at(Vec3::new(5.0, 5.0, 20.0), Vec3::new(10.0, 10.0, 0.0));
        m.append(&at(Vec3::new(1.0, 1.0, 3.0), Vec3::new(15.12, 12.0, 10.0)));
        assert_eq!(island_spots(&m, 0.035, 0.05).len(), 1);
    }

    #[test]
    fn an_l_shaped_island_keeps_its_shape() {
        let at = |size: Vec3, p: Vec3| make_box(size).transformed(&Mat4::from_translation(p));
        let mut m = at(Vec3::new(6.0, 2.0, 2.0), Vec3::new(10.0, 10.0, 8.0));
        m.append(&at(Vec3::new(2.0, 4.0, 2.0), Vec3::new(10.0, 12.0, 8.0)));
        let spots = island_spots(&m, 0.1, 0.05);
        assert_eq!(spots.len(), 1, "{spots:?}");
        let s = &spots[0];
        assert!(s.outline.len() >= 2, "{:?}", s.outline);
        assert!((s.area_mm2 - 20.0).abs() < 1.5, "{}", s.area_mm2);
        let covers = |x: f32, y: f32| s.outline.iter().any(|r| x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3]);
        assert!(covers(15.0, 11.0) && covers(11.0, 15.0));
        // The empty corner of the L stays out.
        assert!(!covers(14.0, 14.0), "{:?}", s.outline);
    }

    #[test]
    fn a_tip_holds_an_island_only_on_its_first_layers() {
        let spots = island_spots(&post_and_floaters(), 0.25, 0.05);
        let big = spots.iter().find(|s| (s.low.z - 10.0).abs() < 0.1).unwrap();
        assert!(big.held_by(big.low));
        assert!(big.held_by(Vec3::new(21.0, 13.5, 10.0)), "anywhere under the block");
        assert!(!big.held_by(Vec3::new(21.0, 13.5, 11.5)), "too high up its side");
        assert!(!big.held_by(Vec3::new(25.0, 13.5, 10.0)), "beside it");
        assert!(!big.held_by(Vec3::new(21.0, 13.5, 9.0)), "below it");
        let moved = big.moved(Vec3::new(5.0, -2.0, 1.0));
        assert!(moved.held_by(Vec3::new(26.0, 11.5, 11.0)));
        assert!(!moved.held_by(Vec3::new(21.0, 13.5, 10.0)));
    }

    #[test]
    fn automatic_supports_hold_every_island_the_tool_shows() {
        let cone = make_frustum(Vec3::new(40.0, 30.0, 8.0), Vec3::new(40.0, 30.0, 18.0), 0.0, 10.0, 48);
        let mut m = post_and_floaters();
        m.append(&cone);
        m.append(&make_sphere(Vec3::new(60.0, 30.0, 15.0), 6.0, 48, 24));
        let spots = island_spots(&m, 0.25, 0.05);
        assert!(spots.len() >= 4, "{spots:?}");
        let tips: Vec<Vec3> = find_points(&m, &proc()).iter().map(|t| t.pos).collect();
        for s in &spots {
            assert!(tips.iter().any(|t| s.held_by(*t)), "nothing holds the part at {:?}", s.low);
        }
        // Without supports nothing is held.
        assert!(spots.iter().all(|s| !s.held_by(Vec3::new(0.0, 0.0, 0.0))));
    }

    #[test]
    fn island_support_holds_its_island_with_a_ring() {
        let p = proc();
        let m = make_frustum(Vec3::new(30.0, 30.0, 8.0), Vec3::new(30.0, 30.0, 18.0), 0.0, 10.0, 48);
        let spots = island_spots(&m, 0.25, 0.05);
        assert_eq!(spots.len(), 1, "{spots:?}");
        let bvh = Bvh::new(&m);
        let added = island_support(&m, &bvh, &spots[0], &[], &p);
        assert_eq!(added.len(), 1 + p.island_ring_count as usize, "{added:?}");
        assert!(added[0].critical && (added[0].pos - Vec3::new(30.0, 30.0, 8.0)).length() < 0.01, "{:?}", added[0].pos);
        assert!(spots[0].held_by(added[0].pos));
        for t in &added[1..] {
            assert!(on_surface(&bvh, t), "{:?} is not on the model", t.pos);
        }
    }

    /// How long the support tool takes to find islands on a large model, as
    /// the window does it. Run with:
    /// HYBRIDSLICER_BENCH_MODEL=<file.stl> cargo test bench_island_spots -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_island_spots() {
        let Ok(path) = std::env::var("HYBRIDSLICER_BENCH_MODEL") else { return };
        let mesh = crate::mesh::load(std::path::Path::new(&path)).unwrap();
        let (mn, mx) = mesh.bounds();
        // Lifted off the plate, as after the first support.
        let lift = Mat4::from_translation(Vec3::new(0.0, 0.0, 3.0 - mn.z));
        let model = mesh;
        let catalogue = crate::profiles::Catalogue::builtin();
        let name = std::env::var("HYBRIDSLICER_BENCH_PRINTER").unwrap_or_default();
        let printer = catalogue.resin_printers.iter().find(|p| p.name.contains(&name)).expect("a printer of that name").clone();
        for step in [0.05, 0.025] {
            // All the window waits for: placing the model, the search, and the marks put in place.
            let t = std::time::Instant::now();
            let mesh = model.transformed(&lift);
            let grid = spot_grid(&mesh, &printer, &proc());
            let spots: Vec<IslandSpot> = island_spots(&mesh, grid, step).into_iter().map(|s| s.moved(Vec3::ZERO)).collect();
            println!("{} triangles, {:.0} mm tall, pixel {:.0} x {:.0} um, step {step} mm: {} islands in {:.0} ms", mesh.t.len(), mx.z - mn.z, grid.cell.x * 1e3, grid.cell.y * 1e3, spots.len(), t.elapsed().as_secs_f64() * 1000.0);
            // The window asks this again for every frame, with a tip and its ring under each island.
            let bvh = Bvh::new(&mesh);
            let tips: Vec<Vec3> = spots.iter().flat_map(|s| island_support(&mesh, &bvh, s, &spots, &proc())).map(|t| t.pos).collect();
            let t = std::time::Instant::now();
            let open = spots.iter().map(|s| s.placed(Vec3::ZERO)).filter(|s| !tips.iter().any(|t| s.held_by(*t))).count();
            println!("    each frame, with {} supports: {:.2} ms, {open} left open", tips.len(), t.elapsed().as_secs_f64() * 1000.0);
        }
    }

    #[test]
    fn the_lowest_point_of_a_hanging_part_gets_a_ring() {
        let p = proc();
        let cone = make_frustum(Vec3::new(30.0, 30.0, 8.0), Vec3::new(30.0, 30.0, 18.0), 0.0, 10.0, 48);
        let sphere = make_sphere(Vec3::new(30.0, 30.0, 15.0), 10.0, 64, 32);
        for (name, m) in [("cone", cone), ("sphere", sphere)] {
            let bvh = Bvh::new(&m);
            let points = find_points(&m, &p);
            let low = points.iter().filter(|t| t.critical).map(|t| t.pos).min_by(|a, b| a.z.total_cmp(&b.z)).unwrap();
            let ring: Vec<&Target> = points.iter().filter(|t| !t.critical && t.pos.truncate().distance(low.truncate()) < p.island_ring_radius + 0.1).collect();
            assert_eq!(ring.len(), p.island_ring_count as usize, "{name}: {ring:?}");
            for t in &ring {
                assert!((t.pos.truncate().distance(low.truncate()) - p.island_ring_radius).abs() < 0.05, "{name}: {:?}", t.pos);
                assert!(t.pos.z > low.z && t.pos.z < low.z + 2.0 * p.island_ring_radius, "{name}: {:?}", t.pos);
                assert!(on_surface(&bvh, t), "{name}: {:?} is not on the model", t.pos);
            }
            // The ring stands evenly around the low point.
            let mid = ring.iter().map(|t| t.pos.truncate()).sum::<Vec2>() / ring.len() as f32;
            assert!(mid.distance(low.truncate()) < 0.1, "{name}: {mid:?}");
        }
        // Without a ring, the cone's tip has a single support near it.
        let q = ResinProcess { island_ring_count: 0, ..p };
        let cone = make_frustum(Vec3::new(30.0, 30.0, 8.0), Vec3::new(30.0, 30.0, 18.0), 0.0, 10.0, 48);
        let near_tip = find_points(&cone, &q).iter().filter(|t| t.pos.z < 8.0 + 2.0).count();
        assert_eq!(near_tip, 1);
    }

    /// A 20 mm cube turned 45° about x, so it stands on one edge running
    /// along x, lifted 6 mm off the plate.
    fn cube_on_edge() -> Mesh {
        let c = make_box(Vec3::splat(20.0)).transformed(&(Mat4::from_rotation_x(45f32.to_radians()) * Mat4::from_translation(Vec3::splat(-10.0))));
        let lift = 6.0 - c.bounds().0.z;
        c.transformed(&Mat4::from_translation(Vec3::new(40.0, 40.0, lift)))
    }

    #[test]
    fn a_part_standing_on_an_edge_gets_teeth_along_it() {
        let p = proc();
        let m = cube_on_edge();
        let (mn, mx) = m.bounds();
        let top = mn.z + p.stabilizer_height / 100.0 * (mx.z - mn.z);
        let points = find_points(&m, &p);
        let teeth: Vec<&Target> = points.iter().filter(|t| t.tooth).collect();
        assert!(teeth.len() >= 5, "{} teeth of {} points", teeth.len(), points.len());
        assert!(teeth.iter().all(|t| t.pos.z <= top + 1e-3), "teeth stay in the lowest {} %", p.stabilizer_height);
        assert!(points.iter().filter(|t| t.pos.z <= top).all(|t| t.tooth), "everything in the band is a tooth");
        // A row along the whole low edge, from x = 30 to 50.
        let owned: Vec<Target> = teeth.iter().map(|t| **t).collect();
        let gap = longest_gap(&owned, Vec3::new(30.0, 40.0, mn.z), Vec3::X, 20.0, 0.5);
        assert!(gap < p.support_spacing, "a {gap} mm stretch of the edge without a tooth");
        // Teeth are thicker, so they take more resin than plain supports in their place.
        let plain: Vec<Target> = owned.iter().map(|t| Target { tooth: false, ..*t }).collect();
        let with = build_structure(&owned, &m, &p).mesh.volume();
        let without = build_structure(&plain, &m, &p).mesh.volume();
        assert!(with > without * 1.1, "{with} with teeth, {without} without");
        // Turned off, there are none.
        let off = ResinProcess { stabilizers: false, ..p };
        assert!(find_points(&m, &off).iter().all(|t| !t.tooth));
    }

    #[test]
    fn a_cube_on_a_corner_gets_teeth_and_flat_or_round_undersides_none() {
        let p = proc();
        let corner = make_box(Vec3::splat(20.0)).transformed(&(Mat4::from_rotation_x(45f32.to_radians()) * Mat4::from_rotation_y(35.26f32.to_radians()) * Mat4::from_translation(Vec3::splat(-10.0))));
        let corner = corner.transformed(&Mat4::from_translation(Vec3::new(40.0, 40.0, 6.0 - corner.bounds().0.z)));
        assert!(find_points(&corner, &p).iter().any(|t| t.tooth));
        let flat = make_box(Vec3::splat(20.0)).transformed(&Mat4::from_translation(Vec3::new(40.0, 40.0, 6.0)));
        assert!(find_points(&flat, &p).iter().all(|t| !t.tooth));
        let ball = make_sphere(Vec3::new(30.0, 30.0, 16.0), 10.0, 64, 32);
        assert!(find_points(&ball, &p).iter().all(|t| !t.tooth));
    }

    #[test]
    fn tips_on_a_thin_rod_are_no_wider_than_the_rod() {
        let p = ResinProcess { tip_diameter: 1.5, ..proc() };
        // A 1 mm rod lying along x, 8 mm off the plate, and a 20 mm block.
        let rod = make_frustum(Vec3::new(20.0, 30.0, 8.5), Vec3::new(50.0, 30.0, 8.5), 0.5, 0.5, 24);
        let block = make_box(Vec3::splat(20.0)).transformed(&Mat4::from_translation(Vec3::new(40.0, 40.0, 6.0)));
        let (rb, bb) = (Bvh::new(&rod), Bvh::new(&block));
        let under = Target { pos: Vec3::new(35.0, 30.0, 8.0), normal: -Vec3::Z, critical: false, size: None, tooth: false, attach: None };
        let w = free_width(&rb, under.pos, under.normal);
        assert!((w - 1.0).abs() < 0.05, "the rod measures {w} mm across");
        assert!(free_width(&bb, Vec3::new(50.0, 50.0, 6.0), -Vec3::Z) > 15.0);
        // The supports built under the rod are no wider than it where they meet it.
        let points = find_points(&rod, &p);
        assert!(!points.is_empty());
        let s = build_structure(&points, &rod, &p);
        for t in &points {
            let widest = s.mesh.v.iter().filter(|v| v.z > t.pos.z - 0.01 && v.truncate().distance(t.pos.truncate()) < 1.5).map(|v| (v.y - t.pos.y).abs() * 2.0).fold(0.0f32, f32::max);
            assert!(widest > 0.2 && widest <= 1.0, "a tip {widest} mm wide at {:?}", t.pos);
        }
        // Under the block, the tip is as set.
        let b = build_structure(&[Target { pos: Vec3::new(50.0, 50.0, 6.0), ..under }], &block, &p);
        // The tip ends in a disc sunk the contact depth into the model.
        let widest = b.mesh.v.iter().filter(|v| v.z > 6.0).map(|v| v.truncate().distance(Vec2::new(50.0, 50.0)) * 2.0).fold(0.0f32, f32::max);
        assert!((widest - 1.5).abs() < 0.1, "{widest}");
    }

    /// A small figure: a head on a body, with one arm held out.
    fn figure() -> Mesh {
        let t = |x: f32, y: f32, z: f32| Mat4::from_translation(Vec3::new(x, y, z));
        let mut m = make_sphere(Vec3::new(40.0, 40.0, 40.0), 6.0, 48, 24);
        m.append(&make_frustum(Vec3::new(40.0, 40.0, 12.0), Vec3::new(40.0, 40.0, 35.0), 5.0, 7.0, 32));
        m.append(&make_box(Vec3::new(30.0, 3.0, 3.0)).transformed(&(t(25.0, 38.5, 28.0) * Mat4::from_rotation_y(-15f32.to_radians()))));
        m
    }

    #[test]
    fn neighbours_close_to_the_plate_share_a_foot() {
        let p = proc();
        let low = [
            make_box(Vec3::splat(20.0)).transformed(&Mat4::from_translation(Vec3::new(40.0, 40.0, 6.0))),
            make_box(Vec3::new(60.0, 60.0, 3.0)).transformed(&Mat4::from_translation(Vec3::new(20.0, 20.0, 6.0))),
        ];
        for m in low {
            let points = find_points(&m, &p);
            let s = build_structure(&points, &m, &p);
            // Each of these heads stood on a foot of its own before.
            assert!((s.pillars as f32) < points.len() as f32 * 0.7, "{} feet for {} heads", s.pillars, points.len());
            assert_eq!((s.skipped, s.unreachable, s.landed_on_model), (0, 0, 0));
        }
        // On a figure, every head still reaches the plate or a pillar.
        let m = figure();
        let s = build_structure(&find_points(&m, &p), &m, &p);
        assert_eq!((s.unreachable, s.landed_on_model), (0, 0));
        assert!(s.pillars <= 5, "{} feet", s.pillars);
    }

    #[test]
    fn no_support_runs_through_the_model() {
        let p = proc();
        for m in [figure(), make_box(Vec3::new(60.0, 60.0, 3.0)).transformed(&Mat4::from_translation(Vec3::new(20.0, 20.0, 6.0)))] {
            let points = find_points(&m, &p);
            let s = build_structure(&points, &m, &p);
            let bvh = Bvh::new(&m);
            let bottom = m.bounds().0.z;
            // Away from the tips, which sink into the surface on purpose,
            // no corner of any support lies inside the model.
            let inside = s.mesh.v[..].iter().filter(|v| points.iter().all(|t| t.pos.distance(**v) > p.tip_length * 0.6) && solid_at(&bvh, **v, bottom)).count();
            assert_eq!(inside, 0, "{inside} support corners inside the model");
        }
    }

    #[test]
    fn full_bracing_holds_every_tall_pillar_two_ways_or_props_it() {
        use crate::profiles::Bracing;
        let full = ResinProcess { bracing: Bracing::Full, ..proc() };
        let light = ResinProcess { bracing: Bracing::Light, ..proc() };
        // A plate held 25 mm up: many tall pillars side by side.
        let plate = make_box(Vec3::new(30.0, 30.0, 3.0)).transformed(&Mat4::from_translation(Vec3::new(30.0, 30.0, 25.0)));
        let points = find_points(&plate, &full);
        let f = build_structure(&points, &plate, &full);
        let l = build_structure(&points, &plate, &light);
        assert!(f.pillars > 4 && f.braces > l.braces, "{} braces full, {} light", f.braces, l.braces);
        assert_eq!(f.unbraced, 0);
        // A small ball high up has one pillar with nothing to tie it to: it gets a kickstand.
        let ball = make_sphere(Vec3::new(40.0, 40.0, 30.0), 1.5, 24, 12);
        let points = find_points(&ball, &ResinProcess { island_ring_count: 0, ..full.clone() });
        let b = build_structure(&points, &ball, &full);
        assert_eq!((b.pillars, b.kickstands, b.unbraced), (1, 1, 0), "{} pillars", b.pillars);
        // Off means none at all.
        let off = build_structure(&points, &ball, &ResinProcess { bracing: Bracing::Off, ..full.clone() });
        assert_eq!((off.braces, off.kickstands), (0, 0));
        // Braces and struts keep out of the model: a figure, braced in full.
        let m = figure();
        let points = find_points(&m, &full);
        let s = build_structure(&points, &m, &full);
        let bvh = Bvh::new(&m);
        let bottom = m.bounds().0.z;
        let inside = s.mesh.v.iter().filter(|v| points.iter().all(|t| t.pos.distance(**v) > full.tip_length * 0.6) && solid_at(&bvh, **v, bottom)).count();
        assert_eq!(inside, 0);
    }

    #[test]
    fn large_models_get_thicker_supports_small_ones_the_settings() {
        let p = proc();
        let small = make_box(Vec3::new(20.0, 20.0, 15.0)).transformed(&Mat4::from_translation(Vec3::new(40.0, 40.0, 6.0)));
        let big = make_box(Vec3::new(60.0, 60.0, 40.0)).transformed(&Mat4::from_translation(Vec3::new(20.0, 20.0, 6.0)));
        assert_eq!(size_factor(&small, 1.6), 1.0);
        // The same model at twice the size: eight times as heavy.
        assert!(size_factor(&small.transformed(&Mat4::from_scale(Vec3::splat(2.0))), 1.6) > 1.3);
        let f = size_factor(&big, 1.6);
        assert!(f > 1.5 && f <= 1.6, "{f}");
        let tall = make_box(Vec3::new(10.0, 10.0, 160.0));
        assert!((size_factor(&tall, 1.6) - (1.0 + 100.0 / 300.0)).abs() < 1e-3);
        // One support under each: the pillar under the big model is thicker by
        // the factor, the one under the small model is as set.
        let under = |m: &Mesh, q: &ResinProcess| {
            let t = Target { pos: Vec3::new(45.0, 45.0, 6.0), normal: -Vec3::Z, critical: false, size: None, tooth: false, attach: None };
            let s = build_structure(&[t], m, q);
            // Widest point of the shaft half way down.
            s.mesh.v.iter().filter(|v| (v.z - 2.5).abs() < 1.6 && v.truncate().distance(Vec2::new(45.0, 45.0)) < 3.0).map(|v| v.truncate().distance(Vec2::new(45.0, 45.0))).fold(0.0f32, f32::max)
        };
        let raftless = ResinProcess { raft: false, ..p.clone() };
        let (rs, rb) = (under(&small, &raftless), under(&big, &raftless));
        // Pillars grow half as much as the model's factor, like the tips.
        let half = 1.0 + (f - 1.0) * 0.5;
        assert!(rs > 0.3 && (rb / rs - half).abs() < 0.05, "{rs} small, {rb} big, factor {f}");
        // Turned off, both are as set.
        let off = ResinProcess { support_auto_size: false, ..raftless };
        assert!((under(&big, &off) - rs).abs() < 1e-3);
    }

    #[test]
    fn painted_areas_get_no_tips() {
        let p = proc();
        // Two boxes side by side, 6 mm up; the underside of the left one is painted.
        let left = make_box(Vec3::new(20.0, 20.0, 10.0)).transformed(&Mat4::from_translation(Vec3::new(20.0, 40.0, 6.0)));
        let right = make_box(Vec3::new(20.0, 20.0, 10.0)).transformed(&Mat4::from_translation(Vec3::new(50.0, 40.0, 6.0)));
        let mut m = left.clone();
        m.append(&right);
        let blocked: Vec<bool> = (0..m.t.len()).map(|i| i < left.t.len() && m.tri_normal(i).z < -0.9).collect();
        assert!(blocked.iter().filter(|b| **b).count() >= 2);
        let points = find_points_with(&m, &p, &blocked);
        let on_left = points.iter().filter(|t| t.pos.x < 41.0).count();
        let on_right = points.iter().filter(|t| t.pos.x > 49.0).count();
        assert_eq!(on_left, 0, "tips on the painted underside");
        // The other box is held as before.
        assert_eq!(on_right, find_points(&right, &p).len());
    }

    #[test]
    fn model_on_the_plate_needs_nothing() {
        let m = make_box(Vec3::splat(10.0));
        assert!(find_points(&m, &proc()).is_empty());
    }

    #[test]
    fn pillars_avoid_the_model() {
        // A shelf above a block: the pillar can't go straight down.
        let mut m = make_box(Vec3::new(30.0, 30.0, 4.0));
        let shelf = make_box(Vec3::new(10.0, 10.0, 2.0)).transformed(&Mat4::from_translation(Vec3::new(10.0, 10.0, 12.0)));
        m.append(&shelf);
        let m = m.transformed(&Mat4::from_translation(Vec3::new(30.0, 30.0, 0.0)));
        let points: Vec<Target> = vec![(Vec3::new(45.0, 45.0, 12.0), -Vec3::Z).into()];
        let s = build_structure(&points, &m, &proc());
        assert_eq!(s.pillars + s.landed_on_model, 1);
    }

    #[test]
    fn nearby_points_share_pillars() {
        let m = make_box(Vec3::new(4.0, 4.0, 4.0)).transformed(&Mat4::from_translation(Vec3::new(200.0, 200.0, 50.0)));
        let points: Vec<Target> = (0..5)
            .map(|i| (Vec3::new(20.0 + i as f32 * 2.0, 20.0, 30.0 + i as f32), -Vec3::Z).into())
            .collect();
        let s = build_structure(&points, &m, &proc());
        assert!(s.pillars < 5, "{} pillars", s.pillars);
        assert!(s.branches >= 1);
    }

    /// Distance from a point to the nearest of some boxes (min, max corners).
    fn distance_to_boxes(p: Vec3, boxes: &[(Vec3, Vec3)]) -> f32 {
        boxes
            .iter()
            .map(|(a, b)| {
                let q = (*a - p).max(p - *b).max(Vec3::ZERO);
                q.length()
            })
            .fold(f32::MAX, f32::min)
    }

    #[test]
    fn supports_touch_the_model_only_at_their_tips() {
        // A ledge sticking out from a tall wall: the obvious straight-down path
        // runs right beside the wall, where a careless pillar would graze it.
        let wall = (Vec3::new(30.0, 30.0, 0.0), Vec3::new(34.0, 60.0, 30.0));
        let ledge = (Vec3::new(34.0, 30.0, 22.0), Vec3::new(48.0, 60.0, 25.0));
        let mut m = make_box(wall.1 - wall.0).transformed(&Mat4::from_translation(wall.0));
        m.append(&make_box(ledge.1 - ledge.0).transformed(&Mat4::from_translation(ledge.0)));
        let p = proc();
        let points = find_points(&m, &p);
        assert!(!points.is_empty());
        let s = build_structure(&points, &m, &p);
        assert!(s.pillars > 0);
        assert_eq!(s.landed_on_model, 0, "nothing needs to stand on the model here");
        // Away from the tips, every part of every support keeps its distance.
        let tips: Vec<Vec3> = points.iter().map(|t| t.pos).collect();
        let mut too_close = 0;
        for v in &s.mesh.v {
            if tips.iter().any(|t| t.distance(*v) < p.tip_length + 0.6) {
                continue;
            }
            if distance_to_boxes(*v, &[wall, ledge]) < CLEARANCE * 0.5 {
                too_close += 1;
            }
        }
        assert_eq!(too_close, 0, "supports graze the model in {too_close} places");
    }

    #[test]
    fn tips_are_thin_and_shallow() {
        let p = proc();
        assert!(p.tip_diameter <= 0.4, "{}", p.tip_diameter);
        assert!(p.contact_depth <= 0.2, "{}", p.contact_depth);
        let m = make_box(Vec3::splat(10.0)).transformed(&Mat4::from_translation(Vec3::new(40.0, 40.0, 6.0)));
        let s = build_structure(&find_points(&m, &p), &m, &p);
        // Nothing reaches deeper into the model than the contact depth.
        let deepest = s.mesh.v.iter().filter(|v| v.x > 40.0 && v.x < 50.0 && v.y > 40.0 && v.y < 50.0).map(|v| v.z).fold(0.0f32, f32::max);
        assert!(deepest <= 6.0 + p.contact_depth + 1e-3, "{deepest}");
    }

    #[test]
    fn kept_sizes_stay_when_the_strength_changes() {
        use crate::profiles::SupportPreset;
        let m = make_box(Vec3::splat(10.0)).transformed(&Mat4::from_translation(Vec3::new(40.0, 40.0, 6.0)));
        let (mut light, mut heavy) = (proc(), proc());
        (light.raft, heavy.raft) = (false, false);
        SupportPreset::Light.apply(&mut light);
        SupportPreset::Heavy.apply(&mut heavy);
        let at = |size| vec![Target { pos: Vec3::new(45.0, 45.0, 6.0), normal: -Vec3::Z, critical: false, size, tooth: false, attach: None }];
        let volume = |t: &[Target], p: &ResinProcess| build_structure(t, &m, p).mesh.volume();
        let light_now = volume(&at(None), &light);
        let heavy_now = volume(&at(None), &heavy);
        assert!(heavy_now > light_now * 1.5, "{heavy_now} vs {light_now}");
        // A support kept at light stays light after switching to heavy, and the other way round.
        assert_eq!(volume(&at(Some(SupportSize::of(&light))), &heavy), light_now);
        assert_eq!(volume(&at(Some(SupportSize::of(&heavy))), &light), heavy_now);
        // Kept and new supports side by side: a light one and a heavy one.
        let mut both = at(Some(SupportSize::of(&light)));
        both.push(Target { pos: Vec3::new(42.0, 42.0, 6.0), normal: -Vec3::Z, critical: false, size: None, tooth: false, attach: None });
        let s = build_structure(&both, &m, &heavy);
        // The heavy one does not hang off the thinner pillar of the light one.
        assert_eq!(s.pillars, 2);
    }

    #[test]
    fn surface_spots_without_a_path_are_left_out_not_planted_on_the_model() {
        // A small hood over a block: under it there's no route to the plate.
        let base = (Vec3::new(20.0, 20.0, 0.0), Vec3::new(50.0, 50.0, 10.0));
        let hood = (Vec3::new(30.0, 30.0, 18.0), Vec3::new(40.0, 40.0, 19.0));
        let mut m = make_box(base.1 - base.0).transformed(&Mat4::from_translation(base.0));
        m.append(&make_box(hood.1 - hood.0).transformed(&Mat4::from_translation(hood.0)));
        let p = proc();
        let surface_only: Vec<Target> = vec![Target { pos: Vec3::new(35.0, 35.0, 18.0), normal: -Vec3::Z, critical: false, size: None, tooth: false, attach: None }];
        let s = build_structure(&surface_only, &m, &p);
        assert_eq!(s.landed_on_model, 0);
        assert_eq!(s.skipped, 1);
        // A part that would fall off still gets held, standing on the model.
        let must: Vec<Target> = vec![(Vec3::new(35.0, 35.0, 18.0), -Vec3::Z).into()];
        let s = build_structure(&must, &m, &p);
        assert_eq!(s.landed_on_model, 1);
    }

    /// A plate held 25 mm up, on many tall pillars.
    fn high_plate() -> Mesh {
        make_box(Vec3::new(30.0, 30.0, 3.0)).transformed(&Mat4::from_translation(Vec3::new(30.0, 30.0, 25.0)))
    }

    /// Two heads far enough apart for a pillar each, `apart` mm.
    fn two_pillars(apart: f32, p: &ResinProcess) -> Structure {
        let m = high_plate();
        let at = |x: f32| Target { pos: Vec3::new(x, 45.0, 25.0), normal: -Vec3::Z, critical: true, size: None, tooth: false, attach: None };
        build_structure(&[at(40.0), at(40.0 + apart)], &m, &ResinProcess { raft: false, branch_count: 0, ..p.clone() })
    }

    #[test]
    fn each_brace_pattern_ties_two_pillars_its_own_way() {
        let p = ResinProcess { brace_start: 3.0, brace_pattern: BracePattern::Single, ..proc() };
        let with = |pattern| two_pillars(6.0, &ResinProcess { brace_pattern: pattern, ..p.clone() });
        let (zigzag, single, cross) = (with(BracePattern::Zigzag), with(BracePattern::Single), with(BracePattern::Cross));
        // The heads are 2 mm long, so the pillars are 23 mm tall and braces fit from 3 to 21 mm,
        // each 6 mm high at 45°: two with room to spare. Both pillars start a zigzag.
        assert_eq!((zigzag.pillars, zigzag.braces, single.braces, cross.braces), (2, 4, 2, 4));
        // A gap leaves fewer, a higher start too, and pillars out of reach or too short none.
        assert_eq!(two_pillars(6.0, &ResinProcess { brace_gap: 8.0, ..p.clone() }).braces, 1);
        assert_eq!(two_pillars(6.0, &ResinProcess { brace_start: 12.0, ..p.clone() }).braces, 1);
        assert_eq!(two_pillars(6.0, &ResinProcess { brace_reach: 5.0, ..p.clone() }).braces, 0);
        assert_eq!(two_pillars(6.0, &ResinProcess { brace_from: 30.0, ..p.clone() }).braces, 0);
        // A brace's own thickness: volume grows with its square, up to the pillar's.
        let volume = |d: f32| two_pillars(6.0, &ResinProcess { brace_diameter: d, ..p.clone() }).mesh.volume();
        // Two eight-sided rods 6 mm across and 6 mm up, 0.8 mm thick instead of 0.4.
        let more = 2.0 * 6.0 * 2f32.sqrt() * (8.0 * 0.5 * std::f32::consts::FRAC_PI_4.sin()) * (0.4 * 0.4 - 0.2 * 0.2);
        assert!((volume(0.8) - volume(0.4) - more).abs() < more * 0.02, "{} {more}", volume(0.8) - volume(0.4));
        assert!((volume(3.0) - volume(p.pillar_diameter)).abs() < 1e-2);
    }

    #[test]
    fn feet_have_the_disc_and_cone_asked_for() {
        let m = high_plate();
        let t = Target { pos: Vec3::new(45.0, 45.0, 25.0), normal: -Vec3::Z, critical: true, size: None, tooth: false, attach: None };
        // How wide the foot is at a height, seen in a cut through it.
        let wide = |p: &ResinProcess, z: f64| {
            let s = build_structure(&[t], &m, p);
            let (loops, _) = crate::slicing::slice_mesh(&s.mesh, &[z]);
            loops[0].iter().flatten().map(|q| q.x).fold(f64::MIN, f64::max) - 45.0
        };
        let p = ResinProcess { raft: false, base_disc: 1.0, base_cone: 2.0, bracing: Bracing::Off, support_auto_size: false, ..proc() };
        let r = p.base_diameter as f64 * 0.5;
        assert!((wide(&p, 0.5) - r).abs() < 0.1, "the disc is as wide as the base: {}", wide(&p, 0.5));
        assert!(wide(&p, 2.0) < r * 0.75 && wide(&p, 2.0) > r * 0.4, "half way up the cone: {}", wide(&p, 2.0));
        assert!(wide(&p, 3.5) < r * 0.4, "above the cone is the pillar: {}", wide(&p, 3.5));
        // On a raft the foot stands on top of it, and the raft reaches under all of it.
        let on = ResinProcess { raft: true, base_on_raft: true, raft_margin: 0.0, ..p };
        let above = on.raft_height as f64 + 0.5;
        assert!((wide(&on, above) - r).abs() < 0.1, "{}", wide(&on, above));
        assert!(wide(&on, 0.5) >= r - 0.1, "{}", wide(&on, 0.5));
        assert!(wide(&ResinProcess { base_on_raft: false, ..on }, above) < r * 0.5);
    }

    #[test]
    fn raft_walls_and_lines_follow_their_settings() {
        let keep = Vec::new();
        let base = ResinProcess { raft_vents: false, raft_chamfer: 0.0, raft_height: 1.0, raft_wall_height: 3.0, ..proc() };
        let at = |p: &ResinProcess| build_raft(&feet(), 2.5, &keep, p);
        let cut = |p: &ResinProcess, z: f64| {
            let (loops, _) = crate::slicing::slice_mesh(&at(p), &[z]);
            let region: geom::Region = loops[0].iter().filter(|l| l.len() >= 3).map(|l| geom::path_from(l)).collect();
            geom::union(&region)
        };
        // Only a wall: nothing between it, and it stands on the plate.
        let only = ResinProcess { raft_type: RaftType::WallOnly, ..base.clone() };
        let (mn, mx) = at(&only).bounds();
        assert_eq!((mn.z, mx.z), (0.0, 3.0));
        assert!(at(&only).volume() < at(&base).volume() * 0.4);
        // Twice as thick is about twice the area; wider gaps leave less, more often even less.
        let area = |p: &ResinProcess| extrude_region(&cut(p, 1.5), 0.0, 1.0).volume();
        let thin = ResinProcess { raft_wall_thickness: 1.0, raft_wall_gap: 1.0, ..only.clone() };
        let double = area(&ResinProcess { raft_wall_thickness: 2.0, ..thin.clone() }) / area(&thin);
        assert!((1.8..2.1).contains(&double), "{double}");
        let count = |p: &ResinProcess| geom::islands(&cut(p, 1.5)).len();
        assert_eq!(count(&thin), 17);
        assert_eq!(count(&ResinProcess { raft_wall_gap_every: 5.0, ..thin.clone() }), 33);
        // Lines with a wall: bars below, wall above. Lower bars stop at their own height.
        let lines = ResinProcess { raft_type: RaftType::LinesWall, ..base.clone() };
        assert!((at(&lines).bounds().1.z - 4.0).abs() < 1e-3);
        let low = ResinProcess { raft_line_height: 0.4, ..lines.clone() };
        let area = |p: &ResinProcess, z: f64| extrude_region(&cut(p, z), 0.0, 1.0).volume();
        assert!((area(&low, 0.2) - area(&lines, 0.2)).abs() < area(&lines, 0.2) * 0.02);
        assert!(area(&low, 0.7) < area(&lines, 0.7) * 0.9, "above the bars only the rim and discs are left");
        let wide = ResinProcess { raft_line_width: 3.0, ..lines.clone() };
        assert!(area(&wide, 0.2) > area(&lines, 0.2) * 1.05);
    }

    #[test]
    fn pillars_stand_on_the_plate_inside_a_raft_that_is_only_a_wall() {
        let m = high_plate();
        let p = ResinProcess { raft_type: RaftType::WallOnly, ..proc() };
        let s = build_structure(&find_points(&m, &p), &m, &p);
        let (pillars, wall) = split_raft(&s.mesh, s.raft_start);
        assert_eq!(pillars.bounds().0.z, 0.0);
        let ((a, b), (c, d)) = (pillars.bounds(), wall.bounds());
        assert!(c.x < a.x && c.y < a.y && d.x > b.x && d.y > b.y, "the wall runs around the feet");
    }

    #[test]
    fn small_undersides_are_left_out_but_never_a_part_starting_in_mid_air() {
        let at = |x: f32, y: f32, z: f32| Mat4::from_translation(Vec3::new(x, y, z));
        // A post on the plate with a large and a small ledge, and a ball hanging free.
        let mut m = make_box(Vec3::new(10.0, 10.0, 40.0)).transformed(&at(20.0, 20.0, 0.0));
        m.append(&make_box(Vec3::new(20.0, 10.0, 3.0)).transformed(&at(29.5, 20.0, 20.0)));
        m.append(&make_box(Vec3::new(3.0, 3.0, 3.0)).transformed(&at(17.5, 23.0, 30.0)));
        m.append(&make_sphere(Vec3::new(5.0, 5.0, 12.0), 1.0, 24, 12));
        let near = |p: &ResinProcess, lo: Vec3, hi: Vec3| find_points(&m, p).iter().filter(|t| t.pos.cmpge(lo).all() && t.pos.cmple(hi).all()).count();
        let (small, large, ball) = ((Vec3::new(17.0, 22.0, 29.0), Vec3::new(20.0, 27.0, 31.0)), (Vec3::new(29.0, 19.0, 19.0), Vec3::new(50.0, 31.0, 21.0)), (Vec3::new(3.0, 3.0, 10.0), Vec3::new(7.0, 7.0, 14.0)));
        let all = proc();
        assert!(near(&all, small.0, small.1) > 0);
        let some = ResinProcess { support_min_area: 20.0, ..proc() };
        assert_eq!(near(&some, small.0, small.1), 0);
        assert_eq!(near(&some, large.0, large.1), near(&all, large.0, large.1));
        assert!(near(&some, ball.0, ball.1) > 0);
        // Slopes closer together or further apart.
        let ball = make_sphere(Vec3::new(40.0, 40.0, 25.0), 15.0, 96, 48);
        let count = |extra: f32| find_points(&ball, &ResinProcess { support_slope_extra: extra, ..proc() }).len();
        assert!(count(0.0) > count(90.0) && count(90.0) > count(200.0), "{} {} {}", count(0.0), count(90.0), count(200.0));
    }

    #[test]
    fn a_ball_tip_cuts_the_surface_in_a_circle_of_the_tips_size() {
        let m = high_plate();
        let t = Target { pos: Vec3::new(45.0, 45.0, 25.0), normal: -Vec3::Z, critical: true, size: None, tooth: false, attach: None };
        let p = ResinProcess { tip_shape: TipShape::Ball, tip_diameter: 0.6, contact_depth: 0.12, support_auto_size: false, ..proc() };
        let s = build_structure(&[t], &m, &p);
        let top = s.mesh.bounds().1.z;
        assert!((top - 25.12).abs() < 0.01, "it sinks in by the contact depth: {top}");
        let (loops, _) = crate::slicing::slice_mesh(&s.mesh, &[25.0]);
        let r = loops[0].iter().flatten().map(|q| q.distance(DVec2::new(45.0, 45.0))).fold(0.0, f64::max);
        assert!((r - 0.3).abs() < 0.04, "{r}");
    }

    #[test]
    fn branch_settings_decide_who_shares_a_pillar() {
        let m = high_plate();
        let points = find_points(&m, &proc());
        let pillars = |p: ResinProcess| build_structure(&points, &m, &p).pillars;
        let usual = pillars(proc());
        assert_eq!(pillars(ResinProcess { branch_count: 0, ..proc() }), points.len(), "none shared");
        assert!(pillars(ResinProcess { branch_count: 1, ..proc() }) > usual);
        // Thicker branches use more resin on the same layout; a leaner limit keeps tips upright.
        let volume = |p: ResinProcess| build_structure(&points[..1], &m, &p).mesh.volume();
        assert!(volume(ResinProcess { branch_thickness: 100.0, ..proc() }) > volume(proc()));
        let ball = make_sphere(Vec3::new(45.0, 45.0, 30.0), 10.0, 64, 32);
        let slope = Vec3::new(0.7, 0.0, -0.714).normalize();
        let t = Target { pos: Vec3::new(45.0, 45.0, 30.0) + slope * 10.0, normal: slope, critical: true, size: None, tooth: false, attach: None };
        // How far the pillar stands from the tip: as far as the head leans.
        let lean = |deg: f32| {
            let s = build_structure(&[t], &ball, &ResinProcess { tip_lean: deg, raft: false, ..proc() });
            let foot: Vec<Vec3> = s.mesh.v.iter().copied().filter(|v| v.z < 0.01).collect();
            (foot.iter().map(|v| v.x).sum::<f32>() / foot.len() as f32) - t.pos.x
        };
        assert!(lean(45.0) > lean(20.0) + 0.3, "{} {}", lean(45.0), lean(20.0));
    }

    #[test]
    fn a_support_on_the_model_may_lean_to_find_its_foot() {
        // A ball hangs over a floor, with a steep spike right below it.
        let at = |x: f32, y: f32, z: f32| Mat4::from_translation(Vec3::new(x, y, z));
        let mut m = make_box(Vec3::new(40.0, 40.0, 2.0)).transformed(&at(20.0, 20.0, 5.0));
        // No foot can stand on its side.
        m.append(&make_frustum(Vec3::new(40.4, 40.0, 6.9), Vec3::new(40.4, 40.0, 17.0), 2.5, 0.1, 24));
        m.append(&make_sphere(Vec3::new(40.0, 40.0, 24.0), 1.5, 24, 12));
        let t = Target { pos: Vec3::new(40.0, 40.0, 22.5), normal: -Vec3::Z, critical: true, size: None, tooth: false, attach: None };
        let straight = build_structure(&[t], &m, &proc());
        let leaning = build_structure(&[t], &m, &ResinProcess { model_lean: 45.0, ..proc() });
        assert_eq!((straight.landed_on_model, straight.unreachable), (0, 1));
        assert_eq!((leaning.landed_on_model, leaning.unreachable), (1, 0));
        // Its foot sinks into the floor by the contact depth, no more.
        let low = leaning.mesh.bounds().0.z;
        assert!(low < 7.0 && low > 6.7, "{low}");
    }

    #[test]
    fn supports_are_built_again_when_any_setting_of_their_shape_changes() {
        use serde_json::Value;
        let usual = shape_key(&proc());
        let Ok(Value::Object(all)) = serde_json::to_value(proc()) else { panic!() };
        // Settings that place supports or belong to other parts of a print.
        let placing = ["support_angle", "support_spacing", "support_coverage", "support_flat_extra", "support_slope_extra", "support_min_area"];
        for (name, v) in &all {
            let shape = ["tip_", "contact_", "pillar_", "base_", "branch_", "brace_", "bracing", "raft", "model_lean", "supports_on_model", "support_auto_size", "support_max_growth"];
            if !shape.iter().any(|s| name.starts_with(s)) || placing.contains(&name.as_str()) {
                continue;
            }
            let other = match (name.as_str(), v) {
                ("tip_shape", _) => "Ball".into(),
                ("bracing", _) => "Full".into(),
                ("brace_pattern", _) => "Cross".into(),
                ("raft_type", _) => "LinesWall".into(),
                (_, Value::Bool(b)) => Value::Bool(!b),
                (_, v) if v.is_u64() => (v.as_u64().unwrap() + 1).into(),
                (_, v) => (v.as_f64().unwrap() + 1.0).into(),
            };
            let mut changed = all.clone();
            changed.insert(name.clone(), other);
            let p: ResinProcess = serde_json::from_value(Value::Object(changed)).unwrap();
            assert_ne!(shape_key(&p), usual, "{name} is missing from shape_key");
        }
    }

    /// Two slabs, 40 mm wide, with room between them for a bridge: the lower one's top at 10 mm,
    /// the upper one's underside `gap` higher.
    fn two_slabs(gap: f32) -> Mesh {
        let slab = |z: f32| make_box(Vec3::new(40.0, 40.0, 4.0)).transformed(&glam::Mat4::from_translation(Vec3::new(60.0, 60.0, z)));
        let low = slab(0.0);
        let top = low.bounds().1.z;
        let mut m = low.transformed(&glam::Mat4::from_translation(Vec3::Z * (10.0 - top)));
        let high = slab(0.0);
        let under = high.bounds().0.z;
        m.append(&high.transformed(&glam::Mat4::from_translation(Vec3::Z * (10.0 + gap - under))));
        m
    }

    fn bridge(from: Vec3, to: Vec3) -> SupportLink {
        SupportLink::Bridge { from: from.into(), from_normal: [0.0, 0.0, 1.0], to: to.into(), to_normal: [0.0, 0.0, -1.0] }
    }

    #[test]
    fn a_bridge_reaches_into_both_parts_and_a_long_one_is_thicker_in_the_middle() {
        let p = ResinProcess { support_auto_size: false, ..proc() };
        for (gap, wide) in [(4.0, p.pillar_diameter * p.branch_thickness / 100.0), (15.0, p.pillar_diameter)] {
            let model = two_slabs(gap);
            let link = bridge(Vec3::new(60.0, 60.0, 10.0), Vec3::new(60.0, 60.0, 10.0 + gap));
            let s = build_with_links(&[], &[link], &model, &p);
            assert!(s.loose.is_empty(), "{gap} mm");
            let (a, b) = s.mesh.bounds();
            assert!((a.z - (10.0 - p.contact_depth)).abs() < 0.01 && (b.z - (10.0 + gap + p.contact_depth)).abs() < 0.01, "{a:?} {b:?}");
            assert!((b.x - a.x - wide).abs() < 0.12, "{gap} mm: {} wide, not {wide}", b.x - a.x);
            assert_eq!(s.raft_start, s.mesh.t.len(), "nothing stands on the plate, so there is no raft");
        }
    }

    #[test]
    fn a_bridge_through_the_model_or_along_a_surface_is_left_out() {
        let p = proc();
        let model = two_slabs(10.0);
        let through = bridge(Vec3::new(60.0, 60.0, 10.0), Vec3::new(60.0, 60.0, 24.0));
        let flat = bridge(Vec3::new(50.0, 60.0, 10.0), Vec3::new(70.0, 60.0, 10.0));
        let s = build_with_links(&[], &[through, flat], &model, &p);
        assert_eq!(s.loose, vec![0, 1]);
        assert!(s.mesh.is_empty());
    }

    #[test]
    fn a_branch_by_hand_slides_down_its_pillar_until_it_is_steep_enough() {
        let model = make_box(Vec3::new(40.0, 40.0, 4.0)).transformed(&glam::Mat4::from_translation(Vec3::new(60.0, 60.0, 0.0)));
        let model = model.transformed(&glam::Mat4::from_translation(Vec3::Z * (30.0 - model.bounds().0.z)));
        let p = ResinProcess { raft: false, bracing: Bracing::Off, support_auto_size: false, ..proc() };
        let post = Target::from((Vec3::new(54.0, 60.0, 30.0), Vec3::NEG_Z));
        let at = |x: f32, z: f32| Target { attach: Some(Vec3::new(54.0, 60.0, z)), ..Target::from((Vec3::new(x, 60.0, 30.0), Vec3::NEG_Z)) };
        let s = build_structure(&[at(66.0, 26.0), post], &model, &p);
        assert_eq!((s.pillars, s.branches, s.apart.len()), (1, 1, 0));
        let rod = s.rods.iter().find(|r| r.kind == RodKind::Branch).unwrap();
        assert!((rod.a.z - rod.b.z - 12.0).abs() < 0.01, "45° over 12 mm: {rod:?}");
        // Right beside the pillar it is one short cone from the surface.
        let s = build_structure(&[at(56.0, 27.0), post], &model, &p);
        let rod = s.rods.iter().find(|r| r.kind == RodKind::Branch).unwrap();
        assert_eq!(rod.a.z, 30.0);
        assert!(rod.b.distance(Vec3::new(54.0, 60.0, 27.0)) < 0.01, "{rod:?}");
        // With no support there any more it stands on its own.
        let s = build_structure(&[at(66.0, 26.0)], &model, &p);
        assert_eq!((s.pillars, s.branches), (1, 0));
    }

    #[test]
    fn braces_and_kickstands_by_hand_hold_on_to_supports_only() {
        let model = make_box(Vec3::new(40.0, 40.0, 4.0)).transformed(&glam::Mat4::from_translation(Vec3::new(60.0, 60.0, 0.0)));
        let model = model.transformed(&glam::Mat4::from_translation(Vec3::Z * (30.0 - model.bounds().0.z)));
        let p = ResinProcess { bracing: Bracing::Off, support_auto_size: false, ..proc() };
        let posts = [50.0, 70.0].map(|x| Target::from((Vec3::new(x, 60.0, 30.0), Vec3::NEG_Z)));
        let brace = SupportLink::Brace { from: [51.0, 60.0, 5.0], to: [69.0, 60.0, 22.0] };
        let same = SupportLink::Brace { from: [50.0, 60.0, 5.0], to: [50.0, 60.0, 22.0] };
        let nowhere = SupportLink::Brace { from: [50.0, 60.0, 5.0], to: [60.0, 60.0, 22.0] };
        let prop = SupportLink::Kickstand { at: [70.6, 60.0, 12.0] };
        let plain = build_structure(&posts, &model, &p);
        let s = build_with_links(&posts, &[brace, same, nowhere, prop], &model, &p);
        assert_eq!(s.loose, vec![1, 2]);
        assert_eq!((s.braces, s.kickstands), (1, 1));
        let rod = s.rods.iter().find(|r| r.link == Some(0)).unwrap();
        assert!(rod.a.distance(Vec3::new(50.0, 60.0, 5.0)) < 0.01 && rod.b.distance(Vec3::new(70.0, 60.0, 22.0)) < 0.01, "on the pillars' middle: {rod:?}");
        let strut = s.rods.iter().find(|r| r.link == Some(3)).unwrap();
        assert!(((strut.b.x - 70.0) - (strut.a.z - strut.b.z)).abs() < 0.01, "45° away from the pillar: {strut:?}");
        assert!(s.mesh.bounds().1.x > plain.mesh.bounds().1.x + 5.0, "the raft reaches under the strut's foot");
        assert!(s.rods.iter().filter(|r| r.link.is_none()).count() == plain.rods.len());
    }
}
