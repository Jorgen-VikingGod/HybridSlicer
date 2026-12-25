//! File format plugins (`exporter`). For a filament print the plugin gets the finished G-code
//! and answers with the file's bytes. For a resin print it works in two phases: each layer's
//! picture is encoded on its own (side by side), then one call gets a header with the size of
//! every encoded layer and answers with a recipe for the file: its own bytes, and which encoded
//! layer goes where. The layers never pass through one call, so large prints fit. The host
//! writes the file; a plugin never opens one.

use super::super::manifest::{Kind, Printer};
use super::super::sandbox::{Budget, Hooks};
use super::super::Plugin;
use crate::resin::export::Thumbnail;
use crate::resin::{ResinJob, ResinResult};
use crate::slicing::Progress;
use rayon::prelude::*;
use serde_json::{json, Map, Value};
use std::sync::Arc;

pub const FILE_MAGIC: &[u8; 4] = b"HSF1";
pub const RECIPE_MAGIC: &[u8; 4] = b"HSR1";

/// The exporter among `plugins` that writes files ending in `ext` for this printer.
pub fn find<'a>(plugins: &'a [Arc<Plugin>], ext: &str, resin: bool) -> Option<&'a Arc<Plugin>> {
    let ext = ext.trim_start_matches('.').to_lowercase();
    plugins.iter().find(|p| p.manifest.kind == Kind::Exporter && p.manifest.printer.shows(resin) && p.manifest.printer != Printer::Both && p.manifest.extensions.iter().any(|e| e.to_lowercase() == ext))
}

/// The exporter for `path`'s file name ending, if one is installed.
pub fn for_path<'a>(plugins: &'a [Arc<Plugin>], path: &std::path::Path, resin: bool) -> Option<&'a Arc<Plugin>> {
    find(plugins, path.extension()?.to_str()?, resin)
}

fn checked(p: &Plugin, out: Vec<u8>) -> Result<Vec<u8>, String> {
    if out.is_empty() {
        return Err(format!("The plugin {} wrote an empty file.", p.manifest.name));
    }
    Ok(out)
}

/// A filament print's file: the plugin gets the G-code.
pub fn fdm(p: &Plugin, gcode: &str, name: &str, hooks: &Hooks) -> Result<Vec<u8>, String> {
    let context = json!({"kind": "exporter", "printer": "fdm", "phase": "file", "name": name});
    let out = p.run(gcode.as_bytes(), &Map::new(), context, Budget::heavy(gcode.len()), hooks)?;
    checked(p, out)
}

/// A resin print's file, in the two phases.
pub fn resin(p: &Plugin, job: &ResinJob, res: &ResinResult, thumb: Option<&Thumbnail>, progress: &Progress) -> Result<Vec<u8>, String> {
    let spec = res.spec.ok_or("Slice the plate first.")?;
    let hooks = progress.plugin_hooks();
    let proc = &job.process;
    let count = res.layers.len();
    let layer_info = |i: usize| {
        let s = &res.stats[i];
        let mv = s.moved(proc.layer_move((i as u32) < proc.bottom_layers));
        json!({"index": i, "z": s.z, "area_mm2": s.area_mm2, "exposure_s": s.exposure, "lift_mm": mv.lift, "lift_speed": mv.lift_speed, "wait_s": mv.rest_before_cure, "bottom": (i as u32) < proc.bottom_layers})
    };
    progress.set(0.05, "Running plugins");
    let pixels = spec.width as usize * spec.height as usize;
    let done = std::sync::atomic::AtomicUsize::new(0);
    let layers: Result<Vec<Vec<u8>>, String> = (0..count)
        .into_par_iter()
        .map(|i| {
            let mut px = vec![0u8; pixels];
            res.layers[i].decode(&mut px);
            let context = json!({"kind": "exporter", "printer": "resin", "phase": "layer", "width": spec.width, "height": spec.height, "count": count, "layer": layer_info(i)});
            let out = p.run(&px, &Map::new(), context, Budget::light(px.len()), &hooks)?;
            let n = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            progress.set(0.05 + 0.8 * n as f32 / count.max(1) as f32, "Running plugins");
            Ok(out)
        })
        .collect();
    let layers = layers?;
    let header = json!({
        "name": job.name,
        "printer": {"name": job.printer.name, "width": spec.width, "height": spec.height, "size_mm": [spec.size_x, spec.size_y], "height_mm": job.printer.height, "mirror": [spec.mirror_x, spec.mirror_y]},
        "anti_alias": spec.samples,
        "layer_height": proc.layer_height,
        "bottom_layers": proc.bottom_layers,
        "exposure_s": job.material.exposure,
        "bottom_exposure_s": job.material.bottom_exposure,
        "total_time_s": res.total_time,
        "volume_ml": res.volume_ml,
        "thumbnail": thumb.map(|(w, h, _)| json!({"width": w, "height": h})),
        "layers": (0..count).map(layer_info).collect::<Vec<Value>>(),
        "layer_sizes": layers.iter().map(Vec::len).collect::<Vec<usize>>(),
    });
    let input = container(&header, &[thumb.map(|t| t.2.as_slice()).unwrap_or(&[])]);
    progress.set(0.9, "Running plugins");
    let context = json!({"kind": "exporter", "printer": "resin", "phase": "file", "count": count});
    let recipe = p.run(&input, &Map::new(), context, Budget::heavy(input.len()), &hooks)?;
    let out = follow(&recipe, &layers).map_err(|e| format!("The plugin {} answered with a recipe that can't be used: {e}.", p.manifest.name))?;
    checked(p, out)
}

/// Builds the file from a recipe: `"HSR1"`, a u32 count of parts, then each part as a u8 tag
/// and a u32: tag 0 is followed by that many bytes to write, tag 1 names an encoded layer.
pub fn follow(recipe: &[u8], layers: &[Vec<u8>]) -> Result<Vec<u8>, String> {
    if recipe.len() < 8 || &recipe[0..4] != RECIPE_MAGIC {
        return Err("it doesn't start with \"HSR1\"".into());
    }
    let word = |at: usize| recipe.get(at..).and_then(|w| w.first_chunk()).map(|w| u32::from_le_bytes(*w) as usize).ok_or("it ends early");
    let parts = word(4)?;
    let mut out = Vec::new();
    let mut at = 8;
    for _ in 0..parts {
        let tag = *recipe.get(at).ok_or("it ends early")?;
        let n = word(at + 1)?;
        at += 5;
        match tag {
            0 => {
                out.extend_from_slice(recipe.get(at..at + n).ok_or("it ends early")?);
                at += n;
            }
            1 => out.extend_from_slice(layers.get(n).ok_or_else(|| format!("it names layer {n}, and there are {}", layers.len()))?),
            t => return Err(format!("{t} isn't a kind of part")),
        }
    }
    if at != recipe.len() {
        return Err("there is more after its last part".into());
    }
    Ok(out)
}

/// The input of the file phase: `"HSF1"`, the header JSON, then the blobs, each with its
/// length first (u32, little-endian).
pub fn container(header: &Value, blobs: &[&[u8]]) -> Vec<u8> {
    container_with(FILE_MAGIC, header, blobs)
}

/// The same form with another name first; support plugins use it too.
pub fn container_with(magic: &[u8; 4], header: &Value, blobs: &[&[u8]]) -> Vec<u8> {
    let head = header.to_string();
    let mut out = Vec::with_capacity(12 + head.len() + blobs.iter().map(|b| b.len() + 4).sum::<usize>());
    out.extend_from_slice(magic);
    out.extend_from_slice(&(head.len() as u32).to_le_bytes());
    out.extend_from_slice(head.as_bytes());
    out.extend_from_slice(&(blobs.len() as u32).to_le_bytes());
    for b in blobs {
        out.extend_from_slice(&(b.len() as u32).to_le_bytes());
        out.extend_from_slice(b);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Arc<Plugin> {
        Arc::new(Plugin::from_file(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugins").join(name)).unwrap())
    }

    /// The Numbered G-code example gives every command its number and a checksum a printer
    /// accepts, and is only offered for filament files ending in .gcn.
    #[test]
    fn a_filament_format_plugin_writes_its_file() {
        let p = fixture("numbered_gcode.wasm");
        let list = vec![p.clone()];
        assert!(for_path(&list, std::path::Path::new("/x/print.GCN"), false).is_some());
        assert!(for_path(&list, std::path::Path::new("/x/print.gcn"), true).is_none());
        assert!(for_path(&list, std::path::Path::new("/x/print.gcode"), false).is_none());
        let out = fdm(&p, "; start\nG28\n\nG1 X10 Y10 E1 ; move\nM104 S0\n", "cube", &Hooks::default()).unwrap();
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4);
        for (n, l) in lines.iter().enumerate() {
            let (body, sum) = l.rsplit_once('*').unwrap();
            assert!(body.starts_with(&format!("N{n} ")));
            assert_eq!(sum.parse::<u8>().unwrap(), body.bytes().fold(0, |a, b| a ^ b));
        }
        assert_eq!(lines[2].split_once(' ').unwrap().1.rsplit_once('*').unwrap().0, "G1 X10 Y10 E1");
    }

    /// The PNG stack example writes a tar holding info.json, the preview and each layer as a
    /// PNG equal to the sliced layer, pixel for pixel.
    #[test]
    fn a_resin_format_plugin_writes_every_layer() {
        let (job, res) = crate::resin::export::tests::two_stage_job();
        let spec = res.spec.unwrap();
        let thumb: Thumbnail = (4, 3, (0..36).map(|i| i as u8 * 7).collect());
        let tar = resin(&fixture("png_stack.wasm"), &job, &res, Some(&thumb), &Progress::default()).unwrap();
        let mut files = Vec::new();
        let mut at = 0;
        while at + 512 <= tar.len() && tar[at] != 0 {
            let name = String::from_utf8(tar[at..at + 100].iter().take_while(|&&b| b != 0).copied().collect()).unwrap();
            let size = usize::from_str_radix(std::str::from_utf8(&tar[at + 124..at + 135]).unwrap(), 8).unwrap();
            files.push((name, tar[at + 512..at + 512 + size].to_vec()));
            at += 512 + size.div_ceil(512) * 512;
        }
        assert_eq!(files.len(), res.layers.len() + 2);
        assert_eq!(files[0].0, "info.json");
        let info: Value = serde_json::from_slice(&files[0].1).unwrap();
        assert_eq!(info["layers"].as_array().unwrap().len(), res.layers.len());
        let picture = |data: &[u8]| {
            let mut r = png::Decoder::new(std::io::Cursor::new(data.to_vec())).read_info().unwrap();
            let mut buf = vec![0; r.output_buffer_size().unwrap()];
            let i = r.next_frame(&mut buf).unwrap();
            buf.truncate(i.buffer_size());
            (i.width, i.height, buf)
        };
        assert_eq!(files[1].0, "preview.png");
        assert_eq!(picture(&files[1].1), (4, 3, thumb.2.clone()));
        let mut packed = 0;
        for (i, (name, data)) in files[2..].iter().enumerate() {
            assert_eq!(name, &format!("layer{:05}.png", i + 1));
            let mut px = vec![0u8; spec.width as usize * spec.height as usize];
            res.layers[i].decode(&mut px);
            let (w, h, got) = picture(data);
            assert_eq!((w, h), (spec.width, spec.height));
            assert!(got == px, "layer {i} matches");
            packed += data.len();
        }
        assert!(packed * 20 < res.layers.len() * px_count(&spec), "the layers are packed small: {packed} bytes");
    }

    fn px_count(spec: &crate::resin::raster::RasterSpec) -> usize {
        spec.width as usize * spec.height as usize
    }

    #[test]
    fn recipes_are_checked() {
        let layers = vec![b"AB".to_vec(), b"C".to_vec()];
        let mut r = RECIPE_MAGIC.to_vec();
        r.extend_from_slice(&3u32.to_le_bytes());
        r.push(0);
        r.extend_from_slice(&2u32.to_le_bytes());
        r.extend_from_slice(b"hi");
        r.push(1);
        r.extend_from_slice(&1u32.to_le_bytes());
        r.push(1);
        r.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(follow(&r, &layers).unwrap(), b"hiCAB");
        let mut bad = r.clone();
        let last = bad.len() - 4;
        bad[last..].copy_from_slice(&2u32.to_le_bytes());
        assert!(follow(&bad, &layers).unwrap_err().contains("layer 2"));
        assert!(follow(&r[..r.len() - 1], &layers).is_err());
        assert!(follow(b"HSR0", &layers).is_err());
    }
}
