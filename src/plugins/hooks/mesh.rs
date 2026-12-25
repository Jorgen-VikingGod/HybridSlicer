//! Model plugins. A `generator` makes a model from its values; a `mesh-tool` gets a model and
//! hands back a changed one. Models go both ways in a small binary form, `HSM1`:
//!
//! ```text
//! "HSM1", u32 vertex count, u32 triangle count,
//! the vertices as f32 x, y, z, then the triangles as u32 a, b, c   (all little-endian)
//! ```

use super::super::manifest::Kind;
use super::super::sandbox::{Budget, Hooks};
use super::super::Plugin;
use crate::mesh::Mesh;
use glam::Vec3;
use serde_json::{Map, Value};

pub const MAGIC: &[u8; 4] = b"HSM1";
/// The largest model a plugin may hand back.
pub const MAX_TRIANGLES: usize = 4_000_000;
pub const MAX_VERTICES: usize = 6_000_000;

/// A model in the plugin's binary form.
pub fn encode(m: &Mesh) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + m.v.len() * 12 + m.t.len() * 12);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(m.v.len() as u32).to_le_bytes());
    out.extend_from_slice(&(m.t.len() as u32).to_le_bytes());
    for v in &m.v {
        for c in v.to_array() {
            out.extend_from_slice(&c.to_le_bytes());
        }
    }
    for t in &m.t {
        for i in t {
            out.extend_from_slice(&i.to_le_bytes());
        }
    }
    out
}

/// Reads a model a plugin handed back, checking every number before it is used.
pub fn decode(b: &[u8]) -> Result<Mesh, String> {
    if b.len() < 12 || &b[0..4] != MAGIC {
        return Err("the model doesn't start with \"HSM1\"".into());
    }
    let four = |at: usize| [b[at], b[at + 1], b[at + 2], b[at + 3]];
    let word = |at: usize| u32::from_le_bytes(four(at));
    let (nv, nt) = (word(4) as usize, word(8) as usize);
    if nt == 0 {
        return Err("the model has no triangles".into());
    }
    if nv > MAX_VERTICES || nt > MAX_TRIANGLES {
        return Err(format!("a model may have at most {MAX_VERTICES} points and {MAX_TRIANGLES} triangles"));
    }
    if b.len() != 12 + nv * 12 + nt * 12 {
        return Err(format!("{nv} points and {nt} triangles need {} bytes, not {}", 12 + nv * 12 + nt * 12, b.len()));
    }
    let mut m = Mesh { v: Vec::with_capacity(nv), t: Vec::with_capacity(nt) };
    for k in 0..nv {
        let at = 12 + k * 12;
        let c = |i: usize| f32::from_le_bytes(four(at + i * 4));
        let v = Vec3::new(c(0), c(1), c(2));
        if !v.is_finite() || v.abs().max_element() > 1e5 {
            return Err("every point must be within 100 m".into());
        }
        m.v.push(v);
    }
    let base = 12 + nv * 12;
    for k in 0..nt {
        let t = [word(base + k * 12), word(base + k * 12 + 4), word(base + k * 12 + 8)];
        if t.iter().any(|&i| i as usize >= nv) {
            return Err(format!("triangle {k} names a point that doesn't exist"));
        }
        m.t.push(t);
    }
    Ok(m)
}

/// What a model plugin is told besides its values.
pub fn context(kind: Kind, target: &str, printer: &str, bed: [f32; 3]) -> Value {
    let kind = if kind == Kind::Generator { "generator" } else { "mesh-tool" };
    serde_json::json!({"kind": kind, "target": target, "printer": printer, "bed": bed})
}

/// Runs a generator: its model, in mm.
pub fn generate(p: &Plugin, params: &Map<String, Value>, context: Value, hooks: &Hooks) -> Result<Mesh, String> {
    let out = p.run(&[], params, context, Budget::heavy(0), hooks)?;
    decode(&out).map_err(|e| format!("The plugin {} made a model that can't be used: {e}.", p.manifest.name))
}

/// Runs a mesh tool on `mesh`: the changed model, in the same coordinates.
pub fn transform(p: &Plugin, mesh: &Mesh, params: &Map<String, Value>, context: Value, hooks: &Hooks) -> Result<Mesh, String> {
    let input = encode(mesh);
    let out = p.run(&input, params, context, Budget::heavy(input.len()), hooks)?;
    decode(&out).map_err(|e| format!("The plugin {} handed back a model that can't be used: {e}.", p.manifest.name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::testing::{manifest, module, ECHO};
    use std::path::PathBuf;

    #[test]
    fn models_go_both_ways_and_bad_ones_are_refused() {
        let m = crate::mesh::make_box(Vec3::new(10.0, 20.0, 30.0));
        let b = encode(&m);
        assert_eq!(b.len(), 12 + m.v.len() * 12 + m.t.len() * 12);
        let back = decode(&b).unwrap();
        assert_eq!((back.v, back.t), (m.v.clone(), m.t.clone()));
        let mut bad = b.clone();
        let last = bad.len() - 4;
        bad[last..].copy_from_slice(&(m.v.len() as u32).to_le_bytes());
        assert!(decode(&bad).unwrap_err().contains("doesn't exist"));
        assert!(decode(&b[..b.len() - 1]).is_err());
        assert!(decode(b"HSM2").is_err());
        let mut far = b.clone();
        far[12..16].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(decode(&far).is_err());

        // A mesh tool that hands its input back leaves the model as it was.
        let p = Plugin::from_bytes(&module(&manifest("org.test.m", "mesh-tool", ""), ECHO), PathBuf::new()).unwrap();
        let same = transform(&p, &m, &Map::new(), Value::Null, &Hooks::default()).unwrap();
        assert_eq!(same.t, m.t);
    }

    fn fixture(name: &str) -> Plugin {
        Plugin::from_file(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugins").join(name)).unwrap()
    }

    /// The Stair steps example makes a closed block of the size its values give, and the
    /// Subdivide example quadruples the triangles of a model without changing its shape.
    #[test]
    fn the_example_model_plugins_make_and_change_closed_models() {
        let gen = fixture("stair_steps.wasm");
        assert_eq!(gen.manifest.kind, Kind::Generator);
        let params = gen.manifest.resolve(serde_json::json!({"steps": 4, "step_height": 3, "step_depth": 5, "width": 10}).as_object().unwrap()).unwrap();
        let m = generate(&gen, &params, context(Kind::Generator, "run", "fdm", [220.0, 220.0, 250.0]), &Hooks::default()).unwrap();
        let r = m.report();
        assert!(r.is_clean(), "{r:?}");
        assert_eq!(r.shells, 1);
        // 4 + 3 + 2 + 1 columns of 5 x 10 x 3 mm.
        assert!((m.volume() - 10.0 * 5.0 * 3.0 * 10.0).abs() < 0.01, "volume {}", m.volume());
        let (lo, hi) = m.bounds();
        assert_eq!((lo, hi), (Vec3::ZERO, Vec3::new(20.0, 10.0, 12.0)));

        let tool = fixture("subdivide.wasm");
        let params = tool.manifest.resolve(serde_json::json!({"times": 2}).as_object().unwrap()).unwrap();
        let fine = transform(&tool, &m, &params, context(Kind::MeshTool, "run", "fdm", [220.0, 220.0, 250.0]), &Hooks::default()).unwrap();
        assert_eq!(fine.t.len(), m.t.len() * 16);
        assert!(fine.report().is_clean());
        assert!((fine.volume() - m.volume()).abs() < 0.01);
        assert_eq!(fine.bounds(), m.bounds());
    }
}
