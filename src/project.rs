//! Saving and loading projects, previews for printer screens, and sending
//! finished files to network printers.

use crate::mesh::{parse_stl, Mesh};
use crate::profiles::{FdmPrinter, FdmProcess, Filament, HostKind, ResinMaterial, ResinPrinter, ResinProcess};
use crate::resin::links::SupportLink;
use crate::resin::supports::SupportPoint;
use crate::scene::{DrainHole, Plate, PlateObject};
use glam::{Quat, Vec3};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use craft_zip::Compression::Deflated;

/// The file extension of a project.
pub const EXTENSION: &str = "hsproject";

/// What projects were called up to 0.29, while the program was HybridSliceCraft. Still opened.
pub const OLD_EXTENSION: &str = "hscproject";

/// Whether `path` names a project file, by its extension (either name, in any case).
pub fn is_project(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION) || e.eq_ignore_ascii_case(OLD_EXTENSION))
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct SavedObject {
    name: String,
    file: String,
    pivot: [f32; 3],
    pos: [f32; 3],
    rot: [f32; 4],
    scale: [f32; 3],
    extruder: usize,
    infill_extruder: Option<usize>,
    inner_wall_extruder: Option<usize>,
    solid_infill_extruder: Option<usize>,
    top_surface_extruder: Option<usize>,
    bottom_surface_extruder: Option<usize>,
    support_extruder: Option<usize>,
    support_interface_extruder: Option<usize>,
    flow: f32,
    infill: Option<f32>,
    walls: Option<u32>,
    pressure_advance: Option<f32>,
    #[serde(default)]
    brim: Option<f32>,
    #[serde(default)]
    ranges: Vec<crate::profiles::LayerRange>,
    #[serde(default)]
    parts: Vec<crate::profiles::ModifierPart>,
    visible: bool,
    support_points: Vec<SupportPoint>,
    #[serde(default)]
    support_links: Vec<SupportLink>,
    holes: Vec<DrainHole>,
    /// Name of the file holding one paint number per triangle, if painted.
    paint_file: Option<String>,
    paint_depth: Option<f32>,
    /// Name of the file holding support, seam and fuzzy skin marks, if any.
    #[serde(default)]
    marks_file: Option<String>,
    /// What plugins keep on the model, by plugin id.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    plugin_data: std::collections::BTreeMap<String, serde_json::Value>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct SavedProject {
    version: u32,
    resin_mode: bool,
    plates: Vec<Vec<SavedObject>>,
    /// Layer actions of each plate, in the same order as `plates`.
    layer_actions: Vec<Vec<crate::fdm::LayerAction>>,
    fdm_printer: FdmPrinter,
    fdm_process: FdmProcess,
    filaments: Vec<Filament>,
    mixes: Vec<crate::mixing::MixedFilament>,
    resin_printer: ResinPrinter,
    resin_process: ResinProcess,
    resin: ResinMaterial,
}

pub struct ProjectSettings {
    pub resin_mode: bool,
    pub fdm_printer: FdmPrinter,
    pub fdm_process: FdmProcess,
    pub filaments: Vec<Filament>,
    pub mixes: Vec<crate::mixing::MixedFilament>,
    pub resin_printer: ResinPrinter,
    pub resin_process: ResinProcess,
    pub resin: ResinMaterial,
}

pub fn save(path: &Path, plates: &[Plate], s: &ProjectSettings) -> Result<(), String> {
    crate::save::write_with(path, |file| write_project(file, plates, s))
}

fn write_project(file: &mut std::fs::File, plates: &[Plate], s: &ProjectSettings) -> Result<(), String> {
    let mut zip = craft_zip::Writer::to_writer(std::io::BufWriter::new(file));
    let mut saved = Vec::new();
    let mut next = 0usize;
    for plate in plates {
        let mut list = Vec::new();
        for o in &plate.objects {
            let file = format!("meshes/{next}.stl");
            next += 1;
            zip.add(&file, &o.mesh.stl_bytes()?, Deflated).map_err(|e| e.to_string())?;
            let mut paint_file = None;
            if let Some(p) = o.paint.as_ref().filter(|p| p.len() == o.mesh.t.len()) {
                let name = format!("paint/{}.bin", next - 1);
                zip.add(&name, p, Deflated).map_err(|e| e.to_string())?;
                paint_file = Some(name);
            }
            let mut marks_file = None;
            if let Some(p) = o.marks.as_ref().filter(|p| p.len() == o.mesh.t.len()) {
                let name = format!("marks/{}.bin", next - 1);
                zip.add(&name, p, Deflated).map_err(|e| e.to_string())?;
                marks_file = Some(name);
            }
            list.push(SavedObject {
                name: o.name.clone(),
                file,
                pivot: o.pivot.to_array(),
                pos: o.pos.to_array(),
                rot: o.rot.to_array(),
                scale: o.scale.to_array(),
                extruder: o.extruder,
                infill_extruder: o.infill_extruder,
                inner_wall_extruder: o.inner_wall_extruder,
                solid_infill_extruder: o.solid_infill_extruder,
                top_surface_extruder: o.top_surface_extruder,
                bottom_surface_extruder: o.bottom_surface_extruder,
                support_extruder: o.support_extruder,
                support_interface_extruder: o.support_interface_extruder,
                flow: o.flow,
                infill: o.infill,
                walls: o.walls,
                pressure_advance: o.pressure_advance,
                brim: o.brim,
                ranges: o.ranges.clone(),
                parts: o.parts.clone(),
                visible: o.visible,
                support_points: o.support_points.clone(),
                support_links: o.support_links.clone(),
                holes: o.holes.clone(),
                paint_file,
                paint_depth: Some(o.paint_depth),
                marks_file,
                plugin_data: o.plugin_data.clone(),
            });
        }
        saved.push(list);
    }
    let project = SavedProject {
        version: 1,
        resin_mode: s.resin_mode,
        plates: saved,
        layer_actions: plates.iter().map(|p| p.layer_actions.clone()).collect(),
        fdm_printer: s.fdm_printer.clone(),
        fdm_process: s.fdm_process.clone(),
        filaments: s.filaments.clone(),
        mixes: s.mixes.clone(),
        resin_printer: s.resin_printer.clone(),
        resin_process: s.resin_process.clone(),
        resin: s.resin.clone(),
    };
    let text = serde_json::to_vec_pretty(&project).map_err(|e| e.to_string())?;
    zip.add("project.json", &text, Deflated).map_err(|e| e.to_string())?;
    zip.finish_into().map_err(|e| e.to_string())?.flush().map_err(|e| e.to_string())
}

/// The largest part of a project read back: a mesh of about 40 million triangles.
const MAX_PART: u64 = 2 << 30;

pub fn load(path: &Path) -> Result<(Vec<Plate>, ProjectSettings), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("couldn't open the file: {e}"))?;
    // A project is read within bounds, so a damaged or hostile file can't fill the memory.
    let limits = craft_zip::Limits { max_entries: 100_000, max_total_bytes: 8 << 30 };
    let mut zip = craft_zip::Archive::open(&bytes, limits).map_err(|_| "This isn't a readable project file.".to_string())?;
    let text = zip
        .read("project.json", 256 << 20)
        .map_err(|e| e.to_string())?
        .ok_or("This project file has no settings inside.")?;
    let project: SavedProject = serde_json::from_slice(&text).map_err(|e| format!("couldn't read the project settings: {e}"))?;
    let mut plates = Vec::new();
    for list in project.plates {
        let mut plate = Plate::default();
        for s in list {
            let bytes = zip
                .read(&s.file, MAX_PART)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("the model {} is missing from the project", s.name))?;
            let mut mesh: Mesh = parse_stl(&bytes)?;
            let kept = mesh.weld_tracked(1e-4);
            // Paint is stored per triangle of the saved mesh; follow the welding.
            let mut paint: Option<Vec<u8>> = None;
            if let Some(name) = &s.paint_file {
                let raw = zip.read(name, MAX_PART).ok().flatten().unwrap_or_default();
                if raw.len() == kept.len() {
                    paint = Some(raw.iter().zip(&kept).filter(|(_, k)| **k).map(|(v, _)| *v).collect());
                }
            }
            let mut marks: Option<Vec<u8>> = None;
            if let Some(name) = &s.marks_file {
                let raw = zip.read(name, MAX_PART).ok().flatten().unwrap_or_default();
                if raw.len() == kept.len() {
                    marks = Some(raw.iter().zip(&kept).filter(|(_, k)| **k).map(|(v, _)| *v).collect());
                }
            }
            let mut o = PlateObject::new(s.name, mesh);
            o.pivot = Vec3::from(s.pivot);
            o.pos = Vec3::from(s.pos);
            o.rot = Quat::from_array(s.rot).normalize();
            o.scale = Vec3::from(s.scale);
            o.extruder = s.extruder;
            o.infill_extruder = s.infill_extruder;
            o.inner_wall_extruder = s.inner_wall_extruder;
            o.solid_infill_extruder = s.solid_infill_extruder;
            o.top_surface_extruder = s.top_surface_extruder;
            o.bottom_surface_extruder = s.bottom_surface_extruder;
            o.support_extruder = s.support_extruder;
            o.support_interface_extruder = s.support_interface_extruder;
            o.flow = s.flow;
            o.infill = s.infill;
            o.walls = s.walls;
            o.pressure_advance = s.pressure_advance;
            o.brim = s.brim;
            o.ranges = s.ranges;
            o.parts = s.parts;
            o.visible = s.visible;
            o.support_points = s.support_points;
            o.support_links = s.support_links;
            o.holes = s.holes;
            o.plugin_data = s.plugin_data;
            if let Some(d) = s.paint_depth.filter(|d| *d > 0.0) {
                o.paint_depth = d;
            }
            o.paint = paint.map(Arc::new);
            o.marks = marks.map(Arc::new);
            o.refresh_paint();
            plate.objects.push(o);
        }
        plate.layer_actions = project.layer_actions.get(plates.len()).cloned().unwrap_or_default();
        plates.push(plate);
    }
    if plates.is_empty() {
        plates.push(Plate::default());
    }
    Ok((
        plates,
        ProjectSettings {
            resin_mode: project.resin_mode,
            fdm_printer: project.fdm_printer,
            fdm_process: project.fdm_process,
            filaments: project.filaments,
            mixes: project.mixes,
            resin_printer: project.resin_printer,
            resin_process: project.resin_process,
            resin: project.resin,
        },
    ))
}

// ---------------------------------------------------------------- thumbnails

/// A quick processor-only picture of the models for printer screens and files.
/// Returns an RGB image.
pub fn render_thumbnail(meshes: &[Arc<Mesh>], width: u32, height: u32, tint: [u8; 3]) -> (u32, u32, Vec<u8>) {
    let (w, h) = (width as usize, height as usize);
    let mut mn = Vec3::splat(f32::MAX);
    let mut mx = Vec3::splat(f32::MIN);
    for m in meshes {
        let (a, b) = m.bounds();
        mn = mn.min(a);
        mx = mx.max(b);
    }
    let center = (mn + mx) * 0.5;
    let view = |p: Vec3| -> Vec3 {
        // A three-quarter view from the front right, looking down.
        let d = p - center;
        let (s, c) = (35f32.to_radians().sin(), 35f32.to_radians().cos());
        let x = d.x * c + d.y * s;
        let y = -d.x * s + d.y * c;
        let (se, ce) = (30f32.to_radians().sin(), 30f32.to_radians().cos());
        Vec3::new(x, y * se + d.z * ce, y * ce - d.z * se)
    };
    let corners: Vec<Vec3> = (0..8)
        .map(|i| {
            view(Vec3::new(
                if i & 1 == 0 { mn.x } else { mx.x },
                if i & 2 == 0 { mn.y } else { mx.y },
                if i & 4 == 0 { mn.z } else { mx.z },
            ))
        })
        .collect();
    let (mut vx, mut vy) = (1e-3f32, 1e-3f32);
    for c in &corners {
        vx = vx.max(c.x.abs());
        vy = vy.max(c.y.abs());
    }
    let scale = (w as f32 * 0.46 / vx).min(h as f32 * 0.46 / vy);
    let mut depth = vec![f32::MAX; w * h];
    let mut rgb = vec![0u8; w * h * 3];
    for (i, px) in rgb.chunks_exact_mut(3).enumerate() {
        let t = (i / w) as f32 / h as f32;
        let v = (34.0 + 18.0 * (1.0 - t)) as u8;
        px.copy_from_slice(&[v, v + 2, v + 6]);
    }
    let light = Vec3::new(-0.4, 0.5, -0.76).normalize();
    for m in meshes {
        let projected: Vec<Vec3> = m
            .v
            .par_iter()
            .map(|p| {
                let q = view(*p);
                Vec3::new(w as f32 * 0.5 + q.x * scale, h as f32 * 0.5 - q.y * scale, q.z)
            })
            .collect();
        for t in &m.t {
            let (a, b, c) = (projected[t[0] as usize], projected[t[1] as usize], projected[t[2] as usize]);
            let area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
            if area >= 0.0 {
                continue;
            }
            let (va, vb, vc) = (view(m.v[t[0] as usize]), view(m.v[t[1] as usize]), view(m.v[t[2] as usize]));
            let n = (vb - va).cross(vc - va).normalize_or_zero();
            let shade = 0.45 + 0.55 * n.dot(light).abs();
            let x0 = a.x.min(b.x).min(c.x).floor().max(0.0) as usize;
            let x1 = (a.x.max(b.x).max(c.x).ceil() as usize).min(w.saturating_sub(1));
            let y0 = a.y.min(b.y).min(c.y).floor().max(0.0) as usize;
            let y1 = (a.y.max(b.y).max(c.y).ceil() as usize).min(h.saturating_sub(1));
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    let w0 = ((b.x - px) * (c.y - py) - (b.y - py) * (c.x - px)) / area;
                    let w1 = ((c.x - px) * (a.y - py) - (c.y - py) * (a.x - px)) / area;
                    let w2 = 1.0 - w0 - w1;
                    if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                        continue;
                    }
                    let z = w0 * a.z + w1 * b.z + w2 * c.z;
                    let i = x + y * w;
                    if z < depth[i] {
                        depth[i] = z;
                        rgb[i * 3] = (tint[0] as f32 * shade).min(255.0) as u8;
                        rgb[i * 3 + 1] = (tint[1] as f32 * shade).min(255.0) as u8;
                        rgb[i * 3 + 2] = (tint[2] as f32 * shade).min(255.0) as u8;
                    }
                }
            }
        }
    }
    (width, height, rgb)
}

// ------------------------------------------------------------------ network

/// Upload a file to a printer on the local network (see [`crate::network`]).
pub fn send_to_printer(kind: HostKind, host: &str, api_key: &str, filename: &str, content: &[u8]) -> Result<String, String> {
    crate::network::send(kind, host, api_key, filename, content)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::make_box;

    #[test]
    fn project_round_trip() {
        let mut o = PlateObject::new("Thing", make_box(Vec3::new(5.0, 6.0, 7.0)));
        // A painted corner, so the paint has to survive saving too.
        o.paint_at(Vec3::new(0.0, 0.0, 3.5), 0, crate::scene::PaintOp::Brush { radius: 1.5, value: 2 }, crate::scene::Channel::Filament);
        let painted_before = o.paint.as_ref().map(|p| p.iter().filter(|v| **v == 2).count()).unwrap_or(0);
        o.paint_at(Vec3::new(0.0, 0.0, -3.5), 0, crate::scene::PaintOp::Brush { radius: 1.5, value: crate::paint::SUPPORT_BLOCKER }, crate::scene::Channel::Marks);
        let marked_before = o.marks.as_ref().map(|p| p.iter().filter(|v| **v == crate::paint::SUPPORT_BLOCKER).count()).unwrap_or(0);
        assert!(marked_before > 0);
        assert_eq!(o.paint.as_ref().map(|p| p.len()), Some(o.mesh.t.len()), "both kinds of paint follow a split triangle");
        let tris_before = o.mesh.t.len();
        assert!(painted_before > 0);
        o.pos = Vec3::new(10.0, 20.0, 3.5);
        o.support_points.push(SupportPoint { pos: [1.0, 0.0, -3.5], normal: [0.0, 0.0, -1.0], manual: true, critical: true, size: None, tooth: false, attach: Some([2.0, 0.0, -8.0]) });
        o.support_links = vec![
            SupportLink::Bridge { from: [0.0; 3], from_normal: [0.0, 0.0, 1.0], to: [0.0, 0.0, 4.0], to_normal: [0.0, 0.0, -1.0] },
            SupportLink::Brace { from: [1.0, 0.0, -5.0], to: [2.0, 0.0, -8.0] },
            SupportLink::Kickstand { at: [2.0, 0.0, -8.0] },
        ];
        o.rot = Quat::from_rotation_z(0.5);
        o.scale = Vec3::splat(2.0);
        o.extruder = 1;
        o.inner_wall_extruder = Some(2);
        o.solid_infill_extruder = Some(3);
        o.top_surface_extruder = Some(1);
        o.bottom_surface_extruder = Some(2);
        o.support_extruder = Some(0);
        o.support_interface_extruder = Some(1);
        o.infill = Some(33.0);
        o.brim = Some(0.0);
        o.holes.push(DrainHole { pos: [1.0, 2.0, 3.0], normal: [0.0, 0.0, -1.0], diameter: 3.0, ..Default::default() });
        o.plugin_data.insert("org.test.fins".into(), serde_json::json!({"drawn": [[1, 2, 3]]}));
        let mut plate = Plate::default();
        plate.layer_actions.push(crate::fdm::LayerAction { z: 4.2, kind: crate::fdm::LayerActionKind::Pause });
        plate.layer_actions.push(crate::fdm::LayerAction { z: 6.0, kind: crate::fdm::LayerActionKind::Gcode("M117 hi".into()) });
        plate.objects.push(o);
        let settings = ProjectSettings {
            resin_mode: true,
            fdm_printer: FdmPrinter::default(),
            fdm_process: FdmProcess { layer_height: 0.15, ..Default::default() },
            filaments: vec![Filament::default()],
            mixes: vec![crate::mixing::MixedFilament { name: "1+2".into(), cycle: vec![0, 1, 1], target: Some([200, 100, 50]) }],
            resin_printer: ResinPrinter::default(),
            resin_process: ResinProcess::default(),
            resin: ResinMaterial::default(),
        };
        let dir = std::env::temp_dir().join(format!("lf_proj_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("p.hsproject");
        save(&path, &[plate], &settings).unwrap();
        let (plates, loaded) = load(&path).unwrap();
        assert_eq!(loaded.mixes.len(), 1);
        assert_eq!(loaded.mixes[0].cycle, vec![0, 1, 1]);
        assert_eq!(loaded.mixes[0].target, Some([200, 100, 50]));
        let back = &plates[0].objects[0];
        assert_eq!(back.name, "Thing");
        assert_eq!(back.extruder, 1);
        assert_eq!(
            (back.inner_wall_extruder, back.solid_infill_extruder, back.support_extruder, back.support_interface_extruder),
            (Some(2), Some(3), Some(0), Some(1))
        );
        assert_eq!((back.top_surface_extruder, back.bottom_surface_extruder), (Some(1), Some(2)));
        assert_eq!(back.infill, Some(33.0));
        assert_eq!(back.brim, Some(0.0), "a model without a brim stays without one");
        assert_eq!(plates[0].layer_actions, vec![
            crate::fdm::LayerAction { z: 4.2, kind: crate::fdm::LayerActionKind::Pause },
            crate::fdm::LayerAction { z: 6.0, kind: crate::fdm::LayerActionKind::Gcode("M117 hi".into()) },
        ]);
        assert_eq!(back.holes.len(), 1);
        assert_eq!(back.support_points, plates[0].objects[0].support_points);
        assert_eq!(back.support_links, plates[0].objects[0].support_links);
        assert_eq!(back.plugin_data["org.test.fins"]["drawn"][0][2], 3);
        assert_eq!(back.mesh.t.len(), tris_before);
        let painted_after = back.paint.as_ref().map(|p| p.iter().filter(|v| **v == 2).count()).unwrap_or(0);
        assert_eq!(painted_after, painted_before, "paint should come back");
        let marked_after = back.marks.as_ref().map(|p| p.iter().filter(|v| **v == crate::paint::SUPPORT_BLOCKER).count()).unwrap_or(0);
        assert_eq!(marked_after, marked_before, "marks should come back");
        assert_eq!(back.paint_values, vec![0, 2, 100 + crate::paint::SUPPORT_BLOCKER]);
        assert!((back.size() - plates[0].objects[0].size()).length() < 1e-3);
        assert!((back.pos - Vec3::new(10.0, 20.0, 3.5)).length() < 1e-4);
        assert!(loaded.resin_mode);
        assert_eq!(loaded.fdm_process.layer_height, 0.15);
        std::fs::remove_dir_all(dir).ok();
        assert!(load(Path::new("/definitely/not/here.hsproject")).is_err());
    }

    #[test]
    fn projects_are_known_by_the_new_and_the_old_extension() {
        assert!(is_project(Path::new("a/bear.hsproject")));
        assert!(is_project(Path::new("a/bear.HSPROJECT")));
        assert!(is_project(Path::new("a/old.hscproject")), "projects saved by HybridSliceCraft still open");
        assert!(!is_project(Path::new("a/bear.stl")));
        assert!(!is_project(Path::new("a/hsproject")));
    }

    #[test]
    fn thumbnail_shows_the_model() {
        let mesh = Arc::new(make_box(Vec3::splat(20.0)));
        let (w, h, rgb) = render_thumbnail(&[mesh], 64, 64, [200, 120, 60]);
        assert_eq!(rgb.len(), (w * h * 3) as usize);
        let center = (32 + 32 * 64) * 3;
        assert!(rgb[center] > rgb[center + 2], "the middle should be the model");
    }
}
