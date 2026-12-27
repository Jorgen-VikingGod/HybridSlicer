//! What's on the build plate, and the tools that act on it directly:
//! placing, arranging, orienting, laying flat, cutting and splitting.

use crate::fdm::ZChange;
use crate::mesh::{make_frustum, Mesh, MeshReport};
use crate::resin::links::SupportLink;
use crate::resin::supports::SupportPoint;
use glam::{Mat4, Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// One painting action on a model.
#[derive(Clone, Copy, Debug)]
pub enum PaintOp {
    /// A round dab, `radius` mm wide.
    Brush { radius: f32, value: u8 },
    /// Bucket fill: the connected patch around the triangle, stopping at creases.
    Fill { angle: f32, value: u8 },
    /// The whole model.
    All { value: u8 },
}

/// Which kind of paint an action changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    /// Filament colour.
    Filament,
    /// Support enforcers and blockers, seam and fuzzy skin marks.
    Marks,
}

pub fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// A place to punch a drain hole, in the object's own coordinates.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct DrainHole {
    pub pos: [f32; 3],
    /// Pointing out of the model.
    pub normal: [f32; 3],
    pub diameter: f32,
    /// The size the other way, along the slope of the surface, for an oval hole; 0 is round.
    #[serde(default)]
    pub length: f32,
    /// How wide a funnel hole opens at the surface; 0 for a straight hole.
    #[serde(default)]
    pub opening: f32,
    /// How far it reaches into the model; 0 lets the size of the model decide.
    #[serde(default)]
    pub depth: f32,
}

impl DrainHole {
    /// A hole at `pos`, facing `normal`, shaped as the process says.
    pub fn new(pos: [f32; 3], normal: [f32; 3], p: &crate::profiles::ResinProcess) -> Self {
        use crate::profiles::DrainShape;
        let shape = p.drain_shape();
        DrainHole {
            pos,
            normal,
            diameter: p.drain_diameter,
            length: if shape == DrainShape::Oval { p.drain_length } else { 0.0 },
            opening: if shape == DrainShape::Funnel { p.drain_opening } else { 0.0 },
            depth: p.drain_depth,
        }
    }
}

/// A drain hole in printing position, as the slicer cuts it and the 3D view draws it.
#[derive(Clone, Copy, Debug)]
pub struct HoleShaft {
    /// Where it opens on the surface.
    pub at: Vec3,
    /// Out of the model.
    pub normal: Vec3,
    /// Across the hole: `across` level, `along` up the slope (or along Y on a level face).
    pub across: Vec3,
    pub along: Vec3,
    /// Half the width and half the length.
    pub r_across: f32,
    pub r_along: f32,
    /// How far a funnel hole is wider than `r_across` at the surface; 0 for a straight hole.
    /// It narrows at 45 degrees, so the funnel is this deep.
    pub flare: f32,
    /// How far it reaches into the model.
    pub depth: f32,
}

impl HoleShaft {
    /// The two directions across a hole facing `n`: one level, one up the slope.
    pub fn axes(n: Vec3) -> (Vec3, Vec3) {
        let slope = Vec3::Z - n * n.z;
        let along = if slope.length() < 1e-3 { Vec3::Y } else { slope.normalize() };
        (along.cross(n).normalize_or_zero(), along)
    }
}

#[derive(Clone)]
pub struct PlateObject {
    pub id: u64,
    pub name: String,
    pub mesh: Arc<Mesh>,
    pub mesh_id: u64,
    /// Middle of the mesh in its own coordinates; everything turns around this.
    pub pivot: Vec3,
    pub pos: Vec3,
    pub rot: Quat,
    pub scale: Vec3,
    pub report: MeshReport,
    pub visible: bool,
    // Filament overrides.
    pub extruder: usize,
    pub infill_extruder: Option<usize>,
    pub inner_wall_extruder: Option<usize>,
    pub solid_infill_extruder: Option<usize>,
    pub top_surface_extruder: Option<usize>,
    pub bottom_surface_extruder: Option<usize>,
    pub support_extruder: Option<usize>,
    pub support_interface_extruder: Option<usize>,
    pub flow: f32,
    pub infill: Option<f32>,
    pub walls: Option<u32>,
    /// Pressure advance for this model alone; set by calibration prints.
    pub pressure_advance: Option<f32>,
    /// This model's own brim width in mm, 0 for none; `None` follows the print settings.
    pub brim: Option<f32>,
    /// Settings that change between two heights of this model.
    pub ranges: Vec<crate::profiles::LayerRange>,
    /// Shapes added to the model: cut-outs, settings modifiers, support blockers and enforcers.
    pub parts: Vec<crate::profiles::ModifierPart>,
    /// Filament painted on the surface: one number per triangle of `mesh`.
    /// 0 is unpainted, `k` is filament slot `k - 1`. Dropped if it stops matching the mesh.
    pub paint: Option<Arc<Vec<u8>>>,
    /// Changes whenever the paint does, so the 3D view knows to redraw it.
    pub paint_id: u64,
    /// How far painted colour reaches into the part, in mm.
    pub paint_depth: f32,
    /// Which paint values are in use, so the view knows which pieces to draw.
    pub paint_values: Vec<u8>,
    /// Marks on the surface (support enforcers and blockers, seam, fuzzy skin):
    /// one number per triangle, 0 for none; see `paint::SUPPORT_ENFORCER` and friends.
    pub marks: Option<Arc<Vec<u8>>>,
    // Resin.
    pub support_points: Vec<SupportPoint>,
    /// Bridges, braces and kickstands placed by hand.
    pub support_links: Vec<SupportLink>,
    pub cavity: Option<Arc<Mesh>>,
    /// With an open face: the cut through that face, in the same coordinates as `cavity`.
    pub opening: Option<Arc<Mesh>>,
    pub cavity_id: u64,
    pub cavity_scale: Vec3,
    pub holes: Vec<DrainHole>,
    /// What plugins keep on this model, by plugin id (`object.data.set`).
    pub plugin_data: std::collections::BTreeMap<String, serde_json::Value>,
}

impl PlateObject {
    pub fn new(name: impl Into<String>, mesh: Mesh) -> Self {
        let report = mesh.report();
        let (a, b) = mesh.bounds();
        let pivot = (a + b) * 0.5;
        Self {
            id: next_id(),
            name: name.into(),
            mesh: Arc::new(mesh),
            mesh_id: next_id(),
            pivot,
            pos: Vec3::ZERO,
            rot: Quat::IDENTITY,
            scale: Vec3::ONE,
            report,
            visible: true,
            extruder: 0,
            infill_extruder: None,
            inner_wall_extruder: None,
            solid_infill_extruder: None,
            top_surface_extruder: None,
            bottom_surface_extruder: None,
            support_extruder: None,
            support_interface_extruder: None,
            flow: 1.0,
            infill: None,
            walls: None,
            pressure_advance: None,
            brim: None,
            ranges: Vec::new(),
            parts: Vec::new(),
            paint: None,
            paint_id: 0,
            paint_depth: 2.4,
            paint_values: Vec::new(),
            marks: None,
            support_points: Vec::new(),
            support_links: Vec::new(),
            cavity: None,
            opening: None,
            cavity_id: 0,
            cavity_scale: Vec3::ONE,
            holes: Vec::new(),
            plugin_data: Default::default(),
        }
    }

    /// Make sure the paint still fits the mesh, and note what it uses.
    pub fn refresh_paint(&mut self) {
        let n = self.mesh.t.len();
        if self.paint.as_ref().is_some_and(|p| p.len() != n || p.iter().all(|v| *v == 0)) {
            self.paint = None;
        }
        if self.marks.as_ref().is_some_and(|p| p.len() != n || p.iter().all(|v| *v == 0)) {
            self.marks = None;
        }
        self.paint_values = match self.display_paint() {
            Some(d) => {
                let mut seen = [false; 256];
                for v in &d {
                    seen[*v as usize] = true;
                }
                (0..=255u8).filter(|v| seen[*v as usize]).collect()
            }
            None => Vec::new(),
        };
        self.paint_id = next_id();
    }

    /// Filament paint and marks together, for drawing.
    pub fn display_paint(&self) -> Option<Vec<u8>> {
        if self.paint.is_none() && self.marks.is_none() {
            return None;
        }
        Some(crate::paint::display(self.paint.as_deref().map(|v| v.as_slice()), self.marks.as_deref().map(|v| v.as_slice()), self.mesh.t.len()))
    }

    /// Remove one kind of paint.
    pub fn clear_paint(&mut self, channel: Channel) {
        match channel {
            Channel::Filament => self.paint = None,
            Channel::Marks => self.marks = None,
        }
        self.refresh_paint();
    }

    /// Paint where the model was clicked. `hit` is in plate coordinates and
    /// `tri` is the triangle under it.
    pub fn paint_at(&mut self, hit: Vec3, tri: usize, op: PaintOp, channel: Channel) {
        let local = self.matrix().inverse().transform_point3(hit);
        let avg_scale = (self.scale.x.abs() + self.scale.y.abs() + self.scale.z.abs()) / 3.0;
        let n = self.mesh.t.len();
        let take = |slot: &mut Option<Arc<Vec<u8>>>| match slot.take() {
            Some(p) if p.len() == n => Some(p),
            _ => None,
        };
        let (mut paint, mut marks) = (take(&mut self.paint), take(&mut self.marks));
        // The kind being painted always has an array; the other keeps its own
        // if it has one, and is split along with the triangles.
        let (target, other) = match channel {
            Channel::Filament => (&mut paint, &mut marks),
            Channel::Marks => (&mut marks, &mut paint),
        };
        let target_arc = target.get_or_insert_with(|| Arc::new(vec![crate::paint::UNPAINTED; n]));
        let target_vec = Arc::make_mut(target_arc);
        let mut other_vec = other.as_mut().map(Arc::make_mut);
        match op {
            PaintOp::Brush { radius, value } => {
                let mesh = Arc::make_mut(&mut self.mesh);
                match other_vec.as_deref_mut() {
                    Some(o) => crate::paint::brush_with(mesh, target_vec, &mut [o], local, radius / avg_scale.max(1e-3), value),
                    None => crate::paint::brush_with(mesh, target_vec, &mut [], local, radius / avg_scale.max(1e-3), value),
                };
                self.mesh_id = next_id();
            }
            PaintOp::Fill { angle, value } => {
                crate::paint::smart_fill(&self.mesh, target_vec, tri, angle, value);
            }
            PaintOp::All { value } => {
                crate::paint::fill_all(target_vec, n, value);
            }
        }
        self.paint = paint;
        self.marks = marks;
        self.refresh_paint();
    }

    pub fn matrix(&self) -> Mat4 {
        Mat4::from_translation(self.pos)
            * Mat4::from_quat(self.rot)
            * Mat4::from_scale(self.scale)
            * Mat4::from_translation(-self.pivot)
    }

    pub fn world_mesh(&self) -> Mesh {
        self.mesh.transformed(&self.matrix())
    }

    /// The added parts with their shapes moved, turned and scaled like the model.
    pub fn part_meshes(&self) -> Vec<(crate::profiles::ModifierPart, Mesh)> {
        let m = self.matrix();
        self.parts.iter().map(|p| (p.clone(), p.mesh().transformed(&m))).collect()
    }

    /// The triangles painted with the support blocker, one flag per triangle;
    /// empty when nothing is painted.
    pub fn support_blocked(&self) -> Vec<bool> {
        match &self.marks {
            Some(m) if m.len() == self.mesh.t.len() && m.contains(&crate::paint::SUPPORT_BLOCKER) => m.iter().map(|v| *v == crate::paint::SUPPORT_BLOCKER).collect(),
            _ => Vec::new(),
        }
    }

    /// Exact bounds in printing position.
    pub fn world_bounds(&self) -> (Vec3, Vec3) {
        let m = self.matrix();
        let mut mn = Vec3::splat(f32::MAX);
        let mut mx = Vec3::splat(f32::MIN);
        for v in &self.mesh.v {
            let p = m.transform_point3(*v);
            mn = mn.min(p);
            mx = mx.max(p);
        }
        if self.mesh.v.is_empty() {
            (self.pos, self.pos)
        } else {
            (mn, mx)
        }
    }

    pub fn size(&self) -> Vec3 {
        let (a, b) = self.world_bounds();
        b - a
    }

    pub fn drop_to_plate(&mut self, height: f32) {
        let (a, _) = self.world_bounds();
        self.pos.z += height - a.z;
    }

    /// Flip the model left-right (axis 0), front-back (1) or top-bottom (2) as
    /// seen on the plate, around its own position. The mesh itself is mirrored,
    /// so placement, scale and turn stay as they are, and supports, drain holes
    /// and the hollow cavity are carried along.
    pub fn mirror(&mut self, axis: usize) {
        let m = self.matrix();
        let mut flip = Vec3::ONE;
        flip[axis.min(2)] = -1.0;
        let about = Mat4::from_translation(self.pos) * Mat4::from_scale(flip) * Mat4::from_translation(-self.pos);
        let g = m.inverse() * about * m;
        let normals = g.inverse().transpose();
        self.mesh = Arc::new(self.mesh.transformed(&g));
        self.mesh_id = next_id();
        for sp in &mut self.support_points {
            sp.pos = g.transform_point3(Vec3::from(sp.pos)).to_array();
            sp.normal = normals.transform_vector3(Vec3::from(sp.normal)).normalize_or_zero().to_array();
            sp.attach = sp.attach.map(|a| g.transform_point3(Vec3::from(a)).to_array());
        }
        for l in &mut self.support_links {
            *l = l.moved(|p| g.transform_point3(p), |n| normals.transform_vector3(n));
        }
        for h in &mut self.holes {
            h.pos = g.transform_point3(Vec3::from(h.pos)).to_array();
            h.normal = normals.transform_vector3(Vec3::from(h.normal)).normalize_or_zero().to_array();
        }
        if let Some(c) = &self.cavity {
            // The cavity lives in the scaled, un-turned frame of the mesh.
            let s = Mat4::from_scale(self.scale);
            let gc = s * g * s.inverse();
            self.cavity = Some(Arc::new(c.transformed(&gc)));
            self.opening = self.opening.as_ref().map(|o| Arc::new(o.transformed(&gc)));
            self.cavity_id = next_id();
        }
    }

    /// Cut that opens the hollow through one face, in printing position.
    pub fn world_opening(&self) -> Option<Mesh> {
        let c = self.opening.as_ref()?;
        if self.cavity.is_none() || (self.cavity_scale - self.scale).length() > 1e-3 {
            return None;
        }
        let rest = Mat4::from_translation(self.pos) * Mat4::from_quat(self.rot) * Mat4::from_translation(-self.pivot * self.scale);
        Some(c.transformed(&rest))
    }

    /// Cavity in printing position, if this object is hollowed. Scaling the
    /// object afterwards would change the walls, so that invalidates it.
    pub fn world_cavity(&self) -> Option<Mesh> {
        let c = self.cavity.as_ref()?;
        if (self.cavity_scale - self.scale).length() > 1e-3 {
            return None;
        }
        let rest = Mat4::from_translation(self.pos) * Mat4::from_quat(self.rot) * Mat4::from_translation(-self.pivot * self.scale);
        Some(c.transformed(&rest))
    }

    pub fn world_holes(&self) -> Mesh {
        let mut out = Mesh::default();
        for h in self.hole_shafts() {
            let depth = h.depth;
            // Outward-facing tube, used as a cutting shape. It starts a little above the
            // surface so the hole opens cleanly; an oval hole is a squashed one.
            if h.flare > 0.0 {
                // The funnel: a cone around the mouth of the hole, keeping its 45 degrees up
                // to where the tube starts. The slicer cuts where either shape is.
                let r = h.r_across;
                out.append(&make_frustum(h.at + h.normal * 1.0, h.at - h.normal * h.flare.min(depth), r + h.flare + 1.0, r + (h.flare - depth).max(0.0), 24));
            }
            if (h.r_along - h.r_across).abs() < 1e-6 {
                out.append(&make_frustum(h.at + h.normal * 1.0, h.at - h.normal * depth, h.r_across, h.r_across, 24));
            } else {
                let shape = Mat4::from_cols((h.across * h.r_across).extend(0.0), (h.along * h.r_along).extend(0.0), (h.normal * (depth + 1.0)).extend(0.0), (h.at - h.normal * depth).extend(1.0));
                out.append(&make_frustum(Vec3::ZERO, Vec3::Z, 1.0, 1.0, 24).transformed(&shape));
            }
        }
        if let Some(o) = self.world_opening() {
            out.append(&o);
        }
        out
    }

    /// Each drain hole in printing position: where it opens, the outward direction
    /// and its radius. The 3D view draws the holes from the same numbers the slicer
    /// cuts them with.
    pub fn hole_shafts(&self) -> Vec<HoleShaft> {
        let m = self.matrix();
        let auto = self.hole_depth();
        self.holes
            .iter()
            .map(|h| {
                let at = m.transform_point3(Vec3::from(h.pos));
                let n = m.transform_vector3(Vec3::from(h.normal)).normalize_or_zero();
                let normal = if n == Vec3::ZERO { Vec3::Z } else { n };
                let (across, along) = HoleShaft::axes(normal);
                let r_along = if h.length > 0.0 { h.length * 0.5 } else { h.diameter * 0.5 };
                let flare = ((h.opening - h.diameter) * 0.5).max(0.0);
                let depth = if h.depth > 0.0 { h.depth } else { auto };
                HoleShaft { at, normal, across, along, r_across: h.diameter * 0.5, r_along, flare, depth }
            })
            .collect()
    }

    /// How far a drain hole reaches into the model, in mm, unless it says itself.
    pub fn hole_depth(&self) -> f32 {
        let s = self.size();
        (s.min_element() * 0.5).clamp(3.0, 40.0)
    }

    /// Support contact points moved to printing position.
    pub fn world_points(&self) -> Vec<crate::resin::supports::Target> {
        let m = self.matrix();
        let nm = m.inverse().transpose();
        self.support_points
            .iter()
            .map(|p| crate::resin::supports::Target {
                pos: m.transform_point3(Vec3::from(p.pos)),
                normal: nm.transform_vector3(Vec3::from(p.normal)).normalize_or_zero(),
                critical: p.critical || p.manual,
                size: p.size,
                tooth: p.tooth,
                attach: p.attach.map(|a| m.transform_point3(Vec3::from(a))),
            })
            .collect()
    }

    /// Bridges, braces and kickstands moved to printing position.
    pub fn world_links(&self) -> Vec<SupportLink> {
        let m = self.matrix();
        let nm = m.inverse().transpose();
        self.support_links.iter().map(|l| l.moved(|p| m.transform_point3(p), |n| nm.transform_vector3(n))).collect()
    }

    /// Take all supports off, those placed by hand included.
    pub fn clear_supports(&mut self) {
        self.support_points.clear();
        self.support_links.clear();
    }
}

#[derive(Clone, Default)]
pub struct Plate {
    pub objects: Vec<PlateObject>,
    /// Calibration changes partway up, e.g. a temperature tower.
    pub z_changes: Vec<(f32, ZChange)>,
    /// Pauses, filament changes and G-code the user added at layers.
    pub layer_actions: Vec<crate::fdm::LayerAction>,
    pub note: String,
}

/// Plate objects for the parts of a calibration print, standing on the plate. With a fixed
/// layout each part keeps its place in the group and the group sits in the middle of the bed.
pub fn calibration_objects(parts: Vec<crate::shapes::CalPart>, fixed_layout: bool, bed: Vec2) -> Vec<PlateObject> {
    let mut list: Vec<PlateObject> = parts
        .into_iter()
        .map(|part| {
            let mut o = PlateObject::new(part.name, part.mesh);
            o.flow = part.flow;
            o.walls = part.walls;
            o.infill = part.infill;
            o.pressure_advance = part.pressure_advance;
            if fixed_layout {
                o.pos = o.pivot;
            }
            o.drop_to_plate(0.0);
            o
        })
        .collect();
    if fixed_layout {
        if let Some((lo, hi)) = world_bounds_of(&list) {
            let shift = bed * 0.5 - Vec2::new(lo.x + hi.x, lo.y + hi.y) * 0.5;
            for o in &mut list {
                o.pos.x += shift.x;
                o.pos.y += shift.y;
            }
        }
    }
    list
}

pub fn world_bounds_of(objects: &[PlateObject]) -> Option<(Vec3, Vec3)> {
    let mut out: Option<(Vec3, Vec3)> = None;
    for o in objects.iter().filter(|o| o.visible) {
        let (a, b) = o.world_bounds();
        out = Some(match out {
            None => (a, b),
            Some((x, y)) => (x.min(a), y.max(b)),
        });
    }
    out
}

/// Shelf-packing: tallest footprints first, in rows across the plate.
/// Returns false when not everything fits.
/// Whether a box standing on the plate touches any of the bed's no-go areas.
pub fn hits_excluded(lo: Vec3, hi: Vec3, areas: &[[f32; 4]]) -> bool {
    areas.iter().any(|a| lo.x < a[0] + a[2] && hi.x > a[0] && lo.y < a[1] + a[3] && hi.y > a[1])
}

/// `arrange`, then, if anything landed on a no-go area, place the models one by
/// one around those areas and each other instead.
pub fn arrange_avoiding(objects: &mut [PlateObject], bed: Vec2, gap: f32, areas: &[[f32; 4]]) -> bool {
    let fits = arrange(objects, bed, gap);
    if areas.is_empty() || !objects.iter().any(|o| {
        let (a, b) = o.world_bounds();
        hits_excluded(a, b, areas)
    }) {
        return fits;
    }
    let mut taken: Vec<(Vec3, Vec3)> = areas
        .iter()
        .map(|a| (Vec3::new(a[0], a[1], 0.0), Vec3::new(a[0] + a[2], a[1] + a[3], 0.0)))
        .collect();
    let mut order: Vec<usize> = (0..objects.len()).collect();
    order.sort_by(|a, b| {
        let area = |i: usize| {
            let (p, q) = objects[i].world_bounds();
            (q.x - p.x) * (q.y - p.y)
        };
        area(*b).total_cmp(&area(*a))
    });
    let mut all = true;
    for i in order {
        all &= find_free_spot(&mut objects[i], &taken, bed, gap);
        taken.push(objects[i].world_bounds());
    }
    all
}

/// Arranges only the `chosen` models. The other models standing on the plate stay where they
/// are and are kept clear of, like no-go areas; models beside the plate are left out.
pub fn arrange_chosen(objects: &mut [PlateObject], chosen: &[u64], bed: Vec2, gap: f32, areas: &[[f32; 4]]) -> bool {
    let mut blocked = areas.to_vec();
    for o in objects.iter().filter(|o| !chosen.contains(&o.id)) {
        let (a, b) = o.world_bounds();
        let on_plate = a.x < bed.x && b.x > 0.0 && a.y < bed.y && b.y > 0.0;
        if on_plate {
            blocked.push([a.x - gap, a.y - gap, b.x - a.x + gap * 2.0, b.y - a.y + gap * 2.0]);
        }
    }
    let mut picked: Vec<PlateObject> = objects.iter().filter(|o| chosen.contains(&o.id)).cloned().collect();
    let fits = arrange_avoiding(&mut picked, bed, gap, &blocked);
    for p in picked {
        if let Some(o) = objects.iter_mut().find(|o| o.id == p.id) {
            o.pos = p.pos;
        }
    }
    fits
}

pub fn arrange(objects: &mut [PlateObject], bed: Vec2, gap: f32) -> bool {
    if objects.is_empty() {
        return true;
    }
    let mut order: Vec<usize> = (0..objects.len()).collect();
    let boxes: Vec<(Vec3, Vec3)> = objects.iter().map(|o| o.world_bounds()).collect();
    order.sort_by(|a, b| {
        let da = boxes[*a].1.y - boxes[*a].0.y;
        let db = boxes[*b].1.y - boxes[*b].0.y;
        db.total_cmp(&da)
    });
    let usable = (bed.x - gap * 2.0).max(1.0);
    // Measure the rows first so the whole group can be centred.
    let mut rows: Vec<(Vec<usize>, f32, f32)> = Vec::new();
    for &i in &order {
        let w = boxes[i].1.x - boxes[i].0.x;
        let h = boxes[i].1.y - boxes[i].0.y;
        match rows.last_mut() {
            Some(r) if r.1 + gap + w <= usable => {
                r.0.push(i);
                r.1 += gap + w;
                r.2 = r.2.max(h);
            }
            _ => rows.push((vec![i], w, h)),
        }
    }
    let total_h: f32 = rows.iter().map(|r| r.2).sum::<f32>() + gap * rows.len().saturating_sub(1) as f32;
    let mut y = ((bed.y - total_h) * 0.5).max(gap);
    let mut fits = total_h <= bed.y;
    for (items, width, height) in rows {
        let mut x = ((bed.x - width) * 0.5).max(gap);
        if width > bed.x {
            fits = false;
        }
        for i in items {
            let (a, b) = boxes[i];
            let w = b.x - a.x;
            let h = b.y - a.y;
            let center = (a + b) * 0.5;
            let target = Vec2::new(x + w * 0.5, y + h * 0.5);
            objects[i].pos.x += target.x - center.x;
            objects[i].pos.y += target.y - center.y;
            x += w + gap;
        }
        y += height + gap;
    }
    fits
}

/// Slide a model to the first free spot, working outward from the plate's
/// middle. Returns false when there's no room, leaving it in the middle.
pub fn find_free_spot(obj: &mut PlateObject, others: &[(Vec3, Vec3)], bed: Vec2, gap: f32) -> bool {
    let (a, b) = obj.world_bounds();
    let size = b - a;
    let center_now = (a + b) * 0.5;
    let middle = bed * 0.5;
    let clear_at = |c: Vec2| {
        let (lo, hi) = (c - size.truncate() * 0.5, c + size.truncate() * 0.5);
        lo.x >= 0.0
            && lo.y >= 0.0
            && hi.x <= bed.x
            && hi.y <= bed.y
            && others.iter().all(|(p, q)| lo.x >= q.x + gap || hi.x <= p.x - gap || lo.y >= q.y + gap || hi.y <= p.y - gap)
    };
    let step = (bed.x.max(bed.y) / 60.0).max(2.0);
    let rings = (bed.x.max(bed.y) / step) as i32;
    let mut best = None;
    'search: for r in 0..=rings {
        let count = (r * 8).max(1);
        for k in 0..count {
            let an = k as f32 / count as f32 * std::f32::consts::TAU;
            let c = middle + Vec2::new(an.cos(), an.sin()) * r as f32 * step;
            if clear_at(c) {
                best = Some(c);
                break 'search;
            }
        }
    }
    let target = best.unwrap_or(middle);
    obj.pos.x += target.x - center_now.x;
    obj.pos.y += target.y - center_now.y;
    best.is_some()
}

/// Turn so the given surface direction points straight down.
pub fn rotation_to_face_down(current: Quat, world_normal: Vec3) -> Quat {
    let n = world_normal.normalize_or_zero();
    if n == Vec3::ZERO {
        return current;
    }
    Quat::from_rotation_arc(n, -Vec3::Z) * current
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrientGoal {
    /// Fewest overhangs and a stable base (filament).
    FewestSupports,
    /// Tilted to spread peel forces, with little surface facing down (resin).
    ResinTilt,
}

/// What printing in one orientation would cost in supports (filament).
#[derive(Clone, Copy, Debug, Default)]
pub struct SupportEstimate {
    /// Rough volume of support material, mm³.
    pub volume: f32,
    /// Area lying flat on the plate, mm².
    pub base: f32,
    pub height: f32,
}

/// How a model fares in one orientation, for resin printing. Areas are in mm².
#[derive(Clone, Copy, Debug, Default)]
pub struct OrientReport {
    /// Surface facing down at a steep angle: needs supports.
    pub overhang: f32,
    /// Flat surface lying on the plate. Large ones are hard to peel off.
    pub base: f32,
    /// Biggest flat roof inside one thin slab of height. Resin gets trapped
    /// under a roof like that, so it pulls hard when the model peels.
    pub roof: f32,
    /// Height of the print in mm. Every extra mm is more layers and more time.
    pub height: f32,
    /// Height against the width of the footprint. Tall and thin sways in the peel.
    pub slender: f32,
    /// Area of the largest layer, mm²: the one that pulls hardest on the film.
    pub peel: f32,
    /// Surface facing down more steeply than 40° from straight down, off the
    /// plate: about how many supports it takes, by area.
    pub supported: f32,
}

impl OrientReport {
    /// Lower is better.
    fn score(&self, total_area: f32, tallest: f32) -> f32 {
        let a = total_area.max(1e-3);
        // The largest layer and the supports decide whether a print holds; height only
        // costs time, so it weighs little.
        (self.overhang * 2.0 + self.base * 3.0 + self.roof * 4.0 + self.peel * 2.0 + self.supported * 2.0) / a
            + 0.15 * self.height / tallest.max(1e-3)
            + 0.3 * (self.slender - 1.5).max(0.0)
    }
}

/// Thickness of the slabs used to look for flat roofs.
const ROOF_SLAB: f32 = 0.5;

/// What the scoring needs from a model, gathered once.
struct OrientSample {
    /// Face direction and area, scale applied.
    faces: Vec<(Vec3, f32)>,
    /// Face centre, in the same frame as `faces`.
    centres: Vec<Vec3>,
    /// A thinned-out set of vertices for bounds.
    verts: Vec<Vec3>,
    total_area: f32,
    tallest: f32,
}

impl OrientSample {
    fn new(obj: &PlateObject) -> Self {
        let stride = (obj.mesh.t.len() / 20_000).max(1);
        let m = Mat4::from_scale(obj.scale);
        let mut faces = Vec::new();
        let mut centres = Vec::new();
        for t in obj.mesh.t.iter().step_by(stride) {
            let a = m.transform_point3(obj.mesh.v[t[0] as usize]);
            let b = m.transform_point3(obj.mesh.v[t[1] as usize]);
            let c = m.transform_point3(obj.mesh.v[t[2] as usize]);
            let n = (b - a).cross(c - a);
            let len = n.length();
            if len > 1e-9 {
                // Thinned-out faces stand in for their neighbours.
                faces.push((n / len, len * 0.5 * stride as f32));
                centres.push((a + b + c) / 3.0);
            }
        }
        let vstride = (obj.mesh.v.len() / 4000).max(1);
        let verts: Vec<Vec3> = obj.mesh.v.iter().step_by(vstride).map(|v| m.transform_point3(*v)).collect();
        let total_area = faces.iter().map(|f| f.1).sum::<f32>().max(1e-3);
        let (mut mn, mut mx) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for v in &verts {
            mn = mn.min(*v);
            mx = mx.max(*v);
        }
        let tallest = if verts.is_empty() { 1.0 } else { (mx - mn).max_element() };
        Self { faces, centres, verts, total_area, tallest }
    }

    /// How much material supports would need in this orientation, how much of
    /// the model touches the plate, and how tall it stands.
    ///
    /// Every face that hangs over at more than 35° needs a column of support
    /// under it. The column ends where it meets something facing up below it,
    /// or at the plate, so a ledge sitting on the model's own shoulder costs a
    /// little and a chin hanging over open air costs a lot.
    fn support_estimate(&self, q: Quat) -> SupportEstimate {
        if self.verts.is_empty() {
            return SupportEstimate::default();
        }
        let (mut mn, mut mx) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for v in &self.verts {
            let w = q * *v;
            mn = mn.min(w);
            mx = mx.max(w);
        }
        let height = mx.z - mn.z;
        let foot = ((mx.x - mn.x) * (mx.y - mn.y)).max(1e-3);
        let cell = (foot / 1500.0).sqrt().clamp(0.8, 4.0);
        let nx = (((mx.x - mn.x) / cell) as usize + 2).min(4096);
        // One entry per face: cell, height above the plate, projected area and
        // how far it hangs over (0 for faces that don't).
        let mut items: Vec<(u32, f32, f32, f32)> = Vec::with_capacity(self.faces.len());
        let mut base = 0.0f32;
        for ((n, a), c) in self.faces.iter().zip(&self.centres) {
            let w = q * *n;
            let p = q * *c;
            let z = p.z - mn.z;
            let cx = (((p.x - mn.x) / cell) as usize).min(nx - 1);
            let cy = ((p.y - mn.y) / cell) as usize;
            let key = (cy * nx + cx) as u32;
            if w.z < -0.98 && z < 0.4 {
                base += a;
            }
            // 0 at a 35° overhang (the usual support angle), 1 for a flat ceiling.
            let hang = ((-w.z - 0.5736) / 0.4264).clamp(0.0, 1.0);
            if hang > 0.0 && z > 0.4 {
                items.push((key, z, a * -w.z, hang));
            } else if w.z > 0.3 {
                // Faces looking up hold up whatever hangs over them.
                items.push((key, z, 0.0, -1.0));
            }
        }
        items.sort_by(|x, y| x.0.cmp(&y.0).then(x.1.total_cmp(&y.1)));
        let mut volume = 0.0f32;
        let mut cur_cell = u32::MAX;
        let mut floor_z = 0.0f32;
        for (key, z, area, hang) in items {
            if key != cur_cell {
                cur_cell = key;
                floor_z = 0.0;
            }
            if hang < 0.0 {
                floor_z = z;
            } else {
                volume += area * hang * (z - floor_z).max(0.0);
            }
        }
        SupportEstimate { volume, base, height }
    }

    fn report(&self, q: Quat) -> OrientReport {
        let (mut mn, mut mx) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for v in &self.verts {
            let w = q * *v;
            mn = mn.min(w);
            mx = mx.max(w);
        }
        if self.verts.is_empty() {
            return OrientReport::default();
        }
        let height = mx.z - mn.z;
        let mut r = OrientReport { height, ..Default::default() };
        let slabs = ((height / ROOF_SLAB) as usize + 1).min(4000);
        let mut roofs = vec![0.0f32; slabs];
        for ((n, a), c) in self.faces.iter().zip(&self.centres) {
            let w = q * *n;
            let z = (q * *c).z - mn.z;
            if w.z < -0.9995 && z < ROOF_SLAB {
                r.base += a;
            } else if w.z < -0.9 {
                // Close to flat and facing down, above the plate: a roof.
                roofs[((z / ROOF_SLAB) as usize).min(slabs - 1)] += a * -w.z;
            } else if w.z < -0.5 {
                r.overhang += a * (-w.z - 0.5);
            }
            if w.z < -0.766 && !(w.z < -0.9995 && z < ROOF_SLAB) {
                r.supported += a;
            }
        }
        r.roof = roofs.iter().cloned().fold(0.0, f32::max);
        // The area of the layer at height z is what faces below z show from
        // underneath, less what they show from above: what goes into a closed
        // shape below a cut comes out through the cut.
        let mut by_height: Vec<(f32, f32)> = self.faces.iter().zip(&self.centres).map(|((n, a), c)| ((q * *c).z, -(q * *n).z * a)).collect();
        by_height.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut layer = 0.0f32;
        for (_, d) in by_height {
            layer += d;
            r.peel = r.peel.max(layer);
        }
        let foot = ((mx.x - mn.x) * (mx.y - mn.y)).max(1e-3);
        r.slender = height / foot.sqrt();
        r
    }
}

/// What supports would cost with the model turned as it is now (filament).
#[cfg(test)]
pub fn support_estimate(obj: &PlateObject) -> SupportEstimate {
    OrientSample::new(obj).support_estimate(obj.rot)
}

/// How the model fares as it is turned right now.
pub fn orient_report(obj: &PlateObject) -> OrientReport {
    OrientSample::new(obj).report(obj.rot)
}

/// Try many directions and keep the best-scoring one.
pub fn auto_orient(obj: &PlateObject, goal: OrientGoal) -> Quat {
    let sample = OrientSample::new(obj);
    let faces = &sample.faces;
    let total_area = sample.total_area;
    // Evenly spread directions on the sphere, plus every big flat face.
    let mut candidates: Vec<Quat> = Vec::new();
    let n_dirs = 96;
    let golden = std::f32::consts::PI * (3.0 - 5f32.sqrt());
    for i in 0..n_dirs {
        let y = 1.0 - 2.0 * (i as f32 + 0.5) / n_dirs as f32;
        let r = (1.0 - y * y).sqrt();
        let th = golden * i as f32;
        let dir = Vec3::new(th.cos() * r, th.sin() * r, y);
        candidates.push(Quat::from_rotation_arc(dir, -Vec3::Z));
    }
    let mut big: Vec<&(Vec3, f32)> = faces.iter().collect();
    big.sort_by(|a, b| b.1.total_cmp(&a.1));
    for f in big.iter().take(24) {
        candidates.push(Quat::from_rotation_arc(f.0, -Vec3::Z));
    }
    // The six ways a model usually sits, and how it is turned now.
    for dir in [Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y, Vec3::Z, -Vec3::Z] {
        candidates.push(Quat::from_rotation_arc(dir, -Vec3::Z));
    }
    candidates.push(obj.rot);
    let tilts: &[Quat] = &[
        Quat::from_rotation_x(30f32.to_radians()),
        Quat::from_rotation_y(30f32.to_radians()),
        Quat::from_rotation_x(45f32.to_radians()),
    ];
    let mut best = obj.rot;
    let mut best_score = f32::MAX;
    let score_of = |q: Quat| -> f32 {
        match goal {
            OrientGoal::FewestSupports => {
                let e = sample.support_estimate(q);
                // Support material relative to the size of the part, a small
                // pull towards low prints (faster, steadier), and a penalty for
                // standing on a sliver of a base.
                let size = sample.total_area * sample.tallest * 0.02;
                let steady = (e.base / (0.03 * sample.total_area)).min(1.0);
                e.volume / size.max(1e-3) + 0.1 * e.height / sample.tallest.max(1e-3) + 0.3 * (1.0 - steady)
            }
            OrientGoal::ResinTilt => {
                let mut footprint = 0.0f32;
                for (n, a) in faces {
                    let w = q * *n;
                    if w.z > 0.0 {
                        footprint += a * w.z;
                    }
                }
                sample.report(q).score(total_area, sample.tallest) + 1.5 * footprint / total_area
            }
        }
    };
    use rayon::prelude::*;
    if goal == OrientGoal::ResinTilt {
        candidates = candidates.iter().flat_map(|&c| tilts.iter().map(move |&t| t * c)).collect();
    }
    let mut scored: Vec<(f32, Quat)> = candidates.par_iter().map(|&c| (score_of(c), c)).collect();
    scored.sort_by(|a, b| a.0.total_cmp(&b.0));
    // The coarse search only gets close, so each of the best few is nudged in
    // ever smaller steps towards a better turn.
    let refined: Vec<(f32, Quat)> = scored
        .iter()
        .take(6)
        .copied()
        .collect::<Vec<_>>()
        .par_iter()
        .map(|&(sc, q)| {
            let (sc, q, _) = refine(&score_of, sc, q);
            (sc, q)
        })
        .collect();
    for (sc, q) in refined.into_iter().chain(scored.into_iter().take(1)) {
        if sc < best_score {
            best_score = sc;
            best = q;
        }
    }
    best
}

/// Nudges a turn in ever smaller steps while that lowers the score. Returns
/// the score and turn it ends at, and the score after each step size.
fn refine(score_of: &(impl Fn(Quat) -> f32 + Sync), mut sc: f32, mut q: Quat) -> (f32, Quat, Vec<f32>) {
    let mut trail = vec![sc];
    for step_deg in [12.0f32, 6.0, 3.0, 1.5, 0.75] {
        let step = step_deg.to_radians();
        for _ in 0..8 {
            let mut improved = false;
            for axis in [Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y] {
                let t = Quat::from_axis_angle(axis, step) * q;
                let ts = score_of(t);
                if ts < sc - 1e-5 {
                    sc = ts;
                    q = t;
                    improved = true;
                }
            }
            if !improved {
                break;
            }
        }
        trail.push(sc);
    }
    (sc, q, trail)
}

/// The resin score of a model as it is turned now: lower is better.
#[cfg(test)]
fn resin_score(obj: &PlateObject) -> f32 {
    let sample = OrientSample::new(obj);
    let mut footprint = 0.0f32;
    for (n, a) in &sample.faces {
        let w = obj.rot * *n;
        if w.z > 0.0 {
            footprint += a * w.z;
        }
    }
    sample.report(obj.rot).score(sample.total_area, sample.tallest) + 1.5 * footprint / sample.total_area
}

/// Where a ray from the camera first hits the object.
pub fn pick_object(obj: &PlateObject, origin: Vec3, dir: Vec3) -> Option<(f32, Vec3, Vec3, usize)> {
    if !obj.visible {
        return None;
    }
    // Test in the object's own coordinates.
    let inv = obj.matrix().inverse();
    let o = inv.transform_point3(origin);
    let d = inv.transform_vector3(dir);
    let len = d.length();
    if len < 1e-9 {
        return None;
    }
    let d = d / len;
    let inv_d = Vec3::new(1.0 / d.x, 1.0 / d.y, 1.0 / d.z);
    let (a, b) = obj.mesh.bounds();
    let t1 = (a - o) * inv_d;
    let t2 = (b - o) * inv_d;
    if t1.min(t2).max_element() > t1.max(t2).min_element() {
        return None;
    }
    let mut best: Option<(f32, usize)> = None;
    for (i, t) in obj.mesh.t.iter().enumerate() {
        let (p0, p1, p2) = (obj.mesh.v[t[0] as usize], obj.mesh.v[t[1] as usize], obj.mesh.v[t[2] as usize]);
        let e1 = p1 - p0;
        let e2 = p2 - p0;
        let h = d.cross(e2);
        let det = e1.dot(h);
        if det.abs() < 1e-10 {
            continue;
        }
        let f = 1.0 / det;
        let s = o - p0;
        let u = f * s.dot(h);
        if !(0.0..=1.0).contains(&u) {
            continue;
        }
        let q = s.cross(e1);
        let v = f * d.dot(q);
        if v < 0.0 || u + v > 1.0 {
            continue;
        }
        let dist = f * e2.dot(q);
        if dist > 1e-5 && best.map(|b| dist < b.0).unwrap_or(true) {
            best = Some((dist, i));
        }
    }
    let (dist, i) = best?;
    let local = o + d * dist;
    let local_n = obj.mesh.tri_normal(i);
    let m = obj.matrix();
    let world = m.transform_point3(local);
    let nm = m.inverse().transpose();
    let world_n = nm.transform_vector3(local_n).normalize_or_zero();
    Some(((world - origin).length(), world, world_n, i))
}

#[cfg(test)]
mod tests {
    use crate::profiles::{DrainShape, ResinProcess};

    #[test]
    fn new_drain_holes_take_their_shape_from_the_process() {
        let mut p = ResinProcess { drain_diameter: 3.0, drain_length: 8.0, drain_opening: 6.0, drain_depth: 5.0, ..Default::default() };
        // A process saved before there was a shape to pick: a length still means oval.
        assert_eq!(p.drain_shape(), DrainShape::Oval);
        let h = DrainHole::new([0.0; 3], [0.0, 0.0, -1.0], &p);
        assert_eq!((h.diameter, h.length, h.opening, h.depth), (3.0, 8.0, 0.0, 5.0));
        p.drain_shape = Some(DrainShape::Funnel);
        let h = DrainHole::new([0.0; 3], [0.0, 0.0, -1.0], &p);
        assert_eq!((h.length, h.opening), (0.0, 6.0));
        p.drain_shape = Some(DrainShape::Round);
        let h = DrainHole::new([0.0; 3], [0.0, 0.0, -1.0], &p);
        assert_eq!((h.length, h.opening), (0.0, 0.0));
        // Holes saved before depth and funnels existed load as straight holes of the automatic depth.
        let old: DrainHole = serde_json::from_str(r#"{"pos":[1,2,3],"normal":[0,0,-1],"diameter":3.0}"#).unwrap();
        assert_eq!((old.length, old.opening, old.depth), (0.0, 0.0, 0.0));
    }

    use super::*;
    use crate::mesh::make_box;

    fn obj(x: f32, y: f32, z: f32) -> PlateObject {
        PlateObject::new("o", make_box(Vec3::new(x, y, z)))
    }

    /// A wedge that is clearly not symmetric.
    fn lopsided() -> PlateObject {
        let mut m = make_box(Vec3::new(10.0, 6.0, 4.0));
        for v in &mut m.v {
            if v.x > 0.0 && v.z > 0.0 {
                v.x += 5.0;
            }
        }
        PlateObject::new("w", m)
    }

    #[test]
    fn mirror_flips_the_shape_and_keeps_it_solid() {
        for axis in 0..3 {
            let mut o = lopsided();
            o.pos = Vec3::new(40.0, 30.0, 20.0);
            o.rot = Quat::from_rotation_z(0.6) * Quat::from_rotation_x(0.3);
            o.scale = Vec3::new(1.0, 1.5, 0.8);
            let before = o.world_mesh();
            let vol = before.volume();
            o.support_points.push(SupportPoint { pos: [1.0, 2.0, -2.0], normal: [0.0, 0.0, -1.0], manual: true, critical: false, size: None, tooth: false, attach: None });
            o.support_points[0].attach = Some([3.0, 0.0, -4.0]);
            o.support_links.push(SupportLink::Kickstand { at: [3.0, 0.0, -4.0] });
            let hold = o.matrix().transform_point3(Vec3::new(3.0, 0.0, -4.0));
            let (p0, n0) = (o.matrix().transform_point3(Vec3::new(1.0, 2.0, -2.0)), o.matrix().inverse().transpose().transform_vector3(Vec3::NEG_Z).normalize());
            o.mirror(axis);
            let after = o.world_mesh();
            assert!((after.volume() - vol).abs() < 1e-2, "still outward-facing: {} vs {}", after.volume(), vol);
            // Every old vertex reappears mirrored about the plane through the object's position.
            let mut want: Vec<Vec3> = before.v.iter().map(|v| { let mut d = *v - o.pos; d[axis] = -d[axis]; o.pos + d }).collect();
            let mut got = after.v.clone();
            let key = |a: &Vec3, b: &Vec3| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)).then(a.z.total_cmp(&b.z));
            want.sort_by(key);
            got.sort_by(key);
            for (a, b) in want.iter().zip(&got) {
                assert!(a.distance(*b) < 1e-3, "axis {axis}: {a:?} vs {b:?}");
            }
            // The support point moved the same way, and its direction mirrored too.
            let p1 = o.matrix().transform_point3(Vec3::from(o.support_points[0].pos));
            let mut dp = p0 - o.pos;
            dp[axis] = -dp[axis];
            assert!(p1.distance(o.pos + dp) < 1e-3);
            // So did the spot it branches from, and the kickstand.
            let mut dh = hold - o.pos;
            dh[axis] = -dh[axis];
            assert!(o.world_points()[0].attach.unwrap().distance(o.pos + dh) < 1e-3);
            assert!(o.world_links()[0].marks()[0].distance(o.pos + dh) < 1e-3);
            let n1 = o.matrix().inverse().transpose().transform_vector3(Vec3::from(o.support_points[0].normal)).normalize();
            let mut dn = n0;
            dn[axis] = -dn[axis];
            assert!(n1.distance(dn) < 1e-3, "{n1:?} vs {dn:?}");
        }
    }

    #[test]
    fn mirroring_twice_gives_the_original_back() {
        let mut o = lopsided();
        o.rot = Quat::from_rotation_y(0.4);
        let first = o.world_mesh();
        o.mirror(1);
        o.mirror(1);
        let again = o.world_mesh();
        for (a, b) in first.v.iter().zip(&again.v) {
            assert!(a.distance(*b) < 1e-3);
        }
    }

    /// A flat top on four legs: a table.
    fn table() -> PlateObject {
        let mut m = make_box(Vec3::new(40.0, 40.0, 3.0)).transformed(&Mat4::from_translation(Vec3::new(0.0, 0.0, 12.0)));
        for (x, y) in [(2.0, 2.0), (34.0, 2.0), (2.0, 34.0), (34.0, 34.0)] {
            m.append(&make_box(Vec3::new(4.0, 4.0, 12.0)).transformed(&Mat4::from_translation(Vec3::new(x, y, 0.0))));
        }
        PlateObject::new("table", m)
    }

    #[test]
    fn orient_report_sees_the_roof_of_a_table() {
        let mut up = table();
        up.rot = Quat::IDENTITY;
        let mut upside_down = table();
        upside_down.rot = Quat::from_rotation_x(std::f32::consts::PI);
        let a = orient_report(&up);
        let b = orient_report(&upside_down);
        // Standing on its legs, the underside of the top is a 40 x 40 roof.
        assert!(a.roof > 1200.0, "{}", a.roof);
        // (The legs are separate boxes, so their hidden end faces add a little.)
        assert!(b.roof < 100.0, "{}", b.roof);
        // Upside down, the whole top lies on the plate.
        assert!(b.base > 1500.0 && a.base < 100.0, "{} {}", a.base, b.base);
        assert!((a.height - 15.0).abs() < 0.1 && (b.height - 15.0).abs() < 0.1);
    }

    #[test]
    fn resin_orient_avoids_the_roof() {
        let mut t = table();
        t.rot = Quat::IDENTITY;
        let before = orient_report(&t);
        t.rot = auto_orient(&t, OrientGoal::ResinTilt);
        let after = orient_report(&t);
        assert!(after.roof < before.roof * 0.25, "roof {} -> {}", before.roof, after.roof);
    }

    #[test]
    fn resin_orient_tilts_a_tall_rod() {
        // Upright a rod sways in the peel; lying down its long side peels at
        // once. It ends up leaning between the two.
        let mut rod = PlateObject::new("rod", make_box(Vec3::new(6.0, 6.0, 80.0)));
        rod.rot = Quat::IDENTITY;
        let before = orient_report(&rod);
        assert!(before.slender > 6.0, "{}", before.slender);
        rod.rot = auto_orient(&rod, OrientGoal::ResinTilt);
        let after = orient_report(&rod);
        let a = lean(&rod, Vec3::Z);
        assert!((20.0..=70.0).contains(&a), "rod leans {a}°");
        assert!(after.height < before.height * 0.9 && after.slender < before.slender * 0.5, "{after:?}");
        assert!(after.peel < 80.0 * 6.0 * 0.5, "largest layer {}", after.peel);
    }

    #[test]
    fn resin_orient_stands_a_figure_on_its_base_and_leans_it() {
        // A miniature: a body on a round base. Lying down, its widest layers pull hardest on
        // the film; it should rather stand and lean, though that makes the print taller.
        let mut m = crate::mesh::make_cylinder(30.0, 4.0, 48);
        m.append(&make_box(Vec3::new(50.0, 30.0, 140.0)).transformed(&Mat4::from_translation(Vec3::new(0.0, 0.0, 72.0))));
        let mut fig = PlateObject::new("figure", m);
        fig.rot = Quat::from_rotation_x(90f32.to_radians());
        let lying = orient_report(&fig);
        fig.rot = auto_orient(&fig, OrientGoal::ResinTilt);
        let after = orient_report(&fig);
        let a = lean(&fig, Vec3::Z);
        assert!((25.0..=65.0).contains(&a), "the figure leans {a}° from upright");
        assert!(after.peel < lying.peel * 0.75, "largest layer {} -> {}", lying.peel, after.peel);
    }

    /// How far a direction fixed in the model leans from straight up, in degrees.
    fn lean(o: &PlateObject, dir: Vec3) -> f32 {
        let d = (o.rot * dir).normalize();
        d.z.abs().clamp(0.0, 1.0).acos().to_degrees()
    }

    #[test]
    fn resin_orient_turns_a_flat_plate_and_tilts_a_cylinder() {
        // Lying flat, a plate peels its whole area at once: it ends up turned
        // so its largest layer is a small share of that, with no flat face down.
        let mut plate = PlateObject::new("plate", make_box(Vec3::new(60.0, 40.0, 3.0)));
        plate.rot = Quat::IDENTITY;
        plate.rot = auto_orient(&plate, OrientGoal::ResinTilt);
        let a = lean(&plate, Vec3::Z);
        assert!(a >= 20.0, "plate's face {a}° from flat");
        let r = orient_report(&plate);
        assert!(r.peel < 60.0 * 40.0 * 0.25, "largest layer {}", r.peel);
        // A cylinder doesn't stand on its flat end, which would stick to the
        // film, nor lie on its long side.
        let mut can = PlateObject::new("can", crate::mesh::make_frustum(Vec3::ZERO, Vec3::new(0.0, 0.0, 40.0), 10.0, 10.0, 48));
        can.rot = Quat::IDENTITY;
        can.rot = auto_orient(&can, OrientGoal::ResinTilt);
        let a = lean(&can, Vec3::Z);
        assert!((10.0..=80.0).contains(&a), "cylinder's axis {a}° from upright");
        assert!(orient_report(&can).base < 1.0);
    }

    #[test]
    fn resin_orient_score_falls_with_each_refinement_step() {
        let mut t = table();
        t.rot = Quat::from_rotation_x(0.3);
        let score_of = |q: Quat| {
            let mut probe = t.clone();
            probe.rot = q;
            resin_score(&probe)
        };
        let start = score_of(t.rot);
        let (end, q, trail) = refine(&score_of, start, t.rot);
        assert!(trail.windows(2).all(|w| w[1] <= w[0]), "{trail:?}");
        assert!(end < start, "{start} -> {end}");
        assert!((score_of(q) - end).abs() < 1e-4);
        // The full search ends no worse than where it started.
        let mut done = t.clone();
        done.rot = auto_orient(&t, OrientGoal::ResinTilt);
        assert!(resin_score(&done) <= start);
    }

    #[test]
    fn matrix_and_drop() {
        let mut o = obj(10.0, 10.0, 10.0);
        o.pos = Vec3::new(50.0, 50.0, 40.0);
        o.drop_to_plate(0.0);
        let (a, b) = o.world_bounds();
        assert!((a.z).abs() < 1e-3);
        assert!((b - a - Vec3::splat(10.0)).length() < 1e-3);
        assert!((a.x - 45.0).abs() < 1e-3);
    }

    #[test]
    fn arrange_separates_and_centres() {
        let mut list = vec![obj(50.0, 50.0, 5.0), obj(50.0, 50.0, 5.0), obj(50.0, 30.0, 5.0)];
        assert!(arrange(&mut list, Vec2::new(220.0, 220.0), 5.0));
        for i in 0..3 {
            for j in 0..i {
                let (a, b) = list[i].world_bounds();
                let (c, d) = list[j].world_bounds();
                let overlap = a.x < d.x && c.x < b.x && a.y < d.y && c.y < b.y;
                assert!(!overlap, "{i} overlaps {j}");
            }
        }
        let (mn, mx) = world_bounds_of(&list).unwrap();
        assert!(mn.x >= 0.0 && mn.y >= 0.0 && mx.x <= 220.0 && mx.y <= 220.0);
    }

    #[test]
    fn arrange_chosen_leaves_the_others_alone() {
        let bed = Vec2::new(220.0, 220.0);
        // One model stays in the middle of the plate, one waits beside it, two are chosen.
        let mut list = vec![obj(60.0, 60.0, 5.0), obj(30.0, 30.0, 5.0), obj(40.0, 40.0, 5.0), obj(40.0, 40.0, 5.0)];
        list[0].pos = Vec3::new(110.0, 110.0, 2.5);
        list[1].pos = Vec3::new(-50.0, 50.0, 2.5);
        list[2].pos = Vec3::new(110.0, 110.0, 2.5);
        list[3].pos = Vec3::new(300.0, 300.0, 2.5);
        let (fixed, beside) = (list[0].pos, list[1].pos);
        let chosen = vec![list[2].id, list[3].id];
        assert!(arrange_chosen(&mut list, &chosen, bed, 5.0, &[]));
        assert_eq!(list[0].pos, fixed);
        assert_eq!(list[1].pos, beside);
        let (c, d) = list[0].world_bounds();
        for o in &list[2..] {
            let (a, b) = o.world_bounds();
            assert!(a.x >= 0.0 && a.y >= 0.0 && b.x <= 220.0 && b.y <= 220.0, "on the plate");
            assert!(a.x >= d.x + 5.0 || b.x <= c.x - 5.0 || a.y >= d.y + 5.0 || b.y <= c.y - 5.0, "clear of the model that stayed");
        }
        let (a, b) = list[2].world_bounds();
        let (p, q) = list[3].world_bounds();
        assert!(a.x >= q.x || b.x <= p.x || a.y >= q.y || b.y <= p.y, "chosen models apart");
    }

    #[test]
    fn arrange_reports_overflow() {
        let mut list = vec![obj(150.0, 150.0, 5.0), obj(150.0, 150.0, 5.0)];
        assert!(!arrange(&mut list, Vec2::new(200.0, 200.0), 5.0));
    }

    #[test]
    fn new_models_avoid_old_ones() {
        let mut first = obj(50.0, 50.0, 5.0);
        first.pos = Vec3::new(110.0, 110.0, 2.5);
        let mut second = obj(40.0, 40.0, 5.0);
        let others = vec![first.world_bounds()];
        assert!(find_free_spot(&mut second, &others, Vec2::new(220.0, 220.0), 5.0));
        let (a, b) = second.world_bounds();
        let (c, d) = others[0];
        assert!(a.x >= d.x || b.x <= c.x || a.y >= d.y || b.y <= c.y);
        assert!(a.x >= 0.0 && a.y >= 0.0 && b.x <= 220.0 && b.y <= 220.0);
        let mut huge = obj(500.0, 500.0, 5.0);
        assert!(!find_free_spot(&mut huge, &others, Vec2::new(220.0, 220.0), 5.0));
    }

    #[test]
    fn lay_flat_points_face_down() {
        let mut o = obj(10.0, 20.0, 30.0);
        o.rot = rotation_to_face_down(o.rot, Vec3::X);
        o.drop_to_plate(0.0);
        let s = o.size();
        assert!((s.z - 10.0).abs() < 1e-3, "{s:?}");
    }

    #[test]
    fn orient_prefers_the_big_face_down() {
        // A tall plank standing on a narrow end should lie down.
        let o = obj(50.0, 40.0, 3.0);
        let mut o2 = o.clone();
        o2.rot = Quat::from_rotation_x(1.2);
        let q = auto_orient(&o2, OrientGoal::FewestSupports);
        let mut placed = o2.clone();
        placed.rot = q;
        assert!(placed.size().z < 5.0, "{:?}", placed.size());
    }

    #[test]
    fn pick_finds_the_near_face() {
        let mut o = obj(10.0, 10.0, 10.0);
        o.pos = Vec3::new(0.0, 0.0, 5.0);
        let (d, p, n, _) = pick_object(&o, Vec3::new(0.0, 0.0, 50.0), -Vec3::Z).unwrap();
        assert!((d - 40.0).abs() < 1e-3);
        assert!((p.z - 10.0).abs() < 1e-3);
        assert!(n.z > 0.9);
        assert!(pick_object(&o, Vec3::new(40.0, 0.0, 50.0), -Vec3::Z).is_none());
    }
}
