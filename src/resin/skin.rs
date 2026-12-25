//! The thin, rounded body around a small shape, for the marks of the support tool. A model can
//! have hundreds of them, so this is made for many small bodies at once: it works on whole rows
//! of voxels and leaves everything further away than the skin alone.

use glam::Vec3;

/// The box a skin is made in: `lo` is the middle of the first voxel.
#[derive(Clone, Copy)]
pub struct SkinBox {
    pub lo: Vec3,
    pub hi: Vec3,
    pub voxel: f32,
}

/// One row of voxels along x, to be filled in.
pub struct Row<'a> {
    pub y: f32,
    pub z: f32,
    x0: f32,
    voxel: f32,
    cells: &'a mut [f32],
}

impl Row<'_> {
    /// Marks the voxels whose middle lies from `a` to `b`.
    pub fn fill(&mut self, a: f32, b: f32) {
        let at = |x: f32| (((x - self.x0) / self.voxel).ceil().max(0.0) as usize).min(self.cells.len());
        let (a, b) = (at(a), at(b));
        if a < b {
            self.cells[a..b].fill(0.0);
        }
    }
}

struct Field {
    n: [usize; 3],
    v: Vec<f32>,
}

/// Further away than any distance looked at here, squared, in voxels.
const FAR: f32 = 1e6;

impl Field {
    /// 0 where `fill` marks a voxel, `FAR` elsewhere. `None` when it marks nothing.
    fn new(b: &SkinBox, n: [usize; 3], fill: impl Fn(&mut Row)) -> Option<Field> {
        let mut v = vec![FAR; n[0] * n[1] * n[2]];
        for (i, cells) in v.chunks_exact_mut(n[0]).enumerate() {
            let (y, z) = (b.lo.y + (i % n[1]) as f32 * b.voxel, b.lo.z + (i / n[1]) as f32 * b.voxel);
            fill(&mut Row { y, z, x0: b.lo.x, voxel: b.voxel, cells });
        }
        v.contains(&0.0).then_some(Field { n, v })
    }

    /// Every voxel becomes `mix` of itself and its neighbours up to `reach` away in y or in z.
    /// Beyond the edge, the edge repeats.
    fn across(&mut self, along_y: bool, reach: usize, start: f32, mix: impl Fn(&mut f32, f32, usize)) {
        let [nx, ny, nz] = self.n;
        // In y the rows of a plane are mixed, in z whole planes.
        let (len, count) = if along_y { (nx, ny) } else { (nx * ny, nz) };
        let mut line = vec![0.0; len * count];
        for block in self.v.chunks_exact_mut(len * count) {
            line.copy_from_slice(block);
            for (i, out) in block.chunks_exact_mut(len).enumerate() {
                out.fill(start);
                for d in 0..=2 * reach {
                    let j = (i + d).saturating_sub(reach).min(count - 1);
                    let away = d.abs_diff(reach);
                    out.iter_mut().zip(&line[j * len..(j + 1) * len]).for_each(|(o, s)| mix(o, *s, away));
                }
            }
        }
    }

    /// How far each voxel is from the nearest marked one, in voxels, but no more than `reach`.
    fn distances(mut self, reach: usize) -> Field {
        for row in self.v.chunks_exact_mut(self.n[0]) {
            let mut d = FAR;
            for c in row.iter_mut() {
                d = if *c == 0.0 { 0.0 } else { d + 1.0 };
                *c = d;
            }
            d = FAR;
            for c in row.iter_mut().rev() {
                d = c.min(d + 1.0);
                *c = d * d;
            }
        }
        for along_y in [true, false] {
            self.across(along_y, reach, FAR, |o, s, d| *o = o.min(s + (d * d) as f32));
        }
        let most = (reach * reach) as f32;
        self.v.iter_mut().for_each(|d| *d = d.min(most).sqrt());
        self
    }

    /// Evens out steps up to about `sigma` voxels.
    fn blur(&mut self, sigma: f32) {
        let reach = (sigma * 2.5).ceil() as usize;
        let mut w: Vec<f32> = (0..=reach).map(|d| (-((d * d) as f32) / (2.0 * sigma * sigma)).exp()).collect();
        let sum = w[0] + 2.0 * w[1..].iter().sum::<f32>();
        w.iter_mut().for_each(|w| *w /= sum);
        let nx = self.n[0];
        let mut line = vec![0.0; nx + 2 * reach];
        for row in self.v.chunks_exact_mut(nx) {
            line[..reach].fill(row[0]);
            line[reach..reach + nx].copy_from_slice(row);
            line[reach + nx..].fill(row[nx - 1]);
            row.fill(0.0);
            for d in 0..=2 * reach {
                let w = w[d.abs_diff(reach)];
                row.iter_mut().zip(&line[d..]).for_each(|(o, s)| *o += s * w);
            }
        }
        for along_y in [true, false] {
            self.across(along_y, reach, 0.0, |o, s, d| *o += s * w[d]);
        }
    }

    /// The closed surface around everything above 0, facing out: one corner in each voxel cube the
    /// surface passes through, in the middle of where it crosses the cube's edges.
    fn surface(&self, b: &SkinBox) -> Vec<[Vec3; 3]> {
        let [nx, ny, nz] = self.n;
        let step = [1, nx, nx * ny];
        let mut corner = vec![Vec3::ZERO; self.v.len()];
        let mut crossed = Vec::new();
        for z in 0..nz - 1 {
            for y in 0..ny - 1 {
                let row = nx * (y + ny * z);
                let rows = [row, row + step[1], row + step[2], row + step[1] + step[2]].map(|i| &self.v[i..i + nx]);
                for x in 0..nx - 1 {
                    let c: [f32; 8] = std::array::from_fn(|k| rows[k >> 1][x + (k & 1)]);
                    let inside = c.iter().filter(|v| **v > 0.0).count();
                    if inside == 0 || inside == 8 {
                        continue;
                    }
                    let (mut sum, mut count) = (Vec3::ZERO, 0.0);
                    for k in 0..8usize {
                        for axis in 0..3 {
                            let l = k | 1 << axis;
                            if l != k && (c[k] > 0.0) != (c[l] > 0.0) {
                                let mut p = Vec3::new((k & 1) as f32, (k >> 1 & 1) as f32, (k >> 2) as f32);
                                p[axis] = c[k] / (c[k] - c[l]);
                                sum += p;
                                count += 1.0;
                            }
                        }
                    }
                    corner[row + x] = b.lo + (Vec3::new(x as f32, y as f32, z as f32) + sum / count) * b.voxel;
                    crossed.push([x, y, z]);
                }
            }
        }
        // Each voxel edge the surface crosses has four cubes around it: their corners make a face.
        let mut out = Vec::with_capacity(crossed.len() * 2);
        for p in crossed {
            let i = p[0] + nx * (p[1] + ny * p[2]);
            for axis in 0..3 {
                let (u, w) = ((axis + 1) % 3, (axis + 2) % 3);
                if p[u] == 0 || p[w] == 0 || (self.v[i] > 0.0) == (self.v[i + step[axis]] > 0.0) {
                    continue;
                }
                let mut q = [i - step[u] - step[w], i - step[w], i, i - step[u]].map(|c| corner[c]);
                if self.v[i] <= 0.0 {
                    q.swap(1, 3);
                }
                out.extend([[q[0], q[1], q[2]], [q[0], q[2], q[3]]]);
            }
        }
        out
    }
}

/// A closed, rounded skin `out` mm around everything `solid` fills in, with steps smaller than
/// about `smooth` mm evened out. Stays a voxel clear of everything `keep_off` fills in. The box
/// must leave room for the skin.
pub fn rounded_skin(b: SkinBox, out: f32, smooth: f32, solid: impl Fn(&mut Row), keep_off: impl Fn(&mut Row)) -> Vec<[Vec3; 3]> {
    let n = ((b.hi - b.lo) / b.voxel).ceil().max(Vec3::ONE).to_array().map(|n| n as usize + 1);
    // The outermost voxel's middle lies half a voxel inside the solid, on average.
    let out = out / b.voxel + 0.5;
    let sigma = (smooth / b.voxel).max(0.5);
    let Some(near) = Field::new(&b, n, solid) else { return Vec::new() };
    // The smoothing mixes in what lies a little further out than the skin.
    let mut skin = near.distances((out + sigma * 2.0).ceil() as usize);
    skin.v.iter_mut().for_each(|d| *d = out - *d);
    skin.blur(sigma);
    if let Some(other) = Field::new(&b, n, keep_off) {
        let away = other.distances(out.ceil() as usize + 2);
        skin.v.iter_mut().zip(&away.v).for_each(|(s, d)| *s = s.min(d - 1.0));
    }
    skin.surface(&b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// The volume a closed set of triangles holds, after checking that it is closed: every edge
    /// is used as often one way as the other.
    fn volume(tris: &[[Vec3; 3]]) -> f32 {
        let mut edges: HashMap<([u32; 3], [u32; 3]), i32> = HashMap::new();
        let bits = |v: Vec3| v.to_array().map(f32::to_bits);
        for t in tris {
            for k in 0..3 {
                let (a, b) = (bits(t[k]), bits(t[(k + 1) % 3]));
                *edges.entry(if a < b { (a, b) } else { (b, a) }).or_default() += if a < b { 1 } else { -1 };
            }
        }
        assert!(edges.values().all(|n| *n == 0), "the skin has holes");
        tris.iter().map(|t| t[0].dot(t[1].cross(t[2])) / 6.0).sum()
    }

    const BOX: SkinBox = SkinBox { lo: Vec3::splat(-1.5), hi: Vec3::splat(1.5), voxel: 0.05 };

    /// Fills in a ball around the middle.
    fn ball(r: f32) -> impl Fn(&mut Row) {
        move |row| {
            let half = (r * r - row.y * row.y - row.z * row.z).max(0.0).sqrt();
            row.fill(-half, half);
        }
    }

    #[test]
    fn a_ball_gets_a_slightly_larger_ball() {
        let skin = rounded_skin(BOX, 0.1, 0.07, ball(1.0), |_| ());
        let v = volume(&skin);
        assert!((v / (4.0 / 3.0 * std::f32::consts::PI * 1.1f32.powi(3)) - 1.0).abs() < 0.06, "{v}");
        for p in skin.iter().flatten() {
            assert!((p.length() - 1.1).abs() < 0.05, "{p:?} is {} from the middle", p.length());
        }
    }

    #[test]
    fn the_skin_keeps_clear_of_a_wall_beside_it() {
        let skin = rounded_skin(BOX, 0.1, 0.07, ball(1.0), |row| row.fill(1.02, 2.0));
        assert!(volume(&skin) > 0.0);
        assert!(skin.iter().flatten().all(|p| p.x < 1.02), "the skin reaches into the wall");
    }

    #[test]
    fn nothing_solid_gets_no_skin() {
        assert!(rounded_skin(BOX, 0.1, 0.07, |_| (), |_| ()).is_empty());
    }
}
