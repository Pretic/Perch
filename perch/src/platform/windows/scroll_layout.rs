//! Physical-pixel placement. External chrome stays outside every captured pixel.
use super::RECT;

#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub bar: RECT,
    pub hint: Option<RECT>,
    pub covers: bool,
}

fn intersects(a: RECT, b: RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

pub(super) fn place(a: RECT, work: RECT, ideal: (i32, i32), caption: (i32, i32)) -> Layout {
    let (w, h) = ideal;
    let (tw, th) = caption;
    let gap = (h / 6).max(2);
    let at = |x: i32, y: i32, w: i32, h: i32| {
        let w = w.min(work.right - work.left);
        let h = h.min(work.bottom - work.top);
        let left = x.clamp(work.left, work.right - w);
        let top = y.clamp(work.top, work.bottom - h);
        RECT {
            left,
            top,
            right: left + w,
            bottom: top + h,
        }
    };
    let arrange = |w, h| {
        let below = at(a.right - w, a.bottom + gap, w, h);
        let above = at(a.right - w, a.top - gap - h, w, h);
        let right = at(a.right + gap, a.bottom - h, w, h);
        let left = at(a.left - gap - w, a.bottom - h, w, h);
        [below, above, right, left]
            .into_iter()
            .find(|r| !intersects(*r, a))
    };
    let message = at(a.left, a.top - gap - th, tw, th);
    let primary = arrange(w, h);
    if let Some(bar) = primary {
        if !intersects(message, bar) && !intersects(message, a) {
            return Layout {
                bar,
                hint: Some(message),
                covers: false,
            };
        }
    }
    // No room above. Combine the status and tools into a single compact strip.
    // If even the narrow strip would cover the image, hide it for the burst.
    let width = tw.max(w);
    let height = h + th;
    let bar = arrange(width, height)
        .or_else(|| arrange(w, height))
        .or(primary)
        .unwrap_or_else(|| {
            at(
                a.right - width - gap,
                a.bottom - height - gap,
                width,
                height,
            )
        });
    Layout {
        bar,
        hint: None,
        covers: intersects(a, bar),
    }
}

// Keep the shrinking thumbnail next to the viewport. A narrow selection can
// leave the top caption over the right-hand slot, so respect both obstacles.
pub(super) fn preview(
    a: RECT,
    work: RECT,
    layout: Layout,
    limit: i32,
    gap: i32,
    min: i32,
) -> Option<RECT> {
    let space = |left: i32, right: i32| {
        let mut r = RECT {
            left,
            right,
            top: work.top + gap,
            bottom: a.bottom.min(work.bottom - gap),
        };
        if right - left < min {
            return None;
        }
        for controls in [Some(layout.bar), layout.hint].into_iter().flatten() {
            if intersects(r, controls) {
                if controls.top - r.top > r.bottom - controls.bottom {
                    r.bottom = controls.top - gap;
                } else {
                    r.top = controls.bottom + gap;
                }
            }
        }
        (r.bottom - r.top >= min).then_some(r)
    };
    let right = space(
        (a.right + gap).max(work.left + gap),
        (a.right + gap + limit).min(work.right - gap),
    );
    let left = space(
        (a.left - gap - limit).max(work.left + gap),
        (a.left - gap).min(work.right - gap),
    );
    right.or(left)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
        RECT {
            left: l,
            top: t,
            right: r,
            bottom: b,
        }
    }

    #[test]
    fn anchor_to_bottom_right_and_keep_hint_above() {
        let area = rect(309, 98, 1090, 1015);
        let p = place(area, rect(0, 0, 1917, 1127), (208, 48), (276, 28));
        assert!(!p.covers);
        assert_eq!(p.bar.right, area.right);
        assert!(p.bar.top > area.bottom);
        let hint = p.hint.unwrap();
        assert_eq!(hint.left, area.left);
        assert!(hint.bottom < area.top);
    }

    #[test]
    fn stable_at_edges_negative_monitors_and_fractional_scales() {
        for dpi in [96, 120, 144, 168, 192, 240, 288] {
            for (w, h) in [(320, 225), (1280, 720), (1920, 1080), (3840, 2160)] {
                let work = rect(-w, -h, 0, 0);
                let dip = |v| (v * dpi + 48) / 96;
                let arrange = |a| place(a, work, (dip(208), dip(48)), (dip(276), dip(28)));
                let mut count = 0;
                for left in [-w, -w / 2, -w / 3] {
                    for right in [-w / 4, -40, 0] {
                        for top in [-h, -h / 2, -h / 3] {
                            for bottom in [-h / 4, -30, 0] {
                                let a = rect(left, top, right, bottom);
                                let p = arrange(a);
                                for r in [Some(p.bar), p.hint].into_iter().flatten() {
                                    assert!(r.left >= work.left && r.top >= work.top);
                                    assert!(r.right <= work.right && r.bottom <= work.bottom);
                                    assert!(r.left < r.right && r.top < r.bottom);
                                }
                                assert_eq!(intersects(p.bar, a), p.covers);
                                if let Some(hint) = p.hint {
                                    assert!(!intersects(hint, a) && !intersects(hint, p.bar));
                                }
                                if let Some(pic) = preview(a, work, p, dip(248), dip(12), dip(90)) {
                                    assert!(!intersects(pic, a) && !intersects(pic, p.bar));
                                    assert!(!p.hint.is_some_and(|h| intersects(pic, h)));
                                    assert!(pic.left >= work.left && pic.right <= work.right);
                                    assert!(pic.top >= work.top && pic.bottom <= work.bottom);
                                }
                                count += 1;
                            }
                        }
                    }
                }
                assert_eq!(count, 81);
                assert!(arrange(work).covers);
            }
        }
    }
}
