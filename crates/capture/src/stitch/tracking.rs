//! Interactive vertical registration. Keep the lossless path for clean frames.
//! On live pages, vote for a single signed translation, verify moving pixels,
//! and cut through aligned content without interpolating glyphs.
//! See Szeliski, Image Alignment and Stitching: A Tutorial, §§3–4 and 6,
//! and Image mosaicing by stratified matching (doi:10.1016/j.imavis.2003.07.001).
use super::Stitch;
use crate::scrollable;
use anyhow::{ensure, Context, Result};

const REALIGN: &str = "请稍向上滚，露出上一段文字后继续";
const STRIPS: usize = 8;

pub struct LiveStitch {
    image: Stitch,
    // Only needed when the tolerant matcher has replaced part of the
    // initial viewport. Keep the displaced suffix for a lossless Esc.
    undo: Vec<u8>,
    reference: Option<Features>,
    // Start of the last accepted patch. A compositor may settle to a
    // sharper rendition of the same frame after the last wheel event.
    last_cut: usize,
}

impl LiveStitch {
    pub fn take_frame(w: usize, h: usize, pixels: &mut Vec<u8>) -> Result<Self> {
        Ok(Self {
            image: Stitch::take_frame(w, h, pixels)?,
            undo: Vec::new(),
            reference: None,
            last_cut: h,
        })
    }

    pub fn height(&self) -> usize {
        self.image.height()
    }

    /// Read the accepted, full-resolution top-down BGRA image for a preview.
    pub fn pixels(&self) -> &[u8] {
        &self.image.pixels
    }

    pub fn finish(self) -> Vec<u8> {
        self.image.finish()
    }

    pub fn cancel(mut self) -> Vec<u8> {
        if self.reference.is_none() {
            return self.image.cancel();
        }
        let original = self.image.stride * self.image.rows;
        self.image.pixels[original - self.undo.len()..original].copy_from_slice(&self.undo);
        self.image.bands = (0, 0);
        self.image.cancel()
    }

    /// Positive movement adds rows. Reversing the wheel can shorten a
    /// capture, but never move its starting point above the first selection.
    pub fn track_frame(&mut self, next: &[u8]) -> Result<isize> {
        let s = &mut self.image;
        let (stride, h) = (s.stride, s.rows);
        let frame = stride * h;
        ensure!(
            next.len() == frame && scrollable(stride / 4, h),
            "请重新框选滚动区域"
        );
        if self.reference.is_none() {
            if let Ok(n) = s.append_frame(next) {
                return Ok(n as isize);
            }
        }
        let end = s.pixels.len();
        let prev = &s.pixels[end - frame..];
        // The top of a stitched suffix may contain document rows behind
        // a pinned toolbar. Reconstruct just its fingerprints.
        let initial;
        let old = if let Some(r) = &self.reference {
            r
        } else {
            initial = Features::new(stride, &s.pixels[..s.bands.0 * stride], prev);
            &initial
        };
        let new = Features::new(stride, &[], next);
        if old.exact == new.exact {
            return Ok(0);
        }
        let stationary = Support {
            first: 0,
            last: h - 1,
            ..Default::default()
        };
        if old.fractional(&new, 0, 0, stationary) {
            // Preserve the original on Esc and leave a previously hidden
            // pinned header untouched. Never append on a local redraw.
            if self.last_cut < h {
                let cut = self.last_cut * stride;
                s.pixels[end - frame + cut..].copy_from_slice(&next[cut..]);
                self.reference = Some(new);
            }
            return Ok(0);
        }
        let Some((d, seam)) = old.motion(&new, prev, next, s.height() - h) else {
            // A stationary document with just a blinking caret, a rollover,
            // or a fading scrollbar must not stall the completion timer.
            ensure!(old.still(&new), REALIGN);
            return Ok(0);
        };
        let height = s
            .height()
            .checked_add_signed(d)
            .filter(|&len| len >= h)
            .context("请向下滚回起始位置")?;
        let keep = (height - h + seam) * stride;
        s.reserve(height * stride)?;

        // Reserve all fallible storage first. No rejected sample can poison
        // the previous alignment or change the visible image.
        let footer = if self.reference.is_none() {
            s.bands.1 * stride
        } else {
            0
        };
        let saved = self.undo.len();
        let need = frame.saturating_sub(keep).max(footer);
        if need > saved {
            self.undo
                .try_reserve_exact(need - saved)
                .context("内存不足，请先完成当前截图")?;
            self.undo.resize(need, 0);
            self.undo.copy_within(..saved, need - saved);
            self.undo[..need - saved - footer]
                .copy_from_slice(&s.pixels[frame - need..frame - saved - footer]);
            if footer > 0 {
                self.undo[need - footer..].copy_from_slice(&s.pixels[end - footer..]);
            }
        }
        s.pixels.truncate(keep);
        s.pixels.extend_from_slice(&next[seam * stride..]);
        self.reference = Some(new);
        self.last_cut = seam;
        Ok(d)
    }
}

// For each row, index independent horizontal regions. One changing widget
// cannot invalidate every candidate. The second descriptor compares local
// contrast and survives small anti-aliasing and brightness differences.
struct Features {
    exact: Vec<[u32; STRIPS]>,
    contrast: Vec<[u32; STRIPS]>,
    // The visible suffix of the composite can include parts of several
    // earlier frames. Compare against the actual last viewport instead.
    tones: Vec<[[u8; 16]; STRIPS]>,
}

#[derive(Default, Clone, Copy)]
struct Support {
    votes: usize,
    strips: u8,
    first: usize,
    last: usize,
}

impl Features {
    fn new(stride: usize, header: &[u8], pixels: &[u8]) -> Self {
        let w = stride / 4;
        let h = pixels.len() / stride;
        let mut exact = vec![[0; STRIPS]; h];
        let mut contrast = vec![[0; STRIPS]; h];
        let mut tones = vec![[[0; 16]; STRIPS]; h];
        for (y, row) in header
            .chunks_exact(stride)
            .chain(pixels[header.len()..].chunks_exact(stride))
            .enumerate()
        {
            for x in 0..STRIPS {
                let block = &row[(x * w / STRIPS) * 4..((x + 1) * w / STRIPS) * 4];
                exact[y][x] = crc32fast::hash(block);
                let mut last = 0i32;
                let mut code = 0;
                for k in 0..16 {
                    let i = ((block.len() / 4 - 1) * k / 15) * 4;
                    let v = block[i] as i32 + 2 * block[i + 1] as i32 + block[i + 2] as i32;
                    tones[y][x][k] = (v / 4) as u8;
                    code = (code << 2) | u32::from(v > last + 24) | (u32::from(v + 24 < last) << 1);
                    last = v;
                }
                contrast[y][x] = code;
            }
        }
        Self {
            exact,
            contrast,
            tones,
        }
    }

    fn still(&self, other: &Self) -> bool {
        let h = self.exact.len();
        let mut changed = 0;
        for y in 0..h {
            for x in 0..STRIPS - 1 {
                changed += usize::from(self.exact[y][x] != other.exact[y][x]);
            }
        }
        changed * 20 <= h * (STRIPS - 1)
    }

    fn motion(
        &self,
        other: &Self,
        prev: &[u8],
        next: &[u8],
        max_reverse: usize,
    ) -> Option<(isize, usize)> {
        let h = self.exact.len();
        let mut histogram = vec![Support::default(); 2 * h];
        let mut keys = Vec::with_capacity(2 * h);
        for (a, b) in [
            (&self.exact, &other.exact),
            (&self.contrast, &other.contrast),
        ] {
            for x in 0..STRIPS {
                keys.clear();
                for (base, rows) in [(0, a), (h, b)] {
                    for y in 1..h - 1 {
                        let (r, t, u) = (rows[y - 1][x], rows[y][x], rows[y + 1][x]);
                        if r == t && t == u {
                            continue;
                        }
                        let hash = r.rotate_left(7) ^ t.rotate_left(17) ^ u;
                        keys.push(((hash as u64) << 16) | (base + y) as u64);
                    }
                }
                keys.sort_unstable();
                // Ignore blank areas and recurring list decorations. A
                // correspondence must be unique in both viewports.
                for pair in keys.chunk_by(|p, q| p >> 16 == q >> 16) {
                    let [p, q] = *pair else { continue };
                    let (i, j) = (p as usize & 0xffff, q as usize & 0xffff);
                    if i >= h || j < h || i == j - h {
                        continue;
                    }
                    let slot = &mut histogram[i + 2 * h - j];
                    if slot.votes == 0 {
                        slot.first = i;
                    }
                    slot.first = slot.first.min(i);
                    slot.last = slot.last.max(i);
                    slot.votes += 1;
                    slot.strips |= 1 << x;
                }
            }
            // Repeated cards can outvote the true offset. Eliminate impossible
            // shifts, then verify up to four strong candidates against pixels.
            let mut candidates = histogram
                .iter()
                .enumerate()
                .filter_map(|(index, best)| {
                    let d = index as isize - h as isize;
                    (best.votes >= 6
                        && best.last - best.first >= 8
                        && (best.strips.count_ones() > 1 || best.last - best.first >= h / 4)
                        && h - d.unsigned_abs() >= 16
                        && d >= -(max_reverse as isize))
                        .then_some((d, *best))
                })
                .collect::<Vec<_>>();
            candidates.sort_unstable_by_key(|(_, s)| std::cmp::Reverse(s.votes));
            let (mut score, mut runner_up) = (0, 0);
            let mut winner = None;
            for (count, (d, support)) in candidates.into_iter().enumerate() {
                if support.votes * 3 < score * 2 {
                    break;
                }
                if count >= 4 {
                    return None;
                }
                if let Some((seam, confidence)) = self.verify(other, prev, next, (d, support)) {
                    if confidence > score {
                        runner_up = score;
                        score = confidence;
                        winner = Some((d, seam));
                    } else {
                        runner_up = runner_up.max(confidence);
                    }
                }
            }
            if score > 0 {
                return if runner_up * 3 < score * 2 {
                    winner
                } else {
                    None
                };
            }
        }
        None
    }

    // A compositor may interpolate neighboring rows while smooth scrolling.
    // For two views of one strip with unknown subpixel phases A and B,
    //   prev + B * dy(prev) = next + A * dy(next)
    // since the two linear filters commute. Solve the two-parameter normal
    // equations with sampled row gradients. Keep original pixels for output.
    fn fractional(&self, other: &Self, a: usize, b: usize, support: Support) -> bool {
        if support.last - support.first < 24 {
            return false;
        }
        let mut xx = 0i64;
        let mut xy = 0i64;
        let mut yy = 0i64;
        let mut xz = 0i64;
        let mut yz = 0i64;
        let mut zz = 0i64;
        let mut count = 0;
        let mut stripes = 0u8;
        for i in support.first..support.last {
            let j = i - a + b;
            for x in 0..STRIPS - 1 {
                let pinned = |r: usize| {
                    self.exact[r][x] == other.exact[r][x]
                        && self.exact[r + 1][x] == other.exact[r + 1][x]
                };
                if pinned(i) || pinned(j) {
                    continue;
                }
                for k in 0..16 {
                    let p = self.tones[i][x][k] as i64;
                    let q = other.tones[j][x][k] as i64;
                    let u = self.tones[i + 1][x][k] as i64 - p;
                    let v = q - other.tones[j + 1][x][k] as i64;
                    let t = q - p;
                    // Moving features have to explain the residual. Equal
                    // pixels on a pinned boundary do not constrain its phase.
                    if t.abs() < 10 {
                        continue;
                    }
                    count += 1;
                    stripes |= 1 << x;
                    xx += u * u;
                    xy += u * v;
                    yy += v * v;
                    xz += u * t;
                    yz += v * t;
                    zz += t * t;
                }
            }
        }
        if count < 32 || stripes.count_ones() < 2 {
            return false;
        }
        let (xx, xy, yy, xz, yz, zz) = (
            xx as f64, xy as f64, yy as f64, xz as f64, yz as f64, zz as f64,
        );
        let det = xx * yy - xy * xy;
        if det <= 0.0 {
            return false;
        }
        let b_phase = (xz * yy - yz * xy) / det;
        let a_phase = (yz * xx - xz * xy) / det;
        (-0.035..0.97).contains(&a_phase)
            && (-0.035..0.97).contains(&b_phase)
            && (zz - b_phase * xz - a_phase * yz) < 0.03 * zz
    }

    fn verify(
        &self,
        other: &Self,
        prev: &[u8],
        next: &[u8],
        (d, support): (isize, Support),
    ) -> Option<(usize, usize)> {
        let h = self.exact.len();
        let stride = prev.len() / h;
        let (a, b) = (d.max(0) as usize, (-d).max(0) as usize);
        let n = h - a - b;
        let mut inliers = 0;
        let mut errors = 0;
        let mut mismatch = [0; STRIPS];
        let mut rows = vec![0usize; n];
        for (k, cost) in rows.iter_mut().enumerate() {
            let (i, j) = (k + a, k + b);
            for (x, discrepancies) in mismatch.iter_mut().enumerate() {
                let fixed = self.exact[i][x] == other.exact[i][x]
                    || self.exact[j][x] == other.exact[j][x]
                    || ((i < support.first || i > support.last)
                        && (self.contrast[i][x] == other.contrast[i][x]
                            || self.contrast[j][x] == other.contrast[j][x]));
                if self.exact[i][x] == other.exact[j][x] {
                    inliers += usize::from(!fixed);
                    continue;
                }
                let lo = (x * (stride / 4) / STRIPS) * 4;
                let hi = ((x + 1) * (stride / 4) / STRIPS) * 4;
                let src = &prev[i * stride + lo..i * stride + hi];
                let dst = &next[j * stride + lo..j * stride + hi];
                let different = src
                    .chunks_exact(4)
                    .zip(dst.chunks_exact(4))
                    .filter(|(p, q)| (0..3).any(|c| p[c].abs_diff(q[c]) > 12))
                    .count();
                *cost += different;
                if !fixed {
                    if different * 16 <= src.len() / 4 {
                        inliers += 1;
                    } else {
                        errors += 1;
                        *discrepancies += 1;
                    }
                }
            }
        }
        // A common widget on two unrelated pages must not justify a join.
        // A repeated card may align the same background, rules and icons
        // across two unrelated pages. Distrust mismatches distributed over
        // two or more interior strips, while allowing a local repaint or
        // scrollbar and a few anti-aliased edge pixels.
        let widespread = mismatch[..STRIPS - 1].iter().filter(|&&v| v >= 4).count() >= 2;
        let short = support.last - support.first < h / 8;
        let weak = short && mismatch[..STRIPS - 1].iter().any(|&v| v >= 4);
        if (support.votes < 8 || inliers < 8 || errors * 3 > inliers || widespread || weak)
            && !self.fractional(other, a, b, support)
        {
            return None;
        }
        // Cut where both sides agree over several consecutive rows. Prefer
        // the middle of the overlap in a tie to avoid pinned controls.
        let left = support.first - a;
        let right = support.last - a;
        let seam = (left + 3..right - 2).min_by_key(|&k| {
            (
                rows[k - 3..k + 3].iter().sum::<usize>(),
                k.abs_diff((left + right) / 2),
            )
        })?;
        // Recurring list templates may have many exact matches despite
        // different text. A mismatched moving block carries more weight
        // than a match. Its penalty scales with the measured error rate.
        let confidence =
            (support.votes as u64 * inliers as u64 / (inliers + errors * 5) as u64) as usize;
        Some((seam + b, confidence))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn viewport(w: usize, h: usize, pos: usize, bar: bool) -> Vec<u8> {
        let mut buf = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            let r = y + pos;
            for x in 0..w {
                let mut seed = ((r * w + x) as u32).wrapping_mul(0x9e3779b1);
                seed = (seed ^ (seed >> 16)).wrapping_mul(0x85ebca6b);
                let v = if y < 24 {
                    35
                } else if y >= h - 16 {
                    188
                } else if bar && x >= w - 5 {
                    if (y + h - pos % h) % h < 60 {
                        120
                    } else {
                        215
                    }
                } else if r % 78 >= 47 {
                    255
                } else {
                    ((seed >> 24) as u8).clamp(8, 244)
                };
                buf.extend_from_slice(&[v, v, v, 255]);
            }
        }
        buf
    }

    #[test]
    fn rapid_motion_fixed_bars_reverse_and_cancel() -> Result<()> {
        let (w, h) = (241, 300);
        let first = viewport(w, h, 0, false);
        let mut s = LiveStitch::take_frame(w, h, &mut first.clone())?;
        let mut last = 0;
        // Start in the exact path. Then a scrollbar appears, moves and
        // fades while the user corrects an overshoot.
        for (y, bar) in [
            (4, false),
            (16, false),
            (21, true),
            (0, true),
            (13, true),
            (229, true),
            (164, true),
            (321, false),
            (398, true),
        ] {
            let frame = viewport(w, h, y, bar);
            assert_eq!(s.track_frame(&frame)?, y as isize - last);
            assert_eq!(s.track_frame(&frame)?, 0);
            assert_eq!(s.height(), h + y);
            let expected = viewport(w, h + y, 0, false);
            for (a, b) in s
                .image
                .pixels
                .chunks_exact(w * 4)
                .zip(expected.chunks_exact(w * 4))
            {
                assert_eq!(a[..(w - 5) * 4], b[..(w - 5) * 4], "at {y}");
            }
            last = y as isize;
        }
        assert_eq!(s.cancel(), first);
        Ok(())
    }

    #[test]
    fn near_screen_jump_preserves_every_row_and_rejects_a_gap() -> Result<()> {
        let (w, h, dy) = (319, 360, 338);
        // Exclude pinned bars to isolate the 22-row overlap.
        let sheet = viewport(w, h * 4 + 40, 28, false);
        let page = |offset: usize, rows: usize| {
            &sheet[(24 + offset) * w * 4..(24 + offset + rows) * w * 4]
        };
        let mut s = LiveStitch::take_frame(w, h, &mut page(0, h).to_vec())?;
        assert_eq!(s.track_frame(page(dy, h))?, dy as isize);
        assert!(s.track_frame(page(dy + h + 17, h)).is_err());
        assert_eq!(s.height(), h + dy);
        assert_eq!(s.pixels(), page(0, h + dy));
        assert_eq!(s.track_frame(page(dy + 95, h))?, 95);
        assert_eq!(s.cancel(), page(0, h));
        Ok(())
    }

    #[test]
    fn registration_survives_repaint_and_keeps_both_sides_sharp() -> Result<()> {
        let (w, h) = (313, 220);
        let mut start = viewport(w, h, 0, false);
        let mut s = LiveStitch::take_frame(w, h, &mut start)?;
        let mut frame = viewport(w, h, 93, false);
        // Re-render every line with a small brightness difference.
        for p in frame.chunks_exact_mut(4) {
            for c in &mut p[..3] {
                *c = c.saturating_add(3);
            }
        }
        assert_eq!(s.track_frame(&frame)?, 93);
        let out = s.finish();
        assert_eq!(&out[..w * 4 * 30], &viewport(w, h, 0, false)[..w * 4 * 30]);
        assert_eq!(
            &out[out.len() - w * 4 * 90..],
            &frame[frame.len() - w * 4 * 90..]
        );
        Ok(())
    }

    #[test]
    fn unrelated_or_ambiguous_frames_do_not_replace_the_reference() -> Result<()> {
        let (w, h) = (180, 260);
        let mut first = viewport(w, h, 0, true);
        let mut s = LiveStitch::take_frame(w, h, &mut first)?;
        assert_eq!(s.track_frame(&viewport(w, h, 60, true))?, 60);
        assert!(s.track_frame(&viewport(w, h, 5000, true)).is_err());
        assert!(s.track_frame(&[]).is_err());
        assert!(s.track_frame(&vec![0; w * h * 4]).is_err());
        assert_eq!(s.height(), h + 60);
        assert_eq!(s.track_frame(&viewport(w, h, 128, true))?, 68);
        let rows = viewport(w, h, 0, false)[30 * w * 4..50 * w * 4].repeat(13);
        let mut s = LiveStitch::take_frame(w, h, &mut rows.clone())?;
        let mut shifted = rows.clone();
        shifted.rotate_left(w * 4 * 7);
        assert!(s.track_frame(&shifted).is_err());
        assert_eq!(s.finish(), rows);
        Ok(())
    }

    #[test]
    fn a_small_moving_badge_cannot_scroll_a_page() -> Result<()> {
        let (w, h) = (360, 300);
        let mut frame = viewport(w, h, 0, false);
        let mut s = LiveStitch::take_frame(w, h, &mut frame.clone())?;
        for y in 45..78 {
            frame.copy_within((y + 5) * w * 4..(y + 5) * w * 4 + 180, y * w * 4);
        }
        assert!(!matches!(s.track_frame(&frame), Ok(d) if d!=0));
        assert_eq!(s.height(), h);
        Ok(())
    }
}
