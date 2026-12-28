//! The support tool's other kinds: branches, bridges, braces and kickstands placed by hand. Most
//! take two clicks; the first end waits in `App::join_from` until the second one is clicked.

use super::theme::ui_red;
use super::{App, Stage, Tool, ToastKind};
use crate::resin::links::{Rod, SupportLink};
use crate::scene::{pick_object, PlateObject};
use eframe::egui::{self, Color32, Pos2, Rect, Stroke};
use glam::Vec3;

/// What a click with the support tool places.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SupportKind {
    #[default]
    Support,
    Branch,
    Bridge,
    Brace,
    Kickstand,
}

impl SupportKind {
    const ALL: [SupportKind; 5] = [SupportKind::Support, SupportKind::Branch, SupportKind::Bridge, SupportKind::Brace, SupportKind::Kickstand];

    fn label(self) -> &'static str {
        match self {
            SupportKind::Support => crate::i18n::tr("Support"),
            SupportKind::Branch => crate::i18n::tr("Branch"),
            SupportKind::Bridge => crate::i18n::tr("Bridge"),
            SupportKind::Brace => crate::i18n::tr("Brace"),
            SupportKind::Kickstand => crate::i18n::tr("Kickstand"),
        }
    }

    fn tip(self) -> &'static str {
        match self {
            SupportKind::Support => crate::i18n::tr("A support from the model down to the plate"),
            SupportKind::Branch => crate::i18n::tr("A support that joins another one instead of standing on the plate"),
            SupportKind::Bridge => crate::i18n::tr("A rod from one part of the model to another, with a tip at both ends"),
            SupportKind::Brace => crate::i18n::tr("A rod between two supports, so they sway less"),
            SupportKind::Kickstand => crate::i18n::tr("A strut from a support down to the plate, on the side you click"),
        }
    }
}

/// One end of something that joins supports or parts of the model, in the model's own coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JoinEnd {
    Model { id: u64, at: Vec3, normal: Vec3 },
    Support { id: u64, at: Vec3 },
}

impl JoinEnd {
    fn id(&self) -> u64 {
        match self {
            JoinEnd::Model { id, .. } | JoinEnd::Support { id, .. } => *id,
        }
    }

    fn at(&self) -> Vec3 {
        match self {
            JoinEnd::Model { at, .. } | JoinEnd::Support { at, .. } => *at,
        }
    }
}

/// What a click may land on.
struct Takes {
    model: bool,
    support: Option<fn(&Rod) -> bool>,
}

impl App {
    /// The kind a click places now. Ctrl and Alt choose for one click; Alt goes by what is
    /// clicked, so it has no kind of its own.
    fn join_takes(&self, m: egui::Modifiers) -> Option<Takes> {
        let branches: fn(&Rod) -> bool = Rod::takes_branches;
        let braces: fn(&Rod) -> bool = Rod::takes_braces;
        if self.join_from.is_none() && m.command {
            return Some(Takes { model: false, support: Some(braces) });
        }
        if m.alt {
            return Some(Takes { model: true, support: Some(branches) });
        }
        Some(match (self.support_kind, &self.join_from) {
            (SupportKind::Support, None) => return None,
            // Begun with Alt: the second click may come without it.
            (SupportKind::Support, Some(_)) => Takes { model: true, support: Some(branches) },
            (SupportKind::Branch, None) | (SupportKind::Bridge, _) => Takes { model: true, support: None },
            (SupportKind::Branch, Some(JoinEnd::Model { .. })) => Takes { model: false, support: Some(branches) },
            (SupportKind::Branch, Some(JoinEnd::Support { .. })) => Takes { model: true, support: None },
            (SupportKind::Brace | SupportKind::Kickstand, _) => Takes { model: false, support: Some(braces) },
        })
    }

    /// The model or support under the pointer, whichever is in front, as far as `takes` allows.
    fn join_end_at(&self, rect: Rect, p: Pos2, takes: &Takes) -> Option<JoinEnd> {
        let (eye, dir) = self.ray_at(rect, p);
        let dir = dir.normalize_or_zero();
        let mut best: Option<(f32, JoinEnd)> = None;
        for o in self.plate().objects.iter().filter(|o| o.visible) {
            let inv = o.matrix().inverse();
            let mut offer = |t: f32, end: JoinEnd| {
                if best.is_none_or(|b| t < b.0) {
                    best = Some((t, end));
                }
            };
            // The model counts even when it can't be the end: it hides what is behind it.
            if let Some((t, hit, n, _)) = pick_object(o, eye, dir) {
                offer(t, JoinEnd::Model { id: o.id, at: inv.transform_point3(hit), normal: o.matrix().transpose().transform_vector3(n).normalize_or_zero() });
            }
            let Some(fits) = takes.support else { continue };
            for (t, spot, _) in self.rods_under(rect, o, eye, dir, fits) {
                offer(t, JoinEnd::Support { id: o.id, at: inv.transform_point3(spot) });
            }
        }
        best.map(|b| b.1).filter(|e| takes.model || matches!(e, JoinEnd::Support { .. }))
    }

    /// The pieces of a model's supports under the pointer, or within a few pixels of it.
    fn rods_under(&self, rect: Rect, o: &PlateObject, eye: Vec3, dir: Vec3, fits: impl Fn(&Rod) -> bool) -> Vec<(f32, Vec3, Option<usize>)> {
        // Seen from below the plate the pillars are hidden.
        if eye.z < 0.0 {
            return Vec::new();
        }
        let slack = 3.0 * self.camera.dist * 2.0 * 16f32.to_radians().tan() / rect.height().max(1.0);
        let Some(c) = self.supports.get(&o.id) else { return Vec::new() };
        c.rods.iter().filter(|r| fits(r)).filter_map(|r| r.hit(eye, dir, slack).map(|(t, spot)| (t, spot, r.link))).collect()
    }

    /// Follow the pointer while the tool places something else than a plain support. Returns
    /// whether it does.
    pub(super) fn hover_join(&mut self, rect: Rect, p: Option<Pos2>, m: egui::Modifiers) -> bool {
        self.join_hover = None;
        let Some(takes) = self.join_takes(m).filter(|_| !m.shift) else { return false };
        self.join_hover = p.and_then(|p| self.join_end_at(rect, p, &takes));
        true
    }

    /// A click with the support tool. Returns whether it belonged to one of the joining kinds.
    pub(super) fn click_join(&mut self, ctx: &egui::Context, rect: Rect, p: Pos2, m: egui::Modifiers) -> bool {
        let Some(takes) = self.join_takes(m) else { return false };
        let Some(end) = self.join_end_at(rect, p, &takes) else { return true };
        let prop = self.join_from.is_none() && (m.command || (self.support_kind == SupportKind::Kickstand && !m.alt));
        match self.join_from {
            None if prop => self.add_link(ctx, end.id(), SupportLink::Kickstand { at: end.at().to_array() }),
            None => self.join_from = Some(end),
            Some(from) => self.join(ctx, from, end),
        }
        true
    }

    /// Place what joins these two ends: a branch between model and support, a bridge between two
    /// spots on the model, a brace between two supports.
    pub(super) fn join(&mut self, ctx: &egui::Context, from: JoinEnd, to: JoinEnd) {
        if from.id() != to.id() {
            self.toast(ctx, ToastKind::Info, crate::i18n::tr("Both ends have to be on the same model."));
            return;
        }
        self.join_from = None;
        let id = from.id();
        match (from, to) {
            (JoinEnd::Model { at, normal, .. }, JoinEnd::Support { at: spot, .. }) | (JoinEnd::Support { at: spot, .. }, JoinEnd::Model { at, normal, .. }) => self.add_branch(ctx, id, at, normal, spot),
            (JoinEnd::Model { at: a, normal: na, .. }, JoinEnd::Model { at: b, normal: nb, .. }) => {
                self.add_link(ctx, id, SupportLink::Bridge { from: a.to_array(), from_normal: na.to_array(), to: b.to_array(), to_normal: nb.to_array() });
            }
            (JoinEnd::Support { at: a, .. }, JoinEnd::Support { at: b, .. }) => self.add_link(ctx, id, SupportLink::Brace { from: a.to_array(), to: b.to_array() }),
        }
    }

    fn add_branch(&mut self, ctx: &egui::Context, id: u64, at: Vec3, normal: Vec3, spot: Vec3) {
        self.push_undo();
        self.selection = vec![id];
        let Some(o) = self.plate_mut().objects.iter_mut().find(|o| o.id == id) else { return };
        o.support_points.push(crate::resin::supports::SupportPoint { pos: at.to_array(), normal: normal.to_array(), manual: true, critical: true, size: None, tooth: false, attach: Some(spot.to_array()) });
        let world = o.matrix().transform_point3(at);
        self.refresh_supports();
        if self.supports.get(&id).is_some_and(|c| c.apart.iter().any(|p| p.distance(world) < 1e-3)) {
            self.toast(ctx, ToastKind::Info, crate::i18n::tr("No clear way to that support, so this one stands on its own."));
        }
    }

    /// Add a bridge, brace or kickstand, unless there is no clear way for it.
    fn add_link(&mut self, ctx: &egui::Context, id: u64, link: SupportLink) {
        // Try it first, so one that can't be built leaves no step to undo.
        let Some(o) = self.plate_mut().objects.iter_mut().find(|o| o.id == id) else { return };
        o.support_links.push(link);
        let k = o.support_links.len() - 1;
        self.refresh_supports();
        let built = self.supports.get(&id).is_some_and(|c| !c.loose.contains(&k));
        if let Some(o) = self.plate_mut().objects.iter_mut().find(|o| o.id == id) {
            o.support_links.pop();
        }
        if !built {
            self.refresh_supports();
            self.toast(ctx, ToastKind::Info, crate::i18n::tr("There is no clear way for it here."));
            return;
        }
        self.push_undo();
        self.selection = vec![id];
        if let Some(o) = self.plate_mut().objects.iter_mut().find(|o| o.id == id) {
            o.support_links.push(link);
        }
    }

    /// The bridge, brace or kickstand at `p` on the screen: by its ends, or anywhere along it.
    pub(super) fn link_near(&self, rect: Rect, p: Pos2) -> Option<(u64, usize, f32)> {
        let (eye, dir) = self.ray_at(rect, p);
        let dir = dir.normalize_or_zero();
        let mut best: Option<(u64, usize, f32)> = None;
        for o in self.plate().objects.iter().filter(|o| o.visible) {
            let mut offer = |k: usize, d: f32| {
                if d < 14.0 && k < o.support_links.len() && best.is_none_or(|b| d < b.2) {
                    best = Some((o.id, k, d));
                }
            };
            for (k, l) in o.world_links().iter().enumerate() {
                for s in l.marks().into_iter().filter_map(|m| self.to_screen(rect, m)) {
                    offer(k, (s - p).length());
                }
            }
            // Its marks and those of the supports beside it come before its length.
            for (_, _, link) in self.rods_under(rect, o, eye, dir, |r| r.link.is_some()) {
                if let Some(k) = link {
                    offer(k, 10.0);
                }
            }
        }
        best
    }

    /// Forget a half-placed one when its model is gone or the tool or the page changed.
    pub(super) fn follow_join(&mut self) {
        let off = self.tool != Tool::SupportPoint || self.stage != Stage::Prepare || !self.resin();
        let gone = |app: &App, end: Option<JoinEnd>| off || end.is_some_and(|e| !app.plate().objects.iter().any(|o| o.id == e.id() && o.visible));
        if gone(self, self.join_from) {
            self.join_from = None;
        }
        if gone(self, self.join_hover) {
            self.join_hover = None;
        }
    }

    /// Marks for what is placed by hand between supports, and a line to the pointer while the
    /// second end is awaited: red when it can't go there.
    pub(super) fn draw_joins(&self, painter: &egui::Painter, rect: Rect) {
        let accent = self.accent();
        for o in &self.plate().objects {
            let loose = self.supports.get(&o.id).map(|c| c.loose.as_slice()).unwrap_or(&[]);
            for (k, l) in o.world_links().iter().enumerate() {
                let lost = loose.contains(&k);
                let color = if lost { ui_red() } else { accent };
                let marks: Vec<Pos2> = l.marks().into_iter().filter_map(|m| self.to_screen(rect, m)).collect();
                if let ([a, b], true) = (marks.as_slice(), lost) {
                    painter.line_segment([*a, *b], Stroke::new(1.5, color));
                }
                for m in marks {
                    painter.rect(Rect::from_center_size(m, egui::Vec2::splat(6.0)), 0.0, color, Stroke::new(1.0, Color32::BLACK), egui::StrokeKind::Outside);
                }
            }
        }
        let place = |e: &JoinEnd| self.plate().objects.iter().find(|o| o.id == e.id()).map(|o| (o, o.matrix().transform_point3(e.at())));
        let to = self.join_hover.as_ref().and_then(place).and_then(|(_, p)| self.to_screen(rect, p));
        let Some(from) = &self.join_from else {
            if let Some(p) = to {
                painter.circle_filled(p, 4.0, accent);
            }
            return;
        };
        let Some(a) = place(from).and_then(|(_, p)| self.to_screen(rect, p)) else { return };
        let fits = self.join_hover.as_ref().is_some_and(|to| self.join_fits(from, to));
        let color = if fits { accent } else { ui_red() };
        if let Some(b) = to.or_else(|| painter.ctx().input(|i| i.pointer.hover_pos()).filter(|p| rect.contains(*p))) {
            painter.line_segment([a, b], Stroke::new(4.0, Color32::from_black_alpha(140)));
            painter.line_segment([a, b], Stroke::new(2.0, color));
            painter.circle_filled(b, 4.0, color);
        }
        painter.circle(a, 4.5, accent, Stroke::new(1.0, Color32::BLACK));
    }

    /// A quick look whether these two ends can be joined: nothing of the model on the straight way
    /// between them. The slicer checks the full thickness when it is placed.
    fn join_fits(&self, from: &JoinEnd, to: &JoinEnd) -> bool {
        let Some(o) = self.plate().objects.iter().find(|o| o.id == from.id()).filter(|_| from.id() == to.id()) else { return false };
        let m = o.matrix();
        let (a, b) = (m.transform_point3(from.at()), m.transform_point3(to.at()));
        let (way, len) = ((b - a).normalize_or_zero(), a.distance(b));
        if len < 0.5 {
            return false;
        }
        let nm = m.inverse().transpose();
        let leaves = |e: &JoinEnd, way: Vec3| match e {
            JoinEnd::Model { normal, .. } => nm.transform_vector3(*normal).normalize_or_zero().dot(way) > 0.2,
            JoinEnd::Support { .. } => true,
        };
        // A branch goes down to the support it joins.
        let falls = match (from, to) {
            (JoinEnd::Model { .. }, JoinEnd::Support { .. }) => b.z < a.z,
            (JoinEnd::Support { .. }, JoinEnd::Model { .. }) => a.z < b.z,
            _ => true,
        };
        falls && leaves(from, way) && leaves(to, -way) && pick_object(o, a + way * 0.2, way).is_none_or(|h| h.0 > len - 0.4)
    }

    /// The buttons in the tool's panel that choose what a click places.
    pub(super) fn kind_row(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            for kind in SupportKind::ALL {
                if ui.selectable_label(self.support_kind == kind, kind.label()).on_hover_text(kind.tip()).clicked() {
                    self.support_kind = kind;
                    self.join_from = None;
                }
            }
        });
    }

    /// What the next click does, in English, for the tool's panel.
    pub(super) fn join_hint(&self) -> &'static str {
        match (self.support_kind, &self.join_from) {
            (_, Some(_)) => "Click where it ends · Escape: cancel",
            (SupportKind::Support, None) => "Click: add a support · Shift+click: remove",
            (SupportKind::Branch, None) => "Click the model, then the support to join · Shift+click: remove",
            (SupportKind::Bridge, None) => "Click two spots on the model · Shift+click: remove",
            (SupportKind::Brace, None) => "Click two supports · Shift+click: remove",
            (SupportKind::Kickstand, None) => "Click a support to prop it · Shift+click: remove",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resin::links::RodKind;

    /// A window without a screen, with a table on four legs' worth of supports: a slab held at
    /// two spots, 12 mm apart.
    fn table() -> (App, egui::Context, u64) {
        let ctx = egui::Context::default();
        let mut app = App::build(&ctx, None, crate::app::StartOptions { empty: true, no_session: true, ..Default::default() });
        app.mode = crate::app::Mode::Resin;
        app.resin_process = crate::profiles::ResinProcess { bracing: crate::profiles::Bracing::Off, raft: false, support_auto_size: false, ..Default::default() };
        let mut o = PlateObject::new("table", crate::mesh::make_box(Vec3::new(40.0, 40.0, 4.0)));
        o.pos = Vec3::new(60.0, 60.0, 0.0);
        o.drop_to_plate(30.0);
        let id = o.id;
        app.plate_mut().objects.push(o);
        for x in [54.0, 66.0] {
            app.add_point_no_undo(id, Vec3::new(x, 60.0, 30.0), Vec3::NEG_Z);
        }
        app.plate_mut().objects[0].drop_to_plate(30.0);
        app.refresh_supports();
        assert_eq!(app.supports[&id].pillars, 2);
        (app, ctx, id)
    }

    fn local(app: &App, p: Vec3) -> Vec3 {
        app.plate().objects[0].matrix().inverse().transform_point3(p)
    }

    #[test]
    fn a_brace_and_a_kickstand_are_placed_undone_and_kept_in_the_project() {
        let (mut app, ctx, id) = table();
        let ends = [Vec3::new(54.0, 60.0, 8.0), Vec3::new(66.0, 60.0, 18.0)].map(|p| JoinEnd::Support { id, at: local(&app, p) });
        app.join(&ctx, ends[0], ends[1]);
        let at = local(&app, Vec3::new(53.4, 60.0, 14.0)).to_array();
        app.add_link(&ctx, id, SupportLink::Kickstand { at });
        app.refresh_supports();
        assert_eq!(app.plate().objects[0].support_links.len(), 2);
        assert!(app.supports[&id].loose.is_empty());
        let of = |app: &App, k: usize| app.supports[&id].rods.iter().find(|r| r.link == Some(k)).copied().unwrap();
        assert!((of(&app, 0).a.distance(of(&app, 0).b) - (144.0f32 + 100.0).sqrt()).abs() < 0.05);
        assert_eq!(of(&app, 1).kind, RodKind::Kickstand);
        assert!(of(&app, 1).b.x < 53.0, "the strut goes to the side that was clicked");

        let saved = app.plate().objects[0].support_links.clone();
        app.do_undo();
        assert_eq!(app.plate().objects[0].support_links.len(), 1, "one step each");
        app.do_undo();
        assert!(app.plate().objects[0].support_links.is_empty());
        app.do_redo();
        app.do_redo();
        assert_eq!(app.plate().objects[0].support_links, saved);
    }

    #[test]
    fn a_bridge_from_the_model_holds_the_islands_it_reaches() {
        // A column held by four supports, and two blocks floating beside it, each higher than
        // the one before.
        let ctx = egui::Context::default();
        let mut app = App::build(&ctx, None, crate::app::StartOptions { empty: true, no_session: true, ..Default::default() });
        app.mode = crate::app::Mode::Resin;
        app.resin_process = crate::profiles::ResinProcess { bracing: crate::profiles::Bracing::Off, raft: false, support_auto_size: false, ..Default::default() };
        let mut mesh = crate::mesh::make_box(Vec3::new(10.0, 10.0, 20.0));
        for (x, z) in [(13.0, 24.0), (26.0, 30.0)] {
            mesh.append(&crate::mesh::make_box(Vec3::new(10.0, 10.0, 4.0)).transformed(&glam::Mat4::from_translation(Vec3::new(x, 0.0, z))));
        }
        let mut o = PlateObject::new("column", mesh);
        o.pos = Vec3::new(60.0, 60.0, 0.0);
        o.drop_to_plate(10.0);
        let id = o.id;
        app.plate_mut().objects.push(o);
        // Plate position of a spot given from the column's corner.
        let at = |app: &App, p: Vec3| {
            let (lo, _) = app.plate().objects[0].world_bounds();
            lo + p
        };
        for (x, y) in [(2.0, 2.0), (8.0, 2.0), (2.0, 8.0), (8.0, 8.0)] {
            let p = at(&app, Vec3::new(x, y, 0.0));
            app.add_point_no_undo(id, p, Vec3::NEG_Z);
        }
        let started = std::time::Instant::now();
        while app.refresh_islands() || !app.islands.contains_key(&id) {
            assert!(started.elapsed().as_secs() < 60, "the islands should be found");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        app.refresh_supports();
        let open = |app: &App| app.open_islands().iter().map(|r| r.spot.low.x.round() as i32).collect::<Vec<_>>();
        assert_eq!(open(&app).len(), 2, "both blocks float: {:?}", open(&app));

        let bridge = |app: &App, a: Vec3, na: Vec3, b: Vec3, nb: Vec3| {
            let inv = app.plate().objects[0].matrix().inverse();
            SupportLink::Bridge { from: inv.transform_point3(at(app, a)).to_array(), from_normal: na.to_array(), to: inv.transform_point3(at(app, b)).to_array(), to_normal: nb.to_array() }
        };
        // From the side of the first block up under the second: neither stands on anything.
        let between = bridge(&app, Vec3::new(23.0, 5.0, 26.0), Vec3::X, Vec3::new(29.0, 5.0, 30.0), Vec3::NEG_Z);
        app.add_link(&ctx, id, between);
        app.refresh_supports();
        assert_eq!(app.plate().objects[0].support_links.len(), 1);
        assert!(app.supports[&id].loose.is_empty(), "the bridge is built");
        assert_eq!(open(&app).len(), 2, "a bridge between two floating parts holds neither");

        // Ignoring the first block only takes it off the list: it still floats, so the bridge
        // from it doesn't hold the second.
        let rows = app.open_islands();
        let first = rows.iter().min_by(|a, b| a.spot.low.z.total_cmp(&b.spot.low.z)).unwrap();
        let second = rows.iter().map(|r| r.spot.low.z).fold(f32::MIN, f32::max);
        app.island_ignored.push((id, first.rel));
        let left: Vec<f32> = app.open_islands().iter().map(|r| r.spot.low.z).collect();
        assert_eq!(left, [second], "only the ignored block leaves the list");
        app.island_ignored.clear();

        // From the column's side up under the first block: that holds it, and through the
        // first bridge the second block too.
        let up = bridge(&app, Vec3::new(10.0, 5.0, 14.0), Vec3::X, Vec3::new(16.0, 5.0, 24.0), Vec3::NEG_Z);
        app.add_link(&ctx, id, up);
        app.refresh_supports();
        assert_eq!(app.plate().objects[0].support_links.len(), 2);
        assert!(app.supports[&id].loose.is_empty());
        assert!(open(&app).is_empty(), "both blocks are held now: {:?}", open(&app));

        // A bridge that couldn't be built holds nothing.
        app.supports.get_mut(&id).unwrap().loose = vec![1];
        assert_eq!(open(&app).len(), 2);
    }

    #[test]
    fn what_has_no_clear_way_is_not_placed_and_leaves_no_undo_step() {
        let (mut app, ctx, id) = table();
        let steps = app.undo.len();
        // Straight through the slab, from its top to its underside.
        let o = &app.plate().objects[0];
        let inv = o.matrix().inverse();
        let through = SupportLink::Bridge { from: inv.transform_point3(Vec3::new(60.0, 60.0, 34.0)).to_array(), from_normal: [0.0, 0.0, 1.0], to: inv.transform_point3(Vec3::new(60.0, 60.0, 30.0)).to_array(), to_normal: [0.0, 0.0, -1.0] };
        app.add_link(&ctx, id, through);
        assert!(app.plate().objects[0].support_links.is_empty());
        assert_eq!(app.undo.len(), steps);
    }

    #[test]
    fn a_brace_whose_support_is_gone_is_counted_and_left_out() {
        let (mut app, ctx, id) = table();
        let ends = [Vec3::new(54.0, 60.0, 8.0), Vec3::new(66.0, 60.0, 18.0)].map(|p| JoinEnd::Support { id, at: local(&app, p) });
        app.join(&ctx, ends[0], ends[1]);
        app.plate_mut().objects[0].support_points.remove(1);
        app.refresh_supports();
        assert_eq!(app.supports[&id].loose, vec![0]);
        assert!(app.supports[&id].rods.iter().all(|r| r.link.is_none()));
    }

    #[test]
    fn a_branch_joins_the_support_it_was_given() {
        let (mut app, ctx, id) = table();
        let model = JoinEnd::Model { id, at: local(&app, Vec3::new(60.0, 66.0, 30.0)), normal: Vec3::NEG_Z };
        app.join(&ctx, JoinEnd::Support { id, at: local(&app, Vec3::new(54.0, 60.0, 12.0)) }, model);
        app.refresh_supports();
        let c = &app.supports[&id];
        assert_eq!((c.pillars, c.branches), (2, 1));
        assert!(c.apart.is_empty());
        let end = c.rods.iter().find(|r| r.kind == RodKind::Branch).unwrap().b;
        assert!(end.distance(Vec3::new(54.0, 60.0, 12.0)) < 0.1, "{end:?}");
    }
}
