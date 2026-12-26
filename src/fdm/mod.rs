//! The filament (FDM) slicer: model → layers → walls, infill, supports →
//! printer instructions and a preview.

pub mod bgcode;
pub mod gcode;
pub mod contour;
pub mod flow;
pub mod infill;
pub mod noise;
pub mod organic;
pub mod marks;
pub mod painting;
pub mod plan;
pub mod skeleton;
pub mod support;
pub mod template;
pub mod thumbnails;
#[cfg(test)]
mod tests;
mod writer;

use crate::mesh::Mesh;
use crate::profiles::{FdmPrinter, FdmProcess, Filament};
use crate::slicing::Progress;
use glam::DVec2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Feature {
    OuterWall = 0,
    InnerWall,
    OverhangWall,
    GapFill,
    SparseInfill,
    SolidInfill,
    TopSurface,
    BottomSurface,
    Bridge,
    Ironing,
    Support,
    SupportInterface,
    Skirt,
    Brim,
    Raft,
    PrimeTower,
    Travel,
}

impl Feature {
    pub const COUNT: usize = 17;
    pub const ALL: [Feature; Self::COUNT] = [
        Feature::OuterWall,
        Feature::InnerWall,
        Feature::OverhangWall,
        Feature::GapFill,
        Feature::SparseInfill,
        Feature::SolidInfill,
        Feature::TopSurface,
        Feature::BottomSurface,
        Feature::Bridge,
        Feature::Ironing,
        Feature::Support,
        Feature::SupportInterface,
        Feature::Skirt,
        Feature::Brim,
        Feature::Raft,
        Feature::PrimeTower,
        Feature::Travel,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Feature::OuterWall => "Outer wall",
            Feature::InnerWall => "Inner wall",
            Feature::OverhangWall => "Overhang wall",
            Feature::GapFill => "Gap fill",
            Feature::SparseInfill => "Sparse infill",
            Feature::SolidInfill => "Solid infill",
            Feature::TopSurface => "Top surface",
            Feature::BottomSurface => "Bottom surface",
            Feature::Bridge => "Bridge",
            Feature::Ironing => "Ironing",
            Feature::Support => "Support",
            Feature::SupportInterface => "Support interface",
            Feature::Skirt => "Skirt",
            Feature::Brim => "Brim",
            Feature::Raft => "Raft",
            Feature::PrimeTower => "Prime tower",
            Feature::Travel => "Travel",
        }
    }
    pub fn gcode_type(self) -> &'static str {
        match self {
            Feature::OuterWall => "Outer wall",
            Feature::InnerWall => "Inner wall",
            Feature::OverhangWall => "Overhang wall",
            Feature::GapFill => "Gap infill",
            Feature::SparseInfill => "Sparse infill",
            Feature::SolidInfill => "Internal solid infill",
            Feature::TopSurface => "Top surface",
            Feature::BottomSurface => "Bottom surface",
            Feature::Bridge => "Bridge",
            Feature::Ironing => "Ironing",
            Feature::Support => "Support",
            Feature::SupportInterface => "Support interface",
            Feature::Skirt => "Skirt",
            Feature::Brim => "Brim",
            Feature::Raft => "Raft",
            Feature::PrimeTower => "Prime tower",
            Feature::Travel => "Travel",
        }
    }
    pub fn color(self) -> [u8; 3] {
        match self {
            Feature::OuterWall => [255, 196, 77],
            Feature::InnerWall => [235, 128, 80],
            Feature::OverhangWall => [64, 96, 240],
            Feature::GapFill => [255, 255, 255],
            Feature::SparseInfill => [178, 72, 124],
            Feature::SolidInfill => [158, 66, 200],
            Feature::TopSurface => [235, 62, 68],
            Feature::BottomSurface => [70, 190, 140],
            Feature::Bridge => [110, 160, 230],
            Feature::Ironing => [255, 140, 200],
            Feature::Support => [90, 200, 90],
            Feature::SupportInterface => [40, 150, 110],
            Feature::Skirt => [120, 200, 200],
            Feature::Brim => [90, 170, 200],
            Feature::Raft => [120, 130, 160],
            Feature::PrimeTower => [150, 150, 100],
            Feature::Travel => [70, 110, 190],
        }
    }
}

/// One object on the plate, already moved into its printed position.
#[derive(Clone, Default)]
pub struct JobObject {
    pub name: String,
    pub mesh: Mesh,
    pub extruder: usize,
    /// Print the sparse infill with another tool, e.g. a bigger nozzle.
    pub infill_extruder: Option<usize>,
    /// Inner walls, solid infill (skins, bridges, ironing), support and its
    /// interface layers each have their own tool too. `None` follows `extruder`
    /// (the interface follows the support).
    pub inner_wall_extruder: Option<usize>,
    pub solid_infill_extruder: Option<usize>,
    /// Top and bottom skins (and ironing, bridges) can be split off from the
    /// solid infill; `None` follows `solid_infill_extruder`.
    pub top_surface_extruder: Option<usize>,
    pub bottom_surface_extruder: Option<usize>,
    pub support_extruder: Option<usize>,
    pub support_interface_extruder: Option<usize>,
    pub flow: f32,
    pub infill: Option<f32>,
    pub walls: Option<u32>,
    /// Pressure advance for this object alone (calibration prints).
    pub pressure_advance: Option<f32>,
    /// This model's own brim width in mm, 0 for none; `None` follows the print settings.
    pub brim: Option<f32>,
    /// Settings that change between two heights of this model.
    pub ranges: Vec<crate::profiles::LayerRange>,
    /// Shapes added to the model, each with its mesh already moved where the model prints.
    pub parts: Vec<(crate::profiles::ModifierPart, Mesh)>,
    /// Filament painted on the surface, one number per triangle (see `paint`).
    pub paint: Option<std::sync::Arc<Vec<u8>>>,
    /// How far painted colour reaches into the part, in mm.
    pub paint_depth: f32,
    /// Set on the pieces a painted model is split into: the layer outlines to
    /// print, instead of slicing the mesh again.
    pub slices: Option<std::sync::Arc<Vec<crate::geom::Region>>>,
    /// The whole model's outlines, so skins and overhangs ignore colour borders.
    pub cover: Option<std::sync::Arc<Vec<crate::geom::Region>>>,
    /// Support, seam and fuzzy skin marks, one number per triangle (see `paint`).
    pub marks: Option<std::sync::Arc<Vec<u8>>>,
    /// Pieces of a painted model other than the first get no supports of their own.
    pub no_support: bool,
    /// Supports a support plugin built for this model, in plate coordinates, each with how it
    /// prints. Empty unless the support type is a plugin.
    pub added: Vec<(crate::plugins::hooks::support::Role, std::sync::Arc<Mesh>)>,
    /// What plugins keep on this model, by plugin id; a support plugin gets its own.
    pub plugin_data: std::collections::BTreeMap<String, serde_json::Value>,
    /// Where the model is on the plate: its own coordinates to the plate's. `mesh` is
    /// already placed; a plugin uses this to keep points on the model as it moves.
    pub pose: glam::Mat4,
}

/// A planned change partway up the print. Calibration towers use these.
#[derive(Clone, Copy, Debug)]
pub enum ZChange {
    Temperature(f32),
    PressureAdvance(f32),
    Retraction(f32),
    /// Print as fast as this many mm³/s allow, whatever the line speeds say.
    Volumetric(f32),
    /// Print all lines at this speed in mm/s.
    Speed(f32),
    /// Input shaper frequency in Hz, on both axes.
    ShaperFrequency(f32),
    /// Input shaper damping ratio, on both axes.
    ShaperDamping(f32),
    /// How fast corners may be taken, in mm/s (jerk or square corner velocity).
    Cornering(f32),
}

/// Something the user asks for at a height: a pause, a filament swap or any
/// G-code, sent just before the layer at that height is printed.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum LayerActionKind {
    Pause,
    FilamentChange,
    Gcode(String),
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LayerAction {
    /// Top of the layer the action goes in front of, in mm.
    pub z: f32,
    pub kind: LayerActionKind,
}

#[derive(Clone)]
pub struct FdmJob {
    pub objects: Vec<JobObject>,
    pub printer: FdmPrinter,
    pub filaments: Vec<Filament>,
    /// Colours made by alternating filaments layer by layer; painted values from
    /// `mixing::MIX_BASE` up refer to these.
    pub mixes: Vec<crate::mixing::MixedFilament>,
    pub process: FdmProcess,
    pub z_changes: Vec<(f32, ZChange)>,
    pub layer_actions: Vec<LayerAction>,
    /// Pictures of the plate for the printer's screen, at the sizes and formats it asks for.
    pub thumbnails: Vec<thumbnails::Thumbnail>,
}

#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct PreviewSeg {
    pub a: [f32; 3],
    pub b: [f32; 3],
    pub width: f32,
    pub height: f32,
    pub speed: f32,
    pub flow: f32,
    pub fan: f32,
    pub temp: f32,
    pub layer_time: f32,
    pub feature: u32,
    pub tool: u32,
    pub layer: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LayerInfo {
    pub z: f32,
    pub height: f32,
    pub first_seg: u32,
    pub seg_count: u32,
    pub time: f32,
}

#[derive(Clone, Default)]
pub struct FdmResult {
    pub gcode: String,
    pub segs: Vec<PreviewSeg>,
    pub layers: Vec<LayerInfo>,
    pub time_by_feature: [f32; Feature::COUNT],
    pub filament_by_feature: [f32; Feature::COUNT],
    pub total_time: f32,
    pub filament_mm: Vec<f32>,
    pub filament_g: Vec<f32>,
    pub cost: f32,
    pub tool_changes: u32,
    pub warnings: Vec<String>,
    pub slice_seconds: f32,
    /// How many lines Z contouring moved off their flat layer.
    pub contoured_lines: u32,
    /// The name to offer when saving, from the printer's template; empty for the default.
    pub file_name: String,
    /// Purge that went into infill or support instead of the prime tower, in mm³.
    pub purge_saved: f32,
}

/// The plastic a path lays down, in mm³.
pub fn path_volume(p: &ExPath, h: f64) -> f64 {
    let n = p.pts.len();
    let segs = if p.closed { n } else { n.saturating_sub(1) };
    let len: f64 = (0..segs).map(|i| p.pts[i].distance(p.pts[(i + 1) % n])).sum();
    len * bead_area(p.width, h) * p.flow_mult
}

/// The bytes to save for a finished print: binary G-code for a `.bgcode` file, the text
/// for anything else.
pub fn file_bytes(gcode: &str, path: &std::path::Path) -> Vec<u8> {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("bgcode")) {
        bgcode::encode(gcode)
    } else {
        gcode.as_bytes().to_vec()
    }
}

/// Cross-section area of a laid-down bead, in mm² (a rounded rectangle).
pub fn bead_area(w: f64, h: f64) -> f64 {
    if w >= h {
        (w - h) * h + std::f64::consts::PI * h * h / 4.0
    } else {
        w * h * 0.9
    }
}

/// Centre-to-centre distance between neighbouring beads of this size.
pub fn bead_spacing(w: f64, h: f64) -> f64 {
    (w - h * (1.0 - std::f64::consts::FRAC_PI_4)).max(w * 0.6)
}

impl JobObject {
    /// The settings range that covers a layer's middle height, the last one listed winning.
    pub fn range_at(&self, z_mid: f64) -> Option<&crate::profiles::LayerRange> {
        self.ranges.iter().rev().find(|r| z_mid >= r.from as f64 - 1e-6 && z_mid <= r.to as f64 + 1e-6)
    }

    /// The tool that prints this kind of extrusion, as an index into the filaments.
    pub fn tool_for(&self, feature: Feature, last_tool: usize) -> usize {
        let t = match feature {
            Feature::InnerWall | Feature::GapFill => self.inner_wall_extruder.unwrap_or(self.extruder),
            Feature::SparseInfill => self.infill_extruder.unwrap_or(self.extruder),
            Feature::SolidInfill => self.solid_infill_extruder.unwrap_or(self.extruder),
            Feature::TopSurface | Feature::Ironing => self
                .top_surface_extruder
                .or(self.solid_infill_extruder)
                .unwrap_or(self.extruder),
            Feature::BottomSurface | Feature::Bridge => self
                .bottom_surface_extruder
                .or(self.solid_infill_extruder)
                .unwrap_or(self.extruder),
            Feature::Support => self.support_extruder.unwrap_or(self.extruder),
            Feature::SupportInterface => self
                .support_interface_extruder
                .or(self.support_extruder)
                .unwrap_or(self.extruder),
            _ => self.extruder,
        };
        t.min(last_tool)
    }

    /// Every tool any part of this object may be printed with.
    pub fn tools_used(&self) -> Vec<usize> {
        let mut v = vec![self.extruder];
        v.extend(
            [
                self.inner_wall_extruder,
                self.infill_extruder,
                self.solid_infill_extruder,
                self.top_surface_extruder,
                self.bottom_surface_extruder,
                self.support_extruder,
                self.support_interface_extruder,
            ]
            .into_iter()
            .flatten(),
        );
        v.sort_unstable();
        v.dedup();
        v
    }
}

/// An extrusion ready for ordering.
#[derive(Clone, Debug)]
pub struct ExPath {
    pub pts: Vec<DVec2>,
    pub closed: bool,
    pub width: f64,
    pub feature: Feature,
    pub flow_mult: f64,
    /// Per segment: true where the wall hangs over air.
    pub overhang: Vec<bool>,
    /// Per segment, when speeds follow the overhang: 0 for fully supported,
    /// then 1 to 4 for up to a quarter, half, three quarters and all of the line
    /// hanging in the air. Empty when that is off.
    pub tier: Vec<u8>,
    /// Per segment, when slowing for curled edges: true over the layer below's overhang.
    pub curl: Vec<bool>,
    /// Per segment, with fuzzy skin by flow: how much of its plastic each segment gets.
    pub flow_var: Vec<f32>,
    /// Per point of a wall loop, when the user painted the seam: 1 where the
    /// seam should go, -1 where it should not, 0 elsewhere. Empty without paint.
    pub seam: Vec<i8>,
    /// Per point, with Z contouring: how far above (+) or below (-) the layer's
    /// top this point is printed, in mm. Empty for a flat line.
    pub dz: Vec<f32>,
}

impl ExPath {
    pub fn open(pts: Vec<DVec2>, width: f64, feature: Feature) -> Self {
        Self {
            pts,
            closed: false,
            width,
            feature,
            flow_mult: 1.0,
            overhang: Vec::new(),
            tier: Vec::new(),
            curl: Vec::new(),
            flow_var: Vec::new(),
            seam: Vec::new(),
            dz: Vec::new(),
        }
    }
    pub fn closed(pts: Vec<DVec2>, width: f64, feature: Feature) -> Self {
        Self {
            pts,
            closed: true,
            width,
            feature,
            flow_mult: 1.0,
            overhang: Vec::new(),
            tier: Vec::new(),
            curl: Vec::new(),
            flow_var: Vec::new(),
            seam: Vec::new(),
            dz: Vec::new(),
        }
    }
    pub fn length(&self) -> f64 {
        let mut l: f64 = self.pts.windows(2).map(|w| w[0].distance(w[1])).sum();
        if self.closed && self.pts.len() > 2 {
            l += self.pts[self.pts.len() - 1].distance(self.pts[0]);
        }
        l
    }
}

/// The main entry point: turn a job into G-code and preview data.
/// With `HSC_TIMING` set, print how long a stage took since `since`.
pub(crate) fn lap(since: &std::time::Instant, what: &str) {
    if std::env::var_os("HSC_TIMING").is_some() {
        eprintln!("  [{:>7.3}s] {what}", since.elapsed().as_secs_f32());
    }
}

/// Adds up how long named code sections take (summed over threads). Only does
/// anything when `HSC_TIMING` is set.
pub(crate) struct Span(Option<(&'static str, std::time::Instant)>);

static SPAN_TOTALS: std::sync::Mutex<Vec<(&'static str, u64, u64)>> = std::sync::Mutex::new(Vec::new());

pub(crate) fn span(name: &'static str) -> Span {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("HSC_TIMING").is_some()) {
        Span(Some((name, std::time::Instant::now())))
    } else {
        Span(None)
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        if let Some((name, t)) = self.0 {
            let ns = t.elapsed().as_nanos() as u64;
            if let Ok(mut v) = SPAN_TOTALS.lock() {
                match v.iter_mut().find(|e| e.0 == name) {
                    Some(e) => {
                        e.1 += ns;
                        e.2 += 1;
                    }
                    None => v.push((name, ns, 1)),
                }
            }
        }
    }
}

/// Print and clear the section totals.
pub(crate) fn report_spans() {
    if let Ok(mut v) = SPAN_TOTALS.lock() {
        v.sort_by(|a, b| b.1.cmp(&a.1));
        for (name, ns, n) in v.iter() {
            eprintln!("    {:>9.1} ms cpu  {:>9} calls  {}", *ns as f64 / 1e6, n, name);
        }
        v.clear();
    }
}

/// Things that make mixed filaments look worse than they could, for the mixes the paint uses.
fn mix_warnings(job: &FdmJob) -> Vec<String> {
    use crate::mixing::{mix_index, stack_height};
    let mut used: Vec<usize> = job
        .objects
        .iter()
        .filter_map(|o| o.paint.as_ref())
        .flat_map(|p| p.iter().filter_map(|&v| mix_index(v)))
        .filter(|&k| k < job.mixes.len())
        .collect();
    used.sort_unstable();
    used.dedup();
    let mut out = Vec::new();
    if used.is_empty() {
        return out;
    }
    let p = &job.process;
    if job.filaments.len() < 2 {
        out.push("Mixed filaments need at least two filaments on the printer.".into());
    } else if job.printer.extruders < 2 {
        out.push("Mixed filaments change filament on almost every layer. A printer with several tool heads does this much faster and wastes less.".into());
    }
    if p.adaptive_layers {
        out.push("Mixed filaments repeat by layer, so uneven layer heights make the colour uneven. Turn off adaptive layer heights.".into());
    }
    for &k in &used {
        let m = &job.mixes[k];
        let h = stack_height(&m.cycle, p.layer_height);
        if h > 0.25 {
            out.push(format!(
                "The mix {} repeats every {:.2} mm, which is thick enough to see as stripes. Thinner layers or a shorter pattern blend better.",
                m.text(),
                h
            ));
        }
    }
    out
}

pub fn slice(job: &FdmJob, progress: &Progress) -> Result<FdmResult, String> {
    slice_with(job, &[], progress)
}

/// The support plugin's answer for each model of the job, in its order; none for a model
/// that is left without supports. The window calls this to show the supports before slicing.
pub fn plugin_support_answers(job: &FdmJob, step: &crate::plugins::Step, progress: &Progress) -> Result<Vec<Option<std::sync::Arc<crate::plugins::hooks::support::Answer>>>, String> {
    use crate::plugins::hooks::support;
    let p = &job.process;
    let (layers, _) = plan::layer_stack(job);
    let mut setting = support::Setting {
        printer: "fdm",
        bed: [job.printer.bed_x, job.printer.bed_y, job.printer.height],
        levels: layers.iter().map(|l| l.z).collect(),
        layer_height: p.layer_height as f64,
        first_layer_height: p.first_layer_height as f64,
        line_width: p.line_width as f64,
        plate_only: p.support_plate_only,
        xy_gap: p.support_xy_gap as f64,
        z_gap_layers: p.support_z_gap,
        ..Default::default()
    };
    let count = job.objects.len().max(1);
    let name = step.plugin.manifest.tr(&step.plugin.manifest.name).to_string();
    let mut out = Vec::new();
    for (i, o) in job.objects.iter().enumerate() {
        if o.no_support || o.mesh.is_empty() {
            out.push(None);
            continue;
        }
        progress.set(0.01 + 0.04 * i as f32 / count as f32, &format!("{name}: supports for {}", o.name));
        setting.nozzle = job.printer.nozzle_for(o.tool_for(Feature::Support, job.filaments.len().saturating_sub(1))) as f64;
        let data = o.plugin_data.get(step.plugin.id()).cloned().unwrap_or(serde_json::Value::Null);
        let input = support::input(i, &o.name, &o.mesh, o.pose, &setting, &data);
        out.push(Some(support::run(step, &input, &progress.plugin_hooks())?));
    }
    Ok(out)
}

/// The job with the support plugin's pieces added to each model, and its warnings.
fn plugin_supports(job: &FdmJob, step: &crate::plugins::Step, progress: &Progress, warnings: &mut Vec<String>) -> Result<FdmJob, String> {
    let answers = plugin_support_answers(job, step, progress)?;
    let mut out = job.clone();
    for (o, answer) in out.objects.iter_mut().zip(answers) {
        if let Some(answer) = answer {
            warnings.extend(answer.warnings.iter().map(|w| format!("{}: {w}", o.name)));
            o.added = answer.pieces.clone();
        }
    }
    Ok(out)
}

/// Slices with the plugins a print has turned on: G-code plugins change the finished file.
/// With no plugins this is exactly `slice`.
pub fn slice_with(job: &FdmJob, plugins: &[crate::plugins::Step], progress: &Progress) -> Result<FdmResult, String> {
    let started = std::time::Instant::now();
    if job.objects.iter().all(|o| o.mesh.is_empty()) {
        return Err("There's nothing on the plate to slice.".into());
    }
    if job.filaments.is_empty() {
        return Err("Pick a filament first.".into());
    }
    let p = &job.process;
    if p.layer_height <= 0.0 || p.first_layer_height <= 0.0 {
        return Err("Layer height must be greater than zero.".into());
    }
    if p.line_width <= 0.0 || p.outer_line_width <= 0.0 || p.first_layer_line_width <= 0.0 {
        return Err("Line width must be greater than zero.".into());
    }
    if p.layer_height as f64 > p.line_width as f64 {
        return Err("Layer height can't be larger than the line width.".into());
    }
    let mix_warnings = mix_warnings(job);
    let mut support_warnings = Vec::new();
    let supported;
    let job = match plugins.iter().find(|s| s.plugin.manifest.kind == crate::plugins::manifest::Kind::Support).filter(|_| p.support == crate::profiles::SupportKind::Plugin) {
        Some(step) => {
            supported = plugin_supports(job, step, progress, &mut support_warnings)?;
            lap(&started, "support plugin");
            &supported
        }
        None => job,
    };
    let split;
    let job = if job.objects.iter().any(|o| o.paint.is_some()) {
        progress.set(0.03, "Splitting the painted colours");
        split = painting::split_painted(job);
        &split
    } else {
        job
    };
    let mut plan = plan::build_plan(job, progress)?;
    lap(&started, "plan built");
    let contoured = if job.process.zaa_enabled {
        progress.set(0.84, "Z contouring");
        let n = contour::apply(job, &mut plan);
        lap(&started, "Z contouring");
        n
    } else {
        0
    };
    if plugins.iter().any(|s| s.plugin.manifest.kind == crate::plugins::manifest::Kind::FdmLayers) {
        progress.set(0.85, "Running plugins");
        crate::plugins::hooks::layers::apply_fdm(&mut plan, plugins, &progress.plugin_hooks())?;
        lap(&started, "layer plugins");
    }
    if progress.cancelled() {
        return Err("Cancelled".into());
    }
    progress.set(0.86, "Writing printer instructions");
    let mut result = gcode::write(job, &plan, progress)?;
    lap(&started, "printer instructions written");
    if plugins.iter().any(|s| s.plugin.manifest.kind == crate::plugins::manifest::Kind::Gcode) {
        progress.set(0.97, "Running plugins");
        result.gcode = crate::plugins::hooks::gcode::apply(std::mem::take(&mut result.gcode), plugins, &progress.plugin_hooks())?;
        lap(&started, "plugins");
    }
    report_spans();
    result.warnings.extend(mix_warnings);
    result.warnings.extend(support_warnings);
    result.warnings.extend(plan.warnings.iter().cloned());
    result.slice_seconds = started.elapsed().as_secs_f32();
    result.contoured_lines = contoured;
    Ok(result)
}
