//! Elegoo `.goo` files. Version 3.0: big-endian header with two previews, one
//! fixed-size record per layer, and a run-length packed picture with a checksum for
//! every layer. Version 5.1 (Jupiter 2): the same header in little-endian order,
//! then tables the printer streams from, the layer records, each layer packed as a
//! left and a right half, and an MD5 check at the end. The 5.1 layout follows the
//! Open Resin Alliance's Elegoo plugin (MIT, see NOTICE).

use super::export::Thumbnail;
use super::raster::LayerImage;
use super::{ResinJob, ResinResult};
use crate::slicing::Progress;
use rayon::prelude::*;
use std::path::Path;

const MAGIC: [u8; 8] = [0x07, 0x00, 0x00, 0x00, 0x44, 0x4C, 0x50, 0x00];
const SMALL: u32 = 116;
const BIG: u32 = 290;
const HEADER_SIZE: usize = 195_477;
const LAYER_DEF_SIZE: usize = 70;
const CRLF: [u8; 2] = [0x0D, 0x0A];

/// The file being written; the flag says little-endian (version 5.1).
struct Out(Vec<u8>, bool);

impl Out {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&if self.1 { v.to_le_bytes() } else { v.to_be_bytes() });
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&if self.1 { v.to_le_bytes() } else { v.to_be_bytes() });
    }
    fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&if self.1 { v.to_le_bytes() } else { v.to_be_bytes() });
    }
    /// Text in a field of fixed width, padded with zeros and always cut short
    /// enough to leave a terminating zero.
    fn text(&mut self, s: &str, width: usize) {
        let mut b: Vec<u8> = s.bytes().filter(|c| c.is_ascii() && *c != 0).collect();
        b.truncate(width - 1);
        b.resize(width, 0);
        self.0.extend_from_slice(&b);
    }
}

/// Picture scaled to `size` x `size`, two bytes per pixel (5-6-5 bits) in the file's order.
fn preview(thumb: Option<&Thumbnail>, size: u32, le: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity((size * size * 2) as usize);
    for y in 0..size {
        for x in 0..size {
            let (r, g, b) = match thumb {
                Some((tw, th, rgb)) if *tw > 0 && *th > 0 => {
                    let sx = (x * *tw / size) as usize;
                    let sy = (y * *th / size) as usize;
                    let i = (sx + sy * *tw as usize) * 3;
                    (rgb[i] as u16, rgb[i + 1] as u16, rgb[i + 2] as u16)
                }
                _ => (40, 44, 52),
            };
            let v = (r & 0xF8) << 8 | (g & 0xFC) << 3 | b >> 3;
            out.extend_from_slice(&if le { v.to_le_bytes() } else { v.to_be_bytes() });
        }
    }
    out
}

fn add_run(out: &mut Vec<u8>, stride: u64, color: u8, previous: u8) {
    if stride == 0 {
        return;
    }
    let diff = (color as i16 - previous as i16).unsigned_abs() as u8;
    if diff <= 0x0F && stride <= 255 && color > 0 && color < 255 {
        let mut b = 0x80 | diff;
        if stride > 1 {
            b |= 0x10;
        }
        if color < previous {
            b |= 0x20;
        }
        out.push(b);
        if stride > 1 {
            out.push(stride as u8);
        }
        return;
    }
    // Longer than the format can count: split into several pieces.
    let mut left = stride;
    while left > 0 {
        let part = left.min(0x0FFF_FFFF);
        left -= part;
        let extra: u8 = match part {
            0..=0xF => 0,
            0x10..=0xFFF => 1,
            0x1000..=0xF_FFFF => 2,
            _ => 3,
        };
        let kind: u8 = match color {
            0 => 0x00,
            255 => 0xC0,
            _ => 0x40,
        };
        out.push(kind | extra << 4 | (part & 0xF) as u8);
        if color > 0 && color < 255 {
            out.push(color);
        }
        if extra >= 3 {
            out.push((part >> 20) as u8);
        }
        if extra >= 2 {
            out.push((part >> 12) as u8);
        }
        if extra >= 1 {
            out.push((part >> 4) as u8);
        }
    }
}

/// One layer as the format stores it: `0x55`, the packed runs, then a
/// checksum (the inverted sum of everything between).
pub fn encode_layer(img: &LayerImage) -> Vec<u8> {
    let mut out = vec![0x55u8];
    let (mut previous, mut current, mut stride) = (0u8, 0u8, 0u64);
    for (v, n) in img.runs() {
        if v == current {
            stride += n;
        } else {
            add_run(&mut out, stride, current, previous);
            stride = n;
            previous = current;
            current = v;
        }
    }
    add_run(&mut out, stride, current, previous);
    let sum = out[1..].iter().fold(0u8, |a, b| a.wrapping_add(*b));
    out.push(!sum);
    out
}

/// "2026-01-31 12:00:00" in UTC, from the system clock.
fn timestamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    // Days since 1970-01-01 to a calendar date.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}", rest / 3600, rest % 3600 / 60, rest % 60)
}

pub fn write(path: &Path, job: &ResinJob, res: &ResinResult, thumb: Option<&Thumbnail>, progress: &Progress) -> Result<(), String> {
    let bytes = build(job, res, thumb, progress)?;
    progress.set(0.9, "Saving file");
    crate::save::write(path, &bytes)
}

/// The printer's name as Elegoo's own slicer spells it in a 5.1 file.
fn elegoo_name(name: &str) -> String {
    match name.strip_prefix("Elegoo ") {
        Some(rest) => format!("ELEGOO {rest}"),
        None => name.to_string(),
    }
}

pub fn build(job: &ResinJob, res: &ResinResult, thumb: Option<&Thumbnail>, progress: &Progress) -> Result<Vec<u8>, String> {
    let spec = res.spec.ok_or("Slice the plate first.")?;
    if spec.width > u16::MAX as u32 || spec.height > u16::MAX as u32 {
        return Err("The screen is too large for the GOO format.".into());
    }
    let v5 = job.printer.goo == crate::profiles::GooKind::V5;
    let p = &job.process;
    let m = &job.material;
    let n = res.layers.len();

    progress.set(0.1, "Packing layers");
    let encoded: Vec<Vec<u8>> = if v5 { Vec::new() } else { res.layers.par_iter().map(encode_layer).collect() };
    let total: usize = encoded.iter().map(|e| e.len() + LAYER_DEF_SIZE + 2).sum();
    let mut f = Out(Vec::with_capacity(HEADER_SIZE + total + 16), v5);

    // ---- header. A 5.1 file must name Elegoo's own slicer, or the printer refuses it.
    if v5 {
        let printer = elegoo_name(&job.printer.name);
        f.0.extend_from_slice(b"V5.1");
        f.0.extend_from_slice(&MAGIC);
        f.text("ELEGOO SatelLite", 32);
        f.text(env!("CARGO_PKG_VERSION"), 24);
        f.text(&timestamp(), 24);
        f.text(&printer, 32);
        f.text(&printer, 32);
        f.text(V5_PROFILE, 32);
    } else {
        f.0.extend_from_slice(b"V3.0");
        f.0.extend_from_slice(&MAGIC);
        f.text("HybridSlicer", 32);
        f.text(env!("CARGO_PKG_VERSION"), 24);
        f.text(&timestamp(), 24);
        f.text(&job.printer.name, 32);
        f.text("DLP", 32);
        f.text(&p.name, 32);
    }
    f.u16(spec.samples.clamp(1, 8) as u16); // anti-aliasing level
    f.u16(1); // grey level
    f.u16(0); // blur level
    f.0.extend_from_slice(&preview(thumb, SMALL, v5));
    f.0.extend_from_slice(&CRLF);
    f.0.extend_from_slice(&preview(thumb, BIG, v5));
    f.0.extend_from_slice(&CRLF);
    f.u32(n as u32);
    f.u16(spec.width as u16);
    f.u16(spec.height as u16);
    // The layer pictures are already mirrored when the printer needs it.
    f.u8(0);
    f.u8(0);
    f.f32(spec.size_x);
    f.f32(spec.size_y);
    f.f32(job.printer.height);
    f.f32(p.layer_height);
    f.f32(m.exposure);
    // Rests: with only a rest before each exposure the light-off mode does it;
    // rests after curing or lifting need the wait-time mode and its six values.
    let (bm, nm) = (p.layer_move(true), p.layer_move(false));
    let waits = [bm, nm].iter().any(|m| m.rest_after_cure > 0.0 || m.rest_after_lift > 0.0);
    f.u8(waits as u8);
    f.f32(p.light_off);
    for v in [bm.rest_after_cure, bm.rest_after_lift, bm.rest_before_cure, nm.rest_after_cure, nm.rest_after_lift, nm.rest_before_cure] {
        f.f32(if waits { v } else { 0.0 });
    }
    f.f32(m.bottom_exposure);
    f.u32(p.bottom_layers);
    // Lift and way down: the first parts, then the second parts. A second
    // part without a height keeps its speed at 0, as one-part moves always did.
    let second = |h: f32, v: f32| if h > 0.0 { v } else { 0.0 };
    for v in [bm.lift, bm.lift_speed, nm.lift, nm.lift_speed, bm.retract, bm.retract_speed, nm.retract, nm.retract_speed] {
        f.f32(v);
    }
    for v in [bm.lift2, second(bm.lift2, bm.lift_speed2), nm.lift2, second(nm.lift2, nm.lift_speed2), bm.retract2, second(bm.retract2, bm.retract_speed2), nm.retract2, second(nm.retract2, nm.retract_speed2)] {
        f.f32(v);
    }
    f.u16(255);
    f.u16(255);
    // Version 3 marks settings stored per layer with 1; 5.1 calls the same thing 0.
    f.u8(if v5 { 0 } else { 1 });
    f.u32(res.total_time as u32);
    f.f32(res.volume_ml * 1000.0);
    f.f32(res.weight_g);
    f.f32(res.cost);
    f.text("$", 8);
    f.u32(HEADER_SIZE as u32);
    f.u8(1); // grey scale level
    f.u16(p.transition_layers.min(u16::MAX as u32) as u16);
    if f.0.len() != HEADER_SIZE {
        return Err(format!("internal error: header is {} bytes", f.0.len()));
    }
    if v5 {
        return Ok(v5_body(f, job, res, &spec, waits));
    }

    // ---- layers
    for (i, data) in encoded.iter().enumerate() {
        let s = &res.stats[i];
        let mv = s.moved(if (i as u32) < p.bottom_layers { bm } else { nm });
        f.u16(0); // no pause
        f.f32(job.printer.height);
        f.f32(s.z);
        f.f32(s.exposure);
        f.f32(mv.rest_before_cure);
        for v in [mv.rest_after_cure, mv.rest_after_lift, mv.rest_before_cure] {
            f.f32(if waits { v } else { 0.0 });
        }
        for v in [mv.lift, mv.lift_speed, mv.lift2, second(mv.lift2, mv.lift_speed2), mv.retract, mv.retract_speed, mv.retract2, second(mv.retract2, mv.retract_speed2)] {
            f.f32(v);
        }
        f.u16(255);
        f.0.extend_from_slice(&CRLF);
        f.u32(data.len() as u32);
        f.0.extend_from_slice(data);
        f.0.extend_from_slice(&CRLF);
    }
    f.0.extend_from_slice(&[0, 0, 0]);
    f.0.extend_from_slice(&MAGIC);
    Ok(f.0)
}

// ------------------------------------------------------------------- 5.1

/// The profile name the header and the end of a 5.1 file must both carry.
const V5_PROFILE: &str = "Normal";
/// Each layer is packed as this many side-by-side parts of the screen.
const V5_PARTS: usize = 2;
const V5_TABLE_MARK: u32 = HEADER_SIZE as u32 + 15;
const V5_TABLE: u64 = V5_TABLE_MARK as u64 + 1;
const V5_LAYER_DEF: u64 = 66;
const V5_END_PAD: u64 = 14;
const V5_END_BLOB: usize = 142;

/// The tables, layer records, packed layers and the MD5 check that follow the header.
fn v5_body(mut f: Out, job: &ResinJob, res: &ResinResult, spec: &super::raster::RasterSpec, waits: bool) -> Vec<u8> {
    let p = &job.process;
    let (w, h) = (spec.width as u64, spec.height as u64);
    let parts: Vec<[Vec<u8>; V5_PARTS]> = res.layers.par_iter().map(|img| v5_split(img, w, h).map(|runs| v5_pack(&runs))).collect();

    let l = res.layers.len() as u64;
    let second_table = V5_TABLE + l * 8;
    let end_pad = V5_TABLE + l * 24 + 1;
    let defs = V5_TABLE + l * 24 + V5_END_PAD;
    let packed: u64 = parts.iter().flatten().map(|b| b.len() as u64).sum();
    let end = defs + l * V5_LAYER_DEF + packed;

    // Where the printer finds the tables.
    f.u8(V5_PARTS as u8);
    f.u32(V5_TABLE_MARK);
    f.u32(second_table as u32);
    f.u32(end_pad as u32);
    f.u8(0);
    f.u8(8); // bits per pixel
    f.u8(0xA1);
    debug_assert_eq!(f.0.len() as u64, V5_TABLE);

    // One entry per layer record.
    for i in 0..l {
        f.u32((defs + i * V5_LAYER_DEF) as u32);
        f.u32(V5_LAYER_DEF as u32);
    }
    // One entry per packed part: the place in the printer's memory it streams to.
    let mut at: u64 = 0x3A2 + 50_049_024 + 23_040 * l;
    for (k, block) in parts.iter().flatten().enumerate() {
        let size = block.len() as u64 * 256;
        f.u32(at as u32);
        f.u32((size + (at >> 32)) as u32);
        at += size;
        if k == 0 {
            at -= 162;
        }
    }
    f.u8(0);
    f.u8(0xA3);
    f.u32(1);
    f.u32(end as u32);
    f.u32(V5_END_BLOB as u32);
    debug_assert_eq!(f.0.len() as u64, defs);

    let (bm, nm) = (p.layer_move(true), p.layer_move(false));
    let second = |h: f32, v: f32| if h > 0.0 { v } else { 0.0 };
    for (i, s) in res.stats.iter().enumerate() {
        let mv = s.moved(if (i as u32) < p.bottom_layers { bm } else { nm });
        f.u16(0); // no pause
        f.f32(0.0);
        f.f32(s.z);
        f.f32(s.exposure);
        f.f32(mv.rest_before_cure);
        for v in [mv.rest_after_cure, mv.rest_after_lift, mv.rest_before_cure] {
            f.f32(if waits { v } else { 0.0 });
        }
        for v in [mv.lift, mv.lift_speed, mv.lift2, second(mv.lift2, mv.lift_speed2), mv.retract, mv.retract_speed, mv.retract2, second(mv.retract2, mv.retract_speed2)] {
            f.f32(v);
        }
        f.u16(255);
        f.0.extend_from_slice(&CRLF);
    }
    for block in parts.iter().flatten() {
        f.0.extend_from_slice(block);
    }
    debug_assert_eq!(f.0.len() as u64, end);

    // The profile name again, then the MD5 of everything before, as lowercase hex.
    let mut blob = vec![0x66];
    blob.extend_from_slice(V5_PROFILE.as_bytes());
    blob.resize(V5_END_BLOB - 10, 0);
    blob.extend_from_slice(&1.15f32.to_le_bytes());
    blob.extend_from_slice(&0u32.to_le_bytes());
    blob.extend_from_slice(&CRLF);
    f.0.extend_from_slice(&blob);
    use md5::Digest;
    let sum = md5::Md5::digest(&f.0);
    let hex: String = sum.iter().map(|b| format!("{b:02x}")).collect();
    f.0.extend_from_slice(hex.as_bytes());
    f.0
}

/// The runs of a layer's left and right halves, each read row by row.
fn v5_split(img: &LayerImage, w: u64, h: u64) -> [Vec<(u8, u64)>; V5_PARTS] {
    let half = w / 2;
    let mut parts: [Vec<(u8, u64)>; V5_PARTS] = Default::default();
    let mut add = |k: usize, v: u8, n: u64| match parts[k].last_mut() {
        Some((level, m)) if *level == v => *m += n,
        _ => parts[k].push((v, n)),
    };
    let mut pos = 0u64;
    for (v, n) in img.runs() {
        let end = (pos + n).min(w * h);
        while pos < end {
            let x = pos % w;
            let row_end = (pos - x + w).min(end);
            if x < half {
                let stop = row_end.min(pos - x + half);
                add(0, v, stop - pos);
                pos = stop;
            } else {
                add(1, v, row_end - pos);
                pos = row_end;
            }
        }
    }
    // A picture that stops short is dark to the end.
    while pos < w * h {
        let x = pos % w;
        let (k, stop) = if x < half { (0, pos - x + half) } else { (1, pos - x + w) };
        add(k, 0, stop - pos);
        pos = stop;
    }
    parts
}

/// Pack one part of the screen the way 5.1 stores it: one grey level carried from
/// chunk to chunk, a chunk that sets a new level, a chunk that changes it by a little
/// for one pixel, and chunks that repeat it. Framed by 0x55, a checksum and a line end.
fn v5_pack(runs: &[(u8, u64)]) -> Vec<u8> {
    let mut body = Vec::with_capacity(runs.len() * 3 + 8);
    let repeat = |body: &mut Vec<u8>, mut n: u64| {
        while n > 0 {
            let take = n.min(1 << 28);
            let mut v = (take - 1) as u32;
            let low = (v & 0xF) as u8;
            v >>= 4;
            let mut ext = Vec::with_capacity(3);
            while v > 0 {
                ext.push(v as u8);
                v >>= 8;
            }
            body.push(0x40 | (ext.len() as u8) << 4 | low);
            body.extend_from_slice(&ext);
            n -= take;
        }
    };
    let mut active = 0u8;
    for &(level, n) in runs {
        if level == active {
            repeat(&mut body, n);
            continue;
        }
        let diff = level as i32 - active as i32;
        active = level;
        if n == 1 && (-32..=32).contains(&diff) {
            body.push(if diff == 32 { 0xA0 } else { 0x80 | ((diff + 0x20) as u8 & 0x3F) });
            continue;
        }
        let first = n.min(8);
        body.push((first - 1) as u8);
        body.push(level);
        repeat(&mut body, n - first);
    }
    let sum = body.iter().fold(0u8, |a, &b| a.wrapping_add(b));
    let mut out = Vec::with_capacity(body.len() + 4);
    out.push(0x55);
    out.extend_from_slice(&body);
    out.push(!sum);
    out.extend_from_slice(&CRLF);
    out
}

/// Unpack one part written by `v5_pack`, checking its frame and checksum.
#[cfg(test)]
pub fn v5_unpack(block: &[u8], pixels: usize) -> Result<Vec<u8>, String> {
    if block.len() < 4 || block[0] != 0x55 || block[block.len() - 2..] != CRLF {
        return Err("bad frame".into());
    }
    let body = &block[1..block.len() - 3];
    if !body.iter().fold(0u8, |a, &b| a.wrapping_add(b)) != block[block.len() - 3] {
        return Err("bad checksum".into());
    }
    let mut out = vec![0u8; pixels];
    let (mut i, mut q, mut active) = (0usize, 0usize, 0u8);
    while q < body.len() {
        let b = body[q];
        q += 1;
        let (level, n) = match b {
            0x00..=0x07 => {
                q += 1;
                (body[q - 1], b as usize + 1)
            }
            0x40..=0x7F => {
                let mut n = (b & 0xF) as usize;
                for k in 0..((b >> 4) & 3) as usize {
                    n |= (body[q] as usize) << (4 + 8 * k);
                    q += 1;
                }
                (active, n + 1)
            }
            0x80..=0xBF => {
                let d = if b == 0xA0 { 32 } else { (b & 0x3F) as i32 - 0x20 };
                ((active as i32 + d) as u8, 1)
            }
            _ => return Err(format!("unexpected byte {b:#x}")),
        };
        if i + n > pixels {
            return Err("too many pixels".into());
        }
        out[i..i + n].fill(level);
        active = level;
        i += n;
    }
    if i != pixels {
        return Err(format!("{i} of {pixels} pixels"));
    }
    Ok(out)
}

/// Read a layer back. Only used to check what `encode_layer` wrote.
#[cfg(test)]
pub fn decode_layer(data: &[u8], out: &mut [u8]) -> Result<(), String> {
    if data.len() < 3 || data[0] != 0x55 {
        return Err("bad start".into());
    }
    let body = &data[1..data.len() - 1];
    let sum = body.iter().fold(0u8, |a, b| a.wrapping_add(*b));
    if !sum != data[data.len() - 1] {
        return Err("bad checksum".into());
    }
    let (mut i, mut pos, mut color) = (0usize, 0usize, 0u8);
    while i < body.len() {
        let b = body[i];
        i += 1;
        let stride;
        match b >> 6 {
            2 => {
                let d = b & 0x0F;
                color = if b & 0x20 != 0 { color.wrapping_sub(d) } else { color.wrapping_add(d) };
                if b & 0x10 != 0 {
                    stride = body[i] as usize;
                    i += 1;
                } else {
                    stride = 1;
                }
            }
            kind => {
                color = match kind {
                    0 => 0,
                    3 => 255,
                    _ => {
                        let c = body[i];
                        i += 1;
                        c
                    }
                };
                let extra = ((b >> 4) & 3) as usize;
                let mut s = (b & 0x0F) as usize;
                for k in 0..extra {
                    s |= (body[i + k] as usize) << (4 + 8 * (extra - 1 - k));
                }
                i += extra;
                stride = s;
            }
        }
        if pos + stride > out.len() {
            return Err("too many pixels".into());
        }
        out[pos..pos + stride].fill(color);
        pos += stride;
    }
    out[pos..].fill(0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn le32(b: &[u8], o: usize) -> u32 {
        u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
    }
    fn lef(b: &[u8], o: usize) -> f32 {
        f32::from_le_bytes(b[o..o + 4].try_into().unwrap())
    }

    #[test]
    fn goo_5_tables_lead_to_every_layer_and_the_check_matches() {
        let (mut job, res) = crate::resin::export::tests::two_stage_job();
        job.printer.goo = crate::profiles::GooKind::V5;
        job.printer.name = "Elegoo Jupiter 2".into();
        let b = build(&job, &res, None, &Progress::default()).unwrap();
        assert_eq!(&b[0..4], b"V5.1");
        assert!(b[12..].starts_with(b"ELEGOO SatelLite\0"));
        assert!(b[92..].starts_with(b"ELEGOO Jupiter 2\0"));
        let n = res.layers.len();
        assert_eq!(le32(&b, 195_310) as usize, n);
        assert_eq!(le32(&b, HEADER_SIZE - 7) as usize, HEADER_SIZE);
        assert_eq!(b[HEADER_SIZE] as usize, V5_PARTS);
        assert_eq!(le32(&b, HEADER_SIZE + 1), V5_TABLE_MARK);
        assert_eq!(b[V5_TABLE_MARK as usize], 0xA1);

        // The MD5 of everything before it ends the file, after the profile name.
        let (body, sum) = b.split_at(b.len() - 32);
        use md5::Digest;
        let want: String = md5::Md5::digest(body).iter().map(|x| format!("{x:02x}")).collect();
        assert_eq!(sum, want.as_bytes());
        let blob = &body[body.len() - V5_END_BLOB..];
        assert!(blob.starts_with(b"\x66Normal\0"));

        // Layer records hold height, exposure and both parts of the move.
        let spec = res.spec.unwrap();
        let (w, h) = (spec.width as usize, spec.height as usize);
        let first = le32(&b, V5_TABLE as usize) as usize;
        for i in 0..n {
            let def = le32(&b, V5_TABLE as usize + i * 8) as usize;
            assert_eq!(def, first + i * V5_LAYER_DEF as usize);
            assert!((lef(&b, def + 6) - res.stats[i].z).abs() < 1e-6);
            assert!((lef(&b, def + 10) - res.stats[i].exposure).abs() < 1e-6);
            let mv = job.process.layer_move((i as u32) < job.process.bottom_layers);
            assert!((lef(&b, def + 30) - mv.lift).abs() < 1e-6);
            assert!((lef(&b, def + 38) - mv.lift2).abs() < 1e-6);
            assert_eq!(&b[def + 64..def + 66], &CRLF);
        }

        // The packed halves follow the records and unpack to the layer, grey for grey.
        let mut at = first + n * V5_LAYER_DEF as usize;
        let half = w / 2;
        for (i, img) in res.layers.iter().enumerate() {
            let mut px = vec![0u8; w * h];
            img.decode(&mut px);
            for (x0, cols) in [(0, half), (half, w - half)] {
                let len = b[at..].windows(2).position(|p| p == CRLF).unwrap() + 2;
                let got = v5_unpack(&b[at..at + len], cols * h).unwrap();
                for y in 0..h {
                    assert_eq!(&got[y * cols..(y + 1) * cols], &px[y * w + x0..y * w + x0 + cols], "layer {i} row {y}");
                }
                at += len;
            }
        }
        assert_eq!(at, body.len() - V5_END_BLOB);
    }

    #[test]
    fn goo_5_packing_keeps_greys_single_pixels_and_long_runs() {
        let mut runs = vec![(0u8, 70_000u64), (255, 1), (128, 1), (130, 1), (40, 9), (255, 300_000), (0, 3)];
        let total: u64 = runs.iter().map(|r| r.1).sum();
        let block = v5_pack(&runs);
        let got = v5_unpack(&block, total as usize).unwrap();
        let mut want = Vec::new();
        for (v, n) in runs.drain(..) {
            want.extend(std::iter::repeat_n(v, n as usize));
        }
        assert_eq!(got, want);
    }

    /// The Care for big layers example plugin slows the lift and lengthens the rest of every
    /// big layer above the bottom ones, and the .goo records carry it; the bottom layers and a
    /// plugin that hands every layer back leave the file as it was.
    #[test]
    fn resin_layer_plugins_reach_the_goo_layer_records() {
        use crate::plugins::{Plugin, Step};
        let (mut job, res) = crate::resin::export::tests::two_stage_job();
        job.printer.goo = crate::profiles::GooKind::V5;
        let plain = build(&job, &res, None, &Progress::default()).unwrap();

        let echo = Plugin::from_bytes(&crate::plugins::testing::module(&crate::plugins::testing::manifest("org.test.r", "resin-layers", ""), crate::plugins::testing::ECHO), Default::default()).unwrap();
        let mut echoed = res.clone();
        crate::resin::apply_plugins(&mut echoed, &job, &[Step { plugin: std::sync::Arc::new(echo), params: Default::default() }], &Default::default()).unwrap();
        assert_eq!(build(&job, &echoed, None, &Progress::default()).unwrap(), plain, "an echo plugin changes nothing");

        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugins/big_layer_care.wasm");
        let plugin = std::sync::Arc::new(Plugin::from_file(&file).unwrap());
        let params = plugin.manifest.resolve(serde_json::json!({"area": 1.0, "lift_speed": 20.0, "wait": 4.0}).as_object().unwrap()).unwrap();
        let mut cared = res.clone();
        crate::resin::apply_plugins(&mut cared, &job, &[Step { plugin, params }], &Default::default()).unwrap();
        assert!(cared.total_time > res.total_time, "longer rests make a longer print");
        let b = build(&job, &cared, None, &Progress::default()).unwrap();
        let mut changed = 0;
        for i in 0..res.layers.len() {
            let def = le32(&b, V5_TABLE as usize + i * 8) as usize;
            let bottom = (i as u32) < job.process.bottom_layers;
            let mv = job.process.layer_move(bottom);
            let big = !bottom && res.stats[i].area_mm2 >= 1.0;
            let (speed, rest) = if big { (20.0, 4.0f32.max(mv.rest_before_cure)) } else { (mv.lift_speed, mv.rest_before_cure) };
            assert!((lef(&b, def + 34) - speed).abs() < 1e-6, "layer {i}: lift speed {}", lef(&b, def + 34));
            assert!((lef(&b, def + 14) - rest).abs() < 1e-6, "layer {i}: rest {}", lef(&b, def + 14));
            assert!((lef(&b, def + 10) - res.stats[i].exposure).abs() < 1e-6, "the exposure stays");
            changed += big as usize;
        }
        assert!(changed > 5, "most layers are big enough: {changed}");
    }
}
