//! Supports for filament prints: grid (block) supports and tree supports.

use crate::geom::{self, EdgeIndex, Region};
use crate::profiles::{FdmProcess, SupportKind, SupportStyle};
use glam::DVec2;
use rayon::prelude::*;

#[derive(Clone, Default)]
pub struct SupportLayer {
    pub body: Region,
    pub interface: Region,
}

/// How tall a stretch of the model the overhang test looks down over. One layer sticks out
/// by only a hair on a gentle slope, too thin to tell from noise in the mesh; over this
/// height the same slope sticks out far enough to see, whatever the layer height.
const OVERHANG_LOOK_DOWN_MM: f64 = 0.6;

/// What needs holding up on each layer: the part of the layer that is new (not over the
/// layer below) where the outline grows faster than the support angle allows, measured
/// over `OVERHANG_LOOK_DOWN_MM` of height.
fn overhangs(slices: &[Region], heights: &[f64], angle_deg: f64) -> Vec<Region> {
    let tan = angle_deg.to_radians().tan().max(0.05);
    (0..slices.len())
        .into_par_iter()
        .map(|i| {
            if i == 0 || slices[i].is_empty() {
                return Vec::new();
            }
            // New on this layer: what the layer below doesn't cover at all.
            let new = geom::diff(&slices[i], &slices[i - 1]);
            if new.is_empty() {
                return Vec::new();
            }
            // Steep enough over a taller stretch: compare with a layer further down, which
            // may hold up its own reach for every layer in between.
            let (mut j, mut rise) = (i, 0.0);
            while j > 0 && rise < OVERHANG_LOOK_DOWN_MM {
                rise += heights[j];
                j -= 1;
            }
            let steep = geom::diff(&slices[i], &geom::offset_round(&slices[j], rise / tan));
            // That test sees only the outer edge of the slope: this layer's strip starts one
            // layer's reach further in, so the steep part reaches in by as much.
            let steep = geom::offset_round(&geom::opening(&steep, 0.1), heights[i] / tan);
            // A layer's new strip is thin on a slope; widen it a hair so rounding in the
            // outlines leaves no seam between one layer's strip and the next.
            let band = geom::offset_round(&new, 0.02);
            geom::remove_small(&geom::inter(&geom::inter(&band, &steep), &slices[i]), 0.01)
        })
        .collect()
}

/// The parallel groundwork for supports: what overhangs and what the model
/// occupies, layer by layer. Done on its own so the slow step-by-step part that
/// follows can run beside other work.
pub struct Prepared {
    kind: SupportKind,
    over: Vec<Region>,
    clear: Vec<Region>,
    /// Where tree branches may not go on each layer: the model with its gap, and
    /// with "on build plate only" also everything above any part of the model.
    clear_idx: Vec<EdgeIndex>,
    /// With "on build plate only", the model's shadow on each layer (tree supports).
    shadow: Vec<Region>,
}

/// Where the user painted support enforcers and blockers, layer by layer.
#[derive(Clone, Default)]
pub struct Painted {
    pub enforce: Vec<Region>,
    pub block: Vec<Region>,
}

impl Painted {
    pub fn any_enforcer(&self) -> bool {
        self.enforce.iter().any(|r| !r.is_empty())
    }
}

pub fn prepare(slices: &[Region], heights: &[f64], p: &FdmProcess, painted: &Painted) -> Prepared {
    // Enforcers make supports where painted even when supports are off. A support plugin
    // builds its own (`plan.rs` adds them), so here it is as good as off.
    let kind = match p.support {
        SupportKind::None | SupportKind::Plugin if painted.any_enforcer() => SupportKind::Normal,
        SupportKind::Plugin => SupportKind::None,
        k => k,
    };
    let auto = !matches!(p.support, SupportKind::None | SupportKind::Plugin);
    if kind == SupportKind::None {
        return Prepared { kind, over: Vec::new(), clear: Vec::new(), clear_idx: Vec::new(), shadow: Vec::new() };
    }
    let mut over = if auto { overhangs(slices, heights, p.support_angle as f64) } else { vec![Vec::new(); slices.len()] };
    over.par_iter_mut().enumerate().for_each(|(i, o)| {
        if let Some(b) = painted.block.get(i).filter(|b| !b.is_empty()) {
            *o = geom::diff(o, b);
        }
        if let Some(e) = painted.enforce.get(i).filter(|e| !e.is_empty()) {
            let forced = geom::inter(e, &slices[i]);
            *o = geom::union2(o, &geom::remove_small(&geom::opening(&forced, 0.1), 0.05));
        }
    });
    let branches = matches!(kind, SupportKind::Tree | SupportKind::Organic);
    let gap = if branches { p.support_xy_gap as f64 + 0.2 } else { p.support_xy_gap as f64 };
    let mut clear = clearance(slices, gap);
    // Nothing is supported inside a blocker, however far down it reaches.
    clear.par_iter_mut().enumerate().for_each(|(i, c)| {
        if let Some(b) = painted.block.get(i).filter(|b| !b.is_empty()) {
            *c = geom::union2(c, b);
        }
    });
    // On the plate only, a branch may not stand on the model, so it keeps out of
    // the model's whole shadow: everything at or below the layer.
    let shadow = if branches && p.support_plate_only { shadows(&clear) } else { Vec::new() };
    let clear_idx = if !branches {
        Vec::new()
    } else if !shadow.is_empty() {
        shadow.par_iter().map(EdgeIndex::new).collect()
    } else {
        clear.par_iter().map(EdgeIndex::new).collect()
    };
    Prepared { kind, over, clear, clear_idx, shadow }
}

/// Supports from the groundwork `prepare` made.
pub fn generate_from(prep: Prepared, slices: &[Region], heights: &[f64], p: &FdmProcess) -> Vec<SupportLayer> {
    match prep.kind {
        SupportKind::None | SupportKind::Plugin => vec![SupportLayer::default(); slices.len()],
        SupportKind::Normal => block_supports(prep, slices, p),
        SupportKind::Tree => tree_supports(prep, slices.len(), heights, p),
        SupportKind::Organic => organic_supports(prep, heights, p),
    }
}

/// Organic trees: round branches from `organic::grow`, made into support layers.
fn organic_supports(prep: Prepared, heights: &[f64], p: &FdmProcess) -> Vec<SupportLayer> {
    let gap = p.support_z_gap as usize;
    let shape = super::organic::Shape {
        tip: (p.organic_tip as f64 * 0.5).max(0.2),
        branch: (p.organic_diameter as f64 * 0.5).max(p.organic_tip as f64 * 0.5).max(0.3),
        lean: (p.organic_angle as f64).clamp(5.0, 75.0).to_radians().tan(),
        room: 0.1,
        spacing: (p.support_spacing as f64 * 1.6).max(2.0),
    };
    let circles = super::organic::grow(&prep.over, &prep.clear_idx, heights, gap, shape, p.support_plate_only);
    bodies(&circles, &prep, gap, p.support_interface_layers as usize, 32)
}

/// Support layers from round branches: each layer's circles joined, kept off the model,
/// with interface under what they hold up.
fn bodies(circles: &[Vec<(DVec2, f64)>], prep: &Prepared, gap: usize, iface_count: usize, sides: usize) -> Vec<SupportLayer> {
    let (over, clear, shadow) = (&prep.over, &prep.clear, &prep.shadow);
    (0..circles.len())
        .into_par_iter()
        .map(|i| {
            if circles[i].is_empty() {
                return SupportLayer::default();
            }
            let round: Region = circles[i].iter().map(|(p, r)| geom::circle(*p, *r, sides)).collect();
            let mut u = geom::union(&round);
            // Spread the footing on the first layer so trunks stay put.
            if i == 0 {
                u = geom::offset_round(&u, 1.2);
            }
            let body = geom::diff(&u, shadow.get(i).unwrap_or(&clear[i]));
            let body = off_the_model_below(&geom::remove_small(&body, 0.2), clear, i, gap);
            let mut interface: Region = Vec::new();
            for j in 0..iface_count {
                if let Some(o) = over.get(i + gap + 1 + j) {
                    if !o.is_empty() {
                        interface = geom::union2(&interface, o);
                    }
                }
            }
            let interface = geom::inter(&body, &geom::offset_round(&interface, 0.8));
            SupportLayer { body: geom::diff(&body, &interface), interface }
        })
        .collect()
}

fn clearance(slices: &[Region], xy: f64) -> Vec<Region> {
    slices
        .par_iter()
        .map(|s| geom::offset_round(s, xy))
        .collect()
}

/// Everything the regions cover at or below each layer.
fn shadows(regions: &[Region]) -> Vec<Region> {
    let mut out = Vec::with_capacity(regions.len());
    let mut acc: Region = Vec::new();
    for r in regions {
        if !r.is_empty() {
            acc = geom::simplify_region(&geom::union2(&acc, r), SUPPORT_TOLERANCE_MM);
        }
        out.push(acc.clone());
    }
    out
}

/// Support resting on the model keeps the same gap below it as above, so it
/// comes off the surface it stands on instead of fusing to it.
fn off_the_model_below(body: &Region, clear: &[Region], i: usize, gap: usize) -> Region {
    if gap == 0 || body.is_empty() {
        return body.clone();
    }
    let Some((lo, hi)) = geom::bbox(body) else {
        return body.clone();
    };
    let pad = DVec2::splat(1.0);
    let mut under: Region = Vec::new();
    for c in &clear[i.saturating_sub(gap)..i] {
        under.extend(geom::crop(c, lo - pad, hi + pad));
    }
    if under.is_empty() {
        return body.clone();
    }
    geom::remove_small(&geom::diff(body, &under), 0.2)
}

/// Everything the model occupies at or below each layer.
fn occupied_below(slices: &[Region]) -> Vec<Region> {
    let mut out = Vec::with_capacity(slices.len());
    let mut acc: Region = Vec::new();
    for s in slices {
        acc = geom::union2(&acc, s);
        out.push(acc.clone());
    }
    out
}

/// Support outlines are rough by nature; 20 microns is far below anything visible.
const SUPPORT_TOLERANCE_MM: f64 = 0.02;

fn block_supports(prep: Prepared, slices: &[Region], p: &FdmProcess) -> Vec<SupportLayer> {
    let n = slices.len();
    let Prepared { over, clear, .. } = prep;
    let gap = p.support_z_gap as usize;
    let below = if p.support_plate_only {
        occupied_below(slices)
    } else {
        Vec::new()
    };
    let mut body: Vec<Region> = vec![Vec::new(); n];

    // Supports from overhangs that never touch each other, on any layer, can't
    // affect one another on the way down, so each such group is worked out on
    // its own thread.
    struct Seed {
        layer: usize,
        region: Region,
        lo: DVec2,
        hi: DVec2,
    }
    let mut seeds: Vec<Seed> = (0..n)
        .into_par_iter()
        .flat_map_iter(|k| {
            // Overhangs at layer k start support at layer k - gap - 1.
            let grown = if over[k].is_empty() || k < gap + 1 { Vec::new() } else { geom::offset_round(&over[k], 0.6) };
            geom::islands(&grown)
                .into_iter()
                .filter_map(|isl| {
                    let region = isl.region();
                    let (lo, hi) = geom::bbox(&region)?;
                    Some(Seed { layer: k - gap - 1, region, lo, hi })
                })
                .collect::<Vec<_>>()
        })
        .collect();
    // Union-find over seeds that overlap.
    seeds.sort_by(|a, b| a.lo.x.total_cmp(&b.lo.x));
    let mut parent: Vec<usize> = (0..seeds.len()).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    for a in 0..seeds.len() {
        for b in a + 1..seeds.len() {
            if seeds[b].lo.x > seeds[a].hi.x {
                break;
            }
            if seeds[b].lo.y > seeds[a].hi.y || seeds[b].hi.y < seeds[a].lo.y {
                continue;
            }
            let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
            if ra != rb && !geom::inter(&seeds[a].region, &seeds[b].region).is_empty() {
                parent[ra] = rb;
            }
        }
    }
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut slot = vec![usize::MAX; seeds.len()];
    for k in 0..seeds.len() {
        let r = find(&mut parent, k);
        if slot[r] == usize::MAX {
            slot[r] = groups.len();
            groups.push(Vec::new());
        }
        groups[slot[r]].push(k);
    }
    let per_group: Vec<Vec<(usize, Region)>> = groups
        .par_iter()
        .map(|members| {
            let top = members.iter().map(|&m| seeds[m].layer).max().unwrap_or(0);
            let mut added: Vec<Region> = vec![Vec::new(); top + 1];
            for &m in members {
                let l = seeds[m].layer;
                added[l] = geom::union2(&added[l], &seeds[m].region);
            }
            let mut out: Vec<(usize, Region)> = Vec::new();
            let mut acc: Region = Vec::new();
            for i in (0..=top).rev() {
                if !added[i].is_empty() {
                    acc = geom::union2(&acc, &added[i]);
                }
                if acc.is_empty() {
                    continue;
                }
                // Separate pieces don't affect each other here, so a big group
                // spreads them over threads, each looking only at the model and
                // plate next to it.
                // What goes on down (`carried`) is only kept off the model; what prints here
                // is also rid of slivers too thin to print. Under a slope each layer adds only
                // a thin ring, and the rings must add up on the way down into the column that
                // holds the slope, so the slivers stay in what is carried.
                let shape = |piece: Region| -> (Region, Region) {
                    let (lo, hi) = geom::bbox(&piece).unwrap_or((DVec2::ZERO, DVec2::ZERO));
                    let pad = DVec2::splat(1.0);
                    let keep_off = |r: &Region| -> Region {
                        let mut r = geom::diff(r, &geom::crop(&clear[i], lo - pad, hi + pad));
                        if p.support_plate_only {
                            r = geom::diff(&r, &geom::crop(&below[i], lo - pad, hi + pad));
                        }
                        r
                    };
                    let mut carried = geom::remove_small(&geom::simplify_region(&keep_off(&piece), SUPPORT_TOLERANCE_MM), 0.01);
                    if p.support_style == SupportStyle::Grid && !carried.is_empty() {
                        // A rectangle around each patch, still kept off the model.
                        let boxes: Region = geom::islands(&geom::opening(&carried, 0.2))
                            .iter()
                            .filter_map(|isl| geom::bbox(&isl.region()))
                            .map(|(a, b)| geom::rect(a, b))
                            .collect();
                        carried = geom::union2(&carried, &keep_off(&geom::union(&boxes)));
                    }
                    // Rounded offsets leave a lot of points; supports don't need them, and
                    // every later layer's work grows with them.
                    let carried = geom::simplify_region(&carried, SUPPORT_TOLERANCE_MM);
                    let printed = geom::remove_small(&geom::opening(&carried, 0.2), 0.5);
                    (carried, printed)
                };
                let (carried, here): (Region, Region) = if members.len() > 40 {
                    let pieces = geom::islands(&acc);
                    let parts: Vec<(Region, Region)> = pieces.par_iter().map(|isl| shape(isl.region())).collect();
                    parts.into_iter().fold((Vec::new(), Vec::new()), |(mut c, mut h), (pc, ph)| {
                        c.extend(pc);
                        h.extend(ph);
                        (c, h)
                    })
                } else {
                    shape(acc.clone())
                };
                acc = carried;
                out.push((i, here));
            }
            out
        })
        .collect();
    for g in per_group {
        for (i, r) in g {
            body[i].extend(r);
        }
    }
    // The last few layers under the model become a dense interface.
    let iface_count = p.support_interface_layers as usize;
    let mut out: Vec<SupportLayer> = (0..n)
        .into_par_iter()
        .map(|i| {
            let body = off_the_model_below(&body[i], &clear, i, gap);
            if body.is_empty() {
                return SupportLayer::default();
            }
            let mut interface: Region = Vec::new();
            for j in 0..iface_count {
                if let Some(o) = over.get(i + gap + 1 + j) {
                    if !o.is_empty() {
                        interface = geom::union2(&interface, &geom::offset_round(o, 0.6));
                    }
                }
            }
            let interface = geom::inter(&body, &interface);
            SupportLayer {
                body: geom::diff(&body, &interface),
                interface,
            }
        })
        .collect();
    out.truncate(n);
    out
}

#[derive(Clone, Copy)]
struct Node {
    p: DVec2,
    radius: f64,
    weight: u32,
    /// The branch this node belongs to. Branches that meet share one group.
    group: u32,
}

/// Which branches have joined, and which ended on the model.
#[derive(Default)]
struct Groups {
    parent: Vec<u32>,
    landed: Vec<bool>,
}

impl Groups {
    fn add(&mut self) -> u32 {
        self.parent.push(self.parent.len() as u32);
        self.landed.push(false);
        self.parent.len() as u32 - 1
    }
    fn find(&mut self, mut g: u32) -> u32 {
        while self.parent[g as usize] != g {
            let up = self.parent[self.parent[g as usize] as usize];
            self.parent[g as usize] = up;
            g = up;
        }
        g
    }
    fn join(&mut self, a: u32, b: u32) -> u32 {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            self.parent[a as usize] = b;
            self.landed[b as usize] |= self.landed[a as usize];
        }
        b
    }
}

/// Branches grow from the overhang tips down to the bed, merging as they go.
fn tree_supports(prep: Prepared, n: usize, heights: &[f64], p: &FdmProcess) -> Vec<SupportLayer> {
    let Prepared { over, clear, clear_idx, shadow, .. } = prep;
    let gap = p.support_z_gap as usize;
    let spacing = (p.support_spacing as f64 * 1.6).max(2.0);
    let tip = p.tree_tip_radius as f64;
    let tan_branch = (p.tree_branch_angle as f64).to_radians().tan();
    let mut nodes: Vec<Node> = Vec::new();
    let mut layers: Vec<Vec<Node>> = vec![Vec::new(); n];
    let mut groups = Groups::default();

    for i in (0..n).rev() {
        // New tips below every overhang.
        if let Some(o) = over.get(i + gap + 1) {
            if !o.is_empty() {
                let mut seeded = false;
                for isl in geom::islands(o) {
                    let reg = isl.region();
                    let lines = geom::hatch(&reg, 0.0, spacing, 0.0);
                    let before = nodes.len();
                    for (a, b) in lines {
                        let len = a.distance(b);
                        let count = (len / spacing).ceil().max(1.0) as usize;
                        for k in 0..count {
                            let t = (k as f64 + 0.5) / count as f64;
                            nodes.push(Node {
                                p: a.lerp(b, t),
                                radius: tip,
                                weight: 1,
                                group: groups.add(),
                            });
                        }
                    }
                    if nodes.len() == before {
                        // A tiny island still needs one tip.
                        if let Some((mn, mx)) = geom::bbox(&reg) {
                            nodes.push(Node {
                                p: (mn + mx) * 0.5,
                                radius: tip,
                                weight: 1,
                                group: groups.add(),
                            });
                        }
                    }
                    seeded = true;
                }
                let _ = seeded;
            }
        }
        if nodes.is_empty() {
            continue;
        }
        let reach = heights[i] * tan_branch.max(0.1);
        // Each node drifts toward its nearest neighbour so branches join.
        let snapshot = nodes.clone();
        let cell = (spacing * 2.5).max(4.0);
        let mut grid: ahash::AHashMap<(i32, i32), Vec<u32>> = ahash::AHashMap::with_capacity(snapshot.len());
        for (k, nd) in snapshot.iter().enumerate() {
            let key = ((nd.p.x / cell).floor() as i32, (nd.p.y / cell).floor() as i32);
            grid.entry(key).or_default().push(k as u32);
        }
        for (k, nd) in nodes.iter_mut().enumerate() {
            let key = ((nd.p.x / cell).floor() as i32, (nd.p.y / cell).floor() as i32);
            let mut best: Option<DVec2> = None;
            let mut bd = f64::MAX;
            for dx in -1..=1 {
                for dy in -1..=1 {
                    if let Some(list) = grid.get(&(key.0 + dx, key.1 + dy)) {
                        for &o in list {
                            if o as usize == k {
                                continue;
                            }
                            let d = snapshot[o as usize].p.distance_squared(nd.p);
                            if d < bd {
                                bd = d;
                                best = Some(snapshot[o as usize].p);
                            }
                        }
                    }
                }
            }
            if let Some(t) = best {
                let dir = t - nd.p;
                let len = dir.length();
                if len > 1e-6 {
                    nd.p += dir / len * reach.min(len);
                }
            }
        }
        // Dodge the model.
        let idx = &clear_idx[i];
        nodes.retain_mut(|nd| {
            if idx.is_empty() || !idx.inside(nd.p) {
                return true;
            }
            match idx.nearest_boundary(nd.p) {
                Some(q) => {
                    let move_to = q + (q - nd.p).normalize_or_zero() * (nd.radius * 0.5 + 0.1);
                    if q.distance(nd.p) <= reach * 3.0 + nd.radius && !idx.inside(move_to) {
                        nd.p = move_to;
                        true
                    } else {
                        // Landed on the model: the branch stops here.
                        let g = groups.find(nd.group);
                        groups.landed[g as usize] = true;
                        false
                    }
                }
                None => true,
            }
        });
        // Merge branches that came together.
        let mut merged: Vec<Node> = Vec::with_capacity(nodes.len());
        let mut grid2: ahash::AHashMap<(i32, i32), Vec<usize>> = ahash::AHashMap::new();
        let mc = 2.0f64;
        'outer: for nd in nodes.iter() {
            let key = ((nd.p.x / mc).floor() as i32, (nd.p.y / mc).floor() as i32);
            for dx in -1..=1 {
                for dy in -1..=1 {
                    if let Some(list) = grid2.get(&(key.0 + dx, key.1 + dy)) {
                        for &m in list {
                            let other: &mut Node = &mut merged[m];
                            if other.p.distance(nd.p) < (other.radius + nd.radius) * 0.4 + reach {
                                let w = (other.weight + nd.weight) as f64;
                                other.p = (other.p * other.weight as f64 + nd.p * nd.weight as f64) / w;
                                other.weight += nd.weight;
                                other.radius = (tip * (other.weight as f64).sqrt() * 0.75).clamp(tip, 6.0);
                                other.group = groups.join(nd.group, other.group);
                                continue 'outer;
                            }
                        }
                    }
                }
            }
            grid2.entry(key).or_default().push(merged.len());
            merged.push(*nd);
        }
        for nd in merged.iter_mut() {
            // Trunks get a little thicker toward the bed.
            nd.radius = (nd.radius + heights[i] * 0.02).min(8.0);
        }
        nodes = merged;
        layers[i] = nodes.clone();
    }

    // On the plate only: a branch that ended on the model is taken out whole,
    // from its tips down, rather than left standing on the model.
    if p.support_plate_only {
        for layer in layers.iter_mut() {
            layer.retain(|nd| {
                let g = groups.find(nd.group);
                !groups.landed[g as usize]
            });
        }
    }

    let circles: Vec<Vec<(DVec2, f64)>> = layers.iter().map(|l| l.iter().map(|nd| (nd.p, nd.radius)).collect()).collect();
    let prep = Prepared { kind: SupportKind::Tree, over, clear, clear_idx: Vec::new(), shadow };
    let mut out = bodies(&circles, &prep, gap, p.support_interface_layers as usize, 20);
    out.truncate(n);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A post on the left holding a long ledge, and a low block under the far
    /// end of the ledge: supports there must stand on the block.
    fn ledge_over_block() -> (Vec<Region>, Vec<f64>) {
        let rect = |x0: f64, y0: f64, x1: f64, y1: f64| geom::rect(DVec2::new(x0, y0), DVec2::new(x1, y1));
        let mut slices = Vec::new();
        for i in 0..60 {
            let mut r: Region = vec![rect(0.0, 0.0, 6.0, 10.0)];
            if i < 15 {
                r.push(rect(24.0, 0.0, 34.0, 10.0));
            }
            if (40..45).contains(&i) {
                r.push(rect(0.0, 0.0, 34.0, 10.0));
            }
            slices.push(geom::union(&r));
        }
        (slices, vec![0.2; 60])
    }

    fn block_footprint() -> Region {
        vec![geom::rect(DVec2::new(24.0, 0.0), DVec2::new(34.0, 10.0))]
    }

    fn run(kind: SupportKind, plate_only: bool) -> Vec<SupportLayer> {
        let (slices, heights) = ledge_over_block();
        let p = FdmProcess { support: kind, support_plate_only: plate_only, ..FdmProcess::default() };
        let prep = prepare(&slices, &heights, &p, &Painted::default());
        generate_from(prep, &slices, &heights, &p)
    }

    fn area(l: &SupportLayer) -> f64 {
        geom::region_area(&l.body) + geom::region_area(&l.interface)
    }

    fn over_block(l: &SupportLayer) -> f64 {
        let all: Region = l.body.iter().chain(l.interface.iter()).cloned().collect();
        geom::region_area(&geom::inter(&geom::union(&all), &block_footprint()))
    }

    /// A round post widening into a cone, its side at `slope` degrees from flat: the slices
    /// and the ring that sticks out past the post.
    fn cone(slope: f64, h: f64) -> (Vec<Region>, Vec<f64>, Region) {
        let (post, top, grow) = (2.0, 10.0, 1.0 / slope.to_radians().tan());
        let n = (14.0 / h).round() as usize;
        let mut slices = Vec::new();
        let mut r_max: f64 = post;
        for i in 0..n {
            let z = (i as f64 + 1.0) * h;
            let r = if z < 4.0 { post } else { (post + (z - 4.0) * grow).min(top) };
            r_max = r_max.max(r);
            slices.push(vec![geom::circle(DVec2::ZERO, r, 96)]);
        }
        let ring = geom::diff(&vec![geom::circle(DVec2::ZERO, r_max, 96)], &vec![geom::circle(DVec2::ZERO, post, 96)]);
        (slices, vec![h; n], ring)
    }

    fn flagged(over: &[Region]) -> Region {
        geom::union(&over.iter().flatten().cloned().collect::<Region>())
    }

    #[test]
    fn gentle_slopes_count_as_overhangs_at_any_layer_height() {
        for h in [0.08, 0.12, 0.2, 0.3] {
            for slope in [10.0, 20.0, 28.0] {
                let (slices, heights, ring) = cone(slope, h);
                let over = overhangs(&slices, &heights, 35.0);
                let seen = geom::region_area(&geom::inter(&flagged(&over), &ring)) / geom::region_area(&ring);
                // Close to the support angle a little of the slope may be left to print on its own.
                let want = if slope < 25.0 { 0.9 } else { 0.8 };
                assert!(seen > want, "{slope}° slope at {h} mm layers: only {:.0}% of the underside found", seen * 100.0);
            }
        }
    }

    #[test]
    fn steep_sides_need_no_support() {
        for h in [0.08, 0.2] {
            let (slices, heights, ring) = cone(50.0, h);
            let over = overhangs(&slices, &heights, 35.0);
            let seen = geom::region_area(&geom::inter(&flagged(&over), &ring)) / geom::region_area(&ring);
            assert!(seen < 0.05, "a 50° side at {h} mm: {:.0}% flagged", seen * 100.0);
        }
    }

    #[test]
    fn a_flat_overhang_is_found_on_its_first_layer_only() {
        // Looking further down must not flag the ledge again on the layers above its bottom,
        // or the support would grow into the gap under it.
        let (slices, heights) = ledge_over_block();
        let over = overhangs(&slices, &heights, 35.0);
        assert!(geom::region_area(&over[40]) > 100.0, "the ledge's underside: {}", geom::region_area(&over[40]));
        for i in 41..45 {
            assert!(geom::region_area(&over[i]) < 0.5, "layer {i}: {}", geom::region_area(&over[i]));
        }
    }

    /// A ball on a thin post: a curved underside all round.
    fn ball(h: f64) -> Vec<Region> {
        let (r, cz) = (8.0, 12.0);
        let n = (20.0 / h).round() as usize;
        (0..n)
            .map(|i| {
                let z = (i as f64 + 0.5) * h;
                let mut s: Region = Vec::new();
                if z < cz {
                    s.push(geom::circle(DVec2::ZERO, 1.5, 48));
                }
                let d = (r * r - (z - cz) * (z - cz)).max(0.0).sqrt();
                if d > 0.05 {
                    s.push(geom::circle(DVec2::ZERO, d, 96));
                }
                geom::union(&s)
            })
            .collect()
    }

    #[test]
    fn grid_support_holds_a_curved_underside_and_never_starts_in_the_air() {
        for style in [SupportStyle::Snug, SupportStyle::Grid] {
            for h in [0.08, 0.2] {
                let slices = ball(h);
                let heights = vec![h; slices.len()];
                let p = FdmProcess { support: SupportKind::Normal, support_style: style, ..FdmProcess::default() };
                let prep = prepare(&slices, &heights, &p, &Painted::default());
                let s = generate_from(prep, &slices, &heights, &p);
                let all = |l: &SupportLayer| geom::union(&l.body.iter().chain(l.interface.iter()).cloned().collect::<Region>());
                // The ball's flat bottom (up to the 35° line, r = 8 sin 35° = 4.6) has support
                // under it, round the post.
                let under = geom::diff(&vec![geom::circle(DVec2::ZERO, 4.0, 96)], &vec![geom::circle(DVec2::ZERO, 2.5, 48)]);
                let low = (2.0 / h) as usize;
                let held = geom::region_area(&geom::inter(&all(&s[low]), &under)) / geom::region_area(&under);
                assert!(held > 0.8, "{style:?} at {h} mm: {:.0}% under the ball", held * 100.0);
                // Each layer of support stands on support or on the model.
                for i in 1..s.len() {
                    let below = geom::offset_round(&geom::union2(&all(&s[i - 1]), &slices[i - 1]), 0.3);
                    let loose = geom::region_area(&geom::diff(&all(&s[i]), &below));
                    assert!(loose < 0.5, "{style:?} at {h} mm, layer {i}: {loose:.2} mm² of support over nothing");
                }
            }
        }
    }

    #[test]
    fn support_on_the_model_keeps_a_gap_above_it() {
        for kind in [SupportKind::Normal, SupportKind::Tree, SupportKind::Organic] {
            let s = run(kind, false);
            // The block's top layer is 14; the default gap is one layer.
            assert!(over_block(&s[15]) < 0.01, "{kind:?}: support fused to the block's top: {}", over_block(&s[15]));
            // Further up the support stands over the block again.
            let above: f64 = (17..38).map(|i| over_block(&s[i])).sum();
            assert!(above > 1.0, "{kind:?}: support reaches down onto the block ({above})");
            // And under the free part of the ledge it goes down to the plate.
            assert!(area(&s[0]) > 1.0, "{kind:?}: nothing on the plate");
        }
    }

    #[test]
    fn tree_on_the_plate_only_never_stands_on_the_model() {
        for kind in [SupportKind::Tree, SupportKind::Organic] {
            plate_only_check(kind);
        }
    }

    fn plate_only_check(kind: SupportKind) {
        let s = run(kind, true);
        for (i, l) in s.iter().enumerate().skip(15) {
            assert!(over_block(l) < 0.01, "layer {i}: a branch stands above the block ({})", over_block(l));
        }
        // The free span between post and block still gets support from the plate.
        let free = vec![geom::rect(DVec2::new(8.0, 0.0), DVec2::new(22.0, 10.0))];
        let held = |i: usize| {
            let all: Region = s[i].body.iter().chain(s[i].interface.iter()).cloned().collect();
            geom::region_area(&geom::inter(&geom::union(&all), &free))
        };
        assert!(held(38) > 1.0 && held(0) > 0.5, "{} at the top, {} on the plate", held(38), held(0));
        // Every branch that has a layer reaches the plate: no support floats.
        for i in 1..s.len() {
            if area(&s[i]) > 0.0 {
                assert!(area(&s[i - 1]) > 0.0 || i >= 39, "layer {i} has support with nothing under it");
            }
        }
    }

    #[test]
    fn organic_branches_go_round_the_model_instead_of_through_it() {
        let (slices, heights) = ledge_over_block();
        let p = FdmProcess { support: SupportKind::Organic, ..FdmProcess::default() };
        let prep = prepare(&slices, &heights, &p, &Painted::default());
        let shape = super::super::organic::Shape { tip: 0.4, branch: 1.5, lean: 40f64.to_radians().tan(), room: 0.1, spacing: 4.0 };
        let circles = super::super::organic::grow(&prep.over, &prep.clear_idx, &heights, 1, shape, false);
        let (mut all, mut cut) = (0.0, 0.0);
        for (i, layer) in circles.iter().enumerate() {
            let round: Region = layer.iter().map(|(c, r)| geom::circle(*c, *r, 32)).collect();
            let round = geom::union(&round);
            all += geom::region_area(&round);
            cut += geom::region_area(&geom::inter(&round, &prep.clear[i]));
        }
        assert!(all > 10.0);
        // Branches keep their room; only a sliver where a tip meets the model is cut off.
        assert!(cut < all * 0.03, "{cut} of {all} would be inside the model");
    }

    #[test]
    fn organic_puts_a_tip_under_every_overhang_and_uses_less_than_grid() {
        let s = run(SupportKind::Organic, false);
        let (slices, heights) = ledge_over_block();
        let p = FdmProcess::default();
        let over = overhangs(&slices, &heights, p.support_angle as f64);
        let gap = p.support_z_gap as usize;
        for (i, o) in over.iter().enumerate().skip(gap + 1) {
            for isl in geom::islands(o) {
                let l = &s[i - gap - 1];
                let all: Region = l.body.iter().chain(l.interface.iter()).cloned().collect();
                let under = geom::region_area(&geom::inter(&geom::union(&all), &geom::offset(&isl.region(), 0.5)));
                assert!(under > 0.0, "nothing under the overhang on layer {i}");
            }
        }
        let total = |s: &[SupportLayer]| s.iter().map(area).sum::<f64>();
        let grid = run(SupportKind::Normal, false);
        assert!(total(&s) < total(&grid) * 0.7, "organic {} against grid {}", total(&s), total(&grid));
    }
}
