//! From mesh to per-layer plans: outlines, walls, surfaces, fill, supports,
//! skirt and raft. Nothing here knows about G-code; it runs in parallel.

use super::infill;
use super::support::{self, SupportLayer};
use super::{bead_spacing, skeleton, ExPath, Feature, FdmJob};
use crate::geom::{self, EdgeIndex, Polyline, Region};
use crate::profiles::{BrimType, FdmProcess, FuzzyHow, FuzzyMode, FuzzyNoise, InfillPattern, IroningType, ShellCheck, SurfacePattern, WallGenerator};
use crate::slicing::{slice_mesh, Progress};
use glam::DVec2;
use rayon::prelude::*;
use std::f64::consts::{PI, TAU};

pub struct IslandPlan {
    pub comb: EdgeIndex,
    pub center: DVec2,
    /// Wall loops grouped by depth; index 0 is the outer wall.
    pub walls: Vec<Vec<ExPath>>,
    pub thin: Vec<ExPath>,
    pub fill: Vec<ExPath>,
    /// Ironing passes run last, after everything else on this island.
    pub ironing: Vec<ExPath>,
}

#[derive(Default)]
pub struct ObjectLayer {
    pub islands: Vec<IslandPlan>,
    pub support: Vec<ExPath>,
    pub comb_support: Option<EdgeIndex>,
}

pub struct Layer {
    pub z: f64,
    pub height: f64,
}

pub struct Plan {
    pub layers: Vec<Layer>,
    pub objects: Vec<Vec<ObjectLayer>>,
    /// Skirt and brim extrusions, printed on the first layer.
    pub adhesion: Vec<ExPath>,
    /// The skirt again, at the normal line width, for the layers above the first.
    pub skirt_up: Vec<ExPath>,
    /// How many layers, the first one included, get a skirt.
    pub skirt_layers: usize,
    /// Printing one model after another with a skirt round each: every model's own skirt,
    /// printed just before it. Empty otherwise.
    pub object_skirts: Vec<Vec<ExPath>>,
    /// Raft layers, printed below everything else: (z, height, paths).
    pub raft: Vec<(f64, f64, Vec<ExPath>)>,
    pub z_shift: f64,
    pub warnings: Vec<String>,
    pub spiral_from: Option<usize>,
}

/// The outline of a mesh on every layer, with size correction applied.
/// The count is how many gaps in a damaged surface had to be bridged.
/// How far (mm) an outline point may be moved to drop it. A sliced scan or sculpt
/// has far more points than a nozzle can print; 10 microns is invisible, and it is
/// OrcaSlicer's default "resolution".
const OUTLINE_TOLERANCE_MM: f64 = 0.01;

/// Round holes redrawn as the polygons a printer can really make, each one
/// wide enough that the hole doesn't print too small.
fn polyholes(r: &Region, max_diameter: f64, nozzle: f64) -> Region {
    let mut out: Region = Vec::with_capacity(r.len());
    for path in r {
        let area = geom::path_area_mm2(path);
        if area >= 0.0 {
            out.push(path.clone());
            continue;
        }
        let pts = geom::path_to_mm(path);
        let hole = -area;
        let perimeter: f64 = (0..pts.len()).map(|k| pts[k].distance(pts[(k + 1) % pts.len()])).sum();
        // Only near-circular holes: circularity 4*pi*A / P^2 is close to 1.
        let circularity = 4.0 * PI * hole / (perimeter * perimeter).max(1e-9);
        let d = 2.0 * (hole / PI).sqrt();
        if circularity < 0.85 || d > max_diameter || d < nozzle {
            out.push(path.clone());
            continue;
        }
        let centre = pts.iter().fold(DVec2::ZERO, |a, p| a + *p) / pts.len() as f64;
        let n = ((PI / (1.0 - (nozzle / d).min(0.95)).acos()).ceil() as usize).clamp(4, 64);
        let radius = d * 0.5 / (PI / n as f64).cos();
        let mut poly: Vec<DVec2> = (0..n)
            .map(|k| {
                let a = TAU * k as f64 / n as f64;
                centre + DVec2::new(a.cos(), a.sin()) * radius
            })
            .collect();
        // Holes run clockwise.
        poly.reverse();
        out.push(geom::path_from(&poly));
    }
    out
}

/// The outlines of the parts added to one model, layer by layer.
#[derive(Default)]
pub(super) struct PartLayers {
    /// Everything cut out, per layer; empty without cut-outs.
    negative: Vec<Region>,
    block: Vec<Region>,
    enforce: Vec<Region>,
    /// Settings modifiers in the order they were added (a later one wins where they overlap).
    modifiers: Vec<(crate::profiles::ModifierPart, Vec<Region>)>,
}

/// The supports a support plugin built for one model, cut into layers: the pieces that print
/// like the model, and those that print as support and as its interface.
#[derive(Default)]
pub(super) struct AddedLayers {
    part: Vec<Region>,
    body: Vec<Region>,
    interface: Vec<Region>,
}

impl AddedLayers {
    /// Pieces that print like the model are cut where the model is (`zs_cut`), the others at
    /// the middle of each layer like the rest of the supports.
    fn new(o: &super::JobObject, zs_cut: &[f64], zs_mid: &[f64]) -> AddedLayers {
        use crate::plugins::hooks::support::Role;
        let mut out = AddedLayers::default();
        if o.no_support {
            return out;
        }
        for (role, mesh) in &o.added {
            let (into, zs) = match role {
                Role::Part => (&mut out.part, zs_cut),
                Role::Support => (&mut out.body, zs_mid),
                Role::Interface => (&mut out.interface, zs_mid),
            };
            let (loops, _) = slice_mesh(mesh, zs);
            let layers: Vec<Region> = loops.iter().map(|ls| geom::union(&ls.iter().map(|l| geom::path_from(l)).collect::<Region>())).collect();
            if into.is_empty() {
                *into = layers;
            } else {
                for (a, b) in into.iter_mut().zip(layers) {
                    *a = geom::union2(a, &b);
                }
            }
        }
        out
    }

    /// Joins the pieces that print like the model to its outlines.
    fn join_part(&self, slices: &mut [Region]) {
        for (s, a) in slices.iter_mut().zip(&self.part) {
            if !a.is_empty() {
                *s = geom::union2(s, a);
            }
        }
    }

    /// Adds the support pieces to the model's support layers, outside the model (`slices`),
    /// the interface winning where the two overlap.
    fn join_support(&self, support: &mut [SupportLayer], slices: &[Region]) {
        for (i, s) in support.iter_mut().enumerate() {
            let iface = self.interface.get(i).filter(|r| !r.is_empty());
            let body = self.body.get(i).filter(|r| !r.is_empty());
            if iface.is_none() && body.is_none() {
                continue;
            }
            let model = slices.get(i).cloned().unwrap_or_default();
            if let Some(r) = iface {
                s.interface = geom::diff(&geom::union2(&s.interface, r), &model);
                s.body = geom::diff(&s.body, r);
            }
            if let Some(r) = body {
                let r = match iface {
                    Some(f) => geom::diff(r, f),
                    None => r.clone(),
                };
                s.body = geom::diff(&geom::union2(&s.body, &r), &model);
            }
        }
    }
}

impl PartLayers {
    pub(super) fn new(o: &super::JobObject, zs: &[f64]) -> PartLayers {
        use crate::profiles::PartKind;
        let mut out = PartLayers::default();
        let outlines = |mesh: &crate::mesh::Mesh| -> Vec<Region> {
            let (loops, _) = slice_mesh(mesh, zs);
            loops.iter().map(|ls| geom::union(&ls.iter().map(|l| geom::path_from(l)).collect::<Region>())).collect()
        };
        let add = |into: &mut Vec<Region>, layers: Vec<Region>| {
            if into.is_empty() {
                *into = layers;
            } else {
                for (a, b) in into.iter_mut().zip(layers) {
                    *a = geom::union2(a, &b);
                }
            }
        };
        for (part, mesh) in &o.parts {
            match part.kind {
                PartKind::Negative => add(&mut out.negative, outlines(mesh)),
                PartKind::SupportBlocker => add(&mut out.block, outlines(mesh)),
                PartKind::SupportEnforcer => add(&mut out.enforce, outlines(mesh)),
                PartKind::Modifier => {
                    if part.walls.is_some() || part.infill.is_some() || part.pattern.is_some() {
                        out.modifiers.push((part.clone(), outlines(mesh)));
                    }
                }
            }
        }
        out
    }

    /// Takes the cut-outs away from a model's layers.
    pub(super) fn cut(&self, slices: &mut [Region]) {
        for (s, c) in slices.iter_mut().zip(&self.negative) {
            if !c.is_empty() && !s.is_empty() {
                *s = geom::diff(s, c);
            }
        }
    }

    /// Adds the blockers and enforcers to what was painted on the model.
    pub(super) fn add_support_marks(&self, painted: &mut support::Painted, n: usize) {
        for (from, into) in [(&self.block, &mut painted.block), (&self.enforce, &mut painted.enforce)] {
            if from.is_empty() {
                continue;
            }
            into.resize(n, Vec::new());
            for (a, b) in into.iter_mut().zip(from) {
                if !b.is_empty() {
                    *a = geom::union2(a, b);
                }
            }
        }
    }

    /// Wall loops for an island that lies mostly inside a modifier that sets them.
    pub(super) fn walls_for(&self, i: usize, island: &Region) -> Option<u32> {
        let area = geom::region_area(island);
        self.modifiers.iter().rev().filter_map(|(m, layers)| Some((m.walls?, layers.get(i)?))).find(|(_, r)| !r.is_empty() && geom::region_area(&geom::inter(island, r)) > area * 0.5).map(|(w, _)| w)
    }

    /// Areas of layer `i` near the box `lo`..`hi` that get a modifier's infill: each with its
    /// density (0 to 1) and pattern, the later modifiers first and the earlier ones only where
    /// a later one isn't.
    pub(super) fn infill_in(&self, i: usize, lo: DVec2, hi: DVec2, density: f64, pattern: InfillPattern) -> Vec<(Region, f64, InfillPattern)> {
        let mut out = Vec::new();
        let mut taken: Region = Vec::new();
        for (m, layers) in self.modifiers.iter().rev() {
            if m.infill.is_none() && m.pattern.is_none() {
                continue;
            }
            let Some(r) = layers.get(i).map(|r| geom::crop(r, lo, hi)).filter(|r| !r.is_empty()) else { continue };
            let own = if taken.is_empty() { r.clone() } else { geom::diff(&r, &taken) };
            taken = geom::union2(&taken, &r);
            if !own.is_empty() {
                out.push((own, m.infill.map(|v| v as f64 / 100.0).unwrap_or(density), m.pattern.unwrap_or(pattern)));
            }
        }
        out
    }
}

pub(super) fn object_slices(mesh: &crate::mesh::Mesh, zs_mid: &[f64], p: &FdmProcess, nozzle: f64) -> (Vec<Region>, usize) {
    let (xy, foot) = (p.xy_compensation as f64, p.elephant_foot as f64);
    let (hole_d, closing) = (p.xy_hole_compensation as f64, p.slice_closing_radius as f64);
    let poly = p.polyholes.then_some(p.polyhole_max as f64);
    let (loops, forced) = slice_mesh(mesh, zs_mid);
    let slices: Vec<Region> = loops
        .par_iter()
        .enumerate()
        .map(|(i, ls)| {
            let paths: Region = ls.iter().map(|l| geom::path_from(l)).collect();
            let mut r = geom::union(&paths);
            r = geom::remove_small(&r, 0.002);
            r = geom::simplify_region(&r, OUTLINE_TOLERANCE_MM);
            if closing > 0.0 {
                // Close gaps up to this wide, such as a crack in the model's skin.
                r = geom::offset(&geom::offset(&r, closing), -closing);
            }
            if let Some(max) = poly {
                r = polyholes(&r, max, nozzle);
            }
            let d = xy - if i == 0 { foot } else { 0.0 };
            if d != 0.0 {
                r = geom::offset(&r, d);
            }
            if hole_d != 0.0 {
                // Holes move on their own: positive makes them bigger.
                let outers: Region = r.iter().filter(|p| geom::path_area_mm2(p) > 0.0).cloned().collect();
                let holes = geom::diff(&outers, &r);
                if !holes.is_empty() {
                    r = geom::diff(&outers, &geom::offset(&holes, hole_d));
                }
            }
            r
        })
        .collect();
    (slices, forced)
}

pub(super) fn layer_stack(job: &FdmJob) -> (Vec<Layer>, f64) {
    let p = &job.process;
    let top = job
        .objects
        .iter()
        .map(|o| o.mesh.bounds().1.z as f64)
        .fold(0.0, f64::max);
    let mut layers = Vec::new();
    let mut z = 0.0f64;
    let first = (p.first_layer_height as f64).max(0.02);
    let nozzle = job.printer.nozzle as f64;
    let base = p.layer_height as f64;
    // Bands of the model that need finer layers because the surface is shallow.
    let band = 0.1f64;
    let bands = ((top / band).ceil() as usize + 1).max(1);
    let mut wanted = vec![f64::MAX; bands];
    if p.adaptive_layers {
        let min_h = (nozzle * 0.2).max(0.06);
        let max_h = nozzle * 0.75;
        let max_cusp = 0.03 + 0.12 * p.adaptive_quality as f64;
        for o in &job.objects {
            for i in 0..o.mesh.t.len() {
                let tri = o.mesh.tri(i);
                let n = o.mesh.tri_normal(i);
                let slope = (n.z as f64).abs();
                if slope < 0.05 || slope > 0.99 {
                    continue;
                }
                let h = (max_cusp / slope).clamp(min_h, max_h);
                let lo = (tri[0].z.min(tri[1].z).min(tri[2].z) as f64 / band).floor().max(0.0) as usize;
                let hi = ((tri[0].z.max(tri[1].z).max(tri[2].z) as f64 / band).ceil() as usize).min(bands - 1);
                for w in wanted.iter_mut().take(hi + 1).skip(lo) {
                    *w = w.min(h);
                }
            }
        }
        for w in wanted.iter_mut() {
            if *w == f64::MAX {
                *w = max_h.min(base * 1.5);
            }
        }
    }
    let mut prev_h = first;
    while z < top - 1e-4 {
        let mut h = if layers.is_empty() {
            first
        } else if p.adaptive_layers {
            let lo = (z / band) as usize;
            let hi = ((z + base) / band).ceil() as usize;
            let mut v = f64::MAX;
            for b in lo..=hi.min(bands - 1) {
                v = v.min(wanted[b.min(bands - 1)]);
            }
            // Changes stay gentle so the printed surface doesn't step.
            v.clamp(prev_h * 0.75, prev_h * 1.25)
        } else {
            base
        };
        h = (h * 100.0).round().max(1.0) / 100.0;
        if top - z < h * 0.3 && !layers.is_empty() {
            break;
        }
        layers.push(Layer {
            z: z + h,
            height: h,
        });
        prev_h = h;
        z += h;
    }
    (layers, top)
}

/// Prefer turning at hidden corners by splitting long walls into loops of points.
fn loop_points(p: &clipper2_rust::Path64, tol: f64) -> Polyline {
    let pts = geom::path_to_mm(p);
    if pts.len() < 8 {
        return pts;
    }
    let mut closed = pts.clone();
    closed.push(pts[0]);
    let mut s = geom::simplify(&closed, tol);
    s.pop();
    if s.len() < 3 {
        pts
    } else {
        s
    }
}

struct Xorshift(u64);
impl Xorshift {
    fn next(&mut self) -> f64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        (x >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// How a fuzzy skin looks: a pattern of noise (none for the classic random bumps), the layer's
/// height to read it at, and whether the nozzle moves.
struct Fuzz {
    noise: Option<super::noise::Noise>,
    z: f64,
    moves: bool,
}

fn fuzzy(points: &[DVec2], amount: f64, seed: u64, only_in: Option<&EdgeIndex>, how: &Fuzz) -> Polyline {
    if let Some(noise) = &how.noise {
        // A pattern in space: points close enough to follow it, each moved by the pattern there.
        let step = (noise.scale / 6.0).clamp(0.1, 0.4);
        let mut out = Vec::with_capacity(points.len() * 3);
        let n = points.len();
        for i in 0..n {
            let a = points[i];
            let b = points[(i + 1) % n];
            let len = a.distance(b);
            let d = (b - a) / len.max(1e-9);
            let normal = DVec2::new(-d.y, d.x);
            let steps = (len / step).ceil().max(1.0) as usize;
            for k in 0..steps {
                let on = a.lerp(b, k as f64 / steps as f64);
                let rough = how.moves && only_in.map_or(true, |m| m.inside(on));
                let shift = if rough { noise.at(on.extend(how.z)) * amount * 0.5 } else { 0.0 };
                out.push(on + normal * shift);
            }
        }
        return out;
    }
    let mut rng = Xorshift(seed | 1);
    let mut out = Vec::with_capacity(points.len() * 3);
    let n = points.len();
    for i in 0..n {
        let a = points[i];
        let b = points[(i + 1) % n];
        let len = a.distance(b);
        let d = (b - a) / len.max(1e-9);
        let normal = DVec2::new(-d.y, d.x);
        let steps = (len / 0.6).ceil().max(1.0) as usize;
        for k in 0..steps {
            let t = (k as f64 + rng.next() * 0.5) / steps as f64;
            let on = a.lerp(b, t);
            let jitter = normal * (rng.next() - 0.5) * amount;
            out.push(if how.moves && only_in.map_or(true, |m| m.inside(on)) { on + jitter } else { on });
        }
    }
    out
}

/// How much of a line hangs in the air, for the speed tiers: one index of the
/// layer below at each quarter of a line width.
struct Tiers {
    quarters: [EdgeIndex; 4],
}

impl Tiers {
    fn new(below: &Region, w: f64) -> Self {
        let at = |q: f64| EdgeIndex::new(&geom::offset(below, (q - 0.5) * w));
        Self { quarters: [at(0.0), at(0.25), at(0.5), at(0.75)] }
    }

    fn of(&self, p: DVec2) -> u8 {
        self.quarters.iter().filter(|q| !q.inside(p)).count() as u8
    }
}

/// What the layer below says about a wall loop: where it hangs over air, and
/// when speeds follow the overhang, by how much.
struct Below {
    hang: EdgeIndex,
    tiers: Option<Tiers>,
    /// Where the layer below hung over air itself, grown by half a line: its edge may curl.
    curl: Option<EdgeIndex>,
}

/// Mark which parts of a wall loop hang over air, subdividing only where the
/// answer changes along an edge. Also gives the tier of each piece when asked.
/// Also gives, for each new segment, the segment of `pts` it lies on.
fn mark_overhang(pts: Vec<DVec2>, below: &Below) -> (Vec<DVec2>, Vec<bool>, Vec<u8>, Vec<bool>, Vec<usize>) {
    // The class of a point: whether it hangs, its tier, and whether it is over a curl.
    let class = |p: DVec2| -> u8 {
        let hang = !below.hang.inside(p) as u8;
        let tier = below.tiers.as_ref().map_or(0, |t| t.of(p) << 1);
        let curl = below.curl.as_ref().map_or(0, |c| (c.inside(p) as u8) << 4);
        hang | tier | curl
    };
    let n = pts.len();
    let mut out = Vec::with_capacity(n);
    let mut flags = Vec::with_capacity(n);
    let mut tiers = Vec::new();
    let mut curls = Vec::new();
    let mut from = Vec::with_capacity(n);
    let with_tiers = below.tiers.is_some();
    let with_curl = below.curl.is_some();
    let push = |flags: &mut Vec<bool>, (tiers, curls): (&mut Vec<u8>, &mut Vec<bool>), c: u8| {
        flags.push(c & 1 == 1);
        if with_tiers {
            tiers.push((c >> 1) & 7);
        }
        if with_curl {
            curls.push(c & 16 != 0);
        }
    };
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        let ia = class(a);
        let ib = class(b);
        let im = class(a.lerp(b, 0.5));
        out.push(a);
        if ia == ib && ib == im {
            push(&mut flags, (&mut tiers, &mut curls), im);
            from.push(i);
            continue;
        }
        let len = a.distance(b);
        let steps = ((len / 0.5).ceil() as usize).clamp(2, 400);
        let mut prev = class(a.lerp(b, 0.5 / steps as f64));
        push(&mut flags, (&mut tiers, &mut curls), prev);
        from.push(i);
        for k in 1..steps {
            let t = (k as f64 + 0.5) / steps as f64;
            let cur = class(a.lerp(b, t));
            if cur != prev {
                out.push(a.lerp(b, k as f64 / steps as f64));
                push(&mut flags, (&mut tiers, &mut curls), cur);
                from.push(i);
                prev = cur;
            }
        }
    }
    (out, flags, tiers, curls, from)
}

/// The overhang tier (quarters of a line hanging) that a percentage reaches; 5 for 100 %
/// and more, which only a line that hangs over air entirely reaches.
pub(super) fn tier_from(percent: f32) -> u8 {
    if percent >= 100.0 {
        5
    } else {
        ((percent.max(0.0) / 25.0).floor() as u8 + 1).min(4)
    }
}

/// A wall loop the other way round, with its marks per segment and per point.
fn reverse_loop(ex: &mut ExPath) {
    let n = ex.pts.len();
    if n < 2 {
        return;
    }
    ex.pts.reverse();
    // Segment k of the reversed loop is segment n - 2 - k of the old one (wrapping round).
    fn per_segment<T: Copy>(v: &mut Vec<T>, n: usize) {
        if v.len() == n {
            let old = v.clone();
            for (k, slot) in v.iter_mut().enumerate() {
                *slot = old[(2 * n - 2 - k) % n];
            }
        }
    }
    per_segment(&mut ex.overhang, n);
    per_segment(&mut ex.tier, n);
    per_segment(&mut ex.curl, n);
    per_segment(&mut ex.flow_var, n);
    ex.seam.reverse();
    ex.dz.reverse();
}

/// Fills steep overhangs from below, top to bottom: each layer reaches out at least as far as
/// the one above, less what the steepest allowed slope gives up in one layer. Holes larger
/// than `hole` mm² stay open.
pub(super) fn make_printable(slices: &mut [Region], heights: &[f64], angle: f64, hole: f64) {
    let slope = angle.clamp(1.0, 89.0).to_radians().tan();
    for i in (0..slices.len().saturating_sub(1)).rev() {
        let reach = geom::offset(&slices[i + 1], -heights[i + 1] * slope);
        let added = geom::remove_small(&geom::diff(&reach, &slices[i]), 0.01);
        if added.is_empty() {
            continue;
        }
        // Large holes of this layer stay open, whatever hangs above them.
        let outers: Region = slices[i].iter().filter(|p| geom::path_area_mm2(p) > 0.0).cloned().collect();
        let holes = geom::islands(&geom::diff(&outers, &slices[i]));
        let big: Region = holes.iter().map(|h| h.region()).filter(|r| r.iter().map(geom::path_area_mm2).sum::<f64>() > hole).flatten().collect();
        let added = if big.is_empty() { added } else { geom::diff(&added, &big) };
        if !added.is_empty() {
            slices[i] = geom::union(&[slices[i].clone(), added].concat());
        }
    }
}

/// The holes of a layer, each as a region of its own.
fn holes_of(r: &Region) -> Vec<Region> {
    let outers: Region = r.iter().filter(|p| geom::path_area_mm2(p) > 0.0).cloned().collect();
    geom::islands(&geom::diff(&outers, r)).iter().map(|h| h.region()).collect()
}

/// Bridging over a counterbore: a narrow hole that starts on top of a wider one. Lines across
/// the wide hole would end in the narrow one, held at one end only. So the first layer leaves
/// a slot as wide as the narrow hole, and every line runs from wall to wall; the next layer
/// bridges across the slot, leaving a square round the hole; above that the square closes.
/// Cuts the slot and the square out of the layers, and returns, per layer, the parts whose
/// bridges must run one way.
pub(super) fn counterbores(slices: &mut [Region]) -> Vec<Vec<(Region, f64)>> {
    let n = slices.len();
    let mut forced = vec![Vec::new(); n];
    // Holes are found in the layers as they came, not in the slots cut here.
    let original = slices.to_vec();
    for i in 1..n {
        let below = holes_of(&original[i - 1]);
        for hole in holes_of(&original[i]) {
            let area = |r: &Region| r.iter().map(geom::path_area_mm2).sum::<f64>();
            let pts: Vec<DVec2> = hole.iter().flat_map(geom::path_to_mm).collect();
            if pts.is_empty() {
                continue;
            }
            let centre = pts.iter().fold(DVec2::ZERO, |a, p| a + *p) / pts.len() as f64;
            let Some(wide) = below.iter().find(|b| area(b) > area(&hole) * 1.5 && geom::diff(&hole, b).is_empty()) else { continue };
            let a = best_bridge_angle(wide);
            let (along, across) = (DVec2::new(a.cos(), a.sin()), DVec2::new(-a.sin(), a.cos()));
            let span = |dir: DVec2| pts.iter().map(|p| (*p - centre).dot(dir)).fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)));
            let reach = geom::bbox(wide).map_or(100.0, |(lo, hi)| lo.distance(hi) + 1.0);
            let strip = |dir: DVec2, side: DVec2, (lo, hi): (f64, f64)| -> Region {
                let mut c = vec![centre - dir * reach + side * lo, centre + dir * reach + side * lo, centre + dir * reach + side * hi, centre - dir * reach + side * hi];
                if (c[1] - c[0]).perp_dot(c[2] - c[1]) < 0.0 {
                    c.reverse();
                }
                vec![geom::path_from(&c)]
            };
            let slot = geom::inter(&strip(along, across, span(across)), wide);
            slices[i] = geom::diff(&slices[i], &slot);
            forced[i].push((wide.clone(), a));
            if i + 1 < n {
                let square = geom::inter(&slot, &strip(across, along, span(along)));
                slices[i + 1] = geom::diff(&slices[i + 1], &square);
                forced[i + 1].push((slot, a + PI / 2.0));
            }
        }
    }
    forced
}

/// Variable-width centre lines for narrow slivers walls can't reach.
fn thin_paths(piece: &Region, feature: Feature, base_w: f64, min_w: f64, max_w: f64) -> Vec<ExPath> {
    let mut out = Vec::new();
    for isl in geom::islands(piece) {
        let reg = isl.region();
        let area = geom::region_area(&reg).abs();
        if area < min_w * min_w {
            continue;
        }
        let pts = geom::path_to_mm(&isl.outer);
        if pts.len() < 3 {
            continue;
        }
        // Main direction of the sliver.
        let c = pts.iter().fold(DVec2::ZERO, |a, b| a + *b) / pts.len() as f64;
        let (mut xx, mut xy, mut yy) = (0.0, 0.0, 0.0);
        for p in &pts {
            let d = *p - c;
            xx += d.x * d.x;
            xy += d.x * d.y;
            yy += d.y * d.y;
        }
        let axis = 0.5 * (2.0 * xy).atan2(xx - yy);
        // Sample cross-sections across the main axis and join their middles.
        let step = (base_w * 0.6).clamp(0.15, 0.4);
        let rows = geom::hatch(&reg, axis + PI / 2.0, step, 0.0);
        let mut chains: Vec<Vec<(DVec2, f64)>> = Vec::new();
        for (a, b) in rows {
            let m = (a + b) * 0.5;
            let w = a.distance(b);
            let mut placed = false;
            for ch in chains.iter_mut().rev() {
                let last = ch[ch.len() - 1];
                if last.0.distance(m) < step * 2.5 {
                    ch.push((m, w));
                    placed = true;
                    break;
                }
            }
            if !placed {
                chains.push(vec![(m, w)]);
            }
        }
        for ch in chains {
            for pair in ch.windows(2) {
                let w = ((pair[0].1 + pair[1].1) * 0.5).clamp(0.0, max_w);
                if w < min_w {
                    continue;
                }
                out.push(ExPath::open(vec![pair[0].0, pair[1].0], w, feature));
            }
        }
    }
    out
}

#[derive(Clone, Copy)]
struct LayerGeom {
    z: f64,
    h: f64,
    index: usize,
    /// Inner walls (and gap fill).
    w: f64,
    w_out: f64,
    /// Top, bottom, bridge and internal solid lines, and ironing.
    w_solid: f64,
    w_sparse: f64,
    w_support: f64,
    w_iface: f64,
    /// Nozzle of the tool printing the outer wall, and the inner walls.
    nozzle: f64,
    nozzle_in: f64,
}

/// Where the user painted the seam and fuzzy skin on one layer.
struct WallMarks {
    seam_enforce: EdgeIndex,
    seam_block: EdgeIndex,
    fuzzy: EdgeIndex,
}

/// The painted areas of every layer, found once per model.
struct LayerMarks {
    seam_enforce: Vec<Region>,
    seam_block: Vec<Region>,
    fuzzy: Vec<Region>,
}

/// How far from a painted wall its outline still counts as painted, in mm.
const MARK_REACH_MM: f64 = 0.5;

impl LayerMarks {
    fn new(obj: &super::JobObject, layers: &[Layer]) -> Option<Self> {
        let m = obj.marks.as_deref()?;
        let find = |mark| super::marks::mark_regions(&obj.mesh, m, mark, layers, MARK_REACH_MM);
        let out = Self {
            seam_enforce: find(crate::paint::SEAM_ENFORCER),
            seam_block: find(crate::paint::SEAM_BLOCKER),
            fuzzy: find(crate::paint::FUZZY),
        };
        let any = |v: &Vec<Region>| v.iter().any(|r| !r.is_empty());
        (any(&out.seam_enforce) || any(&out.seam_block) || any(&out.fuzzy)).then_some(out)
    }

    fn layer(&self, i: usize) -> WallMarks {
        WallMarks {
            seam_enforce: EdgeIndex::new(&self.seam_enforce[i]),
            seam_block: EdgeIndex::new(&self.seam_block[i]),
            fuzzy: EdgeIndex::new(&self.fuzzy[i]),
        }
    }
}

struct WallResult {
    walls: Vec<Vec<ExPath>>,
    thin: Vec<ExPath>,
    /// Space left for fill, bounded by the innermost wall's edge.
    inner: Region,
}

fn build_walls(
    island: &Region,
    g: LayerGeom,
    job: &FdmJob,
    wall_count: usize,
    below: Option<&Below>,
    marks: Option<&WallMarks>,
    seed: u64,
) -> WallResult {
    let p = &job.process;
    let (w, w_out, h) = (g.w, g.w_out, g.h);
    let s = bead_spacing(w, h);
    let s_out = bead_spacing(w_out, h);
    let mut result = WallResult {
        walls: Vec::with_capacity(wall_count),
        thin: Vec::new(),
        inner: Vec::new(),
    };
    let mut prev_ring: Region = Vec::new();
    let tol = 0.008;
    // Variable walls: lines as wide as the part where loops don't fit.
    let variable = p.wall_generator == WallGenerator::Variable;
    let widths = |max: f64, nozzle: f64| skeleton::Widths {
        min: p.min_wall_width as f64 / 100.0 * nozzle,
        max,
        transition: p.wall_transition_length as f64 / 100.0 * nozzle,
        angle: p.wall_transition_angle as f64,
    };
    for k in 0..wall_count {
        let ring = if k == 0 {
            geom::offset(island, -w_out * 0.5)
        } else if k == 1 {
            geom::offset(&prev_ring, -(s_out + s) * 0.5)
        } else {
            geom::offset(&prev_ring, -s)
        };
        let mut ring = geom::remove_small(&ring, 0.0004);
        if variable {
            // A loop only where its two sides don't run into each other: where the space is
            // narrower than a line, centre lines as wide as the space take over below.
            let line = if k == 0 { s_out } else { s };
            ring = geom::remove_small(&geom::offset(&geom::offset(&ring, -line * 0.5), line * 0.5), 0.0004);
            if k == 0 {
                let reached = geom::offset(&ring, w_out * 0.5 + 0.005);
                let thin = geom::remove_small(&geom::diff(island, &reached), 0.01);
                if !thin.is_empty() {
                    result.thin.extend(skeleton::centre_lines(&thin, Feature::OuterWall, widths(w_out * 1.6, g.nozzle)));
                }
            } else {
                let free = geom::offset(&prev_ring, -(if k == 1 { s_out } else { s }) * 0.5);
                let reached = geom::offset(&ring, s * 0.5 + 0.01);
                let gap = geom::remove_small(&geom::diff(&free, &reached), 0.02);
                if !gap.is_empty() {
                    result.thin.extend(skeleton::centre_lines(&gap, Feature::GapFill, widths(w * 1.5, g.nozzle_in)));
                }
            }
            if ring.is_empty() {
                // The centre lines filled what was left: nothing for the infill.
                return result;
            }
        }
        if ring.is_empty() {
            break;
        }
        if variable {
        } else if k == 0 && p.thin_walls {
            let reached = geom::offset(&ring, w_out * 0.5 + 0.005);
            let thin = geom::remove_small(&geom::diff(island, &reached), 0.01);
            if !thin.is_empty() {
                result.thin.extend(thin_paths(
                    &thin,
                    Feature::OuterWall,
                    w_out,
                    g.nozzle * 0.45,
                    w_out * 1.6,
                ));
            }
        } else if k > 0 && p.gap_fill {
            let free = geom::offset(&prev_ring, -s * 0.5);
            let reached = geom::offset(&ring, s * 0.5 + 0.01);
            let gap = geom::remove_small(&geom::diff(&free, &reached), 0.02);
            if !gap.is_empty() {
                result.thin.extend(thin_paths(
                    &gap,
                    Feature::GapFill,
                    w,
                    g.nozzle_in * 0.3,
                    w * 1.5,
                ));
            }
        }
        let feature = if k == 0 { Feature::OuterWall } else { Feature::InnerWall };
        let width = if k == 0 { w_out } else { w };
        let mut loops = Vec::with_capacity(ring.len());
        for path in &ring {
            let mut pts = loop_points(path, tol);
            if p.reverse_walls {
                pts.reverse();
            }
            let hole = geom::path_area_mm2(path) < 0.0;
            let rough = match p.fuzzy_mode {
                FuzzyMode::All => true,
                FuzzyMode::Outline => !hole,
                FuzzyMode::Holes => hole,
            };
            let mask = marks.map(|m| &m.fuzzy).filter(|m| !m.is_empty());
            // Whether this loop is rough, and where: everywhere, or only where it is painted.
            let fuzz_here: Option<Option<&EdgeIndex>> = if k > 0 {
                None
            } else if p.fuzzy_skin && rough {
                Some(None)
            } else {
                mask.map(Some)
            };
            let layer_seed = seed ^ (g.index as u64).wrapping_mul(2654435761);
            let noise = (p.fuzzy_noise != FuzzyNoise::Classic).then(|| super::noise::Noise {
                kind: p.fuzzy_noise,
                scale: p.fuzzy_scale as f64,
                octaves: p.fuzzy_octaves,
                persistence: p.fuzzy_persistence as f64,
                seed,
            });
            if let Some(only_in) = fuzz_here {
                let how = Fuzz { noise, z: g.z, moves: p.fuzzy_how != FuzzyHow::Flow };
                pts = fuzzy(&pts, p.fuzzy_thickness as f64, layer_seed, only_in, &how);
            }
            let mut ex = ExPath::closed(Vec::new(), width, feature);
            if let (Some(only_in), true) = (fuzz_here, p.fuzzy_how != FuzzyHow::Position) {
                // Fuzz by flow: each segment gets more or less plastic, as if the wall were as
                // much thicker or thinner there as the nozzle would otherwise move.
                let n = pts.len();
                let mut rng = Xorshift(layer_seed.rotate_left(17) | 1);
                ex.flow_var = (0..n)
                    .map(|i| {
                        let mid = (pts[i] + pts[(i + 1) % n]) * 0.5;
                        let v = match &noise {
                            Some(noise) => noise.at(mid.extend(g.z)),
                            None => rng.next() * 2.0 - 1.0,
                        };
                        if only_in.map_or(true, |m| m.inside(mid)) {
                            (1.0 + v * p.fuzzy_thickness as f64 * 0.5 / width).clamp(0.2, 2.0) as f32
                        } else {
                            1.0
                        }
                    })
                    .collect();
            }
            if let Some(b) = below {
                let (q, flags, tiers, curls, from) = mark_overhang(pts, b);
                if !ex.flow_var.is_empty() {
                    ex.flow_var = from.iter().map(|&i| ex.flow_var[i]).collect();
                }
                ex.pts = q;
                ex.overhang = flags;
                ex.tier = tiers;
                ex.curl = curls;
                // Every other layer, a loop that hangs enough runs the other way round,
                // so its curl is pulled back down instead of further up.
                let need = tier_from(p.reverse_threshold);
                let hangs = ex.overhang.iter().any(|&h| h) || ex.tier.iter().any(|&t| t >= need);
                if p.reverse_overhangs && g.index % 2 == 1 && hangs {
                    reverse_loop(&mut ex);
                }
            } else {
                ex.pts = pts;
            }
            if k == 0 {
                if let Some(m) = marks.filter(|m| !m.seam_enforce.is_empty() || !m.seam_block.is_empty()) {
                    ex.seam = ex
                        .pts
                        .iter()
                        .map(|&q| if m.seam_block.inside(q) { -1 } else if m.seam_enforce.inside(q) { 1 } else { 0 })
                        .collect();
                }
            }
            loops.push(ex);
        }
        result.walls.push(loops);
        prev_ring = ring;
    }
    if prev_ring.is_empty() {
        return result;
    }
    let last_w = if result.walls.len() == 1 { s_out } else { s };
    result.inner = geom::offset(&prev_ring, -last_w * 0.5);
    result
}

fn solid_fill(
    region: &Region,
    bound: &EdgeIndex,
    pattern: SurfacePattern,
    w: f64,
    h: f64,
    angle: f64,
    feature: Feature,
    start: DVec2,
    density: f64,
    out: &mut Vec<ExPath>,
) {
    if region.is_empty() {
        return;
    }
    // Below full density the lines simply sit further apart.
    let s = bead_spacing(w, h) / density.clamp(0.05, 1.0);
    match pattern {
        SurfacePattern::Concentric => {
            let mut lines: Vec<Polyline> = Vec::new();
            let mut cur = geom::offset(region, 0.0);
            let mut guard = 0;
            while !cur.is_empty() && guard < 800 {
                guard += 1;
                for p in &cur {
                    let mut pts = geom::path_to_mm(p);
                    if pts.len() >= 3 {
                        pts.push(pts[0]);
                        lines.push(pts);
                    }
                }
                cur = geom::offset(&cur, -s);
            }
            for l in infill::order_lines(lines, start) {
                out.push(ExPath::open(l, w, feature));
            }
        }
        _ => {
            let rows = infill::lines(region, angle, s, s * 0.5);
            let link = s * 2.5;
            let chains = if pattern == SurfacePattern::Monotonic {
                infill::monotonic(rows, bound, link, start)
            } else {
                infill::zigzag(rows, bound, link, start)
            };
            for l in chains {
                out.push(ExPath::open(l, w, feature));
            }
        }
    }
}

/// Bridges work best across the shortest span.
fn best_bridge_angle(region: &Region) -> f64 {
    let mut best = 0.0;
    let mut best_score = f64::MAX;
    for k in 0..12 {
        let a = k as f64 * PI / 12.0;
        let rows = geom::hatch(region, a, 1.0, 0.0);
        if rows.is_empty() {
            continue;
        }
        let longest = rows.iter().map(|(p, q)| p.distance(*q)).fold(0.0, f64::max);
        let mean = rows.iter().map(|(p, q)| p.distance(*q)).sum::<f64>() / rows.len() as f64;
        let score = longest + mean;
        if score < best_score {
            best_score = score;
            best = a;
        }
    }
    best
}

/// What a support layer needs from the layers round it.
#[derive(Default)]
struct SupportAround<'a> {
    /// The support layer above, to find the top of the interface for ironing.
    above: Option<&'a SupportLayer>,
    /// With the lightning base: what the interface above needs held up.
    need: Option<&'a Region>,
    /// With thicker support layers: the body this group of layers shares, and whether this
    /// layer prints it (as tall as the group) or leaves it to the group's top layer.
    shared: Option<(Region, Option<usize>)>,
}

fn support_paths(sup: &SupportLayer, job: &FdmJob, g: LayerGeom, around: &SupportAround) -> Vec<ExPath> {
    let p = &job.process;
    let mut out = Vec::new();
    let w = g.w_support;
    let spacing = if g.index == 0 { (p.support_spacing as f64 * 0.5).max(w) } else { p.support_spacing as f64 };
    let body_lines = |area: &Region, flow: f64, out: &mut Vec<ExPath>| {
        let body = geom::offset(area, -w * 0.5);
        if body.is_empty() {
            return;
        }
        let base = if g.index == 0 { crate::profiles::SupportBase::Lines } else { p.support_base };
        let lines: Vec<Polyline> = match base {
            crate::profiles::SupportBase::Honeycomb => infill::sparse(InfillPattern::Honeycomb, &body, (w / spacing.max(w)).clamp(0.05, 1.0), w, g.z, g.index, 0.0, 0.0),
            _ => {
                // Lightning keeps only what the interface above needs.
                let body = match (base, around.need) {
                    (crate::profiles::SupportBase::Lightning, Some(need)) => geom::inter(&body, &geom::offset(need, w)),
                    _ => body,
                };
                let bound = EdgeIndex::new(&body);
                // Plain lines keep one direction so each stands on the one below.
                let angle = if base == crate::profiles::SupportBase::Crossed && g.index % 2 == 1 { PI / 2.0 } else { 0.0 };
                let rows = infill::lines(&body, angle, spacing.max(w), 0.0);
                infill::zigzag(rows, &bound, spacing.max(w) * 2.5, DVec2::ZERO)
            }
        };
        for l in lines {
            let mut ex = ExPath::open(l, w, Feature::Support);
            ex.flow_mult = flow;
            out.push(ex);
        }
    };
    match &around.shared {
        Some((shared, tall)) => {
            // The shared body goes down once, at the top of its group, as tall as the group.
            if let Some(n) = tall {
                body_lines(shared, *n as f64, &mut out);
            }
            body_lines(&geom::diff(&sup.body, shared), 1.0, &mut out);
        }
        None => body_lines(&sup.body, 1.0, &mut out),
    }
    let iface = geom::offset(&sup.interface, -g.w_iface * 0.5);
    if !iface.is_empty() {
        let bound = EdgeIndex::new(&iface);
        let wi = g.w_iface;
        let spacing = (p.support_interface_spacing as f64).max(wi);
        let mut lay = |angle: f64, gap: f64, phase: f64| {
            let rows = infill::lines(&iface, angle, gap, phase);
            for l in infill::zigzag(rows, &bound, gap * 2.5, DVec2::ZERO) {
                out.push(ExPath::open(l, wi, Feature::SupportInterface));
            }
        };
        match p.support_interface_pattern {
            crate::profiles::InterfacePattern::Lines => lay(if g.index % 2 == 0 { PI / 4.0 } else { -PI / 4.0 }, spacing, 0.0),
            crate::profiles::InterfacePattern::Grid => {
                // Both ways, each half as dense, so the layer holds as much.
                lay(PI / 4.0, spacing * 2.0, 0.0);
                lay(-PI / 4.0, spacing * 2.0, 0.0);
            }
            crate::profiles::InterfacePattern::Interlaced => {
                let shift = if (g.index / 2) % 2 == 0 { 0.0 } else { spacing * 0.5 };
                lay(if g.index % 2 == 0 { 0.0 } else { PI / 2.0 }, spacing, shift);
            }
            crate::profiles::InterfacePattern::Concentric => {
                for l in infill::sparse(InfillPattern::Concentric, &iface, (wi / spacing).clamp(0.05, 1.0), wi, g.z, g.index, 0.0, 0.0) {
                    out.push(ExPath::open(l, wi, Feature::SupportInterface));
                }
            }
        }
        if p.support_ironing {
            // The top of the support: interface with no support above it.
            let covered: Region = around.above.map(|a| a.body.iter().chain(a.interface.iter()).cloned().collect()).unwrap_or_default();
            let top = if covered.is_empty() { iface.clone() } else { geom::diff(&iface, &geom::union(&covered)) };
            let top = geom::remove_small(&geom::offset(&top, -wi * 0.25), 0.5);
            if !top.is_empty() {
                let gap = (p.ironing_spacing as f64).max(0.05);
                let bound = EdgeIndex::new(&geom::offset(&top, 0.02));
                let angle = if g.index % 2 == 0 { -PI / 4.0 } else { PI / 4.0 };
                for l in infill::zigzag(infill::lines(&top, angle, gap, 0.0), &bound, gap * 3.0, DVec2::ZERO) {
                    let mut ex = ExPath::open(l, gap, Feature::Ironing);
                    ex.flow_mult = p.ironing_flow as f64 / 100.0;
                    out.push(ex);
                }
            }
        }
    }
    out
}

/// Round pads at the sharp outer corners of the first layer, which is where
/// parts lift. Each pad is the disc around the corner without the part itself.
fn brim_ears(footprint: &Region, radius: f64, max_angle_deg: f64, w: f64, spacing: f64) -> Vec<ExPath> {
    let part = geom::offset_round(footprint, w * 0.5);
    let mut out = Vec::new();
    for path in footprint {
        // Outer outlines only; holes have no corners that lift.
        if geom::path_area_mm2(path) <= 0.0 {
            continue;
        }
        let pts = geom::simplify(&geom::path_to_mm(path), 0.05);
        let n = pts.len();
        if n < 3 {
            continue;
        }
        for i in 0..n {
            let (a, b, c) = (pts[(i + n - 1) % n], pts[i], pts[(i + 1) % n]);
            let (u, v) = ((a - b).normalize_or_zero(), (c - b).normalize_or_zero());
            if u == DVec2::ZERO || v == DVec2::ZERO {
                continue;
            }
            // Interior angle at the corner; outlines run counter-clockwise, so a
            // left turn is a convex corner.
            let convex = (b - a).perp_dot(c - b) > 0.0;
            let angle = u.dot(v).clamp(-1.0, 1.0).acos().to_degrees();
            if !convex || angle > max_angle_deg {
                continue;
            }
            let pad = geom::diff(&vec![geom::circle(b, radius, 32)], &part);
            let mut k = 0;
            loop {
                let ring = geom::offset(&pad, -(k as f64 + 0.5) * spacing);
                let ring = geom::remove_small(&ring, 0.01);
                if ring.is_empty() || k > 40 {
                    break;
                }
                for r in &ring {
                    out.push(ExPath::closed(geom::path_to_mm(r), w, Feature::Brim));
                }
                k += 1;
            }
        }
    }
    out
}

/// The first layer of one model with its supports: what its brim goes round.
fn first_layer(slices: &[Region], support: &[SupportLayer]) -> Region {
    let mut f = geom::union2(&Vec::new(), &slices[0]);
    f = geom::union2(&f, &support[0].body);
    geom::union2(&f, &support[0].interface)
}

/// The brim of `width` mm round `footprint`, of the print settings' kind, innermost rings first
/// so the brim bonds to the part.
fn brim(footprint: &Region, width: f64, p: &FdmProcess, w0: f64, s0: f64) -> Vec<ExPath> {
    let mut out = Vec::new();
    if width <= 0.0 {
        return out;
    }
    if p.brim_type == BrimType::Ears {
        return brim_ears(footprint, width, p.brim_ear_angle as f64, w0, s0);
    }
    let count = ((width / s0).ceil() as usize).max(1);
    for k in 0..count {
        let ring = geom::offset_round(footprint, s0 * (k as f64 + 0.5));
        for path in &ring {
            let hole = geom::path_area_mm2(path) < 0.0;
            let wanted = match p.brim_type {
                BrimType::Outer => !hole,
                BrimType::Inner => hole,
                BrimType::Both | BrimType::Ears => true,
            };
            if wanted && geom::path_area_mm2(path).abs() > 0.0 {
                out.push(ExPath::closed(geom::path_to_mm(path), w0, Feature::Brim));
            }
        }
    }
    out
}

/// The parts of a brim line inside `room`. A loop that stays whole stays a loop.
fn clip_to(path: ExPath, room: &EdgeIndex, out: &mut Vec<ExPath>) {
    let mut line = path.pts.clone();
    if path.closed && line.len() > 1 {
        line.push(line[0]);
    }
    let mut pieces = Vec::new();
    room.clip_polyline(&line, &mut pieces);
    if pieces.len() == 1 && pieces[0].len() == line.len() {
        out.push(path);
        return;
    }
    for piece in pieces {
        out.push(ExPath::open(piece, path.width, Feature::Brim));
    }
}

/// Where pieces of two filaments touch, trade strips of the band along their meeting line:
/// every other strip goes to the other piece, so beams of each reach `depth` mm into the
/// other. The strips run along X for one beam's height and along Y for the next, so the
/// beams of the two filaments lock into each other like a woodpile. The band stays a beam's
/// width inside the outside surface, where it would show.
fn interlock(slices: &mut [Vec<Region>], tools: &[usize], heights: &[f64], depth: f64, width: f64) {
    let width = width.max(0.1);
    let mut z = 0.0;
    for (i, h) in heights.iter().enumerate() {
        let band = ((z + h * 0.5) / width).floor() as i64;
        z += h;
        let along_x = band % 2 == 0;
        for a in 0..slices.len() {
            for b in a + 1..slices.len() {
                if tools[a] == tools[b] || slices[a][i].is_empty() || slices[b][i].is_empty() {
                    continue;
                }
                let (ra, rb) = (&slices[a][i], &slices[b][i]);
                let near = |x: &Region, y: &Region| match (geom::bbox(x), geom::bbox(y)) {
                    (Some((lo1, hi1)), Some((lo2, hi2))) => lo1.x <= hi2.x + depth && lo2.x <= hi1.x + depth && lo1.y <= hi2.y + depth && lo2.y <= hi1.y + depth,
                    _ => false,
                };
                if !near(ra, rb) {
                    continue;
                }
                let zone = geom::union2(&geom::inter(ra, &geom::offset(rb, depth)), &geom::inter(rb, &geom::offset(ra, depth)));
                let zone = geom::inter(&zone, &geom::offset(&geom::union2(ra, rb), -width));
                let Some((lo, hi)) = geom::bbox(&zone) else { continue };
                // Strips on a grid fixed to the bed, so they line up from layer to layer.
                let (mut even, mut odd): (Region, Region) = (Vec::new(), Vec::new());
                let (from, to) = if along_x { (lo.y, hi.y) } else { (lo.x, hi.x) };
                for j in (from / width).floor() as i64..=(to / width).ceil() as i64 {
                    let (s0, s1) = (j as f64 * width, (j + 1) as f64 * width);
                    let r = if along_x { geom::rect(DVec2::new(lo.x - 1.0, s0), DVec2::new(hi.x + 1.0, s1)) } else { geom::rect(DVec2::new(s0, lo.y - 1.0), DVec2::new(s1, hi.y + 1.0)) };
                    if j.rem_euclid(2) == 0 { even.push(r) } else { odd.push(r) }
                }
                let new_a = geom::union2(&geom::diff(ra, &zone), &geom::inter(&zone, &even));
                let new_b = geom::union2(&geom::diff(rb, &zone), &geom::inter(&zone, &odd));
                slices[a][i] = new_a;
                slices[b][i] = new_b;
            }
        }
    }
}

pub fn build_plan(job: &FdmJob, progress: &Progress) -> Result<Plan, String> {
    let t0 = std::time::Instant::now();
    let lap = |what: &str| super::lap(&t0, what);
    let p = &job.process;
    let mut warnings = Vec::new();
    progress.set(0.02, "Working out layer heights");
    let (layers, _top) = layer_stack(job);
    if layers.is_empty() {
        return Err("The model is too thin to make even one layer.".into());
    }
    let zs_mid: Vec<f64> = layers.iter().map(|l| l.z - l.height * 0.5).collect();
    // Where each layer's outline is cut: its middle, or low in it for Z contouring.
    let zs_cut = super::contour::cut_heights(&layers, p);
    if p.zaa_enabled && p.zaa_min_z as f64 > p.layer_height as f64 * 0.9 {
        warnings.push(format!(
            "Z contouring: the lowest contour height ({:.2} mm) is more than the layers allow; it is held at {:.2} mm.",
            p.zaa_min_z,
            super::contour::min_z(p, p.layer_height as f64)
        ));
    }
    if p.zaa_enabled && p.spiral_vase {
        warnings.push("Z contouring does nothing in spiral vase mode, which already rises smoothly.".into());
    }
    let heights: Vec<f64> = layers.iter().map(|l| l.height).collect();
    let n = layers.len();

    progress.set(0.05, "Cutting the model into layers");
    let mut all_slices: Vec<Vec<Region>> = Vec::with_capacity(job.objects.len());
    // Per object and layer: parts of bridges that must run one way (counterbores).
    let mut all_forced: Vec<Vec<Vec<(Region, f64)>>> = Vec::with_capacity(job.objects.len());
    let mut stitched = 0;
    // Per object: the outlines of its added parts on every layer.
    let all_parts: Vec<PartLayers> = job.objects.iter().map(|o| PartLayers::new(o, &zs_mid)).collect();
    // Per object: what a support plugin built, on every layer.
    let all_added: Vec<AddedLayers> = job.objects.iter().map(|o| AddedLayers::new(o, &zs_cut, &zs_mid)).collect();
    for ((o, parts), added) in job.objects.iter().zip(&all_parts).zip(&all_added) {
        if let Some(ready) = &o.slices {
            // A painted piece: its outlines were cut when the model was split.
            let mut slices = ready.as_ref().clone();
            parts.cut(&mut slices);
            added.join_part(&mut slices);
            all_slices.push(slices);
            all_forced.push(Vec::new());
            continue;
        }
        let (mut slices, forced) = object_slices(&o.mesh, &zs_cut, p, job.printer.nozzle_for(o.extruder) as f64);
        parts.cut(&mut slices);
        added.join_part(&mut slices);
        if p.make_printable {
            let heights: Vec<f64> = layers.iter().map(|l| l.height).collect();
            make_printable(&mut slices, &heights, p.printable_angle as f64, p.printable_hole as f64);
        }
        stitched += forced;
        all_forced.push(if p.counterbore_bridging { counterbores(&mut slices) } else { Vec::new() });
        all_slices.push(slices);
    }
    if std::env::var_os("HSC_TIMING").is_some() {
        let pts: usize = all_slices.iter().flat_map(|o| o.iter()).map(|r| r.iter().map(|p| p.len()).sum::<usize>()).sum();
        eprintln!("    layer outlines hold {pts} points in total");
    }
    if p.interlock && job.objects.len() > 1 {
        let tools: Vec<usize> = job.objects.iter().map(|o| o.extruder).collect();
        interlock(&mut all_slices, &tools, &heights, p.interlock_depth as f64, p.interlock_width as f64);
    }
    lap("model cut into layers");
    if stitched > 0 {
        warnings.push(format!(
            "The model has holes in its surface. {stitched} outline gaps were bridged; check the preview, or run Repair."
        ));
    }
    if progress.cancelled() {
        return Err("Cancelled".into());
    }

    let smallest = job
        .objects
        .iter()
        .flat_map(|o| o.tools_used())
        .map(|t| job.printer.nozzle_for(t))
        .fold(f32::MAX, f32::min);
    if smallest < f32::MAX && p.layer_height > smallest * 0.8 {
        warnings.push(format!(
            "The {:.2} mm layers are thick for the {:.2} mm nozzle in this print. Most nozzles print best at up to three quarters of their size.",
            p.layer_height, smallest
        ));
    }

    for o in &job.objects {
        let (lo, hi) = o.mesh.bounds();
        if crate::scene::hits_excluded(lo, hi, &job.printer.exclude_areas) {
            warnings.push(format!("{} sits on a part of the bed that is marked as off limits.", o.name));
        }
    }

    let spiral_from = (p.spiral_vase).then_some(p.bottom_layers as usize);
    let walls_default = if p.spiral_vase { 1 } else { p.walls as usize };

    let mut objects: Vec<Vec<ObjectLayer>> = Vec::with_capacity(job.objects.len());
    let mut all_support: Vec<Vec<SupportLayer>> = Vec::with_capacity(job.objects.len());
    let obj_count = job.objects.len().max(1);
    for (oi, obj) in job.objects.iter().enumerate() {
        let slices = &all_slices[oi];
        let forced_angles = &all_forced[oi];
        let parts = &all_parts[oi];
        // Skins and overhangs look at the whole model, not just this colour.
        let added = &all_added[oi];
        let cut_cover: Option<Vec<Region>> = obj.cover.as_deref().filter(|_| !parts.negative.is_empty() || !added.part.is_empty()).map(|c| {
            let mut c = c.clone();
            parts.cut(&mut c);
            added.join_part(&mut c);
            c
        });
        let cover: &Vec<Region> = cut_cover.as_ref().or(obj.cover.as_deref()).unwrap_or(slices);
        let frac = |t: f32| 0.1 + 0.7 * (oi as f32 + t) / obj_count as f32;
        progress.set(frac(0.0), &format!("Planning supports for {}", obj.name));
        // Support planning walks the layers one after another, so it gets its own
        // thread and runs alongside the walls, skins and infill, which use the rest.
        let mut painted = match obj.marks.as_deref().filter(|_| !obj.no_support) {
            Some(m) => support::Painted {
                enforce: super::marks::mark_regions(&obj.mesh, m, crate::paint::SUPPORT_ENFORCER, &layers, 0.0),
                block: super::marks::mark_regions(&obj.mesh, m, crate::paint::SUPPORT_BLOCKER, &layers, 0.0),
            },
            None => support::Painted::default(),
        };
        if !obj.no_support {
            parts.add_support_marks(&mut painted, n);
        }
        let support_task = if obj.no_support || (matches!(p.support, crate::profiles::SupportKind::None | crate::profiles::SupportKind::Plugin) && !painted.any_enforcer()) {
            None
        } else {
            // The groundwork is parallel, so it goes first with every core.
            let prep = support::prepare(cover, &heights, p, &painted);
            lap("support groundwork done");
            let (cover_copy, heights_copy, process_copy) = (cover.to_vec(), heights.clone(), p.clone());
            Some(std::thread::spawn(move || support::generate_from(prep, &cover_copy, &heights_copy, &process_copy)))
        };
        if progress.cancelled() {
            return Err("Cancelled".into());
        }

        progress.set(frac(0.2), &format!("Building walls for {}", obj.name));
        let wall_count = obj.walls.map(|w| w as usize).unwrap_or(walls_default);
        // Line widths in the settings are for the main nozzle; every kind of line
        // gets a width in proportion to the nozzle of the tool that prints it,
        // so a fine nozzle can do the outer wall and a big one the rest.
        let last_tool = job.filaments.len().saturating_sub(1);
        let scale_of = |f: Feature| job.printer.width_scale(obj.tool_for(f, last_tool));
        let nozzle_of = |f: Feature| job.printer.nozzle_for(obj.tool_for(f, last_tool)) as f64;
        let (k_out, k_in, k_solid, k_sparse, k_support, k_iface) = (
            scale_of(Feature::OuterWall),
            scale_of(Feature::InnerWall),
            scale_of(Feature::SolidInfill),
            scale_of(Feature::SparseInfill),
            scale_of(Feature::Support),
            scale_of(Feature::SupportInterface),
        );
        let (nozzle_out, nozzle_in) = (nozzle_of(Feature::OuterWall), nozzle_of(Feature::InnerWall));
        let geom_of = |i: usize| {
            let base = if i == 0 { p.first_layer_line_width as f64 } else { p.line_width as f64 };
            LayerGeom {
                z: layers[i].z,
                h: layers[i].height,
                index: i,
                w: k_in * base,
                w_out: k_out * if i == 0 { p.first_layer_line_width as f64 } else { p.outer_line_width as f64 },
                w_solid: k_solid * base,
                w_sparse: k_sparse * base,
                w_support: k_support * base,
                w_iface: k_iface * base,
                nozzle: nozzle_out,
                nozzle_in,
            }
        };
        let layer_marks = LayerMarks::new(obj, &layers);
        struct Stage1 {
            islands: Vec<(Region, WallResult)>,
        }
        let stage1: Vec<Stage1> = (0..n)
            .into_par_iter()
            .map(|i| {
                let g = geom_of(i);
                let _t = super::span("stage1 total (islands, walls)");
                let below = if i > 0 {
                    let _t = super::span("stage1 below edge index");
                    let tiers = p.overhang_tiers || p.reverse_overhangs || p.overhang_fan_from < 100.0;
                    // The part of the layer below that hung over air itself: a wall on top of it
                    // may meet an edge that curled up.
                    let curl = (p.slow_curled && i > 1)
                        .then(|| geom::remove_small(&geom::diff(&cover[i - 1], &geom::offset(&cover[i - 2], g.w_out * 0.45)), 0.01))
                        .filter(|band| !band.is_empty())
                        .map(|band| EdgeIndex::new(&geom::offset(&band, g.w_out * 0.5)));
                    Some(Below {
                        hang: EdgeIndex::new(&geom::offset(&cover[i - 1], g.w_out * 0.45)),
                        tiers: tiers.then(|| Tiers::new(&cover[i - 1], g.w_out)),
                        curl,
                    })
                } else {
                    None
                };
                let wall_marks = layer_marks.as_ref().map(|m| m.layer(i));
                let islands = geom::islands(&slices[i])
                    .into_iter()
                    .enumerate()
                    .map(|(k, isl)| {
                        let reg = isl.region();
                        // An island with nothing printed above it at all is a top surface.
                        let open_top = p.one_wall_on_top && (i + 1 == n || {
                            let bare = geom::diff(&reg, &cover[i + 1]);
                            geom::region_area(&bare) > 0.9 * geom::region_area(&reg)
                        });
                        let layer_walls = obj.range_at(zs_mid[i]).and_then(|r| r.walls).map(|w| w as usize).unwrap_or(wall_count);
                        let layer_walls = parts.walls_for(i, &reg).map(|w| w as usize).unwrap_or(layer_walls);
                        let count = if open_top { layer_walls.min(1) } else { layer_walls };
                        let _t = super::span("build_walls");
                        let wr = build_walls(&reg, g, job, count, below.as_ref(), wall_marks.as_ref(), k as u64 + 7);
                        (reg, wr)
                    })
                    .collect();
                Stage1 { islands }
            })
            .collect();
        lap("walls built");
        if progress.cancelled() {
            return Err("Cancelled".into());
        }

        progress.set(frac(0.45), &format!("Filling {}", obj.name));
        let top_n = p.top_layers as usize;
        let bottom_n = p.bottom_layers as usize;
        let density_base = obj.infill.unwrap_or(p.infill_density) as f64 / 100.0;
        let base_angle = (p.infill_angle as f64).to_radians();
        let overlap = p.infill_overlap as f64 / 100.0;
        let lightning = p.infill_pattern == InfillPattern::Lightning;
        let support_cubic = p.infill_pattern == InfillPattern::SupportCubic;
        let adaptive = p.infill_pattern == InfillPattern::AdaptiveCubic;
        // What each layer leaves open to the sky.
        let exposed_at = |i: usize| if i + 1 < n { geom::diff(&slices[i], &cover[i + 1]) } else { slices[i].clone() };

        // What the top skin needs held up, carried down through the model.
        // Lightning fill only prints where this says something depends on it; support cubic
        // fills a cone under each top, narrowing at 45 degrees.
        let lightning_need: Vec<Region> = if lightning || support_cubic {
            let mut need = vec![Vec::new(); n];
            let mut acc: Region = Vec::new();
            for i in (0..n).rev() {
                acc = geom::union2(&acc, &exposed_at(i));
                // The area needing support shrinks moving down.
                let shrink = if lightning { 0.05 } else { layers[i].height };
                acc = geom::inter(&geom::offset(&acc, -shrink), &slices[i]);
                acc = geom::remove_small(&acc, 0.5);
                need[i] = acc.clone();
            }
            need
        } else {
            Vec::new()
        };
        // Adaptive cubic is dense up to a few millimetres under each top.
        let near_top: Vec<Region> = if adaptive {
            let exposed: Vec<Region> = (0..n).map(exposed_at).collect();
            (0..n)
                .map(|i| {
                    let mut r: Region = Vec::new();
                    let mut depth = 0.0;
                    for (j, e) in exposed.iter().enumerate().skip(i + 1) {
                        depth += layers[j].height;
                        if depth > 3.0 {
                            break;
                        }
                        if !e.is_empty() {
                            r = geom::union2(&r, e);
                        }
                    }
                    r
                })
                .collect()
        } else {
            Vec::new()
        };
        // Infill every few layers: as many layers' worth at once, at most as tall as the nozzle is wide.
        let infill_every = (p.infill_every.max(1) as usize).min((job.printer.nozzle as f64 / p.layer_height.max(0.01) as f64 + 1e-6).floor().max(1.0) as usize);

        let spiral = |i: usize| spiral_from.map(|s| i >= s).unwrap_or(false);
        let empty_slice: Region = Vec::new();
        let layer_plans: Vec<ObjectLayer> = stage1
            .into_par_iter()
            .enumerate()
            .map(|(i, st)| {
                let g = geom_of(i);
                let _t_all = super::span("stage2 total (skins, infill)");
                let (w, h, z) = (g.w_solid, g.h, g.z);
                let s = bead_spacing(w, h);
                let slice_at = |k: isize| -> &Region {
                    if k < 0 || k as usize >= n {
                        &empty_slice
                    } else {
                        &cover[k as usize]
                    }
                };
                let range = obj.range_at(zs_mid[i]);
                let density = range.and_then(|r| r.infill).map(|v| v as f64 / 100.0).unwrap_or(density_base);
                let pattern = range.and_then(|r| r.pattern).unwrap_or(p.infill_pattern);
                let _t = super::span("stage2 covered/topmost/bare regions");
                // Everything that stays covered for the next `top_n` layers isn't skin.
                let mut covered_up = slices[i].clone();
                for j in 1..=top_n {
                    covered_up = geom::inter(&covered_up, slice_at(i as isize + j as isize));
                    if covered_up.is_empty() {
                        break;
                    }
                }
                if top_n == 0 {
                    covered_up = slices[i].clone();
                }
                let mut covered_down = slices[i].clone();
                for j in 1..=bottom_n {
                    covered_down = geom::inter(&covered_down, slice_at(i as isize - j as isize));
                    if covered_down.is_empty() {
                        break;
                    }
                }
                if bottom_n == 0 {
                    covered_down = slices[i].clone();
                }
                let topmost = if i + 1 < n {
                    geom::diff(&slices[i], &cover[i + 1])
                } else {
                    slices[i].clone()
                };
                let bare_below = if i > 0 {
                    geom::diff(&slices[i], &cover[i - 1])
                } else {
                    Vec::new()
                };
                // What the layer below filled sparsely: solid on top of it is an internal bridge.
                let sparse_below = if p.internal_bridges && i > bottom_n {
                    let mut r = slice_at(i as isize - 1).clone();
                    for j in (1..=top_n).map(|j| i as isize - 1 + j as isize).chain((1..=bottom_n).map(|j| i as isize - 1 - j as isize)) {
                        r = geom::inter(&r, slice_at(j));
                        if r.is_empty() {
                            break;
                        }
                    }
                    r
                } else {
                    Vec::new()
                };
                // Where the layer below was a bridge over air, for an extra bridge layer.
                let bridged_below = if p.extra_bridge_layer && bottom_n > 0 && i > 1 {
                    geom::diff(slice_at(i as isize - 1), slice_at(i as isize - 2))
                } else {
                    Vec::new()
                };
                // With the shell check: the inside that is at least a shell's thickness from every
                // surface, measured across the surface. Around each point that thickness is an
                // ellipsoid: as wide as the walls, as high as the top and as deep as the bottom shell.
                let shell_inside = if p.shell_check != ShellCheck::None {
                    let walls = obj.range_at(zs_mid[i]).and_then(|r| r.walls).map(|w| w as usize).unwrap_or(wall_count).max(1);
                    let across = g.w_out + (walls - 1) as f64 * s;
                    let (up, down) = (top_n as f64 * h, bottom_n as f64 * h);
                    let mut inside = slices[i].clone();
                    let reach = |d: f64| ((d / h).ceil() as isize).max(0);
                    for dj in (-reach(down)..=reach(up)).filter(|&d| d != 0) {
                        let tall = if dj > 0 { up } else { down };
                        let dz = (dj.unsigned_abs() as f64 * h).min(tall);
                        let r = across * (1.0 - (dz / tall.max(1e-9)).powi(2)).max(0.0).sqrt();
                        inside = geom::inter(&inside, &geom::offset(slice_at(i as isize + dj), -r));
                        if inside.is_empty() {
                            break;
                        }
                    }
                    Some(inside)
                } else {
                    None
                };
                drop(_t);
                let mut islands = Vec::with_capacity(st.islands.len());
                for (reg, wr) in st.islands {
                    let _t = super::span("stage2 comb index");
                    let comb = EdgeIndex::new(&geom::offset(&reg, -g.w_out * 0.3));
                    let center = geom::bbox(&reg).map(|(a, b)| (a + b) * 0.5).unwrap_or(DVec2::ZERO);
                    drop(_t);
                    let inner = wr.inner;
                    let mut fill: Vec<ExPath> = Vec::new();
                    let mut ironing: Vec<ExPath> = Vec::new();
                    if !inner.is_empty() && !spiral(i) {
                        let _t = super::span("stage2 skin region maths");
                        let grow = s * 0.25;
                        // Only the part of the layer next to this island matters here.
                        let (lo, hi) = geom::bbox(&inner).unwrap_or((DVec2::ZERO, DVec2::ZERO));
                        let pad = DVec2::splat(s + w + 0.5);
                        let (topmost, bare_below, covered_up, covered_down) = (
                            geom::crop(&topmost, lo - pad, hi + pad),
                            geom::crop(&bare_below, lo - pad, hi + pad),
                            geom::crop(&covered_up, lo - pad, hi + pad),
                            geom::crop(&covered_down, lo - pad, hi + pad),
                        );
                        let (sparse_below, bridged_below) = (geom::crop(&sparse_below, lo - pad, hi + pad), geom::crop(&bridged_below, lo - pad, hi + pad));
                        let tidy = |r: Region| geom::remove_small(&geom::opening(&r, s * 0.2), 0.02);
                        let top_skin = tidy(geom::inter(&inner, &geom::offset(&topmost, grow)));
                        let bridge_area = if bottom_n > 0 {
                            tidy(geom::diff(&geom::inter(&inner, &bare_below), &top_skin))
                        } else {
                            Vec::new()
                        };
                        let need_solid = geom::union2(
                            &geom::diff(&inner, &covered_up),
                            &geom::diff(&inner, &covered_down),
                        );
                        let solid_all = tidy(geom::offset(&need_solid, grow));
                        let mut solid_all = geom::inter(&solid_all, &inner);
                        if let Some(inside) = &shell_inside {
                            // What lies closer to a sloped surface than the shell is thick.
                            let thin = geom::diff(&geom::diff(&inner, &geom::crop(inside, lo - pad, hi + pad)), &solid_all);
                            let thin = if p.shell_check == ShellCheck::Critical { geom::opening(&thin, w * 0.25) } else { thin };
                            let thin = geom::remove_small(&thin, 0.05);
                            if !thin.is_empty() {
                                solid_all = geom::union2(&solid_all, &thin);
                            }
                        }
                        if p.solid_every > 0 && i > bottom_n && (i + 1) % p.solid_every as usize == 0 {
                            solid_all = inner.clone();
                        }
                        let internal_solid = geom::diff(&geom::diff(&solid_all, &top_skin), &bridge_area);
                        // Solid that lies on a bridge, or on sparse infill, is laid like a bridge itself.
                        let on_bridge = if bridged_below.is_empty() { Vec::new() } else { tidy(geom::inter(&internal_solid, &bridged_below)) };
                        let on_sparse = if sparse_below.is_empty() {
                            Vec::new()
                        } else {
                            tidy(geom::diff(&geom::inter(&internal_solid, &geom::offset(&sparse_below, -grow)), &on_bridge))
                        };
                        let plain_solid = geom::diff(&geom::diff(&internal_solid, &on_bridge), &on_sparse);
                        let is_bottom = i < bottom_n;
                        // Keep beads inside the walls, overlapping them a little.
                        let inset = -w * 0.5 + w * overlap;
                        let bound_solid = EdgeIndex::new(&geom::offset(&inner, s * 0.25));
                        // Z contouring can keep one direction, for an even look on curved tops.
                        let keep = p.zaa_enabled && p.zaa_keep_direction;
                        let angle = base_angle + if i % 2 == 0 || keep { 0.0 } else { PI / 2.0 };

                        drop(_t);
                        // Thick bridges are round strands as wide as the nozzle,
                        // laid side by side with no squish between them.
                        let (bw, bh) = if p.thick_bridges { (g.nozzle_in, 0.0) } else { (w, h) };
                        let thick = if p.thick_bridges { std::f64::consts::FRAC_PI_4 * bw * bw / super::bead_area(bw, h) } else { 1.0 };
                        let lay_bridge = |area: &Region, a: f64, density: f64, flow: f64, fill: &mut Vec<ExPath>| {
                            let mut bridge = Vec::new();
                            solid_fill(&geom::offset(area, inset), &bound_solid, SurfacePattern::Rectilinear, bw, bh, a, Feature::Bridge, center, density, &mut bridge);
                            for b in &mut bridge {
                                b.flow_mult = flow * thick;
                            }
                            fill.extend(bridge);
                        };
                        let mut free_bridge = bridge_area.clone();
                        // Counterbores: these parts must run one way, wall to wall.
                        for (reg, a) in forced_angles.get(i).into_iter().flatten() {
                            let part = geom::inter(&free_bridge, reg);
                            if !part.is_empty() {
                                lay_bridge(&part, *a, 1.0, p.bridge_flow as f64, &mut fill);
                                free_bridge = geom::diff(&free_bridge, reg);
                            }
                        }
                        if !free_bridge.is_empty() {
                            lay_bridge(&free_bridge, best_bridge_angle(&free_bridge), 1.0, p.bridge_flow as f64, &mut fill);
                        }
                        if !on_bridge.is_empty() {
                            // Across the bridge below, which it now rests on.
                            lay_bridge(&on_bridge, best_bridge_angle(&on_bridge) + PI / 2.0, 1.0, p.bridge_flow as f64, &mut fill);
                        }
                        if !on_sparse.is_empty() {
                            let a = if p.internal_bridge_angle > 0.0 { (p.internal_bridge_angle as f64).to_radians() } else { best_bridge_angle(&on_sparse) };
                            lay_bridge(&on_sparse, a, p.internal_bridge_density as f64 / 100.0, p.internal_bridge_flow as f64, &mut fill);
                        }
                        let solid_feature = if is_bottom { Feature::BottomSurface } else { Feature::SolidInfill };
                        let _t = super::span("stage2 solid_fill (internal/bottom)");
                        solid_fill(
                            &geom::offset(&plain_solid, inset),
                            &bound_solid,
                            if is_bottom { p.bottom_pattern } else { SurfacePattern::Rectilinear },
                            w,
                            h,
                            angle,
                            solid_feature,
                            center,
                            if is_bottom { p.bottom_density as f64 / 100.0 } else { 1.0 },
                            &mut fill,
                        );
                        drop(_t);
                        // The sparse fill goes down before the skin above it.
                        let _t = super::span("stage2 sparse area + infill");
                        let sparse_area = geom::diff(&inner, &solid_all);
                        let sparse_area = geom::remove_small(&sparse_area, 0.2);
                        // Settings modifiers that reach this island: their own infill inside them.
                        let modified: Vec<(Region, f64, InfillPattern)> = if sparse_area.is_empty() { Vec::new() } else { parts.infill_in(i, lo - pad, hi + pad, density, pattern) };
                        if !sparse_area.is_empty() && (density > 0.0 || !modified.is_empty()) {
                            let sparse_clip = geom::offset(&sparse_area, g.w_sparse * overlap);
                            let mut target = if (lightning || support_cubic) && !lightning_need.is_empty() {
                                geom::inter(&sparse_clip, &geom::offset(&lightning_need[i], 1.0))
                            } else {
                                sparse_clip.clone()
                            };
                            // The first layer is solid, so a second tool only ever fills above it.
                            let wi = g.w_sparse;
                            let dense = near_top.get(i).map(|r| geom::crop(r, lo - pad, hi + pad));
                            let extra = infill::Extra { dense: dense.as_ref(), lines: p.infill_lines };
                            let anchor = p.infill_anchor as f64;
                            let lay_with = |pattern: InfillPattern, density: f64, area: &Region, flow: f64, fill: &mut Vec<ExPath>| {
                                if density <= 0.0 {
                                    return;
                                }
                                for l in infill::sparse_with(pattern, area, density, wi, z, i, base_angle, anchor, extra) {
                                    let mut ex = ExPath::open(l, wi, Feature::SparseInfill);
                                    ex.flow_mult = flow;
                                    fill.push(ex);
                                }
                            };
                            // Inside a modifier, its density and pattern; the rest as before.
                            for (inside, d, pat) in &modified {
                                let here = geom::inter(&sparse_clip, inside);
                                if !here.is_empty() {
                                    lay_with(*pat, *d, &here, 1.0, &mut fill);
                                    target = geom::diff(&target, inside);
                                }
                            }
                            let lay = |area: &Region, flow: f64, fill: &mut Vec<ExPath>| lay_with(pattern, density, area, flow, fill);
                            if infill_every > 1 {
                                // The area that is sparse in every layer of this group of layers is
                                // filled once, at the group's top, as tall as the group.
                                let group_top = i + (infill_every - 1 - i % infill_every);
                                let mut shared = target.clone();
                                if group_top >= n {
                                    shared.clear();
                                }
                                let from = group_top as isize + 1 - infill_every as isize - bottom_n as isize;
                                for k in from..=(group_top + top_n) as isize {
                                    if shared.is_empty() {
                                        break;
                                    }
                                    shared = geom::inter(&shared, &geom::crop(slice_at(k), lo - pad, hi + pad));
                                }
                                let alone = geom::diff(&target, &shared);
                                if i == group_top && !shared.is_empty() {
                                    lay(&shared, infill_every as f64, &mut fill);
                                }
                                if !alone.is_empty() {
                                    lay(&alone, 1.0, &mut fill);
                                }
                            } else {
                                lay(&target, 1.0, &mut fill);
                            }
                        }
                        drop(_t);
                        let _t = super::span("stage2 solid_fill (top skin)");
                        solid_fill(
                            &geom::offset(&top_skin, inset),
                            &bound_solid,
                            p.top_pattern,
                            w,
                            h,
                            angle,
                            Feature::TopSurface,
                            center,
                            p.top_density as f64 / 100.0,
                            &mut fill,
                        );
                        drop(_t);
                        if p.ironing && !top_skin.is_empty() {
                            let mut target = top_skin.clone();
                            match p.ironing_type {
                                IroningType::TopSurfaces => {}
                                IroningType::Topmost => {
                                    // Whatever is still bare after every layer above is the very top.
                                    for upper in cover.iter().skip(i + 1) {
                                        target = geom::diff(&target, upper);
                                        if target.is_empty() {
                                            break;
                                        }
                                    }
                                }
                                IroningType::AllSolid => {
                                    target = geom::union2(&target, &internal_solid);
                                }
                            }
                            let iron = geom::offset(&target, -w * 0.25);
                            let spacing = (p.ironing_spacing as f64).max(0.05);
                            let rows = infill::lines(&iron, angle + PI / 2.0, spacing, 0.0);
                            let bound = EdgeIndex::new(&geom::offset(&iron, 0.02));
                            for l in infill::zigzag(rows, &bound, spacing * 3.0, center) {
                                let mut ex = ExPath::open(l, spacing, Feature::Ironing);
                                ex.flow_mult = p.ironing_flow as f64 / 100.0;
                                ironing.push(ex);
                            }
                        }
                    }
                    islands.push(IslandPlan {
                        comb,
                        center,
                        walls: wr.walls,
                        thin: wr.thin,
                        fill,
                        ironing,
                    });
                }
                ObjectLayer {
                    islands,
                    comb_support: None,
                    support: Vec::new(),
                }
            })
            .collect();
        let mut support_layers = match support_task {
            Some(task) => task.join().map_err(|_| "Planning the supports failed.".to_string())?,
            None => vec![SupportLayer::default(); n],
        };
        added.join_support(&mut support_layers, slices);
        lap("supports planned");
        let mut layer_plans = layer_plans;
        // The lightning base: what each interface needs held up, carried down and narrowing.
        let need: Vec<Region> = if p.support_base == crate::profiles::SupportBase::Lightning {
            let mut need = vec![Vec::new(); n];
            let mut acc: Region = Vec::new();
            for i in (0..n).rev() {
                let s = &support_layers[i];
                if !s.interface.is_empty() {
                    acc = geom::union2(&acc, &s.interface);
                }
                acc = geom::remove_small(&geom::inter(&geom::offset(&acc, -0.05), &s.body.iter().chain(s.interface.iter()).cloned().collect::<Region>()), 0.5);
                need[i] = acc.clone();
            }
            need
        } else {
            Vec::new()
        };
        // Thicker support layers: a whole number of model layers, no taller than the nozzle is wide.
        let support_every = if p.support_layer_height > 0.0 {
            ((p.support_layer_height / p.layer_height.max(0.01)).round() as usize).clamp(1, (job.printer.nozzle as f64 / p.layer_height.max(0.01) as f64 + 1e-6).floor().max(1.0) as usize)
        } else {
            1
        };
        layer_plans.par_iter_mut().enumerate().for_each(|(i, ol)| {
            let shared = (support_every > 1 && i > 0).then(|| {
                let top = i + (support_every - 1 - i % support_every);
                let first = top + 1 - support_every;
                let mut common = if top < n && first >= 1 { support_layers[top].body.clone() } else { Vec::new() };
                for k in first..top {
                    if common.is_empty() {
                        break;
                    }
                    common = geom::inter(&common, &support_layers[k].body);
                }
                (geom::remove_small(&common, 0.5), (i == top).then_some(support_every))
            });
            let around = SupportAround { above: support_layers.get(i + 1), need: need.get(i), shared };
            ol.support = support_paths(&support_layers[i], job, geom_of(i), &around);
        });
        lap("skins, infill and supports pathed");
        objects.push(layer_plans);
        all_support.push(support_layers);
        if progress.cancelled() {
            return Err("Cancelled".into());
        }
    }

    // First-layer footprint of everything, used by brim, skirt and raft.
    progress.set(0.82, "Adding skirt and brim");
    let w0 = p.first_layer_line_width as f64;
    let h0 = layers[0].height;
    let s0 = bead_spacing(w0, h0);
    let mut footprint: Region = Vec::new();
    for (oi, slices) in all_slices.iter().enumerate() {
        footprint = geom::union2(&footprint, &slices[0]);
        let sup = &all_support[oi][0];
        footprint = geom::union2(&footprint, &sup.body);
        footprint = geom::union2(&footprint, &sup.interface);
    }
    let mut adhesion = Vec::new();
    let mut skirt_up = Vec::new();
    let mut skirt_layers = 1;
    let mut object_skirts: Vec<Vec<ExPath>> = Vec::new();
    let mut raft = Vec::new();
    let mut z_shift = 0.0;
    if p.raft_layers > 0 && !footprint.is_empty() {
        let area = geom::offset_round(&footprint, p.raft_margin as f64);
        let total = p.raft_layers as usize;
        let mut z = 0.0;
        for k in 0..total {
            let base = k + 1 < total.max(2) && k == 0;
            let h = if base { 0.3 } else { 0.2 };
            let w = if base { 0.8 } else { p.line_width as f64 };
            z += h;
            let spacing = if base { 1.8 } else { bead_spacing(w, h) };
            let inner = geom::offset(&area, -w * 0.5);
            let bound = EdgeIndex::new(&geom::offset(&area, 0.0));
            let rows = infill::lines(&inner, if k % 2 == 0 { 0.0 } else { PI / 2.0 }, spacing, 0.0);
            let mut paths: Vec<ExPath> = Vec::new();
            for r in &inner {
                paths.push(ExPath::closed(geom::path_to_mm(r), w, Feature::Raft));
            }
            for l in infill::zigzag(rows, &bound, spacing * 2.5, DVec2::ZERO) {
                paths.push(ExPath::open(l, w, Feature::Raft));
            }
            raft.push((z, h, paths));
        }
        z_shift = z + 0.15;
    } else if !footprint.is_empty() {
        // Each model's brim width: its own, or the print settings'. 0 is no brim.
        let widths: Vec<f64> = job
            .objects
            .iter()
            .enumerate()
            .map(|(oi, o)| match o.brim {
                Some(w) => w.max(0.0) as f64,
                None if p.brim_auto => auto_brim(&first_layer(&all_slices[oi], &all_support[oi]), o.mesh.bounds()),
                None => p.brim_width.max(0.0) as f64,
            })
            .collect();
        if widths.iter().all(|w| *w == widths[0]) {
            adhesion.extend(brim(&footprint, widths[0], p, w0, s0));
        } else {
            // Models with the same width share one brim, as all models do without a width of
            // their own; it keeps a line's width away from the models with another width.
            let own: Vec<Region> = (0..all_slices.len()).map(|oi| first_layer(&all_slices[oi], &all_support[oi])).collect();
            let mut done: Vec<f64> = Vec::new();
            for &w in &widths {
                if w <= 0.0 || done.contains(&w) {
                    continue;
                }
                done.push(w);
                let (mut mine, mut others): (Region, Region) = (Vec::new(), Vec::new());
                for (oi, f) in own.iter().enumerate() {
                    if widths[oi] == w {
                        mine = geom::union2(&mine, f);
                    } else {
                        others = geom::union2(&others, f);
                    }
                }
                let keep_out = geom::offset_round(&others, s0);
                let room = EdgeIndex::new(&geom::diff(&geom::offset_round(&mine, w + 2.0 * s0), &keep_out));
                for path in brim(&mine, w, p, w0, s0) {
                    clip_to(path, &room, &mut adhesion);
                }
            }
        }
        if p.skirt_loops > 0 && !p.spiral_vase {
            // The skirt goes round the shadow of the whole print, not just the first layer, so a
            // part that leans out over its base doesn't print over the skirt line (issue #111).
            let per_object = p.skirt_per_object && job.objects.len() > 1;
            let shadows: Vec<Region> = if per_object {
                (0..all_slices.len()).map(|oi| geom::union2(&first_layer(&all_slices[oi], &all_support[oi]), &print_shadow(&all_slices[oi..=oi], &all_support[oi..=oi]))).collect()
            } else {
                Vec::new()
            };
            let hull = if per_object {
                // A skirt round each model; where two would cross, they become one.
                let mut all: Region = Vec::new();
                for (oi, shadow) in shadows.iter().enumerate() {
                    all.extend(geom::offset_round(shadow, p.skirt_distance as f64 + widths[oi]));
                }
                geom::union(&all)
            } else {
                let shadow = geom::union2(&footprint, &print_shadow(&all_slices, &all_support));
                let widest = widths.iter().copied().fold(0.0, f64::max);
                let d = p.skirt_distance as f64 + widest;
                geom::union(&geom::offset_round(&shadow, d))
            };
            let mut rings = Vec::new();
            let w_up = p.line_width as f64;
            for k in 0..p.skirt_loops {
                let ring = geom::offset_round(&hull, s0 * k as f64);
                for path in &ring {
                    if geom::path_area_mm2(path) > 0.0 {
                        rings.push(ExPath::closed(geom::path_to_mm(path), w0, Feature::Skirt));
                        skirt_up.push(ExPath::closed(geom::path_to_mm(path), w_up, Feature::Skirt));
                    }
                }
            }
            rings.reverse();
            skirt_up.reverse();
            if per_object && p.sequence == crate::profiles::Sequence::ByObject {
                // Each piece of the skirt belongs to the first model inside it, and is printed
                // just before that model.
                object_skirts = vec![Vec::new(); job.objects.len()];
                for piece in geom::islands(&hull) {
                    let piece = piece.region();
                    let Some(owner) = shadows.iter().position(|s| !geom::inter(s, &piece).is_empty()) else { continue };
                    let mut own = Vec::new();
                    for k in 0..p.skirt_loops {
                        for path in geom::offset_round(&piece, s0 * k as f64).iter().filter(|path| geom::path_area_mm2(path) > 0.0) {
                            own.push(ExPath::closed(geom::path_to_mm(path), w0, Feature::Skirt));
                        }
                    }
                    own.reverse();
                    object_skirts[owner].extend(own);
                }
                rings.clear();
            }
            skirt_layers = if p.draft_shield { layers.len() } else { (p.skirt_height.max(1) as usize).min(layers.len()) };
            // The skirt primes the nozzle before anything that matters.
            rings.extend(adhesion.drain(..));
            adhesion = rings;
        }
    }

    Ok(Plan {
        layers,
        objects,
        adhesion,
        skirt_up,
        skirt_layers,
        object_skirts,
        raft,
        z_shift,
        warnings,
        spiral_from,
    })
}

/// The brim a model gets with "brim where needed": none for a model that stands steady, and
/// for one that stands tall on a narrow or small foot a brim that grows with how tall it is.
fn auto_brim(foot: &Region, (lo, hi): (glam::Vec3, glam::Vec3)) -> f64 {
    let area = geom::region_area(foot);
    if area <= 0.0 {
        return 0.0;
    }
    let tall = (hi.z - lo.z) as f64;
    // How tall against the width of the foot, measured both as a square of the same area and
    // as its narrowest side.
    let narrow = geom::bbox(foot).map(|(a, b)| (b - a).min_element()).unwrap_or(0.0).max(0.1);
    let ratio = (tall / area.sqrt()).max(tall / narrow * 0.5);
    if ratio > 2.5 {
        (ratio * 1.5).clamp(3.0, 10.0)
    } else if area < 50.0 {
        3.0
    } else {
        0.0
    }
}

/// Everything the print covers seen from above: the outer outlines of every layer of every
/// object and its supports, joined into one region. Holes are left out, since only the outside
/// matters for what goes round the print.
fn print_shadow(all_slices: &[Vec<Region>], all_support: &[Vec<SupportLayer>]) -> Region {
    let outer = |r: &Region| -> Region { geom::simplify_region(r, 0.02).into_iter().filter(|p| geom::path_area_mm2(p) > 0.0).collect() };
    let per_object: Vec<Region> = all_slices
        .par_iter()
        .zip(all_support.par_iter())
        .map(|(slices, sup)| {
            let mut loops: Region = Vec::new();
            for r in slices {
                loops.extend(outer(r));
            }
            for s in sup {
                loops.extend(outer(&s.body));
                loops.extend(outer(&s.interface));
            }
            geom::union(&loops)
        })
        .collect();
    let mut all: Region = Vec::new();
    for r in per_object {
        all.extend(r);
    }
    geom::union(&all)
}

#[cfg(test)]
mod interlock_tests {
    use super::*;

    #[test]
    fn interlocking_beams_alternate_between_the_filaments() {
        // Two 20 × 20 mm squares meeting at x = 20, one filament each, 0.2 mm layers.
        let sq = |x0: f64| vec![geom::rect(DVec2::new(x0, 0.0), DVec2::new(x0 + 20.0, 20.0))];
        let layers = 12;
        let mut slices = vec![vec![sq(0.0); layers], vec![sq(20.0); layers]];
        let heights = vec![0.2; layers];
        interlock(&mut slices, &[0, 1], &heights, 2.0, 0.8);
        for i in 0..layers {
            let (a, b) = (&slices[0][i], &slices[1][i]);
            // Nothing is lost or doubled.
            assert!((geom::region_area(a) + geom::region_area(b) - 800.0).abs() < 1e-3, "layer {i}");
            assert!(geom::region_area(&geom::inter(a, b)) < 1e-6);
            // Each reaches into the other's side.
            let (_, hi_a) = geom::bbox(a).unwrap();
            let (lo_b, _) = geom::bbox(b).unwrap();
            assert!(hi_a.x > 21.0 && hi_a.x <= 22.0 + 1e-3 && lo_b.x < 19.0 && lo_b.x >= 18.0 - 1e-3, "layer {i}: {} {}", hi_a.x, lo_b.x);
        }
        // Across the band, strips alternate: a point in one strip is the first filament's,
        // in the next the second's (strips 0.8 mm wide on a grid from 0: even ones are the
        // first filament's). Layers 0-3 run along X (strips stacked in Y), 4-7 along Y.
        let owner = |i: usize, p: DVec2| if geom::EdgeIndex::new(&slices[0][i]).inside(p) { 0 } else { 1 };
        assert_eq!(owner(0, DVec2::new(21.0, 5.2)), 0);
        assert_eq!(owner(0, DVec2::new(21.0, 4.4)), 1);
        assert_eq!(owner(0, DVec2::new(19.0, 5.2)), 0);
        assert_eq!(owner(0, DVec2::new(19.0, 4.4)), 1);
        // Along Y: strips stacked in X, so at one y the owner changes with x.
        assert_eq!(owner(5, DVec2::new(18.8, 10.0)), 1);
        assert_eq!(owner(5, DVec2::new(19.6, 10.0)), 0);
        assert_eq!(owner(5, DVec2::new(20.4, 10.0)), 1);
        assert_eq!(owner(5, DVec2::new(21.2, 10.0)), 0);
        // Away from the meeting line, nothing changes.
        assert_eq!(owner(0, DVec2::new(10.0, 5.2)), 0);
        assert_eq!(owner(5, DVec2::new(30.0, 10.0)), 1);
        // Same filament: left alone.
        let mut same = vec![vec![sq(0.0); 2], vec![sq(20.0); 2]];
        interlock(&mut same, &[0, 0], &[0.2, 0.2], 2.0, 0.8);
        assert!((geom::region_area(&same[0][0]) - 400.0).abs() < 1e-6);
    }
}

#[cfg(test)]
mod tests {
    use super::*;


    fn area(r: &Region) -> f64 {
        r.iter().map(geom::path_area_mm2).sum()
    }

    #[test]
    fn printable_overhangs_slope_down_to_the_stem() {
        // A 20 mm plate on a 4 mm stem, 1 mm layers, filled at 45°: each layer down is 1 mm smaller each side.
        let square = |half: f64| vec![geom::rect(DVec2::splat(-half), DVec2::splat(half))];
        let mut slices: Vec<Region> = (0..12).map(|i| if i >= 10 { square(10.0) } else { square(2.0) }).collect();
        make_printable(&mut slices, &[1.0; 12], 45.0, 0.0);
        for (i, want) in [(9, 18.0), (8, 16.0), (5, 10.0), (2, 4.0), (0, 4.0)] {
            assert!((area(&slices[i]) - want * want).abs() < 0.5, "layer {i}: {} against {}", area(&slices[i]), want * want);
        }
        // At 90° nothing changes.
        let mut same: Vec<Region> = (0..12).map(|i| if i >= 10 { square(10.0) } else { square(2.0) }).collect();
        make_printable(&mut same, &[1.0; 12], 90.0, 0.0);
        assert!((area(&same[9]) - 16.0).abs() < 0.1);
    }

    #[test]
    fn printable_overhangs_leave_large_holes_open() {
        // A box with a closed lid: the inside is a hole of 16 x 16 mm under the lid.
        let outer = geom::rect(DVec2::splat(-10.0), DVec2::splat(10.0));
        let mut inner = geom::rect(DVec2::splat(-8.0), DVec2::splat(8.0));
        inner.reverse();
        let walls = vec![outer.clone(), inner];
        let lid = vec![outer];
        let fresh = || -> Vec<Region> { (0..8).map(|i| if i >= 6 { lid.clone() } else { walls.clone() }).collect() };
        let mut open = fresh();
        make_printable(&mut open, &[1.0; 8], 30.0, 100.0);
        assert!((area(&open[5]) - area(&walls)).abs() < 0.1, "a 256 mm² hole stays open");
        let mut filled = fresh();
        make_printable(&mut filled, &[1.0; 8], 30.0, 300.0);
        assert!(area(&filled[5]) > area(&walls) + 50.0, "a hole under the limit fills from below");
    }

    #[test]
    fn counterbores_bridge_in_two_steps() {
        // A 20 mm block with a 10 mm square hole up to layer 3, then a round 4 mm one.
        let frame = |hole: clipper2_rust::Path64| -> Region {
            let mut h = hole;
            if geom::path_area_mm2(&h) > 0.0 {
                h.reverse();
            }
            vec![geom::rect(DVec2::ZERO, DVec2::splat(20.0)), h]
        };
        let wide = frame(geom::rect(DVec2::splat(5.0), DVec2::splat(15.0)));
        let narrow = frame(geom::circle(DVec2::splat(10.0), 2.0, 64));
        let mut slices: Vec<Region> = (0..6).map(|i| if i < 3 { wide.clone() } else { narrow.clone() }).collect();
        let forced = counterbores(&mut slices);
        // Layer 3 leaves a slot 4 mm wide across the wide hole, the round hole inside it.
        let a = forced[3][0].1.rem_euclid(PI / 2.0);
        let slot = 4.0 * 10.0 / a.min(PI / 2.0 - a).cos();
        assert!((area(&slices[3]) - (400.0 - slot)).abs() < 0.5, "{} at {a}", area(&slices[3]));
        // Layer 4 leaves the square round the hole.
        assert!((area(&slices[4]) - (400.0 - 16.0)).abs() < 0.5, "{}", area(&slices[4]));
        assert!((area(&slices[5]) - area(&narrow)).abs() < 0.01);
        assert_eq!((forced[3].len(), forced[4].len(), forced[2].len()), (1, 1, 0));
        let turn = (forced[4][0].1 - forced[3][0].1).rem_euclid(PI);
        assert!((turn - PI / 2.0).abs() < 1e-9);
    }

    #[test]
    fn a_reversed_loop_keeps_its_marks_on_the_same_edges() {
        let mut ex = ExPath::closed(vec![DVec2::new(0.0, 0.0), DVec2::new(1.0, 0.0), DVec2::new(1.0, 1.0), DVec2::new(0.0, 1.0)], 0.4, Feature::OuterWall);
        ex.overhang = vec![true, false, false, false];
        ex.tier = vec![4, 1, 2, 3];
        reverse_loop(&mut ex);
        // The edge from (0,0) to (1,0) now runs from (1,0) to (0,0).
        let k = (0..4).find(|&k| ex.pts[k] == DVec2::new(1.0, 0.0) && ex.pts[(k + 1) % 4] == DVec2::new(0.0, 0.0)).unwrap();
        assert!(ex.overhang[k]);
        assert_eq!(ex.tier[k], 4);
        assert_eq!(ex.overhang.iter().filter(|&&h| h).count(), 1);
    }

    fn square_with_hole(hole_d: f64) -> Region {
        let outer = geom::rect(DVec2::new(0.0, 0.0), DVec2::new(30.0, 30.0));
        let mut hole = geom::circle(DVec2::new(15.0, 15.0), hole_d / 2.0, 48);
        hole.reverse();
        vec![outer, hole]
    }

    fn hole_area(r: &Region) -> f64 {
        r.iter().map(geom::path_area_mm2).filter(|a| *a < 0.0).map(|a| -a).sum()
    }

    #[test]
    fn polyholes_replace_small_round_holes_with_slightly_bigger_polygons() {
        let r = square_with_hole(4.0);
        let before = hole_area(&r);
        let after = hole_area(&polyholes(&r, 10.0, 0.4));
        assert!(after >= before * 0.99 && after < before * 1.3, "{before} -> {after}");
        let points = |r: &Region| r.iter().find(|p| geom::path_area_mm2(p) < 0.0).map(|p| p.len()).unwrap();
        assert!(points(&polyholes(&r, 10.0, 0.4)) < 40, "should be a coarse polygon");
        // Big holes are left alone.
        assert_eq!(hole_area(&polyholes(&square_with_hole(14.0), 10.0, 0.4)), hole_area(&square_with_hole(14.0)));
    }

    #[test]
    fn slice_layers_apply_hole_correction_and_gap_closing() {
        let mesh = crate::mesh::make_box(glam::Vec3::new(20.0, 20.0, 5.0));
        let mut p = FdmProcess::default();
        let plain = object_slices(&mesh, &[2.0], &p, 0.4).0;
        assert!(hole_area(&plain[0]) == 0.0);
        p.xy_compensation = 0.1;
        let grown = object_slices(&mesh, &[2.0], &p, 0.4).0;
        assert!(geom::region_area(&grown[0]) > geom::region_area(&plain[0]));
    }
}
