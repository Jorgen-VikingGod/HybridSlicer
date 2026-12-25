//! Assembles the finished G-code file from a plan.

use super::plan::Plan;
use super::writer::{Mv, Writer};
use super::template::{self, Vars};
use super::thumbnails::{self, ThumbFormat};
use super::{bead_area, bead_spacing, ExPath, Feature, FdmJob, FdmResult, LayerAction, LayerActionKind, ZChange};
use crate::geom;
use crate::profiles::{Firmware, Sequence};
use crate::slicing::Progress;
use glam::{DVec2, DVec3};
use std::fmt::Write as _;

fn substitute(template: &str, job: &FdmJob) -> String {
    let f = &job.filaments[0];
    let pr = &job.printer;
    template
        .replace("{bed_temp}", &format!("{:.0}", f.bed_first))
        .replace("{nozzle_temp-90}", &format!("{:.0}", (f.nozzle_first - 90.0).max(0.0)))
        .replace("{nozzle_temp-50}", &format!("{:.0}", (f.nozzle_first - 50.0).max(0.0)))
        .replace("{nozzle_temp}", &format!("{:.0}", f.nozzle_first))
        .replace("{bed_x}", &format!("{:.1}", pr.bed_x))
        .replace("{bed_y}", &format!("{:.1}", pr.bed_y))
        .replace("{height}", &format!("{:.1}", pr.height))
        .replace("{filament_type}", &f.kind)
        .replace("{layer_height}", &format!("{:.3}", job.process.layer_height))
        .replace("{chamber_temp}", &format!("{:.0}", chamber_temp(job)))
}

/// The warmest chamber any filament of the print asks for; 0 when none does.
fn chamber_temp(job: &FdmJob) -> f32 {
    job.filaments.iter().map(|f| f.chamber_temp).fold(0.0, f32::max)
}

/// Where the models sit on the bed, seen from above, in the slicer's coordinates:
/// (x0, y0, x1, y1).
fn model_bounds(job: &FdmJob) -> Option<[f64; 4]> {
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for o in &job.objects {
        let (lo, hi) = o.mesh.bounds();
        b = [b[0].min(lo.x as f64), b[1].min(lo.y as f64), b[2].max(hi.x as f64), b[3].max(hi.y as f64)];
    }
    (b[0] <= b[2]).then_some(b)
}

/// The printed area on the bed in the printer's coordinates, a little larger than the
/// models, kept on the bed: (x0, y0, x1, y1).
fn print_area(job: &FdmJob, origin: DVec2) -> Option<[f64; 4]> {
    let b = model_bounds(job)?;
    const MARGIN: f64 = 5.0;
    let (bx, by) = (job.printer.bed_x as f64, job.printer.bed_y as f64);
    Some([(b[0] - MARGIN).max(0.0) + origin.x, (b[1] - MARGIN).max(0.0) + origin.y, (b[2] + MARGIN).min(bx) + origin.x, (b[3] + MARGIN).min(by) + origin.y])
}

/// Probe only the printed area: a bare `G29` or `BED_MESH_CALIBRATE` line in the start
/// script gets the area added, in the form the firmware reads.
fn adaptive_mesh(script: &str, fw: Firmware, area: [f64; 4]) -> String {
    let [x0, y0, x1, y1] = area;
    let mut out = String::with_capacity(script.len() + 64);
    for line in script.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']);
        let command = bare.split(';').next().unwrap_or("").trim();
        let comment = &bare[bare.find(';').unwrap_or(bare.len())..];
        let new = match (fw, command.to_ascii_uppercase().as_str()) {
            (Firmware::Klipper, "BED_MESH_CALIBRATE") => Some(format!("BED_MESH_CALIBRATE MESH_MIN={x0:.1},{y0:.1} MESH_MAX={x1:.1},{y1:.1}")),
            (Firmware::RepRap, "G29") => {
                let step = ((x1 - x0).max(y1 - y0) / 5.0).max(10.0);
                Some(format!("M557 X{x0:.1}:{x1:.1} Y{y0:.1}:{y1:.1} S{step:.1}\nG29"))
            }
            (Firmware::Marlin | Firmware::MarlinLegacy, "G29") => Some(format!("G29 L{x0:.0} R{x1:.0} F{y0:.0} B{y1:.0}")),
            _ => None,
        };
        match new {
            Some(n) => {
                out.push_str(&n);
                if !comment.is_empty() {
                    out.push(' ');
                    out.push_str(comment);
                }
                if line.ends_with('\n') {
                    out.push('\n');
                }
            }
            None => out.push_str(line),
        }
    }
    out
}

/// A layer script with the layer's number (from 1) and height filled in.
fn layer_script(w: &mut Writer, template: &str, num: u32, z: f64) -> String {
    let s = substitute(template, w.job).replace("{layer_num}", &num.to_string()).replace("{layer_z}", &format!("{z:.3}"));
    let mut layer = Vars::default();
    layer.num("layer_num", num as f64);
    layer.num("layer_z", z);
    let mut warnings = Vec::new();
    let s = template::fill(&s, &[&layer, &w.script_vars], &mut warnings);
    // The same script runs on every layer: say what's wrong with it once.
    for m in warnings {
        if !w.result.warnings.contains(&m) {
            w.result.warnings.push(m);
        }
    }
    s
}

/// What the printer's scripts can use (see `template`): the names HybridSlicer's own scripts
/// use, so they work inside sums and {if} too, and the names scripts from OrcaSlicer, Bambu
/// Studio and PrusaSlicer use. Layer numbers count from 1, as in `{layer_num}`.
fn script_vars(job: &FdmJob, plan: &Plan, origin: DVec2, tool: usize) -> Vars {
    let pr = &job.printer;
    let p = &job.process;
    let fs = &job.filaments;
    let f = &fs[0];
    let mut v = Vars::default();
    let each = |get: fn(&crate::profiles::Filament) -> f32| fs.iter().map(move |f| get(f) as f64).collect::<Vec<_>>();
    v.num("bed_temp", f.bed_first as f64);
    v.num("nozzle_temp", f.nozzle_first as f64);
    v.num("bed_x", pr.bed_x as f64);
    v.num("bed_y", pr.bed_y as f64);
    v.num("height", pr.height as f64);
    v.num("layer_height", p.layer_height as f64);
    v.num("chamber_temp", chamber_temp(job) as f64);
    v.set("filament_type", template::Value::List(fs.iter().map(|f| template::Value::Text(f.kind.clone())).collect()));
    for name in ["nozzle_temperature", "temperature"] {
        v.nums(name, each(|f| f.nozzle));
    }
    for name in ["nozzle_temperature_initial_layer", "first_layer_temperature"] {
        v.nums(name, each(|f| f.nozzle_first));
    }
    v.nums("bed_temperature", each(|f| f.bed));
    for name in ["bed_temperature_initial_layer", "first_layer_bed_temperature"] {
        v.nums(name, each(|f| f.bed_first));
    }
    v.num("bed_temperature_initial_layer_single", f.bed_first as f64);
    for name in ["initial_extruder", "initial_tool", "current_extruder"] {
        v.num(name, tool as f64);
    }
    for name in ["initial_layer_print_height", "first_layer_height"] {
        v.num(name, p.first_layer_height as f64);
    }
    let tools = (pr.extruders.max(1) as usize).max(fs.len());
    v.nums("nozzle_diameter", (0..tools).map(|t| pr.tool_nozzles.get(t).copied().unwrap_or(pr.nozzle) as f64));
    v.nums("print_bed_min", [origin.x, origin.y]);
    v.nums("print_bed_max", [origin.x + pr.bed_x as f64, origin.y + pr.bed_y as f64]);
    v.num("printable_height", pr.height as f64);
    v.num("travel_speed", p.speed_travel as f64);
    // Orca's own nozzle height correction; HybridSlicer has none.
    v.num("z_offset", 0.0);
    v.num("max_layer_z", plan.layers.last().map(|l| l.z).unwrap_or(0.0) + plan.z_shift);
    v.num("total_layer_count", (plan.layers.len() + plan.raft.len()) as f64);
    v.text("printer_model", &pr.name);
    if let (Some(b), Some(a)) = (model_bounds(job), print_area(job, origin)) {
        v.nums("first_layer_print_min", [b[0] + origin.x, b[1] + origin.y]);
        v.nums("first_layer_print_max", [b[2] + origin.x, b[3] + origin.y]);
        v.nums("adaptive_bed_mesh_min", [a[0], a[1]]);
        v.nums("adaptive_bed_mesh_max", [a[2], a[3]]);
        for (name, x) in [("print_min_x", a[0]), ("print_min_y", a[1]), ("print_max_x", a[2]), ("print_max_y", a[3])] {
            v.num(name, x);
        }
        // About one probe point every 50 mm. Klipper's bicubic mesh needs at least four
        // points each way and its lagrange mesh at most six, so pick the one that fits.
        let count = |span: f64| ((span / 50.0).ceil() + 1.0).clamp(3.0, 7.0);
        let (mut nx, mut ny) = (count(a[2] - a[0]), count(a[3] - a[1]));
        let bicubic = nx.min(ny) >= 4.0;
        if !bicubic {
            (nx, ny) = (nx.min(6.0), ny.min(6.0));
        }
        v.nums("bed_mesh_probe_count", [nx, ny]);
        v.text("bed_mesh_algo", if bicubic { "bicubic" } else { "lagrange" });
    }
    v
}

/// The name to offer when saving the print, from the printer's template.
pub fn file_name(job: &FdmJob, total_time: f32, fallback: &str) -> String {
    let t = job.printer.file_name.trim();
    if t.is_empty() {
        return fallback.to_string();
    }
    let s = total_time.max(0.0) as u64;
    let name = substitute(t, job)
        .replace("{name}", fallback)
        .replace("{print_time}", &format!("{}h{:02}m", s / 3600, s % 3600 / 60))
        .replace("{nozzle}", &format!("{:.1}", job.printer.nozzle))
        .replace("{printer}", &job.printer.name);
    name.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c }).collect()
}

pub(super) fn base64(bytes: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len() * 4 / 3 + 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

struct Tower {
    min: DVec2,
    width: f64,
    depth: f64,
    enabled: bool,
    last_change_layer: i64,
    /// The most any change purges: a change of this size gets the densest purge lines.
    volume_max: f64,
    /// Width of the extra loops round the first layer, mm.
    base: f64,
    /// Length of the corner fins, mm; 0 for none.
    rib: f64,
}

impl Tower {
    fn emit(&self, w: &mut Writer, z: f64, h: f64, layer: usize, purge: Option<f64>) {
        if !self.enabled || layer as i64 > self.last_change_layer {
            return;
        }
        let lw = w.job.process.line_width as f64;
        let s = bead_spacing(lw, h);
        let max = self.min + DVec2::new(self.width, self.depth);
        let ring = geom::rect(self.min, max);
        let wall = ExPath::closed(geom::path_to_mm(&ring), lw, Feature::PrimeTower);
        w.emit_path(&wall, z, h, 1.0, None);
        if layer == 0 && self.base > 0.0 {
            let loops = (self.base / s).ceil() as usize;
            for k in 1..=loops {
                let d = DVec2::splat(k as f64 * s);
                let ring = geom::rect(self.min - d, max + d);
                w.emit_path(&ExPath::closed(geom::path_to_mm(&ring), lw, Feature::PrimeTower), z, h, 1.0, None);
            }
        }
        if self.rib > 0.0 {
            // A fin out from each corner along its diagonal: two lines side by side.
            for (corner, out) in [(self.min, DVec2::new(-1.0, -1.0)), (DVec2::new(max.x, self.min.y), DVec2::new(1.0, -1.0)), (max, DVec2::new(1.0, 1.0)), (DVec2::new(self.min.x, max.y), DVec2::new(-1.0, 1.0))] {
                let dir = out.normalize();
                let side = dir.perp() * s * 0.5;
                let tip = corner + dir * self.rib;
                let fin = vec![corner + side, tip + side, tip - side, corner - side];
                w.emit_path(&ExPath::open(fin, lw, Feature::PrimeTower), z, h, 1.0, None);
            }
        }
        let spacing = match purge {
            Some(v) => s * (self.volume_max / v.max(1.0)).clamp(1.0, 5.0),
            None => s * 5.0,
        };
        let (y0, y1) = (self.min.y + s, max.y - s);
        let mut y = y0;
        let mut flip = layer % 2 == 0;
        let inset = lw;
        let mut pts = Vec::new();
        while y < y1 {
            let a = DVec2::new(self.min.x + inset, y);
            let b = DVec2::new(max.x - inset, y);
            let (s0, e0) = if flip { (b, a) } else { (a, b) };
            pts.push(s0);
            pts.push(e0);
            flip = !flip;
            y += spacing;
        }
        if pts.len() >= 2 {
            let path = ExPath::open(pts, lw, Feature::PrimeTower);
            w.emit_path(&path, z, h, 1.0, None);
        }
    }
}

/// Every tool an object needs on one layer, from the extrusions it has there.
fn tools_at(job: &FdmJob, plan: &Plan, oi: usize, li: usize) -> Vec<usize> {
    let last = job.filaments.len().saturating_sub(1);
    let obj = &job.objects[oi];
    let ol = &plan.objects[oi][li];
    let mut out: Vec<usize> = Vec::new();
    let mut add = |f: Feature| {
        let t = obj.tool_for(f, last);
        if !out.contains(&t) {
            out.push(t);
        }
    };
    for p in &ol.support {
        add(p.feature);
    }
    for isl in &ol.islands {
        for p in isl.walls.iter().flatten().chain(&isl.thin).chain(&isl.fill).chain(&isl.ironing) {
            add(p.feature);
        }
    }
    out
}

fn place_tower(job: &FdmJob, plan: &Plan, tools: &[usize], warnings: &mut Vec<String>) -> Tower {
    let printer = &job.printer;
    let p = &job.process;
    let multi = tools.len() > 1;
    // A prime tower runs up to the last layer that changes tool.
    let mut last_change_layer = -1i64;
    if multi {
        // The tool in the nozzle as the layers go by; each layer starts with it.
        let mut loaded: Option<usize> = None;
        for i in 0..plan.layers.len() {
            let mut here: Vec<usize> = (0..job.objects.len()).flat_map(|oi| tools_at(job, plan, oi, i)).collect();
            here.sort_unstable();
            here.dedup();
            if here.is_empty() {
                continue;
            }
            // A change within the layer, or onto a different tool than the layer before
            // ended with (a mixed filament changes tool on every layer).
            if here.len() > 1 || loaded.is_some_and(|t| !here.contains(&t)) {
                last_change_layer = i as i64;
            }
            let first = loaded.filter(|t| here.contains(t)).unwrap_or(here[0]);
            loaded = here.iter().rev().find(|t| **t != first).copied().or(Some(first));
        }
    }
    let base_h = p.layer_height as f64;
    let lw = p.line_width as f64;
    let depth = {
        let s = bead_spacing(lw, base_h);
        let line = p.flush_max(job.filaments.len()) as f64 / bead_area(lw, base_h);
        let raw = line * s / (p.tower_width as f64).max(5.0);
        (raw * tools.len().saturating_sub(1).max(1) as f64 + s * 2.0).clamp(6.0, 120.0)
    };
    let width = p.tower_width as f64;
    let mut tower = Tower {
        min: DVec2::new(
            (p.tower_x as f64).clamp(0.0, (printer.bed_x as f64 - width).max(0.0)),
            (p.tower_y as f64).clamp(0.0, (printer.bed_y as f64 - depth).max(0.0)),
        ),
        width,
        depth,
        enabled: multi && p.prime_tower && p.sequence == Sequence::ByLayer,
        last_change_layer,
        volume_max: p.flush_max(job.filaments.len()) as f64,
        base: p.tower_brim.max(0.0) as f64,
        rib: if p.tower_ribs { (width.min(depth) * 0.5).clamp(2.0, 10.0) } else { 0.0 },
    };
    // The base and fins reach past the tower; keep them off the parts too.
    let reach = 3.0 + tower.base.max(tower.rib * std::f64::consts::FRAC_1_SQRT_2);
    if tower.enabled {
        // Keep the tower off the parts by moving it when it would collide.
        let boxes: Vec<(DVec2, DVec2)> = job
            .objects
            .iter()
            .map(|o| {
                let (a, b) = o.mesh.bounds();
                (DVec2::new(a.x as f64, a.y as f64), DVec2::new(b.x as f64, b.y as f64))
            })
            .collect();
        let collides = |m: DVec2| {
            let mx = m + DVec2::new(width, depth);
            boxes.iter().any(|(a, b)| m.x < b.x + reach && mx.x > a.x - reach && m.y < b.y + reach && mx.y > a.y - reach)
        };
        if collides(tower.min) {
            // Clear of the bed's edge, base and fins included.
            let e = 5.0 + (reach - 3.0);
            let free = [
                DVec2::new(e, e),
                DVec2::new(printer.bed_x as f64 - width - e, e),
                DVec2::new(e, printer.bed_y as f64 - depth - e),
                DVec2::new(printer.bed_x as f64 - width - e, printer.bed_y as f64 - depth - e),
            ]
            .into_iter()
            .find(|c| c.x >= 0.0 && c.y >= 0.0 && !collides(*c));
            match free {
                Some(c) => tower.min = c,
                None => warnings.push("The prime tower overlaps a part. Move the parts apart or shrink the tower.".into()),
            }
        }
    }
    tower
}

fn check_fit(job: &FdmJob, plan: &Plan, warnings: &mut Vec<String>) {
    let printer = &job.printer;
    let z_top = plan.layers.last().map(|l| l.z).unwrap_or(0.0) + plan.z_shift;
    if z_top > printer.height as f64 + 1e-3 {
        warnings.push(format!(
            "The print is {:.1} mm tall, more than this printer's {:.0} mm.",
            z_top, printer.height
        ));
    }
    let outside = job.objects.iter().any(|o| {
        let (a, b) = o.mesh.bounds();
        a.x < -0.01 || a.y < -0.01 || b.x > printer.bed_x + 0.01 || b.y > printer.bed_y + 0.01
    });
    if outside {
        warnings.push("Part of the model sits outside the printer's bed.".into());
    }
    if job.process.sequence == Sequence::ByObject
        && job.objects.len() > 1
        && job.objects.iter().any(|o| o.mesh.bounds().1.z > 20.0)
    {
        warnings.push("Printing one object at a time: make sure the print head can pass finished parts.".into());
    }
}

fn file_header(job: &FdmJob, plan: &Plan) -> String {
    let printer = &job.printer;
    let p = &job.process;
    let mut header = String::with_capacity(4096);
    let _ = writeln!(header, "; generated by HybridSlicer {} (author: Jürgen Könnemann)", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(header, "; printer: {}", printer.name);
    let _ = writeln!(header, "; process: {}", p.name);
    let _ = writeln!(header, "; filament: {}", job.filaments.iter().map(|f| f.name.clone()).collect::<Vec<_>>().join(", "));
    let _ = writeln!(header, "; layer_height = {:.3}", p.layer_height);
    let _ = writeln!(header, "; first_layer_height = {:.3}", p.first_layer_height);
    let _ = writeln!(header, "; nozzle_diameter = {:.2}", printer.nozzle);
    let _ = writeln!(header, "; total layers = {}", plan.layers.len() + plan.raft.len());
    for t in job.thumbnails.iter().filter(|t| t.format != ThumbFormat::BttTft) {
        if let Some(block) = thumbnails::gcode_block(t) {
            header.push_str(&block);
        }
    }
    header
}

/// The printer's own lines around a layer change: one set before the nozzle rises,
/// the other once it is at the new height.
fn layer_scripts(w: &mut Writer, num: u32, z: f64) {
    let job = w.job;
    let pr = &job.printer;
    if !pr.before_layer_gcode.trim().is_empty() {
        let s = layer_script(w, &pr.before_layer_gcode, num, z);
        let _ = writeln!(w.chunk, "{}", s.trim_end());
    }
    if !pr.layer_gcode.trim().is_empty() {
        let s = layer_script(w, &pr.layer_gcode, num, z);
        // Above the new layer is as wrong as below it: the script expects the layer's height.
        if (w.pos.z - z).abs() > 1e-6 {
            w.retract();
            let up = DVec3::new(w.pos.x, w.pos.y, z);
            let first = w.last_written.is_none() && !w.moves.iter().any(|m| matches!(m, Mv::Travel { .. } | Mv::Ext { .. }));
            if first {
                // Nothing is written yet, so the writer has no position to move from.
                w.moves.push(Mv::Raw(format!("G1 Z{z:.3} F1800")));
            } else {
                w.moves.push(Mv::Travel { to: up, speed: 30.0 });
            }
            w.pos = up;
        }
        w.moves.push(Mv::Raw(s.trim_end().to_string()));
    }
}

fn apply_layer_action(w: &mut Writer, action: &LayerAction, printer: &crate::profiles::FdmPrinter, layer: u32) {
    let (what, text) = match &action.kind {
        LayerActionKind::Pause => {
            let own = printer.pause_gcode.trim();
            ("pause", if own.is_empty() { printer.firmware.pause_command() } else { own })
        }
        LayerActionKind::FilamentChange => {
            let own = printer.filament_change_gcode.trim();
            ("filament change", if own.is_empty() { printer.firmware.filament_change_command() } else { own })
        }
        LayerActionKind::Gcode(s) => ("custom G-code", s.trim()),
    };
    let _ = writeln!(w.chunk, "; {what} before layer {layer} ({:.2} mm)", action.z);
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let _ = writeln!(w.chunk, "{line}");
    }
}

fn apply_z_change(w: &mut Writer, change: ZChange, firmware: Firmware) {
    match change {
        ZChange::Temperature(t) => {
            let _ = writeln!(w.chunk, "M104 S{t:.0} ; calibration step");
            let idx = w.tool.min(w.temp.len() - 1);
            w.temp[idx] = t as f64;
        }
        ZChange::PressureAdvance(k) => pressure_advance_line(&mut w.chunk, firmware, k),
        ZChange::Retraction(l) => {
            let _ = writeln!(w.chunk, "; calibration: retraction {l:.2} mm");
            w.retract_len = l as f64;
        }
        ZChange::Volumetric(v) => {
            let _ = writeln!(w.chunk, "; calibration: {v:.1} mm3/s");
            w.volumetric_override = Some(v as f64);
        }
        ZChange::Speed(v) => {
            let _ = writeln!(w.chunk, "; calibration: {v:.0} mm/s");
            w.speed_override = Some(v as f64);
        }
        ZChange::ShaperFrequency(f) => {
            let _ = match firmware {
                Firmware::Klipper => writeln!(w.chunk, "SET_INPUT_SHAPER SHAPER_FREQ_X={f:.1} SHAPER_FREQ_Y={f:.1} ; calibration step"),
                Firmware::Marlin | Firmware::RepRap => writeln!(w.chunk, "M593 F{f:.1} ; calibration step"),
                _ => writeln!(w.chunk, "; calibration step: this firmware has no input shaping"),
            };
        }
        ZChange::ShaperDamping(d) => {
            let _ = match firmware {
                Firmware::Klipper => writeln!(w.chunk, "SET_INPUT_SHAPER DAMPING_RATIO_X={d:.3} DAMPING_RATIO_Y={d:.3} ; calibration step"),
                Firmware::Marlin => writeln!(w.chunk, "M593 D{d:.3} ; calibration step"),
                Firmware::RepRap => writeln!(w.chunk, "M593 S{d:.3} ; calibration step"),
                _ => writeln!(w.chunk, "; calibration step: this firmware has no input shaping"),
            };
        }
        ZChange::Cornering(v) => {
            let _ = match firmware {
                Firmware::Klipper => writeln!(w.chunk, "SET_VELOCITY_LIMIT SQUARE_CORNER_VELOCITY={v:.1} ; calibration step"),
                Firmware::Marlin => {
                    // Jerk for printers that use it; junction deviation, its counterpart, for those that don't.
                    let accel = w.job.printer.max_accel.max(100.0);
                    writeln!(w.chunk, "M205 X{v:.1} Y{v:.1} J{:.3} ; calibration step", 0.4 * v * v / accel)
                }
                Firmware::RepRap => writeln!(w.chunk, "M566 X{:.0} Y{:.0} ; calibration step, mm/min", v * 60.0, v * 60.0),
                Firmware::MarlinLegacy => writeln!(w.chunk, "M205 X{v:.1} Y{v:.1} ; calibration step"),
                Firmware::Repetier => writeln!(w.chunk, "M207 X{v:.1} ; calibration step"),
                Firmware::Smoothie => {
                    let accel = w.job.printer.max_accel.max(100.0);
                    writeln!(w.chunk, "M205 X{:.3} ; calibration step, junction deviation", 0.4 * v * v / accel)
                }
            };
        }
    }
}

pub fn write(job: &FdmJob, plan: &Plan, progress: &Progress) -> Result<FdmResult, String> {
    let printer = &job.printer;
    let p = &job.process;
    let origin = if printer.origin_center {
        DVec2::new(-printer.bed_x as f64 * 0.5, -printer.bed_y as f64 * 0.5)
    } else {
        DVec2::ZERO
    };
    let last_tool = job.filaments.len() - 1;
    let tool_of = |oi: usize| job.objects[oi].extruder.min(last_tool);
    let start_tool = if job.objects.is_empty() { 0 } else { tool_of(0) };
    let mut w = Writer {
        job,
        script_vars: script_vars(job, plan, origin, start_tool),
        moves: Vec::with_capacity(1024),
        pos: DVec3::ZERO,
        tool: start_tool,
        tool_before: start_tool,
        retracted: false,
        retract_len: printer.retract_length as f64,
        temp: job.filaments.iter().map(|f| f.nozzle_first as f64).collect(),
        fan_override: None,
        volumetric_override: None,
        speed_override: None,
        object_pa: None,
        // Adaptive pressure advance, unless a calibration sets its own values.
        pa_models: if job.objects.iter().any(|o| o.pressure_advance.is_some()) || job.z_changes.iter().any(|z| matches!(z.1, ZChange::PressureAdvance(_))) {
            Vec::new()
        } else {
            job.filaments.iter().map(|f| f.adaptive_pa.then(|| super::flow::PaModel::parse(&f.pa_points)).flatten()).collect()
        },
        last_pa: None,
        small_area: if job.process.small_area_flow { super::flow::small_area_curve(&job.process.small_area_curve) } else { Vec::new() },
        last_fan: -1.0,
        last_accel: -1.0,
        feed: -1.0,
        e_abs: 0.0,
        tool_changes: 0,
        chunk: String::with_capacity(1 << 16),
        current_feature: None,
        result: FdmResult::default(),
        wipe_trail: Vec::new(),
        layer_index: 0,
        origin,
        seam_anchor: None,
        seam_loop_counter: 88172645463393265,
        last_written: None,
        tier_speed: None,
        curled: false,
        // Z contouring moves the nozzle up and down inside a layer by up to this much.
        layer_top: None,
        contour_slack: if job.process.zaa_enabled { job.process.layer_height as f64 + 0.1 } else { 0.0 },
    };

    let tools_used: Vec<usize> = {
        let mut t: Vec<usize> = (0..job.objects.len())
            .flat_map(|oi| job.objects[oi].tools_used().into_iter().map(|t| t.min(last_tool)))
            .collect();
        t.sort_unstable();
        t.dedup();
        t
    };
    let multi = tools_used.len() > 1;
    if multi && (printer.extruders as usize) < tools_used.len() {
        w.result.warnings.push(format!(
            "This print uses {} filaments but the printer has {} tool(s).",
            tools_used.len(),
            printer.extruders
        ));
    }
    let tower = place_tower(job, plan, &tools_used, &mut w.result.warnings);
    check_fit(job, plan, &mut w.result.warnings);

    let header = file_header(job, plan);
    let mut start = String::new();
    let chamber = chamber_temp(job);
    if chamber > 0.0 {
        // Start warming the chamber first; it takes the longest.
        let _ = writeln!(start, "M141 S{chamber:.0} ; chamber");
    }
    let mut script = substitute(&printer.start_gcode, job);
    if let Some(a) = print_area(job, origin) {
        script = script.replace("{print_min_x}", &format!("{:.1}", a[0])).replace("{print_min_y}", &format!("{:.1}", a[1])).replace("{print_max_x}", &format!("{:.1}", a[2])).replace("{print_max_y}", &format!("{:.1}", a[3]));
        if printer.adaptive_mesh {
            script = adaptive_mesh(&script, printer.firmware, a);
        }
    }
    let script = template::fill(&script, &[&w.script_vars], &mut w.result.warnings);
    let end_script = template::fill(&substitute(&printer.end_gcode, job), &[&w.script_vars], &mut w.result.warnings);
    start.push_str(&script);
    start.push('\n');
    start.push_str("G90\n");
    start.push_str(if printer.relative_e { "M83\n" } else { "M82\n" });
    start.push_str("G92 E0\n");
    if w.tool != 0 {
        let _ = writeln!(start, "T{}", w.tool);
    }
    if printer.emit_limits {
        limit_lines(&mut start, printer);
    }
    shaper_lines(&mut start, printer.firmware, printer.shaper_freq_x, printer.shaper_freq_y);
    if printer.label_objects && printer.firmware == Firmware::Klipper {
        for (oi, o) in job.objects.iter().enumerate() {
            let _ = writeln!(start, "EXCLUDE_OBJECT_DEFINE NAME={}", object_label(oi, &o.name));
        }
    }
    if let Some(f) = job.filaments.get(w.tool) {
        if f.pressure_advance > 0.0 {
            pressure_advance_line(&mut start, printer.firmware, f.pressure_advance);
        }
    }

    let mut chunks: Vec<(String, f32)> = Vec::with_capacity(plan.layers.len() + plan.raft.len() + 2);

    // Raft below the model.
    for (ri, (z, h, paths)) in plan.raft.iter().enumerate() {
        w.layer_index = 0;
        w.chunk.clear();
        w.current_feature = None;
        let _ = writeln!(w.chunk, ";LAYER_CHANGE\n;Z:{z:.3}\n;HEIGHT:{h:.3}");
        layer_scripts(&mut w, ri as u32 + 1, *z);
        for path in paths {
            w.emit_path(path, *z, *h, 1.0, None);
        }
        let t_before = w.result.total_time;
        w.finish_layer(ri as u32, *h);
        chunks.push((std::mem::take(&mut w.chunk), w.result.total_time - t_before));
    }

    let raft_layers = plan.raft.len() as u32;
    let mut pending_z: Vec<(f32, ZChange)> = job.z_changes.clone();
    pending_z.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut next_z = 0usize;
    let mut pending_actions: Vec<LayerAction> = job.layer_actions.clone();
    pending_actions.sort_by(|a, b| a.z.total_cmp(&b.z));
    let mut next_action = 0usize;

    let order: Vec<Vec<usize>> = if p.sequence == Sequence::ByObject && job.objects.len() > 1 {
        (0..job.objects.len()).map(|oi| vec![oi]).collect()
    } else {
        vec![(0..job.objects.len()).collect()]
    };

    let mut finished = 0usize;
    let total_work = (plan.layers.len() * order.len()).max(1);
    let mut skirt_done = false;
    let mut previous_group_top = 0.0f64;
    for objs in &order {
        let (mut bmin, mut bmax) = (glam::Vec3::splat(f32::MAX), glam::Vec3::splat(f32::MIN));
        for oi in objs {
            let (a, b) = job.objects[*oi].mesh.bounds();
            bmin = bmin.min(a);
            bmax = bmax.max(b);
        }
        w.seam_anchor = Some(DVec2::new(
            ((bmin.x + bmax.x) * 0.5 + (bmax.x - bmin.x) * 0.45) as f64,
            bmax.y as f64 + 20.0,
        ));
        if order.len() > 1 && previous_group_top > 0.0 {
            // Clear finished parts before heading to the next one.
            let safe = previous_group_top + plan.z_shift + 2.0;
            if safe > w.pos.z {
                w.retract();
                let lifted = DVec3::new(w.pos.x, w.pos.y, safe);
                w.moves.push(Mv::Travel { to: lifted, speed: 30.0 });
                w.pos = lifted;
            }
        }

        for li in 0..plan.layers.len() {
            let layer = &plan.layers[li];
            let z = layer.z + plan.z_shift;
            let h = if li == 0 && plan.z_shift > 0.0 { layer.height + 0.05 } else { layer.height };
            let has_work = |oi: &usize| {
                let ol = &plan.objects[*oi][li];
                !ol.islands.is_empty() || !ol.support.is_empty()
            };
            let any = objs.iter().any(has_work) || (tower.enabled && li as i64 <= tower.last_change_layer);
            if !any {
                finished += 1;
                continue;
            }
            w.layer_index = li + raft_layers as usize;
            w.tool_before = w.tool;
            w.chunk.clear();
            let display_layer = li as u32 + raft_layers;
            let _ = writeln!(w.chunk, ";LAYER_CHANGE\n;Z:{z:.3}\n;HEIGHT:{h:.3}");
            w.current_feature = None;
            layer_scripts(&mut w, display_layer + 1, z);
            if printer.firmware == Firmware::Klipper {
                let _ = writeln!(w.chunk, "SET_PRINT_STATS_INFO CURRENT_LAYER={}", display_layer + 1);
            }

            // First-layer temperatures back off on layer two.
            if li == 1 {
                for (ti, f) in job.filaments.iter().enumerate() {
                    if tools_used.contains(&ti) && (f.nozzle - f.nozzle_first).abs() > 0.1 {
                        let _ = writeln!(w.chunk, "M104 S{:.0}{}", f.nozzle, if multi { format!(" T{ti}") } else { String::new() });
                        w.temp[ti] = f.nozzle as f64;
                    }
                }
                let f = &job.filaments[w.tool.min(last_tool)];
                if (f.bed - f.bed_first).abs() > 0.1 {
                    let _ = writeln!(w.chunk, "M140 S{:.0}", f.bed);
                }
            }
            // Calibration changes.
            while next_z < pending_z.len() && pending_z[next_z].0 as f64 <= layer.z + 1e-3 {
                apply_z_change(&mut w, pending_z[next_z].1, printer.firmware);
                next_z += 1;
            }
            // Pauses, filament changes and G-code the user put in front of this layer.
            while next_action < pending_actions.len() && pending_actions[next_action].z as f64 <= layer.z + 1e-3 {
                apply_layer_action(&mut w, &pending_actions[next_action], printer, display_layer + 1);
                next_action += 1;
            }

            // A model's own skirt, printing one model after another.
            if li == 0 {
                for oi in objs {
                    for a in plan.object_skirts.get(*oi).into_iter().flatten() {
                        w.emit_path(a, z, h, 1.0, None);
                    }
                }
            }
            // Skirt and brim only on the very first layer.
            if li == 0 && !skirt_done {
                skirt_done = true;
                for a in &plan.adhesion {
                    w.emit_path(a, z, h, 1.0, None);
                }
            }
            // A taller skirt or a draft shield carries on above the first layer. Printing one
            // model after another, it would stand in the way of the nozzle, so it stays one layer.
            if li > 0 && li < plan.skirt_layers && order.len() == 1 {
                for a in &plan.skirt_up {
                    w.emit_path(a, z, h, 1.0, None);
                }
            }

            // Print with the tool already loaded first.
            let mut tools_this: Vec<usize> = objs.iter().flat_map(|oi| tools_at(job, plan, *oi, li)).collect();
            tools_this.sort_unstable();
            tools_this.dedup();
            if let Some(pos) = tools_this.iter().position(|t| *t == w.tool) {
                tools_this.swap(0, pos);
            }
            if tools_this.is_empty() {
                tools_this.push(w.tool);
            }

            let _t_moves = super::span("writer plan moves (travel, seams, combing)");
            let mut tower_done = false;
            let spiral_active = plan.spiral_from.map(|s| li >= s).unwrap_or(false);
            let first_spiral = plan.spiral_from.map(|s| li == s).unwrap_or(false);
            for tool in tools_this.iter() {
                let mut deferred: Option<f64> = None;
                if *tool != w.tool {
                    w.retract();
                    let lifted = DVec3::new(w.pos.x, w.pos.y, z + (printer.z_hop as f64).max(0.2));
                    w.moves.push(Mv::Travel { to: lifted, speed: 30.0 });
                    w.pos = lifted;
                    let mut raw = String::new();
                    if !printer.tool_change_gcode.is_empty() {
                        raw.push_str(&printer.tool_change_gcode.replace("{tool}", &tool.to_string()));
                        raw.push('\n');
                    }
                    let _ = writeln!(raw, "T{tool}");
                    let f = &job.filaments[*tool];
                    let temp_now = if li == 0 { f.nozzle_first } else { f.nozzle };
                    let _ = writeln!(raw, "M109 S{temp_now:.0}");
                    if f.pressure_advance > 0.0 {
                        pressure_advance_line(&mut raw, printer.firmware, f.pressure_advance);
                    }
                    let _ = write!(raw, ";TOOL:{tool}");
                    w.moves.push(Mv::Raw(raw));
                    let from_tool = w.tool;
                    w.tool = *tool;
                    w.tool_changes += 1;
                    w.wipe_trail.clear();
                    // Purge the old colour on the tower before printing.
                    let flush = job.process.flush_between(from_tool, *tool, job.filaments.len()) as f64;
                    if tower.enabled && (job.process.purge_into_infill || job.process.purge_into_support) {
                        // The tower waits until support and infill have taken their part.
                        deferred = Some(flush);
                    } else if tower.enabled {
                        w.current_feature = None;
                        tower.emit(&mut w, z, h, li, Some(flush));
                        tower_done = true;
                    }
                }
                // Supports first, so the model lands on something.
                let mut taken = 0.0;
                for oi in objs {
                    let ol = &plan.objects[*oi][li];
                    for path in &ol.support {
                        if job.objects[*oi].tool_for(path.feature, last_tool) == *tool {
                            w.emit_path(path, z, h, 1.0, ol.comb_support.as_ref());
                            if deferred.is_some() && job.process.purge_into_support && path.feature == Feature::Support {
                                taken += super::path_volume(path, h);
                            }
                        }
                    }
                }
                // Then this filament's sparse infill, which hides the old colour inside the part.
                let infill_first = deferred.is_some() && job.process.purge_into_infill && !spiral_active;
                if infill_first {
                    for oi in objs {
                        let obj = &job.objects[*oi];
                        if obj.tool_for(Feature::SparseInfill, last_tool) != *tool {
                            continue;
                        }
                        let flow = obj.flow as f64;
                        for island in &plan.objects[*oi][li].islands {
                            let fill: f64 = island.fill.iter().filter(|p| p.feature == Feature::SparseInfill).map(|p| super::path_volume(p, h) * flow).sum();
                            if fill > 0.0 {
                                w.emit_island(island, z, h, flow, &|f| f == Feature::SparseInfill);
                                taken += fill;
                            }
                        }
                    }
                }
                if let Some(flush) = deferred.take() {
                    let rest = (flush - taken).max(0.0);
                    w.result.purge_saved += (flush - rest) as f32;
                    w.current_feature = None;
                    tower.emit(&mut w, z, h, li, Some(rest));
                    tower_done = true;
                }
                // Visit objects and their islands, nearest first. Each pass only
                // prints what this tool is set to print.
                let mut todo: Vec<(usize, usize)> = Vec::new();
                for oi in objs {
                    let obj = &job.objects[*oi];
                    for (k, isl) in plan.objects[*oi][li].islands.iter().enumerate() {
                        let wanted = if spiral_active {
                            obj.tool_for(Feature::OuterWall, last_tool) == *tool
                        } else {
                            isl.walls
                                .iter()
                                .flatten()
                                .chain(&isl.thin)
                                .chain(&isl.fill)
                                .chain(&isl.ironing)
                                .any(|p| obj.tool_for(p.feature, last_tool) == *tool)
                        };
                        if wanted {
                            todo.push((*oi, k));
                        }
                    }
                }
                while !todo.is_empty() {
                    let here = DVec2::new(w.pos.x, w.pos.y);
                    let mut bi = 0;
                    let mut bd = f64::MAX;
                    for (i, (oi, k)) in todo.iter().enumerate() {
                        let d = plan.objects[*oi][li].islands[*k].center.distance_squared(here);
                        if d < bd {
                            bd = d;
                            bi = i;
                        }
                    }
                    let (oi, k) = todo.swap_remove(bi);
                    let island = &plan.objects[oi][li].islands[k];
                    let flow = job.objects[oi].flow as f64;
                    if spiral_active {
                        w.emit_spiral(island, z, h, flow, first_spiral);
                    } else {
                        // Text that belongs among this object's moves goes into the move list,
                        // which becomes text only when the layer is finished.
                        let labelled = printer.label_objects;
                        let mut before = String::new();
                        if labelled {
                            object_marker(&mut before, printer.firmware, oi, &job.objects[oi].name, true);
                        }
                        let obj = &job.objects[oi];
                        if let Some(k) = obj.pressure_advance {
                            if w.object_pa != Some(k) {
                                pressure_advance_line(&mut before, printer.firmware, k);
                                w.object_pa = Some(k);
                            }
                        }
                        if !before.is_empty() {
                            w.moves.push(Mv::Raw(before));
                        }
                        w.emit_island(island, z, h, flow, &|f| obj.tool_for(f, last_tool) == *tool && !(infill_first && f == Feature::SparseInfill));
                        if labelled {
                            let mut after = String::new();
                            object_marker(&mut after, printer.firmware, oi, &job.objects[oi].name, false);
                            w.moves.push(Mv::Raw(after));
                        }
                    }
                }
            }
            // Even layers without a change keep the tower growing evenly.
            if tower.enabled && !tower_done {
                w.current_feature = None;
                tower.emit(&mut w, z, h, li, None);
            }

            drop(_t_moves);
            let t_before = w.result.total_time;
            let _t = super::span("writer finish_layer (estimate, text, preview)");
            if w.contour_slack > 0.0 {
                w.layer_top = Some(z);
            }
            w.finish_layer(display_layer, h);
            drop(_t);
            chunks.push((std::mem::take(&mut w.chunk), w.result.total_time - t_before));
            finished += 1;
            if finished % 16 == 0 {
                progress.set(
                    0.86 + 0.12 * finished as f32 / total_work as f32,
                    "Writing printer instructions",
                );
                if progress.cancelled() {
                    return Err("Cancelled".into());
                }
            }
        }
        previous_group_top = plan.layers.last().map(|l| l.z).unwrap_or(0.0).max(previous_group_top);
    }

    let mut result = std::mem::take(&mut w.result);
    result.tool_changes = w.tool_changes;
    finish_totals(job, &mut result);
    if !job.printer.file_name.trim().is_empty() {
        let first = job.objects.first().map(|o| o.name.as_str()).unwrap_or("print");
        result.file_name = file_name(job, result.total_time, first);
    }
    gather_layers(&mut result);

    // Stitch the file together, now that the total time is known.
    let total_seconds = result.total_time;
    let mut out = String::with_capacity(header.len() + start.len() + chunks.iter().map(|c| c.0.len() + 40).sum::<usize>() + 2048);
    // BTT's touch screens read their picture only from the very top of the file.
    for t in job.thumbnails.iter().filter(|t| t.format == ThumbFormat::BttTft) {
        out.push_str(&thumbnails::gcode_block(t).unwrap_or_default());
    }
    let _ = writeln!(out, "; estimated printing time = {}", format_time(total_seconds));
    let mm_total: f32 = result.filament_mm.iter().sum();
    let g_total: f32 = result.filament_g.iter().sum();
    let _ = writeln!(out, "; filament used [mm] = {mm_total:.1}");
    let _ = writeln!(out, "; filament used [g] = {g_total:.2}");
    out.push_str(&header);
    out.push_str(&start);
    let mut done = 0.0f32;
    for (text, t) in &chunks {
        let pct = (done / total_seconds.max(1.0) * 100.0) as u32;
        let left = ((total_seconds - done).max(0.0) / 60.0).ceil() as u32;
        let _ = writeln!(out, "M73 P{pct} R{left}");
        out.push_str(text);
        done += *t;
    }
    let _ = writeln!(out, "M73 P100 R0");
    out.push_str(&end_script);
    out.push('\n');
    result.gcode = out;
    Ok(result)
}

fn finish_totals(job: &FdmJob, result: &mut FdmResult) {
    let mut e_mm3 = vec![0f64; job.filaments.len()];
    for s in &result.segs {
        if s.feature == Feature::Travel as u32 {
            continue;
        }
        let len = (glam::Vec3::from(s.a) - glam::Vec3::from(s.b)).length() as f64;
        // Flow is mm³/s at speed mm/s, so flow / speed is the bead area.
        let area = s.flow as f64 / (s.speed as f64).max(1e-3);
        e_mm3[(s.tool as usize).min(job.filaments.len() - 1)] += len * area;
    }
    let mut cost = 0.0f32;
    let mut grams = vec![0f32; job.filaments.len()];
    let mut filament_mm = vec![0f32; job.filaments.len()];
    for (i, f) in job.filaments.iter().enumerate() {
        let d = f.diameter as f64;
        let area = std::f64::consts::PI * d * d / 4.0;
        filament_mm[i] = (e_mm3[i] / area * f.flow as f64) as f32;
        grams[i] = (e_mm3[i] * f.density as f64 / 1000.0) as f32;
        cost += grams[i] / 1000.0 * f.cost_per_kg;
    }
    result.filament_mm = filament_mm;
    result.filament_g = grams;
    result.cost = cost;
}

/// Layers for the preview need their segments gathered together.
fn gather_layers(result: &mut FdmResult) {
    let mut segs = std::mem::take(&mut result.segs);
    segs.sort_by_key(|s| s.layer);
    let mut i = 0usize;
    while i < segs.len() {
        let layer = segs[i].layer as usize;
        let mut j = i;
        while j < segs.len() && segs[j].layer as usize == layer {
            j += 1;
        }
        if let Some(l) = result.layers.get_mut(layer) {
            l.first_seg = i as u32;
            l.seg_count = (j - i) as u32;
        }
        i = j;
    }
    result.segs = segs;
}

/// A name Klipper accepts: letters, digits and underscores only.
fn object_label(index: usize, name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!("{clean}_{index}")
}

/// Tell the printer which object the following lines belong to.
fn object_marker(out: &mut String, fw: Firmware, index: usize, name: &str, start: bool) {
    match (fw, start) {
        (Firmware::Klipper, true) => {
            let _ = writeln!(out, "EXCLUDE_OBJECT_START NAME={}", object_label(index, name));
        }
        (Firmware::Klipper, false) => {
            let _ = writeln!(out, "EXCLUDE_OBJECT_END NAME={}", object_label(index, name));
        }
        (Firmware::Marlin, true) => {
            let _ = writeln!(out, "M486 S{index}");
        }
        (Firmware::Marlin, false) => out.push_str("M486 S-1\n"),
        (_, true) => {
            let _ = writeln!(out, "; printing object {name} id:{index}");
        }
        (_, false) => {
            let _ = writeln!(out, "; stop printing object {name} id:{index}");
        }
    }
}

/// Input shaper frequencies, when the printer has them set.
/// The printer's speed, acceleration and corner limits as commands.
fn limit_lines(out: &mut String, p: &crate::profiles::FdmPrinter) {
    let (speed, accel, corner) = (p.max_speed as f64, p.max_accel as f64, p.corner_speed as f64);
    let extra = |z: f32, e: f32, scale: f64| {
        let mut s = String::new();
        if z > 0.0 {
            let _ = write!(s, " Z{:.0}", z as f64 * scale);
        }
        if e > 0.0 {
            let _ = write!(s, " E{:.0}", e as f64 * scale);
        }
        s
    };
    match p.firmware {
        Firmware::Marlin => {
            let _ = writeln!(out, "M203 X{speed:.0} Y{speed:.0}{} ; speed limits", extra(p.max_speed_z, p.max_speed_e, 1.0));
            let _ = writeln!(out, "M201 X{accel:.0} Y{accel:.0}{} ; acceleration limits", extra(p.max_accel_z, p.max_accel_e, 1.0));
            let _ = writeln!(out, "M204 P{accel:.0} T{accel:.0} ; print and travel acceleration");
            let _ = writeln!(out, "M205 X{corner:.1} Y{corner:.1} ; jerk");
        }
        Firmware::Klipper => {
            let _ = writeln!(out, "SET_VELOCITY_LIMIT VELOCITY={speed:.0} ACCEL={accel:.0} SQUARE_CORNER_VELOCITY={corner:.1}");
        }
        Firmware::MarlinLegacy => {
            let _ = writeln!(out, "M203 X{speed:.0} Y{speed:.0}{} ; speed limits", extra(p.max_speed_z, p.max_speed_e, 1.0));
            let _ = writeln!(out, "M201 X{accel:.0} Y{accel:.0}{} ; acceleration limits", extra(p.max_accel_z, p.max_accel_e, 1.0));
            let _ = writeln!(out, "M204 P{accel:.0} T{accel:.0} ; print and travel acceleration");
            let _ = writeln!(out, "M205 X{corner:.1} Y{corner:.1} ; jerk");
        }
        Firmware::Repetier => {
            // Top speeds live in the printer's own memory; acceleration and jerk can be set.
            let _ = writeln!(out, "M201 X{accel:.0} Y{accel:.0} ; print acceleration");
            let _ = writeln!(out, "M202 X{accel:.0} Y{accel:.0} ; travel acceleration");
            let _ = writeln!(out, "M207 X{corner:.1} ; jerk");
        }
        Firmware::Smoothie => {
            let _ = writeln!(out, "M203 X{speed:.0} Y{speed:.0}{} ; speed limits", extra(p.max_speed_z, p.max_speed_e, 1.0));
            let _ = writeln!(out, "M204 S{accel:.0} ; acceleration");
            let _ = writeln!(out, "M205 X{:.3} ; junction deviation", 0.4 * corner * corner / accel.max(100.0));
        }
        Firmware::RepRap => {
            let _ = writeln!(out, "M203 X{:.0} Y{:.0}{} ; speed limits, mm/min", speed * 60.0, speed * 60.0, extra(p.max_speed_z, p.max_speed_e, 60.0));
            let _ = writeln!(out, "M201 X{accel:.0} Y{accel:.0}{} ; acceleration limits", extra(p.max_accel_z, p.max_accel_e, 1.0));
            let _ = writeln!(out, "M204 P{accel:.0} T{accel:.0} ; print and travel acceleration");
            let _ = writeln!(out, "M566 X{:.0} Y{:.0} ; jerk, mm/min", corner * 60.0, corner * 60.0);
        }
    }
}

fn shaper_lines(out: &mut String, fw: Firmware, fx: f32, fy: f32) {
    if fx <= 0.0 && fy <= 0.0 {
        return;
    }
    match fw {
        Firmware::Marlin => {
            if fx > 0.0 {
                let _ = writeln!(out, "M593 X F{fx:.1}");
            }
            if fy > 0.0 {
                let _ = writeln!(out, "M593 Y F{fy:.1}");
            }
        }
        Firmware::Klipper => {
            let mut line = String::from("SET_INPUT_SHAPER");
            if fx > 0.0 {
                let _ = write!(line, " SHAPER_FREQ_X={fx:.1}");
            }
            if fy > 0.0 {
                let _ = write!(line, " SHAPER_FREQ_Y={fy:.1}");
            }
            let _ = writeln!(out, "{line}");
        }
        Firmware::RepRap => {
            let f = if fx > 0.0 { fx } else { fy };
            let _ = writeln!(out, "M593 P\"zvd\" F{f:.1}");
        }
        Firmware::MarlinLegacy | Firmware::Repetier | Firmware::Smoothie => {
            let _ = writeln!(out, "; input shaping left to the printer: this firmware has none");
        }
    }
}

pub(super) fn pressure_advance_line(out: &mut String, fw: Firmware, k: f32) {
    match fw {
        Firmware::Marlin | Firmware::MarlinLegacy => {
            let _ = writeln!(out, "M900 K{k:.3}");
        }
        Firmware::Repetier => {
            let _ = writeln!(out, "M233 Y{k:.3}");
        }
        Firmware::Smoothie => {
            let _ = writeln!(out, "; pressure advance {k:.3} left out: this firmware has none");
        }
        Firmware::Klipper => {
            let _ = writeln!(out, "SET_PRESSURE_ADVANCE ADVANCE={k:.4}");
        }
        Firmware::RepRap => {
            let _ = writeln!(out, "M572 D0 S{k:.3}");
        }
    }
}

pub fn format_time(s: f32) -> String {
    let s = s.max(0.0) as u64;
    let (h, m, sec) = (s / 3600, (s % 3600) / 60, s % 60);
    if h > 0 {
        format!("{h}h {m}m {sec}s")
    } else if m > 0 {
        format!("{m}m {sec}s")
    } else {
        format!("{sec}s")
    }
}
