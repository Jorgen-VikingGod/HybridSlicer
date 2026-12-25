//! Support plugins: a plugin of kind `support` builds the supports of each model, as a support
//! type of its own. It is handed one model at a time, already where it prints, and answers
//! with the supports as a model whose triangles each say how they print.
//!
//! ```text
//! input:  "HSS1", u32 header length, the header JSON, u32 blob count (1),
//!         then each blob with its u32 length first: the model as HSM1
//! answer: "HSO1", u32 header length, the header JSON, u32 blob count (0 or 2),
//!         then each blob with its u32 length first: the supports as HSM1,
//!         and one role byte per support triangle (0 part, 1 support, 2 interface)
//! ```
//!
//! The answer's header may hold `warnings`, shown under WORTH CHECKING, `report`, lines that
//! say what was built, shown on the Support tab, and `marks`, faces of the model painted red,
//! amber or blue on the plate (`[{"faces": [..], "tone": "bad"}]`). Other keys are left for
//! later versions and ignored. Answers are kept for the last few models, so slicing again with nothing changed doesn't
//! run a slow plugin again.

use super::super::manifest::Kind;
use super::super::sandbox::{Budget, Hooks};
use super::super::Step;
use crate::mesh::Mesh;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};

pub const INPUT_MAGIC: &[u8; 4] = b"HSS1";
pub const ANSWER_MAGIC: &[u8; 4] = b"HSO1";
/// Lines of `warnings` an answer may hold, and how long each may be.
const MAX_LINES: usize = 50;
const MAX_LINE: usize = 300;
/// How many answers are kept.
const KEPT: usize = 16;

/// How a piece of the supports prints.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    /// Like the model itself, with walls and infill, and joined to it where they touch. Fins
    /// and other supports meant to stay fused to the part until they are cut off.
    Part,
    /// As support: the support pattern, with the support filament.
    Support,
    /// As the dense support right under the model, with the interface filament.
    Interface,
}

impl Role {
    pub fn from_byte(b: u8) -> Option<Role> {
        match b {
            0 => Some(Role::Part),
            1 => Some(Role::Support),
            2 => Some(Role::Interface),
            _ => None,
        }
    }
}

/// What a support plugin answered for one model.
#[derive(Clone, Debug, Default)]
pub struct Answer {
    /// The supports, one mesh per role that has any triangles, in plate coordinates.
    pub pieces: Vec<(Role, Arc<Mesh>)>,
    pub warnings: Vec<String>,
    /// Lines saying what was built, for the Support tab.
    pub report: Vec<String>,
    /// Faces of the model handed in, with how they look on the plate.
    pub marks: Vec<(Vec<u32>, super::super::overlay::Tone)>,
}

/// What the plugin is told about the print besides the model. `levels` are the tops of the
/// print's layers in mm, from the first up, so supports can line up with them.
#[derive(Clone, Debug, Default)]
pub struct Setting {
    pub printer: &'static str,
    pub bed: [f32; 3],
    pub levels: Vec<f64>,
    pub layer_height: f64,
    pub first_layer_height: f64,
    pub nozzle: f64,
    pub line_width: f64,
    pub plate_only: bool,
    pub xy_gap: f64,
    pub z_gap_layers: u32,
}

/// The input for one model.
pub fn input(index: usize, name: &str, mesh: &Mesh, pose: glam::Mat4, s: &Setting, data: &Value) -> Vec<u8> {
    let r = |x: f64| (x * 1e5).round() / 1e5;
    let header = serde_json::json!({
        "object": {"index": index, "name": name, "triangles": mesh.t.len()},
        "printer": s.printer,
        "bed": s.bed,
        "levels": s.levels.iter().map(|&z| r(z)).collect::<Vec<_>>(),
        "layer_height": r(s.layer_height),
        "first_layer_height": r(s.first_layer_height),
        "nozzle": r(s.nozzle),
        "line_width": r(s.line_width),
        "plate_only": s.plate_only,
        "xy_gap": r(s.xy_gap),
        "z_gap_layers": s.z_gap_layers,
        "data": data,
        "pose": pose.to_cols_array().iter().map(|&x| r(x as f64)).collect::<Vec<_>>(),
    });
    let model = super::mesh::encode(mesh);
    super::export::container_with(INPUT_MAGIC, &header, &[&model])
}

/// Reads an answer, checking every part before it is used.
pub fn read_answer(b: &[u8]) -> Result<Answer, String> {
    if b.len() < 8 || &b[0..4] != ANSWER_MAGIC {
        return Err("the answer doesn't start with \"HSO1\"".into());
    }
    let word = |at: usize| -> Result<usize, String> { b.get(at..).and_then(|w| w.first_chunk()).map(|w| u32::from_le_bytes(*w) as usize).ok_or_else(|| "the answer ends too early".to_string()) };
    let head_len = word(4)?;
    let head = b.get(8..8 + head_len).ok_or("the answer ends inside its header")?;
    let header: Value = serde_json::from_slice(head).map_err(|e| format!("its header isn't JSON: {e}"))?;
    let header = header.as_object().ok_or("its header must be a JSON object")?;
    let mut at = 8 + head_len;
    let count = word(at)?;
    at += 4;
    let mut blobs = Vec::new();
    for _ in 0..count.min(3) {
        let len = word(at)?;
        blobs.push(b.get(at + 4..at + 4 + len).ok_or("the answer ends inside a part")?);
        at += 4 + len;
    }
    if count != 0 && count != 2 {
        return Err(format!("it has {count} parts; an answer has none (no supports) or two (the supports and their roles)"));
    }
    if at != b.len() {
        return Err("there is more after its last part".into());
    }
    let lines = |key: &str| -> Result<Vec<String>, String> {
        let Some(v) = header.get(key) else { return Ok(Vec::new()) };
        let list = v.as_array().ok_or_else(|| format!("\"{key}\" must be a list of texts"))?;
        if list.len() > MAX_LINES {
            return Err(format!("\"{key}\" may hold at most {MAX_LINES} lines"));
        }
        list.iter().map(|l| l.as_str().map(|s| s.chars().take(MAX_LINE).collect()).ok_or_else(|| format!("\"{key}\" must be a list of texts"))).collect()
    };
    let marks = match header.get("marks") {
        Some(v) => super::super::overlay::parse_marks(v)?,
        None => Vec::new(),
    };
    let mut answer = Answer { warnings: lines("warnings")?, report: lines("report")?, marks, ..Answer::default() };
    if blobs.len() == 2 {
        let mesh = super::mesh::decode(blobs[0])?;
        let roles = blobs[1];
        if roles.len() != mesh.t.len() {
            return Err(format!("it gives {} roles for {} triangles; it needs one byte per triangle", roles.len(), mesh.t.len()));
        }
        for role in [Role::Part, Role::Support, Role::Interface] {
            let picked: Vec<[u32; 3]> = mesh.t.iter().zip(roles).filter(|(_, &r)| Role::from_byte(r) == Some(role)).map(|(t, _)| *t).collect();
            if !picked.is_empty() {
                answer.pieces.push((role, Arc::new(Mesh { v: mesh.v.clone(), t: picked })));
            }
        }
        if let Some(r) = roles.iter().find(|&&r| Role::from_byte(r).is_none()) {
            return Err(format!("a triangle has the role {r}; roles are 0 (part), 1 (support) and 2 (interface)"));
        }
    }
    Ok(answer)
}

/// Answers kept by what was asked: the plugin, its values and the whole input.
fn kept() -> &'static Mutex<Vec<(String, Arc<Answer>)>> {
    static KEPT_ANSWERS: Mutex<Vec<(String, Arc<Answer>)>> = Mutex::new(Vec::new());
    &KEPT_ANSWERS
}

fn key(step: &Step, input: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(step.plugin.hash.as_bytes());
    h.update([0]);
    h.update(serde_json::to_vec(&step.params).unwrap_or_default());
    h.update([0]);
    h.update(input);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The answer kept for this input, if there is one.
pub fn kept_answer(step: &Step, input: &[u8]) -> Option<Arc<Answer>> {
    let k = key(step, input);
    kept().lock().ok()?.iter().find(|(key, _)| *key == k).map(|(_, a)| Arc::clone(a))
}

/// Runs the support plugin of `step` on one model, or gives the answer kept from the last
/// time it was asked the same.
pub fn run(step: &Step, input: &[u8], hooks: &Hooks) -> Result<Arc<Answer>, String> {
    let p = &step.plugin;
    if p.manifest.kind != Kind::Support {
        return Err(format!("The plugin {} doesn't build supports.", p.manifest.name));
    }
    if let Some(a) = kept_answer(step, input) {
        return Ok(a);
    }
    let k = key(step, input);
    let context = serde_json::json!({"kind": "support"});
    let out = p.run(input, &step.params, context, Budget::heavy(input.len()), hooks)?;
    let answer = Arc::new(read_answer(&out).map_err(|e| format!("The plugin {} handed back supports that can't be used: {e}.", p.manifest.name))?);
    if let Ok(mut list) = kept().lock() {
        list.retain(|(key, _)| *key != k);
        list.push((k, Arc::clone(&answer)));
        if list.len() > KEPT {
            list.remove(0);
        }
    }
    Ok(answer)
}

/// The support step a print uses, if its support type is a plugin: that plugin with the
/// print's values for it. A plugin that isn't installed, or doesn't build supports for this
/// kind of printer, comes back as a warning, and the print has no supports.
pub fn step(set: &super::super::PluginSet, id: &str, uses: &std::collections::BTreeMap<String, crate::profiles::PluginUse>, resin: bool) -> Result<(Option<Step>, Option<String>), String> {
    if id.is_empty() {
        return Ok((None, Some("The support type is a plugin, but no plugin is picked, so the print has no supports.".into())));
    }
    match set.get(id) {
        Some(p) if p.manifest.kind == Kind::Support && p.manifest.printer.shows(resin) => {
            let params = p.manifest.resolve(&uses.get(id).map(|u| u.params.clone()).unwrap_or_default())?;
            Ok((Some(Step { plugin: Arc::clone(p), params }), None))
        }
        Some(p) => Ok((None, Some(format!("The plugin {} doesn't build supports for this printer, so the print has no supports.", p.manifest.name)))),
        None => Ok((None, Some(format!("The supports come from the plugin {id}, which isn't installed, so the print has no supports.")))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(header: &str, blobs: &[&[u8]]) -> Vec<u8> {
        super::super::export::container_with(ANSWER_MAGIC, &serde_json::from_str(header).unwrap(), blobs)
    }

    /// An answer comes apart into one mesh per role, and every wrong part is refused.
    #[test]
    fn answers_are_read_and_checked() {
        let block = crate::mesh::make_box(glam::Vec3::new(4.0, 4.0, 4.0));
        let m = super::super::mesh::encode(&block);
        let mut roles = vec![1u8; block.t.len()];
        roles[0] = 2;
        roles[1] = 2;
        let a = read_answer(&answer(r#"{"warnings":["Hm"],"report":["4 pillars"],"marks":[{"faces":[1,2],"tone":"bad"}],"later":1}"#, &[&m, &roles])).unwrap();
        assert_eq!(a.warnings, vec!["Hm".to_string()]);
        assert_eq!(a.report, vec!["4 pillars".to_string()]);
        assert_eq!(a.marks, vec![(vec![1, 2], super::super::super::overlay::Tone::Bad)]);
        assert_eq!(a.pieces.len(), 2);
        assert_eq!((a.pieces[0].0, a.pieces[0].1.t.len()), (Role::Support, block.t.len() - 2));
        assert_eq!((a.pieces[1].0, a.pieces[1].1.t.len()), (Role::Interface, 2));
        // No supports at all.
        assert!(read_answer(&answer("{}", &[])).unwrap().pieces.is_empty());

        let wrong = |b: Vec<u8>| read_answer(&b).unwrap_err();
        assert!(wrong(answer("{}", &[&m])).contains("two"));
        assert!(wrong(answer("{}", &[&m, &roles[1..]])).contains("one byte per triangle"));
        let mut bad_roles = roles.clone();
        bad_roles[5] = 7;
        assert!(wrong(answer("{}", &[&m, &bad_roles])).contains("role 7"));
        assert!(wrong(answer(r#"{"warnings":"one"}"#, &[])).contains("list of texts"));
        assert!(wrong(answer(r#"[1]"#, &[])).contains("JSON object"));
        assert!(wrong(answer(r#"{"marks":[{"faces":"all"}]}"#, &[])).contains("faces"));
        let mut long = answer("{}", &[]);
        long.push(0);
        assert!(wrong(long).contains("more after"));
        assert!(wrong(b"HSO2".to_vec()).contains("HSO1"));
    }
}
