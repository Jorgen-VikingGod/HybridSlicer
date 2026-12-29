//! The central 3D view: camera control, selecting, the move, turn and resize
//! handles, and the overlaid tool buttons.

use super::theme::*;
use super::*;
use crate::render::{push_box, push_line, DrawList, DrawObject, LineVertex};
use crate::resin::supports::SupportPoint;
use egui::{Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use glam::{Mat4, Vec2 as V2};

/// How far beside a model, in screen pixels, a press still takes hold of it.
const GRAB_PX: f32 = 8.0;
/// How far from a move arrow or rotation ring a press still takes hold of it.
const HANDLE_GRAB_PX: f32 = 14.0;
/// How far from a scale knob a press still takes hold of it.
const KNOB_GRAB_PX: f32 = 14.0;

const AXIS: [Color32; 3] = [
    Color32::from_rgb(232, 84, 76),
    Color32::from_rgb(94, 196, 120),
    Color32::from_rgb(90, 140, 240),
];

fn dist_to_segment(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
    (a + ab * t - p).length()
}

impl App {
    pub(super) fn to_screen(&self, rect: Rect, p: Vec3) -> Option<Pos2> {
        self.camera.project(p).map(|n| {
            Pos2::new(
                rect.left() + (n.x * 0.5 + 0.5) * rect.width(),
                rect.top() + (0.5 - n.y * 0.5) * rect.height(),
            )
        })
    }

    pub(super) fn ray_at(&self, rect: Rect, p: Pos2) -> (Vec3, Vec3) {
        let x = (p.x - rect.left()) / rect.width() * 2.0 - 1.0;
        let y = 1.0 - (p.y - rect.top()) / rect.height() * 2.0;
        self.camera.ray(V2::new(x, y))
    }

    fn pick_at(&self, rect: Rect, p: Pos2) -> Option<(u64, Vec3, Vec3)> {
        let (o, d) = self.ray_at(rect, p);
        let mut best: Option<(f32, u64, Vec3, Vec3)> = None;
        for obj in &self.plate().objects {
            if let Some((t, hit, n, _)) = pick_object(obj, o, d) {
                if best.map(|b| t < b.0).unwrap_or(true) {
                    best = Some((t, obj.id, hit, n));
                }
            }
        }
        best.map(|b| (b.1, b.2, b.3))
    }

    /// Like `pick_at`, but a press just beside a model, on a thin part or an
    /// edge, still finds it: when the pointer itself hits nothing, the model
    /// nearest to it on screen is taken, out to `GRAB_PX`. Also gives the spot
    /// on the model that is nearest.
    fn pick_near(&self, rect: Rect, p: Pos2) -> Option<(u64, Vec3)> {
        if let Some((id, hit, _)) = self.pick_at(rect, p) {
            return Some((id, hit));
        }
        // One pass over the triangles: a ray for every point around the pointer
        // would go over all of them each time, too slow for a big model.
        let view = self.camera.view_proj();
        let mut reach = GRAB_PX;
        let mut best = None;
        for obj in self.plate().objects.iter().filter(|o| o.visible) {
            let m = obj.matrix();
            let to_clip = view * m;
            // Where each corner is on screen, and how deep; none behind the camera.
            let corners: Vec<Option<(Pos2, f32)>> = obj
                .mesh
                .v
                .iter()
                .map(|v| {
                    let c = to_clip * v.extend(1.0);
                    (c.w > 1e-4).then(|| (Pos2::new(rect.left() + (c.x / c.w * 0.5 + 0.5) * rect.width(), rect.top() + (0.5 - c.y / c.w * 0.5) * rect.height()), c.w))
                })
                .collect();
            for tri in &obj.mesh.t {
                for (i, k) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
                    let (Some((a, wa)), Some((b, wb))) = (corners[i as usize], corners[k as usize]) else { continue };
                    if a.x.min(b.x) > p.x + reach || a.x.max(b.x) < p.x - reach || a.y.min(b.y) > p.y + reach || a.y.max(b.y) < p.y - reach {
                        continue;
                    }
                    let ab = b - a;
                    let s = ((p - a).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
                    let d = (a + ab * s - p).length();
                    if d < reach {
                        reach = d;
                        // Halfway on screen is not halfway along the edge: the far half looks shorter.
                        let along = s * wa / ((1.0 - s) * wb + s * wa);
                        best = Some((obj.id, m.transform_point3(obj.mesh.v[i as usize].lerp(obj.mesh.v[k as usize], along))));
                    }
                }
            }
        }
        best
    }

    /// The move arrow or rotation ring under the pointer, the nearest when
    /// two are close, for the move and rotate tools.
    fn handle_at(&self, rect: Rect, p: Pos2) -> Option<usize> {
        let center = self.selection_center()?;
        let cs = self.to_screen(rect, center)?;
        let len = self.handle_len();
        let distance = |axis: usize| match self.tool {
            Tool::Move => self.to_screen(rect, center + Vec3::AXES[axis] * len).map_or(f32::MAX, |es| dist_to_segment(p, cs, es)),
            Tool::Rotate => self.ring_distance(rect, center, axis, p),
            _ => f32::MAX,
        };
        (0..3).map(|axis| (axis, distance(axis))).filter(|(_, d)| *d < HANDLE_GRAB_PX).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(axis, _)| axis)
    }

    /// The scale knob under the pointer, the nearest when several are close:
    /// `Some(None)` is the one in the middle, `Some(Some(axis))` one at an end.
    fn knob_at(&self, rect: Rect, p: Pos2) -> Option<Option<usize>> {
        let center = self.selection_center()?;
        let len = self.handle_len();
        [None, Some(0), Some(1), Some(2)]
            .into_iter()
            .filter_map(|knob| {
                let at = center + knob.map_or(Vec3::ZERO, |axis: usize| Vec3::AXES[axis] * len);
                Some((knob, (p - self.to_screen(rect, at)?).length()))
            })
            .filter(|(_, d)| *d < KNOB_GRAB_PX)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(knob, _)| knob)
    }

    /// Like `pick_at`, but also says which triangle was hit.
    fn pick_tri(&self, rect: Rect, p: Pos2) -> Option<(u64, Vec3, Vec3, usize)> {
        let (o, d) = self.ray_at(rect, p);
        let mut best: Option<(f32, u64, Vec3, Vec3, usize)> = None;
        for obj in &self.plate().objects {
            if let Some((t, hit, n, tri)) = pick_object(obj, o, d) {
                if best.map(|b| t < b.0).unwrap_or(true) {
                    best = Some((t, obj.id, hit, n, tri));
                }
            }
        }
        best.map(|b| (b.1, b.2, b.3, b.4))
    }

    /// The value written by the current paint settings: a filament number, or 0 to erase.
    fn paint_value(&self) -> u8 {
        if self.paint_mode == PaintMode::Erase {
            0
        } else if let Some(m) = self.paint_kind.mark() {
            m
        } else if let Some(k) = self.paint_mix.filter(|k| *k < self.mixes.len()) {
            crate::mixing::paint_value(k)
        } else {
            (self.paint_slot as u8).saturating_add(1)
        }
    }

    /// One brush dab, or a bucket fill, at a picked spot.
    fn paint_here(&mut self, id: u64, hit: Vec3, tri: usize) {
        let value = self.paint_value();
        let channel = self.paint_kind.channel();
        let op = match self.paint_mode {
            PaintMode::Fill => PaintOp::Fill { angle: self.paint_angle, value },
            _ => PaintOp::Brush { radius: self.paint_radius, value },
        };
        if let Some(o) = self.plate_mut().objects.iter_mut().find(|o| o.id == id) {
            o.paint_at(hit, tri, op, channel);
        }
        self.last_dab = Some(hit);
    }

    pub(super) fn floor_for(&self, o: &PlateObject) -> f32 {
        if self.resin() && !o.support_points.is_empty() {
            self.resin_process.lift_from_plate
        } else {
            0.0
        }
    }

    fn selection_center(&self) -> Option<Vec3> {
        let o = self.selected()?;
        let (a, b) = o.world_bounds();
        Some((a + b) * 0.5)
    }

    pub fn central(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if self.tool != Tool::SupportPoint {
            // Ignoring an island lasts until the support tool closes.
            self.island_ignored.clear();
            self.island_pick = None;
        }
        if self.stage == Stage::Prepare && self.resin() && !ui.input(|i| i.pointer.any_down()) {
            self.refresh_supports();
            if self.tool == Tool::SupportPoint && self.show_islands && self.refresh_islands() {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
            }
        }
        self.follow_join();
        self.sync_toolpath();
        let full = ui.available_rect_before_wrap();
        let split = self.stage == Stage::Preview && self.resin() && self.resin_result.is_some();
        let (rect, picture_rect) = if split {
            let mid = full.left() + full.width() * 0.52;
            (
                Rect::from_min_max(full.min, Pos2::new(mid - 1.0, full.bottom())),
                Some(Rect::from_min_max(Pos2::new(mid + 1.0, full.top()), full.max)),
            )
        } else {
            (full, None)
        };
        let resp = ui.allocate_rect(rect, Sense::click_and_drag());
        // The window's document canvas: with nothing focused, the bound keys stay with the app.
        craft_ui::runtime::focus::host_canvas(ui.ctx(), resp.id, self.canvas_keys());
        self.plate_view = Some(resp.id);
        self.camera.aspect = rect.width() / rect.height().max(1.0);
        // The window's real shape is only known once it's on screen, and the
        // split preview changes the shape of this view.
        if split != self.was_split {
            self.was_split = split;
            self.framed = false;
        }
        if !self.framed {
            self.framed = true;
            self.frame_all();
        }
        self.handle_camera(ui, &resp, rect);
        if self.stage == Stage::Prepare {
            self.handle_tools(ui, &resp, rect);
        }

        let list = self.build_draw_list();
        let ppp = ui.ctx().pixels_per_point();
        let size = [(rect.width() * ppp) as u32, (rect.height() * ppp) as u32];
        let mut drew = false;
        if let (Some(rs), true) = (frame.wgpu_render_state(), self.viewport.is_some() && size[0] > 0 && size[1] > 0) {
            self.upload_meshes(&list);
            if let Some(vp) = &mut self.viewport {
                let tex = vp.render(rs, size, &list);
                ui.painter_at(rect).image(tex, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                drew = true;
            }
        }
        if !drew {
            ui.painter_at(rect).text(rect.center(), egui::Align2::CENTER_CENTER, "The 3D view needs a working graphics driver.", egui::FontId::proportional(15.0), CANVAS_DIM);
        }

        if self.stage == Stage::Prepare {
            self.draw_marquee(ui, rect);
            self.draw_parts(ui, rect);
            self.draw_handles(ui, rect);
            self.draw_markers(ui, rect);
            self.tool_buttons(ui, rect);
            self.tool_overlay(ui, rect);
            if self.plate().objects.is_empty() {
                self.empty_message(ui, rect);
            }
        } else {
            self.preview_overlay(ui, rect, picture_rect);
        }
        if let Some(pic) = picture_rect {
            self.layer_picture(ui, pic);
        }
        self.view_buttons(ui, rect);
    }

    fn empty_message(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let painter = ui.painter_at(rect);
        painter.text(rect.center() - Vec2::new(0.0, 14.0), egui::Align2::CENTER_CENTER, "Drop a model here to get started", egui::FontId::proportional(18.0), CANVAS_TEXT);
        painter.text(rect.center() + Vec2::new(0.0, 12.0), egui::Align2::CENTER_CENTER, "STL, OBJ, 3MF and PLY files work", egui::FontId::proportional(13.0), CANVAS_DIM);
    }

    fn handle_camera(&mut self, ui: &mut egui::Ui, resp: &egui::Response, rect: Rect) {
        let hovered = resp.hovered();
        if hovered || resp.dragged() {
            let (scroll, pinch, ptr) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta(), i.pointer.hover_pos()));
            if hovered && (scroll != 0.0 || pinch != 1.0) {
                let old = self.camera.dist;
                let new = (old * (-scroll * 0.0016).exp() / pinch).clamp(4.0, 8000.0);
                // Keep the point under the pointer roughly still.
                if let Some(p) = ptr {
                    let offset = p - rect.center();
                    let moved = (new - old) / old;
                    self.camera.pan(offset.x * moved, -offset.y * moved, rect.height());
                }
                self.camera.dist = new;
            }
        }
        let panning = resp.dragged_by(egui::PointerButton::Secondary) || resp.dragged_by(egui::PointerButton::Middle);
        if panning {
            let d = resp.drag_delta();
            self.camera.pan(d.x, d.y, rect.height());
        }
        // Left-drag turns the view unless a handle or model took the drag.
        let boxing = self.marquee.is_some() || (ui.input(|i| i.modifiers.shift) && self.can_marquee());
        let plugin_drags = self.tool == Tool::Plugin && self.plugin_tool.as_ref().is_some_and(|(_, t)| t.drag);
        if resp.dragged_by(egui::PointerButton::Primary) && self.drag.is_none() && !self.painting && !boxing && !plugin_drags {
            let d = resp.drag_delta();
            self.camera.yaw -= d.x * 0.006;
            self.camera.pitch = (self.camera.pitch + d.y * 0.006).clamp(-1.5697963, 1.5697963);
        }
    }

    fn handle_tools(&mut self, ui: &mut egui::Ui, resp: &egui::Response, rect: Rect) {
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let hover = ui.input(|i| i.pointer.hover_pos());
        let shift = ui.input(|i| i.modifiers.shift);
        let add_select = ui.input(|i| i.modifiers.shift || i.modifiers.command);
        let ctx = ui.ctx().clone();

        // Show where a click would land for tools that act on the surface.
        self.hover_point = None;
        if matches!(self.tool, Tool::LayFlat | Tool::SupportPoint | Tool::DrainHole | Tool::Measure | Tool::Paint | Tool::Plugin) && resp.hovered() {
            if let Some(p) = hover {
                if let Some((_, hit, n)) = self.pick_at(rect, p) {
                    self.hover_point = Some((hit, n));
                }
            }
        }

        let modifiers = ui.input(|i| i.modifiers);
        if self.tool == Tool::SupportPoint && self.hover_join(rect, hover.filter(|_| resp.hovered()), modifiers) {
            // It has a mark of its own.
            self.hover_point = None;
        }
        let wants_drags = self.tool == Tool::Plugin && self.plugin_tool.as_ref().is_some_and(|(_, t)| t.drag);
        if wants_drags {
            // A plugin tool that takes drags gets them instead of the view turning.
            let at = |app: &Self, p: Pos2| (app.pick_tri(rect, p), app.ray_at(rect, p));
            if resp.drag_started_by(egui::PointerButton::Primary) {
                if let Some(press) = ui.input(|i| i.pointer.press_origin()) {
                    let (hit, ray) = at(self, press);
                    self.plugin_drag = Some(ui.input(|i| i.time));
                    self.plugin_tool_event(&ctx, "drag", Some("start"), hit, ray, modifiers);
                }
            } else if self.plugin_drag.is_some() && resp.drag_stopped() {
                if let Some(p) = pointer {
                    let (hit, ray) = at(self, p);
                    self.plugin_tool_event(&ctx, "drag", Some("end"), hit, ray, modifiers);
                }
                self.plugin_drag = None;
            } else if let (Some(last), Some(p)) = (self.plugin_drag, pointer) {
                let now = ui.input(|i| i.time);
                // At most 30 moves a second.
                if resp.dragged_by(egui::PointerButton::Primary) && now - last >= 1.0 / 30.0 {
                    let (hit, ray) = at(self, p);
                    self.plugin_drag = Some(now);
                    self.plugin_tool_event(&ctx, "drag", Some("move"), hit, ray, modifiers);
                }
            }
        } else if self.tool == Tool::Plugin {
            // Clicks only: a drag turns the view.
        } else if self.tool == Tool::Paint && self.paint_mode != PaintMode::Fill {
            if resp.drag_started_by(egui::PointerButton::Primary) {
                if let Some(press) = ui.input(|i| i.pointer.press_origin()) {
                    if let Some((id, hit, _, tri)) = self.pick_tri(rect, press) {
                        self.push_undo();
                        self.painting = true;
                        self.selection = vec![id];
                        self.paint_here(id, hit, tri);
                    }
                }
            }
            if self.painting && resp.dragged_by(egui::PointerButton::Primary) {
                if let Some((id, hit, _, tri)) = pointer.and_then(|p| self.pick_tri(rect, p)) {
                    // Skip tiny moves so the model isn't rebuilt for nothing.
                    let far = self.last_dab.map(|l| l.distance(hit) > self.paint_radius * 0.2).unwrap_or(true);
                    if far {
                        self.paint_here(id, hit, tri);
                    }
                }
            }
            if resp.drag_stopped() {
                self.painting = false;
                self.last_dab = None;
            }
        } else if resp.drag_started_by(egui::PointerButton::Primary) {
            if let Some(press) = ui.input(|i| i.pointer.press_origin()) {
                if shift && self.can_marquee() {
                    // Shift and drag draws a box; everything it touches is selected.
                    self.marquee = Some((press, press));
                } else {
                    self.begin_drag(rect, press);
                }
            }
        }
        if let Some((start, _)) = self.marquee {
            if let Some(p) = pointer {
                self.marquee = Some((start, p));
            }
            let (a, b) = self.marquee.unwrap_or((start, start));
            let r = Rect::from_two_pos(a, b).intersect(rect);
            if resp.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
                self.marquee = None;
                if r.width() > 3.0 || r.height() > 3.0 {
                    self.select_in_box(rect, r);
                }
            }
        }
        if let (Some(drag), Some(p)) = (self.drag, pointer) {
            if resp.dragged_by(egui::PointerButton::Primary) {
                self.apply_drag(rect, drag, p, ui.input(|i| i.modifiers.shift));
            }
        }
        if resp.drag_stopped() && self.drag.is_some() {
            let finished = self.drag.take();
            if matches!(finished, Some(Drag::Ring { .. }) | Some(Drag::Size { .. })) {
                let sel = self.selection.clone();
                let floors: Vec<(u64, f32)> = self.plate().objects.iter().filter(|o| sel.contains(&o.id)).map(|o| (o.id, self.floor_for(o))).collect();
                for (id, floor) in floors {
                    if let Some(o) = self.plate_mut().objects.iter_mut().find(|o| o.id == id) {
                        o.drop_to_plate(floor);
                    }
                }
            }
        }

        if resp.clicked_by(egui::PointerButton::Primary) {
            if let Some(p) = pointer {
                let picked = self.pick_at(rect, p);
                match self.tool {
                    Tool::LayFlat => {
                        if let Some((id, _, n)) = picked {
                            self.push_undo();
                            let selected = vec![id];
                            self.selection = selected;
                            let floor = self.plate().objects.iter().find(|o| o.id == id).map(|o| self.floor_for(o)).unwrap_or(0.0);
                            if let Some(o) = self.plate_mut().objects.iter_mut().find(|o| o.id == id) {
                                o.rot = rotation_to_face_down(o.rot, n);
                                o.drop_to_plate(floor);
                            }
                        }
                    }
                    Tool::SupportPoint => {
                        if shift {
                            self.remove_near(rect, p, false);
                        } else if self.click_join(&ctx, rect, p, modifiers) {
                            // A branch, bridge, brace or kickstand.
                        } else if let Some((id, hit, n)) = picked {
                            self.add_point(id, hit, n);
                        }
                    }
                    Tool::DrainHole => {
                        if shift {
                            self.remove_near(rect, p, true);
                        } else if let Some((id, hit, n)) = picked {
                            self.selection = vec![id];
                            self.add_hole_world(hit, n);
                        }
                    }
                    Tool::Paint => {
                        if let Some((id, hit, _, tri)) = self.pick_tri(rect, p) {
                            self.push_undo();
                            self.selection = vec![id];
                            self.paint_here(id, hit, tri);
                            self.last_dab = None;
                        }
                    }
                    Tool::Plugin => {
                        let (hit, ray) = (self.pick_tri(rect, p), self.ray_at(rect, p));
                        self.plugin_tool_event(&ctx, "pick", None, hit, ray, modifiers);
                    }
                    Tool::Measure => {
                        if let Some((_, hit, _)) = picked {
                            if self.measure.len() >= 2 {
                                self.measure.clear();
                            }
                            self.measure.push(hit);
                        } else {
                            self.measure.clear();
                        }
                    }
                    _ => match picked.map(|h| h.0).or_else(|| self.pick_near(rect, p).map(|h| h.0)) {
                        Some(id) => {
                            if add_select {
                                if let Some(k) = self.selection.iter().position(|s| *s == id) {
                                    self.selection.remove(k);
                                } else {
                                    self.selection.push(id);
                                }
                            } else if !self.is_selected(id) || self.selection.len() > 1 {
                                self.selection = vec![id];
                            }
                        }
                        None => self.selection.clear(),
                    },
                }
            }
        }
        // Right-click menu for the model under the pointer.
        let mut menu_target = None;
        if resp.secondary_clicked() {
            if let Some(p) = pointer {
                menu_target = self.pick_at(rect, p).map(|h| h.0);
            }
            if let Some(id) = menu_target {
                if !self.is_selected(id) {
                    self.selection = vec![id];
                }
            }
        }
        let nodes = self.plate_menu();
        if let Some(command) = super::context::show(ui, &resp, crate::i18n::tr("Edit"), &nodes) {
            self.run_menu(&ctx, &command);
        }
    }

    fn add_point(&mut self, id: u64, hit: Vec3, n: Vec3) {
        self.push_undo();
        self.add_point_no_undo(id, hit, n);
    }

    /// A support by hand where `hit` on model `id` faces `n`.
    pub(super) fn add_point_no_undo(&mut self, id: u64, hit: Vec3, n: Vec3) {
        self.selection = vec![id];
        let lift = self.resin_process.lift_from_plate;
        let Some(o) = self.plate_mut().objects.iter_mut().find(|o| o.id == id) else { return };
        let inv = o.matrix().inverse();
        let local = inv.transform_point3(hit);
        let local_n = o.matrix().transpose().transform_vector3(n).normalize_or_zero();
        let first = o.support_points.is_empty();
        o.support_points.push(SupportPoint {
            pos: local.to_array(),
            normal: local_n.to_array(),
            manual: true,
            critical: true,
            size: None,
            tooth: false,
            attach: None,
        });
        // Clear the plate so a first support has room to reach it.
        if first {
            let (a, _) = o.world_bounds();
            if a.z < lift {
                o.drop_to_plate(lift);
            }
        }
    }

    fn remove_near(&mut self, rect: Rect, p: Pos2, holes: bool) {
        // Nearest marker on screen, within a small reach.
        let mut best: Option<(u64, usize, f32)> = None;
        for o in &self.plate().objects {
            let m = o.matrix();
            let positions: Vec<Vec3> = if holes {
                o.holes.iter().map(|h| m.transform_point3(Vec3::from(h.pos))).collect()
            } else {
                o.support_points.iter().map(|h| m.transform_point3(Vec3::from(h.pos))).collect()
            };
            for (i, wp) in positions.iter().enumerate() {
                if let Some(s) = self.to_screen(rect, *wp) {
                    let d = (s - p).length();
                    if d < 14.0 && best.map(|b| d < b.2).unwrap_or(true) {
                        best = Some((o.id, i, d));
                    }
                }
            }
        }
        if let Some((id, k, _)) = self.link_near(rect, p).filter(|l| !holes && best.is_none_or(|b| l.2 < b.2)) {
            self.push_undo();
            if let Some(o) = self.plate_mut().objects.iter_mut().find(|o| o.id == id) {
                o.support_links.remove(k);
            }
            return;
        }
        if let Some((id, i, _)) = best {
            self.push_undo();
            if let Some(o) = self.plate_mut().objects.iter_mut().find(|o| o.id == id) {
                if holes {
                    o.holes.remove(i);
                } else {
                    o.support_points.remove(i);
                }
            }
        }
    }

    fn handle_len(&self) -> f32 {
        self.camera.dist * 0.11
    }

    /// The shift-drag selection box. It is drawn after the 3D picture, which
    /// would otherwise paint over it.
    fn draw_marquee(&self, ui: &egui::Ui, rect: Rect) {
        let Some((a, b)) = self.marquee else { return };
        let r = Rect::from_two_pos(a, b).intersect(rect);
        let painter = ui.painter_at(rect);
        painter.rect_filled(r, 0.0, self.accent().gamma_multiply(0.16));
        painter.rect_stroke(r, 0.0, egui::Stroke::new(1.0, self.accent()), egui::StrokeKind::Inside);
    }

    /// Selecting tools can draw a selection box with shift held.
    fn can_marquee(&self) -> bool {
        matches!(self.tool, Tool::Move | Tool::Rotate | Tool::Scale)
    }

    /// Selects every model whose outline touches the box; the models already
    /// selected stay, as with shift-click.
    fn select_in_box(&mut self, rect: Rect, boxr: Rect) {
        let mut hit = Vec::new();
        for o in self.plate().objects.iter().filter(|o| o.visible) {
            let (a, b) = o.world_bounds();
            let mut pts = Vec::new();
            for i in 0..8 {
                let c = Vec3::new(if i & 1 == 0 { a.x } else { b.x }, if i & 2 == 0 { a.y } else { b.y }, if i & 4 == 0 { a.z } else { b.z });
                if let Some(s) = self.to_screen(rect, c) {
                    pts.push(s);
                }
            }
            if pts.is_empty() {
                continue;
            }
            let mut bounds = Rect::from_min_max(pts[0], pts[0]);
            for p in &pts {
                bounds.extend_with(*p);
            }
            if bounds.intersects(boxr) {
                hit.push(o.id);
            }
        }
        for id in hit {
            if !self.selection.contains(&id) {
                self.selection.push(id);
            }
        }
    }

    fn begin_drag(&mut self, rect: Rect, press: Pos2) {
        if let Some(center) = self.selection_center() {
            let c = self.to_screen(rect, center);
            let len = self.handle_len();
            if let Some(cs) = c {
                match self.tool {
                    Tool::Move => {
                        if let Some(axis) = self.handle_at(rect, press) {
                            self.push_undo();
                            let start_pos = self.selected().map(|o| o.pos).unwrap_or(Vec3::ZERO);
                            self.drag = Some(Drag::Axis { axis, start_pos, press });
                            return;
                        }
                    }
                    Tool::Rotate => {
                        if let Some(axis) = self.handle_at(rect, press) {
                            self.push_undo();
                            let start_rot = self.selected().map(|o| o.rot).unwrap_or(Quat::IDENTITY);
                            let start_angle = self.ring_angle(rect, center, axis, press);
                            self.drag = Some(Drag::Ring { axis, start_rot, start_angle });
                            return;
                        }
                    }
                    Tool::Scale => {
                        if let Some(axis) = self.knob_at(rect, press) {
                            self.push_undo();
                            let start_scale = self.selected().map(|o| o.scale).unwrap_or(Vec3::ONE);
                            let end = axis.and_then(|k| self.to_screen(rect, center + Vec3::AXES[k] * len));
                            let length = end.map_or(70.0, |es| (es - cs).length().max(10.0));
                            self.drag = Some(Drag::Size { axis, start_scale, press, length });
                            return;
                        }
                    }
                    _ => {}
                }
            }
        }
        // Dragging a model, away from the handles, slides it across the plate,
        // whichever of the move, rotate and scale tools is picked.
        if matches!(self.tool, Tool::Move | Tool::Rotate | Tool::Scale) {
            if let Some((id, hit)) = self.pick_near(rect, press) {
                if !self.is_selected(id) {
                    self.selection = vec![id];
                }
                self.push_undo();
                // The drag plane stays at the height of the grab point. Where the
                // pointer meets it counts, not the grab point, which can be a few
                // pixels away: the model would jump by that much.
                let (o, d) = self.ray_at(rect, press);
                let grab = if d.z.abs() < 1e-4 { hit } else { o + d * ((hit.z - o.z) / d.z) };
                let pos = self.selected().map(|o| o.pos).unwrap_or(hit);
                self.drag = Some(Drag::Plane { offset: pos - grab });
                self.drag_plane_z = hit.z;
            }
        }
    }

    fn ring_points(&self, center: Vec3, axis: usize) -> Vec<Vec3> {
        let r = self.handle_len() * 1.05;
        let (u, v) = (Vec3::AXES[(axis + 1) % 3], Vec3::AXES[(axis + 2) % 3]);
        (0..=72)
            .map(|i| {
                let a = i as f32 / 72.0 * std::f32::consts::TAU;
                center + (u * a.cos() + v * a.sin()) * r
            })
            .collect()
    }

    fn ring_distance(&self, rect: Rect, center: Vec3, axis: usize, p: Pos2) -> f32 {
        let pts: Vec<Option<Pos2>> = self.ring_points(center, axis).iter().map(|q| self.to_screen(rect, *q)).collect();
        pts.windows(2)
            .filter_map(|w| Some(dist_to_segment(p, w[0]?, w[1]?)))
            .fold(f32::MAX, f32::min)
    }

    fn ring_angle(&self, rect: Rect, center: Vec3, axis: usize, p: Pos2) -> f32 {
        let (o, d) = self.ray_at(rect, p);
        let n = Vec3::AXES[axis];
        let denom = d.dot(n);
        let hit = if denom.abs() > 1e-4 {
            o + d * ((center - o).dot(n) / denom)
        } else {
            center
        };
        let (u, v) = (Vec3::AXES[(axis + 1) % 3], Vec3::AXES[(axis + 2) % 3]);
        let q = hit - center;
        q.dot(v).atan2(q.dot(u))
    }

    fn apply_drag(&mut self, rect: Rect, drag: Drag, p: Pos2, shift: bool) {
        match drag {
            Drag::Axis { axis, start_pos, press } => {
                let Some(center) = self.selection_center() else { return };
                let len = self.handle_len();
                let (Some(cs), Some(es)) = (self.to_screen(rect, center), self.to_screen(rect, center + Vec3::AXES[axis] * len)) else {
                    return;
                };
                let screen = es - cs;
                let per_mm = screen.length() / len;
                if per_mm < 1e-3 {
                    return;
                }
                let along = (p - press).dot(screen.normalized()) / per_mm;
                let id = self.selection.first().copied();
                if let Some(id) = id {
                    if let Some(o) = self.plate_mut().objects.iter_mut().find(|o| o.id == id) {
                        o.pos = start_pos;
                        o.pos[axis] += along;
                    }
                }
            }
            Drag::Plane { offset } => {
                let (o, d) = self.ray_at(rect, p);
                if d.z.abs() < 1e-4 {
                    return;
                }
                let hit = o + d * ((self.drag_plane_z - o.z) / d.z);
                let target = hit + offset;
                let id = self.selection.first().copied();
                let delta = self
                    .selected()
                    .map(|s| Vec3::new(target.x - s.pos.x, target.y - s.pos.y, 0.0))
                    .unwrap_or(Vec3::ZERO);
                let sel = self.selection.clone();
                let _ = id;
                for o in self.plate_mut().objects.iter_mut().filter(|o| sel.contains(&o.id)) {
                    o.pos += delta;
                }
            }
            Drag::Ring { axis, start_rot, start_angle } => {
                let Some(center) = self.selection_center() else { return };
                let mut a = self.ring_angle(rect, center, axis, p) - start_angle;
                let snap = if shift { 15f32.to_radians() } else { 1f32.to_radians() };
                a = (a / snap).round() * snap;
                let q = Quat::from_axis_angle(Vec3::AXES[axis], a);
                if let Some(o) = self.selected_mut() {
                    o.rot = (q * start_rot).normalize();
                }
            }
            Drag::Size { axis, start_scale, press, length } => {
                let lock = self.lock_scale || axis.is_none();
                let delta = match axis {
                    None => {
                        let d = p - press;
                        (d.x - d.y) / length
                    }
                    Some(k) => {
                        let Some(center) = self.selection_center() else { return };
                        let (Some(cs), Some(es)) = (self.to_screen(rect, center), self.to_screen(rect, center + Vec3::AXES[k] * self.handle_len())) else {
                            return;
                        };
                        (p - press).dot((es - cs).normalized()) / length
                    }
                };
                let f = (1.0 + delta).max(0.02);
                if let Some(o) = self.selected_mut() {
                    if lock {
                        o.scale = start_scale * f;
                    } else if let Some(k) = axis {
                        let world_axis = Vec3::AXES[k];
                        let local = o.rot.inverse() * world_axis;
                        let idx = if local.x.abs() >= local.y.abs() && local.x.abs() >= local.z.abs() {
                            0
                        } else if local.y.abs() >= local.z.abs() {
                            1
                        } else {
                            2
                        };
                        o.scale = start_scale;
                        o.scale[idx] = start_scale[idx] * f;
                    }
                }
            }
        }
    }

    /// Outlines of the parts added to the chosen model, in a colour for each kind.
    fn draw_parts(&self, ui: &mut egui::Ui, rect: Rect) {
        use crate::profiles::{PartKind, PartShape};
        if self.resin() {
            return;
        }
        let Some(o) = self.selected() else { return };
        if o.parts.is_empty() {
            return;
        }
        let painter = ui.painter_at(rect);
        let m = o.matrix();
        let ring = |c: Vec3, a: Vec3, b: Vec3| -> Vec<Vec3> { (0..=40).map(|k| k as f32 / 40.0 * std::f32::consts::TAU).map(|t| c + a * t.cos() + b * t.sin()).collect() };
        for part in &o.parts {
            let c = Vec3::from(part.centre);
            let h = Vec3::from(part.size) * 0.5;
            let lines: Vec<Vec<Vec3>> = match part.shape {
                PartShape::Box => {
                    let corner = |x: f32, y: f32, z: f32| c + h * Vec3::new(x, y, z);
                    let mut l = Vec::new();
                    for z in [-1.0, 1.0] {
                        l.push(vec![corner(-1.0, -1.0, z), corner(1.0, -1.0, z), corner(1.0, 1.0, z), corner(-1.0, 1.0, z), corner(-1.0, -1.0, z)]);
                    }
                    for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                        l.push(vec![corner(x, y, -1.0), corner(x, y, 1.0)]);
                    }
                    l
                }
                PartShape::Cylinder => {
                    let mut l: Vec<Vec<Vec3>> = [-1.0, 1.0].iter().map(|z| ring(c + Vec3::Z * h.z * *z, Vec3::X * h.x, Vec3::Y * h.y)).collect();
                    for (x, y) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)] {
                        let p = c + Vec3::new(h.x * x, h.y * y, 0.0);
                        l.push(vec![p - Vec3::Z * h.z, p + Vec3::Z * h.z]);
                    }
                    l
                }
                PartShape::Sphere => vec![ring(c, Vec3::X * h.x, Vec3::Y * h.y), ring(c, Vec3::X * h.x, Vec3::Z * h.z), ring(c, Vec3::Y * h.y, Vec3::Z * h.z)],
            };
            let col = match part.kind {
                PartKind::Negative => Color32::from_rgb(230, 90, 90),
                PartKind::Modifier => Color32::from_rgb(240, 200, 80),
                PartKind::SupportBlocker => Color32::from_rgb(200, 110, 230),
                PartKind::SupportEnforcer => Color32::from_rgb(90, 200, 90),
            };
            for l in lines {
                let pts: Option<Vec<Pos2>> = l.iter().map(|p| self.to_screen(rect, m.transform_point3(*p))).collect();
                if let Some(pts) = pts {
                    painter.add(egui::Shape::line(pts, Stroke::new(1.5, col)));
                }
            }
        }
    }

    fn draw_handles(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let Some(center) = self.selection_center() else { return };
        let Some(cs) = self.to_screen(rect, center) else { return };
        let painter = ui.painter_at(rect);
        let hover = ui.input(|i| i.pointer.hover_pos());
        let len = self.handle_len();
        match self.tool {
            Tool::Move => {
                for axis in 0..3 {
                    let Some(es) = self.to_screen(rect, center + Vec3::AXES[axis] * len) else { continue };
                    let hot = matches!(self.drag, Some(Drag::Axis { axis: a, .. }) if a == axis)
                        || (self.drag.is_none() && hover.and_then(|h| self.handle_at(rect, h)) == Some(axis));
                    let c = if hot { Color32::WHITE } else { AXIS[axis] };
                    painter.line_segment([cs, es], Stroke::new(if hot { 3.5 } else { 2.5 }, c));
                    let dir = (es - cs).normalized();
                    let side = Vec2::new(-dir.y, dir.x);
                    painter.add(egui::Shape::convex_polygon(
                        vec![es + dir * 11.0, es + side * 5.5, es - side * 5.5],
                        c,
                        Stroke::NONE,
                    ));
                }
                painter.circle_filled(cs, 3.5, Color32::WHITE);
            }
            Tool::Rotate => {
                for axis in 0..3 {
                    let pts: Vec<Pos2> = self.ring_points(center, axis).iter().filter_map(|q| self.to_screen(rect, *q)).collect();
                    let hot = matches!(self.drag, Some(Drag::Ring { axis: a, .. }) if a == axis)
                        || (self.drag.is_none() && hover.and_then(|h| self.handle_at(rect, h)) == Some(axis));
                    // A dark edge keeps the ring easy to see against the model.
                    painter.add(egui::Shape::line(pts.clone(), Stroke::new(if hot { 6.5 } else { 5.0 }, Color32::from_black_alpha(110))));
                    painter.add(egui::Shape::line(pts, Stroke::new(if hot { 4.5 } else { 3.0 }, if hot { Color32::WHITE } else { AXIS[axis] })));
                }
                if let Some(o) = self.selected() {
                    let (rz, ry, rx) = o.rot.to_euler(glam::EulerRot::ZYX);
                    if self.drag.is_some() {
                        painter.text(
                            cs + Vec2::new(0.0, -18.0),
                            egui::Align2::CENTER_BOTTOM,
                            format!("{:.0}°  {:.0}°  {:.0}°", rx.to_degrees(), ry.to_degrees(), rz.to_degrees()),
                            egui::FontId::proportional(13.0),
                            Color32::WHITE,
                        );
                    }
                }
            }
            Tool::Scale => {
                // The knob being dragged, or else the one a press here would take.
                let hot_knob = match self.drag {
                    Some(Drag::Size { axis, .. }) => Some(axis),
                    Some(_) => None,
                    None => hover.and_then(|h| self.knob_at(rect, h)),
                };
                for axis in 0..3 {
                    let Some(es) = self.to_screen(rect, center + Vec3::AXES[axis] * len) else { continue };
                    let hot = hot_knob == Some(Some(axis));
                    let c = if hot { Color32::WHITE } else { AXIS[axis] };
                    painter.line_segment([cs, es], Stroke::new(2.0, c));
                    painter.rect_filled(Rect::from_center_size(es, Vec2::splat(11.0)), 2.0, c);
                }
                let hot = hot_knob == Some(None);
                painter.rect_filled(Rect::from_center_size(cs, Vec2::splat(11.0)), 2.0, if hot { Color32::WHITE } else { CANVAS_DIM });
                if let Some(o) = self.selected() {
                    if self.drag.is_some() {
                        let s = o.size();
                        painter.text(
                            cs + Vec2::new(0.0, -18.0),
                            egui::Align2::CENTER_BOTTOM,
                            format!("{:.1} × {:.1} × {:.1} mm", s.x, s.y, s.z),
                            egui::FontId::proportional(13.0),
                            Color32::WHITE,
                        );
                    }
                }
            }
            _ => {}
        }
    }

    fn draw_markers(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let painter = ui.painter_at(rect);
        let accent = self.accent();
        if self.stage != Stage::Preview {
            self.plugin_markers(&painter, |p| self.to_screen(rect, p));
        }
        if self.resin() {
            let show_points = self.tool == Tool::SupportPoint;
            if show_points && self.stage == Stage::Prepare {
                self.draw_joins(&painter, rect);
            }
            for o in &self.plate().objects {
                let m = o.matrix();
                if show_points {
                    for s in &o.support_points {
                        if let Some(p) = self.to_screen(rect, m.transform_point3(Vec3::from(s.pos))) {
                            painter.circle(p, 3.0, if s.manual { accent } else { Color32::from_rgb(180, 190, 205) }, Stroke::new(1.0, Color32::BLACK));
                        }
                    }
                }
                // The ring drawn over everything marks each hole only while
                // placing them; otherwise the hole shows as a dark shaft in
                // the model.
                for h in o.holes.iter().filter(|_| self.tool == Tool::DrainHole) {
                    if let Some(p) = self.to_screen(rect, m.transform_point3(Vec3::from(h.pos))) {
                        let px = (h.diameter.max(h.opening) * 0.5) / (self.camera.dist * 2.0 * 16f32.to_radians().tan()) * rect.height();
                        painter.circle(p, px.max(3.0), Color32::from_rgba_unmultiplied(232, 84, 76, 70), Stroke::new(1.5, ui_red()));
                    }
                }
            }
        }
        if self.tool == Tool::Paint && self.paint_mode != PaintMode::Fill {
            if let Some((hit, n)) = self.hover_point {
                // A ring lying on the surface shows how big the brush is.
                let up = if n.z.abs() < 0.9 { Vec3::Z } else { Vec3::X };
                let u = n.cross(up).normalize_or_zero();
                let w = n.cross(u).normalize_or_zero();
                let ring: Vec<Pos2> = (0..=48)
                    .filter_map(|k| {
                        let a = k as f32 / 48.0 * std::f32::consts::TAU;
                        self.to_screen(rect, hit + n * 0.05 + (u * a.cos() + w * a.sin()) * self.paint_radius)
                    })
                    .collect();
                let slot = match self.paint_kind.mark() {
                    Some(m) => super::mark_colour(m),
                    None => match self.paint_mix.and_then(|k| self.mixes.get(k)) {
                        Some(m) => self.mix_colour(m),
                        None => self.filaments.get(self.paint_slot).map(|f| f.color).unwrap_or([255, 255, 255]),
                    },
                };
                let col = if self.paint_mode == PaintMode::Erase { Color32::WHITE } else { Color32::from_rgb(slot[0], slot[1], slot[2]) };
                painter.add(egui::Shape::line(ring.clone(), Stroke::new(3.5, Color32::BLACK)));
                painter.add(egui::Shape::line(ring, Stroke::new(2.0, col)));
            }
        }
        if let Some((hit, n)) = self.hover_point.filter(|_| self.tool != Tool::Paint) {
            if let (Some(a), Some(b)) = (self.to_screen(rect, hit), self.to_screen(rect, hit + n * self.camera.dist * 0.05)) {
                painter.line_segment([a, b], Stroke::new(2.0, accent));
                painter.circle_filled(a, 3.5, accent);
            }
        }
        if !self.measure.is_empty() {
            let pts: Vec<Pos2> = self.measure.iter().filter_map(|m| self.to_screen(rect, *m)).collect();
            for p in &pts {
                painter.circle_filled(*p, 4.0, Color32::WHITE);
            }
            if pts.len() == 2 {
                painter.line_segment([pts[0], pts[1]], Stroke::new(2.0, Color32::WHITE));
                let d = self.measure[1] - self.measure[0];
                let mid = pts[0] + (pts[1] - pts[0]) * 0.5;
                let text = format!("{:.2} mm   (X {:.2}, Y {:.2}, Z {:.2})", d.length(), d.x.abs(), d.y.abs(), d.z.abs());
                let galley = painter.layout_no_wrap(text, egui::FontId::proportional(13.0), Color32::WHITE);
                let bg = Rect::from_center_size(mid + Vec2::new(0.0, -16.0), galley.size() + Vec2::new(12.0, 6.0));
                painter.rect_filled(bg, 4.0, Color32::from_black_alpha(190));
                painter.galley(bg.min + Vec2::new(6.0, 3.0), galley, Color32::WHITE);
            }
        }
    }

    fn tool_buttons(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let accent = self.accent();
        let mut tools: Vec<(Tool, Icon, &str)> = vec![
            (Tool::Move, Icon::Move, "Move  (M)"),
            (Tool::Rotate, Icon::Rotate, "Turn  (R)"),
            (Tool::Scale, Icon::Scale, "Resize  (S)"),
            (Tool::LayFlat, Icon::LayFlat, "Lay a face flat  (F)"),
            (Tool::Cut, Icon::Cut, "Cut in two  (C)"),
        ];
        if self.resin() {
            tools.push((Tool::SupportPoint, Icon::Support, "Add supports by hand"));
            tools.push((Tool::DrainHole, Icon::Drain, "Add drain holes by hand"));
        }
        if self.resin() {
            tools.push((Tool::Paint, Icon::Paint, "Paint where supports may not go"));
        } else {
            tools.push((Tool::Paint, Icon::Paint, "Paint with filaments"));
        }
        tools.push((Tool::Measure, Icon::Measure, "Measure"));
        let extra = self.plugin_toolbar();
        let plate_tools = self.plugin_plate_tools();
        let room = if extra.is_empty() { 0.0 } else { extra.len() as f32 * 34.0 + 5.0 } + plate_tools.len() as f32 * 34.0;
        let height = (tools.len() as f32 + 3.0) * 34.0 + 14.0 + room;
        let bar = Rect::from_min_size(rect.left_top() + Vec2::new(10.0, 10.0), Vec2::new(40.0, height));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::top_down(egui::Align::Center)));
        child.painter().rect_filled(bar, 8.0, Color32::from_rgba_unmultiplied(26, 29, 36, 235));
        child.add_space(5.0);
        child.spacing_mut().item_spacing.y = 4.0;
        for (t, icon, tip) in tools {
            if icon_button(&mut child, icon, self.tool == t, accent, tip).clicked() {
                self.tool = t;
                if t == Tool::Cut {
                    self.centre_cut();
                }
            }
        }
        for (p, t) in &plate_tools {
            self.plugin_plate_tool_button(&mut child, p, t);
        }
        child.add_space(2.0);
        let (sep, _) = child.allocate_exact_size(Vec2::new(26.0, 1.0), Sense::hover());
        child.painter().rect_filled(sep, 0.0, ui_line());
        child.add_space(2.0);
        if icon_button(&mut child, Icon::Plus, false, accent, &self.keys.caption("Add models", Command::AddModels)).clicked() {
            self.import_dialog();
        }
        let ctx = child.ctx().clone();
        if icon_button(&mut child, Icon::Arrange, false, accent, &self.keys.caption("Arrange the plate", Command::Arrange)).clicked() {
            self.arrange_now(&ctx);
        }
        if icon_button(&mut child, Icon::Orient, false, accent, &self.keys.caption("Auto-orient the selection", Command::Orient)).clicked() {
            self.orient_selected();
        }
        if !extra.is_empty() {
            child.add_space(2.0);
            let (sep, _) = child.allocate_exact_size(Vec2::new(26.0, 1.0), Sense::hover());
            child.painter().rect_filled(sep, 0.0, ui_line());
            child.add_space(2.0);
            for (p, b) in &extra {
                self.plugin_tool_button(&mut child, p, b);
            }
        }
    }

    fn tool_overlay(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let ctx = ui.ctx().clone();
        let area = Rect::from_min_size(rect.left_top() + Vec2::new(60.0, 10.0), Vec2::new(280.0, 64.0));
        match self.tool {
            Tool::Cut => {
                let (lo, hi) = self.cut_range().unwrap_or((0.0, self.build_height()));
                let cut_area = Rect::from_min_size(area.min, Vec2::new(330.0, 120.0));
                let mut do_cut = false;
                ui.scope_builder(egui::UiBuilder::new().max_rect(cut_area), |ui| {
                    egui::Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(26, 29, 36, 240))
                        .corner_radius(8.0)
                        .inner_margin(10.0)
                        .show(ui, |ui| {
                            ui.visuals_mut().override_text_color = Some(CANVAS_TEXT);
                            ui.horizontal(|ui| {
                                ui.label(crate::i18n::tr("Cut across"));
                                for (k, name) in ["X", "Y", "Z"].into_iter().enumerate() {
                                    if ui.selectable_label(self.cut_axis == k, name).clicked() && self.cut_axis != k {
                                        self.cut_axis = k;
                                        self.centre_cut();
                                    }
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.label(crate::i18n::tr("Position"));
                                ui.add(egui::Slider::new(&mut self.cut_at, lo..=hi.max(lo + 0.1)).suffix(" mm").max_decimals(2));
                                if ui.add_enabled(!self.selection.is_empty(), egui::Button::new(crate::i18n::tr("Cut"))).clicked() {
                                    do_cut = true;
                                }
                            });
                            ui.checkbox(&mut self.cut_flat, crate::i18n::tr("Lay the cut faces on the plate"));
                            ui.checkbox(&mut self.cut_place, crate::i18n::tr("Find room for the pieces"))
                                .on_hover_text(crate::i18n::tr("Off: the pieces stay where the model was, just moved apart. Other models never move."));
                        });
                });
                if do_cut {
                    self.cut_selected(&ctx);
                }
            }
            Tool::Paint => self.paint_panel(ui, rect),
            Tool::SupportPoint => self.support_panel(ui, rect),
            Tool::DrainHole => {
                ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
                    egui::Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(26, 29, 36, 240))
                        .corner_radius(8.0)
                        .inner_margin(10.0)
                        .show(ui, |ui| {
                            ui.visuals_mut().override_text_color = Some(CANVAS_TEXT);
                            ui.horizontal(|ui| {
                                ui.label(crate::i18n::tr("Hole size"));
                                ui.add(egui::DragValue::new(&mut self.resin_process.drain_diameter).range(0.5..=15.0).speed(0.05).suffix(" mm"));
                            });
                        });
                });
            }
            _ => {}
        }
        // A cut-through view, handy for checking a hollow.
        if self.resin() {
            let (bx, _) = (rect.width(), rect.height());
            let at = Rect::from_min_size(Pos2::new(rect.right() - 264.0, rect.top() + 52.0), Vec2::new(254.0, 34.0));
            let _ = bx;
            let top = world_bounds_of(&self.plate().objects).map(|(_, b)| b.z).unwrap_or(10.0).max(0.1);
            ui.scope_builder(egui::UiBuilder::new().max_rect(at), |ui| {
                ui.visuals_mut().override_text_color = Some(CANVAS_TEXT);
                ui.horizontal(|ui| {
                    let mut on = self.section_z.is_some();
                    if ui.checkbox(&mut on, crate::i18n::tr("Cut view")).changed() {
                        self.section_z = if on { Some(top * 0.5) } else { None };
                    }
                    if let Some(z) = &mut self.section_z {
                        *z = z.clamp(0.0, top);
                        ui.add(egui::Slider::new(z, 0.0..=top).show_value(false));
                    }
                });
            });
        }
    }

    fn view_buttons(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let at = Rect::from_min_size(Pos2::new(rect.right() - 264.0, rect.top() + 8.0), Vec2::new(254.0, 34.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(at), |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if icon_button(ui, Icon::Home, false, self.accent(), &self.keys.caption("Home view", Command::HomeView)).clicked() {
                    self.frame_all();
                }
                for (name, yaw, pitch) in [("Top", 0.0f32, 1.5697963f32), ("Right", 1.5707964, 0.0), ("Front", 0.0, 0.0)] {
                    let b = egui::Button::new(egui::RichText::new(crate::i18n::tr(name)).small().color(CANVAS_DIM)).fill(Color32::from_rgba_unmultiplied(26, 29, 36, 220));
                    if ui.add(b).clicked() {
                        self.camera.yaw = yaw;
                        self.camera.pitch = pitch;
                    }
                }
            });
        });
    }

    fn preview_overlay(&mut self, ui: &mut egui::Ui, rect: Rect, picture: Option<Rect>) {
        let accent = self.accent();
        let has = if self.resin() { self.resin_result.is_some() } else { self.fdm_result.is_some() };
        if !has {
            let painter = ui.painter_at(rect);
            painter.text(rect.center() - Vec2::new(0.0, 28.0), egui::Align2::CENTER_CENTER, "Nothing sliced yet", egui::FontId::proportional(18.0), CANVAS_TEXT);
            let b = Rect::from_center_size(rect.center() + Vec2::new(0.0, 6.0), Vec2::new(130.0, 32.0));
            let button = egui::Button::new(egui::RichText::new(crate::i18n::tr("Slice plate")).strong().color(Color32::WHITE)).fill(accent);
            if ui.put(b, button).clicked() {
                self.start_slice();
            }
            return;
        }
        if self.resin() {
            let res = self.resin_result.clone();
            if let (Some(res), Some(pic)) = (res, picture) {
                let n = res.layers.len();
                if n > 0 {
                    let slider = Rect::from_min_size(Pos2::new(pic.left() - 62.0, rect.top() + 46.0), Vec2::new(58.0, rect.height() - 60.0));
                    let mut high = self.resin_layer.min(n - 1);
                    let z = res.stats.get(high).map(|s| s.z).unwrap_or(0.0);
                    Self::layer_slider(ui, slider, n, &mut high, None, format!("{z:.2} mm"), accent);
                    // The floating parts that start on this layer, ringed in
                    // the 3D view too, where they sit on the model.
                    let painter = ui.painter_at(rect);
                    for e in res.island_entries.iter().filter(|e| e.layer == self.resin_layer) {
                        if let Some(p) = self.to_screen(rect, Vec3::new(e.x, e.y, e.z)) {
                            let color = match e.severity {
                                crate::resin::IslandSeverity::Critical => ui_red(),
                                crate::resin::IslandSeverity::Minor => ui_yellow(),
                                crate::resin::IslandSeverity::Speck => CANVAS_DIM,
                            };
                            painter.circle_stroke(p, 9.0, Stroke::new(2.0, color));
                            painter.circle_stroke(p, 10.5, Stroke::new(1.0, Color32::BLACK));
                            painter.circle_filled(p, 2.0, color);
                        }
                    }
                    self.resin_layer = high;
                }
            }
            return;
        }
        let Some(res) = self.fdm_result.clone() else { return };
        let n = res.layers.len();
        if n == 0 {
            return;
        }
        self.layer_high = self.layer_high.min(n - 1);
        self.layer_low = self.layer_low.min(self.layer_high);
        let slider = Rect::from_min_size(Pos2::new(rect.right() - 62.0, rect.top() + 46.0), Vec2::new(58.0, rect.height() - 100.0));
        let (mut high, mut low) = (self.layer_high, self.layer_low);
        let z = res.layers[high].z;
        let label = format!("{}\n{z:.2} mm", high + 1);
        Self::layer_slider(ui, slider, n, &mut high, Some(&mut low), label, accent);
        if high != self.layer_high {
            self.move_end = 1.0;
        }
        self.layer_high = high;
        self.layer_low = low;

        // Scrub through the moves of the top layer.
        let bar = Rect::from_min_size(Pos2::new(rect.left() + 14.0, rect.bottom() - 40.0), Vec2::new((rect.width() - 80.0).min(620.0), 30.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(bar), |ui| {
            egui::Frame::new()
                .fill(Color32::from_rgba_unmultiplied(26, 29, 36, 225))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(8, 3))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if ui.button(if self.playing { "Pause" } else { "Play" }).clicked() {
                            self.playing = !self.playing;
                            if self.playing && self.move_end >= 1.0 {
                                self.move_end = 0.0;
                            }
                        }
                        let w = ui.available_width() - 90.0;
                        ui.spacing_mut().slider_width = w.max(60.0);
                        ui.add(egui::Slider::new(&mut self.move_end, 0.0..=1.0).show_value(false));
                        let moves = res.layers[self.layer_high].seg_count;
                        ui.label(egui::RichText::new(format!("{} moves", (moves as f32 * self.move_end) as u32)).small().color(ui_dim()));
                    });
                });
        });
        if self.playing {
            self.move_end += ui.input(|i| i.stable_dt) * 0.2;
            if self.move_end >= 1.0 {
                self.move_end = 0.0;
                if self.layer_high + 1 < n {
                    self.layer_high += 1;
                } else {
                    self.playing = false;
                    self.move_end = 1.0;
                }
            }
            ui.ctx().request_repaint();
        }
    }

    fn build_draw_list(&self) -> DrawList {
        let (bx, by) = self.bed();
        let accent = self.accent();
        let round = !self.resin() && self.fdm_printer.round_bed;
        let height = self.build_height();
        let exclude = self.exclude_areas();
        let mut lines: Vec<LineVertex> = Vec::with_capacity(256);
        // Build volume outline.
        let wire = [90u8, 100, 118, 150];
        if round {
            let c = Vec3::new(bx * 0.5, by * 0.5, height);
            let mut last = c + Vec3::new(bx * 0.5, 0.0, 0.0);
            for i in 1..=96 {
                let a = i as f32 / 96.0 * std::f32::consts::TAU;
                let p = c + Vec3::new(a.cos() * bx * 0.5, a.sin() * by * 0.5, 0.0);
                push_line(&mut lines, last, p, wire);
                last = p;
            }
        } else {
            push_box(&mut lines, Vec3::ZERO, Vec3::new(bx, by, height), wire);
        }
        // No-go areas on the bed: a red outline with a cross.
        for a in &exclude {
            let (lo, hi) = (Vec3::new(a[0], a[1], 0.05), Vec3::new(a[0] + a[2], a[1] + a[3], 0.05));
            let red = [225u8, 70, 70, 220];
            push_box(&mut lines, lo, Vec3::new(hi.x, hi.y, 0.05), red);
            push_line(&mut lines, lo, hi, red);
            push_line(&mut lines, Vec3::new(lo.x, hi.y, 0.05), Vec3::new(hi.x, lo.y, 0.05), red);
        }
        let mut objects = Vec::new();
        // Spots painted on the models: position and size, see render::DrawList.
        let mut spots: Vec<[f32; 4]> = Vec::new();
        let preview = self.stage == Stage::Preview;
        let show_models = !preview || self.resin();
        let mut clip = None;
        let overhang_on = self.show_overhang && !preview;
        if show_models {
            for o in &self.plate().objects {
                if !o.visible {
                    continue;
                }
                let (a, b) = o.world_bounds();
                let inside = a.x >= -0.01 && a.y >= -0.01 && b.x <= bx + 0.01 && b.y <= by + 0.01 && b.z <= height + 0.01
                    && !crate::scene::hits_excluded(a, b, &exclude);
                let base = if self.resin() {
                    self.resin_mat.color
                } else {
                    let slot = o.extruder.min(self.filaments.len().saturating_sub(1));
                    self.filaments.get(slot).map(|f| f.color).unwrap_or([200, 200, 200])
                };
                let mut color = [base[0] as f32 / 255.0, base[1] as f32 / 255.0, base[2] as f32 / 255.0, 1.0];
                if !inside {
                    color = [0.82, 0.22, 0.2, 1.0];
                }
                let selected = !preview && self.selection.contains(&o.id);
                // In resin mode only the marks show (where supports may not go);
                // filament colours belong to filament printing.
                let resin_marks = self.resin() && o.paint_values.iter().any(|v| *v > crate::paint::MARK_BASE);
                if (!self.resin() && !o.paint_values.is_empty()) || resin_marks {
                    // Painted: one piece of the model for each filament.
                    for v in &o.paint_values {
                        let mut c = color;
                        if self.resin() && *v <= crate::paint::MARK_BASE {
                            // The model's own colour.
                        } else if let Some(m) = crate::mixing::mix_index(*v).and_then(|k| self.mixes.get(k)).filter(|_| inside) {
                            let rgb = self.mix_colour(m);
                            c = [rgb[0] as f32 / 255.0, rgb[1] as f32 / 255.0, rgb[2] as f32 / 255.0, 1.0];
                        } else if crate::mixing::mix_index(*v).is_some() {
                            // A mix that was removed shows the model's own colour.
                        } else if *v > crate::paint::MARK_BASE {
                            let m = super::mark_colour(*v - crate::paint::MARK_BASE);
                            c = [m[0] as f32 / 255.0, m[1] as f32 / 255.0, m[2] as f32 / 255.0, 1.0];
                        } else if *v > 0 && inside {
                            let slot = (*v as usize - 1).min(self.filaments.len().saturating_sub(1));
                            if let Some(f) = self.filaments.get(slot) {
                                c = [f.color[0] as f32 / 255.0, f.color[1] as f32 / 255.0, f.color[2] as f32 / 255.0, 1.0];
                            }
                        }
                        objects.push(DrawObject {
                            mesh_id: paint_piece_id(o.paint_id, *v),
                            model: o.matrix(),
                            color: c,
                            selected,
                            overhang: overhang_on,
                            ghost: false,
                            mark: false,
                            spots: true,
                        });
                    }
                } else {
                    objects.push(DrawObject {
                        mesh_id: o.mesh_id,
                        model: o.matrix(),
                        color,
                        selected,
                        overhang: overhang_on,
                        ghost: false,
                        mark: false,
                        spots: true,
                    });
                }
                if let Some(c) = &o.cavity {
                    if (o.cavity_scale - o.scale).length() < 1e-3 && !c.is_empty() {
                        let rest = Mat4::from_translation(o.pos) * Mat4::from_quat(o.rot) * Mat4::from_translation(-o.pivot * o.scale);
                        objects.push(DrawObject {
                            mesh_id: o.cavity_id,
                            model: rest,
                            color,
                            selected: false,
                            overhang: false,
                            ghost: false,
                            mark: false,
                            spots: false,
                        });
                    }
                }
                if self.resin() {
                    // Drain holes as dark shafts, so they show on the model and,
                    // in the preview, in the cut at the current layer.
                    for h in o.hole_shafts() {
                        let depth = h.depth;
                        if h.flare > 0.0 {
                            // A funnel's mouth: a 45 degree cone, as wide as the opening at the surface.
                            let r = h.r_across + h.flare;
                            objects.push(DrawObject {
                                mesh_id: FUNNEL_MESH,
                                model: Mat4::from_cols((h.across * r).extend(0.0), (h.along * r).extend(0.0), (h.normal * r).extend(0.0), (h.at - h.normal * (r - 0.05)).extend(1.0)),
                                color: [0.07, 0.07, 0.09, 1.0],
                                selected: false,
                                overhang: false,
                                ghost: false,
                                mark: false,
                                spots: false,
                            });
                        }
                        objects.push(DrawObject {
                            mesh_id: HOLE_MESH,
                            model: Mat4::from_cols((h.across * h.r_across).extend(0.0), (h.along * h.r_along).extend(0.0), (h.normal * (depth + 0.05)).extend(0.0), (h.at - h.normal * depth).extend(1.0)),
                            color: [0.07, 0.07, 0.09, 1.0],
                            selected: false,
                            overhang: false,
                            ghost: false,
                            mark: false,
                            spots: false,
                        });
                    }
                    // Spots that need holding but where no support could be
                    // built, nor one placed near enough to hold them, are
                    // painted bright red on the model's surface, so the curve
                    // underneath stays visible.
                    let cache = self.supports.get(&o.id);
                    for p in cache.map(|s| s.unreachable_at.as_slice()).unwrap_or(&[]) {
                        spots.push(p.extend(1.2).to_array());
                    }
                    if let Some(s) = self.supports.get(&o.id) {
                        let color = [0.56, 0.62, 0.70, 1.0];
                        // Seen from below the plate the raft and the forest of
                        // pillars would hide the model's underside, which is
                        // where supports go: the pillars are left out, the raft
                        // turns almost clear, and each tip shows as a small dot
                        // where it touches the model. The model stays solid, so
                        // a dot behind it stays hidden.
                        let below = self.camera.eye().z < 0.0;
                        if !below {
                            objects.push(DrawObject { mesh_id: s.mesh_id, model: Mat4::IDENTITY, color, selected: false, overhang: false, ghost: false, mark: false, spots: false });
                        }
                        if s.raft_start < s.mesh.t.len() {
                            objects.push(DrawObject {
                                mesh_id: s.raft_id,
                                model: Mat4::IDENTITY,
                                color: if below { [color[0], color[1], color[2], 0.10] } else { color },
                                selected: false,
                                overhang: false,
                                ghost: below,
                                mark: false,
                                spots: false,
                            });
                        }
                        if below {
                            for t in o.world_points().iter().filter(|t| !s.failed_at.iter().any(|m| m.distance(t.pos) < 1e-3)) {
                                objects.push(DrawObject {
                                    mesh_id: ISLAND_MESH,
                                    model: Mat4::from_scale_rotation_translation(Vec3::splat(0.3), glam::Quat::IDENTITY, t.pos),
                                    color: [0.62, 0.78, 0.95, 1.0],
                                    selected: false,
                                    overhang: false,
                                    ghost: false,
                                    mark: false,
                                    spots: false,
                                });
                            }
                        }
                    }
                }
                if selected && !preview {
                    push_box(&mut lines, a, b, [accent.r(), accent.g(), accent.b(), 170]);
                }
            }
        }
        if !preview && self.resin() && self.tool == Tool::SupportPoint && self.show_islands {
            // Each island that still needs a support has a cap around its
            // start, see-through and in one flat colour so it stands out in the
            // part's shadow too: red when it needs one, orange when small. The
            // overhang colours stay as they are. The one the navigator shows is
            // more solid.
            use crate::resin::IslandSeverity;
            for r in self.open_islands() {
                let c = match r.spot.severity() {
                    IslandSeverity::Critical => MARK_RED,
                    IslandSeverity::Minor => MARK_ORANGE,
                    IslandSeverity::Speck => CANVAS_DIM,
                };
                let shown = self.island_pick.is_some_and(|(id, rel)| id == r.id && rel.distance(r.rel) < 0.01);
                let color = [c.r() as f32 / 255.0, c.g() as f32 / 255.0, c.b() as f32 / 255.0, if shown { MARK_ALPHA_SHOWN } else { MARK_ALPHA }];
                objects.push(DrawObject { mesh_id: r.mesh, model: Mat4::from_translation(r.shift), color, selected: false, overhang: false, ghost: true, mark: true, spots: false });
            }
        }
        if !preview {
            self.plugin_draw(&mut objects, &mut lines);
            if let Some(z) = self.section_z.filter(|_| self.resin()) {
                clip = Some(z);
            }
            if self.tool == Tool::Cut {
                let bounds = self
                    .plate()
                    .objects
                    .iter()
                    .filter(|o| self.selection.contains(&o.id))
                    .map(|o| o.world_bounds())
                    .reduce(|x, y| (x.0.min(y.0), x.1.max(y.1)));
                if let Some((a, b)) = bounds {
                    let pad = 4.0;
                    let (a, b) = (a - Vec3::splat(pad), b + Vec3::splat(pad));
                    let k = self.cut_axis.min(2);
                    // The two other axes span the plane.
                    let (u, v) = ((k + 1) % 3, (k + 2) % 3);
                    let corner = |i: usize, j: usize| {
                        let mut p = Vec3::ZERO;
                        p[k] = self.cut_at;
                        p[u] = if i == 0 { a[u] } else { b[u] };
                        p[v] = if j == 0 { a[v] } else { b[v] };
                        p
                    };
                    let corners = [corner(0, 0), corner(1, 0), corner(1, 1), corner(0, 1)];
                    let c = [240u8, 200, 90, 230];
                    for i in 0..4 {
                        push_line(&mut lines, corners[i], corners[(i + 1) % 4], c);
                    }
                    push_line(&mut lines, corners[0], corners[2], [240, 200, 90, 90]);
                    push_line(&mut lines, corners[1], corners[3], [240, 200, 90, 90]);
                }
            }
        } else if self.resin() {
            if let Some(res) = &self.resin_result {
                if let Some(s) = res.stats.get(self.resin_layer) {
                    clip = Some(s.z);
                }
            }
        }
        // Small origin marker on the plate.
        let mark = 12.0f32.min(bx * 0.1);
        push_line(&mut lines, Vec3::ZERO, Vec3::X * mark, [232, 84, 76, 255]);
        push_line(&mut lines, Vec3::ZERO, Vec3::Y * mark, [94, 196, 120, 255]);
        push_line(&mut lines, Vec3::ZERO, Vec3::Z * mark, [90, 140, 240, 255]);

        DrawList {
            camera: self.camera,
            clip_z: clip,
            overhang_cos: self.overhang_cos(),
            bed: [bx, by],
            round_bed: round,
            accent: [accent.r() as f32 / 255.0, accent.g() as f32 / 255.0, accent.b() as f32 / 255.0],
            objects,
            lines,
            show_bed: true,
            toolpath: if preview && !self.resin() { self.toolpath_range() } else { None },
            feature_mask: self.feature_mask(),
            spots: {
                spots.truncate(crate::render::MAX_SPOTS);
                spots
            },
        }
    }

    fn overhang_cos(&self) -> f32 {
        let angle = if self.resin() { self.resin_process.support_angle } else { self.fdm_process.support_angle };
        angle.to_radians().cos()
    }

    fn upload_meshes(&mut self, list: &DrawList) {
        let plugin_meshes: Vec<(u64, std::sync::Arc<crate::mesh::Mesh>)> = list.objects.iter().filter_map(|d| self.plugin_mesh(d.mesh_id).map(|m| (d.mesh_id, m))).collect();
        let Some(vp) = &mut self.viewport else { return };
        for d in &list.objects {
            if vp.has_mesh(d.mesh_id) {
                continue;
            }
            let plate = &self.plates[self.active];
            if d.mesh_id == HOLE_MESH {
                // One cylinder, 1 mm wide and 1 mm long, placed and sized for each hole.
                vp.upload_mesh(HOLE_MESH, &crate::mesh::make_frustum(Vec3::ZERO, Vec3::Z, 1.0, 1.0, 24));
                continue;
            }
            if let Some((c, k)) = self.islands.values().find_map(|c| c.mesh_ids.iter().position(|m| *m == d.mesh_id).map(|k| (c, k))) {
                // The cap around an island's start, as loose triangles.
                let surface = &c.spots[k].surface;
                let mesh = Mesh { v: surface.iter().flatten().copied().collect(), t: (0..surface.len() as u32).map(|i| [i * 3, i * 3 + 1, i * 3 + 2]).collect(), ..Default::default() };
                vp.upload_mesh(d.mesh_id, &mesh);
                continue;
            }
            if d.mesh_id == ISLAND_MESH {
                vp.upload_mesh(ISLAND_MESH, &crate::mesh::make_sphere(Vec3::ZERO, 1.0, 16, 8));
                continue;
            }
            if d.mesh_id == FUNNEL_MESH {
                // A cone from a point up to 1 mm wide over 1 mm, for the mouth of a funnel hole.
                vp.upload_mesh(FUNNEL_MESH, &crate::mesh::make_frustum(Vec3::ZERO, Vec3::Z, 0.0, 1.0, 24));
                continue;
            }
            if d.mesh_id & PAINT_TAG != 0 {
                // A painted piece: cut the model by paint and upload every piece.
                let pid = (d.mesh_id >> 8) & ((1u64 << 54) - 1);
                if let Some(o) = plate.objects.iter().find(|o| o.paint_id == pid) {
                    if let Some(paint) = o.display_paint() {
                        for (v, m) in crate::paint::split_by_paint(&o.mesh, &paint) {
                            vp.upload_mesh(paint_piece_id(pid, v), &m);
                        }
                    }
                }
                continue;
            }
            let mesh = plate
                .objects
                .iter()
                .find_map(|o| {
                    if o.mesh_id == d.mesh_id {
                        Some(o.mesh.clone())
                    } else if o.cavity_id == d.mesh_id {
                        o.cavity.clone()
                    } else {
                        None
                    }
                });
            if let Some(m) = mesh {
                vp.upload_mesh(d.mesh_id, &m);
            } else if let Some((_, m)) = plugin_meshes.iter().find(|(id, _)| *id == d.mesh_id) {
                vp.upload_mesh(d.mesh_id, m);
            } else if let Some(c) = self.supports.values().find(|c| c.mesh_id == d.mesh_id || c.raft_id == d.mesh_id) {
                // Supports and their raft are drawn as two pieces of one mesh.
                let (body, raft) = crate::resin::supports::split_raft(&c.mesh, c.raft_start);
                vp.upload_mesh(c.mesh_id, &body);
                vp.upload_mesh(c.raft_id, &raft);
            }
        }
    }
}

/// Painted models are drawn as one piece per filament. Their ids carry a tag
/// bit so they can't be mistaken for ordinary model ids.
const PAINT_TAG: u64 = 1 << 62;

/// The one cylinder every drain hole is drawn with. Its id has a tag bit of its own,
/// so it can't be mistaken for a model or a painted piece.
const HOLE_MESH: u64 = 1 << 61;

/// The one ball every support tip seen from below the plate is drawn with, tagged like `HOLE_MESH`.
const ISLAND_MESH: u64 = 1 << 60;

/// The caps around islands: stronger than the panel's colours, to stand out on a model of any colour.
const MARK_RED: Color32 = Color32::from_rgb(255, 48, 36);
const MARK_ORANGE: Color32 = Color32::from_rgb(255, 150, 0);
/// How solid the caps around islands are, and the one the navigator shows.
const MARK_ALPHA: f32 = 0.45;
const MARK_ALPHA_SHOWN: f32 = 0.6;
/// Island colours in the support tool's panel, the same as the floating-parts list in a dark theme.
const ISLAND_RED: Color32 = Color32::from_rgb(232, 84, 76);
const ISLAND_YELLOW: Color32 = Color32::from_rgb(232, 186, 74);

/// The one cone every funnel hole's mouth is drawn with, tagged like `HOLE_MESH`.
const FUNNEL_MESH: u64 = 1 << 59;

fn paint_piece_id(paint_id: u64, value: u8) -> u64 {
    PAINT_TAG | (paint_id << 8) | value as u64
}

impl App {
    /// The floating panel with the painting controls.
    /// The support tool's panel: everything about supports in one place.
    /// Strength and the two buttons repeat the Supports card; the island rows
    /// only exist here, while placing supports.
    fn support_panel(&mut self, ui: &mut egui::Ui, rect: Rect) {
        use crate::resin::IslandSeverity;
        let ctx = ui.ctx().clone();
        let area = Rect::from_min_size(rect.left_top() + Vec2::new(60.0, 10.0), Vec2::new(340.0, 300.0));
        let rows = if self.show_islands { self.open_islands() } else { Vec::new() };
        let here = self.island_index(&rows);
        let looking = !self.island_jobs.is_empty();
        let mut go = None;
        let mut add: Option<Vec<super::actions::IslandRow>> = None;
        let mut ignore = None;
        ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
            egui::Frame::new()
                .fill(Color32::from_rgba_unmultiplied(26, 29, 36, 240))
                .corner_radius(8.0)
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.visuals_mut().override_text_color = Some(CANVAS_TEXT);
                    match self.selected().cloned() {
                        Some(o) => self.support_basics(ui, &o, CANVAS_DIM),
                        None => {
                            ui.label(egui::RichText::new(crate::i18n::tr("Select a model to add supports automatically.")).small().color(CANVAS_DIM));
                        }
                    }
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.show_overhang, crate::i18n::tr("Overhangs")).on_hover_text(crate::i18n::tr("Surfaces that need supports turn orange, deepening to red where they face straight down."));
                        ui.checkbox(&mut self.show_islands, crate::i18n::tr("Islands")).on_hover_text(crate::i18n::tr("Parts that start in mid-air get a red cap around their start, or an orange one when they are small. The cap goes away once a support holds the part."));
                    });
                    if self.show_islands {
                        ui.separator();
                        let critical = rows.iter().any(|r| r.spot.severity() == IslandSeverity::Critical);
                        let (text, color) = match rows.len() {
                            0 if looking => (crate::i18n::tr("Looking for islands…").to_string(), CANVAS_DIM),
                            0 => (crate::i18n::tr("No islands need support").to_string(), CANVAS_DIM),
                            1 => (crate::i18n::tr("1 island needs support").to_string(), if critical { ISLAND_RED } else { ISLAND_YELLOW }),
                            n => (crate::i18n::tr("{n} islands need support").replace("{n}", &n.to_string()), if critical { ISLAND_RED } else { ISLAND_YELLOW }),
                        };
                        ui.label(egui::RichText::new(text).color(color).strong());
                        if !rows.is_empty() {
                            // By height, the way it prints; the same buttons as the floating-parts list after slicing.
                            ui.horizontal(|ui| {
                                let prev = match here {
                                    Some(k) => k.checked_sub(1),
                                    None => Some(rows.len() - 1),
                                };
                                let next = match here {
                                    Some(k) => Some(k + 1).filter(|n| *n < rows.len()),
                                    None => Some(0),
                                };
                                if ui.add_enabled(prev.is_some(), egui::Button::new(crate::i18n::tr("← Previous"))).clicked() {
                                    go = prev;
                                }
                                let at = here.map(|k| (k + 1).to_string()).unwrap_or_else(|| "–".into());
                                ui.label(format!("{at} / {}", rows.len()));
                                if ui.add_enabled(next.is_some(), egui::Button::new(crate::i18n::tr("Next →"))).clicked() {
                                    go = next;
                                }
                            });
                            if let Some(r) = here.and_then(|k| rows.get(k)) {
                                let color = if r.spot.severity() == IslandSeverity::Critical { ISLAND_RED } else if r.spot.severity() == IslandSeverity::Minor { ISLAND_YELLOW } else { CANVAS_DIM };
                                let text = crate::i18n::tr("Height {z} mm · {area} mm²").replace("{z}", &format!("{:.1}", r.spot.low.z)).replace("{area}", &format!("{:.2}", r.spot.size_mm2));
                                ui.label(egui::RichText::new(text).color(color));
                            }
                            ui.horizontal_wrapped(|ui| {
                                let one = here.and_then(|k| rows.get(k)).cloned();
                                if ui.add_enabled(one.is_some(), egui::Button::new(crate::i18n::tr("Add support"))).on_hover_text(crate::i18n::tr("A support at this island's lowest point, with the usual ring around it")).clicked() {
                                    add = one.clone().map(|r| vec![r]);
                                }
                                if ui.button(crate::i18n::tr("Support all")).on_hover_text(crate::i18n::tr("A support with its ring under every island in the list")).clicked() {
                                    add = Some(rows.clone());
                                }
                                if ui.add_enabled(one.is_some(), egui::Button::new(crate::i18n::tr("Ignore"))).on_hover_text(crate::i18n::tr("Leave this island out of the list until you close the support tool")).clicked() {
                                    ignore = one;
                                }
                            });
                        }
                        ui.checkbox(&mut self.show_specks, crate::i18n::tr("Show specks")).on_hover_text(crate::i18n::tr("Also list islands smaller than 0.15 mm². Often just the tip of a support; resin may hold them."));
                    }
                    ui.separator();
                    self.kind_row(ui);
                    ui.label(egui::RichText::new(crate::i18n::tr(self.join_hint())).small().color(CANVAS_DIM));
                    if self.support_kind == super::joins::SupportKind::Support && self.join_from.is_none() {
                        ui.label(egui::RichText::new(crate::i18n::tr("Alt-click two ends: branch, bridge or brace · Ctrl-click a support: kickstand")).small().color(CANVAS_DIM));
                    }
                });
        });
        if let Some(k) = go {
            self.go_to_island(&rows, k);
        }
        if let Some(r) = ignore {
            self.island_ignored.push((r.id, r.rel));
        }
        if let Some(list) = add {
            let n = self.support_islands(&list);
            if list.len() > 1 {
                let text = crate::i18n::tr("Held {n} islands with {tips} supports.").replace("{n}", &list.len().to_string()).replace("{tips}", &n.to_string());
                self.toast(&ctx, ToastKind::Good, text);
            }
        }
    }

    fn paint_panel(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let area = Rect::from_min_size(rect.left_top() + Vec2::new(60.0, 10.0), Vec2::new(330.0, 215.0));
        let mut paint_all = false;
        let mut clear = false;
        ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
            egui::Frame::new()
                .fill(Color32::from_rgba_unmultiplied(26, 29, 36, 240))
                .corner_radius(8.0)
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.visuals_mut().override_text_color = Some(CANVAS_TEXT);
                    ui.horizontal(|ui| {
                        for (m, label) in [(PaintMode::Brush, "Brush"), (PaintMode::Fill, "Fill"), (PaintMode::Erase, "Erase")] {
                            ui.selectable_value(&mut self.paint_mode, m, crate::i18n::tr(label));
                        }
                    });
                    // Resin supports only know the blocker.
                    if self.resin() {
                        self.paint_kind = super::PaintKind::SupportBlocker;
                    }
                    let kinds: &[super::PaintKind] = if self.resin() { &[super::PaintKind::SupportBlocker] } else { &super::PaintKind::ALL };
                    ui.horizontal_wrapped(|ui| {
                        for &k in kinds {
                            let name = crate::i18n::tr(k.label());
                            if ui.selectable_label(self.paint_kind == k, name).clicked() {
                                self.paint_kind = k;
                            }
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        for (i, f) in self.filaments.iter().enumerate().filter(|_| self.paint_kind == super::PaintKind::Filament) {
                            let (r, resp) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
                            let c = Color32::from_rgb(f.color[0], f.color[1], f.color[2]);
                            ui.painter().rect_filled(r, 5.0, c);
                            let on = self.paint_slot == i && self.paint_mix.is_none() && self.paint_mode != PaintMode::Erase;
                            let ink = if f.color.iter().map(|v| *v as u32).sum::<u32>() > 380 { Color32::BLACK } else { Color32::WHITE };
                            ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, format!("{}", i + 1), egui::FontId::proportional(13.0), ink);
                            if on {
                                ui.painter().rect_stroke(r.expand(2.0), 6.0, Stroke::new(2.0, Color32::WHITE), StrokeKind::Outside);
                            }
                            if resp.on_hover_text(&f.name).clicked() {
                                self.paint_slot = i;
                                self.paint_mix = None;
                                if self.paint_mode == PaintMode::Erase {
                                    self.paint_mode = PaintMode::Brush;
                                }
                            }
                        }
                    });
                    if self.paint_kind == super::PaintKind::Filament && !self.mixes.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            for (k, m) in self.mixes.iter().enumerate() {
                                let col = self.mix_colour(m);
                                let (r, resp) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
                                // Two stripes: the mix is made of alternating layers.
                                ui.painter().rect_filled(r, 5.0, Color32::from_rgb(col[0], col[1], col[2]));
                                let on = self.paint_mix == Some(k) && self.paint_mode != PaintMode::Erase;
                                if on {
                                    ui.painter().rect_stroke(r.expand(2.0), 6.0, Stroke::new(2.0, Color32::WHITE), StrokeKind::Outside);
                                }
                                let ink = if col.iter().map(|v| *v as u32).sum::<u32>() > 380 { Color32::BLACK } else { Color32::WHITE };
                                ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "≈", egui::FontId::proportional(15.0), ink);
                                if resp.on_hover_text(format!("{} {}", m.name, m.text())).clicked() {
                                    self.paint_mix = Some(k);
                                    if self.paint_mode == PaintMode::Erase {
                                        self.paint_mode = PaintMode::Brush;
                                    }
                                }
                            }
                        });
                    }
                    if self.paint_mode == PaintMode::Fill {
                        ui.horizontal(|ui| {
                            ui.label(crate::i18n::tr("Stop at creases over"));
                            ui.add(egui::Slider::new(&mut self.paint_angle, 1.0..=90.0).suffix(" °").max_decimals(0));
                        });
                    } else {
                        ui.horizontal(|ui| {
                            ui.label(crate::i18n::tr("Brush size"));
                            ui.add(egui::Slider::new(&mut self.paint_radius, 0.5..=30.0).suffix(" mm").max_decimals(1));
                        });
                    }
                    let filament_kind = self.paint_kind == super::PaintKind::Filament;
                    if let Some(o) = self.selected_mut().filter(|_| filament_kind) {
                        ui.horizontal(|ui| {
                            ui.label(crate::i18n::tr("Colour reaches in"));
                            ui.add(egui::Slider::new(&mut o.paint_depth, 0.4..=20.0).suffix(" mm").max_decimals(1));
                        });
                    }
                    ui.horizontal(|ui| {
                        if ui.button(crate::i18n::tr("Paint everything")).clicked() {
                            paint_all = true;
                        }
                        if ui.button(crate::i18n::tr("Clear paint")).clicked() {
                            clear = true;
                        }
                    });
                });
        });
        if paint_all || clear {
            self.push_undo();
            let value = self.paint_value().max(1);
            let channel = self.paint_kind.channel();
            let erase = self.paint_mode == PaintMode::Erase;
            let slot_value = if erase { u8::from(channel == crate::scene::Channel::Filament) } else { value };
            if let Some(o) = self.selected_mut() {
                if clear {
                    o.clear_paint(channel);
                } else {
                    o.paint_at(Vec3::ZERO, 0, PaintOp::All { value: slot_value }, channel);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    /// A window without a screen, a 1000 by 800 view, and a 20 mm block in the
    /// middle of the plate, selected.
    fn block() -> (App, Rect, u64) {
        let ctx = egui::Context::default();
        let mut app = App::build(&ctx, None, crate::app::StartOptions { empty: true, no_session: true, ..Default::default() });
        let mut o = PlateObject::new("block", crate::mesh::make_box(Vec3::splat(20.0)));
        let (bx, by) = app.bed();
        o.pos = Vec3::new(bx * 0.5, by * 0.5, 0.0);
        o.drop_to_plate(0.0);
        let id = o.id;
        app.plate_mut().objects.push(o);
        app.selection = vec![id];
        (app, Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 800.0)), id)
    }

    #[test]
    fn a_press_just_beside_a_model_still_takes_hold_of_it() {
        let (app, rect, id) = block();
        let (a, b) = app.plate().objects[0].world_bounds();
        // The middle of the block's left side, on screen, and a point a few pixels beyond it.
        let mid = (a + b) * 0.5;
        let edge = app.to_screen(rect, Vec3::new(a.x, mid.y, mid.z)).unwrap();
        let inside = app.to_screen(rect, mid).unwrap();
        let out = (edge - inside).normalized();
        let mut p = edge;
        while app.pick_at(rect, p).is_some() {
            p += out;
        }
        let beside = p + out * 3.0;
        assert!(app.pick_at(rect, beside).is_none());
        assert_eq!(app.pick_near(rect, beside).map(|h| h.0), Some(id));
        // Far from it, nothing is taken.
        assert!(app.pick_near(rect, p + out * (GRAB_PX + 4.0)).is_none());
    }

    #[test]
    fn a_speck_is_found_from_every_side() {
        let (mut app, rect, _) = block();
        // A speck, a pixel or two wide on screen, in place of the block.
        let mut o = PlateObject::new("speck", crate::mesh::make_box(Vec3::splat(0.6)));
        o.pos = app.plate().objects[0].pos;
        let id = o.id;
        app.plate_mut().objects = vec![o];
        let (a, b) = app.plate().objects[0].world_bounds();
        let at = app.to_screen(rect, (a + b) * 0.5).unwrap();
        assert_eq!(app.pick_at(rect, at).map(|h| h.0), Some(id));
        for k in 0..32 {
            let turn = k as f32 / 32.0 * std::f32::consts::TAU;
            let p = at + Vec2::new(turn.cos(), turn.sin()) * 6.0;
            assert_eq!(app.pick_near(rect, p).map(|h| h.0), Some(id), "direction {k}");
        }
    }

    #[test]
    fn of_two_models_the_nearer_one_is_taken() {
        let (mut app, rect, _) = block();
        // Two flat plates 4 mm apart, seen from above so the gap shows.
        app.camera.yaw = 0.0;
        app.camera.pitch = 1.5;
        let at = app.plate().objects[0].pos;
        let plates = [0.0, 24.0].map(|x| {
            let mut o = PlateObject::new("plate", crate::mesh::make_box(Vec3::new(20.0, 20.0, 1.0)));
            o.pos = at + Vec3::new(x, 0.0, 0.0);
            o
        });
        let (first, second) = (plates[0].id, plates[1].id);
        app.plate_mut().objects = plates.into();
        let (a, b) = app.plate().objects[0].world_bounds();
        let mid = (a + b) * 0.5;
        // Walk across the gap between the two on screen, and take the points that hit neither.
        let from = app.to_screen(rect, mid).unwrap();
        let to = app.to_screen(rect, mid + Vec3::new(24.0, 0.0, 0.0)).unwrap();
        let steps = ((to - from).length() * 4.0) as usize;
        let gap: Vec<Pos2> = (0..=steps).map(|i| from + (to - from) * (i as f32 / steps as f32)).filter(|p| app.pick_at(rect, *p).is_none()).collect();
        assert!(gap.len() > 8, "a gap shows between the two: {}", gap.len());
        assert_eq!(app.pick_near(rect, gap[1]).map(|h| h.0), Some(first));
        assert_eq!(app.pick_near(rect, gap[gap.len() - 2]).map(|h| h.0), Some(second));
    }

    #[test]
    fn a_model_grabbed_from_beside_it_does_not_jump() {
        let (mut app, rect, _) = block();
        app.tool = Tool::Move;
        let (a, b) = app.plate().objects[0].world_bounds();
        let inside = app.to_screen(rect, (a + b) * 0.5).unwrap();
        // The first spot around the block that is just off it and away from the arrows.
        let press = (0..64)
            .filter_map(|k| {
                let turn = k as f32 / 64.0 * std::f32::consts::TAU;
                let out = Vec2::new(turn.cos(), turn.sin());
                let mut p = inside;
                while app.pick_at(rect, p).is_some() {
                    p += out;
                }
                let p = p + out * 4.0;
                (app.handle_at(rect, p).is_none() && app.pick_near(rect, p).is_some()).then_some(p)
            })
            .next()
            .unwrap();
        let before = app.plate().objects[0].pos;
        app.begin_drag(rect, press);
        let drag = app.drag.unwrap();
        assert!(matches!(drag, Drag::Plane { .. }));
        app.apply_drag(rect, drag, press, false);
        assert!((app.plate().objects[0].pos - before).length() < 1e-2, "{before} to {}", app.plate().objects[0].pos);
    }

    #[test]
    fn of_two_scale_knobs_the_nearer_one_is_taken() {
        let (mut app, rect, _) = block();
        app.tool = Tool::Scale;
        let center = app.selection_center().unwrap();
        // Turn the view until the X and Y knobs are close, with both in reach between them.
        app.camera.yaw = std::f32::consts::FRAC_PI_4;
        app.camera.pitch = 0.05;
        let end = |app: &App, axis: usize| app.to_screen(rect, center + Vec3::AXES[axis] * app.handle_len()).unwrap();
        let (x, y) = (end(&app, 0), end(&app, 1));
        for (near, far, axis) in [(x, y, 0), (y, x, 1)] {
            let p = near + (far - near) * 0.45;
            app.drag = None;
            assert!((p - far).length() < KNOB_GRAB_PX, "both are in reach");
            assert_eq!(app.knob_at(rect, p), Some(Some(axis)));
            app.begin_drag(rect, p);
            assert!(matches!(app.drag, Some(Drag::Size { axis: Some(k), .. }) if k == axis));
        }
    }

    #[test]
    fn a_press_near_a_rotation_ring_takes_the_ring() {
        let (mut app, rect, _) = block();
        app.tool = Tool::Rotate;
        let center = app.selection_center().unwrap();
        // A point on the Z ring, on screen, and one 10 pixels off it, away from the middle.
        let on = app.to_screen(rect, center + Vec3::new(1.0, 1.0, 0.0).normalize() * app.handle_len() * 1.05).unwrap();
        let cs = app.to_screen(rect, center).unwrap();
        let off = on + (on - cs).normalized() * 10.0;
        assert!(app.ring_distance(rect, center, 2, off) > 7.0, "out of reach before");
        assert_eq!(app.handle_at(rect, off), Some(2));
        assert_eq!(app.handle_at(rect, off + (on - cs).normalized() * 20.0), None);
    }
}
