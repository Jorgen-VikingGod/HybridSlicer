//! Things the person can do: importing, slicing, exporting, editing the plate.

use super::*;
use crate::fdm::{self, FdmJob, JobObject};
use crate::mesh;
use crate::project;
use crate::resin::{self, export, hollow, supports};
use super::dialogs::Pick;
use craft_dialogs::FileDialog;
use crate::resin::export::ResinFormat;
use glam::{Mat4, Vec2};

/// Fast non-cryptographic fingerprint, to spot when a slice has gone stale.
pub(super) fn hash_text(text: &str, mut h: u64) -> u64 {
    for b in text.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn stem_of(path: &std::path::Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Model")
        .to_string()
}

impl App {
    // ---------------------------------------------------------------- undo

    pub fn push_undo(&mut self) {
        self.undo.push((self.plates.clone(), self.active));
        if self.undo.len() > 60 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub fn do_undo(&mut self) {
        if let Some((plates, active)) = self.undo.pop() {
            self.redo.push((std::mem::replace(&mut self.plates, plates), self.active));
            self.active = active.min(self.plates.len() - 1);
        }
    }

    pub fn do_redo(&mut self) {
        if let Some((plates, active)) = self.redo.pop() {
            self.undo.push((std::mem::replace(&mut self.plates, plates), self.active));
            self.active = active.min(self.plates.len() - 1);
        }
    }

    // ------------------------------------------------------------- objects

    pub fn selected(&self) -> Option<&PlateObject> {
        let id = *self.selection.first()?;
        self.plate().objects.iter().find(|o| o.id == id)
    }

    pub fn selected_mut(&mut self) -> Option<&mut PlateObject> {
        let id = *self.selection.first()?;
        self.plate_mut().objects.iter_mut().find(|o| o.id == id)
    }

    pub fn is_selected(&self, id: u64) -> bool {
        self.selection.contains(&id)
    }

    pub fn place_new_objects(&mut self) {
        let (bx, by) = self.bed();
        let gap = 5.0;
        let resin = self.resin();
        let lift = self.resin_process.lift_from_plate;
        for o in &mut self.plates[self.active].objects {
            // Supported resin models keep their room underneath.
            let floor = if resin && !o.support_points.is_empty() { lift } else { 0.0 };
            o.drop_to_plate(floor);
        }
        let areas = self.exclude_areas();
        if !crate::scene::arrange_avoiding(&mut self.plates[self.active].objects, Vec2::new(bx, by), gap, &areas) {
            self.toasts.push(Toast {
                text: "Not everything fits on this plate. Parts outside it show in red.".into(),
                kind: ToastKind::Warn,
                until: f64::MAX,
            });
        }
    }

    /// Find room for just these models, leaving everything else where it is.
    pub fn place_only(&mut self, ids: &[u64]) {
        let (bx, by) = self.bed();
        let resin = self.resin();
        let lift = self.resin_process.lift_from_plate;
        let areas = self.exclude_areas();
        let objects = &mut self.plates[self.active].objects;
        let mut all_fit = true;
        for id in ids {
            let Some(i) = objects.iter().position(|o| o.id == *id) else { continue };
            let floor = if resin && !objects[i].support_points.is_empty() { lift } else { 0.0 };
            objects[i].drop_to_plate(floor);
            let others: Vec<(Vec3, Vec3)> = objects
                .iter()
                .enumerate()
                .filter(|(k, o)| *k != i && !ids[ids.iter().position(|x| x == id).unwrap_or(0)..].contains(&o.id))
                .map(|(_, o)| o.world_bounds())
                .chain(areas.iter().map(|a| (Vec3::new(a[0], a[1], 0.0), Vec3::new(a[0] + a[2], a[1] + a[3], 0.0))))
                .collect();
            if !find_free_spot(&mut objects[i], &others, Vec2::new(bx, by), 5.0) {
                all_fit = false;
            }
        }
        if !all_fit {
            self.toasts.push(Toast {
                text: "Not everything fits on this plate. Parts outside it show in red.".into(),
                kind: ToastKind::Warn,
                until: f64::MAX,
            });
        }
    }

    /// Read files on this thread, used at startup.
    pub fn import_files_now(&mut self, files: &[PathBuf]) {
        for path in files {
            match load_model(path) {
                Ok((name, m, _)) => {
                    let mut o = PlateObject::new(name, m);
                    o.drop_to_plate(0.0);
                    self.selection = vec![o.id];
                    self.plate_mut().objects.push(o);
                }
                Err(e) => self.toasts.push(Toast {
                    text: format!("{}: {e}", path.display()),
                    kind: ToastKind::Bad,
                    until: f64::MAX,
                }),
            }
        }
        self.place_new_objects();
    }

    pub fn import_dialog(&mut self) {
        let dialog = FileDialog::open_many()
            .filter("3D models", crate::mesh::EXTENSIONS)
            .filter("All files", &["*"])
            .title("Add models to the plate");
        self.dialogs.ask(dialog, Pick::AddModels);
    }

    pub fn import_files(&mut self, files: Vec<PathBuf>) {
        if self.job.is_some() {
            return;
        }
        self.spawn_job("Reading model files", move |progress| {
            let mut items = Vec::new();
            let mut errors = Vec::new();
            let count = files.len().max(1);
            for (i, path) in files.iter().enumerate() {
                if progress.cancelled() {
                    return Err("Cancelled".into());
                }
                progress.set(i as f32 / count as f32, &format!("Reading {}", stem_of(path)));
                match load_model(path) {
                    Ok(item) => items.push(item),
                    Err(e) => errors.push(format!("{}: {e}", stem_of(path))),
                }
            }
            Ok(JobOutcome::Imported(items, errors))
        });
    }

    pub fn finish_import(&mut self, ctx: &egui::Context, items: Vec<(String, Mesh, Vec<String>)>, errors: Vec<String>) {
        for e in errors {
            self.toast(ctx, ToastKind::Bad, e);
        }
        if items.is_empty() {
            return;
        }
        self.push_undo();
        let mut new_ids = Vec::new();
        for (name, m, notes) in items {
            if !notes.is_empty() {
                self.toast(ctx, ToastKind::Info, format!("{name}: {}", notes.join(", ")));
            }
            let mut o = PlateObject::new(name, m);
            o.drop_to_plate(0.0);
            new_ids.push(o.id);
            self.plate_mut().objects.push(o);
        }
        self.place_only(&new_ids);
        self.selection = new_ids;
    }

    pub fn add_shape(&mut self, name: &str, m: Mesh) {
        self.push_undo();
        let mut o = PlateObject::new(name, m);
        o.drop_to_plate(0.0);
        let id = o.id;
        self.selection = vec![id];
        self.plate_mut().objects.push(o);
        self.place_only(&[id]);
    }

    pub fn delete_selected(&mut self) {
        if self.selection.is_empty() {
            return;
        }
        self.push_undo();
        let sel = std::mem::take(&mut self.selection);
        self.plate_mut().objects.retain(|o| !sel.contains(&o.id));
    }

    pub fn duplicate_selected(&mut self) {
        if self.selection.is_empty() {
            return;
        }
        self.push_undo();
        let sel = self.selection.clone();
        let copies: Vec<PlateObject> = self
            .plate()
            .objects
            .iter()
            .filter(|o| sel.contains(&o.id))
            .cloned()
            .map(|mut o| {
                o.id = next_id();
                o
            })
            .collect();
        let ids: Vec<u64> = copies.iter().map(|o| o.id).collect();
        self.selection = ids.clone();
        self.plate_mut().objects.extend(copies);
        self.place_only(&ids);
    }

    /// Flip every selected model along a printed axis (0 = X, 1 = Y, 2 = Z).
    pub fn mirror_selected(&mut self, axis: usize) {
        if self.selection.is_empty() {
            return;
        }
        self.push_undo();
        let sel = self.selection.clone();
        let resin = self.resin();
        let lift = self.resin_process.lift_from_plate;
        for o in self.plate_mut().objects.iter_mut().filter(|o| sel.contains(&o.id)) {
            o.mirror(axis);
            let floor = if resin && !o.support_points.is_empty() { lift } else { 0.0 };
            o.drop_to_plate(floor);
        }
    }

    /// Copies of the selection in a grid, `nx` by `ny`, with `gap` between
    /// the copies. The selection counts as one block, so its parts keep their
    /// places relative to each other.
    pub fn array_selected(&mut self, ctx: &egui::Context, nx: u32, ny: u32, gap: f32) {
        if self.selection.is_empty() || nx * ny <= 1 {
            return;
        }
        let sel = self.selection.clone();
        let originals: Vec<PlateObject> = self.plate().objects.iter().filter(|o| sel.contains(&o.id)).cloned().collect();
        let (mut mn, mut mx) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for o in &originals {
            let (a, b) = o.world_bounds();
            mn = mn.min(a);
            mx = mx.max(b);
        }
        let step = Vec3::new(mx.x - mn.x + gap, mx.y - mn.y + gap, 0.0);
        self.push_undo();
        let (bx, by) = self.bed();
        let mut made = Vec::new();
        let mut outside = 0;
        for iy in 0..ny {
            for ix in 0..nx {
                if ix == 0 && iy == 0 {
                    continue;
                }
                let shift = Vec3::new(step.x * ix as f32, step.y * iy as f32, 0.0);
                for o in &originals {
                    let mut c = o.clone();
                    c.id = next_id();
                    c.pos += shift;
                    let (a, b) = c.world_bounds();
                    if a.x < 0.0 || a.y < 0.0 || b.x > bx || b.y > by {
                        outside += 1;
                    }
                    made.push(c);
                }
            }
        }
        let count = made.len() / originals.len().max(1);
        self.selection = originals.iter().map(|o| o.id).chain(made.iter().map(|o| o.id)).collect();
        self.plate_mut().objects.extend(made);
        if outside > 0 {
            self.toast(ctx, ToastKind::Warn, format!("{count} copies made, but some reach past the edge of the plate. They show in red."));
        } else {
            self.toast(ctx, ToastKind::Good, format!("Made {count} copies."));
        }
    }

    pub fn select_all(&mut self) {
        self.selection = self.plate().objects.iter().map(|o| o.id).collect();
    }

    pub fn clear_plate(&mut self) {
        self.push_undo();
        let plate = self.plate_mut();
        plate.objects.clear();
        plate.z_changes.clear();
        plate.note.clear();
        self.selection.clear();
    }

    pub fn arrange_now(&mut self, ctx: &egui::Context) {
        self.push_undo();
        let (bx, by) = self.bed();
        let areas = self.exclude_areas();
        let gap = self.arrange_gap();
        if !crate::scene::arrange_avoiding(&mut self.plates[self.active].objects, Vec2::new(bx, by), gap, &areas) {
            self.toast(ctx, ToastKind::Warn, crate::i18n::tr("Not everything fits on this plate. Try adding another plate."));
        }
    }

    /// Arranges only the selected models. The others on the plate stay where they are, and
    /// the ones beside the plate stay there too.
    pub fn arrange_selection_now(&mut self, ctx: &egui::Context) {
        if self.selection.is_empty() {
            return;
        }
        self.push_undo();
        let (bx, by) = self.bed();
        let areas = self.exclude_areas();
        let chosen = self.selection.clone();
        let gap = self.arrange_gap();
        if !crate::scene::arrange_chosen(&mut self.plates[self.active].objects, &chosen, Vec2::new(bx, by), gap, &areas) {
            self.toast(ctx, ToastKind::Warn, crate::i18n::tr("Not everything fits on this plate. Try adding another plate."));
        }
    }

    pub fn orient_selected(&mut self) {
        if self.selection.is_empty() {
            return;
        }
        self.push_undo();
        let goal = if self.resin() { OrientGoal::ResinTilt } else { OrientGoal::FewestSupports };
        let lift = if self.resin() { self.resin_process.lift_from_plate } else { 0.0 };
        let sel = self.selection.clone();
        let resin = self.resin();
        for o in self.plate_mut().objects.iter_mut().filter(|o| sel.contains(&o.id)) {
            o.rot = auto_orient(o, goal);
            o.drop_to_plate(if resin { lift } else { 0.0 });
            o.clear_supports();
        }
    }

    pub fn repair_selected(&mut self, ctx: &egui::Context) {
        let Some(sel) = self.selected().map(|o| o.id) else { return };
        self.push_undo();
        let mut note = Vec::new();
        if let Some(o) = self.plate_mut().objects.iter_mut().find(|o| o.id == sel) {
            let mut m = (*o.mesh).clone();
            note = crate::meshops::repair_full(&mut m);
            o.report = m.report();
            o.mesh = Arc::new(m);
            o.mesh_id = next_id();
            // Repair can rebuild triangles, so painting no longer lines up.
            o.clear_paint(crate::scene::Channel::Filament);
            o.clear_paint(crate::scene::Channel::Marks);
        }
        let text = if note.is_empty() {
            "Nothing needed fixing.".to_string()
        } else {
            let mut t = note.join(", ");
            if let Some(c) = t.get_mut(0..1) {
                c.make_ascii_uppercase();
            }
            t + "."
        };
        self.toast(ctx, ToastKind::Good, text);
    }

    /// Join the selected models into one, as they are placed now. Paint, marks,
    /// supports and drain holes come along; Split into parts takes it apart again.
    pub fn merge_selected(&mut self, ctx: &egui::Context) {
        let chosen: Vec<PlateObject> = self.plate().objects.iter().filter(|o| self.selection.contains(&o.id)).cloned().collect();
        if chosen.len() < 2 {
            self.toast(ctx, ToastKind::Info, crate::i18n::tr("Select two or more models to merge."));
            return;
        }
        if chosen.iter().any(|o| o.cavity.is_some()) {
            self.toast(ctx, ToastKind::Info, crate::i18n::tr("Hollowed models can't be merged. Merge first, then hollow."));
            return;
        }
        let mut mesh = Mesh::default();
        let painted = chosen.iter().any(|o| o.paint.is_some());
        let marked = chosen.iter().any(|o| o.marks.is_some());
        let (mut paint, mut marks) = (Vec::new(), Vec::new());
        let mut points = Vec::new();
        let mut links = Vec::new();
        let mut holes = Vec::new();
        for o in &chosen {
            let n = o.mesh.t.len();
            mesh.append(&o.world_mesh());
            let per_face = |v: &Option<Arc<Vec<u8>>>| match v {
                Some(v) if v.len() == n => v.to_vec(),
                _ => vec![0; n],
            };
            if painted {
                paint.extend(per_face(&o.paint));
            }
            if marked {
                marks.extend(per_face(&o.marks));
            }
            for (p, w) in o.support_points.iter().zip(o.world_points()) {
                points.push(crate::resin::supports::SupportPoint { pos: w.pos.into(), normal: w.normal.into(), attach: w.attach.map(Into::into), ..*p });
            }
            links.extend(o.world_links());
            let m = o.matrix();
            for h in &o.holes {
                let normal = m.transform_vector3(Vec3::from(h.normal)).normalize_or_zero();
                holes.push(crate::scene::DrainHole { pos: m.transform_point3(Vec3::from(h.pos)).into(), normal: normal.into(), ..*h });
            }
        }
        let first = &chosen[0];
        let mut merged = PlateObject::new(merged_name(chosen.iter().map(|o| o.name.as_str())), mesh);
        merged.pos = merged.pivot;
        merged.extruder = first.extruder;
        merged.flow = first.flow;
        merged.infill = first.infill;
        merged.walls = first.walls;
        merged.brim = first.brim;
        merged.ranges = first.ranges.clone();
        // Added parts are left behind: they sit in each model's own coordinates, which the joined model no longer has.
        merged.paint_depth = first.paint_depth;
        if painted {
            merged.paint = Some(Arc::new(paint));
        }
        if marked {
            merged.marks = Some(Arc::new(marks));
        }
        merged.refresh_paint();
        merged.support_points = points;
        merged.support_links = links;
        merged.holes = holes;
        self.push_undo();
        let plate = self.plate_mut();
        let at = plate.objects.iter().position(|o| o.id == first.id).unwrap_or(0);
        plate.objects.retain(|o| !chosen.iter().any(|c| c.id == o.id));
        let at = at.min(plate.objects.len());
        let id = merged.id;
        plate.objects.insert(at, merged);
        self.selection = vec![id];
    }

    /// Fewer triangles for the selected model, within the allowed error.
    pub fn simplify_selected(&mut self, ctx: &egui::Context) {
        let Some(o) = self.selected().cloned() else {
            self.toast(ctx, ToastKind::Info, crate::i18n::tr("Select a model first."));
            return;
        };
        // The error is meant on the plate; the triangles are in the model's own size.
        let err = self.shape.max_error.max(0.001) / o.scale.abs().max_element().max(1e-6);
        self.spawn_job("Simplifying", move |_| {
            let before = o.mesh.t.len();
            let m = crate::meshops::simplify(&o.mesh, err);
            let note = format!("{} triangles instead of {}.", super::top::group_digits(m.t.len()), super::top::group_digits(before));
            Ok(JobOutcome::Remeshed { object: o.id, mesh: m, note })
        });
    }

    /// Join, subtract or intersect the selected models, in the order they were selected:
    /// Subtract takes every other one out of the first.
    pub fn combine_selected(&mut self, ctx: &egui::Context, op: crate::meshops::BoolOp) {
        let chosen: Vec<PlateObject> = self.selection.iter().filter_map(|id| self.plate().objects.iter().find(|o| o.id == *id).cloned()).collect();
        if chosen.len() < 2 {
            self.toast(ctx, ToastKind::Info, crate::i18n::tr("Select two or more models."));
            return;
        }
        if chosen.iter().any(|o| o.cavity.is_some()) {
            self.toast(ctx, ToastKind::Info, crate::i18n::tr("Hollowed models can't be combined. Combine first, then hollow."));
            return;
        }
        let ids: Vec<u64> = chosen.iter().map(|o| o.id).collect();
        let name = if op == crate::meshops::BoolOp::Subtract { chosen[0].name.clone() } else { merged_name(chosen.iter().map(|o| o.name.as_str())) };
        let meshes: Vec<Mesh> = chosen.iter().map(|o| o.world_mesh()).collect();
        self.spawn_job("Combining models", move |progress| {
            let mut m = meshes[0].clone();
            for (i, other) in meshes[1..].iter().enumerate() {
                progress.set(i as f32 / (meshes.len() - 1) as f32, "Combining models");
                m = crate::meshops::boolean(&m, other, op);
            }
            if m.t.is_empty() {
                return Err("Nothing is left: the models don't overlap that way.".into());
            }
            Ok(JobOutcome::Reshaped { replace: ids.clone(), like: Some(ids[0]), name, mesh: m, note: crate::i18n::tr("Models combined.").to_string() })
        });
    }

    /// Text on the selected model (raised or cut), or as a model of its own.
    pub fn add_text(&mut self, ctx: &egui::Context) {
        let text = self.shape.text.trim().to_string();
        if text.is_empty() {
            self.toast(ctx, ToastKind::Info, crate::i18n::tr("Type the text first."));
            return;
        }
        let tools = self.shape.clone();
        let target = self.selected().cloned();
        let bed = self.bed();
        self.spawn_job("Adding text", move |_| {
            let (font, index) = crate::meshops::font_bytes(&tools.font);
            let region = crate::meshops::text_region(&text, &font, index, tools.height as f64)?;
            shape_outcome(region, &tools, target, bed, text.lines().next().unwrap_or("Text").to_string())
        });
    }

    pub fn pick_svg(&mut self) {
        let dialog = FileDialog::open().filter("SVG drawing", &["svg"]).title("Add an SVG drawing");
        self.dialogs.ask(dialog, Pick::AddSvg);
    }

    pub(super) fn add_svg_from(&mut self, path: PathBuf) {
        let tools = self.shape.clone();
        let target = self.selected().cloned();
        let bed = self.bed();
        let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Drawing".into());
        self.spawn_job("Adding the drawing", move |_| {
            let svg = std::fs::read_to_string(&path).map_err(|e| format!("Couldn't read {}: {e}", path.display()))?;
            let region = crate::meshops::svg_region(&svg, tools.height as f64)?;
            shape_outcome(region, &tools, target, bed, name)
        });
    }

    /// Put a model made by a tool on the plate, in place of the ones it was made from.
    pub(super) fn reshaped(&mut self, replace: Vec<u64>, like: Option<u64>, name: String, mesh: Mesh) {
        let template = like.and_then(|id| self.plate().objects.iter().find(|o| o.id == id).cloned());
        let mut o = PlateObject::new(name, mesh);
        o.pos = o.pivot;
        if let Some(t) = &template {
            o.extruder = t.extruder;
            o.flow = t.flow;
            o.infill = t.infill;
            o.walls = t.walls;
            o.brim = t.brim;
            o.ranges = t.ranges.clone();
        }
        self.push_undo();
        let plate = self.plate_mut();
        let at = template.and_then(|t| plate.objects.iter().position(|x| x.id == t.id)).unwrap_or(plate.objects.len());
        plate.objects.retain(|x| !replace.contains(&x.id));
        let at = at.min(plate.objects.len());
        let id = o.id;
        plate.objects.insert(at, o);
        self.selection = vec![id];
    }

    pub fn split_selected(&mut self, ctx: &egui::Context) {
        let Some(sel) = self.selected().cloned() else { return };
        let parts = sel.mesh.split_shells();
        if parts.len() < 2 {
            self.toast(ctx, ToastKind::Info, crate::i18n::tr("This model is already one piece."));
            return;
        }
        self.push_undo();
        let mat = sel.matrix();
        let mut ids = Vec::new();
        self.plate_mut().objects.retain(|o| o.id != sel.id);
        for (i, p) in parts.into_iter().enumerate() {
            let world = p.transformed(&mat);
            let mut o = PlateObject::new(format!("{} part {}", sel.name, i + 1), world);
            o.pos = o.pivot;
            ids.push(o.id);
            self.plate_mut().objects.push(o);
        }
        self.selection = ids;
    }

    /// The models the cut tool works on: the selection, and what it spans on the cut axis.
    pub fn cut_range(&self) -> Option<(f32, f32)> {
        let k = self.cut_axis.min(2);
        self.plate()
            .objects
            .iter()
            .filter(|o| self.selection.contains(&o.id))
            .map(|o| o.world_bounds())
            .map(|(a, b)| (a[k], b[k]))
            .reduce(|x, y| (x.0.min(y.0), x.1.max(y.1)))
    }

    /// Put the cut in the middle of the selection.
    pub fn centre_cut(&mut self) {
        if let Some((a, b)) = self.cut_range() {
            self.cut_at = (a + b) * 0.5;
        }
    }

    /// Cut every selected model the plane passes through. Only the pieces move;
    /// everything else on the plate stays where it is.
    pub fn cut_selected(&mut self, ctx: &egui::Context) {
        let chosen: Vec<PlateObject> = self.plate().objects.iter().filter(|o| self.selection.contains(&o.id)).cloned().collect();
        if chosen.is_empty() {
            self.toast(ctx, ToastKind::Info, crate::i18n::tr("Select a model to cut first."));
            return;
        }
        let axis = self.cut_axis.min(2);
        let dir = Vec3::AXES[axis];
        let mut pieces: Vec<(u64, PlateObject, PlateObject)> = Vec::new();
        for sel in &chosen {
            let (lo, up) = sel.world_mesh().cut_axis(axis, self.cut_at);
            if lo.is_empty() || up.is_empty() {
                continue;
            }
            let mut low = PlateObject::new(format!("{} {}", sel.name, if axis == 2 { "lower" } else { "part 1" }), lo);
            let mut high = PlateObject::new(format!("{} {}", sel.name, if axis == 2 { "upper" } else { "part 2" }), up);
            for (piece, face) in [(&mut low, dir), (&mut high, -dir)] {
                piece.pos = piece.pivot;
                // Keep the settings that belong to the model.
                piece.extruder = sel.extruder;
                piece.flow = sel.flow;
                piece.infill = sel.infill;
                piece.walls = sel.walls;
                piece.brim = sel.brim;
                piece.ranges = sel.ranges.clone();
                // The cut face down, unless it points straight up: then the piece
                // still stands on the model's own bottom.
                if self.cut_flat && face.z < 0.99 {
                    piece.rot = Quat::from_rotation_arc(face, -Vec3::Z);
                }
            }
            pieces.push((sel.id, low, high));
        }
        if pieces.is_empty() {
            self.toast(ctx, ToastKind::Info, crate::i18n::tr("The cut doesn't pass through the selected models."));
            return;
        }
        self.push_undo();
        let resin = self.resin();
        let lift = self.resin_process.lift_from_plate;
        let mut ids = Vec::new();
        for (old, mut low, mut high) in pieces {
            let floor = if resin && !low.support_points.is_empty() { lift } else { 0.0 };
            low.drop_to_plate(floor);
            high.drop_to_plate(floor);
            if !self.cut_place {
                // Stay where the model was, with the second piece moved clear of the first.
                let (a, b) = low.world_bounds();
                let (c, d) = high.world_bounds();
                let overlap = a.x < d.x && c.x < b.x && a.y < d.y && c.y < b.y;
                if overlap {
                    let side = if axis == 1 { 1 } else { 0 };
                    high.pos[side] += b[side] + 5.0 - c[side];
                }
            }
            let plate = self.plate_mut();
            let at = plate.objects.iter().position(|o| o.id == old).unwrap_or(plate.objects.len());
            plate.objects.retain(|o| o.id != old);
            let at = at.min(plate.objects.len());
            ids.push(low.id);
            ids.push(high.id);
            plate.objects.insert(at, high);
            plate.objects.insert(at, low);
        }
        if self.cut_place {
            self.place_only(&ids);
        }
        let keep: Vec<u64> = self.selection.iter().copied().filter(|id| self.plate().objects.iter().any(|o| o.id == *id)).collect();
        self.selection = keep.into_iter().chain(ids).collect();
        self.tool = Tool::Move;
    }

    pub fn apply_calibration(&mut self, c: crate::shapes::Calibration) {
        self.push_undo();
        let (bx, by) = self.bed();
        let fixed = c.fixed_layout;
        let plate = self.plate_mut();
        plate.objects = crate::scene::calibration_objects(c.parts, fixed, Vec2::new(bx, by));
        plate.z_changes = c.z_changes;
        plate.note = format!("{}\n\n{}", c.name, c.note);
        self.selection.clear();
        if !fixed {
            self.place_new_objects();
        }
        self.show_note = true;
        self.frame_all();
    }

    // --------------------------------------------------------------- resin

    fn support_key(&self, o: &PlateObject) -> String {
        let p = &self.resin_process;
        // Supports that keep their own sizes rebuild when those change.
        let kept: f32 = o.support_points.iter().filter_map(|s| s.size).map(|z| z.tip_diameter + z.contact_depth * 3.0 + z.pillar_diameter * 7.0 + z.base_diameter * 11.0).sum();
        format!(
            "{:?}{:?}{:?}{:?}|{}|{}|{}|{:?}{:?}|{}",
            o.mesh_id,
            o.pos,
            o.rot,
            o.scale,
            o.support_points.iter().map(|s| s.pos[0] + s.pos[1] * 3.0 + s.pos[2] * 7.0).sum::<f32>(),
            kept,
            o.support_points.len(),
            o.support_points.iter().filter_map(|s| s.attach).collect::<Vec<_>>(),
            o.support_links,
            supports::shape_key(p),
        )
    }

    /// Rebuild support shapes for anything whose points or placement changed.
    pub fn refresh_supports(&mut self) {
        if self.drag.is_some() {
            return;
        }
        let objects: Vec<PlateObject> = self.plate().objects.clone();
        for o in objects {
            if o.support_points.is_empty() && o.support_links.is_empty() {
                self.supports.remove(&o.id);
                continue;
            }
            let key = self.support_key(&o);
            if self.supports.get(&o.id).map(|c| c.key == key).unwrap_or(false) {
                continue;
            }
            let world = o.world_mesh();
            let points = o.world_points();
            let s = supports::build_with_links(&points, &o.world_links(), &world, &self.resin_process);
            let failed_at = s.unreachable_at;
            let unreachable_at = still_unheld(&failed_at, &points.iter().map(|t| t.pos).collect::<Vec<_>>());
            self.supports.insert(
                o.id,
                SupportCache {
                    key,
                    mesh: Arc::new(s.mesh),
                    mesh_id: next_id(),
                    raft_id: next_id(),
                    raft_start: s.raft_start,
                    pillars: s.pillars,
                    branches: s.branches,
                    landed: s.landed_on_model,
                    unreachable: unreachable_at.len(),
                    unreachable_at,
                    failed_at,
                    skipped: s.skipped,
                    rods: Arc::new(s.rods),
                    loose: s.loose,
                    apart: s.apart,
                },
            );
        }
    }

    /// Find where each object's parts start in mid-air, for the support
    /// tool. The steps up follow the print's layer height, the steps across
    /// the printer's pixels. The work runs beside the
    /// window; this picks up what is done and starts what is missing.
    /// Returns whether some are still being looked for.
    pub fn refresh_islands(&mut self) -> bool {
        let mut done = Vec::new();
        for (id, job) in &self.island_jobs {
            match job.rx.try_recv() {
                Ok(spots) => done.push((*id, Some(IslandCache { key: job.key.clone(), mesh_ids: spots.iter().map(|_| next_id()).collect(), spots }))),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => done.push((*id, None)),
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        for (id, cache) in done {
            self.island_jobs.remove(&id);
            if let Some(c) = cache {
                self.islands.insert(id, c);
            }
        }
        if self.drag.is_some() {
            return !self.island_jobs.is_empty();
        }
        let step = self.resin_process.layer_height.max(0.01);
        let (printer, process) = (self.resin_printer.clone(), self.resin_process.clone());
        let pixels = (printer.res_x, printer.res_y, printer.size_x, printer.size_y, process.aa_samples(&printer));
        let objects: Vec<PlateObject> = self.plate().objects.clone();
        self.islands.retain(|id, _| objects.iter().any(|o| o.id == *id));
        self.island_jobs.retain(|id, _| objects.iter().any(|o| o.id == *id));
        for o in objects {
            let shape = format!("{}:{:?}:{:?}:{:?}:{}:{step}:{pixels:?}", o.mesh_id, o.rot, o.scale, o.pivot, o.pos.z);
            // The pixels stay put when the model moves across the plate, so its islands may change a little.
            let key = format!("{shape}@{}:{}", o.pos.x, o.pos.y);
            if self.islands.get(&o.id).is_some_and(|c| c.key == key) || self.island_jobs.get(&o.id).is_some_and(|j| j.key == key) {
                continue;
            }
            // Islands of the old shape would sit in the wrong places. After a move they still fit, so
            // they stay until the new ones are there.
            if self.islands.get(&o.id).is_some_and(|c| c.key.split('@').next() != Some(shape.as_str())) {
                self.islands.remove(&o.id);
            }
            let (tx, rx) = channel();
            let id = o.id;
            let (printer, process) = (printer.clone(), process.clone());
            std::thread::spawn(move || {
                let shift = Vec3::new(o.pos.x, o.pos.y, 0.0);
                let world = o.world_mesh();
                let grid = supports::spot_grid(&world, &printer, &process);
                let spots = supports::island_spots(&world, grid, step).into_iter().map(|s| s.moved(-shift)).collect();
                let _ = tx.send(spots);
            });
            self.island_jobs.insert(id, IslandJob { key, rx });
        }
        !self.island_jobs.is_empty()
    }

    /// The islands that still need a support, lowest first, in plate
    /// position: not held by a support tip or a bridge placed by hand, not
    /// ignored, and no specks unless *Show specks* is on.
    pub fn open_islands(&self) -> Vec<IslandRow> {
        let mut rows = Vec::new();
        for o in self.plate().objects.iter().filter(|o| o.visible) {
            let Some(c) = self.islands.get(&o.id) else { continue };
            let shift = Vec3::new(o.pos.x, o.pos.y, 0.0);
            let built = self.supports.get(&o.id);
            // A touch point whose support couldn't be built holds nothing.
            let failed: &[Vec3] = built.map(|s| s.failed_at.as_slice()).unwrap_or(&[]);
            let tips: Vec<Vec3> = o.world_points().iter().map(|t| t.pos).filter(|p| !failed.iter().any(|m| m.distance(*p) < 1e-3)).collect();
            // Known again by where it sits on the model: the first support lifts the model off the plate.
            let up = Vec3::Z * o.pos.z;
            let mut open: Vec<(&supports::IslandSpot, u64, supports::IslandSpot)> = Vec::new();
            for (s, &mesh) in c.spots.iter().zip(&c.mesh_ids) {
                let spot = s.placed(shift);
                if tips.iter().any(|t| spot.held_by(*t)) {
                    continue;
                }
                open.push((s, mesh, spot));
            }
            // A bridge holds an island when one end is on the island's first layers, like a
            // tip, and the other end is on something held: the rest of the model, or an island
            // held already. Only an island's first layers are known, so an end anywhere over
            // one that still floats counts as floating too, specks and ignored ones included.
            // One that couldn't be built holds nothing.
            let loose: &[usize] = built.map(|s| s.loose.as_slice()).unwrap_or(&[]);
            let bridges: Vec<[Vec3; 2]> = o
                .world_links()
                .iter()
                .enumerate()
                .filter(|(k, _)| !loose.contains(k))
                .filter_map(|(_, l)| match *l {
                    resin::links::SupportLink::Bridge { from, to, .. } => Some([Vec3::from(from), Vec3::from(to)]),
                    _ => None,
                })
                .collect();
            loop {
                let held = (0..open.len()).find(|&i| {
                    let on = |p: Vec3| open[i].2.held_by(p);
                    let floating = |p: Vec3| {
                        open.iter().any(|o| {
                            let s = &o.2;
                            s.held_by(p) || (p.z >= s.z0 - 0.3 && s.outline.iter().any(|r| p.x >= r[0] - 0.3 && p.x <= r[2] + 0.3 && p.y >= r[1] - 0.3 && p.y <= r[3] + 0.3))
                        })
                    };
                    bridges.iter().any(|&[a, b]| (on(a) && !floating(b)) || (on(b) && !floating(a)))
                });
                match held {
                    Some(i) => {
                        open.remove(i);
                    }
                    None => break,
                }
            }
            for (s, mesh, spot) in open {
                if !self.show_specks && s.severity() == resin::IslandSeverity::Speck {
                    continue;
                }
                if self.island_ignored.iter().any(|(id, low)| *id == o.id && low.distance(s.low - up) < 0.01) {
                    continue;
                }
                rows.push(IslandRow { id: o.id, rel: s.low - up, spot, mesh, shift });
            }
        }
        rows.sort_by(|a, b| a.spot.low.z.total_cmp(&b.spot.low.z).then(a.spot.low.x.total_cmp(&b.spot.low.x)));
        rows
    }

    /// Where the navigator stands in `rows`. When the island it showed is held
    /// or ignored now, the one that took its place in the list.
    pub fn island_index(&mut self, rows: &[IslandRow]) -> Option<usize> {
        let (id, rel) = self.island_pick?;
        if let Some(k) = rows.iter().position(|r| r.id == id && r.rel.distance(rel) < 0.01) {
            self.island_pos = k;
            return Some(k);
        }
        let k = self.island_pos.min(rows.len().checked_sub(1)?);
        self.island_pick = Some((rows[k].id, rows[k].rel));
        Some(k)
    }

    /// Show one island in the navigator and turn the camera to it, looking a
    /// little up at its underside, where the support goes. From above, the
    /// part itself would hide its first layers. Turns to a side where the
    /// model isn't in the way.
    pub fn go_to_island(&mut self, rows: &[IslandRow], k: usize) {
        let Some(r) = rows.get(k) else { return };
        self.island_pick = Some((r.id, r.rel));
        self.island_pos = k;
        self.camera.target = r.spot.mid;
        (self.camera.yaw, self.camera.pitch) = r.spot.best_view(self.camera.yaw);
        self.camera.dist = self.camera.dist.min(35.0);
    }

    /// Hold islands as automatic supports would: a tip at each one's lowest
    /// point with the usual ring around it. Returns how many tips were added.
    pub fn support_islands(&mut self, rows: &[IslandRow]) -> usize {
        if rows.is_empty() {
            return 0;
        }
        self.push_undo();
        let lift = self.resin_process.lift_from_plate;
        let process = self.resin_process.clone();
        let mut added = 0;
        let mut ids: Vec<u64> = rows.iter().map(|r| r.id).collect();
        ids.sort_unstable();
        ids.dedup();
        for id in ids {
            // Every island of the model, in plate position, so the ring under one keeps off the others.
            let shift = self.plate().objects.iter().find(|o| o.id == id).map(|o| Vec3::new(o.pos.x, o.pos.y, 0.0)).unwrap_or(Vec3::ZERO);
            let others: Vec<supports::IslandSpot> = self.islands.get(&id).map(|c| c.spots.iter().map(|s| s.placed(shift)).collect()).unwrap_or_default();
            let Some(o) = self.plate_mut().objects.iter_mut().find(|o| o.id == id) else { continue };
            let world = o.world_mesh();
            let bvh = crate::mesh::Bvh::new(&world);
            let inv = o.matrix().inverse();
            let normal_m = o.matrix().transpose();
            let first = o.support_points.is_empty();
            for r in rows.iter().filter(|r| r.id == id) {
                for (k, t) in supports::island_support(&world, &bvh, &r.spot, &others, &process).into_iter().enumerate() {
                    o.support_points.push(supports::SupportPoint {
                        pos: inv.transform_point3(t.pos).to_array(),
                        normal: normal_m.transform_vector3(t.normal).normalize_or_zero().to_array(),
                        // The tip under the island counts as placed by hand; its ring as automatic.
                        manual: k == 0,
                        critical: t.critical,
                        size: None,
                        tooth: false,
                        attach: None,
                    });
                    added += 1;
                }
            }
            // Clear the plate so a first support has room to reach it, as a click does.
            if first {
                let (a, _) = o.world_bounds();
                if a.z < lift {
                    o.drop_to_plate(lift);
                }
            }
        }
        added
    }

    /// Lift a model off the plate and find everywhere it needs holding. The
    /// automatic supports that follow the settings are placed again; those
    /// placed by hand or given their own sizes stay. Returns how many were placed.
    pub fn auto_support(&mut self, id: u64) -> usize {
        let process = self.resin_process.clone();
        let Some(o) = self.plate_mut().objects.iter_mut().find(|o| o.id == id) else { return 0 };
        let lift = if process.auto_lift { supports::auto_lift(&o.world_mesh(), &process) } else { process.lift_from_plate };
        o.drop_to_plate(lift);
        let world = o.world_mesh();
        let blocked = o.support_blocked();
        let kept: Vec<supports::SupportPoint> = o.support_points.iter().filter(|s| s.manual || s.size.is_some()).cloned().collect();
        let m = o.matrix();
        let kept_at: Vec<glam::Vec3> = kept.iter().map(|s| m.transform_point3(glam::Vec3::from(s.pos))).collect();
        let points = supports::clear_of_kept(supports::find_points_with(&world, &process, &blocked), &kept_at, process.support_spacing.max(0.5) * 0.5);
        let inv = m.inverse();
        let normal_m = m.transpose();
        o.support_points = kept;
        o.support_points.extend(points.iter().map(|t| supports::SupportPoint {
            pos: inv.transform_point3(t.pos).to_array(),
            normal: normal_m.transform_vector3(t.normal).normalize_or_zero().to_array(),
            manual: false,
            critical: t.critical,
            size: None,
            tooth: t.tooth,
            attach: None,
        }));
        self.support_placed_with.insert(id, supports::placement_key(&process));
        points.len()
    }

    /// The models the support buttons act on: every selected model on the
    /// plate when `shown` is one of them, otherwise only `shown`.
    pub fn support_targets(&self, shown: u64) -> Vec<u64> {
        if !self.is_selected(shown) {
            return vec![shown];
        }
        self.selection.iter().copied().filter(|id| self.plate().objects.iter().any(|o| o.id == *id)).collect()
    }

    /// [`auto_support`](Self::auto_support) for each of `ids`; how many supports were placed in all.
    pub fn auto_support_each(&mut self, ids: &[u64]) -> usize {
        ids.iter().map(|id| self.auto_support(*id)).sum()
    }

    pub fn auto_support_all(&mut self) {
        let ids: Vec<u64> = self.plate().objects.iter().map(|o| o.id).collect();
        for id in ids {
            self.auto_support(id);
        }
        self.refresh_supports();
    }

    pub fn start_hollow(&mut self, ctx: &egui::Context) {
        let Some(o) = self.selected().cloned() else {
            self.toast(ctx, ToastKind::Info, crate::i18n::tr("Select a model to hollow first."));
            return;
        };
        let p = &self.resin_process;
        let opts = hollow::HollowOptions {
            wall: p.hollow_wall,
            voxel: p.hollow_voxel,
            infill: p.hollow_infill,
            infill_spacing: p.hollow_infill_spacing,
            fill: p.hollow_fill,
            open: p.hollow_open,
            // Up on the plate, in the model's own turned-back coordinates.
            up: o.rot.inverse() * Vec3::Z,
        };
        self.spawn_job("Hollowing the model", move |progress| {
            let scaled = o.mesh.transformed(&Mat4::from_scale(o.scale));
            let h = hollow::hollow(&scaled, opts, progress)?;
            Ok(JobOutcome::Hollow {
                object: o.id,
                cavity: Arc::new(h.cavity),
                opening: h.opening.map(Arc::new),
                scale: o.scale,
            })
        });
    }

    pub fn add_drain_at_lowest(&mut self, ctx: &egui::Context) {
        let Some(sel) = self.selected().cloned() else { return };
        let world = sel.world_mesh();
        let Some((i, _)) = (0..world.t.len())
            .filter(|i| world.tri_normal(*i).z < -0.3)
            .map(|i| (i, world.tri(i)[0].z))
            .min_by(|a, b| a.1.total_cmp(&b.1))
        else {
            self.toast(ctx, ToastKind::Info, crate::i18n::tr("Couldn't find a low point on this model."));
            return;
        };
        let tri = world.tri(i);
        let p = (tri[0] + tri[1] + tri[2]) / 3.0;
        let n = world.tri_normal(i);
        self.add_hole_world(p, n);
    }

    /// Adds a drain hole, shaped as the process says, where `p` on the selected model faces `n`.
    pub fn add_hole_world(&mut self, p: Vec3, n: Vec3) {
        self.push_undo();
        let process = self.resin_process.clone();
        if let Some(o) = self.selected_mut() {
            let inv = o.matrix().inverse();
            let local_p = inv.transform_point3(p);
            let local_n = o.matrix().transpose().transform_vector3(n).normalize_or_zero();
            o.holes.push(DrainHole::new(local_p.to_array(), local_n.to_array(), &process));
        }
    }

    // ------------------------------------------------------------- slicing

    pub fn current_fingerprint(&self) -> u64 {
        let mut h = 0xcbf29ce484222325u64;
        for o in &self.plate().objects {
            h = hash_text(
                &format!(
                    "{} {:?} {:?} {:?} {} {:?} {} {:?} {:?} {:?} {:?} {:?} {} {} {:?} {:?}",
                    o.mesh_id,
                    o.pos,
                    o.rot,
                    o.scale,
                    o.visible,
                    (
                        o.extruder,
                        o.infill_extruder,
                        o.inner_wall_extruder,
                        o.solid_infill_extruder,
                        o.top_surface_extruder,
                        o.bottom_surface_extruder,
                        o.support_extruder,
                        o.support_interface_extruder,
                    ),
                    o.flow,
                    o.infill,
                    o.walls,
                    (o.brim, o.pressure_advance),
                    (o.support_points.len(), &o.support_links),
                    o.holes,
                    o.cavity_id,
                    o.paint_id,
                    o.ranges,
                    o.parts
                ),
                h,
            );
        }
        h = hash_text(&format!("{:?}", self.plate().layer_actions), h);
        h = hash_text(&format!("{:?}", self.mixes), h);
        if self.resin() {
            if let Ok(t) = serde_json::to_string(&(&self.resin_printer, &self.resin_process, &self.resin_mat)) {
                h = hash_text(&t, h);
            }
        } else if let Ok(t) = serde_json::to_string(&(&self.fdm_printer, &self.fdm_process, &self.filaments)) {
            h = hash_text(&t, h);
        }
        // The plugin files too, so a changed plugin makes the last slice out of date.
        let uses = if self.resin() { &self.resin_process.plugins } else { &self.fdm_process.plugins };
        h = hash_text(&crate::plugins::fingerprint(&self.plugins, uses), h);
        // And the support plugin's file, when it builds the supports.
        if !self.resin() && self.fdm_process.support == crate::profiles::SupportKind::Plugin {
            h = hash_text(self.plugins.get(&self.fdm_process.support_plugin).map(|p| p.hash.as_str()).unwrap_or("missing"), h);
        }
        h
    }

    pub fn result_is_current(&self) -> bool {
        let fp = self.current_fingerprint();
        if self.resin() {
            self.resin_result.is_some() && self.resin_fingerprint == fp
        } else {
            self.fdm_result.is_some() && self.fdm_fingerprint == fp
        }
    }

    pub fn start_slice(&mut self) {
        if self.resin() {
            self.start_slice_resin();
        } else {
            self.start_slice_fdm();
        }
    }

    fn start_slice_fdm(&mut self) {
        let objects: Vec<PlateObject> = self.plate().objects.iter().filter(|o| o.visible).cloned().collect();
        if objects.is_empty() {
            self.toasts.push(Toast {
                text: "There's nothing on the plate to slice.".into(),
                kind: ToastKind::Info,
                until: f64::MAX,
            });
            return;
        }
        let job = FdmJob {
            objects: Vec::new(),
            printer: self.fdm_printer.clone(),
            filaments: self.filaments.clone(),
            mixes: self.mixes.clone(),
            process: self.fdm_process.clone(),
            z_changes: self.plate().z_changes.clone(),
            layer_actions: self.plate().layer_actions.clone(),
            thumbnails: Vec::new(),
        };
        let (mut steps, mut plugin_notes) = match crate::plugins::steps(&self.plugins, &self.fdm_process.plugins, &[crate::plugins::manifest::Kind::Gcode, crate::plugins::manifest::Kind::FdmLayers]) {
            Ok(s) => s,
            Err(e) => {
                self.toasts.push(Toast { text: e, kind: ToastKind::Bad, until: f64::MAX });
                return;
            }
        };
        if self.fdm_process.support == crate::profiles::SupportKind::Plugin {
            match crate::plugins::hooks::support::step(&self.plugins, &self.fdm_process.support_plugin, &self.fdm_process.plugins, false) {
                Ok((step, note)) => {
                    steps.extend(step);
                    plugin_notes.extend(note);
                }
                Err(e) => {
                    self.toasts.push(Toast { text: e, kind: ToastKind::Bad, until: f64::MAX });
                    return;
                }
            }
        }
        let fingerprint = self.current_fingerprint();
        let tint = self.filaments[0].color;
        self.spawn_job("Slicing", move |progress| {
            let mut job = job;
            job.objects = objects
                .iter()
                .map(job_object)
                .collect();
            let meshes: Vec<Arc<Mesh>> = job.objects.iter().map(|o| Arc::new(o.mesh.clone())).collect();
            job.thumbnails = fdm::thumbnails::parse_specs(&job.printer.thumbnails)
                .into_iter()
                .map(|s| {
                    let (width, height, rgb) = project::render_thumbnail(&meshes, s.width, s.height, tint);
                    fdm::thumbnails::Thumbnail { width, height, format: s.format, rgb }
                })
                .collect();
            let mut res = fdm::slice_with(&job, &steps, progress)?;
            res.warnings.extend(plugin_notes);
            Ok(JobOutcome::Fdm(Arc::new(res), fingerprint))
        });
    }

    fn start_slice_resin(&mut self) {
        self.refresh_supports();
        let objects: Vec<PlateObject> = self.plate().objects.iter().filter(|o| o.visible).cloned().collect();
        if objects.is_empty() {
            self.toasts.push(Toast {
                text: "There's nothing on the plate to slice.".into(),
                kind: ToastKind::Info,
                until: f64::MAX,
            });
            return;
        }
        let supports: Vec<Arc<Mesh>> = objects
            .iter()
            .filter_map(|o| self.supports.get(&o.id).map(|c| c.mesh.clone()))
            .collect();
        let printer = self.resin_printer.clone();
        let process = self.resin_process.clone();
        let material = self.resin_mat.clone();
        let raster = self.raster.clone();
        let name = objects.first().map(|o| o.name.clone()).unwrap_or_else(|| "print".into());
        let fingerprint = self.current_fingerprint();
        let (steps, plugin_notes) = match crate::plugins::steps(&self.plugins, &self.resin_process.plugins, &[crate::plugins::manifest::Kind::ResinLayers]) {
            Ok(s) => s,
            Err(e) => {
                self.toasts.push(Toast { text: e, kind: ToastKind::Bad, until: f64::MAX });
                return;
            }
        };
        self.spawn_job("Slicing", move |progress| {
            progress.set(0.01, "Gathering the print");
            let mut solid = Mesh::default();
            let mut negative = Mesh::default();
            for o in &objects {
                solid.append(&o.world_mesh());
                if let Some(c) = o.world_cavity() {
                    solid.append(&c);
                }
                negative.append(&o.world_holes());
            }
            for s in &supports {
                solid.append(s);
            }
            let job = ResinJob {
                solid: Arc::new(solid),
                negative: Arc::new(negative),
                printer,
                material,
                process,
                name,
            };
            // If the graphics card has trouble, finish on the processor anyway.
            let first = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| resin::slice(&job, raster.as_ref(), progress)));
            let res = match first {
                Ok(Ok(r)) => r,
                Ok(Err(e)) if e == "Cancelled" => return Err(e),
                Ok(Err(_)) | Err(_) => resin::slice(&job, None, progress)?,
            };
            let mut res = res;
            if !steps.is_empty() {
                progress.set(0.98, "Running plugins");
                resin::apply_plugins(&mut res, &job, &steps, &progress.plugin_hooks())?;
            }
            res.warnings.extend(plugin_notes);
            Ok(JobOutcome::Resin(Arc::new(res), Arc::new(job), fingerprint))
        });
    }

    // ------------------------------------------------------------- exports

    /// Save straight to the path given on the command line, then quit.
    pub fn run_cli_export(&mut self, ctx: &egui::Context) {
        let Some(path) = self.export_to.take() else { return };
        let quit_after = self.screenshot.is_none();
        if let Some(p) = crate::plugins::hooks::export::for_path(&self.plugins.plugins, &path, self.resin()).cloned() {
            let bytes = if self.resin() {
                match (self.resin_result.clone(), self.resin_job.clone()) {
                    (Some(res), Some(job)) => {
                        let thumb = project::render_thumbnail(&[job.solid.clone()], 400, 300, self.resin_mat.color);
                        crate::plugins::hooks::export::resin(&p, &job, &res, Some(&thumb), &Progress::default())
                    }
                    _ => Err("Nothing was sliced, so nothing was saved.".to_string()),
                }
            } else {
                match self.fdm_result.clone() {
                    Some(res) => crate::plugins::hooks::export::fdm(&p, &res.gcode, &self.default_name(), &Default::default()),
                    None => Err("Nothing was sliced, so nothing was saved.".to_string()),
                }
            };
            if let Err(e) = bytes.and_then(|b| crate::save::write(&path, &b)) {
                eprintln!("Couldn't save: {e}");
                crate::exit(1);
            }
        } else if self.resin() {
            let (Some(res), Some(job)) = (self.resin_result.clone(), self.resin_job.clone()) else {
                eprintln!("Nothing was sliced, so nothing was saved.");
                crate::exit(1);
            };
            let format = match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
                "ctb" => export::ResinFormat::Ctb,
                "goo" => export::ResinFormat::Goo,
                "zip" => export::ResinFormat::PngZip,
                other => match export::ResinFormat::from_extension(other) {
                    Some(f) => f,
                    None => export::ResinFormat::Sl1,
                },
            };
            // A bare Anycubic extension on the command line picks that model's file type.
            let mut job = job;
            if format == export::ResinFormat::Anycubic {
                let mut j = (*job).clone();
                j.printer.format = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_string();
                job = std::sync::Arc::new(j);
            }
            let tint = self.resin_mat.color;
            let thumb = project::render_thumbnail(&[job.solid.clone()], 400, 300, tint);
            if let Err(e) = export::export(&path, format, &job, &res, Some(&thumb), &Progress::default()) {
                eprintln!("Couldn't save: {e}");
                crate::exit(1);
            }
        } else {
            let Some(res) = self.fdm_result.clone() else {
                eprintln!("Nothing was sliced, so nothing was saved.");
                crate::exit(1);
            };
            if let Err(e) = crate::save::write(&path, &crate::fdm::file_bytes(&res.gcode, &path)) {
                eprintln!("Couldn't save: {e}");
                crate::exit(1);
            }
        }
        println!("Saved {}", path.display());
        if quit_after {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    pub fn export_print(&mut self, ctx: &egui::Context) {
        if self.resin() {
            self.export_resin(ctx);
        } else {
            self.export_gcode(ctx);
        }
    }

    fn default_name(&self) -> String {
        self.plate().objects.first().map(|o| o.name.clone()).unwrap_or_else(|| "print".into())
    }

    fn export_gcode(&mut self, ctx: &egui::Context) {
        if self.fdm_result.is_none() {
            self.toast(ctx, ToastKind::Info, crate::i18n::tr("Slice the plate first."));
            return;
        }
        let binary = self.fdm_printer.binary_gcode;
        let ext = if binary { "bgcode" } else { "gcode" };
        let mut dialog = FileDialog::save().filter(if binary { "Binary G-code" } else { "G-code" }, &[ext]);
        // Formats plugins write: picked by the ending of the name typed.
        for p in self.plugins.plugins.iter().filter(|p| p.manifest.kind == crate::plugins::manifest::Kind::Exporter && p.manifest.printer == crate::plugins::manifest::Printer::Fdm) {
            let exts: Vec<&str> = p.manifest.extensions.iter().map(String::as_str).collect();
            dialog = dialog.filter(&p.manifest.name, &exts);
        }
        let dialog = dialog
            .file_name(format!("{}.{ext}", super::dialogs::file_stem(&self.fdm_result.as_ref().map(|r| r.file_name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| self.default_name()))))
            .title("Save printer instructions");
        self.dialogs.ask(dialog, Pick::SaveGcode);
    }

    pub(super) fn export_gcode_to(&mut self, ctx: &egui::Context, path: PathBuf) {
        let Some(res) = self.fdm_result.clone() else {
            self.toast(ctx, ToastKind::Info, crate::i18n::tr("Slice the plate first."));
            return;
        };
        self.last_export_gcode = Some(path.clone());
        self.spawn_job("Saving", move |_| {
            crate::save::write(&path, &crate::fdm::file_bytes(&res.gcode, &path))?;
            Ok(JobOutcome::Saved(format!("Saved {}", path.display())))
        });
    }

    fn export_resin(&mut self, ctx: &egui::Context) {
        if self.resin_result.is_none() || self.resin_job.is_none() {
            self.toast(ctx, ToastKind::Info, crate::i18n::tr("Slice the plate first."));
            return;
        }
        if let Some(p) = self.resin_plugin_format.as_ref().and_then(|id| self.plugins.get(id)) {
            let ext = p.manifest.extensions[0].clone();
            let dialog = FileDialog::save()
                .filter(&p.manifest.name, &[ext.as_str()])
                .file_name(format!("{}.{ext}", super::dialogs::file_stem(&self.default_name())))
                .title("Save the print");
            let id = p.id().to_owned();
            self.dialogs.ask(dialog, Pick::SavePluginFile(id));
            return;
        }
        let format = self.resin_format;
        let ext = format.extension_for(&self.resin_printer);
        let dialog = FileDialog::save()
            .filter(format.label(), &[ext])
            .file_name(format!("{}.{ext}", super::dialogs::file_stem(&self.default_name())))
            .title("Save the print");
        self.dialogs.ask(dialog, Pick::SaveResin(format));
    }

    /// Saves the print in a plugin's file format.
    pub(super) fn export_plugin_to(&mut self, ctx: &egui::Context, id: &str, path: PathBuf) {
        let Some(p) = self.plugins.get(id).cloned() else { return };
        if self.resin() {
            let (Some(res), Some(job)) = (self.resin_result.clone(), self.resin_job.clone()) else {
                self.toast(ctx, ToastKind::Info, crate::i18n::tr("Slice the plate first."));
                return;
            };
            let tint = self.resin_mat.color;
            self.spawn_job("Saving", move |progress| {
                let thumb = project::render_thumbnail(&[job.solid.clone()], 400, 300, tint);
                let bytes = crate::plugins::hooks::export::resin(&p, &job, &res, Some(&thumb), progress)?;
                crate::save::write(&path, &bytes)?;
                Ok(JobOutcome::Saved(format!("Saved {}", path.display())))
            });
        } else {
            let Some(res) = self.fdm_result.clone() else {
                self.toast(ctx, ToastKind::Info, crate::i18n::tr("Slice the plate first."));
                return;
            };
            let name = self.default_name();
            self.spawn_job("Saving", move |progress| {
                let bytes = crate::plugins::hooks::export::fdm(&p, &res.gcode, &name, &progress.plugin_hooks())?;
                crate::save::write(&path, &bytes)?;
                Ok(JobOutcome::Saved(format!("Saved {}", path.display())))
            });
        }
    }

    pub(super) fn export_resin_to(&mut self, ctx: &egui::Context, format: ResinFormat, path: PathBuf) {
        self.export_resin_variant(ctx, format, None, path);
    }

    /// Save the resin print; `variant` names the Anycubic file kind (`pm5s`) when it should differ
    /// from the printer's own, which the Anycubic writer otherwise follows.
    pub(super) fn export_resin_variant(&mut self, ctx: &egui::Context, format: ResinFormat, variant: Option<String>, path: PathBuf) {
        let (Some(res), Some(mut job)) = (self.resin_result.clone(), self.resin_job.clone()) else {
            self.toast(ctx, ToastKind::Info, crate::i18n::tr("Slice the plate first."));
            return;
        };
        if let Some(v) = variant.filter(|v| *v != job.printer.format) {
            let mut other = (*job).clone();
            other.printer.format = v;
            job = Arc::new(other);
        }
        let tint = self.resin_mat.color;
        self.spawn_job("Saving", move |progress| {
            let thumb = project::render_thumbnail(&[job.solid.clone()], 400, 300, tint);
            export::export(&path, format, &job, &res, Some(&thumb), progress)?;
            Ok(JobOutcome::Saved(format!("Saved {}", path.display())))
        });
    }

    /// Send the sliced print to the printer set in the send dialog: G-code for a filament
    /// printer (binary when the printer takes it), the print file for a resin printer.
    pub fn send_to_printer(&mut self, ctx: &egui::Context) {
        let stem = super::dialogs::file_stem(&self.default_name());
        if self.resin() {
            let (Some(res), Some(job)) = (self.resin_result.clone(), self.resin_job.clone()) else {
                self.toast(ctx, ToastKind::Info, crate::i18n::tr("Slice the plate first."));
                return;
            };
            let p = &self.resin_printer;
            let (host, key, kind, format, tint) = (p.host.clone(), p.host_key.clone(), p.host_kind, self.resin_format, self.resin_mat.color);
            let name = format!("{stem}.{}", format.extension_for(p));
            self.spawn_job("Sending to the printer", move |progress| {
                // The formats write to a file; send what they wrote.
                let tmp = std::env::temp_dir().join(format!("hybridslicer-send-{}-{name}", std::process::id()));
                let thumb = project::render_thumbnail(&[job.solid.clone()], 400, 300, tint);
                let written = export::export(&tmp, format, &job, &res, Some(&thumb), progress).and_then(|_| std::fs::read(&tmp).map_err(|e| e.to_string()));
                let _ = std::fs::remove_file(&tmp);
                progress.set(0.95, "Sending to the printer");
                let message = project::send_to_printer(kind, &host, &key, &name, &written?)?;
                Ok(JobOutcome::Saved(message))
            });
            return;
        }
        let Some(res) = self.fdm_result.clone() else {
            self.toast(ctx, ToastKind::Info, crate::i18n::tr("Slice the plate first."));
            return;
        };
        let p = &self.fdm_printer;
        let (host, key, kind) = (p.host.clone(), p.host_key.clone(), p.host_kind);
        let stem = if res.file_name.is_empty() { stem } else { super::dialogs::file_stem(&res.file_name) };
        let name = format!("{stem}.{}", if p.binary_gcode { "bgcode" } else { "gcode" });
        self.spawn_job("Sending to the printer", move |_| {
            let bytes = crate::fdm::file_bytes(&res.gcode, std::path::Path::new(&name));
            let message = project::send_to_printer(kind, &host, &key, &name, &bytes)?;
            Ok(JobOutcome::Saved(message))
        });
    }

    /// Ask the local network for printers; the answers fill the send dialog's list.
    pub fn find_printers(&mut self) {
        self.spawn_job("Looking for printers", move |_| Ok(JobOutcome::Found(crate::network::find(std::time::Duration::from_secs(3))?)));
    }

    /// Save the plate, or only the selected models, as one STL file.
    pub fn export_stl(&mut self, ctx: &egui::Context, only_selection: bool) {
        let objects = self.stl_objects(only_selection);
        if objects.is_empty() {
            let text = if only_selection { "Select the models to save first." } else { "There's nothing on the plate to save." };
            self.toast(ctx, ToastKind::Info, crate::i18n::tr(text));
            return;
        }
        let name = match (only_selection, objects.as_slice()) {
            (true, [one]) => one.name.clone(),
            (true, many) => merged_name(many.iter().map(|o| o.name.as_str())),
            _ => self.default_name(),
        };
        let dialog = FileDialog::save().filter("STL", &["stl"]).file_name(format!("{}.stl", super::dialogs::file_stem(&name)));
        self.dialogs.ask(dialog, Pick::SaveStl { only_selection });
    }

    /// The models [`Self::export_stl`] saves: the visible ones, or only the selected.
    fn stl_objects(&self, only_selection: bool) -> Vec<PlateObject> {
        self.plate()
            .objects
            .iter()
            .filter(|o| o.visible && (!only_selection || self.selection.contains(&o.id)))
            .cloned()
            .collect()
    }

    pub(super) fn export_stl_to(&mut self, ctx: &egui::Context, only_selection: bool, path: PathBuf) {
        let objects = self.stl_objects(only_selection);
        if objects.is_empty() {
            self.toast(ctx, ToastKind::Info, crate::i18n::tr("There's nothing on the plate to save."));
            return;
        }
        let supports: Vec<Arc<Mesh>> = objects
            .iter()
            .filter_map(|o| self.supports.get(&o.id).map(|c| c.mesh.clone()))
            .collect();
        self.spawn_job("Saving", move |_| {
            let mut all = Mesh::default();
            for o in &objects {
                all.append(&o.world_mesh());
                if let Some(c) = o.world_cavity() {
                    all.append(&c);
                }
            }
            for s in &supports {
                all.append(s);
            }
            all.write_stl(&path)?;
            Ok(JobOutcome::Saved(format!("Saved {}", path.display())))
        });
    }

    pub fn save_project(&mut self, ctx: &egui::Context, force_dialog: bool) {
        match (&self.project_path, force_dialog) {
            (Some(p), false) => self.save_project_to(ctx, p.clone()),
            _ => {
                let dialog = FileDialog::save()
                    .filter("HybridSlicer project", &[crate::project::EXTENSION])
                    .file_name(format!("{}.{}", super::dialogs::file_stem(&self.default_name()), crate::project::EXTENSION));
                self.dialogs.ask(dialog, Pick::SaveProject);
            }
        }
    }

    pub(super) fn save_project_to(&mut self, ctx: &egui::Context, path: PathBuf) {
        let s = project::ProjectSettings {
            resin_mode: self.resin(),
            fdm_printer: self.fdm_printer.clone(),
            fdm_process: self.fdm_process.clone(),
            filaments: self.filaments.clone(),
            mixes: self.mixes.clone(),
            resin_printer: self.resin_printer.clone(),
            resin_process: self.resin_process.clone(),
            resin: self.resin_mat.clone(),
        };
        match project::save(&path, &self.plates, &s) {
            Ok(()) => {
                self.toast(ctx, ToastKind::Good, format!("Saved {}", path.display()));
                self.project_path = Some(path);
            }
            Err(e) => self.toast(ctx, ToastKind::Bad, format!("Couldn't save the project: {e}")),
        }
    }

    pub fn open_project(&mut self, _ctx: &egui::Context) {
        let dialog = FileDialog::open().filter("HybridSlicer project", &[crate::project::EXTENSION, crate::project::OLD_EXTENSION]);
        self.dialogs.ask(dialog, Pick::OpenProject);
    }

    pub fn load_project_from(&mut self, ctx: &egui::Context, path: PathBuf) {
        match project::load(&path) {
            Ok((plates, s)) => {
                self.push_undo();
                self.plates = plates;
                self.active = 0;
                self.selection.clear();
                self.mode = if s.resin_mode { Mode::Resin } else { Mode::Filament };
                self.fdm_printer = s.fdm_printer;
                self.fdm_process_base = s.fdm_process.clone();
                self.fdm_process = s.fdm_process;
                if !s.filaments.is_empty() {
                    self.filaments = s.filaments;
                    self.mixes = s.mixes;
                }
                self.resin_printer = s.resin_printer;
                self.resin_process_base = s.resin_process.clone();
                self.resin_process = s.resin_process;
                self.resin_mat = s.resin;
                self.stage = Stage::Prepare;
                self.project_path = Some(path);
                self.frame_all();
            }
            Err(e) => self.toast(ctx, ToastKind::Bad, format!("Couldn't open the project: {e}")),
        }
    }

    pub fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if dropped.is_empty() {
            return;
        }
        let (plugins, dropped): (Vec<PathBuf>, Vec<PathBuf>) = dropped.into_iter().partition(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("wasm")) || crate::plugins::package::is_package_file(p));
        if !plugins.is_empty() {
            self.install_plugins_from(ctx, &plugins);
        }
        let (projects, models): (Vec<PathBuf>, Vec<PathBuf>) = dropped.into_iter().partition(|p| crate::project::is_project(p));
        if let Some(p) = projects.into_iter().next() {
            self.load_project_from(ctx, p);
        }
        if !models.is_empty() {
            self.import_files(models);
        }
    }

    pub fn handle_keys(&mut self, ctx: &egui::Context) {
        // The plate keeps the keyboard after its right-click menu closes: that is no field to type
        // into, so the keys run as when nothing has the keyboard.
        let field = ctx.memory(|m| m.focused()).filter(|id| Some(*id) != self.plate_view);
        let typed = ctx.input(|i| i.events.iter().any(types_text));
        self.typed_in = (field, field.is_some() && (typed || (self.typed_in.0 == field && self.typed_in.1)));
        // While a new key is being picked, the keypress belongs to that; an open menu, or the menu
        // bar holding the keyboard (Alt or F10), drives the keys.
        if self.capturing.is_some() || craft_menu::bar::is_open(ctx) || craft_menu::bar::is_focused(ctx) {
            self.delete_pressed = false;
            return;
        }
        // In a text field, Delete deletes text and letters are typed. Only undo and redo still
        // reach the plate, until something is typed: from then on they take back the typing.
        let kept = |c: Command, b: &crate::keys::Binding| field.is_some() && (self.typed_in.1 || !b.modifiers().command || !matches!(c, Command::Undo | Command::Redo));
        let mut commands = Vec::new();
        ctx.input_mut(|i| {
            for (command, b) in self.keys.in_matching_order() {
                if !kept(command, &b) && i.consume_key(b.modifiers(), b.key) {
                    commands.push(command);
                }
            }
        });
        // The Delete key seen in the window's own input but not here, with nothing else focused:
        // the runtime kept it from the plate (on Windows it did, #128). It still deletes the
        // selection. A focused field or list keeps its Delete.
        if std::mem::take(&mut self.delete_pressed) && field.is_none() && !commands.contains(&Command::Delete) {
            commands.push(Command::Delete);
        }
        for c in commands {
            self.run_command(c, ctx);
        }
    }

    /// Do what a key or a menu entry asks for.
    pub fn run_command(&mut self, command: Command, ctx: &egui::Context) {
        match command {
            Command::AddModels => self.import_dialog(),
            Command::SaveProject => self.save_project(ctx, false),
            Command::SaveProjectAs => self.save_project(ctx, true),
            Command::Slice => self.start_slice(),
            Command::SavePrint => self.export_print(ctx),
            Command::Undo => self.do_undo(),
            Command::Redo => self.do_redo(),
            Command::Duplicate => self.duplicate_selected(),
            Command::SelectAll => self.select_all(),
            Command::Delete => self.delete_selected(),
            Command::ToolMove => self.tool = Tool::Move,
            Command::ToolRotate => self.tool = Tool::Rotate,
            Command::ToolScale => self.tool = Tool::Scale,
            Command::LayFlat => self.tool = Tool::LayFlat,
            Command::Cut => self.tool = Tool::Cut,
            Command::Arrange => self.arrange_now(ctx),
            Command::ArrangeSelection => self.arrange_selection_now(ctx),
            Command::Orient => self.orient_selected(),
            Command::HomeView => self.frame_all(),
            // The window fills the screen, without a title bar; F11 again brings it back.
            Command::Fullscreen => ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!super::frame::fullscreen(ctx))),
            Command::TogglePreview => {
                self.stage = if self.stage == Stage::Prepare { Stage::Preview } else { Stage::Prepare };
            }
            Command::Preferences => self.open_preferences(None),
            Command::ToggleAgent => {
                self.prefs.agent.shown = !self.prefs.agent.shown;
                self.prefs.save();
            }
        }
    }

    /// Point the camera so the whole plate fits in view at any window shape.
    pub fn frame_all(&mut self) {
        let (bx, by) = self.bed();
        self.camera.target = Vec3::new(bx * 0.5, by * 0.5, self.scene_mid_height());
        self.camera.yaw = 0.55;
        self.camera.pitch = 0.6;
        let half_v = 16f32.to_radians();
        let half_h = (half_v.tan() * self.camera.aspect.max(0.1)).atan();
        let radius = 0.5 * (bx * bx + by * by).sqrt();
        self.camera.dist = (radius / half_v.min(half_h).sin() * 0.98).max(60.0);
        if self.framed && self.zoom_on_start > 1.0 {
            self.camera.dist /= self.zoom_on_start;
            self.camera.target = world_bounds_of(&self.plate().objects)
                .map(|(a, b)| (a + b) * 0.5)
                .unwrap_or(self.camera.target);
            self.zoom_on_start = 1.0;
        }
    }

    fn scene_mid_height(&self) -> f32 {
        world_bounds_of(&self.plate().objects).map(|(_, b)| b.z * 0.3).unwrap_or(0.0)
    }
}

const SESSION_VERSION: u32 = 2;

#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
struct Session {
    /// Bumped when saved settings shouldn't carry over.
    version: u32,
    resin: bool,
    advanced: bool,
    fdm_printer: Option<FdmPrinter>,
    fdm_process: Option<FdmProcess>,
    fdm_process_base: Option<FdmProcess>,
    filaments: Vec<Filament>,
    mixes: Vec<crate::mixing::MixedFilament>,
    resin_printer: Option<ResinPrinter>,
    resin_process: Option<ResinProcess>,
    resin_process_base: Option<ResinProcess>,
    resin_mat: Option<ResinMaterial>,
    layout: Option<super::dock::SavedLayout>,
    /// The space arranging leaves between models: for filament, then resin.
    arrange_gap: Option<[f32; 2]>,
}

impl App {
    /// Remember the chosen printer, material and settings for next time.
    pub fn save_session(&self) {
        if !self.keeps_session {
            return;
        }
        let s = Session {
            version: SESSION_VERSION,
            resin: self.resin(),
            advanced: self.advanced,
            fdm_printer: Some(self.fdm_printer.clone()),
            fdm_process: Some(self.fdm_process.clone()),
            fdm_process_base: Some(self.fdm_process_base.clone()),
            filaments: self.filaments.clone(),
            mixes: self.mixes.clone(),
            resin_printer: Some(self.resin_printer.clone()),
            resin_process: Some(self.resin_process.clone()),
            resin_process_base: Some(self.resin_process_base.clone()),
            resin_mat: Some(self.resin_mat.clone()),
            layout: Some(self.layout.to_saved()),
            arrange_gap: Some(self.arrange_gap),
        };
        if let Ok(text) = serde_json::to_string_pretty(&s) {
            let _ = crate::save::write_private(&config_dir().join("session.json"), text.as_bytes());
        }
    }

    pub fn load_session(&mut self) {
        let Ok(text) = std::fs::read_to_string(config_dir().join("session.json")) else { return };
        // A damaged session file is simply ignored.
        let Ok(s) = serde_json::from_str::<Session>(&text) else { return };
        self.advanced = s.advanced;
        if s.resin && self.mode == Mode::Filament {
            self.mode = Mode::Resin;
        }
        if let Some(v) = s.fdm_printer {
            self.fdm_printer = v;
        }
        if let Some(v) = s.fdm_process {
            self.fdm_process = v;
        }
        if let Some(v) = s.fdm_process_base {
            self.fdm_process_base = v;
        }
        if !s.filaments.is_empty() {
            self.filaments = s.filaments;
        }
        self.mixes = s.mixes;
        if let Some(v) = s.resin_printer {
            self.resin_printer = v;
        }
        // Saved before the lighter supports: keep the new support defaults.
        if s.version >= SESSION_VERSION {
            if let Some(v) = s.resin_process {
                self.resin_process = v;
            }
            if let Some(v) = s.resin_process_base {
                self.resin_process_base = v;
            }
        }
        if let Some(v) = s.resin_mat {
            self.resin_mat = v;
        }
        if let Some(l) = &s.layout {
            self.layout = super::dock::DockLayout::from_saved(l);
        }
        if let Some(g) = s.arrange_gap {
            self.arrange_gap = g.map(|v| v.clamp(0.0, 50.0));
        }
    }
}

/// Read a model, tidy it, and report anything that had to be fixed.
pub fn load_model(path: &std::path::Path) -> Result<(String, Mesh, Vec<String>), String> {
    let mut m = mesh::load(path)?;
    let notes = m.repair();
    m.compact();
    Ok((stem_of(path), m, notes))
}

/// A name for models put together: what their names have in common ("Bear" for
/// "Bear part 1" and "Bear part 2"), or a plain one.
fn merged_name<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let names: Vec<&str> = names.collect();
    let Some(first) = names.first() else { return "Merged model".into() };
    let mut common = first.to_string();
    for n in &names[1..] {
        let len = common.chars().zip(n.chars()).take_while(|(a, b)| a == b).count();
        common = common.chars().take(len).collect();
    }
    let mut c = common.trim_end_matches(|ch: char| ch.is_ascii_digit() || ch.is_whitespace()).to_string();
    for end in [" part", " lower", " upper", " copy"] {
        if let Some(s) = c.strip_suffix(end) {
            c = s.to_string();
        }
    }
    let c = c.trim().to_string();
    if c.chars().count() < 2 { "Merged model".into() } else { c }
}

/// Whether `events`, the window's input before the craft-ui runtime routes it, hold a fresh press
/// of a key bound to Delete, with that key's modifiers.
pub(super) fn delete_pressed(keys: &crate::keys::Keymap, events: &[egui::Event]) -> bool {
    let bound = keys.bindings(Command::Delete);
    events.iter().any(|e| match e {
        egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. } => {
            bound.iter().any(|b| b.key == *key && modifiers.matches_logically(b.modifiers()))
        }
        _ => false,
    })
}

/// Whether `event` changes the text of the field that holds the keyboard.
fn types_text(event: &egui::Event) -> bool {
    use egui::{Event, Key};
    matches!(event, Event::Text(_) | Event::Paste(_) | Event::Cut | Event::Ime(_) | Event::Key { key: Key::Backspace | Key::Delete, pressed: true, .. })
}

#[cfg(test)]
mod key_tests {
    use super::super::StartOptions;
    use super::*;
    use egui::{Event, Id, Key, Modifiers};

    /// One frame's key handling, with `focus` holding the keyboard as it does while drawn.
    fn frame(app: &mut App, ctx: &egui::Context, focus: Option<Id>, events: Vec<Event>) {
        let input = egui::RawInput { events, ..Default::default() };
        ctx.run_ui(input, |ui| {
            ui.memory_mut(|m| match focus {
                Some(id) => m.request_focus(id),
                None => m.stop_text_input(),
            });
            app.handle_keys(ui.ctx());
        })
        .textures_delta
        .clear();
    }

    fn press(key: Key, modifiers: Modifiers) -> Event {
        Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
    }

    fn app() -> (App, egui::Context) {
        let ctx = egui::Context::default();
        let mut app = App::build(&ctx, None, StartOptions { empty: true, no_session: true, ..Default::default() });
        app.plate_view = Some(Id::new("plate"));
        app.push_undo();
        (app, ctx)
    }

    #[test]
    fn keys_still_run_when_the_plate_holds_the_keyboard() {
        // Closing the plate's right-click menu leaves the keyboard with the plate.
        let (mut app, ctx) = app();
        let plate = app.plate_view;
        frame(&mut app, &ctx, plate, vec![press(Key::Z, Modifiers::COMMAND)]);
        assert!(app.undo.is_empty(), "Ctrl+Z takes back the last step");
        app.tool = Tool::Move;
        frame(&mut app, &ctx, plate, vec![press(Key::R, Modifiers::NONE)]);
        assert!(app.tool == Tool::Rotate, "a plain key picks its tool");
    }

    #[test]
    fn undo_reaches_the_plate_from_a_field_until_something_is_typed() {
        let (mut app, ctx) = app();
        let (field, other) = (Some(Id::new("field")), Some(Id::new("other field")));
        app.tool = Tool::Move;
        frame(&mut app, &ctx, field, vec![press(Key::R, Modifiers::NONE)]);
        assert!(app.tool == Tool::Move, "letters belong to the field");
        frame(&mut app, &ctx, field, vec![press(Key::Z, Modifiers::COMMAND)]);
        assert!(app.undo.is_empty(), "nothing typed yet, so Ctrl+Z is the plate's");

        app.push_undo();
        frame(&mut app, &ctx, field, vec![Event::Text("5".into())]);
        frame(&mut app, &ctx, field, vec![press(Key::Z, Modifiers::COMMAND)]);
        assert_eq!(app.undo.len(), 1, "after typing, Ctrl+Z is the field's");
        frame(&mut app, &ctx, other, vec![press(Key::Z, Modifiers::COMMAND)]);
        assert!(app.undo.is_empty(), "typing in one field doesn't count for the next");
    }
}

#[cfg(test)]
mod island_tests {
    use super::*;

    #[test]
    fn marks_stay_while_a_moved_model_is_looked_at_again() {
        let ctx = egui::Context::default();
        let mut app = App::build(&ctx, None, crate::app::StartOptions { empty: true, no_session: true, ..Default::default() });
        let mut m = crate::mesh::make_box(Vec3::splat(10.0));
        m.append(&crate::mesh::make_box(Vec3::splat(3.0)).transformed(&Mat4::from_translation(Vec3::new(14.0, 0.0, 5.0))));
        let mut o = PlateObject::new("parts", m);
        o.pos = Vec3::new(40.0, 40.0, 0.0);
        o.drop_to_plate(0.0);
        let id = o.id;
        app.plate_mut().objects.push(o);
        let found = |app: &mut App| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while app.refresh_islands() {
                assert!(std::time::Instant::now() < end, "still looking");
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        };
        found(&mut app);
        let (key, count) = (app.islands[&id].key.clone(), app.islands[&id].spots.len());
        assert_eq!(count, 1);
        // Moved: the old mark is still there while the search runs, then a new result takes its place.
        app.plate_mut().objects[0].pos.x += 0.02;
        app.refresh_islands();
        assert_eq!(app.islands[&id].spots.len(), 1);
        found(&mut app);
        assert!(app.islands[&id].key != key && app.islands[&id].spots.len() == 1);
        // Turned: the old mark would sit in the wrong place.
        app.plate_mut().objects[0].rot *= glam::Quat::from_rotation_z(0.5);
        app.refresh_islands();
        assert!(!app.islands.contains_key(&id));
    }
}

#[cfg(test)]
mod merge_tests {
    #[test]
    fn merged_names() {
        assert_eq!(super::merged_name(["Bear part 1", "Bear part 2"].into_iter()), "Bear");
        assert_eq!(super::merged_name(["Bear lower", "Bear upper"].into_iter()), "Bear");
        assert_eq!(super::merged_name(["Cube", "Ball"].into_iter()), "Merged model");
    }

    #[test]
    fn the_delete_key_is_seen_before_the_runtime_routes_it() {
        use egui::{Event, Key, Modifiers};
        let keys = crate::keys::Keymap::default();
        let press = |key, pressed, repeat, modifiers| Event::Key { key, physical_key: None, pressed, repeat, modifiers };
        assert!(super::delete_pressed(&keys, &[press(Key::Delete, true, false, Modifiers::NONE)]));
        assert!(super::delete_pressed(&keys, &[press(Key::Backspace, true, false, Modifiers::NONE)]));
        // A release, a held key's repeat, Ctrl+Delete or another key deletes nothing.
        assert!(!super::delete_pressed(&keys, &[press(Key::Delete, false, false, Modifiers::NONE)]));
        assert!(!super::delete_pressed(&keys, &[press(Key::Delete, true, true, Modifiers::NONE)]));
        assert!(!super::delete_pressed(&keys, &[press(Key::Delete, true, false, Modifiers::COMMAND)]));
        assert!(!super::delete_pressed(&keys, &[press(Key::D, true, false, Modifiers::NONE)]));
    }
}

/// The finished shape of a text or drawing: joined to or cut out of `target`, or lying on
/// the middle of the plate when there is none.
fn shape_outcome(region: crate::geom::Region, tools: &super::ShapeTools, target: Option<PlateObject>, bed: (f32, f32), name: String) -> Result<JobOutcome, String> {
    use crate::meshops::{boolean, flat_shape, shape_on, BoolOp};
    match target {
        Some(o) => {
            let world = o.world_mesh();
            // Raised text reaches half a millimetre into the model, so it holds on a curve too;
            // cut text starts half a millimetre above the surface, so the cut is clean.
            let (below, above, op) = if tools.cut { (tools.depth, 0.5, BoolOp::Subtract) } else { (0.5, tools.depth, BoolOp::Join) };
            let solid = shape_on(&world, &region, tools.face, below, above);
            let m = boolean(&world, &solid, op);
            let note = if tools.cut { "Cut into the model." } else { "Raised on the model." };
            Ok(JobOutcome::Reshaped { replace: vec![o.id], like: Some(o.id), name: o.name.clone(), mesh: m, note: crate::i18n::tr(note).to_string() })
        }
        None => {
            let mut m = flat_shape(&region, tools.depth);
            for v in &mut m.v {
                v.x += bed.0 * 0.5;
                v.y += bed.1 * 0.5;
            }
            Ok(JobOutcome::Reshaped { replace: Vec::new(), like: None, name, mesh: m, note: crate::i18n::tr("Added to the plate.").to_string() })
        }
    }
}

/// One island the support tool lists: which object, its lowest point relative
/// to the object's place (to know it again), and where it is now.
#[derive(Clone, Debug)]
pub struct IslandRow {
    pub id: u64,
    pub rel: Vec3,
    pub spot: supports::IslandSpot,
    /// Its coloured surface, kept relative like the cache, and how far to move it sideways.
    pub mesh: u64,
    pub shift: Vec3,
}

/// A model on the plate as the filament slicer takes it: placed where it prints, with its own
/// settings. The slice and the support preview build theirs the same way.
pub(super) fn job_object(o: &PlateObject) -> JobObject {
    JobObject {
        name: o.name.clone(),
        mesh: o.world_mesh(),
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
        parts: o.part_meshes(),
        paint: o.paint.clone().filter(|p| p.len() == o.mesh.t.len()),
        paint_depth: o.paint_depth,
        marks: o.marks.clone().filter(|p| p.len() == o.mesh.t.len()),
        plugin_data: o.plugin_data.clone(),
        pose: o.matrix(),
        ..Default::default()
    }
}

/// How close a built support's tip must be to a spot with none of its own to
/// hold it: the same reach as for a part starting in mid-air.
const HOLDS_WITHIN: f32 = 1.5;

/// The spots no support could be built for (`failed`) that no built support
/// holds either: a touch point not among the failed ones within reach.
fn still_unheld(failed: &[Vec3], touch: &[Vec3]) -> Vec<Vec3> {
    let is_failed = |p: Vec3| failed.iter().any(|f| f.distance(p) < 1e-3);
    let built: Vec<Vec3> = touch.iter().copied().filter(|p| !is_failed(*p)).collect();
    failed.iter().copied().filter(|f| !built.iter().any(|b| b.distance(*f) < HOLDS_WITHIN)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_support_placed_next_to_a_spot_with_none_clears_it() {
        let spot = Vec3::new(10.0, 10.0, 5.0);
        let far = Vec3::new(30.0, 10.0, 5.0);
        // Only the spot's own touch point: nothing holds it.
        assert_eq!(still_unheld(&[spot], &[spot, far]), vec![spot]);
        // A support built 1 mm away holds it.
        let near = spot + Vec3::new(1.0, 0.0, 0.2);
        assert!(still_unheld(&[spot], &[spot, near, far]).is_empty());
        // One that failed as well does not.
        assert_eq!(still_unheld(&[spot, near], &[spot, near, far]), vec![spot, near]);
        // Nor does one 2 mm away.
        let off = spot + Vec3::new(2.0, 0.0, 0.0);
        assert_eq!(still_unheld(&[spot], &[spot, off]), vec![spot]);
    }

    #[test]
    fn arranging_leaves_the_space_asked_for_in_each_mode() {
        let ctx = egui::Context::default();
        let mut app = App::build(&ctx, None, crate::app::StartOptions { empty: true, no_session: true, ..Default::default() });
        for x in [10.0, 150.0] {
            let mut o = PlateObject::new("block", crate::mesh::make_box(Vec3::new(20.0, 20.0, 5.0)));
            o.pos = Vec3::new(x, 60.0, 0.0);
            app.plate_mut().objects.push(o);
        }
        let space = |app: &App| {
            let (a, b) = app.plate().objects[0].world_bounds();
            let (c, d) = app.plate().objects[1].world_bounds();
            (c.x - b.x).max(a.x - d.x)
        };
        app.arrange_gap = [7.0, 0.5];
        app.mode = crate::app::Mode::Filament;
        app.arrange_now(&ctx);
        assert!((space(&app) - 7.0).abs() < 1e-3, "{}", space(&app));
        app.mode = crate::app::Mode::Resin;
        app.arrange_now(&ctx);
        assert!((space(&app) - 0.5).abs() < 1e-3, "{}", space(&app));
    }

    #[test]
    fn the_support_buttons_place_supports_on_every_selected_model() {
        let ctx = egui::Context::default();
        let mut app = App::build(&ctx, None, crate::app::StartOptions { empty: true, no_session: true, ..Default::default() });
        app.mode = crate::app::Mode::Resin;
        let mut ids = Vec::new();
        for x in [40.0, 90.0, 140.0] {
            let mut o = PlateObject::new("slab", crate::mesh::make_box(Vec3::new(20.0, 20.0, 3.0)));
            o.pos = Vec3::new(x, 60.0, 0.0);
            ids.push(o.id);
            app.plate_mut().objects.push(o);
        }
        let count = |app: &App, id: u64| app.plate().objects.iter().find(|o| o.id == id).unwrap().support_points.len();
        app.selection = vec![ids[0], ids[1]];
        let targets = app.support_targets(ids[0]);
        assert_eq!(targets, vec![ids[0], ids[1]]);
        let placed = app.auto_support_each(&targets);
        assert!(count(&app, ids[0]) > 0 && count(&app, ids[1]) > 0, "both selected slabs get supports");
        assert_eq!(placed, count(&app, ids[0]) + count(&app, ids[1]));
        assert_eq!(count(&app, ids[2]), 0, "the slab left out of the selection gets none");
        // A model shown but not selected is the only one the buttons act on.
        assert_eq!(app.support_targets(ids[2]), vec![ids[2]]);
    }
}
