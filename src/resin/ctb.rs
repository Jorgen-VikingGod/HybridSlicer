//! Chitubox `.ctb` files in versions 4 and 5, plain or encrypted, for printers whose own
//! slicer writes these. Version 3 stays in `export.rs`.
//!
//! The block layout follows the Open Resin Alliance's df-plugin-ctb (MIT, see NOTICE). The
//! encrypted kind keeps the settings block under AES-256-CBC with the key every such file
//! uses; it is written here only so these printers can read prints made with this app.

use super::export::{ctb_preview, encode_rle7, Buf, Thumbnail};
use super::{ResinJob, ResinResult};
use crate::profiles::{CtbKind, LayerMove};
use crate::slicing::Progress;
use aes::cipher::{BlockEncryptMut, KeyIvInit};
use rayon::prelude::*;
use sha2::{Digest, Sha256};
use std::path::Path;

const MAGIC_PLAIN: u32 = 0x12FD_0106;
const MAGIC_ENCRYPTED: u32 = 0x12FD_0107;
const HEADER: u32 = 112;
const PREVIEW_RECORD: u32 = 32;
const PARAMS: u32 = 60;
const SLICER: u32 = 76;
const PARAMS_V4: u32 = 464;
const DISCLAIMER_SIZE: usize = 320;
const LAYER_DEF: u32 = 36;
const LAYER_DEF_EX: u32 = 84;
const ENC_HEADER: u32 = 48;
const ENC_SETTINGS: u32 = 288;
const ENC_LAYER_DEF: u32 = 88;
/// A fixed check value whose SHA-256, encrypted, ends the encrypted file.
const CHECKSUM: u64 = 0xCAFE_BABE;
/// Layer data in version 5 is scrambled with a stream started from this number.
const V5_LAYER_KEY: u32 = 0xEFBE_ADDE;

/// The notice the format's maker asks every file to carry, as their own slicer writes it.
const DISCLAIMER: &[u8] = b"Layout and record format for the ctb and cbddlp file types are the copyrighted programs or codes of CBD Technology (China) Inc..The Customer or User shall not in any manner reproduce, distribute, modify, decompile, disassemble, decrypt, extract, reverse engineer, lease, assign, or sublicense the said programs or codes.";

/// The AES key and starting block, stored scrambled so they don't sit in the binary as is.
const KEY_MASKED: [u8; 32] = [
    0x94, 0x29, 0xEF, 0x54, 0x1E, 0xB0, 0x7B, 0x68, 0x90, 0x26, 0x56, 0x9B, 0x8B, 0x0C, 0xB9, 0xE6, 0xCA, 0x3A, 0x0B, 0x54, 0xDB, 0x0C, 0xCA, 0xC6, 0x36, 0x45, 0xA7, 0x47, 0x9C, 0x20, 0x4B, 0x8D,
];
const IV_MASKED: [u8; 16] = [0x4B, 0x73, 0x6B, 0x62, 0x6A, 0x65, 0x40, 0x75, 0x7D, 0x6F, 0x7E, 0x4A, 0x58, 0x5A, 0x4D, 0x7D];
const MASK: &[u8] = b"DragonFruitFTW";

fn unmask<const N: usize>(masked: [u8; N]) -> [u8; N] {
    let mut out = masked;
    for (i, b) in out.iter_mut().enumerate() {
        *b ^= MASK[i % MASK.len()];
    }
    out
}

fn key_iv() -> ([u8; 32], [u8; 16]) {
    (unmask(KEY_MASKED), unmask(IV_MASKED))
}

/// Encrypt whole 16-byte blocks in place.
fn encrypt(bytes: &mut [u8]) {
    let (key, iv) = key_iv();
    debug_assert_eq!(bytes.len() % 16, 0);
    let mut cipher = cbc::Encryptor::<aes::Aes256>::new(&key.into(), &iv.into());
    for block in bytes.chunks_exact_mut(16) {
        cipher.encrypt_block_mut(block.into());
    }
}

/// Scramble (or unscramble: it is its own inverse) one layer's packed bytes.
pub(super) fn xor_layer(seed: u32, index: u32, bytes: &mut [u8]) {
    if seed == 0 {
        return;
    }
    let step = seed.wrapping_mul(0x2d83_cdac).wrapping_add(0xd8a8_3423);
    let mut key = index.wrapping_mul(0x1e15_30cd).wrapping_add(0xec3d_47cd).wrapping_mul(step);
    for chunk in bytes.chunks_mut(4) {
        for (b, k) in chunk.iter_mut().zip(key.to_le_bytes()) {
            *b ^= k;
        }
        key = key.wrapping_add(step);
    }
}

/// Where a big offset lands in the format's 4 GB pages: page number and offset within it.
fn page(at: u64) -> (u32, u32) {
    ((at >> 32) as u32, at as u32)
}

impl Buf {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn bytes(&mut self, b: &[u8]) {
        self.0.extend_from_slice(b);
    }
    fn at(&self) -> u32 {
        self.0.len() as u32
    }
}

/// What every block needs to know about the print.
struct Print<'a> {
    job: &'a ResinJob,
    res: &'a ResinResult,
    kind: CtbKind,
    width: u32,
    height: u32,
    size_x: f32,
    size_y: f32,
    samples: u32,
    bottom: LayerMove,
    normal: LayerMove,
    layer_key: u32,
}

impl Print<'_> {
    fn version(&self) -> u32 {
        self.kind.version()
    }
    fn projector(&self) -> u32 {
        (self.job.printer.mirror_x || self.job.printer.mirror_y) as u32
    }
    fn software(&self) -> u32 {
        if self.version() >= 5 { 0x0200_0000 } else { 0x0109_0000 }
    }
    fn mv(&self, i: usize) -> &LayerMove {
        if (i as u32) < self.job.process.bottom_layers { &self.bottom } else { &self.normal }
    }
    /// A second part's speed only counts when the part has a height.
    fn second(h: f32, v: f32) -> f32 {
        if h > 0.0 { v } else { 0.0 }
    }

    /// The 11 values that end every layer record: movement, rests and light strength.
    fn layer_tail(&self, f: &mut Buf, i: usize) {
        let m = self.mv(i);
        f.f32(m.lift_total());
        f.f32(m.lift_speed);
        f.f32(m.lift2);
        f.f32(Self::second(m.lift2, m.lift_speed2));
        f.f32(m.retract_speed);
        f.f32(m.retract2);
        f.f32(Self::second(m.retract2, m.retract_speed2));
        f.f32(m.rest_after_cure);
        f.f32(m.rest_after_lift);
        f.f32(m.rest_before_cure);
        f.f32(255.0);
    }

    fn header(&self, f: &mut Buf, big: u32, small: u32, table: u32, params: u32, slicer: u32) {
        let p = &self.job.process;
        let m = &self.job.material;
        f.u32(MAGIC_PLAIN);
        f.u32(self.version());
        f.f32(self.size_x);
        f.f32(self.size_y);
        f.f32(self.job.printer.height);
        f.u32(0);
        f.u32(0);
        f.f32(self.res.stats.last().map(|s| s.z).unwrap_or(0.0));
        f.f32(p.layer_height);
        f.f32(m.exposure);
        f.f32(m.bottom_exposure);
        f.f32(p.light_off);
        f.u32(p.bottom_layers);
        f.u32(self.width);
        f.u32(self.height);
        f.u32(big);
        f.u32(table);
        f.u32(self.res.layers.len() as u32);
        f.u32(small);
        f.u32(self.res.total_time as u32);
        f.u32(self.projector());
        f.u32(params);
        f.u32(PARAMS);
        f.u32(self.samples);
        f.u16(255);
        f.u16(255);
        f.u32(self.layer_key);
        f.u32(slicer);
        f.u32(SLICER);
    }

    fn params(&self, f: &mut Buf) {
        let (b, n) = (&self.bottom, &self.normal);
        f.f32(b.lift_total());
        f.f32(b.lift_speed);
        f.f32(n.lift_total());
        f.f32(n.lift_speed);
        f.f32(n.retract_speed);
        f.f32(self.res.volume_ml);
        f.f32(self.res.weight_g);
        f.f32(self.res.cost);
        f.f32(b.rest_before_cure);
        f.f32(n.rest_before_cure);
        f.u32(self.job.process.bottom_layers);
        for _ in 0..4 {
            f.u32(0);
        }
    }

    /// The second parts of the movement and the rests, shared by the plain slicer block and
    /// the encrypted settings.
    fn seconds(&self, f: &mut Buf) {
        let (b, n) = (&self.bottom, &self.normal);
        f.f32(b.lift2);
        f.f32(Self::second(b.lift2, b.lift_speed2));
        f.f32(n.lift2);
        f.f32(Self::second(n.lift2, n.lift_speed2));
        f.f32(n.retract2);
        f.f32(Self::second(n.retract2, n.retract_speed2));
        f.f32(n.rest_after_lift);
    }

    fn aa_flags(&self, f: &mut Buf) {
        f.u8(if self.samples > 1 { 0x0f } else { 0x07 });
        f.u16(0);
        // Every layer carries its own movement.
        f.u8(if self.version() >= 5 { 0x50 } else { 0x40 });
        f.u32(0);
        f.u32(self.samples);
    }

    fn slicer(&self, f: &mut Buf, machine: u32, machine_len: u32, params_v4: u32) {
        self.seconds(f);
        f.u32(machine);
        f.u32(machine_len);
        self.aa_flags(f);
        f.u32(self.software());
        f.f32(self.normal.rest_before_cure);
        f.f32(self.normal.rest_after_lift);
        f.u32(0);
        f.u32(params_v4);
        f.u32(0);
        f.u32(0);
    }

    /// The part of the version 4 parameters both kinds share, up to the disclaimer.
    fn params_v4_values(&self, f: &mut Buf, marker: u32) {
        let (b, n) = (&self.bottom, &self.normal);
        f.f32(b.retract_speed);
        f.f32(Self::second(b.retract2, b.retract_speed2));
        f.u32(0);
        f.f32(n.retract + n.retract2);
        f.u32(0);
        f.f32(n.retract2);
        f.f32(n.rest_before_cure);
        f.f32(n.rest_after_lift);
        f.f32(n.rest_after_cure);
        f.f32(b.retract2);
        f.u32(0);
        f.u32(0);
        f.u32(marker);
        f.u32((self.res.layers.len() as u32).saturating_sub(1));
        for _ in 0..4 {
            f.u32(0);
        }
    }

    fn params_v4(&self, f: &mut Buf, disclaimer: u32, resin: u32) {
        self.params_v4_values(f, 5);
        f.u32(disclaimer);
        f.u32(DISCLAIMER_SIZE as u32);
        f.u32(resin);
        f.bytes(&[0u8; 380]);
    }

    /// Colour, type, name and density of the resin. Strings end in a zero in plain files.
    fn resin(&self, f: &mut Buf, terminated: bool) {
        let at = f.at();
        let text = |s: &str| {
            let mut b = s.as_bytes().to_vec();
            if terminated {
                b.push(0);
            }
            b
        };
        let kind = text("Standard");
        let name = text(&self.job.material.name);
        let machine = text(&self.job.printer.name);
        let kind_at = at + 40;
        let name_at = kind_at + kind.len() as u32;
        let machine_at = name_at + name.len() as u32;
        let [r, g, b] = self.job.material.color;
        f.u32(0);
        f.bytes(&[b, g, r, 255]);
        f.u32(machine_at);
        f.u32(kind.len() as u32);
        f.u32(kind_at);
        f.u32(name.len() as u32);
        f.u32(name_at);
        f.u32(machine.len() as u32);
        f.f32(self.job.material.density);
        f.u32(0);
        f.bytes(&kind);
        f.bytes(&name);
        f.bytes(&machine);
    }

    fn previews(&self, f: &mut Buf, thumb: Option<&Thumbnail>) -> (u32, u32) {
        let mut at = [0u32; 2];
        for (k, (w, h)) in [(400u32, 300u32), (200, 125)].into_iter().enumerate() {
            let data = ctb_preview(thumb, w, h);
            at[k] = f.at();
            f.u32(w);
            f.u32(h);
            f.u32(at[k] + PREVIEW_RECORD);
            f.u32(data.len() as u32);
            for _ in 0..4 {
                f.u32(0);
            }
            f.bytes(&data);
        }
        (at[0], at[1])
    }

    fn disclaimer(f: &mut Buf) {
        let mut d = DISCLAIMER.to_vec();
        d.resize(DISCLAIMER_SIZE, 0);
        f.bytes(&d);
    }
}

fn pack(print: &Print) -> Vec<Vec<u8>> {
    print.res.layers.par_iter().enumerate().map(|(i, img)| {
        let mut data = encode_rle7(img);
        xor_layer(print.layer_key, i as u32, &mut data);
        data
    }).collect()
}

pub(super) fn write(path: &Path, job: &ResinJob, res: &ResinResult, thumb: Option<&Thumbnail>, progress: &Progress) -> Result<(), String> {
    let bytes = build(job, res, thumb, progress)?;
    progress.set(0.9, "Saving file");
    crate::save::write(path, &bytes)
}

pub(super) fn build(job: &ResinJob, res: &ResinResult, thumb: Option<&Thumbnail>, progress: &Progress) -> Result<Vec<u8>, String> {
    let spec = res.spec.ok_or("Slice the plate first.")?;
    let kind = job.printer.ctb;
    let lh = job.process.layer_height;
    let print = Print {
        job,
        res,
        kind,
        width: spec.width,
        height: spec.height,
        size_x: spec.size_x,
        size_y: spec.size_y,
        samples: spec.samples,
        bottom: job.printer.file_move(job.process.layer_move(true), lh),
        normal: job.printer.file_move(job.process.layer_move(false), lh),
        layer_key: if kind.version() >= 5 { V5_LAYER_KEY } else { 0 },
    };
    progress.set(0.1, "Packing layers");
    let layers = pack(&print);
    if kind.encrypted() { Ok(encrypted(&print, &layers, thumb)) } else { Ok(plain(&print, &layers, thumb)) }
}

fn plain(print: &Print, layers: &[Vec<u8>], thumb: Option<&Thumbnail>) -> Vec<u8> {
    let v5 = print.version() >= 5;
    let mut f = Buf(vec![0u8; HEADER as usize]);
    let (big, small) = print.previews(&mut f, thumb);
    let params = f.at();
    print.params(&mut f);
    let slicer = f.at();
    let mut machine = print.job.printer.name.as_bytes().to_vec();
    if v5 {
        machine.push(0);
    }
    let machine_at = slicer + SLICER;
    let disclaimer = machine_at + machine.len() as u32;
    let params_v4 = disclaimer + DISCLAIMER_SIZE as u32;
    let resin = if v5 { params_v4 + PARAMS_V4 } else { 0 };
    print.slicer(&mut f, machine_at, machine.len() as u32, params_v4);
    f.bytes(&machine);
    Print::disclaimer(&mut f);
    print.params_v4(&mut f, disclaimer, resin);
    if v5 {
        print.resin(&mut f, true);
    }
    let table = f.at();

    // The short table, then each layer's full record followed by its data.
    let mut at = table as u64 + layers.len() as u64 * LAYER_DEF as u64;
    let mut body = Buf(Vec::new());
    for (i, data) in layers.iter().enumerate() {
        let def = |f: &mut Buf, data_at: u64| {
            let (pg, off) = page(data_at);
            let s = &print.res.stats[i];
            f.f32(s.z);
            f.f32(s.exposure);
            f.f32(print.mv(i).rest_before_cure);
            f.u32(off);
            f.u32(data.len() as u32);
            f.u32(pg);
            f.u32(LAYER_DEF_EX);
            f.u32(0);
            f.u32(0);
        };
        let data_at = at + LAYER_DEF_EX as u64;
        def(&mut f, data_at);
        def(&mut body, data_at);
        body.u32(LAYER_DEF_EX + data.len() as u32);
        print.layer_tail(&mut body, i);
        body.bytes(data);
        at = data_at + data.len() as u64;
    }
    f.bytes(&body.0);

    let mut head = Buf(Vec::with_capacity(HEADER as usize));
    print.header(&mut head, big, small, table, params, slicer);
    f.0[..HEADER as usize].copy_from_slice(&head.0);
    f.0
}

fn encrypted(print: &Print, layers: &[Vec<u8>], thumb: Option<&Thumbnail>) -> Vec<u8> {
    let v5 = print.version() >= 5;
    let mut f = Buf(vec![0u8; (ENC_HEADER + ENC_SETTINGS) as usize]);
    let (big, small) = print.previews(&mut f, thumb);
    let machine_at = f.at();
    let machine = print.job.printer.name.as_bytes();
    f.bytes(machine);
    let disclaimer = f.at();
    Print::disclaimer(&mut f);
    let resin = if v5 {
        let at = f.at();
        print.resin(&mut f, false);
        at
    } else {
        0
    };

    // A pointer per layer, then each layer's record and data.
    let pointers = f.at();
    f.0.resize(f.0.len() + layers.len() * 16, 0);
    for (i, data) in layers.iter().enumerate() {
        let def_at = f.0.len() as u64;
        let (pg, off) = page(def_at);
        let slot = pointers as usize + i * 16;
        f.0[slot..slot + 4].copy_from_slice(&off.to_le_bytes());
        f.0[slot + 4..slot + 8].copy_from_slice(&pg.to_le_bytes());
        f.0[slot + 8..slot + 12].copy_from_slice(&ENC_LAYER_DEF.to_le_bytes());
        let (dpg, doff) = page(def_at + ENC_LAYER_DEF as u64);
        let s = &print.res.stats[i];
        f.u32(ENC_LAYER_DEF);
        f.f32(s.z);
        f.f32(s.exposure);
        f.f32(print.mv(i).rest_before_cure);
        f.u32(doff);
        f.u32(dpg);
        f.u32(data.len() as u32);
        f.u32(0);
        f.u32(0);
        f.u32(0);
        print.layer_tail(&mut f, i);
        f.u32(0);
        f.bytes(data);
    }
    if v5 {
        f.u32(1_109_414_650);
        f.u32(0);
    }
    let mut signature = Sha256::digest(CHECKSUM.to_le_bytes()).to_vec();
    encrypt(&mut signature);
    let signature_at = f.at();
    f.bytes(&signature);
    f.u32(1_833_054_899);

    let mut s = Buf(Vec::with_capacity(ENC_SETTINGS as usize));
    settings(print, &mut s, pointers, big, small, machine_at, machine.len() as u32, disclaimer, resin);
    assert_eq!(s.0.len(), ENC_SETTINGS as usize, "encrypted CTB settings block");
    encrypt(&mut s.0);
    f.0[ENC_HEADER as usize..(ENC_HEADER + ENC_SETTINGS) as usize].copy_from_slice(&s.0);

    let mut h = Buf(Vec::with_capacity(ENC_HEADER as usize));
    h.u32(MAGIC_ENCRYPTED);
    h.u32(ENC_SETTINGS);
    h.u32(ENC_HEADER);
    h.u32(0);
    h.u32(print.version());
    h.u32(signature.len() as u32);
    h.u32(signature_at);
    h.u32(0);
    h.u16(1);
    h.u16(1);
    h.u32(0);
    h.u32(42);
    h.u32(0);
    f.0[..ENC_HEADER as usize].copy_from_slice(&h.0);
    f.0
}

/// The settings block of an encrypted file, before it is encrypted.
#[allow(clippy::too_many_arguments)]
fn settings(print: &Print, f: &mut Buf, pointers: u32, big: u32, small: u32, machine: u32, machine_len: u32, disclaimer: u32, resin: u32) {
    let p = &print.job.process;
    let m = &print.job.material;
    let n = print.res.layers.len() as u32;
    f.u64(CHECKSUM);
    f.u32(pointers);
    f.f32(print.size_x);
    f.f32(print.size_y);
    f.f32(print.job.printer.height);
    f.u32(0);
    f.u32(0);
    f.f32(print.res.stats.last().map(|s| s.z).unwrap_or(0.0));
    f.f32(p.layer_height);
    f.f32(m.exposure);
    f.f32(m.bottom_exposure);
    f.f32(p.light_off);
    f.u32(p.bottom_layers);
    f.u32(print.width);
    f.u32(print.height);
    f.u32(n);
    f.u32(big);
    f.u32(small);
    f.u32(print.res.total_time as u32);
    f.u32(print.projector());
    let (b, nm) = (&print.bottom, &print.normal);
    f.f32(b.lift_total());
    f.f32(b.lift_speed);
    f.f32(nm.lift_total());
    f.f32(nm.lift_speed);
    f.f32(nm.retract_speed);
    f.f32(print.res.volume_ml);
    f.f32(print.res.weight_g);
    f.f32(print.res.cost);
    f.f32(b.rest_before_cure);
    f.u32(1);
    f.u16(255);
    f.u16(255);
    f.u32(print.layer_key);
    print.seconds(f);
    f.u32(machine);
    f.u32(machine_len);
    print.aa_flags(f);
    f.f32(nm.rest_before_cure);
    f.f32(nm.rest_after_lift);
    f.u32(0);
    print.params_v4_values(f, 4);
    f.u32(disclaimer);
    f.u32(DISCLAIMER_SIZE as u32);
    f.u32(0);
    f.u32(resin);
    f.u32(0);
    f.u32(0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resin::export::decode_rle7;
    use aes::cipher::block_padding::NoPadding;
    use aes::cipher::BlockDecryptMut;

    fn u32_at(b: &[u8], o: usize) -> u32 {
        u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
    }
    fn f32_at(b: &[u8], o: usize) -> f32 {
        f32::from_le_bytes(b[o..o + 4].try_into().unwrap())
    }

    fn decrypt(bytes: &mut [u8]) {
        let (key, iv) = key_iv();
        cbc::Decryptor::<aes::Aes256>::new(&key.into(), &iv.into()).decrypt_padded_mut::<NoPadding>(bytes).unwrap();
    }

    fn job(kind: CtbKind) -> (ResinJob, ResinResult) {
        let (mut job, res) = crate::resin::export::tests::two_stage_job();
        job.printer.ctb = kind;
        (job, res)
    }

    fn built(job: &ResinJob, res: &ResinResult) -> Vec<u8> {
        build(job, res, None, &Progress::default()).unwrap()
    }

    /// Unpack every layer as a printer would and compare with the slice, grey for grey.
    fn same_layers(res: &ResinResult, packed: &[(u32, Vec<u8>)], key: u32) {
        assert_eq!(packed.len(), res.layers.len());
        for (i, (_, data)) in packed.iter().enumerate() {
            let mut data = data.clone();
            xor_layer(key, i as u32, &mut data);
            let spec = res.spec.unwrap();
            let mut want = vec![0u8; (spec.width * spec.height) as usize];
            res.layers[i].decode(&mut want);
            let mut out = vec![7u8; want.len()];
            decode_rle7(&data, &mut out);
            assert!(want.iter().any(|&v| v > 0));
            for (a, b) in want.iter().zip(&out) {
                assert!((*a as i32 - *b as i32).abs() <= 1, "layer {i}: {a} against {b}");
            }
        }
    }

    #[test]
    fn plain_files_point_at_every_layer_and_its_movement() {
        for kind in [CtbKind::V4, CtbKind::V5] {
            let (job, res) = job(kind);
            let b = built(&job, &res);
            assert_eq!(u32_at(&b, 0), MAGIC_PLAIN);
            assert_eq!(u32_at(&b, 4), kind.version());
            let key = u32_at(&b, 100);
            assert_eq!(key, if kind == CtbKind::V5 { V5_LAYER_KEY } else { 0 });
            let slicer = u32_at(&b, 104) as usize;
            assert_eq!(u32_at(&b, 108), SLICER);
            let params_v4 = u32_at(&b, slicer + 64) as usize;
            let disclaimer = u32_at(&b, params_v4 + 72) as usize;
            assert!(b[disclaimer..].starts_with(b"Layout and record format"));
            let resin = u32_at(&b, params_v4 + 80) as usize;
            if kind == CtbKind::V5 {
                let name_at = u32_at(&b, resin + 24) as usize;
                let len = u32_at(&b, resin + 20) as usize;
                assert_eq!(&b[name_at..name_at + len - 1], job.material.name.as_bytes());
            } else {
                assert_eq!(resin, 0);
            }
            let table = u32_at(&b, 64) as usize;
            let n = u32_at(&b, 68) as usize;
            let mut packed = Vec::new();
            for i in 0..n {
                let row = table + i * LAYER_DEF as usize;
                assert!((f32_at(&b, row) - res.stats[i].z).abs() < 1e-6);
                let at = u32_at(&b, row + 12) as usize;
                let len = u32_at(&b, row + 16) as usize;
                // The full record sits just before the data and repeats the short one.
                let ex = at - LAYER_DEF_EX as usize;
                assert_eq!(b[ex..ex + 36], b[row..row + 36]);
                assert_eq!(u32_at(&b, ex + 36) as usize, LAYER_DEF_EX as usize + len);
                let m = job.process.layer_move((i as u32) < job.process.bottom_layers);
                assert!((f32_at(&b, ex + 40) - m.lift_total()).abs() < 1e-6);
                assert!((f32_at(&b, ex + 48) - m.lift2).abs() < 1e-6);
                assert!((f32_at(&b, ex + 60) - m.retract2).abs() < 1e-6);
                packed.push((at as u32, b[at..at + len].to_vec()));
            }
            assert_eq!(packed.last().map(|(at, d)| *at as usize + d.len()), Some(b.len()));
            same_layers(&res, &packed, key);
        }
    }

    #[test]
    fn encrypted_files_decrypt_to_the_written_layers() {
        for kind in [CtbKind::V4Encrypted, CtbKind::V5Encrypted] {
            let (job, res) = job(kind);
            let b = built(&job, &res);
            assert_eq!(u32_at(&b, 0), MAGIC_ENCRYPTED);
            assert_eq!(u32_at(&b, 4), ENC_SETTINGS);
            assert_eq!(u32_at(&b, 8), ENC_HEADER);
            assert_eq!(u32_at(&b, 16), kind.version());
            let mut s = b[ENC_HEADER as usize..(ENC_HEADER + ENC_SETTINGS) as usize].to_vec();
            decrypt(&mut s);
            assert_eq!(u64::from_le_bytes(s[0..8].try_into().unwrap()), CHECKSUM);
            assert!((f32_at(&s, 36) - job.process.layer_height).abs() < 1e-6);
            assert_eq!(u32_at(&s, 64), res.layers.len() as u32);
            assert_eq!(u32_at(&s, 56), job.printer.res_x);
            let key = u32_at(&s, 128);
            assert_eq!(key, if kind.version() >= 5 { V5_LAYER_KEY } else { 0 });
            assert!((f32_at(&s, 84) - job.process.layer_move(true).lift_total()).abs() < 1e-6);
            let machine = u32_at(&s, 160) as usize;
            let machine_len = u32_at(&s, 164) as usize;
            assert_eq!(&b[machine..machine + machine_len], job.printer.name.as_bytes());

            // The signature is the encrypted hash of the check value.
            let sig_len = u32_at(&b, 20) as usize;
            let sig_at = u32_at(&b, 24) as usize;
            let mut sig = b[sig_at..sig_at + sig_len].to_vec();
            decrypt(&mut sig);
            assert_eq!(sig, Sha256::digest(CHECKSUM.to_le_bytes()).to_vec());

            let pointers = u32_at(&s, 8) as usize;
            let mut packed = Vec::new();
            for i in 0..res.layers.len() {
                let def = u32_at(&b, pointers + i * 16) as usize;
                assert_eq!(u32_at(&b, pointers + i * 16 + 4), 0);
                assert_eq!(u32_at(&b, def), ENC_LAYER_DEF);
                assert!((f32_at(&b, def + 4) - res.stats[i].z).abs() < 1e-6);
                assert!((f32_at(&b, def + 8) - res.stats[i].exposure).abs() < 1e-6);
                let at = u32_at(&b, def + 16) as usize;
                assert_eq!(at, def + ENC_LAYER_DEF as usize);
                let len = u32_at(&b, def + 24) as usize;
                packed.push((at as u32, b[at..at + len].to_vec()));
            }
            same_layers(&res, &packed, key);
        }
    }

    #[test]
    fn the_layer_scramble_undoes_itself() {
        let raw: Vec<u8> = (0..23u8).collect();
        let mut b = raw.clone();
        xor_layer(V5_LAYER_KEY, 7, &mut b);
        assert_ne!(b, raw);
        xor_layer(V5_LAYER_KEY, 7, &mut b);
        assert_eq!(b, raw);
    }

    #[test]
    fn a_tilting_vat_rises_one_layer_at_a_time() {
        let (mut job, res) = job(CtbKind::V5);
        job.printer.tilting_vat = true;
        let b = built(&job, &res);
        let table = u32_at(&b, 64) as usize;
        let at = u32_at(&b, table + 12) as usize;
        let ex = at - LAYER_DEF_EX as usize;
        assert!((f32_at(&b, ex + 40) - job.process.layer_height).abs() < 1e-6);
        assert_eq!(f32_at(&b, ex + 48), 0.0);
        assert_eq!(f32_at(&b, ex + 60), 0.0);
    }
}
