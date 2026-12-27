//! The resin (MSLA) slicer: combines models, cavities, drain holes and supports
//! into per-layer pictures, on the graphics card when one is available.

pub mod export;
pub mod anycubic;
pub mod azf;
pub mod ctb;
pub mod goo;
pub mod gpu;
pub mod hollow;
pub mod lumen;
pub mod raster;
pub mod skin;
pub mod links;
pub mod supports;

use crate::geom;
use crate::mesh::Mesh;
use crate::profiles::{LayerEngine, ResinMaterial, ResinPrinter, ResinProcess};
use crate::slicing::{plane_loops, plane_segments, PlaneBuckets, Progress};
use raster::{drop_flickers, find_islands, raster_cpu, IslandInfo, LayerImage, RasterSpec, SPECK_PIXELS};
use rayon::prelude::*;
use std::sync::Arc;

#[derive(Clone)]
pub struct ResinJob {
    /// Models, reversed cavities and supports together, in printing position.
    pub solid: Arc<Mesh>,
    /// Drain holes: cut through anything in them.
    pub negative: Arc<Mesh>,
    pub printer: ResinPrinter,
    pub material: ResinMaterial,
    pub process: ResinProcess,
    pub name: String,
}

/// How worried to be about a floating part, by how large it gets in its first millimetre, before
/// it joins the rest. The first layer alone says little: that of a round or pointed part is tiny.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IslandSeverity {
    /// Barely there: often just the tip of a support. Resin may hold it.
    Speck,
    /// Small, but enough to drop into the vat and spoil a print.
    Minor,
    /// A real piece of the model with nothing under it.
    Critical,
}

impl IslandSeverity {
    pub fn of(area_mm2: f32) -> Self {
        if area_mm2 >= 1.0 {
            IslandSeverity::Critical
        } else if area_mm2 >= 0.15 {
            IslandSeverity::Minor
        } else {
            IslandSeverity::Speck
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            IslandSeverity::Critical => "Needs support",
            IslandSeverity::Minor => "Small",
            IslandSeverity::Speck => "Speck",
        }
    }
}

/// One floating part, ready for a list: where it is and how big.
#[derive(Clone, Debug)]
pub struct IslandEntry {
    /// Index of the layer it starts on.
    pub layer: usize,
    pub z: f32,
    /// Where on the plate (mm), at its centre.
    pub x: f32,
    pub y: f32,
    /// Its area in the layer it starts on.
    pub area_mm2: f32,
    /// How large it gets in its first millimetre, before it joins the rest.
    pub size_mm2: f32,
    pub severity: IslandSeverity,
}

#[derive(Clone, Debug, Default)]
pub struct LayerStat {
    pub z: f32,
    pub area_mm2: f32,
    pub exposure: f32,
    pub islands: Vec<IslandInfo>,
    /// Set by a plugin for this layer only: the first lift's height (mm) and speed (mm/min),
    /// and the rest before the light comes on (s). `None` keeps the print's own value.
    pub lift_mm: Option<f32>,
    pub lift_speed: Option<f32>,
    pub wait_s: Option<f32>,
}

impl LayerStat {
    /// The moves around this layer: the print's, with what a plugin changed for it. A higher
    /// lift lowers the platform back by as much more.
    pub fn moved(&self, mut mv: crate::profiles::LayerMove) -> crate::profiles::LayerMove {
        if let Some(l) = self.lift_mm {
            mv.retract = (mv.retract + l - mv.lift).max(0.0);
            mv.lift = l;
        }
        if let Some(s) = self.lift_speed {
            mv.lift_speed = s;
        }
        if let Some(w) = self.wait_s {
            mv.rest_before_cure = w;
        }
        mv
    }

    fn changed_by_plugin(&self) -> bool {
        self.lift_mm.is_some() || self.lift_speed.is_some() || self.wait_s.is_some()
    }
}

/// Runs the print's `resin-layers` plugins over a sliced result: they may change each layer's
/// exposure, lift and rest. The print time follows.
pub fn apply_plugins(res: &mut ResinResult, job: &ResinJob, steps: &[crate::plugins::Step], hooks: &crate::plugins::sandbox::Hooks) -> Result<(), String> {
    use crate::plugins::hooks::layers::{apply_resin, ResinLayer};
    let p = &job.process;
    let layers: Vec<ResinLayer> = res
        .stats
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let bottom = (i as u32) < p.bottom_layers;
            let mv = s.moved(p.layer_move(bottom));
            ResinLayer { index: i, z: s.z, area_mm2: s.area_mm2, islands: s.islands.len(), bottom, exposure: s.exposure, lift_mm: mv.lift, lift_speed: mv.lift_speed, wait_s: mv.rest_before_cure }
        })
        .collect();
    let changes = apply_resin(&layers, steps, hooks)?;
    if changes.iter().all(|c| *c == Default::default()) {
        return Ok(());
    }
    for (s, c) in res.stats.iter_mut().zip(changes) {
        s.exposure = c.exposure.unwrap_or(s.exposure);
        s.lift_mm = c.lift_mm.or(s.lift_mm);
        s.lift_speed = c.lift_speed.or(s.lift_speed);
        s.wait_s = c.wait_s.or(s.wait_s);
    }
    res.total_time = res.stats.iter().enumerate().map(|(i, s)| s.exposure + s.moved(p.layer_move((i as u32) < p.bottom_layers)).seconds()).sum();
    if res.stats.iter().any(LayerStat::changed_by_plugin) {
        res.warnings.push("Plugins changed the lift or rest of some layers. Only .ctb (rests), .goo and Anycubic files keep those; other files use the print's own values.".into());
    }
    Ok(())
}

#[derive(Default, Clone)]
pub struct ResinResult {
    pub spec: Option<RasterSpec>,
    pub layers: Arc<Vec<LayerImage>>,
    pub stats: Vec<LayerStat>,
    pub volume_ml: f32,
    pub weight_g: f32,
    pub cost: f32,
    pub total_time: f32,
    pub max_area: f32,
    pub warnings: Vec<String>,
    pub used_gpu: bool,
    pub device_name: String,
    pub slice_seconds: f32,
    pub trapped_ml: f32,
    pub unsupported_islands: usize,
    /// Every floating part, biggest first.
    pub island_entries: Vec<IslandEntry>,
    pub engine_note: String,
}

fn spec_of(job: &ResinJob) -> RasterSpec {
    RasterSpec {
        width: job.printer.res_x,
        height: job.printer.res_y,
        size_x: job.printer.size_x,
        size_y: job.printer.size_y,
        samples: job.process.aa_samples(&job.printer),
        mirror_x: job.printer.mirror_x,
        mirror_y: job.printer.mirror_y,
    }
}

/// Shrink the first layers so they don't print oversized from their long exposure.
fn compensated_segments(mesh: &Mesh, tris: &[u32], z: f64, inset: f64) -> Vec<[f32; 4]> {
    let (loops, _) = plane_loops(mesh, tris, z);
    let paths: geom::Region = loops.iter().map(|l| geom::path_from(l)).collect();
    let region = geom::union(&paths);
    let shrunk = geom::offset(&region, -inset);
    let mut segs = Vec::with_capacity(shrunk.iter().map(|p| p.len()).sum());
    for p in &shrunk {
        let n = p.len();
        for i in 0..n {
            let a = geom::from_pt(&p[i]);
            let b = geom::from_pt(&p[(i + 1) % n]);
            segs.push([a.x as f32, a.y as f32, b.x as f32, b.y as f32]);
        }
    }
    segs
}

fn exposure_for(layer: usize, p: &ResinProcess, m: &ResinMaterial) -> f32 {
    let bottom = p.bottom_layers as usize;
    if layer < bottom {
        return m.bottom_exposure;
    }
    let t = p.transition_layers as usize;
    if t > 0 && layer < bottom + t {
        let f = (layer + 1 - bottom) as f32 / (t + 1) as f32;
        return m.bottom_exposure + (m.exposure - m.bottom_exposure) * f;
    }
    m.exposure
}

fn layer_time(layer: usize, p: &ResinProcess, exposure: f32) -> f32 {
    exposure + p.layer_move(layer < p.bottom_layers as usize).seconds()
}

/// Draw a handful of layers from across the print on each and compare, in
/// layers per second. The outlines are worked out first so only drawing counts.
fn time_both<F>(g: &gpu::GpuRaster, spec: &RasterSpec, n: usize, segments_of: &F) -> Result<(f32, f32), String>
where
    F: Fn(usize) -> (Vec<[f32; 4]>, Vec<[f32; 4]>) + Sync,
{
    let threads = rayon::current_num_threads().max(1);
    let count = threads.clamp(8, 32);
    let picked: Vec<usize> = (0..count).map(|k| (k * 2 + 1) * n / (count * 2)).collect();
    let prepared: Vec<(Vec<[f32; 4]>, Vec<[f32; 4]>)> = picked.par_iter().map(|i| segments_of(*i)).collect();
    let t = std::time::Instant::now();
    prepared.par_iter().for_each(|(pos, neg)| {
        std::hint::black_box(raster_cpu(pos, neg, spec));
    });
    let processor = count as f32 / t.elapsed().as_secs_f32().max(1e-6);
    let mut state = g.begin(spec)?;
    // Only a few on the card, since it may be the slow one.
    let tries = prepared.len().min(8);
    let t = std::time::Instant::now();
    for (pos, neg) in prepared.iter().take(tries) {
        std::hint::black_box(g.render(&mut state, pos, neg, spec)?);
    }
    let card = tries as f32 / t.elapsed().as_secs_f32().max(1e-6);
    Ok((card, processor))
}

/// How a partly filled pixel turns into a grey level on the screen.
pub fn z_response(gamma: f32, floor_percent: u32) -> [u8; 256] {
    let mut t = [0u8; 256];
    let floor = (floor_percent.min(100) as f32 * 2.55).round();
    let g = gamma.clamp(0.2, 4.0);
    for (c, out) in t.iter_mut().enumerate().skip(1) {
        let v = (c as f32 / 255.0).powf(g) * 255.0;
        *out = v.max(floor).round().clamp(0.0, 255.0) as u8;
    }
    t[255] = 255;
    t
}

/// The grey curve as a table from drawn grey to grey sent to the screen. Black and full white
/// stay as they are. Empty text gives the table that changes nothing.
pub fn grey_table(curve: &str) -> [u8; 256] {
    let mut t = [0u8; 256];
    for (c, out) in t.iter_mut().enumerate() {
        *out = c as u8;
    }
    let mut pts: Vec<(f64, f64)> = crate::fdm::flow::rows(curve, 2).into_iter().map(|r| (r[0].clamp(0.0, 100.0), r[1].clamp(0.0, 100.0))).collect();
    if pts.is_empty() {
        return t;
    }
    pts.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (c, out) in t.iter_mut().enumerate().take(255).skip(1) {
        let v = crate::fdm::flow::along(&pts, c as f64 / 2.55) * 2.55;
        *out = v.round().clamp(0.0, 255.0) as u8;
    }
    t
}

/// Shades a screen with `levels` greys can show, evenly spread from black to white.
fn shade_of(v: f32, levels: u32) -> u8 {
    let steps = (levels.clamp(2, 256) - 1) as f32;
    ((v / 255.0 * steps).round() / steps * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Puts the grey curve on every partly lit pixel, then, for a screen with fewer than 256
/// greys, rounds each to a shade the screen has and passes the rounding on to the next grey
/// pixels (error diffusion), so an edge keeps its shade on average.
fn finish_greys(layers: Vec<LayerImage>, spec: &RasterSpec, table: &[u8; 256], levels: u32) -> Vec<LayerImage> {
    let curve = table.iter().enumerate().any(|(c, v)| *v as usize != c);
    let dither = levels < 256;
    if !curve && !dither {
        return layers;
    }
    let (w, h) = (spec.width as usize, spec.height as usize);
    layers
        .into_par_iter()
        .map(|img| {
            if img.lit <= 0.0 || !img.runs().any(|(v, _)| v != 0 && v != 255) {
                return img;
            }
            let mut px = vec![0u8; w * h];
            img.decode(&mut px);
            if curve {
                for v in px.iter_mut() {
                    *v = table[*v as usize];
                }
            }
            if dither {
                // Error to pass on, for this row and the next.
                let mut here = vec![0f32; w + 2];
                let mut next = vec![0f32; w + 2];
                for y in 0..h {
                    let row = &mut px[y * w..(y + 1) * w];
                    for x in 0..w {
                        let v = row[x];
                        if v == 0 || v == 255 {
                            continue;
                        }
                        let want = (v as f32 + here[x + 1]).clamp(0.0, 255.0);
                        let got = shade_of(want, levels);
                        row[x] = got;
                        let err = want - got as f32;
                        here[x + 2] += err * 7.0 / 16.0;
                        next[x] += err * 3.0 / 16.0;
                        next[x + 1] += err * 5.0 / 16.0;
                        next[x + 2] += err / 16.0;
                    }
                    std::mem::swap(&mut here, &mut next);
                    next.fill(0.0);
                }
            }
            let mut wr = raster::RleWriter::new(spec.width);
            raster::encode_into(&mut wr, &px);
            wr.finish()
        })
        .collect()
}

pub fn slice(job: &ResinJob, gpu: Option<&gpu::GpuRaster>, progress: &Progress) -> Result<ResinResult, String> {
    let started = std::time::Instant::now();
    let p = &job.process;
    if job.solid.is_empty() {
        return Err("There's nothing on the plate to slice.".into());
    }
    if p.layer_height <= 0.0 {
        return Err("Layer height must be greater than zero.".into());
    }
    if job.printer.res_x == 0 || job.printer.res_y == 0 || job.printer.size_x <= 0.0 || job.printer.size_y <= 0.0 {
        return Err("The printer's screen size or resolution isn't set.".into());
    }
    let spec = spec_of(job);
    let (mn, mx) = job.solid.bounds();
    let mut warnings = Vec::new();
    if mn.x < -0.01 || mn.y < -0.01 || mx.x > spec.size_x + 0.01 || mx.y > spec.size_y + 0.01 {
        warnings.push("Part of the model sits outside the printer's screen and will be cut off.".to_string());
    }
    if mx.z > job.printer.height + 0.01 {
        warnings.push(format!(
            "The print is {:.1} mm tall, more than this printer's {:.0} mm.",
            mx.z, job.printer.height
        ));
    }
    let h = p.layer_height as f64;
    let n = (mx.z as f64 / h).ceil() as usize;
    if n == 0 {
        return Err("The model sits below the build plate.".into());
    }
    let zs: Vec<f64> = (0..n).map(|i| (i as f64 + 0.5) * h).collect();
    let timing = std::env::var_os("HSC_TIMING").is_some();
    let lap = |what: &str| {
        if timing {
            eprintln!("  [{:>7.3}s] {what}", started.elapsed().as_secs_f32());
        }
    };
    lap("checks done");
    progress.set(0.02, "Sorting triangles into layers");
    let buckets = PlaneBuckets::new(&job.solid, &zs);
    let neg_buckets = PlaneBuckets::new(&job.negative, &zs);
    lap("triangles sorted into layers");
    let foot = p.elephant_foot as f64;
    let bottom = p.bottom_layers as usize;

    let segments_of = |i: usize| -> (Vec<[f32; 4]>, Vec<[f32; 4]>) {
        let pos = if foot > 0.0 && i < bottom {
            compensated_segments(&job.solid, &buckets.by_plane[i], zs[i], foot)
        } else {
            let mut s = Vec::with_capacity(buckets.by_plane[i].len());
            plane_segments(&job.solid, &buckets.by_plane[i], zs[i], &mut s);
            s
        };
        let mut neg = Vec::new();
        plane_segments(&job.negative, &neg_buckets.by_plane[i], zs[i], &mut neg);
        (pos, neg)
    };

    // Z smoothing draws each layer several times at different heights and blends them.
    let k = p.z_samples.clamp(1, 8) as usize;
    let sub = (k > 1).then(|| {
        let zs_sub: Vec<f64> = (0..n * k).map(|s| ((s / k) as f64 + ((s % k) as f64 + 0.5) / k as f64) * h).collect();
        let b = PlaneBuckets::new(&job.solid, &zs_sub);
        let nb = PlaneBuckets::new(&job.negative, &zs_sub);
        (zs_sub, b, nb)
    });
    let sub_segments = |(zs_sub, b, nb): &(Vec<f64>, PlaneBuckets, PlaneBuckets), i: usize, j: usize| -> (Vec<[f32; 4]>, Vec<[f32; 4]>) {
        let s = i * k + j;
        let pos = if foot > 0.0 && i < bottom {
            compensated_segments(&job.solid, &b.by_plane[s], zs_sub[s], foot)
        } else {
            let mut v = Vec::with_capacity(b.by_plane[s].len());
            plane_segments(&job.solid, &b.by_plane[s], zs_sub[s], &mut v);
            v
        };
        let mut neg = Vec::new();
        plane_segments(&job.negative, &nb.by_plane[s], zs_sub[s], &mut neg);
        (pos, neg)
    };
    let table = z_response(p.z_gamma, p.z_floor);

    let mut note = String::new();
    let use_gpu = match p.layer_engine {
        LayerEngine::Processor => None,
        LayerEngine::GraphicsCard => gpu.filter(|g| g.suits(&spec)),
        LayerEngine::Fastest => match gpu.filter(|g| g.suits(&spec)) {
            Some(g) if n >= 32 => {
                progress.set(0.03, "Timing the graphics card against the processor");
                let (card, processor) = time_both(g, &spec, n, &segments_of)?;
                note = format!(
                    "Tried both: graphics card {card:.0} layers/s, processor {processor:.0} layers/s."
                );
                (card > processor).then_some(g)
            }
            _ => None,
        },
    };
    let layers: Vec<LayerImage> = if let Some(g) = use_gpu {
        // Geometry in parallel on the processor, filling on the graphics card.
        let batch = 32usize;
        let mut layers = Vec::with_capacity(n);
        let mut state = g.begin(&spec)?;
        for start in (0..n).step_by(batch) {
            if progress.cancelled() {
                return Err("Cancelled".into());
            }
            let end = (start + batch).min(n);
            if let Some(sub) = &sub {
                // Z smoothing: the card draws each layer at its k heights and blends them.
                let prepared: Vec<Vec<(Vec<[f32; 4]>, Vec<[f32; 4]>)>> = (start..end).into_par_iter().map(|i| (0..k).map(|j| sub_segments(sub, i, j)).collect()).collect();
                for subs in &prepared {
                    layers.push(g.render_blend(&mut state, subs, &spec, &table)?);
                }
            } else {
                let prepared: Vec<(Vec<[f32; 4]>, Vec<[f32; 4]>)> = (start..end).into_par_iter().map(&segments_of).collect();
                for (pos, neg) in &prepared {
                    let img = g.render(&mut state, pos, neg, &spec)?;
                    layers.push(img);
                }
            }
            progress.set(0.04 + 0.86 * end as f32 / n as f32, "Drawing layers on the graphics card");
        }
        layers
    } else {
        let done = std::sync::atomic::AtomicUsize::new(0);
        let cancel_seen = std::sync::atomic::AtomicBool::new(false);
        let result: Vec<LayerImage> = (0..n)
            .into_par_iter()
            .map_init(raster::Scratch::default, |scratch, i| {
                if progress.cancelled() {
                    cancel_seen.store(true, std::sync::atomic::Ordering::Relaxed);
                    return LayerImage::default();
                }
                let img = if let Some(sub) = &sub {
                    let pics: Vec<LayerImage> = (0..k)
                        .map(|j| {
                            let (pos, neg) = sub_segments(sub, i, j);
                            raster::raster_cpu_with(scratch, &pos, &neg, &spec)
                        })
                        .collect();
                    raster::blend_layers(&pics, spec.width, &table)
                } else {
                    let (pos, neg) = segments_of(i);
                    raster::raster_cpu_with(scratch, &pos, &neg, &spec)
                };
                let d = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if d % 16 == 0 {
                    progress.set(0.04 + 0.86 * d as f32 / n as f32, "Drawing layers");
                }
                img
            })
            .collect();
        if cancel_seen.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        result
    };

    lap("layers drawn");
    let layers = finish_greys(layers, &spec, &grey_table(&p.grey_curve), if p.dither { job.printer.grey_levels } else { 256 });
    progress.set(0.92, "Checking for floating parts");
    let pixel_area = spec.pixel_area_mm2();
    // Layers go in small chunks, one chunk per task. Inside a chunk the row
    // spans of one layer are reused as "the layer below" of the next, so each
    // layer is turned into spans once instead of two or three times.
    const CHUNK: usize = 16;
    let spans_of = |j: usize| layers[j].spans(spec.width, spec.height);
    let mut islands: Vec<Vec<IslandInfo>> = (0..n.div_ceil(CHUNK))
        .into_par_iter()
        .flat_map_iter(|c| {
            let (lo, hi) = (c * CHUNK, ((c + 1) * CHUNK).min(n));
            let mut out: Vec<Vec<IslandInfo>> = Vec::with_capacity(hi - lo);
            // Spans of the layer just below the one being checked, and of the
            // layer above when a speck check already needed them.
            let mut below: Option<Vec<Vec<(u32, u32)>>> = None;
            let mut ahead: Option<Vec<Vec<(u32, u32)>>> = None;
            for i in lo..hi {
                if layers[i].lit <= 0.0 {
                    out.push(Vec::new());
                    below = None;
                    ahead = None;
                    continue;
                }
                let cur = ahead.take().unwrap_or_else(|| spans_of(i));
                if i == 0 {
                    out.push(Vec::new());
                    below = Some(cur);
                    continue;
                }
                let lower = below.take().unwrap_or_else(|| spans_of(i - 1));
                let mut found = find_islands(&cur, Some(&lower));
                if i + 1 < n && found.iter().any(|f| f.area_px < SPECK_PIXELS) {
                    let next = spans_of(i + 1);
                    drop_flickers(&mut found, &cur, &next);
                    ahead = Some(next);
                }
                out.push(found);
                below = Some(cur);
            }
            out
        })
        .collect();
    lap("islands checked");
    // How large each part gets, the same way the support tool tells it before slicing.
    islands.par_chunks_mut(CHUNK).enumerate().for_each(|(c, chunk)| {
        // Layers this chunk looked at already; those further down than needed are dropped.
        let seen: std::cell::RefCell<std::collections::BTreeMap<usize, std::rc::Rc<Vec<Vec<(u32, u32)>>>>> = Default::default();
        for (k, found) in chunk.iter_mut().enumerate() {
            let i = c * CHUNK + k;
            for f in found.iter_mut() {
                seen.borrow_mut().retain(|l, _| l + 1 >= i);
                f.grown_px = supports::grown_px(i, f, h as f32, n, |l| seen.borrow_mut().entry(l).or_insert_with(|| spans_of(l).into()).clone());
            }
        }
    });
    lap("islands measured");
    let mut stats = Vec::with_capacity(n);
    let mut total_time = 0.0f32;
    let mut volume = 0.0f64;
    let mut max_area = 0.0f32;
    let mut unsupported = 0usize;
    let mut entries: Vec<IslandEntry> = Vec::new();
    for (i, isl) in islands.into_iter().enumerate() {
        for f in &isl {
            let (area_mm2, size_mm2) = (f.area_px as f32 * pixel_area as f32, f.grown_px as f32 * pixel_area as f32);
            let (x, y) = spec.from_px((f.bbox[0] + f.bbox[2]) as f32 * 0.5, (f.bbox[1] + f.bbox[3]) as f32 * 0.5);
            entries.push(IslandEntry {
                layer: i,
                z: ((i + 1) as f64 * h) as f32,
                x,
                y,
                area_mm2,
                size_mm2,
                severity: IslandSeverity::of(size_mm2),
            });
        }
        let area = (layers[i].lit * pixel_area) as f32;
        let exposure = exposure_for(i, p, &job.material);
        let t = layer_time(i, p, exposure);
        total_time += t;
        volume += area as f64 * h;
        max_area = max_area.max(area);
        unsupported += isl.len();
        stats.push(LayerStat {
            z: ((i + 1) as f64 * h) as f32,
            area_mm2: area,
            exposure,
            islands: isl,
            ..Default::default()
        });
    }
    entries.sort_by(|a, b| b.size_mm2.total_cmp(&a.size_mm2).then(a.layer.cmp(&b.layer)));
    if unsupported > 0 {
        let count = |k: IslandSeverity| entries.iter().filter(|e| e.severity == k).count();
        let (big, small, specks) = (count(IslandSeverity::Critical), count(IslandSeverity::Minor), count(IslandSeverity::Speck));
        let what = if unsupported == 1 { "1 part starts".to_string() } else { format!("{unsupported} parts start") };
        let mut kinds = Vec::new();
        if big > 0 {
            kinds.push(format!("{big} large"));
        }
        if small > 0 {
            kinds.push(format!("{small} small"));
        }
        if specks > 0 {
            kinds.push(format!("{specks} specks"));
        }
        let worst = &entries[0];
        warnings.push(format!(
            "{what} in mid-air ({}) and would fall into the vat. The biggest is {:.1} mm² at layer {} ({:.1} mm up). Marked on the layer view; add supports there.",
            kinds.join(", "),
            worst.size_mm2,
            worst.layer + 1,
            worst.z,
        ));
    }
    let screen = spec.size_x * spec.size_y;
    if max_area > screen * 0.55 {
        warnings.push(format!(
            "A layer covers {:.0} mm², most of the screen. Large solid layers peel hard; consider tilting or hollowing the model.",
            max_area
        ));
    }

    lap("stats done");
    progress.set(0.96, "Looking for trapped resin");
    let trapped_ml = trapped_volume(&layers, &spec, h);
    lap("trapped resin checked");
    if trapped_ml > 0.02 {
        warnings.push(format!(
            "About {trapped_ml:.1} ml of resin would be sealed inside. Add a drain hole to let it out."
        ));
    }
    let volume_ml = (volume / 1000.0) as f32;
    let device_name = use_gpu.map(|g| g.name.clone()).unwrap_or_default();
    Ok(ResinResult {
        spec: Some(spec),
        layers: Arc::new(layers),
        stats,
        volume_ml,
        weight_g: volume_ml * job.material.density,
        cost: volume_ml / 1000.0 * job.material.cost_per_litre,
        total_time,
        max_area,
        warnings,
        used_gpu: use_gpu.is_some(),
        device_name,
        slice_seconds: started.elapsed().as_secs_f32(),
        trapped_ml,
        unsupported_islands: unsupported,
        island_entries: entries,
        engine_note: note,
    })
}

/// Flood a grid from its first inner cell and count the empty cells it can't
/// reach. `grid` is wrapped in a solid (1) shell, so every cell the flood can
/// reach has all six neighbours inside the array.
fn sealed_cells(grid: &mut [u8], px: usize, py: usize) -> usize {
    let plane = px * py;
    let seed = 1 + px + plane;
    let mut stack = Vec::new();
    if grid[seed] == 0 {
        grid[seed] = 1;
        stack.push(seed);
    }
    while let Some(i) = stack.pop() {
        for n in [i - 1, i + 1, i - px, i + px, i - plane, i + plane] {
            if grid[n] == 0 {
                grid[n] = 1;
                stack.push(n);
            }
        }
    }
    grid.par_iter().filter(|c| **c == 0).count()
}

/// Flood-fill from outside the print on a coarse grid. Empty cells the flood
/// can't reach are sealed in, and would hold liquid resin.
fn trapped_volume(layers: &[LayerImage], spec: &RasterSpec, h: f64) -> f32 {
    let cell_mm = 0.5f64.max(spec.size_x as f64 / 1200.0);
    let step_z = ((cell_mm / h).round() as usize).max(1);
    let cx = ((cell_mm * spec.width as f64 / spec.size_x as f64).round() as usize).max(1);
    let cy = ((cell_mm * spec.height as f64 / spec.size_y as f64).round() as usize).max(1);
    let picked: Vec<&LayerImage> = layers.iter().step_by(step_z).collect();
    // Only the box around everything lit matters: empty cells outside it reach
    // the outside trivially. Keep a one-cell empty border inside the grid.
    let mut bb = [usize::MAX, usize::MAX, 0usize, 0usize];
    for l in &picked {
        let b = l.bbox;
        if b[2] > b[0] && b[3] > b[1] {
            bb[0] = bb[0].min(b[0] as usize / cx);
            bb[1] = bb[1].min(b[1] as usize / cy);
            bb[2] = bb[2].max((b[2] as usize - 1) / cx);
            bb[3] = bb[3].max((b[3] as usize - 1) / cy);
        }
    }
    if bb[0] == usize::MAX {
        return 0.0;
    }
    let (ox, oy) = (bb[0], bb[1]);
    let nx = bb[2] - ox + 3;
    let ny = bb[3] - oy + 3;
    let nz = picked.len() + 2;
    if nx * ny * nz > 200_000_000 {
        return 0.0;
    }
    // One byte per cell: 0 is empty and not yet reached, 1 is solid or reached.
    // A solid shell is wrapped around the grid so the flood never needs bounds
    // checks (and the shell itself never counts as sealed).
    let (px, py, pz) = (nx + 2, ny + 2, nz + 2);
    let mut grid = vec![0u8; px * py * pz];
    grid.par_chunks_mut(px * py).enumerate().for_each(|(kp, plane)| {
        if kp == 0 || kp == pz - 1 {
            plane.fill(1);
            return;
        }
        for x in 0..px {
            plane[x] = 1;
            plane[x + px * (py - 1)] = 1;
        }
        for y in 0..py {
            plane[px * y] = 1;
            plane[px - 1 + px * y] = 1;
        }
        // Planes 1 and nz are the empty border; the picked layers sit between.
        if kp == 1 || kp > picked.len() + 1 {
            return;
        }
        let w = spec.width as u64;
        let mut pos = 0u64;
        for (v, count) in picked[kp - 2].runs() {
            if v >= 128 {
                let mut s = pos;
                let end = pos + count;
                while s < end {
                    let row = (s / w) as usize;
                    let col = (s % w) as usize;
                    if row / cy + 1 >= ny + oy {
                        break;
                    }
                    let take = (w - col as u64).min(end - s);
                    let (c0, c1) = (col / cx + 1 - ox, (col + take as usize - 1) / cx + 1 - ox);
                    for c in c0..=c1.min(nx - 1) {
                        plane[c + 1 + px * (row / cy + 1 - oy + 1)] = 1;
                    }
                    s += take;
                }
            }
            pos += count;
        }
    });
    let sealed = sealed_cells(&mut grid, px, py);
    let cell_x = cx as f64 * spec.size_x as f64 / spec.width as f64;
    let cell_y = cy as f64 * spec.size_y as f64 / spec.height as f64;
    (sealed as f64 * cell_x * cell_y * step_z as f64 * h / 1000.0) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Slow reference: the original flood over separate solid/seen arrays with bounds checks.
    fn sealed_reference(solid: &[bool], nx: usize, ny: usize, nz: usize) -> usize {
        let mut seen = vec![false; nx * ny * nz];
        let mut stack = vec![0usize];
        seen[0] = true;
        while let Some(i) = stack.pop() {
            let (z, y, x) = (i / (nx * ny), (i / nx) % ny, i % nx);
            let mut visit = |n: usize| {
                if !seen[n] && !solid[n] {
                    seen[n] = true;
                    stack.push(n);
                }
            };
            if x > 0 { visit(i - 1); }
            if x + 1 < nx { visit(i + 1); }
            if y > 0 { visit(i - nx); }
            if y + 1 < ny { visit(i + nx); }
            if z > 0 { visit(i - nx * ny); }
            if z + 1 < nz { visit(i + nx * ny); }
        }
        (0..solid.len()).filter(|&i| !seen[i] && !solid[i]).count()
    }

    #[test]
    fn sealed_cells_matches_reference_on_random_grids() {
        let mut state = 0x2545F4914F6CDD1Du64;
        let mut rnd = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for round in 0..200 {
            let (nx, ny, nz) = (3 + (rnd() % 9) as usize, 3 + (rnd() % 9) as usize, 3 + (rnd() % 9) as usize);
            let density = 20 + (round % 5) * 12; // percent solid
            let mut solid = vec![false; nx * ny * nz];
            for z in 1..nz - 1 {
                for y in 1..ny - 1 {
                    for x in 1..nx - 1 {
                        solid[x + nx * (y + ny * z)] = rnd() % 100 < density as u64;
                    }
                }
            }
            let want = sealed_reference(&solid, nx, ny, nz);
            let (px, py, pz) = (nx + 2, ny + 2, nz + 2);
            let mut grid = vec![1u8; px * py * pz];
            for z in 0..nz {
                for y in 0..ny {
                    for x in 0..nx {
                        grid[x + 1 + px * (y + 1 + py * (z + 1))] = solid[x + nx * (y + ny * z)] as u8;
                    }
                }
            }
            assert_eq!(sealed_cells(&mut grid, px, py), want, "round {round}");
        }
    }

    use crate::mesh::make_box;
    use crate::profiles::Catalogue;
    use glam::{Mat4, Vec3};

    pub(crate) fn job(solid: Mesh, negative: Mesh) -> ResinJob {
        let cat = Catalogue::builtin();
        ResinJob {
            solid: Arc::new(solid),
            negative: Arc::new(negative),
            printer: cat.resin_printers[0].clone(),
            material: cat.resins[0].clone(),
            process: ResinProcess {
                layer_height: 0.1,
                elephant_foot: 0.0,
                ..ResinProcess::default()
            },
            name: "test".into(),
        }
    }

    #[test]
    fn automatic_edge_smoothing_follows_pixel_and_layer() {
        use crate::profiles::AntiAlias;
        // 50 micron pixels.
        assert_eq!(AntiAlias::Balanced.samples(1, 0.05, 0.05), 4);
        assert_eq!(AntiAlias::Balanced.samples(1, 0.05, 0.2), 2, "tall layers: the pixel steps matter less");
        assert_eq!(AntiAlias::Balanced.samples(1, 0.05, 0.02), 8, "thin layers: the pixel steps show more");
        assert_eq!(AntiAlias::Sharp.samples(1, 0.05, 0.05), 2);
        assert_eq!(AntiAlias::Smooth.samples(1, 0.05, 0.01), 8);
        assert_eq!(AntiAlias::Off.samples(4, 0.05, 0.05), 1);
        assert_eq!(AntiAlias::Manual.samples(3, 0.05, 0.05), 3);
    }

    fn cylinder_layers(tune: impl Fn(&mut ResinJob)) -> Vec<Vec<u8>> {
        let m = crate::mesh::make_cylinder(10.0, 1.0, 96).transformed(&Mat4::from_translation(Vec3::new(60.0, 40.0, 0.0)));
        let mut j = job(m, Mesh::default());
        j.process.anti_alias = 4;
        tune(&mut j);
        let r = slice(&j, None, &Progress::default()).unwrap();
        let spec = r.spec.unwrap();
        r.layers
            .iter()
            .map(|l| {
                let mut px = vec![0u8; (spec.width * spec.height) as usize];
                l.decode(&mut px);
                px
            })
            .collect()
    }

    #[test]
    fn edge_greys_follow_the_grey_curve() {
        let plain = cylinder_layers(|_| {});
        let curve = "0, 0; 50, 80; 100, 100";
        let bent = cylinder_layers(|j| j.process.grey_curve = curve.into());
        let table = grey_table(curve);
        assert_eq!((table[0], table[255]), (0, 255));
        assert_eq!(table[128], (along_pct(128.0 / 2.55) * 2.55).round() as u8);
        let mut greys = 0;
        for (a, b) in plain[3].iter().zip(&bent[3]) {
            assert_eq!(*b, table[*a as usize]);
            if *a != 0 && *a != 255 {
                greys += 1;
                assert!(b >= a, "the curve only brightens here");
            }
        }
        assert!(greys > 100, "a smoothed cylinder has grey edges ({greys})");
        // Empty text changes nothing.
        assert!(grey_table("").iter().enumerate().all(|(c, v)| *v as usize == c));
    }

    fn along_pct(x: f64) -> f64 {
        crate::fdm::flow::along(&[(0.0, 0.0), (50.0, 80.0), (100.0, 100.0)], x)
    }

    #[test]
    fn dithered_layers_use_only_the_screens_greys_and_keep_their_brightness() {
        let plain = cylinder_layers(|_| {});
        let dithered = cylinder_layers(|j| {
            j.process.dither = true;
            j.printer.grey_levels = 16;
        });
        let shades: Vec<u8> = (0..16).map(|k| (k as f32 * 17.0) as u8).collect();
        let layer = &dithered[3];
        assert!(layer.iter().all(|v| shades.contains(v)), "a grey the screen can't show");
        let sum = |px: &[u8]| px.iter().map(|v| *v as f64).sum::<f64>();
        let (a, b) = (sum(&plain[3]), sum(layer));
        assert!((b - a).abs() / a < 0.002, "{a} against {b}");
        // Off without dithering: nothing changes, even on a 16-grey screen.
        let same = cylinder_layers(|j| j.printer.grey_levels = 16);
        assert_eq!(same[3], plain[3]);
    }

    #[test]
    fn z_smoothing_on_the_card_matches_the_processor() {
        let Some(g) = gpu::headless() else {
            eprintln!("no real graphics card here; skipping");
            return;
        };
        // A ball with a drain hole through it: curved tops and bottoms, and holes that cut.
        let ball = crate::mesh::make_sphere(Vec3::new(30.0, 30.0, 6.0), 6.0, 64, 32);
        let hole = crate::mesh::make_cylinder(1.0, 14.0, 24).transformed(&Mat4::from_translation(Vec3::new(30.0, 30.0, -1.0)));
        for (aa, z) in [(1u32, 4u32), (4, 4), (4, 3)] {
            let mut j = job(ball.clone(), hole.clone());
            j.process.anti_alias = aa;
            j.process.z_samples = z;
            j.process.z_gamma = 0.8;
            j.process.layer_height = 0.1;
            let cpu = slice(&j, None, &Progress::default()).unwrap();
            j.process.layer_engine = LayerEngine::GraphicsCard;
            let card = slice(&j, Some(&g), &Progress::default()).unwrap();
            if !card.used_gpu {
                eprintln!("the card can't draw {aa}x smoothing here; skipping");
                continue;
            }
            let spec = cpu.spec.unwrap();
            let size = (spec.width * spec.height) as usize;
            let (mut a, mut b) = (vec![0u8; size], vec![0u8; size]);
            let (mut grey, mut worse) = (0usize, 0usize);
            for (la, lb) in cpu.layers.iter().zip(card.layers.iter()) {
                la.decode(&mut a);
                lb.decode(&mut b);
                for (x, y) in a.iter().zip(&b) {
                    grey += (*x != 0 && *x != 255) as usize;
                    // The card and the processor may disagree whether an edge pixel's middle
                    // is inside, which moves it by one height's share; nothing more.
                    worse += ((*x as i32 - *y as i32).abs() > 255 / z as i32 + 2) as usize;
                }
            }
            assert!(grey > 1000, "Z smoothing left greys ({grey})");
            assert!((cpu.volume_ml - card.volume_ml).abs() / cpu.volume_ml < 0.01, "aa {aa}, z {z}: {} vs {} ml", cpu.volume_ml, card.volume_ml);
            assert!(worse * 100 < grey, "aa {aa}, z {z}: {worse} of {grey} grey pixels differ by more than one height's share");
        }
    }

    /// Run with: cargo test bench_layers -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_layers() {
        let m = crate::shapes::starter_bear(0.5).transformed(&Mat4::from_translation(Vec3::new(70.0, 45.0, 0.0)));
        let cat = Catalogue::builtin();
        let instance = egui_wgpu::wgpu::Instance::new(egui_wgpu::wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) = pollster::block_on(adapter.request_device(&egui_wgpu::wgpu::DeviceDescriptor {
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .unwrap();
        let g = gpu::GpuRaster::new(&adapter, &device, &queue);
        println!("graphics card: {}", g.name);
        for (name, printer) in [("4K", &cat.resin_printers[0]), ("12K", &cat.resin_printers[3])] {
            for samples in [1u32, 4] {
                let mut j = job(m.clone(), Mesh::default());
                j.printer = printer.clone();
                j.process.anti_alias = samples;
                j.process.layer_height = 0.05;
                let t = std::time::Instant::now();
                let a = slice(&j, None, &Progress::default()).unwrap();
                let cpu = t.elapsed().as_secs_f32();
                j.process.layer_engine = LayerEngine::GraphicsCard;
                let t = std::time::Instant::now();
                let b = slice(&j, Some(&g), &Progress::default()).unwrap();
                let card = t.elapsed().as_secs_f32();
                j.process.layer_engine = LayerEngine::Fastest;
                let c = slice(&j, Some(&g), &Progress::default()).unwrap();
                println!("  chose card: {}. {}", c.used_gpu, c.engine_note);
                println!(
                    "{name} x{samples}: {} layers, processor {cpu:.2}s, card {card:.2}s (card used: {}), volume {:.2} vs {:.2} ml",
                    a.layers.len(), b.used_gpu, a.volume_ml, b.volume_ml
                );
            }
        }
    }

    /// The strictest check on automatic supports: slice the finished print at
    /// full detail and look for anything starting in mid-air.
    #[test]
    fn automatic_supports_leave_nothing_floating() {
        use crate::mesh::{make_sphere, make_cylinder};
        let lift = 5.0;
        let place = |m: Mesh| {
            let (a, b) = m.bounds();
            let c = (a + b) * 0.5;
            m.transformed(&Mat4::from_translation(Vec3::new(70.0 - c.x, 45.0 - c.y, lift - a.z)))
        };
        let mut table = make_box(Vec3::new(30.0, 30.0, 3.0));
        for v in &mut table.v {
            v.z += 12.0;
        }
        table.append(&make_box(Vec3::new(8.0, 8.0, 12.0)).transformed(&Mat4::from_translation(Vec3::new(11.0, 11.0, 0.0))));
        let tilted = make_box(Vec3::new(30.0, 20.0, 10.0)).transformed(&Mat4::from_rotation_x(0.7));
        let mut dumbbell = make_sphere(Vec3::ZERO, 8.0, 32, 16);
        dumbbell.append(&make_sphere(Vec3::new(25.0, 0.0, 6.0), 6.0, 32, 16));
        dumbbell.append(&crate::mesh::make_frustum(Vec3::ZERO, Vec3::new(25.0, 0.0, 6.0), 2.0, 2.0, 16));
        let models: Vec<(&str, Mesh)> = vec![
            ("bear", crate::shapes::starter_bear(0.5)),
            ("table", table),
            ("sphere", make_sphere(Vec3::ZERO, 12.0, 48, 24)),
            ("tilted box", tilted),
            ("dumbbell", dumbbell),
            ("standing cylinder", make_cylinder(8.0, 25.0, 48)),
        ];
        let process = ResinProcess { layer_height: 0.05, elephant_foot: 0.0, ..ResinProcess::default() };
        let mut problems = Vec::new();
        for (name, m) in models {
            let world = place(m);
            let points = supports::find_points(&world, &process);
            let built = supports::build_structure(&points, &world, &process);
            assert_eq!(built.unreachable, 0, "{name}");
            let mut solid = world.clone();
            solid.append(&built.mesh);
            let mut j = job(solid, Mesh::default());
            j.process = process.clone();
            let r = slice(&j, None, &Progress::default()).unwrap();
            let spec = r.spec.unwrap();
            let mm_per_px = spec.size_x / spec.width as f32;
            for (k, st) in r.stats.iter().enumerate() {
                for i in &st.islands {
                    let x = i.seed.0 as f32 * mm_per_px;
                    let y = spec.size_y - i.seed.1 as f32 * mm_per_px;
                    problems.push(format!("{name}: layer {k} at x {x:.2}, y {y:.2}, z {:.2}, {} px", st.z, i.area_px));
                }
            }
        }
        assert!(problems.is_empty(), "floating parts:\n{}", problems.join("\n"));
    }

    #[test]
    fn blending_layers_averages_and_keeps_runs() {
        use raster::{blend_layers, LayerImage};
        let id: [u8; 256] = std::array::from_fn(|i| i as u8);
        let (w, h) = (50u32, 40u32);
        let mut a = vec![0u8; (w * h) as usize];
        let mut b = vec![0u8; (w * h) as usize];
        for (k, v) in a.iter_mut().enumerate() {
            *v = if k % 97 < 40 { 255 } else { 0 };
        }
        for (k, v) in b.iter_mut().enumerate() {
            *v = if k % 31 < 10 { 200 } else { 0 };
        }
        let img = blend_layers(&[LayerImage::from_rows(w, &a), LayerImage::from_rows(w, &b)], w, &id);
        let mut out = vec![0u8; (w * h) as usize];
        img.decode(&mut out);
        for k in 0..out.len() {
            let want = (a[k] as u32 + b[k] as u32 + 1) / 2;
            assert_eq!(out[k] as u32, want, "pixel {k}");
        }
        // One picture through the identity table comes back unchanged.
        let one = blend_layers(&[LayerImage::from_rows(w, &a)], w, &id);
        let mut back = vec![0u8; a.len()];
        one.decode(&mut back);
        assert_eq!(back, a);
    }

    #[test]
    fn response_table_bends_greys_and_keeps_the_ends() {
        let plain = z_response(1.0, 0);
        assert!((0..256).all(|i| plain[i] as usize == i));
        let bright = z_response(0.5, 0);
        assert_eq!((bright[0], bright[255]), (0, 255));
        assert!(bright[64] > 100 && bright[64] < 140, "{}", bright[64]);
        let floored = z_response(1.0, 20);
        assert_eq!(floored[0], 0);
        assert_eq!(floored[3], 51);
        assert_eq!(floored[200], 200);
    }

    #[test]
    fn z_smoothing_blends_the_partly_filled_top_layer() {
        // 20 x 20 x 10.03 mm: the last 0.1 mm layer is only 30% filled.
        let m = make_box(Vec3::new(20.0, 20.0, 10.03)).transformed(&Mat4::from_translation(Vec3::new(30.0, 30.0, 0.0)));
        let mut j = job(m, Mesh::default());
        let off = slice(&j, None, &Progress::default()).unwrap();
        j.process.z_samples = 4;
        let on = slice(&j, None, &Progress::default()).unwrap();
        let truth = 20.0 * 20.0 * 10.03 / 1000.0;
        assert!((on.volume_ml - truth).abs() < (off.volume_ml - truth).abs(), "{} vs {} (true {truth})", on.volume_ml, off.volume_ml);
        let top = on.layers.len() - 1;
        let spec = on.spec.unwrap();
        let mut px = vec![0u8; (spec.width * spec.height) as usize];
        on.layers[top].decode(&mut px);
        let mid = px.iter().copied().max().unwrap();
        assert!(mid > 40 && mid < 100, "top layer grey {mid}");
        // Straight walls inside the model are not touched.
        let (mut a, mut b) = (px.clone(), px);
        off.layers[50].decode(&mut a);
        on.layers[50].decode(&mut b);
        assert_eq!(a, b);
    }

    #[test]
    fn volume_matches_the_model() {
        let m = make_box(Vec3::splat(20.0)).transformed(&Mat4::from_translation(Vec3::new(30.0, 30.0, 0.0)));
        let r = slice(&job(m, Mesh::default()), None, &Progress::default()).unwrap();
        assert_eq!(r.stats.len(), 200);
        assert!((r.volume_ml - 8.0).abs() < 0.05, "{}", r.volume_ml);
        assert_eq!(r.unsupported_islands, 0);
        assert!(r.total_time > 200.0 * 2.5);
        assert!(r.stats[0].exposure > r.stats[100].exposure);
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
    }

    #[test]
    fn rests_and_a_second_lift_part_add_up_in_the_print_time() {
        let m = make_box(Vec3::new(10.0, 10.0, 2.0)).transformed(&Mat4::from_translation(Vec3::new(30.0, 30.0, 0.0)));
        let mut j = job(m, Mesh::default());
        let before = slice(&j, None, &Progress::default()).unwrap();
        let n = before.stats.len() as f32;
        let bottom = j.process.bottom_layers as f32;
        j.process.wait_after_cure = 1.0;
        j.process.wait_after_lift = 2.0;
        j.process.bottom_wait_after_cure = 4.0;
        j.process.lift_height2 = 3.0; // 3 mm more at 240 mm/min up, back down at 180
        let after = slice(&j, None, &Progress::default()).unwrap();
        let more = (n - bottom) * (3.0 + 3.0 / 240.0 * 60.0 + 3.0 / 180.0 * 60.0) + bottom * 4.0;
        assert!((after.total_time - before.total_time - more).abs() < 0.5, "{} vs {}", after.total_time - before.total_time, more);
    }

    #[test]
    fn floating_part_is_flagged() {
        let mut m = make_box(Vec3::splat(10.0)).transformed(&Mat4::from_translation(Vec3::new(30.0, 30.0, 0.0)));
        m.append(&make_box(Vec3::splat(5.0)).transformed(&Mat4::from_translation(Vec3::new(60.0, 30.0, 4.0))));
        let r = slice(&job(m, Mesh::default()), None, &Progress::default()).unwrap();
        assert_eq!(r.unsupported_islands, 1);
        assert_eq!(r.stats[40].islands.len(), 1);
        assert!(r.warnings.iter().any(|w| w.contains("mid-air")));
        assert!(r.warnings.iter().any(|w| w.starts_with("1 part starts")));
        // The report says where it is and how big.
        assert_eq!(r.island_entries.len(), 1);
        let e = &r.island_entries[0];
        assert_eq!(e.layer, 40);
        assert_eq!(e.severity, IslandSeverity::Critical);
        assert!((e.area_mm2 - 25.0).abs() < 1.0, "{}", e.area_mm2);
        assert!((e.x - 62.5).abs() < 0.5 && (e.y - 32.5).abs() < 0.5, "{} {}", e.x, e.y);
        assert!((e.z - 4.1).abs() < 0.11, "{}", e.z);
        assert!(r.warnings.iter().any(|w| w.contains("1 large") && w.contains("layer 41")), "{:?}", r.warnings);
    }

    #[test]
    fn the_list_and_the_support_tool_tell_the_same_size() {
        // A block, a ball in mid-air, and a small ball that joins the block's arm before a millimetre is up.
        let mut m = make_box(Vec3::splat(20.0)).transformed(&Mat4::from_translation(Vec3::new(30.0, 30.0, 0.0)));
        m.append(&crate::mesh::make_sphere(Vec3::new(65.0, 40.0, 12.0), 4.0, 64, 64));
        m.append(&crate::mesh::make_sphere(Vec3::new(52.0, 40.0, 10.5), 0.9, 48, 48));
        m.append(&make_box(Vec3::new(5.0, 4.0, 3.0)).transformed(&Mat4::from_translation(Vec3::new(49.0, 38.0, 10.0))));
        let j = job(m.clone(), Mesh::default());
        let r = slice(&j, None, &Progress::default()).unwrap();
        let grid = supports::spot_grid(&m, &j.printer, &j.process);
        let mut tool: Vec<f32> = supports::island_spots(&m, grid, j.process.layer_height).iter().map(|s| s.size_mm2).collect();
        tool.sort_by(|a, b| b.total_cmp(a));
        assert_eq!((r.island_entries.len(), tool.len()), (2, 2), "{:?} {tool:?}", r.island_entries);
        for (e, t) in r.island_entries.iter().zip(&tool) {
            assert!((e.size_mm2 - t).abs() < 0.002 * t, "{e:?}, the tool says {t}");
            assert_eq!(e.severity, IslandSeverity::of(*t));
        }
        // The large ball's first layer is far smaller than what hangs there a millimetre up.
        let ball = &r.island_entries[0];
        assert!(ball.area_mm2 < 0.25 * ball.size_mm2 && (ball.size_mm2 - std::f32::consts::PI * 7.0).abs() < 1.5, "{ball:?}");
    }

    #[test]
    fn island_report_orders_by_size_and_sorts_severity() {
        let mut m = make_box(Vec3::splat(10.0)).transformed(&Mat4::from_translation(Vec3::new(30.0, 30.0, 0.0)));
        // A big floater, a small one, and a speck.
        m.append(&make_box(Vec3::new(2.0, 2.0, 2.0)).transformed(&Mat4::from_translation(Vec3::new(60.0, 30.0, 4.0))));
        m.append(&make_box(Vec3::new(5.0, 5.0, 2.0)).transformed(&Mat4::from_translation(Vec3::new(80.0, 30.0, 6.0))));
        m.append(&make_box(Vec3::new(0.5, 0.5, 2.0)).transformed(&Mat4::from_translation(Vec3::new(100.0, 30.0, 8.0))));
        let r = slice(&job(m, Mesh::default()), None, &Progress::default()).unwrap();
        let areas: Vec<f32> = r.island_entries.iter().map(|e| e.area_mm2).collect();
        assert_eq!(areas.len(), 3, "{areas:?}");
        assert!(areas[0] > areas[1] && areas[1] > areas[2], "{areas:?}");
        let sev: Vec<IslandSeverity> = r.island_entries.iter().map(|e| e.severity).collect();
        assert_eq!(sev, vec![IslandSeverity::Critical, IslandSeverity::Critical, IslandSeverity::Minor]);
        assert!(r.warnings.iter().any(|w| w.contains("2 large") && w.contains("1 small")), "{:?}", r.warnings);
    }

    #[test]
    fn drain_hole_on_a_side_wall_shows_in_the_layer() {
        // A drain hole clicked on the front of a block, the way the drain hole tool adds it.
        let mut o = crate::scene::PlateObject::new("block", make_box(Vec3::splat(20.0)));
        o.pos = Vec3::new(40.0, 40.0, 10.0);
        o.drop_to_plate(0.0);
        let (a, b) = o.world_bounds();
        let front = Vec3::new((a.x + b.x) * 0.5, a.y, 10.0);
        let inv = o.matrix().inverse();
        o.holes.push(crate::scene::DrainHole { pos: inv.transform_point3(front).to_array(), normal: [0.0, -1.0, 0.0], diameter: 4.0, ..Default::default() });
        let r = slice(&job(o.world_mesh(), o.world_holes()), None, &Progress::default()).unwrap();
        let spec = r.spec.clone().unwrap();
        let layer = r.stats.iter().position(|s| (s.z - 10.0).abs() < 0.06).unwrap();
        let mut px = vec![0u8; (spec.width * spec.height) as usize];
        r.layers[layer].decode(&mut px);
        let at = |x: f32, y: f32| {
            let (u, v) = spec.to_px(x, y);
            px[v as usize * spec.width as usize + u as usize]
        };
        // Dark in the hole, 2 mm into the wall; lit beside it and further in than the hole reaches.
        assert_eq!(at(front.x, front.y + 2.0), 0, "the hole is cut");
        assert_eq!(at(front.x + 5.0, front.y + 2.0), 255, "the wall beside it stays");
        assert_eq!(at(front.x, front.y + o.hole_depth() + 1.0), 255, "the hole ends inside");
    }

    #[test]
    fn sealed_cavity_warns_and_drain_hole_clears_it() {
        let outer = make_box(Vec3::splat(30.0)).transformed(&Mat4::from_translation(Vec3::new(30.0, 30.0, 0.0)));
        let cavity = hollow::hollow_cavity(
            &outer,
            hollow::HollowOptions::default(),
            &Progress::default(),
        )
        .unwrap();
        let mut solid = outer.clone();
        solid.append(&cavity);
        let sealed = slice(&job(solid.clone(), Mesh::default()), None, &Progress::default()).unwrap();
        assert!(sealed.trapped_ml > 5.0, "{}", sealed.trapped_ml);
        assert!(sealed.volume_ml < 27.0 * 0.6, "{}", sealed.volume_ml);
        // A hole straight through the floor drains it.
        let hole = crate::mesh::make_cylinder(2.0, 5.0, 16).transformed(&Mat4::from_translation(Vec3::new(45.0, 45.0, -0.5)));
        let open = slice(&job(solid, hole), None, &Progress::default()).unwrap();
        assert!(open.trapped_ml < 0.05, "{}", open.trapped_ml);
    }

    #[test]
    fn an_open_bottom_drains_the_hollow() {
        let outer = make_box(Vec3::splat(30.0)).transformed(&Mat4::from_translation(Vec3::new(30.0, 30.0, 0.0)));
        let h = hollow::hollow(&outer, hollow::HollowOptions { open: crate::profiles::HollowOpen::Bottom, ..Default::default() }, &Progress::default()).unwrap();
        let mut solid = outer.clone();
        solid.append(&h.cavity);
        let r = slice(&job(solid, h.opening.unwrap()), None, &Progress::default()).unwrap();
        assert!(r.trapped_ml < 0.05, "{}", r.trapped_ml);
        // The first layer is a ring: only the walls touch the plate.
        let spec = r.spec.unwrap();
        let area = r.layers[0].lit * spec.pixel_area_mm2();
        assert!(area > 150.0 && area < 400.0, "first layer {area} mm²");
        // Nothing printed outside the model.
        let (a, b) = r.layers.iter().fold((u32::MAX, 0), |(a, b), l| if l.lit > 0.0 { (a.min(l.bbox[0]), b.max(l.bbox[2])) } else { (a, b) });
        let (x0, _) = spec.from_px(a as f32, 0.0);
        let (x1, _) = spec.from_px(b as f32, 0.0);
        assert!(x0 > 29.0 && x1 < 61.0, "{x0}..{x1}");
    }

    #[test]
    fn an_oval_drain_hole_has_its_width_and_length() {
        let mut o = crate::scene::PlateObject::new("box", make_box(Vec3::splat(20.0)));
        o.pos = Vec3::new(40.0, 40.0, 10.0);
        let inv = o.matrix().inverse();
        // On the front face, 3 mm wide and 7 mm long: long up the wall.
        o.holes.push(crate::scene::DrainHole { pos: inv.transform_point3(Vec3::new(40.0, 30.0, 10.0)).to_array(), normal: [0.0, -1.0, 0.0], diameter: 3.0, length: 7.0, ..Default::default() });
        let (lo, hi) = o.world_holes().bounds();
        assert!(((hi.x - lo.x) - 3.0).abs() < 0.1, "width {}", hi.x - lo.x);
        assert!(((hi.z - lo.z) - 7.0).abs() < 0.1, "length {}", hi.z - lo.z);
        // In a layer through its middle, the wall is open about 3 mm wide.
        let r = slice(&job(o.world_mesh(), o.world_holes()), None, &Progress::default()).unwrap();
        let spec = r.spec.unwrap();
        let k = r.stats.iter().position(|s| s.z >= 10.0).unwrap();
        let mut px = vec![0u8; (spec.width * spec.height) as usize];
        r.layers[k].decode(&mut px);
        let (_, row) = spec.to_px(40.0, 30.5);
        let row = row as usize * spec.width as usize;
        let (a, _) = spec.to_px(35.0, 0.0);
        let (b, _) = spec.to_px(45.0, 0.0);
        let gap = (a as usize..b as usize).filter(|x| px[row + x] < 128).count() as f32 * spec.size_x / spec.width as f32;
        assert!((gap - 3.0).abs() < 0.3, "gap {gap} mm");
        // At 3 mm above the middle the hole is still open; at 4 mm it is closed.
        let mut at = |z: f32| {
            let k = r.stats.iter().position(|s| s.z >= z).unwrap();
            r.layers[k].decode(&mut px);
            (a as usize..b as usize).filter(|x| px[row + x] < 128).count()
        };
        assert!(at(13.0) > 0 && at(14.5) == 0);
    }

    /// Slices a 20 mm block with one drain hole on its front face, at its middle, and
    /// measures how wide the hole is (in mm) at `into` mm behind the face, in the layer through it.
    fn hole_width_in_block(hole: crate::scene::DrainHole, into: &[f32]) -> Vec<f32> {
        let mut o = crate::scene::PlateObject::new("block", make_box(Vec3::splat(20.0)));
        o.pos = Vec3::new(40.0, 40.0, 10.0);
        o.drop_to_plate(0.0);
        let inv = o.matrix().inverse();
        let front = Vec3::new(40.0, 30.0, 10.0);
        o.holes.push(crate::scene::DrainHole { pos: inv.transform_point3(front).to_array(), normal: [0.0, -1.0, 0.0], ..hole });
        let r = slice(&job(o.world_mesh(), o.world_holes()), None, &Progress::default()).unwrap();
        let spec = r.spec.unwrap();
        let k = r.stats.iter().position(|s| s.z >= 10.0).unwrap();
        let mut px = vec![0u8; (spec.width * spec.height) as usize];
        r.layers[k].decode(&mut px);
        let (a, _) = spec.to_px(31.0, 0.0);
        let (b, _) = spec.to_px(49.0, 0.0);
        into.iter()
            .map(|d| {
                let (_, row) = spec.to_px(40.0, front.y + d);
                let row = row as usize * spec.width as usize;
                (a as usize..b as usize).filter(|x| px[row + x] < 128).count() as f32 * spec.size_x / spec.width as f32
            })
            .collect()
    }

    #[test]
    fn a_drain_hole_reaches_as_deep_as_it_is_set() {
        // Left to itself the hole in a 20 mm block reaches 10 mm in; set to 4 mm, it stops there.
        let auto = hole_width_in_block(crate::scene::DrainHole { diameter: 4.0, ..Default::default() }, &[3.5, 9.0, 11.0]);
        assert!(auto[0] > 3.5 && auto[1] > 3.5 && auto[2] == 0.0, "{auto:?}");
        let set = hole_width_in_block(crate::scene::DrainHole { diameter: 4.0, depth: 4.0, ..Default::default() }, &[3.5, 4.5, 9.0]);
        assert!(set[0] > 3.5 && set[1] == 0.0 && set[2] == 0.0, "{set:?}");
    }

    #[test]
    fn a_funnel_hole_is_wide_at_the_mouth_and_narrows_at_45_degrees() {
        // 3 mm wide, opening 7 mm: 2 mm of funnel on each side, so 2 mm deep.
        let w = hole_width_in_block(crate::scene::DrainHole { diameter: 3.0, opening: 7.0, ..Default::default() }, &[0.25, 1.0, 3.0, 8.0]);
        assert!((w[0] - 6.5).abs() < 0.3, "at the mouth {w:?}");
        assert!((w[1] - 5.0).abs() < 0.3, "half way down the funnel {w:?}");
        assert!((w[2] - 3.0).abs() < 0.3, "below the funnel {w:?}");
        assert!((w[3] - 3.0).abs() < 0.3, "deep in {w:?}");
        // A straight hole of the same size is 3 mm wide right at the mouth.
        let straight = hole_width_in_block(crate::scene::DrainHole { diameter: 3.0, ..Default::default() }, &[0.25]);
        assert!((straight[0] - 3.0).abs() < 0.3, "{straight:?}");
    }
}
