//! Coordinates are physical client pixels, right and bottom exclusive.
//! Only the mask is rasterized. This code never sees any desktop pixels.

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rect(pub i32, pub i32, pub i32, pub i32);
impl Rect {
    pub fn valid(self) -> bool {
        self.0 < self.2 && self.1 < self.3
    }
    fn inside(self, b: Self) -> Self {
        Self(
            self.0.max(b.0),
            self.1.max(b.1),
            self.2.min(b.2),
            self.3.min(b.3),
        )
    }
    fn grow(self, n: i32) -> Self {
        Self(self.0 - n, self.1 - n, self.2 + n, self.3 + n)
    }
    // Non-overlapping bands of self minus the intersection. In particular
    // the common interior of two successive selections is never overwritten.
    fn outside(self, b: Self, color: Ink, emit: &mut impl FnMut(Self, Ink)) {
        if !self.valid() {
            return;
        }
        let r = self.inside(b);
        if !r.valid() {
            return emit(self, color);
        }
        for part in [
            Self(self.0, self.1, self.2, r.1),
            Self(self.0, r.3, self.2, self.3),
            Self(self.0, r.1, r.0, r.3),
            Self(r.2, r.1, self.2, r.3),
        ] {
            if part.valid() {
                emit(part, color);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ink {
    Shade,
    Clear,
    Trim,
    Accent,
    Badge,
}

/// A tiny nearest-neighbor sample, always with a single exact center pixel.
pub const SAMPLE_W: i32 = 21;
pub const SAMPLE_H: i32 = 13;

pub fn hex_rgb(colorref: u32) -> String {
    format!(
        "#{:02X}{:02X}{:02X}",
        colorref & 255,
        colorref >> 8 & 255,
        colorref >> 16 & 255
    )
}

#[derive(Clone, Copy, Debug)]
pub struct Lens {
    pub bounds: Rect,
    pub cell: i32,
    pub line: i32,
    pub pad: i32,
}

impl Lens {
    // All positions are client pixels. Keep the lens on the cursor's monitor
    // and out of the captured pixels. A full screen drag gets no floating HUD.
    pub fn place(monitor: Rect, hole: Rect, (x, y): (i32, i32), dpi: u32) -> Option<Self> {
        let px = |n| (n * dpi.clamp(96, 480) as i32 + 48) / 96;
        let (cell, line, pad, gap) = (px(7), px(19), px(5), px(22));
        let w = SAMPLE_W * cell + pad * 2;
        let h = SAMPLE_H * cell + line * 3 + pad * 3;
        if monitor.2 - monitor.0 < w || monitor.3 - monitor.1 < h {
            return None;
        }
        for (left, top) in [
            (x + gap, y + gap),
            (x - w - gap, y + gap),
            (x + gap, y - h - gap),
            (x - w - gap, y - h - gap),
        ] {
            let left = left.clamp(monitor.0, monitor.2 - w);
            let top = top.clamp(monitor.1, monitor.3 - h);
            let bounds = Rect(left, top, left + w, top + h);
            if (!hole.valid() || !bounds.inside(hole.grow(px(8))).valid())
                && !bounds
                    .inside(Rect(x - gap + 1, y - gap + 1, x + gap - 1, y + gap - 1))
                    .valid()
            {
                return Some(Self {
                    bounds,
                    cell,
                    line,
                    pad,
                });
            }
        }
        None
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Frame {
    view: Rect,
    pub hole: Rect,
    pub badge: Option<Rect>,
    edge: i32,
}
impl Frame {
    /// A missing selection shows the initial instruction. A zero-area one
    /// just hides the instruction, e.g. at mouse down or a direction change.
    pub fn new(
        width: i32,
        height: i32,
        selection: Option<Rect>,
        cursor: (i32, i32),
        dpi: u32,
    ) -> Self {
        let view = Rect(0, 0, width, height);
        let px = |n| (n * dpi.clamp(96, 480) as i32 + 48) / 96;
        let mut hole = selection.unwrap_or_default().inside(view);
        if !hole.valid() {
            hole = Rect::default()
        }
        let (edge, gap, h) = (px(4), px(10), px(26));
        let w = px(if selection.is_some() { 140 } else { 204 });
        let badge = if view.2 < w || view.3 < h {
            None
        } else if selection.is_none() {
            let x = (cursor.0 + px(16)).clamp(0, width - w);
            let y = (cursor.1 + px(16)).clamp(0, height - h);
            Some(Rect(x, y, x + w, y + h))
        } else if hole.valid() {
            // Never place a badge over a selected pixel, even on a tight screen.
            let x = hole.0.min(width - w);
            let y = hole.1.min(height - h);
            [
                (x, hole.1 - gap - h),
                (x, hole.3 + gap),
                (hole.2 + gap, y),
                (hole.0 - gap - w, y),
            ]
            .into_iter()
            .map(|(x, y)| Rect(x, y, x + w, y + h))
            .find(|r| r.inside(view) == *r)
        } else {
            None
        };
        Self {
            view,
            hole,
            badge,
            edge,
        }
    }
    fn rim(self) -> Rect {
        if self.hole.valid() {
            self.hole.grow(self.edge + 1).inside(self.view)
        } else {
            self.hole
        }
    }
    fn handles(self, mut paint: impl FnMut(Rect)) {
        let Rect(l, t, r, b) = self.hole;
        if !self.hole.valid() {
            return;
        }
        let size = self.edge * 2;
        let (mx, my) = ((l + r - size) / 2, (t + b - size) / 2);
        for (x, y) in [
            (l - size, t - size),
            (mx, t - size),
            (r, t - size),
            (l - size, my),
            (r, my),
            (l - size, b),
            (mx, b),
            (r, b),
        ] {
            let rect = Rect(x, y, x + size, y + size).inside(self.view);
            if rect.valid() {
                paint(rect)
            }
        }
    }
    pub fn draw(self, old: Option<Self>, mut emit: impl FnMut(Rect, Ink)) {
        // Moving the lens within a stable proposal used to touch all four
        // edges and submit a near-fullscreen dirty rectangle to the compositor.
        // Only rebuild pixels formerly under the badge. Clip the entire stack
        // so even a badge spanning the rim or a corner leaves no residue.
        if let Some(last) = old
            .filter(|last| (last.view, last.hole, last.edge) == (self.view, self.hole, self.edge))
        {
            if let Some(cover) = last.badge {
                Self {
                    badge: None,
                    ..self
                }
                .paint(None, |r, ink| {
                    let part = r.inside(cover);
                    if part.valid() {
                        emit(part, ink);
                    }
                });
            }
            if let Some(r) = self.badge {
                emit(r, Ink::Badge);
            }
            return;
        }
        self.paint(old, emit)
    }
    fn paint(self, old: Option<Self>, mut emit: impl FnMut(Rect, Ink)) {
        let rim = self.rim();
        if let Some(last) = old.filter(|p| p.view == self.view) {
            if let Some(r) = last.badge {
                emit(r, Ink::Shade);
                let clear = r.inside(self.hole);
                if clear.valid() {
                    emit(clear, Ink::Clear)
                }
            }
            last.rim().outside(last.hole, Ink::Shade, &mut emit);
            last.handles(|r| emit(r, Ink::Shade));
            last.hole.outside(self.hole, Ink::Shade, &mut emit);
            self.hole.outside(last.hole, Ink::Clear, &mut emit);
        } else {
            self.view.outside(rim, Ink::Shade, &mut emit);
            if self.hole.valid() {
                emit(self.hole, Ink::Clear);
            }
        }
        if self.hole.valid() {
            let stroke = self.hole.grow(self.edge).inside(self.view);
            rim.outside(stroke, Ink::Trim, &mut emit);
            stroke.outside(self.hole, Ink::Accent, &mut emit);
            self.handles(|r| {
                emit(r, Ink::Trim);
                let inner = r.grow(-(self.edge / 3).max(1));
                if inner.valid() {
                    emit(inner, Ink::Accent);
                }
            });
        }
        if let Some(r) = self.badge {
            emit(r, Ink::Badge)
        }
    }
}

/// Convert Win32 COLORREF to a premultiplied, top-down BGRA DIB word.
pub fn bgra(color: u32, alpha: u8) -> u32 {
    let a = u32::from(alpha);
    let channel = |c: u32| ((c & 255) * a + 127) / 255;
    a << 24 | channel(color) << 16 | channel(color >> 8) << 8 | channel(color >> 16)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hovering_a_large_proposal_restores_only_the_old_lens_footprint() {
        let mut old = Frame::new(3840, 2160, Some(Rect(180, 100, 3600, 1960)), (0, 0), 144);
        let cover = Rect(111, 70, 350, 314);
        old.badge = Some(cover);
        let mut new = old;
        new.badge = Some(Rect(125, 73, 364, 317));
        let mut touched = 0;
        let mut saw = [false; 5];
        new.draw(Some(old), |r, ink| {
            assert!(r.inside(cover) == r || Some(r) == new.badge);
            touched += (r.2 - r.0) * (r.3 - r.1);
            saw[ink as usize] = true;
        });
        assert!(saw.iter().all(|&seen| seen));
        assert!(touched < 130_000);
        new.badge = None;
        new.draw(Some(new), |_, _| panic!("no changes"));
    }
    #[test]
    fn hover_lens_clears_without_ghosting_over_large_panel() {
        let mut old = Frame::new(1000, 780, Some(Rect(0, 0, 1000, 780)), (30, 30), 120);
        old.badge = Some(Rect(55, 55, 255, 255));
        let mut new = old;
        new.badge = Some(Rect(440, 325, 640, 525));
        let mut pixel = Ink::Badge;
        new.draw(Some(old), |r, c| {
            if r.0 <= 70 && r.1 <= 70 && r.2 > 70 && r.3 > 70 {
                pixel = c
            }
        });
        assert_eq!(pixel, Ink::Clear);
    }
    #[test]
    fn moving_edges_leave_the_intersection_unchanged() {
        let (w, h) = (511, 271);
        for dpi in [96, 120, 144, 192, 288, 480] {
            let mut screen = vec![Ink::Clear; w * h];
            let mut prev: Option<Frame> = None;
            for r in [
                None,
                Some(Rect(15, 45, 15, 45)),
                Some(Rect(15, 45, 450, 259)),
                Some(Rect(15, 45, 451, 260)),
                Some(Rect(15, 45, 470, 97)),
                Some(Rect(0, -20, 15, 45)),
                Some(Rect(13, 40, 94, 268)),
                Some(Rect(451, 50, 530, 300)),
                Some(Rect(0, 0, 511, 271)),
                None,
            ] {
                let current = Frame::new(w as i32, h as i32, r, (490, 252), dpi);
                let shared = current.hole.inside(prev.unwrap_or(current).hole);
                let put = |data: &mut [Ink], r: Rect, v: Ink| {
                    assert!(r.valid() && r.inside(current.view) == r);
                    for y in r.1 as usize..r.3 as usize {
                        data[y * w + r.0 as usize..y * w + r.2 as usize].fill(v);
                    }
                };
                current.draw(prev, |part, ink| {
                    assert!(prev.is_none() || !shared.inside(part).valid());
                    put(&mut screen, part, ink)
                });
                let mut reference = vec![Ink::Trim; w * h];
                current.draw(None, |part, ink| put(&mut reference, part, ink));
                assert!(screen == reference);
                let p = current.hole;
                let inner = ((p.2 - p.0) * (p.3 - p.1)) as usize;
                assert_eq!(screen.iter().filter(|&&v| v == Ink::Clear).count(), inner);
                current.draw(None, |part, ink| {
                    if ink != Ink::Clear {
                        assert!(!part.inside(p).valid());
                    }
                });
                prev = Some(current);
            }
        }
    }
    #[test]
    fn four_k_drag_only_updates_the_changed_bands() {
        let make = |x| Frame::new(3840, 2160, Some(Rect(100, 100, x, 1900)), (0, 0), 144);
        let old = make(3100);
        let frame = make(3104);
        let mut touched = 0;
        let mut revealed = 0;
        frame.draw(Some(old), |p, ink| {
            let n = (p.2 - p.0) * (p.3 - p.1);
            touched += n;
            if ink == Ink::Clear {
                revealed += n
            }
        });
        assert_eq!(revealed, 4 * 1800);
        // Count CPU writes only. Compositor transfers are platform-dependent.
        assert!(touched < 3840 * 2160 / 40);
    }
    #[test]
    fn opaque_frame_transparent_center_and_tinted_outside() {
        assert_eq!(bgra(0x1234ab, 0), 0);
        assert_eq!(bgra(0x1234ab, 255), 0xffab3412);
        assert_eq!(bgra(0x00ff80, 90), 0x5a2d5a00);
        let frame = Frame::new(1920, 1080, Some(Rect(180, 90, 600, 600)), (0, 0), 192);
        assert_eq!(frame.rim(), Rect(171, 81, 609, 609));
    }
    #[test]
    fn lens_and_handles_leave_selected_pixels_untouched() {
        assert_eq!(hex_rgb(0x91cf08), "#08CF91");
        assert_eq!(hex_rgb(0x000001), "#010000");
        let monitor = Rect(1920, 300, 4480, 1740);
        let hole = Rect(2060, 520, 3400, 1140);
        let frame = Frame::new(4480, 1740, Some(hole), (3400, 1140), 144);
        let mut count = 0;
        frame.handles(|h| {
            assert!(!h.inside(hole).valid());
            count += 1
        });
        assert_eq!(count, 8);
        for dpi in [96, 120, 144, 192, 288] {
            for pt in [(1920, 300), (4479, 1739), (3400, 1140)] {
                let no_hole = Rect::default();
                let r = Lens::place(monitor, no_hole, pt, dpi).unwrap().bounds;
                assert_eq!(r.inside(monitor), r);
            }
            let lens = Lens::place(monitor, hole, (3400, 1140), dpi).unwrap();
            assert!(!lens.bounds.inside(hole).valid());
            assert!(Lens::place(monitor, monitor, (1920, 300), dpi).is_none());
        }
    }
    #[test]
    fn lens_clamps_to_each_monitor_corner_or_yields_to_the_selection() {
        let monitor = Rect(0, 0, 3840, 2160);
        for dpi in [96, 120, 144, 168, 192, 240, 288, 384, 480] {
            for (x, y) in [(0, 0), (3839, 0), (0, 2159), (3839, 2159), (1920, 1080)] {
                let lens = Lens::place(monitor, Rect::default(), (x, y), dpi).unwrap();
                assert_eq!(lens.bounds.inside(monitor), lens.bounds);
                assert!(!lens
                    .bounds
                    .inside(Rect(x - 10, y - 6, x + 11, y + 7))
                    .valid());
                assert_eq!(
                    lens.bounds.2 - lens.bounds.0,
                    SAMPLE_W * lens.cell + 2 * lens.pad
                );
            }
        }
        assert!(Lens::place(Rect(0, 0, 120, 120), Rect::default(), (10, 10), 96).is_none());
    }
}
