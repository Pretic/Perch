//! Resolve visual contours inside the topmost native hit. All geometry is
//! in physical screen coordinates; no window IDs or pixels survive this step.
use super::{similar, Rect};

fn inside(r: Rect, (x, y): (i32, i32)) -> bool {
    r.0 <= x && x < r.2 && r.1 <= y && y < r.3
}
fn area(r: &Rect) -> u64 {
    u64::from(r.2.abs_diff(r.0)) * u64::from(r.3.abs_diff(r.1))
}
fn usable(r: Rect) -> bool {
    let w = r.2.saturating_sub(r.0);
    let h = r.3.saturating_sub(r.1);
    w >= 52 && h >= 26 && crate::valid_dimensions(w as usize, h as usize)
}
fn clip(p: Rect, frame: Rect) -> Rect {
    Rect(
        p.0.max(frame.0),
        p.1.max(frame.1),
        p.2.min(frame.2),
        p.3.min(frame.3),
    )
}

/// Prefer a complete floating panel over any single result, input box or
/// footer inside it. A maximized editor and a large document retain their
/// small, individually useful targets. Use the display that owns the window,
/// not the display on which the screenshot shortcut happened to be pressed.
fn compact(frame: Rect, monitor: Rect, dpi: u32) -> bool {
    let logical = |n: u32| u64::from(n) * u64::from(dpi.clamp(96, 480)) / 96;
    monitor.valid()
        && area(&frame).saturating_mul(10) <= area(&monitor).saturating_mul(6)
        && u64::from(frame.0.abs_diff(frame.2)) <= logical(960)
        && u64::from(frame.1.abs_diff(frame.3)) <= logical(640)
}

/// Candidate sets are precomputed once per capture. Pointer movement only
/// tests existing geometry, without allocating, sorting or resampling.
#[derive(Default)]
pub struct Targets {
    windows: Vec<(Rect, Vec<Rect>)>,
    panels: Vec<Rect>,
}
impl Targets {
    pub fn new(mut panels: Vec<Rect>) -> Self {
        panels.retain(|p| usable(*p));
        panels.sort_by_key(area);
        Self {
            windows: Vec::new(),
            panels,
        }
    }

    /// Add frames in front-to-back order. A missing monitor means the host
    /// is maximized or monitor bounds are unknown, so don't infer a popup.
    pub fn window(
        &mut self,
        frame: Rect,
        children: impl IntoIterator<Item = Rect>,
        monitor: Option<Rect>,
        dpi: u32,
        palette: bool,
    ) {
        if !frame.valid() {
            return;
        }
        let mut members = Vec::new();
        let tolerance = (4 * dpi.clamp(96, 288) + 48) / 96;
        let mut add = |r| {
            if usable(r) && !members.iter().any(|&q| similar(q, r, tolerance)) {
                members.push(r);
            }
        };
        // Authoritative native bounds win against nearly identical contours.
        add(frame);
        for c in children {
            add(clip(c, frame));
        }
        let whole = palette || monitor.is_some_and(|m| compact(frame, m, dpi));
        for &p in &self.panels {
            let clipped = clip(p, frame);
            // Allow for resampling error, never propose pixels outside the
            // window or grab the edge of a different window behind it.
            if !similar(clipped, p, 3) {
                continue;
            }
            // A continuous native border plus several row dividers creates
            // every possible combination of rows, not just real controls.
            // Keep the frame and the narrower, independently bounded row.
            // Don't infer this for large documents or native child handles.
            if whole
                && p.0.abs_diff(frame.0) <= tolerance
                && p.2.abs_diff(frame.2) <= tolerance
                && self.panels.iter().any(|&q| {
                    let same_end = p.1.abs_diff(q.1) <= tolerance || p.3.abs_diff(q.3) <= tolerance;
                    same_end
                        && q.3 - q.1 + (tolerance as i32) < p.3 - p.1
                        && (q.2 - q.0) * 10 >= (p.2 - p.0) * 9
                        && similar(clip(q, p), q, tolerance)
                })
            {
                continue;
            }
            add(clipped);
        }
        members.sort_by_key(|r| (whole && *r != frame, area(r)));
        self.windows.push((frame, members));
    }

    pub fn choices(&self, pt: (i32, i32)) -> impl Iterator<Item = Rect> + '_ {
        let options = self
            .windows
            .iter()
            .find(|(r, _)| inside(*r, pt))
            .map_or(&self.panels, |(_, items)| items);
        options.iter().copied().filter(move |&r| inside(r, pt))
    }
}

/// Pin a wheel choice by rectangle, not list index. Entering a nested label
/// must not silently replace an explicitly chosen panel. Partial detents from
/// a touchpad accumulate only while the same target is under the pointer.
#[derive(Default, Clone, Copy)]
pub struct Wheel {
    selected: Option<Rect>,
    remainder: i32,
}
impl Wheel {
    pub fn current(&self, targets: &Targets, pt: (i32, i32)) -> Option<Rect> {
        let mut options = targets.choices(pt);
        let first = options.next()?;
        if let Some(r) = self.selected {
            if first != r && options.any(|p| p == r) {
                return Some(r);
            }
        }
        Some(first)
    }
    pub fn moved(&mut self, targets: &Targets, from: (i32, i32), to: (i32, i32)) {
        if self
            .selected
            .is_some_and(|r| !targets.choices(to).any(|p| p == r))
        {
            *self = Self::default();
        } else if self.remainder != 0 && self.current(targets, from) != self.current(targets, to) {
            self.remainder = 0;
        }
    }
    pub fn turn(&mut self, targets: &Targets, pt: (i32, i32), delta: i16) -> bool {
        self.remainder += i32::from(delta);
        let steps = self.remainder / 120;
        self.remainder %= 120;
        if steps == 0 {
            return false;
        }
        let options: Vec<_> = targets.choices(pt).collect();
        if options.len() < 2 {
            return false;
        }
        let current = options
            .iter()
            .position(|r| Some(*r) == self.selected)
            .unwrap_or(0);
        let next = (current as i32 + steps).rem_euclid(options.len() as i32) as usize;
        self.selected = Some(options[next]);
        next != current
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_rows_are_one_default_pick_at_every_scale() {
        // A full-width header, two result rows and a footer. These shapes can
        // appear as native children, detected panels, or both at the same time.
        for dpi in [96, 120, 144, 168, 192, 240, 288] {
            let px = |n: i32| n * dpi / 96;
            let screen = Rect(-px(1920), -px(100), 0, px(980));
            let frame = Rect(-px(1010), -px(40), -px(330), px(200));
            let mut parts = Vec::new();
            for (a, b) in [(0, 88), (89, 141), (143, 194), (196, 240)] {
                parts.push(Rect(
                    frame.0 + px(4),
                    frame.1 + px(a),
                    frame.2 - px(4),
                    frame.1 + px(b),
                ));
            }
            for palette in [false, true] {
                let mut targets = Targets::new(parts.clone());
                targets.window(
                    frame,
                    parts.iter().copied(),
                    Some(screen),
                    dpi as u32,
                    palette,
                );
                for row in &parts {
                    let pt = ((row.0 + row.2) / 2, (row.1 + row.3) / 2);
                    assert_eq!(targets.choices(pt).collect::<Vec<_>>(), [frame, *row]);
                }
                for y in frame.1..frame.3 {
                    for x in (frame.0..frame.2).step_by(7) {
                        assert_eq!(targets.choices((x, y)).next(), Some(frame));
                    }
                }
                assert!(targets.choices((frame.2, frame.1)).next().is_none());
            }
        }
    }

    #[test]
    fn palette_dividers_do_not_offer_every_permutation_of_rows() {
        let root = Rect(10, 10, 710, 250);
        let first = Rect(20, 90, 700, 150);
        let second = Rect(20, 150, 700, 210);
        let combined = Rect(11, 90, 709, 210);
        let mut targets = Targets::new(vec![first, second, combined]);
        targets.window(root, [], None, 120, true);
        assert_eq!(
            targets.choices((100, 110)).collect::<Vec<_>>(),
            [root, first]
        );
        assert_eq!(
            targets.choices((100, 170)).collect::<Vec<_>>(),
            [root, second]
        );
        // Explicit native containers still have a reason to exist.
        let mut native = Targets::new(vec![first, second, combined]);
        native.window(root, [combined], None, 120, true);
        assert_eq!(
            native.choices((100, 110)).collect::<Vec<_>>(),
            [root, first, combined]
        );
    }

    #[test]
    fn large_canvas_and_overlapping_windows_keep_native_boundaries() {
        let screen = Rect(0, 0, 1920, 1080);
        let card = Rect(10, 110, 1700, 470);
        let covered = Rect(240, 120, 430, 290);
        let top = Rect(200, 100, 650, 450);
        let mut targets = Targets::new(vec![card, Rect(9, 109, 1701, 471)]);
        targets.window(top, [covered], Some(screen), 96, false);
        targets.window(screen, [], None, 96, false);
        assert_eq!(
            targets.choices((320, 220)).collect::<Vec<_>>(),
            [top, covered]
        );
        assert_eq!(
            targets.choices((1000, 200)).collect::<Vec<_>>(),
            [card, screen]
        );
        // A maximized or near-fullscreen document should not be mistaken
        // for a palette even at a high scaling factor.
        assert!(!compact(screen, screen, 288));
        let small = Rect(20, 20, 840, 450);
        let mut maximized = Targets::new(vec![covered]);
        maximized.window(small, [], None, 192, false);
        assert_eq!(maximized.choices((320, 220)).next(), Some(covered));
        let mut palette = Targets::new(vec![covered]);
        palette.window(small, [], None, 192, true);
        assert_eq!(palette.choices((320, 220)).next(), Some(small));
    }

    #[test]
    fn fine_wheel_preserves_manual_level_across_a_nested_button() {
        let mut wheel = Wheel::default();
        let frame = Rect(42, 40, 880, 342);
        let row = Rect(48, 110, 870, 175);
        let label = Rect(711, 118, 846, 164);
        let mut targets = Targets::new(vec![row, label]);
        targets.window(frame, [], None, 144, true);
        let start = (240, 135);
        let sub = (730, 140);
        let end = (250, 230);
        for _ in 0..3 {
            assert!(!wheel.turn(&targets, start, 30));
            assert_eq!(wheel.current(&targets, start), Some(frame));
        }
        assert!(wheel.turn(&targets, start, 30));
        assert_eq!(wheel.current(&targets, start), Some(row));
        wheel.moved(&targets, start, sub);
        assert_eq!(wheel.current(&targets, sub), Some(row));
        assert!(wheel.turn(&targets, sub, -120));
        assert_eq!(wheel.current(&targets, sub), Some(label));
        wheel.moved(&targets, sub, end);
        assert_eq!(wheel.current(&targets, end), Some(frame));
        wheel.moved(&targets, end, sub);
        assert_eq!(wheel.current(&targets, sub), Some(frame));
        assert!(wheel.turn(&targets, sub, 240));
        assert_eq!(wheel.current(&targets, sub), Some(row));
        assert_eq!(wheel.current(&targets, (90, 500)), None);
    }

    #[test]
    fn bounds_and_wheel_survive_dense_child_trees() {
        let mut tree = Targets::new(vec![Rect(-3, -1, 1900, 1000), Rect(-15, 2, 875, 770)]);
        let frame = Rect(0, 0, 1920, 1080);
        tree.window(
            frame,
            (0..1024).map(|i| {
                let (x, y) = ((i % 32) * 60, (i / 32) * 33);
                Rect(x, y, x + 56, y + 30)
            }),
            None,
            96,
            false,
        );
        let mut wheel = Wheel::default();
        let mut prev = (0, 0);
        for i in 0..20_000 {
            let pt = ((i * 113) % 1920, (i * 211) % 1080);
            wheel.moved(&tree, prev, pt);
            if i % 51 == 0 {
                wheel.turn(&tree, pt, if i % 2 == 0 { i16::MAX } else { i16::MIN });
            }
            let current = wheel.current(&tree, pt).unwrap();
            assert!(inside(current, pt));
            assert_eq!(clip(current, frame), current);
            assert_ne!(current, Rect(0, 2, 875, 770));
            prev = pt;
        }
    }
}
