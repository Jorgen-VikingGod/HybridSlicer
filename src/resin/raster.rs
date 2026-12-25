//! Layer pictures. Layers are kept run-length compressed so even very high
//! resolution screens with thousands of layers fit comfortably in memory.

/// How millimetres map to screen pixels. Row 0 is the back of the plate.
#[derive(Clone, Copy, Debug)]
pub struct RasterSpec {
    pub width: u32,
    pub height: u32,
    pub size_x: f32,
    pub size_y: f32,
    pub samples: u32,
    pub mirror_x: bool,
    pub mirror_y: bool,
}

impl RasterSpec {
    #[inline]
    pub fn to_px(&self, x: f32, y: f32) -> (f32, f32) {
        let mut px = x * self.width as f32 / self.size_x;
        let mut py = (self.size_y - y) * self.height as f32 / self.size_y;
        if self.mirror_x {
            px = self.width as f32 - px;
        }
        if self.mirror_y {
            py = self.height as f32 - py;
        }
        (px, py)
    }

    /// The plate position (mm) of a point on the screen. Inverse of `to_px`.
    pub fn from_px(&self, px: f32, py: f32) -> (f32, f32) {
        let px = if self.mirror_x { self.width as f32 - px } else { px };
        let py = if self.mirror_y { self.height as f32 - py } else { py };
        let x = px * self.size_x / self.width as f32;
        let y = self.size_y - py * self.size_y / self.height as f32;
        (x, y)
    }

    pub fn pixel_area_mm2(&self) -> f64 {
        (self.size_x as f64 / self.width as f64) * (self.size_y as f64 / self.height as f64)
    }
}

/// Run-length layer: pairs of (grey value, run length as a little varint).
#[derive(Clone, Debug, Default)]
pub struct LayerImage {
    pub data: Vec<u8>,
    /// Sum of pixel brightness divided by 255: lit pixels, with partial credit.
    pub lit: f64,
    /// Lit bounding box: x0, y0, x1, y1 (exclusive).
    pub bbox: [u32; 4],
}

#[derive(Default)]
pub struct RleWriter {
    data: Vec<u8>,
    value: u8,
    run: u64,
    lit: f64,
    x: u32,
    y: u32,
    width: u32,
    min_x: u32,
    min_y: u32,
    max_x: u32,
    max_y: u32,
}

impl RleWriter {
    pub fn new(width: u32) -> Self {
        Self {
            data: Vec::with_capacity(1024),
            width,
            min_x: u32::MAX,
            min_y: u32::MAX,
            ..Default::default()
        }
    }

    fn flush(&mut self) {
        if self.run == 0 {
            return;
        }
        self.data.push(self.value);
        let mut r = self.run;
        loop {
            let b = (r & 0x7f) as u8;
            r >>= 7;
            if r == 0 {
                self.data.push(b);
                break;
            }
            self.data.push(b | 0x80);
        }
        self.run = 0;
    }

    #[inline]
    pub fn push_run(&mut self, value: u8, count: u64) {
        if count == 0 {
            return;
        }
        if value != 0 {
            self.lit += value as f64 / 255.0 * count as f64;
            let w = self.width as u64;
            if self.x as u64 + count <= w {
                // Inside one row (nearly always): no division needed.
                self.min_y = self.min_y.min(self.y);
                self.max_y = self.max_y.max(self.y + 1);
                self.min_x = self.min_x.min(self.x);
                self.max_x = self.max_x.max(self.x + count as u32);
            } else {
                let start = self.y as u64 * w + self.x as u64;
                let end = start + count;
                let (y0, y1) = ((start / w) as u32, ((end - 1) / w) as u32);
                self.min_y = self.min_y.min(y0);
                self.max_y = self.max_y.max(y1 + 1);
                if y0 == y1 {
                    self.min_x = self.min_x.min((start % w) as u32);
                    self.max_x = self.max_x.max(((end - 1) % w) as u32 + 1);
                } else {
                    self.min_x = 0;
                    self.max_x = self.width;
                }
            }
        }
        let nx = self.x as u64 + count;
        if nx < self.width as u64 {
            self.x = nx as u32;
        } else {
            let pos = self.y as u64 * self.width as u64 + nx;
            self.y = (pos / self.width as u64) as u32;
            self.x = (pos % self.width as u64) as u32;
        }
        if value == self.value {
            self.run += count;
        } else {
            self.flush();
            self.value = value;
            self.run = count;
        }
    }

    pub fn finish(mut self) -> LayerImage {
        self.flush();
        self.data.shrink_to_fit();
        let bbox = if self.min_x == u32::MAX {
            [0, 0, 0, 0]
        } else {
            [self.min_x, self.min_y, self.max_x, self.max_y]
        };
        LayerImage {
            data: self.data,
            lit: self.lit,
            bbox,
        }
    }
}

impl LayerImage {
    /// Walk every run of the picture in reading order.
    pub fn runs(&self) -> RunIter<'_> {
        RunIter { data: &self.data, pos: 0 }
    }

    #[cfg(test)]
    pub fn from_rows(width: u32, pixels: &[u8]) -> Self {
        let mut w = RleWriter::new(width);
        encode_into(&mut w, pixels);
        w.finish()
    }

    /// Unpack into a full picture.
    pub fn decode(&self, out: &mut [u8]) {
        let mut pos = 0usize;
        for (v, n) in self.runs() {
            let n = n as usize;
            let end = (pos + n).min(out.len());
            if pos >= out.len() {
                break;
            }
            out[pos..end].fill(v);
            pos = end;
        }
        if pos < out.len() {
            out[pos..].fill(0);
        }
    }

    /// Lit spans per row, treating partly covered pixels above half as lit.
    pub fn spans(&self, width: u32, height: u32) -> Vec<Vec<(u32, u32)>> {
        let mut rows: Vec<Vec<(u32, u32)>> = vec![Vec::new(); height as usize];
        let w = width as u64;
        let mut pos = 0u64;
        for (v, n) in self.runs() {
            if v >= 128 {
                let mut s = pos;
                let end = pos + n;
                while s < end {
                    let row = s / w;
                    if row >= height as u64 {
                        break;
                    }
                    let col = s % w;
                    let take = (w - col).min(end - s);
                    let spans = &mut rows[row as usize];
                    let x0 = col as u32;
                    let x1 = (col + take) as u32;
                    match spans.last_mut() {
                        Some(last) if last.1 == x0 => last.1 = x1,
                        _ => spans.push((x0, x1)),
                    }
                    s += take;
                }
            }
            pos += n;
        }
        rows
    }
}

pub struct RunIter<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Iterator for RunIter<'_> {
    type Item = (u8, u64);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let v = *self.data.get(self.pos)?;
        self.pos += 1;
        let mut r = 0u64;
        let mut shift = 0;
        loop {
            let b = *self.data.get(self.pos)?;
            self.pos += 1;
            r |= ((b & 0x7f) as u64) << shift;
            if b & 0x80 == 0 {
                break;
            }
            shift += 7;
        }
        Some((v, r))
    }
}

pub fn encode_into(w: &mut RleWriter, pixels: &[u8]) {
    let mut i = 0;
    let n = pixels.len();
    while i < n {
        let v = pixels[i];
        let mut j = i + 1;
        if v == 0 {
            // Most of a layer is black; scan it in big strides.
            while pixels[j..].first_chunk().is_some_and(|w| u64::from_ne_bytes(*w) == 0) {
                j += 8;
            }
        }
        while j < n && pixels[j] == v {
            j += 1;
        }
        w.push_run(v, (j - i) as u64);
        i = j;
    }
}

/// Average several pictures of the same layer, taken at different heights, and
/// pass the result through a response table. The pictures stay compressed:
/// they are walked run by run, so nothing the size of the screen is built.
pub fn blend_layers(imgs: &[LayerImage], width: u32, table: &[u8; 256]) -> LayerImage {
    let k = imgs.len() as u32;
    let mut out = RleWriter::new(width);
    if k == 0 {
        return out.finish();
    }
    let mut iters: Vec<RunIter> = imgs.iter().map(|i| i.runs()).collect();
    let mut cur: Vec<(u8, u64)> = iters.iter_mut().map(|it| it.next().unwrap_or((0, u64::MAX))).collect();
    loop {
        let step = cur.iter().map(|c| c.1).min().unwrap_or(0);
        if step == 0 || step == u64::MAX {
            break;
        }
        let sum: u32 = cur.iter().map(|c| c.0 as u32).sum();
        out.push_run(table[((sum + k / 2) / k).min(255) as usize], step);
        for (c, it) in cur.iter_mut().zip(iters.iter_mut()) {
            c.1 -= step;
            if c.1 == 0 {
                *c = it.next().unwrap_or((0, u64::MAX));
            }
        }
    }
    out.finish()
}

/// Software rasteriser: winding-number fill with exact horizontal coverage and
/// `samples` scanlines per pixel. `neg` lists holes that always cut away.
pub fn raster_cpu(segs: &[[f32; 4]], neg: &[[f32; 4]], spec: &RasterSpec) -> LayerImage {
    raster_cpu_with(&mut Scratch::default(), segs, neg, spec)
}

/// Working memory for `raster_cpu_with`. Keep one per thread and reuse it
/// across layers so the big buffers are allocated once, not once per layer.
#[derive(Default)]
pub struct Scratch {
    crossings: Vec<(u32, f32, i8, bool)>,
    ordered: Vec<(u32, f32, i8, bool)>,
    start: Vec<u32>,
    next: Vec<u32>,
    events: Vec<(u32, f32)>,
}

pub fn raster_cpu_with(scratch: &mut Scratch, segs: &[[f32; 4]], neg: &[[f32; 4]], spec: &RasterSpec) -> LayerImage {
    let samples = spec.samples.max(1);
    let (w, h) = (spec.width as usize, spec.height as usize);
    let mut writer = RleWriter::new(spec.width);
    let total = w as u64 * h as u64;
    if segs.is_empty() {
        writer.push_run(0, total);
        return writer.finish();
    }
    let Scratch { crossings, ordered, start, next, events } = scratch;
    crossings.clear();
    let collect = |list: &[[f32; 4]], is_neg: bool, out: &mut Vec<(u32, f32, i8, bool)>| {
        for s in list {
            let (x0, y0) = spec.to_px(s[0], s[1]);
            let (x1, y1) = spec.to_px(s[2], s[3]);
            let (y0s, y1s) = (y0 * samples as f32, y1 * samples as f32);
            if y0s == y1s {
                continue;
            }
            let (dir, xa, ya, xb, yb) = if y0s < y1s {
                (1i8, x0, y0s, x1, y1s)
            } else {
                (-1i8, x1, y1s, x0, y0s)
            };
            let first = (ya - 0.5).ceil().max(0.0) as i64;
            let last = ((yb - 0.5).ceil() as i64).min((h * samples as usize) as i64);
            if first >= last {
                continue;
            }
            let slope = (xb - xa) / (yb - ya);
            for row in first..last {
                let x = xa + (row as f32 + 0.5 - ya) * slope;
                out.push((row as u32, x, dir, is_neg));
            }
        }
    };
    collect(segs, false, crossings);
    collect(neg, true, crossings);
    // Counting sort by sub-row (every crossing already knows its row), then a
    // tiny sort by x inside each row. Far cheaper than comparing everything.
    let rows = h * samples as usize;
    start.clear();
    start.resize(rows + 1, 0);
    for c in crossings.iter() {
        start[c.0 as usize + 1] += 1;
    }
    for r in 0..rows {
        start[r + 1] += start[r];
    }
    next.clear();
    next.extend_from_slice(&start[..rows]);
    ordered.clear();
    ordered.resize(crossings.len(), (0, 0.0, 0, false));
    for c in crossings.iter() {
        let slot = &mut next[c.0 as usize];
        ordered[*slot as usize] = *c;
        *slot += 1;
    }
    let crossings = ordered;
    for r in 0..rows {
        let (a, b) = (start[r] as usize, start[r + 1] as usize);
        if b - a > 1 {
            crossings[a..b].sort_unstable_by(|p, q| p.1.total_cmp(&q.1));
        }
    }

    let scale = 255.0 / samples as f32;
    // Coverage changes for the pixel row being built: (pixel index, change).
    // Only the places where coverage changes are visited, so a row costs
    // its number of edges, not the width of the shape.
    let mut i = 0usize;
    let n = crossings.len();
    let mut cursor = 0u64;
    while i < n {
        let py = crossings[i].0 / samples;
        let row_end = (py + 1) * samples;
        // Black rows skipped since the last written row.
        let row_start = py as u64 * w as u64;
        if row_start > cursor {
            writer.push_run(0, row_start - cursor);
        }
        events.clear();
        let mut lo = usize::MAX;
        let mut hi = 0usize;
        while i < n && crossings[i].0 < row_end {
            let sub = crossings[i].0;
            let mut winding = 0i32;
            let mut neg_winding = 0i32;
            let mut span_start: Option<f32> = None;
            while i < n && crossings[i].0 == sub {
                let (_, x, dir, is_neg) = crossings[i];
                if is_neg {
                    neg_winding += dir as i32;
                } else {
                    winding += dir as i32;
                }
                let filled = winding != 0 && neg_winding == 0;
                match (filled, span_start) {
                    (true, None) => span_start = Some(x),
                    (false, Some(s)) => {
                        add_span(events, s, x, w, &mut lo, &mut hi);
                        span_start = None;
                    }
                    _ => {}
                }
                i += 1;
            }
            if let Some(s) = span_start {
                add_span(events, s, w as f32, w, &mut lo, &mut hi);
            }
        }
        if lo == usize::MAX {
            writer.push_run(0, w as u64);
        } else {
            let lo = lo.min(w);
            let hi = hi.min(w);
            writer.push_run(0, lo as u64);
            // Stable, so changes at one pixel add up in the order they were made.
            events.sort_by_key(|e| e.0);
            let threshold = spec.samples <= 1;
            let mut acc = 0.0f32;
            let mut x = lo;
            let mut k = 0usize;
            while x < hi {
                let mut d = 0.0f32;
                while k < events.len() && events[k].0 as usize == x {
                    d += events[k].1;
                    k += 1;
                }
                acc += d;
                let v = if threshold {
                    if acc * scale >= 127.5 { 255u8 } else { 0u8 }
                } else {
                    (acc * scale).round().clamp(0.0, 255.0) as u8
                };
                let next = if k < events.len() { (events[k].0 as usize).min(hi) } else { hi };
                writer.push_run(v, (next - x) as u64);
                x = next;
            }
            writer.push_run(0, (w - hi) as u64);
        }
        cursor = row_start + w as u64;
    }
    if cursor < total {
        writer.push_run(0, total - cursor);
    }
    writer.finish()
}

#[inline]
fn add_span(ev: &mut Vec<(u32, f32)>, x0: f32, x1: f32, w: usize, lo: &mut usize, hi: &mut usize) {
    let (x0, x1) = (x0.clamp(0.0, w as f32), x1.clamp(0.0, w as f32));
    if x1 <= x0 {
        return;
    }
    let i0 = x0 as usize;
    let f0 = x0 - i0 as f32;
    ev.push((i0 as u32, 1.0 - f0));
    ev.push((i0 as u32 + 1, f0));
    let i1 = x1 as usize;
    let f1 = x1 - i1 as f32;
    ev.push((i1 as u32, -(1.0 - f1)));
    ev.push((i1 as u32 + 1, -f1));
    *lo = (*lo).min(i0);
    *hi = (*hi).max(i1 + 2);
}

/// Disconnected parts of a layer that have nothing under them.
#[derive(Clone, Debug, Default)]
pub struct IslandInfo {
    pub bbox: [u32; 4],
    /// Its area in the layer it starts on.
    pub area_px: u64,
    /// The largest area it reaches while it hangs free (`supports::grown_px`); until that is
    /// looked up, the same as `area_px`.
    pub grown_px: u64,
    /// One pixel known to be inside the island, for naming where a problem is in tests.
    #[cfg(test)]
    pub seed: (u32, u32),
}

pub fn find_islands(
    current: &[Vec<(u32, u32)>],
    below: Option<&[Vec<(u32, u32)>]>,
) -> Vec<IslandInfo> {
    // Union-find over spans, joining spans that touch across rows.
    let total: usize = current.iter().map(|r| r.len()).sum();
    if total == 0 {
        return Vec::new();
    }
    let mut parent: Vec<u32> = (0..total as u32).collect();
    fn find(p: &mut [u32], mut a: u32) -> u32 {
        while p[a as usize] != a {
            p[a as usize] = p[p[a as usize] as usize];
            a = p[a as usize];
        }
        a
    }
    let mut offsets = Vec::with_capacity(current.len());
    let mut off = 0u32;
    for r in current {
        offsets.push(off);
        off += r.len() as u32;
    }
    for y in 1..current.len() {
        let (a, b) = (&current[y - 1], &current[y]);
        let (mut i, mut j) = (0usize, 0usize);
        while i < a.len() && j < b.len() {
            if a[i].0 < b[j].1 && b[j].0 < a[i].1 {
                let ra = find(&mut parent, offsets[y - 1] + i as u32);
                let rb = find(&mut parent, offsets[y] + j as u32);
                parent[rb as usize] = ra;
            }
            if a[i].1 < b[j].1 {
                i += 1;
            } else {
                j += 1;
            }
        }
    }
    let mut supported = vec![false; total];
    let mut info: Vec<Option<IslandInfo>> = vec![None; total];
    for (y, row) in current.iter().enumerate() {
        let lower = below.and_then(|b| b.get(y));
        let mut k = 0usize;
        for (si, s) in row.iter().enumerate() {
            let id = find(&mut parent, offsets[y] + si as u32) as usize;
            let e = info[id].get_or_insert(IslandInfo {
                bbox: [s.0, y as u32, s.1, y as u32 + 1],
                area_px: 0,
                grown_px: 0,
                #[cfg(test)]
                seed: ((s.0 + s.1) / 2, y as u32),
            });
            e.area_px += (s.1 - s.0) as u64;
            e.bbox[0] = e.bbox[0].min(s.0);
            e.bbox[2] = e.bbox[2].max(s.1);
            e.bbox[1] = e.bbox[1].min(y as u32);
            e.bbox[3] = e.bbox[3].max(y as u32 + 1);
            if let Some(low) = lower {
                while k < low.len() && low[k].1 <= s.0 {
                    k += 1;
                }
                if k < low.len() && low[k].0 < s.1 {
                    supported[id] = true;
                }
            }
        }
    }
    let mut out = Vec::new();
    for i in 0..total {
        if let Some(mut e) = info[i].take() {
            if !supported[i] {
                e.grown_px = e.area_px;
                out.push(e);
            }
        }
    }
    out
}

/// Parts smaller than this get a second look before being called floating.
pub const SPECK_PIXELS: u64 = 16;

/// Leaves out spots of a few pixels in `cur` that are gone or joined to something in the layer
/// above, `next`: they are noise at an edge, not the start of a part.
pub fn drop_flickers(found: &mut Vec<IslandInfo>, cur: &[Vec<(u32, u32)>], next: &[Vec<(u32, u32)>]) {
    found.retain(|f| f.area_px >= SPECK_PIXELS || goes_on_free(f, cur, next));
}

/// Whether something in the layer above, `next`, lies on the spot `f` of layer `cur` and on nothing else.
fn goes_on_free(f: &IslandInfo, cur: &[Vec<(u32, u32)>], next: &[Vec<(u32, u32)>]) -> bool {
    fn over(row: &[(u32, u32)], s: (u32, u32)) -> impl Iterator<Item = (u32, u32)> + '_ {
        // The runs of a row stand in order.
        row[row.partition_point(|t| t.1 <= s.0)..].iter().copied().take_while(move |t| t.0 < s.1)
    }
    let [x0, y0, x1, y1] = f.bbox;
    let is_spot = |y: usize, t: (u32, u32)| (y0 as usize..y1 as usize).contains(&y) && t.0 < x1 && x0 < t.1;
    for y in y0 as usize..(y1 as usize).min(next.len()) {
        for start in over(&next[y], (x0, x1)) {
            // Everything joined to it, until that rests on something.
            let mut seen = ahash::AHashSet::from_iter([(y, start)]);
            let mut free = true;
            let mut todo = vec![(y, start)];
            while let Some((y, s)) = todo.pop() {
                if over(&cur[y], s).any(|t| !is_spot(y, t)) {
                    free = false;
                    break;
                }
                for y2 in [y.wrapping_sub(1), y + 1] {
                    for t in next.get(y2).into_iter().flat_map(|r| over(r, s)) {
                        if seen.insert((y2, t)) {
                            todo.push((y2, t));
                        }
                    }
                }
            }
            if free {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_positions_map_back_to_the_plate() {
        for (mx, my) in [(false, false), (true, false), (false, true), (true, true)] {
            let spec = RasterSpec { width: 400, height: 300, size_x: 80.0, size_y: 60.0, samples: 1, mirror_x: mx, mirror_y: my };
            for (x, y) in [(5.0, 7.0), (40.0, 30.0), (77.5, 1.25)] {
                let (px, py) = spec.to_px(x, y);
                let (bx, by) = spec.from_px(px, py);
                assert!((bx - x).abs() < 1e-3 && (by - y).abs() < 1e-3, "{mx} {my}: {x},{y} -> {bx},{by}");
            }
        }
    }

    fn spec(aa: u32) -> RasterSpec {
        RasterSpec {
            width: 200,
            height: 100,
            size_x: 20.0,
            size_y: 10.0,
            samples: aa,
            mirror_x: false,
            mirror_y: false,
        }
    }

    /// A counter-clockwise rectangle as directed segments.
    fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> Vec<[f32; 4]> {
        vec![
            [x0, y0, x1, y0],
            [x1, y0, x1, y1],
            [x1, y1, x0, y1],
            [x0, y1, x0, y0],
        ]
    }

    #[test]
    fn square_area_is_exact() {
        for aa in [1, 2, 4, 8] {
            let img = raster_cpu(&rect(5.0, 2.0, 15.0, 8.0), &[], &spec(aa));
            let mut buf = vec![0u8; 20000];
            img.decode(&mut buf);
            let lit: f64 = buf.iter().map(|v| *v as f64 / 255.0).sum();
            assert!((lit - 6000.0).abs() < 60.0, "aa {aa}: {lit}");
            assert!((img.lit - lit).abs() < 1.0);
            assert_eq!(buf[10 * 200 + 100], 0, "above the square is black");
            assert_eq!(buf[50 * 200 + 100], 255, "inside is white");
            assert_eq!(img.bbox[0], 50);
            assert_eq!(img.bbox[2], 150);
        }
    }

    #[test]
    fn partial_pixels_get_grey() {
        let img = raster_cpu(&rect(5.05, 2.0, 15.0, 8.0), &[], &spec(4));
        let mut buf = vec![0u8; 20000];
        img.decode(&mut buf);
        let v = buf[50 * 200 + 50];
        assert!((120..=135).contains(&v), "{v}");
    }

    #[test]
    fn holes_and_overlaps_follow_winding() {
        let mut segs = rect(2.0, 1.0, 18.0, 9.0);
        // A clockwise inner loop is a hole.
        let inner: Vec<[f32; 4]> = rect(5.0, 3.0, 15.0, 7.0)
            .iter()
            .map(|s| [s[2], s[3], s[0], s[1]])
            .collect();
        segs.extend(inner);
        // An overlapping solid piece stays solid where it overlaps.
        segs.extend(rect(1.0, 4.0, 4.0, 6.0));
        let img = raster_cpu(&segs, &[], &spec(1));
        let mut buf = vec![0u8; 20000];
        img.decode(&mut buf);
        assert_eq!(buf[50 * 200 + 100], 0, "hole");
        assert_eq!(buf[50 * 200 + 30], 255, "overlap");
        assert_eq!(buf[50 * 200 + 15], 255, "second piece");
    }

    #[test]
    fn negative_cuts_through() {
        let img = raster_cpu(&rect(2.0, 1.0, 18.0, 9.0), &rect(9.0, 4.0, 11.0, 6.0), &spec(1));
        let mut buf = vec![0u8; 20000];
        img.decode(&mut buf);
        assert_eq!(buf[50 * 200 + 100], 0);
        assert_eq!(buf[50 * 200 + 50], 255);
    }

    #[test]
    fn rle_round_trip_and_compresses() {
        let mut pixels = vec![0u8; 100 * 50];
        for p in pixels.iter_mut().skip(1000).take(500) {
            *p = 200;
        }
        pixels[4999] = 9;
        let img = LayerImage::from_rows(100, &pixels);
        assert!(img.data.len() < 40);
        let mut out = vec![7u8; pixels.len()];
        img.decode(&mut out);
        assert_eq!(out, pixels);
    }

    #[test]
    fn islands_are_found() {
        // Two blobs; the lower layer only sits under the first.
        let cur = vec![vec![(2, 5), (10, 12)], vec![(2, 5), (10, 12)], vec![]];
        let below = vec![vec![(3, 4)], vec![], vec![]];
        let found = find_islands(&cur, Some(&below));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].bbox, [10, 0, 12, 2]);
        assert_eq!(found[0].area_px, 4);
        assert_eq!(find_islands(&cur, None).len(), 2);
        // A spot counts when it goes on by itself in the next layer, and not when it is gone
        // there, or joined to the rest, also by a way round with two runs above the spot.
        let spot = |next: [Vec<(u32, u32)>; 3]| {
            let cur = vec![vec![], vec![(2, 8), (20, 40)], vec![]];
            let mut found = vec![IslandInfo { bbox: [2, 1, 8, 2], area_px: 6, grown_px: 6, ..Default::default() }];
            drop_flickers(&mut found, &cur, &next);
            found.len()
        };
        assert_eq!(spot([vec![], vec![(1, 9), (20, 40)], vec![(1, 9)]]), 1);
        assert_eq!(spot([vec![], vec![(20, 40)], vec![]]), 0);
        assert_eq!(spot([vec![], vec![(1, 40)], vec![]]), 0);
        assert_eq!(spot([vec![(6, 30)], vec![(2, 4), (5, 8), (20, 40)], vec![(3, 6)]]), 0);
    }

    #[test]
    fn mirror_flips_the_picture() {
        let mut s = spec(1);
        s.mirror_x = true;
        let img = raster_cpu(&rect(0.0, 0.0, 5.0, 10.0), &[], &s);
        let mut buf = vec![0u8; 20000];
        img.decode(&mut buf);
        assert_eq!(buf[50 * 200 + 190], 255);
        assert_eq!(buf[50 * 200 + 10], 0);
    }
}
