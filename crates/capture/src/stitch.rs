//! Vertical, downward-only scroll capture. Each new viewport must
//! overlap the preceding one. Match **rows**, never resample the source.
//! Compare whole rows by reference so even narrow, changing columns count.
mod tracking;
pub use tracking::LiveStitch;

use anyhow::{bail, ensure, Result};

use crate::{scrollable, valid_dimensions, MAX_HEIGHT, MAX_PIXELS};
const LIMIT: &str = "长图已达到尺寸上限，请先完成当前截图，再分段截取。";
const UNCERTAIN: &str =
    "重叠内容不足或页面有变化。请向上回滚一些，避开滚动条和动画，待页面停稳再试。";
const REPEAT: &str = "重叠区域空白或重复，无法可靠定位。请保留更多不同的文字或图案。";

pub struct Stitch {
    stride: usize,
    rows: usize,
    pixels: Vec<u8>,
    // Keep one copy of each fixed band. Proven rows are locked. The
    // adjacent margin can only be promoted if every frame, including the
    // original, agreed on it byte for byte at the same screen coordinates.
    bands: (usize, usize),
    possible: (usize, usize),
}

impl Stitch {
    pub fn new(w: usize, h: usize, mut bgra: Vec<u8>) -> Result<Self> {
        Self::take_frame(w, h, &mut bgra)
    }

    /// Borrow the source only until validation succeeds. On success the pixels
    /// move into this session. An invalid input remains with the caller.
    pub fn take_frame(w: usize, h: usize, bgra: &mut Vec<u8>) -> Result<Self> {
        ensure!(valid_dimensions(w, h), "截图范围太大或为空，请缩小范围。");
        ensure!(bgra.len() == w * h * 4, "截图数据不完整，请重新框选。");
        Ok(Self {
            stride: w * 4,
            rows: h,
            pixels: std::mem::take(bgra),
            bands: (0, 0),
            possible: (h, h),
        })
    }

    #[cfg(test)]
    pub fn bytes(&self) -> &[u8] {
        &self.pixels
    }

    pub fn height(&self) -> usize {
        self.pixels.len() / self.stride
    }

    pub fn finish(self) -> Vec<u8> {
        self.pixels
    }

    /// Recover the original viewport without keeping a second frame in memory.
    /// Only the footer may move on append. Its pixels are verified unchanged
    /// before every commit, even when the movement is smaller than the footer.
    pub fn cancel(mut self) -> Vec<u8> {
        let original = self.rows * self.stride;
        let footer = self.bands.1 * self.stride;
        if footer > 0 {
            let end = self.pixels.len();
            self.pixels
                .copy_within(end - footer..end, original - footer);
        }
        self.pixels.truncate(original);
        if self.pixels.capacity() > original * 2 {
            self.pixels.shrink_to_fit();
        }
        self.pixels
    }

    pub fn append(&mut self, next: Vec<u8>) -> Result<usize> {
        self.append_frame(&next)
    }

    /// The native capture surface stays alive through the match. Copy only
    /// the newly exposed rows, without owning a duplicate viewport.
    pub fn append_frame(&mut self, next: &[u8]) -> Result<usize> {
        let (s, h) = (self.stride, self.rows);
        ensure!(next.len() == h * s, "截图尺寸变化，请重新框选。");
        ensure!(scrollable(s / 4, h), "请框选至少 64 × 96 像素的滚动区域。");
        let end = self.pixels.len();
        let prev = &self.pixels[end - h * s..];
        let (mut top, mut bottom) = self.bands;
        ensure!(
            self.pixels[..top * s] == next[..top * s]
                && prev[(h - bottom) * s..] == next[(h - bottom) * s..],
            "固定栏发生变化，请恢复页面或重新框选正文。"
        );
        if prev[top * s..(h - bottom) * s] == next[top * s..(h - bottom) * s] {
            return Ok(0);
        }

        let a: Vec<_> = prev.chunks_exact(s).collect();
        let b: Vec<_> = next.chunks_exact(s).collect();
        // A white margin can align with blank document rows on one frame
        // and stop aligning later. The maximum possible band widths only
        // shrink, so a moving section can never later become a fixed band.
        let mut possible = self.possible;
        let mut start = top;
        while start < possible.0.min(h - bottom) && a[start] == b[start] {
            start += 1;
        }
        possible.0 = start;
        let mut stop = bottom;
        while stop < possible.1.min(h - start) && a[h - stop - 1] == b[h - stop - 1] {
            stop += 1;
        }
        possible.1 = stop;
        let mut delta = displacement(&a[top..h - bottom], &b[top..h - bottom])?;
        if delta.is_none() && possible != self.bands {
            (top, bottom) = possible;
            ensure!(top + bottom <= h / 2, "固定区域过大，请缩小至滚动正文。");
            delta = displacement(&a[top..h - bottom], &b[top..h - bottom])?;
            if let Some(d) = delta {
                // Use the smallest fixed bands justified by the shifted
                // match, without reopening previously verified bands.
                while top > self.bands.0 && a[top - 1 + d] == b[top - 1] {
                    top -= 1;
                }
                while bottom > self.bands.1 && a[h - bottom] == b[h - bottom - d] {
                    bottom -= 1;
                }
            }
        }
        let Some(d) = delta else { bail!(UNCERTAIN) };
        // KMP compares every byte in matching rows. The promoted margin
        // check above does the same, so no second full-frame pass is needed.
        let stop = h - bottom;
        // Commit only after all checks, including the allocation. A rejected
        // frame never advances the reference for the next attempt.
        let size = end + d * s;
        self.reserve(size)?;
        self.pixels.truncate(end - bottom * s);
        self.pixels.extend_from_slice(&next[(stop - d) * s..]);
        self.bands = (top, bottom);
        self.possible = possible;
        Ok(d)
    }

    fn reserve(&mut self, size: usize) -> Result<()> {
        let (s, end) = (self.stride, self.pixels.len());
        ensure!(size <= MAX_PIXELS * 4 && size / s <= MAX_HEIGHT, LIMIT);
        if size > self.pixels.capacity() {
            let target = (end + end / 2)
                .max(size)
                .min(MAX_PIXELS * 4)
                .min(MAX_HEIGHT * s);
            self.pixels
                .try_reserve_exact(target - end)
                .map_err(|_| anyhow::anyhow!("内存不足，请先完成当前截图。"))?;
        }
        Ok(())
    }
}

// KMP: find the longest suffix of a matching a prefix of b, and the next
// shorter match. Even a page of repeated rows takes linear time.
fn overlaps(a: &[&[u8]], b: &[&[u8]]) -> (usize, usize) {
    let mut fail = vec![0; b.len()];
    let step = |mut j: usize, x: &[u8], fail: &[usize]| loop {
        if b[j] == x {
            return j + 1;
        }
        if j == 0 {
            return 0;
        }
        j = fail[j - 1];
    };
    for i in 1..b.len() {
        fail[i] = step(fail[i - 1], b[i], &fail);
    }
    let n = a.iter().fold(0, |j, &x| step(j, x, &fail));
    (n, if n == 0 { 0 } else { fail[n - 1] })
}

fn displacement(old: &[&[u8]], next: &[&[u8]]) -> Result<Option<usize>> {
    let min = old.len().div_ceil(3).max(32);
    let (n, shorter) = overlaps(old, next);
    if n < min {
        return Ok(None);
    }
    ensure!(
        n < old.len() && shorter < min && overlaps(next, old).0 < min,
        REPEAT
    );
    // A run of white rows, alternating rules or a tiny blinking caret isn't
    // trustworthy evidence. Require varied rows that changed position.
    let mut witnesses = [&[][..]; 6];
    let (mut count, mut first) = (0, 0);
    for i in 0..n {
        if old[i] == next[i] {
            continue;
        }
        if count == 0 {
            first = i
        }
        if count < witnesses.len() && !witnesses[..count].contains(&next[i]) {
            witnesses[count] = next[i];
            count += 1;
        }
        if count == witnesses.len() && i - first >= (n / 6).min(24) {
            return Ok(Some(old.len() - n));
        }
    }
    bail!(REPEAT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: usize, h: usize, y: usize) -> Vec<u8> {
        let mut buf = Vec::with_capacity(w * h * 4);
        for r in y..y + h {
            for x in 0..w {
                buf.extend_from_slice(&[x as u8, r as u8, (r >> 8) as u8, 255]);
            }
        }
        buf
    }

    #[test]
    fn reused_surface_never_aliases_output() -> Result<()> {
        let mut s = Stitch::new(220, 180, frame(220, 180, 0))?;
        let mut viewport = frame(220, 180, 75);
        assert_eq!(s.append_frame(&viewport)?, 75);
        viewport.fill(0);
        assert!(s.append_frame(&viewport).is_err());
        assert_eq!(s.finish(), frame(220, 255, 0));
        Ok(())
    }

    #[test]
    fn several_steps_unchanged_and_upward_rejected() -> Result<()> {
        let mut s = Stitch::new(193, 150, frame(193, 150, 0))?;
        for (pos, delta) in [(8, 8), (102, 94), (155, 53), (255, 100)] {
            assert_eq!(s.append(frame(193, 150, pos))?, delta);
            assert_eq!(s.append(frame(193, 150, pos))?, 0);
            assert_eq!(s.height(), 150 + pos);
            assert!(s.append(frame(193, 150, pos - 3)).is_err());
            assert_eq!(s.bytes(), frame(193, 150 + pos, 0));
        }
        Ok(())
    }

    #[test]
    fn pinned_bands_stay_single_and_changes_are_rejected() -> Result<()> {
        let page = |y: usize, h: usize| {
            let mut v = vec![38u8; 12 * 120 * 4];
            v.extend(frame(120, h - 32, y));
            v.extend(vec![64u8; 20 * 120 * 4]);
            v
        };
        let mut s = Stitch::new(120, 180, page(0, 180))?;
        assert_eq!(s.append(page(50, 180))?, 50);
        assert_eq!(s.append(page(50, 180))?, 0);
        let mut changed = page(110, 180);
        changed[5] = 61;
        assert!(s.append(changed).is_err());
        assert_eq!(s.append(page(110, 180))?, 60);
        assert_eq!(s.finish(), page(0, 290));
        Ok(())
    }

    #[test]
    fn cancels_without_retaining_a_full_backup() -> Result<()> {
        let mut frame0 = frame(121, 200, 0);
        let original = frame0.clone();
        let ptr = frame0.as_ptr();
        assert!(Stitch::take_frame(121, 201, &mut frame0).is_err());
        assert_eq!(frame0, original);
        let mut session = Stitch::take_frame(121, 200, &mut frame0)?;
        assert!(frame0.is_empty());
        assert_eq!(session.bytes().as_ptr(), ptr);
        for y in [60, 120, 180, 240] {
            session.append(frame(121, 200, y))?;
        }
        assert_eq!(session.cancel(), original);

        let page = |y| {
            let mut v = vec![3; 12 * 121 * 4];
            v.extend(frame(121, 168, y));
            v.extend(vec![77; 20 * 121 * 4]);
            v
        };
        for steps in [0, 1, 20] {
            let mut s = Stitch::new(121, 200, page(0))?;
            for i in 1..=steps {
                assert_eq!(s.append(page(i * 12))?, 12);
            }
            assert!(s.append(frame(121, 200, 0)).is_err());
            assert_eq!(s.cancel(), page(0));
        }
        Ok(())
    }

    #[test]
    fn no_guess_for_periodic_pages_or_empty_overlap() -> Result<()> {
        let pattern = frame(96, 20, 0).repeat(9);
        let mut shifted = pattern.clone();
        shifted.rotate_left(96 * 4 * 8);
        let mut s = Stitch::new(96, 180, pattern.clone())?;
        assert!(s.append(shifted).is_err());
        assert_eq!(s.bytes(), pattern);
        let blank = vec![255; 96 * 4 * 80];
        let mut s = Stitch::new(96, 160, [frame(96, 80, 0), blank.clone()].concat())?;
        assert!(s.append([blank, frame(96, 80, 100)].concat()).is_err());
        assert_eq!(s.height(), 160);
        Ok(())
    }

    #[test]
    fn mismatched_pixels_between_samples_and_low_overlap_do_not_commit() -> Result<()> {
        let mut s = Stitch::new(640, 180, frame(640, 180, 0))?;
        let mut changed = frame(640, 180, 65);
        changed[(640 * 40 + 3) * 4] ^= 1;
        assert!(s.append(changed).is_err());
        assert!(s.append(frame(640, 180, 122)).is_err());
        assert!(s.append(frame(640, 180, 1000)).is_err());
        assert!(s.append(Vec::new()).is_err());
        assert_eq!(s.append(frame(640, 180, 65))?, 65);
        assert_eq!(s.finish(), frame(640, 245, 0));
        Ok(())
    }

    #[test]
    fn a_single_narrow_index_distinguishes_repeated_rows() -> Result<()> {
        // The old 96-column signature missed the changing 1px-wide column.
        let (w, h) = (640, 240);
        let list = |y: usize, n: usize| {
            let mut buf = vec![255; n * w * 4];
            for i in 0..n {
                if (i + y) % 20 == 0 {
                    buf[i * w * 4..(i + 1) * w * 4].fill(77);
                } else {
                    buf[(i * w + 3) * 4..(i * w + 3) * 4 + 2]
                        .copy_from_slice(&((y + i) as u16).to_le_bytes());
                }
            }
            buf
        };
        let mut s = Stitch::new(w, h, list(0, h))?;
        for y in [19, 20, 21, 101, 181, 224, 225] {
            let before = s.height();
            assert_eq!(s.append(list(y, h))?, h + y - before);
        }
        assert_eq!(s.finish(), list(0, h + 225));
        Ok(())
    }

    #[test]
    fn blank_edges_of_sticky_bars_are_verified_across_steps() -> Result<()> {
        let (w, h) = (96, 260);
        let mut body = frame(w, 450, 0);
        // White breathing room at the bottom of a sticky header and the
        // top of a fixed footer happens to match two lines of moving text.
        let stride = w * 4;
        let (top, bottom) = (26, 13);
        body[37 * stride..44 * stride].fill(255);
        let cut = h - top - bottom - 44;
        body[cut * stride..(cut + 6) * stride].fill(255);
        let page = |y: usize, n: usize| {
            [
                vec![45; 19 * stride],
                vec![255; 7 * stride],
                body[y * stride..(y + n - top - bottom) * stride].to_vec(),
                vec![255; 6 * stride],
                vec![92; 7 * stride],
            ]
            .concat()
        };
        for cancel in [true, false] {
            let mut s = Stitch::new(w, h, page(0, h))?;
            for y in [44, 111, 150, 161] {
                let expected = y + h - s.height();
                assert_eq!(s.append(page(y, h))?, expected);
                assert_eq!(s.bytes(), page(0, h + y));
            }
            if cancel {
                assert_eq!(s.cancel(), page(0, h));
            }
        }
        Ok(())
    }

    #[test]
    fn ambiguous_repeat_with_pinned_edges_cannot_advance() -> Result<()> {
        let stride = 96 * 4;
        let pattern = frame(96, 20, 0).repeat(9);
        let page = |y: usize| {
            [
                vec![98; stride * 20],
                pattern[y * stride..(y + 140) * stride].to_vec(),
                vec![37; stride * 20],
            ]
            .concat()
        };
        let mut s = Stitch::new(96, 180, page(0))?;
        for y in [1, 4, 19, 22] {
            assert!(s.append(page(y)).is_err());
        }
        assert_eq!(s.height(), 180);
        assert_eq!(s.cancel(), page(0));
        Ok(())
    }

    #[test]
    fn dimension_limits_do_not_corrupt_the_last_frame() -> Result<()> {
        assert!(Stitch::new(0, 100, vec![]).is_err());
        assert!(Stitch::new(usize::MAX, 200, vec![]).is_err());
        assert!(Stitch::new(8192, 16000, vec![]).is_err());
        assert!(Stitch::new(10, 10, vec![]).is_err());
        let mut small = Stitch::new(63, 96, frame(63, 96, 0))?;
        assert!(small.append(frame(63, 96, 24)).is_err());
        let mut full = Stitch::new(64, 16000, frame(64, 16000, 0))?;
        assert!(full.append(frame(64, 16000, 32)).is_err());
        assert_eq!(full.bytes(), frame(64, 16000, 0));
        Ok(())
    }
}
