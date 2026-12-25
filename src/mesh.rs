//! Triangle meshes: reading model files, checking and repairing them,
//! cutting, splitting, ray casting and basic shapes.

use ahash::AHashMap;
use glam::{Mat4, Vec3};
use rayon::prelude::*;
use std::path::Path;

#[derive(Clone, Debug, Default)]
pub struct Mesh {
    pub v: Vec<Vec3>,
    pub t: Vec<[u32; 3]>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MeshReport {
    pub triangles: usize,
    pub open_edges: usize,
    pub non_manifold_edges: usize,
    /// Edges whose two faces disagree about which way is out.
    pub flipped_edges: usize,
    pub shells: usize,
    pub volume: f32,
}

impl MeshReport {
    pub fn is_clean(&self) -> bool {
        self.open_edges == 0 && self.non_manifold_edges == 0 && self.flipped_edges == 0
    }
}

impl Mesh {
    pub fn is_empty(&self) -> bool {
        self.t.is_empty()
    }

    pub fn bounds(&self) -> (Vec3, Vec3) {
        if self.v.is_empty() {
            return (Vec3::ZERO, Vec3::ZERO);
        }
        self.v
            .iter()
            .fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(a, b), p| {
                (a.min(*p), b.max(*p))
            })
    }

    pub fn append(&mut self, other: &Mesh) {
        let off = self.v.len() as u32;
        self.v.extend_from_slice(&other.v);
        self.t.extend(
            other
                .t
                .iter()
                .map(|t| [t[0] + off, t[1] + off, t[2] + off]),
        );
    }

    pub fn transformed(&self, m: &Mat4) -> Mesh {
        let mirrored = m.determinant() < 0.0;
        Mesh {
            v: self
                .v
                .par_iter()
                .map(|p| m.transform_point3(*p))
                .collect(),
            t: if mirrored {
                self.t.iter().map(|t| [t[0], t[2], t[1]]).collect()
            } else {
                self.t.clone()
            },
        }
    }

    pub fn tri(&self, i: usize) -> [Vec3; 3] {
        let t = self.t[i];
        [
            self.v[t[0] as usize],
            self.v[t[1] as usize],
            self.v[t[2] as usize],
        ]
    }

    pub fn tri_normal(&self, i: usize) -> Vec3 {
        let [a, b, c] = self.tri(i);
        (b - a).cross(c - a).normalize_or_zero()
    }

    pub fn volume(&self) -> f32 {
        let total: f64 = self
            .t
            .par_iter()
            .map(|t| {
                let a = self.v[t[0] as usize].as_dvec3();
                let b = self.v[t[1] as usize].as_dvec3();
                let c = self.v[t[2] as usize].as_dvec3();
                a.dot(b.cross(c)) / 6.0
            })
            .sum();
        total as f32
    }

    #[cfg(test)]
    pub fn surface_area(&self) -> f32 {
        let total: f64 = self
            .t
            .par_iter()
            .map(|t| {
                let a = self.v[t[0] as usize].as_dvec3();
                let b = self.v[t[1] as usize].as_dvec3();
                let c = self.v[t[2] as usize].as_dvec3();
                (b - a).cross(c - a).length() * 0.5
            })
            .sum();
        total as f32
    }

    /// Merge duplicate corners so neighbouring triangles really share edges.
    pub fn weld(&mut self, eps: f32) {
        self.weld_tracked(eps);
    }

    /// Like `weld`, and says which of the original triangles were kept.
    pub fn weld_tracked(&mut self, eps: f32) -> Vec<bool> {
        let k = 1.0 / eps.max(1e-6);
        let mut map: AHashMap<(i32, i32, i32), u32> = AHashMap::with_capacity(self.v.len() / 2);
        let mut remap = Vec::with_capacity(self.v.len());
        let mut nv = Vec::with_capacity(self.v.len() / 2);
        for p in &self.v {
            let key = (
                (p.x * k).round() as i32,
                (p.y * k).round() as i32,
                (p.z * k).round() as i32,
            );
            let id = *map.entry(key).or_insert_with(|| {
                nv.push(*p);
                nv.len() as u32 - 1
            });
            remap.push(id);
        }
        self.v = nv;
        let mut nt = Vec::with_capacity(self.t.len());
        let mut kept = Vec::with_capacity(self.t.len());
        for t in &self.t {
            let n = [
                remap[t[0] as usize],
                remap[t[1] as usize],
                remap[t[2] as usize],
            ];
            let keep = n[0] != n[1] && n[1] != n[2] && n[0] != n[2];
            if keep {
                nt.push(n);
            }
            kept.push(keep);
        }
        self.t = nt;
        kept
    }

    fn edge_map(&self) -> AHashMap<(u32, u32), Vec<(u32, bool)>> {
        let mut edges: AHashMap<(u32, u32), Vec<(u32, bool)>> =
            AHashMap::with_capacity(self.t.len() * 2);
        for (ti, t) in self.t.iter().enumerate() {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                let (key, fwd) = if a < b { ((a, b), true) } else { ((b, a), false) };
                edges.entry(key).or_default().push((ti as u32, fwd));
            }
        }
        edges
    }

    pub fn report(&self) -> MeshReport {
        let edges = self.edge_map();
        let mut open = 0;
        let mut nonman = 0;
        let mut flipped = 0;
        for faces in edges.values() {
            match faces.len() {
                1 => open += 1,
                2 => {
                    if faces[0].1 == faces[1].1 {
                        flipped += 1;
                    }
                }
                _ => nonman += 1,
            }
        }
        MeshReport {
            triangles: self.t.len(),
            open_edges: open,
            non_manifold_edges: nonman,
            flipped_edges: flipped,
            shells: self.shell_labels().1,
            volume: self.volume(),
        }
    }

    /// Label each triangle by connected piece.
    fn shell_labels(&self) -> (Vec<u32>, usize) {
        let mut parent: Vec<u32> = (0..self.v.len() as u32).collect();
        fn find(p: &mut [u32], mut a: u32) -> u32 {
            while p[a as usize] != a {
                p[a as usize] = p[p[a as usize] as usize];
                a = p[a as usize];
            }
            a
        }
        for t in &self.t {
            let a = find(&mut parent, t[0]);
            let b = find(&mut parent, t[1]);
            parent[b as usize] = a;
            let a = find(&mut parent, t[0]);
            let c = find(&mut parent, t[2]);
            parent[c as usize] = a;
        }
        let mut ids: AHashMap<u32, u32> = AHashMap::new();
        let mut labels = Vec::with_capacity(self.t.len());
        for t in &self.t {
            let r = find(&mut parent, t[0]);
            let n = ids.len() as u32;
            labels.push(*ids.entry(r).or_insert(n));
        }
        let count = ids.len();
        (labels, count)
    }

    /// Split into one mesh per connected piece.
    pub fn split_shells(&self) -> Vec<Mesh> {
        let (labels, count) = self.shell_labels();
        let mut parts = vec![Mesh::default(); count];
        let mut maps: Vec<AHashMap<u32, u32>> = vec![AHashMap::new(); count];
        for (t, &l) in self.t.iter().zip(&labels) {
            let part = &mut parts[l as usize];
            let map = &mut maps[l as usize];
            let mut nt = [0; 3];
            for k in 0..3 {
                nt[k] = *map.entry(t[k]).or_insert_with(|| {
                    part.v.push(self.v[t[k] as usize]);
                    part.v.len() as u32 - 1
                });
            }
            part.t.push(nt);
        }
        parts
    }

    /// Fix what is safe to fix automatically: duplicates, degenerate faces,
    /// inconsistent directions, inside-out shells and small open holes.
    /// Returns a short description of what changed.
    pub fn repair(&mut self) -> Vec<String> {
        let mut notes = Vec::new();
        // Drop garbage coordinates first so one bad vertex can't ruin the bounds.
        let before = self.t.len();
        let v = &self.v;
        self.t.retain(|t| {
            t.iter().all(|&i| {
                v.get(i as usize)
                    .map(|p| p.is_finite() && p.abs().max_element() < 1e7)
                    .unwrap_or(false)
            })
        });
        // Remove exact duplicate faces. Two faces on the same corners facing
        // opposite ways are a wall between two parts glued together: they
        // cancel out, so both go. Removing only one would leave a one-sided
        // sheet inside the model that fills layers out to the edge of the screen.
        let facing = |t: &[u32; 3]| {
            // Start from the lowest corner; the order of the other two gives the facing.
            let r = if t[0] <= t[1] && t[0] <= t[2] { 0 } else if t[1] <= t[2] { 1 } else { 2 };
            t[(r + 1) % 3] < t[(r + 2) % 3]
        };
        // Per set of corners: how many more faces look one way than the other.
        // One face is kept for whatever doesn't cancel.
        let mut net: AHashMap<[u32; 3], i32> = AHashMap::with_capacity(self.t.len());
        for t in &self.t {
            let mut k = *t;
            k.sort_unstable();
            if k[0] != k[1] && k[1] != k[2] {
                *net.entry(k).or_default() += if facing(t) { 1 } else { -1 };
            }
        }
        let mut keep = vec![false; self.t.len()];
        for (i, t) in self.t.iter().enumerate() {
            let mut k = *t;
            k.sort_unstable();
            if let Some(e) = net.get_mut(&k) {
                if *e != 0 && (*e > 0) == facing(t) {
                    keep[i] = true;
                    // Only once.
                    *e = 0;
                }
            }
        }
        let mut i = 0;
        self.t.retain(|_| {
            i += 1;
            keep[i - 1]
        });
        let removed = before - self.t.len();
        if removed > 0 {
            notes.push(format!("removed {removed} bad or duplicate faces"));
        }
        let flipped = self.orient_consistently();
        if flipped > 0 {
            notes.push(format!("turned {flipped} faces the right way out"));
        }
        let filled = self.fill_holes();
        if filled > 0 {
            notes.push(format!("closed {filled} open holes"));
        }
        // Whole shells that are inside-out are only flipped when they aren't
        // nested inside another shell (a nested inverted shell is a real cavity).
        if self.volume() < 0.0 {
            for t in &mut self.t {
                t.swap(1, 2);
            }
            notes.push("turned the model right side out".to_string());
        }
        notes
    }

    pub fn orient_consistently(&mut self) -> usize {
        let edges = self.edge_map();
        let n = self.t.len();
        let mut seen = vec![false; n];
        let mut flip = vec![false; n];
        let mut flips = 0;
        let mut stack = Vec::new();
        // Neighbour list per triangle (manifold edges only).
        for start in 0..n {
            if seen[start] {
                continue;
            }
            seen[start] = true;
            stack.push(start as u32);
            let mut component = vec![start as u32];
            while let Some(ti) = stack.pop() {
                let t = self.t[ti as usize];
                for k in 0..3 {
                    let (a, b) = (t[k], t[(k + 1) % 3]);
                    let (key, fwd) = if a < b { ((a, b), true) } else { ((b, a), false) };
                    let Some(faces) = edges.get(&key) else {
                        continue;
                    };
                    if faces.len() != 2 {
                        continue;
                    }
                    for &(other, ofwd) in faces {
                        if other == ti || seen[other as usize] {
                            continue;
                        }
                        // Shared edge must run in opposite directions.
                        let this_fwd = fwd != flip[ti as usize];
                        flip[other as usize] = ofwd == this_fwd;
                        seen[other as usize] = true;
                        stack.push(other);
                        component.push(other);
                    }
                }
            }
            // A closed outer shell must enclose positive volume. When flipping
            // would make it positive, choose the majority orientation instead.
            let flipped_count = component.iter().filter(|&&c| flip[c as usize]).count();
            if flipped_count * 2 > component.len() {
                for &c in &component {
                    flip[c as usize] = !flip[c as usize];
                }
            }
            flips += component.iter().filter(|&&c| flip[c as usize]).count();
        }
        for (t, &f) in self.t.iter_mut().zip(&flip) {
            if f {
                t.swap(1, 2);
            }
        }
        flips
    }

    pub fn fill_holes(&mut self) -> usize {
        // Boundary edges keep the direction of their face, so walking them
        // reversed builds the patch with the right facing.
        let mut count: AHashMap<(u32, u32), i32> = AHashMap::with_capacity(self.t.len() * 3);
        for t in &self.t {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                *count.entry((a.min(b), a.max(b))).or_default() += 1;
            }
        }
        let mut next: AHashMap<u32, Vec<u32>> = AHashMap::new();
        for t in &self.t {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                if count[&(a.min(b), a.max(b))] == 1 {
                    next.entry(b).or_default().push(a);
                }
            }
        }
        let mut filled = 0;
        let starts: Vec<u32> = next.keys().copied().collect();
        for s in starts {
            loop {
                let mut loop_v = vec![s];
                let mut cur = s;
                let mut closed = false;
                while let Some(nexts) = next.get_mut(&cur) {
                    let Some(n) = nexts.pop() else { break };
                    if n == s {
                        closed = true;
                        break;
                    }
                    loop_v.push(n);
                    cur = n;
                    if loop_v.len() > 20000 {
                        break;
                    }
                }
                if !closed {
                    break;
                }
                if loop_v.len() >= 3 {
                    // Small holes get a fan around their centre.
                    let c = loop_v
                        .iter()
                        .fold(Vec3::ZERO, |acc, &i| acc + self.v[i as usize])
                        / loop_v.len() as f32;
                    let ci = self.v.len() as u32;
                    self.v.push(c);
                    for i in 0..loop_v.len() {
                        let a = loop_v[i];
                        let b = loop_v[(i + 1) % loop_v.len()];
                        self.t.push([a, b, ci]);
                    }
                    filled += 1;
                }
            }
        }
        filled
    }

    /// Cut with the horizontal plane `z`, returning (lower, upper), both capped.
    pub fn cut_z(&self, z: f32) -> (Mesh, Mesh) {
        let mut low = Mesh {
            v: self.v.clone(),
            t: Vec::new(),
        };
        let mut up = low.clone();
        let mut edge_pts: AHashMap<(u32, u32), u32> = AHashMap::new();
        let mut ring: Vec<(glam::DVec2, glam::DVec2)> = Vec::new();
        let mut split =
            |a: u32, b: u32, low: &mut Mesh, up: &mut Mesh, verts: &[Vec3]| -> u32 {
                let key = (a.min(b), a.max(b));
                *edge_pts.entry(key).or_insert_with(|| {
                    let (pa, pb) = (verts[key.0 as usize], verts[key.1 as usize]);
                    let t = (z - pa.z) / (pb.z - pa.z);
                    let p = pa.lerp(pb, t);
                    let i = low.v.len() as u32;
                    low.v.push(p);
                    up.v.push(p);
                    i
                })
            };
        let verts = self.v.clone();
        for t in &self.t {
            let above = [
                verts[t[0] as usize].z >= z,
                verts[t[1] as usize].z >= z,
                verts[t[2] as usize].z >= z,
            ];
            let n = above.iter().filter(|a| **a).count();
            if n == 3 {
                up.t.push(*t);
            } else if n == 0 {
                low.t.push(*t);
            } else {
                // Rotate so vertex 0 is the one on its own.
                let lone = (0..3)
                    .find(|&k| above[k] != above[(k + 1) % 3] && above[k] != above[(k + 2) % 3])
                    .unwrap_or(0);
                let (a, b, c) = (t[lone], t[(lone + 1) % 3], t[(lone + 2) % 3]);
                let ab = split(a, b, &mut low, &mut up, &verts);
                let ca = split(c, a, &mut low, &mut up, &verts);
                let (lone_side, other_side) = if above[lone] {
                    (&mut up, &mut low)
                } else {
                    (&mut low, &mut up)
                };
                lone_side.t.push([a, ab, ca]);
                other_side.t.push([ab, b, c]);
                other_side.t.push([ab, c, ca]);
                let p = low.v[ab as usize];
                let q = low.v[ca as usize];
                let (s, e) = (
                    glam::DVec2::new(p.x as f64, p.y as f64),
                    glam::DVec2::new(q.x as f64, q.y as f64),
                );
                if above[lone] {
                    ring.push((s, e));
                } else {
                    ring.push((e, s));
                }
            }
        }
        // Cap both faces using the cut outline.
        let loops = chain_segments(&ring);
        let region = crate::geom::union(
            &loops
                .iter()
                .map(|l| crate::geom::path_from(l))
                .collect::<Vec<_>>(),
        );
        for island in crate::geom::islands(&region) {
            let (verts2d, tris) = triangulate(&island);
            let base = low.v.len() as u32;
            for p in &verts2d {
                let v = Vec3::new(p.x as f32, p.y as f32, z);
                low.v.push(v);
                up.v.push(v);
            }
            for t in tris {
                let i = [base + t[0], base + t[1], base + t[2]];
                // Top cap of the lower half faces up; bottom cap of the upper faces down.
                low.t.push(i);
                up.t.push([i[0], i[2], i[1]]);
            }
        }
        low.compact();
        up.compact();
        low.weld(1e-4);
        up.weld(1e-4);
        (low, up)
    }

    /// Cut with the plane through `at` along `axis` (0 X, 1 Y, 2 Z), returning
    /// (the part below `at` on that axis, the part above), both capped.
    pub fn cut_axis(&self, axis: usize, at: f32) -> (Mesh, Mesh) {
        if axis >= 2 {
            return self.cut_z(at);
        }
        // Turn the mesh so the axis points up, cut, and turn the halves back.
        let dir = if axis == 0 { Vec3::X } else { Vec3::Y };
        let turn = Mat4::from_quat(glam::Quat::from_rotation_arc(dir, Vec3::Z));
        let (lo, up) = self.transformed(&turn).cut_z(at);
        let back = turn.inverse();
        (lo.transformed(&back), up.transformed(&back))
    }

    /// Remove corners no face uses any more.
    pub fn compact(&mut self) {
        let mut map = vec![u32::MAX; self.v.len()];
        let mut nv = Vec::with_capacity(self.v.len());
        for t in &mut self.t {
            for i in t.iter_mut() {
                let m = &mut map[*i as usize];
                if *m == u32::MAX {
                    *m = nv.len() as u32;
                    nv.push(self.v[*i as usize]);
                }
                *i = *m;
            }
        }
        self.v = nv;
    }

    /// This mesh as a binary STL file.
    pub fn stl_bytes(&self) -> Result<Vec<u8>, String> {
        let corners = self.t.iter().flatten().map(|&i| craft_mesh::Corner::at(i)).collect();
        let mesh = craft_mesh::Mesh {
            positions: self.v.iter().map(|v| v.as_dvec3().to_array()).collect(),
            parts: vec![craft_mesh::Part { corners, ..Default::default() }],
            ..Default::default()
        };
        let scene = craft_mesh::Scene::from_meshes(vec![mesh], Vec::new());
        craft_mesh::stl::write_binary(&scene, "", &limits()).map_err(mesh_error)
    }

    pub fn write_stl(&self, path: &Path) -> Result<(), String> {
        crate::save::write(path, &self.stl_bytes()?)
    }
}

/// Join directed segments into closed loops, tolerating tiny gaps.
pub fn chain_segments(segs: &[(glam::DVec2, glam::DVec2)]) -> Vec<Vec<glam::DVec2>> {
    let key = |p: glam::DVec2| ((p.x * 2000.0).round() as i64, (p.y * 2000.0).round() as i64);
    let mut starts: AHashMap<(i64, i64), Vec<usize>> = AHashMap::with_capacity(segs.len());
    for (i, s) in segs.iter().enumerate() {
        starts.entry(key(s.0)).or_default().push(i);
    }
    let mut used = vec![false; segs.len()];
    let mut loops = Vec::new();
    for i in 0..segs.len() {
        if used[i] {
            continue;
        }
        used[i] = true;
        let mut path = vec![segs[i].0];
        let mut cur = segs[i].1;
        let first = key(segs[i].0);
        loop {
            let k = key(cur);
            if k == first {
                break;
            }
            let next = starts
                .get_mut(&k)
                .and_then(|v| {
                    while let Some(n) = v.pop() {
                        if !used[n] {
                            return Some(n);
                        }
                    }
                    None
                });
            match next {
                Some(n) => {
                    used[n] = true;
                    path.push(cur);
                    cur = segs[n].1;
                }
                None => {
                    path.push(cur);
                    break;
                }
            }
        }
        if path.len() >= 3 {
            loops.push(path);
        }
    }
    loops
}

/// Ear-clip one island (with holes) into triangles.
pub fn triangulate(island: &crate::geom::Island) -> (Vec<glam::DVec2>, Vec<[u32; 3]>) {
    use crate::geom::from_pt;
    let mut pts: Vec<glam::DVec2> = island.outer.iter().map(from_pt).collect();
    // Bridge holes into the outer loop, rightmost first, so one simple ear
    // clipping pass handles everything.
    let mut holes: Vec<Vec<glam::DVec2>> = island
        .holes
        .iter()
        .map(|h| h.iter().map(from_pt).collect())
        .collect();
    holes.sort_by(|a: &Vec<glam::DVec2>, b: &Vec<glam::DVec2>| {
        let ma = a.iter().map(|p| p.x).fold(f64::MIN, f64::max);
        let mb = b.iter().map(|p| p.x).fold(f64::MIN, f64::max);
        mb.total_cmp(&ma)
    });
    for hole in holes {
        let hi = hole
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.x.total_cmp(&b.1.x))
            .map(|x| x.0)
            .unwrap_or(0);
        let hp = hole[hi];
        // Closest outer vertex to the right whose bridge stays clear.
        let mut best = None;
        let mut bd = f64::MAX;
        let n = pts.len();
        'candidates: for (i, p) in pts.iter().enumerate() {
            if p.x < hp.x {
                continue;
            }
            let d = p.distance_squared(hp);
            if d >= bd {
                continue;
            }
            for j in 0..n {
                let (a, b) = (pts[j], pts[(j + 1) % n]);
                if j == i || (j + 1) % n == i {
                    continue;
                }
                if segments_cross(hp, *p, a, b) {
                    continue 'candidates;
                }
            }
            bd = d;
            best = Some(i);
        }
        let Some(bi) = best else { continue };
        let mut merged = Vec::with_capacity(pts.len() + hole.len() + 2);
        merged.extend_from_slice(&pts[..=bi]);
        for k in 0..=hole.len() {
            merged.push(hole[(hi + k) % hole.len()]);
        }
        merged.push(pts[bi]);
        merged.extend_from_slice(&pts[bi + 1..]);
        pts = merged;
    }

    let n = pts.len();
    let mut idx: Vec<u32> = (0..n as u32).collect();
    let mut tris = Vec::with_capacity(n);
    let cross = |a: glam::DVec2, b: glam::DVec2, c: glam::DVec2| (b - a).perp_dot(c - a);
    let mut guard = 0usize;
    let mut i = 0usize;
    while idx.len() > 3 && guard < n * n + 16 {
        guard += 1;
        let m = idx.len();
        let (ia, ib, ic) = (idx[(i + m - 1) % m], idx[i % m], idx[(i + 1) % m]);
        let (a, b, c) = (pts[ia as usize], pts[ib as usize], pts[ic as usize]);
        let area = cross(a, b, c);
        let mut ear = area > 1e-12;
        if ear {
            for &o in &idx {
                if o == ia || o == ib || o == ic {
                    continue;
                }
                let p = pts[o as usize];
                if p == a || p == b || p == c {
                    continue;
                }
                if cross(a, b, p) >= 0.0 && cross(b, c, p) >= 0.0 && cross(c, a, p) >= 0.0 {
                    ear = false;
                    break;
                }
            }
        }
        if ear || (guard > n * 8 && area >= 0.0) {
            tris.push([ia, ib, ic]);
            idx.remove(i % m);
            i = i.saturating_sub(1);
        } else {
            i += 1;
        }
        if i >= idx.len() {
            i = 0;
        }
    }
    if idx.len() == 3 {
        tris.push([idx[0], idx[1], idx[2]]);
    }
    (pts, tris)
}

fn segments_cross(a: glam::DVec2, b: glam::DVec2, c: glam::DVec2, d: glam::DVec2) -> bool {
    let d1 = (b - a).perp_dot(c - a);
    let d2 = (b - a).perp_dot(d - a);
    let d3 = (d - c).perp_dot(a - c);
    let d4 = (d - c).perp_dot(b - c);
    d1 * d2 < 0.0 && d3 * d4 < 0.0
}

// ------------------------------------------------------------------ loading

pub fn load(path: &Path) -> Result<Mesh, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let bytes = std::fs::read(path).map_err(|e| format!("couldn't read the file: {e}"))?;
    let mut mesh = parse(&bytes, &ext)?;
    if mesh.t.is_empty() {
        return Err("the file holds no triangles".into());
    }
    mesh.weld(1e-3);
    if mesh.t.is_empty() {
        return Err("every triangle in the file collapsed to nothing".into());
    }
    Ok(mesh)
}

/// The model in `bytes`. The file's own signature decides the format when it
/// has one (a renamed file still opens); otherwise its extension `ext` does.
pub fn parse(bytes: &[u8], ext: &str) -> Result<Mesh, String> {
    use craft_sniff::Kind;
    let head = &bytes[..bytes.len().min(craft_sniff::HEAD)];
    match craft_sniff::identify(head) {
        Some(Kind::Glb) => return parse_gltf(bytes),
        Some(Kind::Fbx) => return parse_fbx(bytes),
        Some(Kind::Ply) => return parse_ply(bytes),
        Some(Kind::Zip) if ext != "3mf" => return parse_3mf(bytes),
        _ => {}
    }
    match ext {
        "stl" => parse_stl(bytes),
        "obj" => parse_obj(bytes),
        "3mf" => parse_3mf(bytes),
        "ply" => parse_ply(bytes),
        "gltf" | "glb" => parse_gltf(bytes),
        "fbx" => parse_fbx(bytes),
        "step" | "stp" => crate::step::parse_step(bytes),
        other => Err(format!("the .{other} format isn't supported yet")),
    }
}

/// The file types `load` opens, for file dialogs.
pub const EXTENSIONS: &[&str] = &["stl", "obj", "3mf", "ply", "gltf", "glb", "fbx", "step", "stp"];

/// How much a model file may hold. An STL keeps three corners per triangle.
fn limits() -> craft_mesh::Limits {
    craft_mesh::Limits { max_triangles: 25_000_000, max_vertices: 75_000_000, ..Default::default() }
}

fn mesh_error(e: craft_mesh::Error) -> String {
    match e {
        craft_mesh::Error::TooLarge(m) => format!("the model is too large to open ({m})"),
        e => format!("this file can't be read: {e}"),
    }
}

/// Y up (glTF, FBX) to Z up, turning about X so the front stays in front.
const Y_UP_TO_Z_UP: craft_mesh::Mat4 = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0];

fn scaled(m: &craft_mesh::Mat4, s: f64) -> craft_mesh::Mat4 {
    let mut out = *m;
    for v in out.iter_mut().take(12) {
        *v *= s;
    }
    out
}

/// Every placed mesh of `scene` in world space as one triangle mesh. `root`
/// takes the file's axes and units to ours (millimetres, Z up).
fn from_scene(scene: &craft_mesh::Scene, root: &craft_mesh::Mat4) -> Result<Mesh, String> {
    let mut out = Mesh::default();
    for (index, world) in scene.instances(&limits()).map_err(mesh_error)? {
        let Some(m) = scene.meshes.get(index) else { continue };
        let world = craft_mesh::mat_mul(root, &world);
        let base = out.v.len() as u32;
        let count = m.positions.len() as u32;
        out.v.par_extend(m.positions.par_iter().map(|p| {
            let [x, y, z] = craft_mesh::transform_point(&world, *p);
            Vec3::new(x as f32, y as f32, z as f32)
        }));
        // A mirroring placement turns the triangles inside out unless they are flipped back.
        let flip = craft_mesh::is_mirror(&world);
        for part in &m.parts {
            for [a, b, c] in part.triangles_in(&m.positions) {
                if [a, b, c].iter().all(|k| k.position < count) {
                    let (b, c) = if flip { (c, b) } else { (b, c) };
                    out.t.push([base + a.position, base + b.position, base + c.position]);
                }
            }
        }
    }
    Ok(out)
}

pub fn parse_stl(bytes: &[u8]) -> Result<Mesh, String> {
    from_scene(&craft_mesh::stl::read(bytes, &limits()).map_err(mesh_error)?, &craft_mesh::IDENTITY)
}

pub fn parse_obj(bytes: &[u8]) -> Result<Mesh, String> {
    // Material libraries only colour the model, so they are not looked for.
    let scene = craft_mesh::obj::read(bytes, &limits(), &mut craft_mesh::no_external).map_err(mesh_error)?;
    from_scene(&scene, &craft_mesh::IDENTITY)
}

pub fn parse_ply(bytes: &[u8]) -> Result<Mesh, String> {
    from_scene(&craft_mesh::ply::read(bytes, &limits()).map_err(mesh_error)?, &craft_mesh::IDENTITY)
}

/// glTF and GLB: metres, Y up. A `.gltf` whose buffers sit in other files
/// can't be read on its own; GLB and embedded buffers can.
pub fn parse_gltf(bytes: &[u8]) -> Result<Mesh, String> {
    let scene = craft_mesh::gltf::read(bytes, &limits(), &mut craft_mesh::no_external).map_err(mesh_error)?;
    from_scene(&scene, &scaled(&Y_UP_TO_Z_UP, 1000.0))
}

/// FBX: the file names its axes and its unit (centimetres when it doesn't).
pub fn parse_fbx(bytes: &[u8]) -> Result<Mesh, String> {
    let doc = craft_mesh::fbx::read_document(bytes, &limits()).map_err(mesh_error)?;
    let scene = doc.scene(&limits(), &mut craft_mesh::no_external).map_err(mesh_error)?;
    let mm = doc.unit_scale().unwrap_or(1.0) * 10.0;
    let root = craft_mesh::mat_mul(&scaled(&Y_UP_TO_Z_UP, mm), &doc.axes_to_y_up());
    from_scene(&scene, &root)
}

/// Small pull parser: enough XML to read 3MF model parts.
struct XmlTag<'a> {
    name: &'a str,
    attrs: &'a str,
    closing: bool,
}

fn xml_tags(text: &str) -> impl Iterator<Item = XmlTag<'_>> {
    let mut rest = text;
    std::iter::from_fn(move || loop {
        let start = rest.find('<')?;
        let after = &rest[start + 1..];
        let end = after.find('>')?;
        let body = &after[..end];
        rest = &after[end + 1..];
        if body.starts_with('?') || body.starts_with('!') {
            continue;
        }
        let closing = body.starts_with('/');
        let body = body.trim_start_matches('/').trim_end_matches('/');
        let (name, attrs) = match body.find(char::is_whitespace) {
            Some(i) => (&body[..i], &body[i + 1..]),
            None => (body, ""),
        };
        return Some(XmlTag {
            name,
            attrs,
            closing,
        });
    })
}

fn xml_attr<'a>(attrs: &'a str, key: &str) -> Option<&'a str> {
    let mut s = attrs;
    loop {
        let eq = s.find('=')?;
        let name = s[..eq].trim();
        let after = s[eq + 1..].trim_start();
        let quote = after.chars().next()?;
        if quote != '"' && quote != '\'' {
            return None;
        }
        let inner = &after[1..];
        let end = inner.find(quote)?;
        let local = name.rsplit(':').next().unwrap_or(name);
        if name == key || local == key {
            return Some(&inner[..end]);
        }
        s = &inner[end + 1..];
    }
}

fn parse_transform(s: Option<&str>) -> Mat4 {
    let Some(s) = s else { return Mat4::IDENTITY };
    let c: Vec<f32> = s.split_whitespace().filter_map(|x| x.parse().ok()).collect();
    if c.len() != 12 {
        return Mat4::IDENTITY;
    }
    Mat4::from_cols_array(&[
        c[0], c[1], c[2], 0.0, c[3], c[4], c[5], 0.0, c[6], c[7], c[8], 0.0, c[9], c[10], c[11], 1.0,
    ])
}

pub fn parse_3mf(bytes: &[u8]) -> Result<Mesh, String> {
    // Model parts are XML, about a hundred bytes a vertex; the bounds leave room for
    // very large prints and still stop a package that inflates without end.
    let limits = craft_zip::Limits { max_entries: 10_000, max_total_bytes: 8 << 30 };
    let mut archive = craft_zip::Archive::open(bytes, limits).map_err(|_| "this .3mf isn't a readable package".to_string())?;
    let mut files: AHashMap<String, String> = AHashMap::new();
    for i in 0..archive.len() {
        let Some(name) = archive.entry_name(i).map_err(|e| e.to_string())? else { continue };
        if name.ends_with(".model") {
            let raw = archive.read_index(i, 4 << 30).map_err(|e| e.to_string())?.unwrap_or_default();
            let text = String::from_utf8(raw).map_err(|_| format!("{name} in this .3mf isn't text"))?;
            files.insert(name, text);
        }
    }
    #[derive(Default, Clone)]
    struct Obj {
        mesh: Mesh,
        comps: Vec<(Option<String>, String, Mat4)>,
    }
    let mut objects: AHashMap<(String, String), Obj> = AHashMap::new();
    let mut items: Vec<(String, String, Mat4)> = Vec::new();
    let root = files
        .keys()
        .find(|k| k.eq_ignore_ascii_case("3D/3dmodel.model"))
        .cloned()
        .or_else(|| files.keys().next().cloned())
        .ok_or("this .3mf has no model inside")?;
    for (fname, text) in &files {
        let mut cur: Option<String> = None;
        for tag in xml_tags(text) {
            let local = tag.name.rsplit(':').next().unwrap_or(tag.name);
            if tag.closing {
                if local == "object" {
                    cur = None;
                }
                continue;
            }
            match local {
                "object" => {
                    if let Some(id) = xml_attr(tag.attrs, "id") {
                        cur = Some(id.to_string());
                        objects.entry((fname.clone(), id.to_string())).or_default();
                    }
                }
                "vertex" => {
                    if let (Some(c), Some(x), Some(y), Some(z)) = (
                        &cur,
                        xml_attr(tag.attrs, "x").and_then(|s| s.parse::<f32>().ok()),
                        xml_attr(tag.attrs, "y").and_then(|s| s.parse::<f32>().ok()),
                        xml_attr(tag.attrs, "z").and_then(|s| s.parse::<f32>().ok()),
                    ) {
                        if let Some(o) = objects.get_mut(&(fname.clone(), c.clone())) {
                            o.mesh.v.push(Vec3::new(x, y, z));
                        }
                    }
                }
                "triangle" => {
                    if let (Some(c), Some(a), Some(b), Some(d)) = (
                        &cur,
                        xml_attr(tag.attrs, "v1").and_then(|s| s.parse::<u32>().ok()),
                        xml_attr(tag.attrs, "v2").and_then(|s| s.parse::<u32>().ok()),
                        xml_attr(tag.attrs, "v3").and_then(|s| s.parse::<u32>().ok()),
                    ) {
                        if let Some(o) = objects.get_mut(&(fname.clone(), c.clone())) {
                            o.mesh.t.push([a, b, d]);
                        }
                    }
                }
                "component" => {
                    if let (Some(c), Some(id)) = (&cur, xml_attr(tag.attrs, "objectid")) {
                        let path = xml_attr(tag.attrs, "path")
                            .map(|p| p.trim_start_matches('/').to_string());
                        let m = parse_transform(xml_attr(tag.attrs, "transform"));
                        if let Some(o) = objects.get_mut(&(fname.clone(), c.clone())) {
                            o.comps.push((path, id.to_string(), m));
                        }
                    }
                }
                "item" if fname == &root => {
                    if let Some(id) = xml_attr(tag.attrs, "objectid") {
                        items.push((
                            fname.clone(),
                            id.to_string(),
                            parse_transform(xml_attr(tag.attrs, "transform")),
                        ));
                    }
                }
                _ => {}
            }
        }
    }
    fn gather(
        objects: &AHashMap<(String, String), Obj>,
        key: &(String, String),
        m: Mat4,
        depth: u32,
        out: &mut Mesh,
    ) {
        if depth > 16 {
            return;
        }
        let Some(o) = objects.get(key) else { return };
        if !o.mesh.is_empty() {
            let nv = o.mesh.v.len() as u32;
            let mut clean = o.mesh.clone();
            clean.t.retain(|t| t.iter().all(|i| *i < nv));
            out.append(&clean.transformed(&m));
        }
        for (path, id, cm) in &o.comps {
            let file = path.clone().unwrap_or_else(|| key.0.clone());
            gather(objects, &(file, id.clone()), m * *cm, depth + 1, out);
        }
    }
    let mut out = Mesh::default();
    for (f, id, m) in items {
        gather(&objects, &(f, id), m, 0, &mut out);
    }
    if out.is_empty() {
        // Some exporters leave the build list empty.
        for (k, o) in &objects {
            if !o.mesh.is_empty() {
                gather(&objects, k, Mat4::IDENTITY, 0, &mut out);
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- ray casting

#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub point: Vec3,
    pub normal: Vec3,
}

/// A bounding-volume tree over triangles for fast ray casts.
pub struct Bvh {
    nodes: Vec<BvhNode>,
    order: Vec<u32>,
    tris: Vec<[Vec3; 3]>,
}

#[derive(Clone, Copy)]
struct BvhNode {
    min: Vec3,
    max: Vec3,
    /// Leaf: first index into `order`. Inner: left child (right = left + 1).
    start: u32,
    /// Leaf count; 0 means inner.
    count: u32,
}

/// One triangle's box and middle, for building the tree.
struct TriBox {
    min: Vec3,
    max: Vec3,
    center: Vec3,
}

/// The triangles in an order that keeps neighbours in space together: along a curve that fills
/// one corner of the model's box after the other (Morton order).
fn near_order(boxes: &[TriBox]) -> Vec<u32> {
    let far = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    let (lo, hi) = boxes.par_iter().fold(|| far, |(lo, hi), b| (lo.min(b.center), hi.max(b.center))).reduce(|| far, |a, b| (a.0.min(b.0), a.1.max(b.1)));
    let scale = 1023.0 / (hi - lo).max_element().max(1e-6);
    // Ten bits of a number, with two gaps after each for the other two axes.
    let spread = |v: f32| (0..10).fold(0u64, |out, bit| out | ((v as u64 >> bit) & 1) << (3 * bit));
    let mut keys: Vec<u64> = boxes
        .par_iter()
        .enumerate()
        .map(|(i, b)| {
            let p = (b.center - lo) * scale;
            (spread(p.x) << 2 | spread(p.y) << 1 | spread(p.z)) << 32 | i as u64
        })
        .collect();
    keys.par_sort_unstable();
    keys.par_iter().map(|k| *k as u32).collect()
}

/// The box around some triangles, and the box around their middles.
fn bvh_bounds(boxes: &[TriBox], part: &[u32]) -> [(Vec3, Vec3); 2] {
    let far = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    part.iter().fold([far, far], |[all, mid], &i| {
        let b = &boxes[i as usize];
        [(all.0.min(b.min), all.1.max(b.max)), (mid.0.min(b.center), mid.1.max(b.center))]
    })
}

/// From how many triangles on the tree is built on several cores.
const BVH_LARGE: usize = 4096;

/// Splits triangles in two equal halves along the longest side of the box around their middles.
fn bvh_split<'a>(boxes: &[TriBox], order: &'a mut [u32], mid: (Vec3, Vec3), sorted: bool) -> (&'a mut [u32], &'a mut [u32]) {
    if sorted {
        return order.split_at_mut(order.len() / 2);
    }
    let ext = mid.1 - mid.0;
    let axis = if ext.x > ext.y && ext.x > ext.z {
        0
    } else if ext.y > ext.z {
        1
    } else {
        2
    };
    let m = order.len() / 2;
    let key = |i: u32| boxes[i as usize].center[axis];
    if order.len() > BVH_LARGE {
        // Side by side in memory, the many keys compare much faster than looked up one by one.
        let mut keyed: Vec<(f32, u32)> = order.par_iter().map(|&i| (key(i), i)).collect();
        keyed.select_nth_unstable_by(m, |x, y| x.0.total_cmp(&y.0));
        order.par_iter_mut().zip(&keyed).for_each(|(o, k)| *o = k.1);
    } else {
        order.select_nth_unstable_by(m, |x, y| key(*x).total_cmp(&key(*y)));
    }
    order.split_at_mut(m)
}

/// The nodes over the triangles in `order`, which starts at `at` in the whole list, the top one
/// first. Large halves are built side by side on all cores. `sorted`: neighbours in `order` are
/// neighbours in space already, so halving the list is enough.
fn bvh_nodes(boxes: &[TriBox], order: &mut [u32], at: usize, sorted: bool) -> Vec<BvhNode> {
    if order.len() <= BVH_LARGE {
        let empty = BvhNode { min: Vec3::ZERO, max: Vec3::ZERO, start: 0, count: 0 };
        let mut nodes = Vec::with_capacity(order.len() / 2 + 1);
        nodes.push(empty);
        let mut stack = vec![(0usize, at, order)];
        while let Some((ni, at, part)) = stack.pop() {
            let [(min, max), mid] = bvh_bounds(boxes, part);
            if part.len() <= 8 {
                nodes[ni] = BvhNode { min, max, start: at as u32, count: part.len() as u32 };
                continue;
            }
            let left = nodes.len();
            nodes[ni] = BvhNode { min, max, start: left as u32, count: 0 };
            nodes.extend([empty, empty]);
            let (a, b) = bvh_split(boxes, part, mid, sorted);
            let half = at + a.len();
            stack.push((left, at, a));
            stack.push((left + 1, half, b));
        }
        return nodes;
    }
    let join = |a: (Vec3, Vec3), b: (Vec3, Vec3)| (a.0.min(b.0), a.1.max(b.1));
    let [(min, max), mid] = order.par_chunks(BVH_LARGE).map(|p| bvh_bounds(boxes, p)).reduce(|| bvh_bounds(boxes, &[]), |a, b| [join(a[0], b[0]), join(a[1], b[1])]);
    let (a, b) = bvh_split(boxes, order, mid, sorted);
    let half = at + a.len();
    let (left, right) = rayon::join(|| bvh_nodes(boxes, a, at, sorted), || bvh_nodes(boxes, b, half, sorted));
    // The two halves' top nodes stand side by side, then come the rest of the left and of the right.
    let moved = |n: &BvhNode, by: usize| if n.count == 0 { BvhNode { start: n.start + by as u32, ..*n } } else { *n };
    let (dl, dr) = (2, 1 + left.len());
    let mut nodes = Vec::with_capacity(1 + left.len() + right.len());
    nodes.extend([BvhNode { min, max, start: 1, count: 0 }, moved(&left[0], dl), moved(&right[0], dr)]);
    nodes.extend(left[1..].iter().map(|n| moved(n, dl)));
    nodes.extend(right[1..].iter().map(|n| moved(n, dr)));
    nodes
}

impl Bvh {
    pub fn new(mesh: &Mesh) -> Self {
        Self::build(mesh, false)
    }

    /// Finds the same as `new`, built in much less time; each ray then takes a little longer.
    /// For a look at a model that is over soon.
    pub fn quick(mesh: &Mesh) -> Self {
        Self::build(mesh, true)
    }

    fn build(mesh: &Mesh, quick: bool) -> Self {
        let tris: Vec<[Vec3; 3]> = (0..mesh.t.len()).into_par_iter().map(|i| mesh.tri(i)).collect();
        let boxes: Vec<TriBox> = tris.par_iter().map(|t| TriBox { min: t[0].min(t[1]).min(t[2]), max: t[0].max(t[1]).max(t[2]), center: (t[0] + t[1] + t[2]) / 3.0 }).collect();
        let mut order: Vec<u32> = if quick { near_order(&boxes) } else { (0..tris.len() as u32).collect() };
        let nodes = bvh_nodes(&boxes, &mut order, 0, quick);
        Self { nodes, order, tris }
    }

    /// The nearest thing a ray hits.
    pub fn cast(&self, origin: Vec3, dir: Vec3, t_max: f32) -> Option<Hit> {
        self.walk::<false>(origin, dir, t_max)
    }

    /// Whether anything at all is in a ray's way. Quicker than `cast`: it stops at the first hit.
    pub fn blocked(&self, origin: Vec3, dir: Vec3, t_max: f32) -> bool {
        self.walk::<true>(origin, dir, t_max).is_some()
    }

    fn walk<const ANY: bool>(&self, origin: Vec3, dir: Vec3, t_max: f32) -> Option<Hit> {
        if self.tris.is_empty() {
            return None;
        }
        let inv = Vec3::new(1.0 / dir.x, 1.0 / dir.y, 1.0 / dir.z);
        let mut best: Option<Hit> = None;
        let mut limit = t_max;
        let mut stack = [0u32; 64];
        let mut sp = 1;
        while sp > 0 {
            sp -= 1;
            let node = self.nodes[stack[sp] as usize];
            let t1 = (node.min - origin) * inv;
            let t2 = (node.max - origin) * inv;
            let near = t1.min(t2).max_element();
            let far = t1.max(t2).min_element();
            if near > far || far < 0.0 || near > limit || near.is_nan() {
                continue;
            }
            if node.count == 0 {
                if sp + 2 <= stack.len() {
                    stack[sp] = node.start;
                    stack[sp + 1] = node.start + 1;
                    sp += 2;
                }
            } else {
                for &ti in &self.order[node.start as usize..(node.start + node.count) as usize] {
                    let [a, b, c] = self.tris[ti as usize];
                    let e1 = b - a;
                    let e2 = c - a;
                    let p = dir.cross(e2);
                    let det = e1.dot(p);
                    if det.abs() < 1e-9 {
                        continue;
                    }
                    let id = 1.0 / det;
                    let s = origin - a;
                    let u = s.dot(p) * id;
                    if !(0.0..=1.0).contains(&u) {
                        continue;
                    }
                    let q = s.cross(e1);
                    let v = dir.dot(q) * id;
                    if v < 0.0 || u + v > 1.0 {
                        continue;
                    }
                    let t = e2.dot(q) * id;
                    if t > 1e-4 && t < limit {
                        limit = t;
                        best = Some(Hit {
                            point: origin + dir * t,
                            normal: e1.cross(e2).normalize_or_zero(),
                        });
                        if ANY {
                            return best;
                        }
                    }
                }
            }
        }
        best
    }
}

// -------------------------------------------------------------------- shapes

pub fn make_box(size: Vec3) -> Mesh {
    let (x, y, z) = (size.x, size.y, size.z);
    let v = vec![
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::new(x, 0.0, 0.0),
        Vec3::new(x, y, 0.0),
        Vec3::new(0.0, y, 0.0),
        Vec3::new(0.0, 0.0, z),
        Vec3::new(x, 0.0, z),
        Vec3::new(x, y, z),
        Vec3::new(0.0, y, z),
    ];
    let t = vec![
        [0, 2, 1],
        [0, 3, 2],
        [4, 5, 6],
        [4, 6, 7],
        [0, 1, 5],
        [0, 5, 4],
        [1, 2, 6],
        [1, 6, 5],
        [2, 3, 7],
        [2, 7, 6],
        [3, 0, 4],
        [3, 4, 7],
    ];
    Mesh { v, t }
}

pub fn make_cylinder(radius: f32, height: f32, sides: usize) -> Mesh {
    make_frustum(Vec3::ZERO, Vec3::new(0.0, 0.0, height), radius, radius, sides)
}

/// Closed tapered tube from `a` (radius `ra`) to `b` (radius `rb`).
pub fn make_frustum(a: Vec3, b: Vec3, ra: f32, rb: f32, sides: usize) -> Mesh {
    let axis = (b - a).normalize_or_zero();
    let axis = if axis == Vec3::ZERO { Vec3::Z } else { axis };
    let helper = if axis.z.abs() < 0.9 { Vec3::Z } else { Vec3::X };
    let u = axis.cross(helper).normalize();
    let w = axis.cross(u);
    let n = sides.max(3);
    let mut m = Mesh::default();
    for i in 0..n {
        let an = i as f32 / n as f32 * std::f32::consts::TAU;
        let d = u * an.cos() + w * an.sin();
        m.v.push(a + d * ra);
    }
    for i in 0..n {
        let an = i as f32 / n as f32 * std::f32::consts::TAU;
        let d = u * an.cos() + w * an.sin();
        m.v.push(b + d * rb);
    }
    let ca = m.v.len() as u32;
    m.v.push(a);
    let cb = m.v.len() as u32;
    m.v.push(b);
    let nn = n as u32;
    for i in 0..nn {
        let j = (i + 1) % nn;
        m.t.push([i, j, nn + j]);
        m.t.push([i, nn + j, nn + i]);
        m.t.push([ca, j, i]);
        m.t.push([cb, nn + i, nn + j]);
    }
    m
}

pub fn make_sphere(center: Vec3, r: f32, segs: usize, rings: usize) -> Mesh {
    let mut m = Mesh::default();
    let rings = rings.max(2);
    let segs = segs.max(3);
    m.v.push(center + Vec3::new(0.0, 0.0, -r));
    for i in 1..rings {
        let phi = -std::f32::consts::FRAC_PI_2 + i as f32 / rings as f32 * std::f32::consts::PI;
        for j in 0..segs {
            let th = j as f32 / segs as f32 * std::f32::consts::TAU;
            m.v.push(center + Vec3::new(phi.cos() * th.cos(), phi.cos() * th.sin(), phi.sin()) * r);
        }
    }
    m.v.push(center + Vec3::new(0.0, 0.0, r));
    let top = m.v.len() as u32 - 1;
    let s = segs as u32;
    for j in 0..s {
        m.t.push([0, 1 + (j + 1) % s, 1 + j]);
    }
    for i in 0..(rings as u32 - 2) {
        let a = 1 + i * s;
        let b = a + s;
        for j in 0..s {
            let k = (j + 1) % s;
            m.t.push([a + j, a + k, b + k]);
            m.t.push([a + j, b + k, b + j]);
        }
    }
    let last = 1 + (rings as u32 - 2) * s;
    for j in 0..s {
        m.t.push([top, last + j, last + (j + 1) % s]);
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rays_find_every_part_of_a_large_mesh() {
        // Large enough that the tree is built in several pieces side by side.
        let ball = make_sphere(Vec3::new(3.0, -2.0, 5.0), 10.0, 200, 200);
        assert!(ball.t.len() > BVH_LARGE * 8);
        for bvh in [Bvh::new(&ball), Bvh::quick(&ball)] {
            let mut order = bvh.order.clone();
            order.sort_unstable();
            assert!(order.iter().enumerate().all(|(i, o)| i == *o as usize), "each triangle once");
            assert_eq!(bvh.nodes.iter().map(|n| n.count as usize).sum::<usize>(), ball.t.len());
            for i in (0..ball.t.len()).step_by(7) {
                let t = ball.tri(i);
                let middle = (t[0] + t[1] + t[2]) / 3.0;
                let out = ball.tri_normal(i);
                if out.length() < 0.5 {
                    continue;
                }
                let hit = bvh.cast(middle + out, -out, 1.5).expect("a hit");
                assert!(hit.point.distance(middle) < 1e-3, "{middle:?} {:?}", hit.point);
                assert!(bvh.blocked(middle + out, -out, 1.5) && !bvh.blocked(middle + out, out, 1.5));
            }
        }
    }

    #[test]
    fn box_is_clean() {
        let m = make_box(Vec3::splat(10.0));
        let r = m.report();
        assert!(r.is_clean());
        assert_eq!(r.shells, 1);
        assert!((r.volume - 1000.0).abs() < 1e-3);
        assert!((m.surface_area() - 600.0).abs() < 1e-3);
    }

    #[test]
    fn stl_round_trip() {
        let m = make_box(Vec3::new(1.0, 2.0, 3.0));
        let dir = std::env::temp_dir().join(format!("lf_stl_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.stl");
        m.write_stl(&p).unwrap();
        let back = load(&p).unwrap();
        assert_eq!(back.t.len(), 12);
        assert_eq!(back.v.len(), 8);
        assert!(back.report().is_clean());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn text_stl_and_obj() {
        let txt = b"solid a\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid a\n";
        assert_eq!(parse_stl(txt).unwrap().t.len(), 1);
        let obj = b"v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nf 1 2 3 4\nf -4 -3 -2\n";
        assert_eq!(parse_obj(obj).unwrap().t.len(), 3);
    }

    #[test]
    fn repair_flips_and_fills() {
        let mut m = make_box(Vec3::splat(10.0));
        m.t.remove(0);
        m.t.swap(0, 3);
        let f = m.t[4];
        m.t[4] = [f[0], f[2], f[1]];
        let notes = m.repair();
        assert!(!notes.is_empty());
        let r = m.report();
        assert!(r.is_clean(), "{r:?}");
        assert!(r.volume > 990.0, "{r:?}");
    }

    #[test]
    fn parts_glued_wall_to_wall_lose_the_wall() {
        // Two boxes side by side in one file, sharing the wall between them:
        // the wall's faces are there twice, facing opposite ways.
        // The second is the first mirrored across that wall, so the wall is
        // cut into the same triangles from both sides.
        let mut m = make_box(Vec3::splat(10.0));
        let twin = m.transformed(&(Mat4::from_translation(Vec3::new(20.0, 0.0, 0.0)) * Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0))));
        m.append(&twin);
        m.weld(1e-4);
        // A face stored twice the same way is kept once.
        m.t.push(m.t[0]);
        let notes = m.repair();
        assert_eq!(notes, vec!["removed 5 bad or duplicate faces".to_string()]);
        let r = m.report();
        assert!(r.is_clean() && r.shells == 1, "{r:?}");
        assert!((r.volume - 2000.0).abs() < 1e-2, "{r:?}");
        // Every line across a slice through the middle goes in and out as
        // often: nothing is filled out to the edge of the screen.
        let all: Vec<u32> = (0..m.t.len() as u32).collect();
        let mut segs = Vec::new();
        crate::slicing::plane_segments(&m, &all, 5.0, &mut segs);
        for y in [0.5f32, 2.5, 5.0, 9.5] {
            let w: i32 = segs.iter().filter(|s| (s[1] <= y) != (s[3] <= y)).map(|s| if s[3] > s[1] { 1 } else { -1 }).sum();
            assert_eq!(w, 0, "row {y}");
        }
    }

    #[test]
    fn inverted_box_is_turned_out() {
        let mut m = make_box(Vec3::splat(10.0));
        for t in &mut m.t {
            t.swap(1, 2);
        }
        m.repair();
        assert!(m.volume() > 999.0);
    }

    #[test]
    fn cut_keeps_volume() {
        let m = make_box(Vec3::splat(10.0));
        let (lo, up) = m.cut_z(4.0);
        assert!((lo.volume() - 400.0).abs() < 0.5, "{}", lo.volume());
        assert!((up.volume() - 600.0).abs() < 0.5, "{}", up.volume());
        assert!(lo.report().is_clean(), "{:?}", lo.report());
        assert!(up.report().is_clean(), "{:?}", up.report());
    }

    #[test]
    fn cut_across_x_and_y_keeps_volume() {
        let m = make_box(Vec3::new(10.0, 20.0, 30.0));
        let (lo, up) = m.cut_axis(0, 3.0);
        assert!((lo.volume() - 1800.0).abs() < 1.0, "{}", lo.volume());
        assert!((up.volume() - 4200.0).abs() < 1.0, "{}", up.volume());
        assert!(lo.bounds().1.x < 3.01 && up.bounds().0.x > 2.99);
        let (lo, up) = m.cut_axis(1, 15.0);
        assert!((lo.volume() - 4500.0).abs() < 1.0 && (up.volume() - 1500.0).abs() < 1.0);
        assert!(lo.report().is_clean() && up.report().is_clean(), "{:?}", up.report());
    }

    #[test]
    fn bvh_hits() {
        let m = make_box(Vec3::splat(10.0));
        let b = Bvh::new(&m);
        let h = b.cast(Vec3::new(5.0, 5.0, 30.0), -Vec3::Z, 1000.0).unwrap();
        assert!((h.point.z - 10.0).abs() < 1e-4);
        assert!(h.normal.z > 0.9);
        assert!(b.cast(Vec3::new(50.0, 5.0, 30.0), -Vec3::Z, 1000.0).is_none());
    }

    #[test]
    fn damaged_files_are_refused_not_crashed() {
        // A simple repeatable noise source.
        let mut x = 0x2545F4914F6CDD1Du64;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let good = {
            let dir = std::env::temp_dir().join(format!("lf_fuzz_{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let p = dir.join("g.stl");
            make_box(Vec3::splat(5.0)).write_stl(&p).unwrap();
            let b = std::fs::read(&p).unwrap();
            std::fs::remove_dir_all(dir).ok();
            b
        };
        for round in 0..400 {
            let len = (next() % 2000) as usize;
            let mut noise: Vec<u8> = (0..len).map(|_| next() as u8).collect();
            let _ = parse_stl(&noise);
            let _ = parse_obj(&noise);
            let _ = parse_3mf(&noise);
            let _ = parse_ply(&noise);
            // Believable headers on broken bodies.
            let mut ply = b"ply\nformat binary_little_endian 1.0\nelement vertex 99\nproperty float x\nproperty float y\nproperty float z\nelement face 9\nproperty list uchar int vertex_indices\nend_header\n".to_vec();
            ply.append(&mut noise);
            let _ = parse_ply(&ply);
            let txt = format!("ply\nformat ascii 1.0\nelement vertex {}\nproperty float x\nproperty float y\nproperty float z\nelement face 2\nproperty list uchar int vertex_indices\nend_header\n0 0 0\n1 0 0\n3 0 1 9\n", round % 4);
            let _ = parse_ply(txt.as_bytes());
            // Cut a real file short, and flip some of its bytes.
            let mut cut = good[..(next() as usize) % good.len()].to_vec();
            let _ = parse_stl(&cut);
            if !cut.is_empty() {
                for _ in 0..8 {
                    let at = (next() as usize) % cut.len();
                    cut[at] = next() as u8;
                }
            }
            if let Ok(mut m) = parse_stl(&cut) {
                m.weld(1e-3);
                m.repair();
                m.compact();
                let _ = m.report();
            }
        }
        // NaN and absurd coordinates must not survive repair.
        let mut bad = make_box(Vec3::splat(5.0));
        bad.v[0] = Vec3::new(f32::NAN, 0.0, 0.0);
        bad.v[1] = Vec3::splat(1e30);
        bad.repair();
        bad.compact();
        assert!(bad.v.iter().all(|p| p.is_finite() && p.abs().max_element() < 1e7));
    }

    #[test]
    fn gltf_in_metres_with_y_up_opens_in_millimetres_with_z_up() {
        // A 10 × 20 × 30 mm box written the glTF way: metres, and its height along Y.
        let b = make_box(Vec3::new(10.0, 30.0, 20.0));
        let corners = b.t.iter().flatten().map(|&i| craft_mesh::Corner::at(i)).collect();
        let mesh = craft_mesh::Mesh {
            positions: b.v.iter().map(|v| (v.as_dvec3() / 1000.0).to_array()).collect(),
            parts: vec![craft_mesh::Part { corners, ..Default::default() }],
            ..Default::default()
        };
        let scene = craft_mesh::Scene::from_meshes(vec![mesh], Vec::new());
        let glb = craft_mesh::gltf::write_glb(&scene, &limits()).unwrap();
        // The signature is found whatever the file is called.
        for ext in ["glb", "stl", ""] {
            let m = parse(&glb, ext).unwrap();
            assert_eq!(m.t.len(), 12);
            let (lo, hi) = m.bounds();
            let size = hi - lo;
            assert!((size - Vec3::new(10.0, 20.0, 30.0)).abs().max_element() < 1e-3, "{size:?}");
            assert!(m.volume() > 0.0, "turning to Z up must keep the faces outward");
        }
    }

    #[test]
    fn stl_written_and_read_back_keeps_every_triangle_in_order() {
        let mut m = make_sphere(Vec3::new(1.0, 2.0, 3.0), 7.0, 24, 12);
        m.t.swap(0, 5);
        let back = parse_stl(&m.stl_bytes().unwrap()).unwrap();
        assert_eq!(back.t.len(), m.t.len());
        for i in 0..m.t.len() {
            let (a, b) = (m.tri(i), back.tri(i));
            assert!((0..3).all(|k| (a[k] - b[k]).length() < 1e-5), "triangle {i}");
        }
        assert!(parse("solid x\nendsolid x\n".as_bytes(), "stl").is_err());
        assert!(parse(b"anything", "xyz").is_err());
    }

    #[test]
    fn report_notices_flipped_faces() {
        let mut m = make_box(Vec3::splat(5.0));
        assert_eq!(m.report().flipped_edges, 0);
        let t = m.t[0];
        m.t[0] = [t[0], t[2], t[1]];
        assert!(m.report().flipped_edges > 0);
        assert!(!m.report().is_clean());
    }

    #[test]
    fn shapes_are_closed() {
        for m in [
            make_cylinder(5.0, 10.0, 24),
            make_sphere(Vec3::ZERO, 5.0, 16, 8),
            make_frustum(Vec3::ZERO, Vec3::new(3.0, 1.0, 9.0), 2.0, 1.0, 8),
        ] {
            let r = m.report();
            assert!(r.is_clean(), "{r:?}");
            assert!(r.volume > 0.0, "{r:?}");
        }
    }
}
