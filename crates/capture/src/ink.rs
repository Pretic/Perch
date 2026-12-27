//! In-place markup for an opaque, top-down BGRA selection. Only modified tiles
//! are cached. Undo, cancellation and the preview all use the same bytes that
//! the native clipboard, PNG and OCR consume.
use std::collections::VecDeque;
type Pt = (i32, i32);
const SIDE: usize = 64;
const CACHE: usize = 64 * 1024 * 1024;
// Reuse at most 8 MiB of original tiles during a single drag, including
// partial edge tiles. Release unused originals at commit or cancellation.
const TILE_BYTES: usize = SIDE * SIDE * 4;
const SCRATCH_TILES: usize = (8 * 1024 * 1024) / TILE_BYTES;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Rect,
    Ellipse,
    Arrow,
    Pen,
    Mosaic,
    Cover,
    Text,
}
#[derive(Clone, Copy)]
pub struct Brush {
    pub tool: Tool,
    /// Red, green, blue in ascending byte order (COLORREF).
    pub color: u32,
    pub size: i32,
}
#[derive(Default)]
struct Patch {
    // Pixel byte offset, packed rows, row stride in bytes. Cropping may
    // split a previously full tile or move it away from the 64px grid.
    tiles: Vec<(usize, Vec<u8>, usize)>,
    bytes: usize,
    numbered: bool,
}
impl Patch {
    fn crop(&mut self, old_w: usize, w: usize, h: usize, dx: i32, dy: i32) {
        self.tiles.retain_mut(|(base, pixels, stride)| {
            let x = ((*base / 4) % old_w) as i32 + dx;
            let y = ((*base / 4) / old_w) as i32 + dy;
            let left = x.max(0);
            let top = y.max(0);
            let right = (x + (*stride / 4) as i32).min(w as i32);
            let bottom = (y + (pixels.len() / *stride) as i32).min(h as i32);
            if right <= left || bottom <= top {
                return false;
            }
            let row = (right - left) as usize * 4;
            let n = (bottom - top) as usize;
            if row != *stride || row * n != pixels.len() {
                let skip = (top - y) as usize * *stride + (left - x) as usize * 4;
                let mut keep = Vec::with_capacity(row * n);
                for i in 0..n {
                    let start = skip + i * *stride;
                    keep.extend_from_slice(&pixels[start..start + row]);
                }
                *pixels = keep;
            }
            *base = (top as usize * w + left as usize) * 4;
            *stride = row;
            true
        });
        self.bytes = self.tiles.iter().map(|(_, b, _)| b.len()).sum();
    }

    fn swap(&mut self, pixels: &mut [u8], w: usize) {
        for (base, bytes, stride) in &mut self.tiles {
            let row = *stride;
            for (n, line) in bytes.chunks_exact_mut(row).enumerate() {
                let start = *base + n * 4 * w;
                line.swap_with_slice(&mut pixels[start..start + row]);
            }
        }
    }
}

pub struct Ink {
    w: usize,
    h: usize,
    touched: Vec<bool>,
    patch: Patch,
    original: Vec<Option<Vec<u8>>>,
    retained: usize,
    undo: VecDeque<Patch>,
    redo: Vec<Patch>,
    dropped: bool,
    start: Option<Pt>,
    numbers: usize,
}
impl Ink {
    pub fn new(w: usize, h: usize) -> Self {
        assert!(super::valid_dimensions(w, h));
        Self {
            w,
            h,
            touched: vec![false; w.div_ceil(SIDE) * h.div_ceil(SIDE)],
            patch: Patch::default(),
            original: Vec::new(),
            retained: 0,
            undo: VecDeque::new(),
            redo: Vec::new(),
            dropped: false,
            start: None,
            numbers: 0,
        }
    }
    /// The already visible picture stays frozen in the intersection.
    /// Newly included pixels come exclusively from the new capture.
    /// Cropped portions of history can never be restored outside that region.
    pub fn reframe(
        &mut self,
        old: &[u8],
        new: &mut [u8],
        w: usize,
        h: usize,
        (dx, dy): Pt,
    ) -> bool {
        if self.dragging()
            || !super::valid_dimensions(w, h)
            || old.len() != self.w * self.h * 4
            || new.len() != w * h * 4
            || dx.unsigned_abs() > 65536
            || dy.unsigned_abs() > 65536
        {
            return false;
        }
        let left = dx.max(0);
        let right = (dx + self.w as i32).min(w as i32);
        let top = dy.max(0);
        let bottom = (dy + self.h as i32).min(h as i32);
        if left >= right || top >= bottom {
            return false;
        }
        let len = 4 * (right - left) as usize;
        for y in top..bottom {
            let src = 4 * ((y - dy) as usize * self.w + (left - dx) as usize);
            let dest = 4 * (y as usize * w + left as usize);
            new[dest..dest + len].copy_from_slice(&old[src..src + len]);
        }
        for p in self.undo.iter_mut().chain(self.redo.iter_mut()) {
            p.crop(self.w, w, h, dx, dy);
        }
        self.undo.retain(|p| !p.tiles.is_empty());
        self.redo.retain(|p| !p.tiles.is_empty());
        self.w = w;
        self.h = h;
        self.touched = vec![false; w.div_ceil(SIDE) * h.div_ceil(SIDE)];
        true
    }
    pub fn dirty(&self) -> bool {
        self.dropped || self.can_undo() || self.start.is_some()
    }
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn next_step(&self) -> usize {
        self.numbers + 1
    }
    /// Shift-drag constraints. Crop both axes together at the image edge so
    /// previews and the final stroke stay square or at multiples of 45°.
    pub fn constrained(&self, point: Pt, tool: Tool) -> Pt {
        let Some((x, y)) = self.start else {
            return point;
        };
        if !matches!(tool, Tool::Rect | Tool::Ellipse | Tool::Arrow) {
            return point;
        }
        let (u, v) = self.clip(point);
        let (dx, dy) = ((u - x).abs(), (v - y).abs());
        let length = if tool == Tool::Arrow {
            // tan(22.5°), rounded to three decimal places.
            if dy * 1000 <= dx * 414 {
                return (u, y);
            }
            if dx * 1000 <= dy * 414 {
                return (x, v);
            }
            (dx + dy + 1) / 2
        } else {
            dx.max(dy)
        };
        let extend = |origin: i32, cursor: i32, edge: usize| {
            let end = edge as i32 - 1;
            if cursor < origin || (cursor == origin && origin > end - origin) {
                (-1, origin)
            } else {
                (1, end - origin)
            }
        };
        let (sx, room_x) = extend(x, u, self.w);
        let (sy, room_y) = extend(y, v, self.h);
        let side = length.min(room_x).min(room_y);
        (x + sx * side, y + sy * side)
    }
    pub fn dragging(&self) -> bool {
        self.start.is_some()
    }
    fn clip(&self, (x, y): Pt) -> Pt {
        (x.clamp(0, self.w as i32 - 1), y.clamp(0, self.h as i32 - 1))
    }
    pub fn begin(&mut self, p: Pt) {
        if !self.dragging() {
            self.start = Some(self.clip(p))
        }
    }
    // Discarding an intermediate preview only needs a one-way copy. A swap
    // writes the superseded drawing back into a buffer we are about to reuse.
    // Keep true swaps for undo/redo where both versions are needed.
    fn restore(&mut self, pixels: &mut [u8]) {
        if !self.patch.tiles.is_empty() && self.original.is_empty() {
            self.original.resize_with(self.touched.len(), || None);
        }
        for (base, bytes, row) in self.patch.tiles.drain(..) {
            for (n, line) in bytes.chunks_exact(row).enumerate() {
                let start = base + n * 4 * self.w;
                pixels[start..start + row].copy_from_slice(line);
            }
            if self.retained < SCRATCH_TILES {
                let tile =
                    (base / 4 / self.w / SIDE) * self.w.div_ceil(SIDE) + (base / 4 % self.w) / SIDE;
                self.original[tile] = Some(bytes);
                self.retained += 1;
            }
        }
        self.patch.bytes = 0;
        self.patch.numbered = false;
        self.touched.fill(false);
    }
    pub fn cancel(&mut self, pixels: &mut [u8]) {
        self.restore(pixels);
        self.original.clear();
        self.retained = 0;
        self.start = None;
    }
    /// True only if this gesture created its own undo entry. A double-click
    /// may discard the dot from its first tap, never an earlier annotation.
    pub fn commit(&mut self) -> bool {
        self.start = None;
        self.original.clear();
        self.retained = 0;
        if self.patch.tiles.is_empty() {
            return false;
        }
        self.redo.clear();
        self.touched.fill(false);
        self.numbers += usize::from(self.patch.numbered);
        self.undo.push_back(std::mem::take(&mut self.patch));
        let mut bytes: usize = self.undo.iter().map(|p| p.bytes).sum();
        while self.undo.len() > 32 || (bytes > CACHE && self.undo.len() > 1) {
            bytes -= self.undo.pop_front().unwrap().bytes;
            self.dropped = true;
        }
        true
    }
    pub fn undo(&mut self, pixels: &mut [u8], redo: bool) {
        if self.dragging() {
            self.cancel(pixels);
            return;
        }
        if redo {
            if let Some(mut p) = self.redo.pop() {
                p.swap(pixels, self.w);
                self.numbers += usize::from(p.numbered);
                self.undo.push_back(p)
            }
        } else if let Some(mut p) = self.undo.pop_back() {
            p.swap(pixels, self.w);
            self.numbers -= usize::from(p.numbered);
            self.redo.push(p)
        }
    }
    fn touch(&mut self, data: &[u8], x: usize, y: usize) {
        let tile = y / SIDE * self.w.div_ceil(SIDE) + x / SIDE;
        if self.touched[tile] {
            return;
        }
        self.touched[tile] = true;
        let x = x / SIDE * SIDE;
        let y = y / SIDE * SIDE;
        let base = 4 * (y * self.w + x);
        let width = 4 * SIDE.min(self.w - x);
        let h = SIDE.min(self.h - y);
        // The previous preview has already been erased. If this tile was
        // involved earlier in this gesture, its original is still exact.
        let bytes = if let Some(saved) = self.original.get_mut(tile).and_then(Option::take) {
            self.retained -= 1;
            saved
        } else {
            let mut bytes = Vec::with_capacity(h * width);
            for i in 0..h {
                let left = base + 4 * i * self.w;
                bytes.extend_from_slice(&data[left..left + width]);
            }
            bytes
        };
        self.patch.bytes += bytes.len();
        self.patch.tiles.push((base, bytes, width));
    }
    fn dot(&mut self, data: &mut [u8], (x, y): Pt, color: u32, a: u8) {
        if a == 0 || x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h {
            return;
        }
        let (x, y) = (x as usize, y as usize);
        self.touch(data, x, y);
        let i = 4 * (y * self.w + x);
        let a = a as u32;
        for (component, shift) in data[i..i + 3].iter_mut().zip([16, 8, 0]) {
            *component =
                (((color >> shift & 255) * a + *component as u32 * (255 - a) + 127) / 255) as u8;
        }
        data[i + 3] = 255;
    }
    // Scan a narrow strip along the major axis even for a screen-wide diagonal.
    fn line(&mut self, data: &mut [u8], mut p: Pt, mut q: Pt, b: Brush) {
        let flip = (q.1 - p.1).abs() > (q.0 - p.0).abs();
        if flip {
            p = (p.1, p.0);
            q = (q.1, q.0)
        }
        if p.0 > q.0 {
            std::mem::swap(&mut p, &mut q)
        }
        let r = (b.size.clamp(1, 48) + 1) as f32 / 2.;
        let (dx, dy) = ((q.0 - p.0) as f32, (q.1 - p.1) as f32);
        let k = 1. / (dx * dx + dy * dy).max(1.);
        let n = (r * 1.5).ceil() as i32;
        for x in p.0 - n..=q.0 + n {
            let u = (x - p.0) as f32;
            let cy = p.1 + (dy * (u / dx.max(1.)).clamp(0., 1.)).round() as i32;
            for y in cy - n..=cy + n {
                let v = (y - p.1) as f32;
                let t = ((u * dx + v * dy) * k).clamp(0., 1.);
                let (i, j) = (u - dx * t, v - dy * t);
                let a = ((r - (i * i + j * j).sqrt()) * 255.) as u8;
                self.dot(data, if flip { (y, x) } else { (x, y) }, b.color, a);
            }
        }
    }
    /// Keep very large redaction gestures responsive. Until mouse-up preview
    /// the outline instead of averaging millions of pixels per mouse move.
    pub fn preview(&mut self, data: &mut [u8], point: Pt, mut b: Brush) {
        if let Some(p) = self.start {
            let q = self.clip(point);
            if matches!(b.tool, Tool::Mosaic | Tool::Cover)
                && (q.0 - p.0).abs() * (q.1 - p.1).abs() > 512 * 1024
            {
                b.tool = Tool::Rect;
                b.size = 2;
            }
        }
        self.drag(data, point, b)
    }
    pub fn drag(&mut self, data: &mut [u8], point: Pt, b: Brush) {
        let Some(p) = self.start else { return };
        let q = self.clip(point);
        if b.tool != Tool::Pen {
            self.restore(data);
            if p == q {
                return;
            }
        }
        let (l, t, r, d) = (p.0.min(q.0), p.1.min(q.1), p.0.max(q.0), p.1.max(q.1));
        match b.tool {
            Tool::Rect => {
                let corners = [p, (q.0, p.1), q, (p.0, q.1), p];
                for pair in corners.windows(2) {
                    self.line(data, pair[0], pair[1], b)
                }
            }
            Tool::Ellipse => {
                let rx = (r - l) as f32 / 2.;
                let ry = (d - t) as f32 / 2.;
                let n = (rx.max(ry).sqrt() * 10.).ceil().max(16.) as usize;
                let mut prev = (r, t + ry.round() as i32);
                for i in 1..=n {
                    let (sin, cos) = (std::f32::consts::TAU * i as f32 / n as f32).sin_cos();
                    let next = (
                        l + (rx * (1. + cos)).round() as i32,
                        t + (ry * (1. + sin)).round() as i32,
                    );
                    self.line(data, prev, next, b);
                    prev = next;
                }
            }
            Tool::Arrow => {
                self.line(data, p, q, b);
                let (dx, dy) = ((p.0 - q.0) as f32, (p.1 - q.1) as f32);
                let k = ((b.size.clamp(1, 48) as f32 * 3. + 6.) / dx.hypot(dy)).min(0.55);
                for side in [-0.51, 0.51] {
                    let end = (
                        q.0 + (k * (dx - side * dy)).round() as i32,
                        q.1 + (k * (dy + side * dx)).round() as i32,
                    );
                    self.line(data, q, end, b)
                }
            }
            Tool::Pen => {
                self.line(data, p, q, b);
                self.start = Some(q)
            }
            Tool::Cover | Tool::Mosaic => {
                // Snapshot each touched tile exactly once before bulk fills.
                for y in t as usize / SIDE..=d as usize / SIDE {
                    for x in l as usize / SIDE..=r as usize / SIDE {
                        self.touch(data, x * SIDE, y * SIDE);
                    }
                }
                let side = if b.tool == Tool::Cover {
                    64
                } else {
                    (b.size.clamp(1, 48) * 3 + 6) as usize
                };
                for y in (t..=d).step_by(side) {
                    for x in (l..=r).step_by(side) {
                        let (x1, y1) = ((x + side as i32).min(r + 1), (y + side as i32).min(d + 1));
                        let color = if b.tool == Tool::Cover {
                            b.color
                        } else {
                            let mut sums = [0u32; 3];
                            for row in y..y1 {
                                let first = 4 * (row as usize * self.w + x as usize);
                                for px in data[first..first + 4 * (x1 - x) as usize].chunks_exact(4)
                                {
                                    for i in 0..3 {
                                        sums[i] += px[i] as u32;
                                    }
                                }
                            }
                            let n = ((x1 - x) * (y1 - y)) as u32;
                            (sums[0] / n) << 16 | (sums[1] / n) << 8 | sums[2] / n
                        };
                        let bgra = [(color >> 16) as u8, (color >> 8) as u8, color as u8, 255];
                        for row in y..y1 {
                            let first = 4 * (row as usize * self.w + x as usize);
                            for pixel in
                                data[first..first + 4 * (x1 - x) as usize].chunks_exact_mut(4)
                            {
                                pixel.copy_from_slice(&bgra);
                            }
                        }
                    }
                }
            }
            Tool::Text => {}
        }
    }
    /// Reposition a single step badge until commit. The circle and the
    /// native digit mask share one undo patch, even across tile boundaries.
    pub fn step(&mut self, pixels: &mut [u8], at: Pt, color: u32, side: usize, digits: &[u8]) {
        if !self.dragging()
            || !(1..=self.w.min(self.h).min(256)).contains(&side)
            || digits.len() != side * side
        {
            return;
        }
        self.restore(pixels);
        let (x, y) = self.clip(at);
        let left = (x - side as i32 / 2).clamp(0, (self.w - side) as i32);
        let top = (y - side as i32 / 2).clamp(0, (self.h - side) as i32);
        let light =
            299 * (color & 255) + 587 * (color >> 8 & 255) + 114 * (color >> 16 & 255) >= 150_000;
        let digit = if light { 0x312114 } else { 0xffffff };
        let edge = if color == 0xffffff {
            0x8b7464
        } else {
            0xffffff
        };
        let r = side as f32 * 0.5;
        let rim = (r * 0.09).max(1.);
        for (i, &a) in digits.iter().enumerate() {
            let (u, v) = (i % side, i / side);
            let pt = (left + u as i32, top + v as i32);
            let d = r + 0.5 - (u as f32 + 0.5 - r).hypot(v as f32 + 0.5 - r);
            if d > 0. {
                self.dot(pixels, pt, edge, (d * 255.) as u8);
                self.dot(pixels, pt, color, ((d - rim) * 255.) as u8);
                self.dot(pixels, pt, digit, a);
            }
        }
        self.patch.numbered = true;
    }
    /// The host shapes glyphs using its native script and font support.
    pub fn label(&mut self, data: &mut [u8], at: Pt, color: u32, width: usize, coverage: &[u8]) {
        if width == 0 || self.dragging() {
            return;
        }
        for (y, row) in coverage.chunks(width).take(self.h).enumerate() {
            for (x, &a) in row.iter().take(self.w).enumerate() {
                self.dot(
                    data,
                    (at.0.saturating_add(x as i32), at.1.saturating_add(y as i32)),
                    color,
                    a,
                );
            }
        }
        self.commit();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const RED: u32 = 0x0000ff;
    #[test]
    fn double_click_keeps_prior_ink_and_removes_only_its_own_mark() {
        let mut ink = Ink::new(240, 178);
        let mut data = vec![255; 4 * 240 * 178];
        let pen = Brush {
            tool: Tool::Pen,
            color: RED,
            size: 7,
        };
        ink.begin((4, 4));
        ink.drag(&mut data, (195, 9), pen);
        assert!(ink.commit());
        let original = data.clone();
        for tool in [
            Tool::Pen,
            Tool::Rect,
            Tool::Arrow,
            Tool::Mosaic,
            Tool::Cover,
            Tool::Ellipse,
        ] {
            ink.begin((32, 100));
            ink.drag(&mut data, (32, 100), Brush { tool, ..pen });
            let added = ink.commit();
            assert_eq!(added, tool == Tool::Pen);
            if added {
                ink.undo(&mut data, false);
            }
            assert!(original == data);
            assert!(ink.can_undo());
        }
    }
    #[test]
    fn clipped_history_cannot_write_to_new_border() {
        let (w, h) = (137usize, 97usize);
        for offset in [(-39, -31), (15, 16), (-7, 28), (43, -18)] {
            let mut ink = Ink::new(w, h);
            let orig = vec![255; w * h * 4];
            let mut data = orig.clone();
            ink.begin((8, 5));
            ink.drag(
                &mut data,
                (135, 93),
                Brush {
                    tool: Tool::Cover,
                    color: 0,
                    size: 4,
                },
            );
            ink.commit();
            let mut resized = vec![77; 148 * 102 * 4];
            assert!(ink.reframe(&data, &mut resized, 148, 102, offset));
            let saved = resized.clone();
            ink.undo(&mut resized, false);
            for y in 0..102 {
                for x in 0..148 {
                    let inside =
                        (0..137).contains(&(x - offset.0)) && (0..97).contains(&(y - offset.1));
                    assert_eq!(
                        resized[((148 * y + x) * 4) as usize],
                        if inside { 255 } else { 77 }
                    );
                }
            }
            ink.undo(&mut resized, true);
            assert_eq!(saved, resized);
            let mut third = vec![1; 180 * 122 * 4];
            assert!(ink.reframe(&saved, &mut third, 180, 122, (9, 10)));
            let preserved = third.clone();
            ink.undo(&mut third, false);
            assert_ne!(third, preserved);
            ink.undo(&mut third, true);
            assert_eq!(third, preserved);
        }
    }
    #[test]
    fn preview_reuses_only_original_tiles_and_releases_them_at_gesture_end() {
        let (w, h) = (2051, 1083);
        let mut ink = Ink::new(w, h);
        let original: Vec<_> = (0..w * h * 4).map(|x| (x ^ (x >> 15)) as u8).collect();
        let mut pixels = original.clone();
        let cover = Brush {
            tool: Tool::Cover,
            color: RED,
            size: 4,
        };
        ink.begin((0, 0));
        ink.drag(&mut pixels, (2050, 1082), cover);
        ink.drag(&mut pixels, (0, 0), cover);
        assert_eq!(pixels, original);
        assert_eq!(ink.retained, SCRATCH_TILES);
        assert_eq!(ink.original.iter().flatten().count(), ink.retained);
        let first = ink.original[0].as_ref().unwrap().as_ptr();
        ink.preview(&mut pixels, (16, 16), cover);
        assert_eq!(first, ink.patch.tiles[0].1.as_ptr());
        assert_eq!(ink.retained, SCRATCH_TILES - 1);
        ink.commit();
        assert!(ink.original.is_empty() && ink.retained == 0);
        assert_eq!(ink.undo[0].bytes, TILE_BYTES);
        let saved = pixels.clone();
        ink.begin((2050, 1082));
        for i in 0..20 {
            ink.preview(&mut pixels, (2029 - i * 9, 980 + i * 2), cover);
        }
        ink.cancel(&mut pixels);
        assert_eq!(pixels, saved);
        assert!(ink.original.is_empty() && ink.retained == 0);
        ink.undo(&mut pixels, false);
        assert_eq!(pixels, original);
        ink.undo(&mut pixels, true);
        assert_eq!(pixels, saved);
    }

    #[test]
    #[ignore = "release-mode 4K and 16 MP pointer motion benchmark; no display required"]
    fn large_drag_cost() {
        use std::{hint::black_box, time::Instant};
        for (w, h, tool, size, frames) in [
            (3840, 2160, Tool::Rect, 3, 144),
            (3840, 2160, Tool::Cover, 3, 144),
            (1000, 16000, Tool::Mosaic, 3, 90),
            (3840, 2160, Tool::Ellipse, 6, 90),
            (3840, 2160, Tool::Arrow, 6, 120),
            (1009, 512, Tool::Mosaic, 3, 90),
            (1009, 512, Tool::Cover, 4, 120),
            (8192, 1920, Tool::Rect, 12, 80),
        ] {
            let mut ink = Ink::new(w, h);
            let mut pixels: Vec<u8> = (0..w * h * 4)
                .map(|i| ((i * 127) ^ (i / 5) ^ (i >> 13)) as u8)
                .collect();
            let brush = Brush {
                tool,
                color: 0xfe6544,
                size,
            };
            let mut samples = Vec::with_capacity(frames);
            ink.begin((4, 3));
            for i in 0..frames + 8 {
                let pos = (
                    (w - 1 - (i * 13) % 67) as i32,
                    (h - 1 - (23 * i) % 43) as i32,
                );
                let t = Instant::now();
                ink.preview(&mut pixels, pos, brush);
                black_box(&pixels);
                if i >= 8 {
                    samples.push(t.elapsed());
                }
                assert!(ink.retained <= SCRATCH_TILES);
            }
            samples.sort_unstable();
            println!(
                "{tool:?} {w}x{h} n={frames} median={:?} p95={:?}",
                samples[frames / 2],
                samples[frames * 95 / 100]
            );
            ink.cancel(&mut pixels);
            assert!(pixels
                .iter()
                .enumerate()
                .all(|(i, &b)| b == ((i * 127) ^ (i / 5) ^ (i >> 13)) as u8));
        }
    }

    #[test]
    fn numbered_badges_share_one_patch_and_follow_committed_history() {
        let mut ink = Ink::new(130, 91);
        let mut p = vec![0; 130 * 91 * 4];
        let mut digit = vec![0; 24 * 24];
        digit[12 * 24 + 12] = 255;
        ink.begin((2, 2));
        ink.step(&mut p, (-9, 0), RED, 24, &digit);
        let center = 4 * (12 * 130 + 12);
        assert_eq!(&p[center..center + 4], &[255; 4]);
        ink.step(&mut p, (64, 64), RED, 24, &digit);
        assert_eq!(&p[center..center + 4], &[0; 4]);
        ink.commit();
        let saved = p.clone();
        assert_eq!(ink.next_step(), 2);
        ink.label(&mut p, (1, 1), RED, 1, &[255]);
        ink.undo(&mut p, false);
        assert_eq!(ink.next_step(), 2);
        ink.undo(&mut p, false);
        assert_eq!(ink.next_step(), 1);
        assert!(p.iter().all(|&v| v == 0));
        ink.undo(&mut p, true);
        assert_eq!(p, saved);
        assert_eq!(ink.next_step(), 2);
        ink.begin((0, 0));
        ink.step(&mut p, (999, 999), 0xffffff, 24, &digit);
        ink.cancel(&mut p);
        assert_eq!(p, saved);
        assert_eq!(ink.next_step(), 2);
        for _ in 0..40 {
            ink.begin((0, 0));
            ink.step(&mut p, (0, 0), RED, 24, &digit);
            ink.commit();
        }
        assert_eq!(ink.next_step(), 42);
        for _ in 0..40 {
            ink.undo(&mut p, false);
        }
        assert_eq!(ink.next_step(), 10);
    }
    #[test]
    fn shift_shapes_keep_aspect_and_arrow_bearings_at_edges() {
        let mut ink = Ink::new(120, 70);
        ink.begin((40, 12));
        assert_eq!(ink.constrained((119, 40), Tool::Rect), (97, 69));
        assert_eq!(ink.constrained((-10, 9), Tool::Ellipse), (28, 0));
        assert_eq!(ink.constrained((77, 17), Tool::Arrow), (77, 12));
        assert_eq!(ink.constrained((36, 62), Tool::Arrow), (40, 62));
        assert_eq!(ink.constrained((11, 40), Tool::Arrow), (11, 41));
        assert_eq!(ink.constrained((0, 1), Tool::Cover), (0, 1));
        for tool in [Tool::Rect, Tool::Arrow, Tool::Ellipse] {
            for i in -25..150 {
                for j in -5..80 {
                    let (x, y) = ink.constrained((i, j), tool);
                    assert!((0..120).contains(&x) && (0..70).contains(&y));
                    assert!(
                        (tool == Tool::Arrow && (x == 40 || y == 12))
                            || (x - 40).abs() == (y - 12).abs()
                    );
                }
            }
        }
    }
    #[test]
    fn redo_available_only_until_new_work_is_committed() {
        let mut ink = Ink::new(10, 10);
        let mut pixels = vec![255; 400];
        assert!(!ink.can_redo());
        ink.label(&mut pixels, (1, 2), RED, 1, &[255]);
        ink.undo(&mut pixels, false);
        assert!(ink.can_redo());
        ink.undo(&mut pixels, true);
        assert!(!ink.can_redo());
        ink.undo(&mut pixels, false);
        ink.label(&mut pixels, (4, 5), RED, 1, &[255]);
        assert!(!ink.can_redo());
    }
    #[test]
    fn large_preview_is_replaced_with_opaque_pixels_before_export() {
        let mut ink = Ink::new(1024, 720);
        let mut pixels = vec![0; 1024 * 720 * 4];
        let b = Brush {
            tool: Tool::Cover,
            color: RED,
            size: 4,
        };
        ink.begin((1023, 719));
        ink.preview(&mut pixels, (0, 0), b);
        let center = 4 * (360 * 1024 + 512);
        assert_eq!(&pixels[center..center + 4], &[0; 4]);
        ink.drag(&mut pixels, (0, 0), b);
        ink.commit();
        assert!(pixels.chunks_exact(4).all(|p| p == [0, 0, 255, 255]));
        ink.undo(&mut pixels, false);
        assert!(pixels.iter().all(|&p| p == 0));
    }
    #[test]
    fn reverse_shapes_on_partial_edge_tiles_are_lossless() {
        let original: Vec<_> = (0..131 * 71 * 4).map(|i| i as u8).collect();
        for tool in [
            Tool::Rect,
            Tool::Arrow,
            Tool::Pen,
            Tool::Ellipse,
            Tool::Cover,
            Tool::Mosaic,
        ] {
            let mut ink = Ink::new(131, 71);
            let mut p = original.clone();
            let b = Brush {
                tool,
                color: RED,
                size: 3,
            };
            ink.begin((130, 70));
            ink.drag(&mut p, (-4, 0), b);
            assert_ne!(original, p);
            ink.cancel(&mut p);
            assert_eq!(original, p);
            ink.begin((130, 70));
            ink.drag(&mut p, (21, 37), b);
            ink.drag(&mut p, (3, 9), b);
            ink.commit();
            let saved = p.clone();
            ink.undo(&mut p, false);
            assert_eq!(original, p);
            ink.undo(&mut p, true);
            assert_eq!(saved, p);
            if tool == Tool::Cover {
                assert_eq!(&p[4 * (9 * 131 + 3)..][..4], &[0, 0, 255, 255]);
            }
        }
    }
    #[test]
    fn resizes_leave_no_ghost_pixels_and_cover_has_no_holes() {
        let mut ink = Ink::new(99, 120);
        let mut pixels = vec![0; 99 * 120 * 4];
        let brush = Brush {
            tool: Tool::Cover,
            color: RED,
            size: 5,
        };
        ink.begin((0, 0));
        ink.drag(&mut pixels, (98, 119), brush);
        ink.drag(&mut pixels, (63, 65), brush);
        ink.commit();
        for (i, p) in pixels.chunks_exact(4).enumerate() {
            if i % 99 < 64 && i / 99 < 66 {
                assert_eq!(p, &[0, 0, 255, 255]);
            } else {
                assert_eq!(p, &[0; 4]);
            }
        }
        ink.label(&mut pixels, (98, 119), RED, 2, &[255; 4]);
        assert_eq!(&pixels[pixels.len() - 4..], &[0, 0, 255, 255]);
        ink.undo(&mut pixels, false);
        ink.undo(&mut pixels, false);
        assert!(!ink.dirty());
        assert!(pixels.iter().all(|&v| v == 0));
        ink.label(&mut pixels, (0, 0), RED, 1, &[255]);
        ink.undo(&mut pixels, true);
        assert_eq!(&pixels[4..8], &[0; 4]);
    }
    #[test]
    fn stroke_count_is_bounded_and_evicted_strokes_are_not_pristine() {
        let mut ink = Ink::new(40, 1);
        let mut p = vec![0; 160];
        for i in 0..40 {
            ink.label(&mut p, (i, 0), RED, 1, &[255]);
        }
        for _ in 0..40 {
            ink.undo(&mut p, false);
        }
        assert!(ink.dirty());
        assert!(!ink.can_undo());
        assert_eq!(p.iter().filter(|&&v| v != 0).count(), 16);
    }
}
