//! Axis-aligned screen panels. An edge run is useful only if its parallel
//! partner AND both side boundaries are present. This avoids snapping to text,
//! page separators, guides, shadows and the gaps between rows of a table.
use crate::selection::Rect;
#[path = "snap_scene.rs"]
mod scene;
pub use scene::{Targets, Wheel};
pub const MOVE: u8 = 16;
/// Once the pointer has left the click tolerance, shrinking the rectangle
/// back across the anchor must never re-enable a hover proposal.
#[derive(Clone, Copy, Default)]
pub struct DragThreshold(bool);
impl DragThreshold {
    pub fn update(&mut self, from: (i32, i32), to: (i32, i32)) {
        self.0 |= from.0.abs_diff(to.0) > 3 || from.1.abs_diff(to.1) > 3;
    }
    pub fn manual(self) -> bool {
        self.0
    }
}

pub fn hit(r: Rect, x: i32, y: i32, slop: i32) -> u8 {
    if x < r.0 - slop || y < r.1 - slop || x > r.2 + slop || y > r.3 + slop {
        return 0;
    }
    let edge = |a: i32, b: i32, p: i32| {
        let (l, h) = (p.abs_diff(a), p.abs_diff(b));
        if l.min(h) > slop as u32 {
            0u8
        } else if l < h {
            1
        } else {
            2
        }
    };
    let e = edge(r.0, r.2, x) | (edge(r.1, r.3, y) << 2);
    if e == 0 {
        MOVE
    } else {
        e
    }
}
pub fn adjust(r: Rect, e: u8, dx: i32, dy: i32, b: Rect) -> Rect {
    if !r.valid() || r.0 < b.0 || r.1 < b.1 || r.2 > b.2 || r.3 > b.3 {
        return r;
    }
    if e == MOVE {
        let x = dx.clamp(b.0 - r.0, b.2 - r.2);
        let y = dy.clamp(b.1 - r.1, b.3 - r.3);
        return Rect(r.0 + x, r.1 + y, r.2 + x, r.3 + y);
    }
    let mut a = r;
    let w = (r.2 - r.0).min(8);
    let h = (r.3 - r.1).min(8);
    if e & 1 != 0 {
        a.0 = r.0.saturating_add(dx).clamp(b.0, r.2 - w)
    }
    if e & 2 != 0 {
        a.2 = r.2.saturating_add(dx).clamp(r.0 + w, b.2)
    }
    if e & 4 != 0 {
        a.1 = r.1.saturating_add(dy).clamp(b.1, r.3 - h)
    }
    if e & 8 != 0 {
        a.3 = r.3.saturating_add(dy).clamp(r.1 + h, b.3)
    }
    a
}

#[inline]
fn edge(data: &[u8], i: usize, j: usize) -> bool {
    data[i].abs_diff(data[j]) >= 6
        || data[i + 1].abs_diff(data[j + 1]) >= 6
        || data[i + 2].abs_diff(data[j + 2]) >= 6
}
/// A bounded, single-pass scan followed by sparse verification. No color
/// buffers or user content are retained after the host releases its DIB.
pub fn panels(data: &[u8], w: usize, h: usize) -> Vec<Rect> {
    if !crate::valid_dimensions(w, h) || data.len() != 4 * w * h || w < 80 || h < 48 {
        return vec![];
    }
    let mut runs = Vec::with_capacity(1024);
    for y in 1..h {
        let mut start = 0;
        let mut end = 0;
        let mut n = 0usize;
        for x in 0..w {
            let i = 4 * (y * w + x);
            // A weak horizontal gradient may be split by display scaling.
            // It still needs continuous sides and a paired second edge.
            if data[i].abs_diff(data[i - 4 * w]) >= 4
                || data[i + 1].abs_diff(data[i + 1 - 4 * w]) >= 4
                || data[i + 2].abs_diff(data[i + 2 - 4 * w]) >= 4
            {
                if n == 0 {
                    start = x
                }
                end = x + 1;
                n += 1;
            }
            if n > 0 && (x >= end + 2 || x + 1 == w) {
                if n >= 52 && n * 10 >= (end - start) * 8 && start > 0 && end < w {
                    runs.push((start, end, y));
                }
                n = 0;
            }
        }
        if runs.len() > 1024 {
            runs.select_nth_unstable_by_key(512, |&(l, r, _)| w - (r - l));
            runs.truncate(512)
        }
    }
    runs.sort_unstable_by_key(|&(l, r, y)| (w - (r - l), y, l));
    runs.truncate(512);
    let mut found: Vec<Rect> = Vec::new();
    let mut budget = 2048;
    'pairs: for (i, &(l, r, y)) in runs.iter().enumerate() {
        for &(a, b, z) in &runs[i + 1..] {
            if l.abs_diff(a) > 12 || r.abs_diff(b) > 12 || y.abs_diff(z) < 26 {
                continue;
            }
            let (top, bot) = (y.min(z), y.max(z));
            if budget == 0 {
                break 'pairs;
            }
            budget -= 1;
            // For a rounded panel the visible horizontal run stops short of
            // its side walls. Find the best supported straight column just
            // outside each endpoint. Reject unrelated text or side shadows.
            let side = |x: usize, is_left: bool| {
                let (outer, inner) = if is_left {
                    (24usize, 5usize)
                } else {
                    (5usize, 24usize)
                };
                (x.saturating_sub(outer).max(1)..=(x + inner).min(w - 1))
                    .filter_map(|u| {
                        let mut matches = 0;
                        // Gaps between vertically stacked controls must not count as
                        // one long side. Rounded corners may shorten either end.
                        let mut holes = 0;
                        let mut contrast = 0usize;
                        for j in 0..28 {
                            let k = 4 * ((top + (bot - top) * (2 * j + 1) / 56) * w + u);
                            let d = (0..3)
                                .map(|i| data[k + i].abs_diff(data[k + i - 4]))
                                .max()
                                .unwrap_or(0);
                            if d >= 4 {
                                matches += 1;
                                contrast += d.min(48) as usize;
                            } else if (3..25).contains(&j) {
                                holes += 1;
                                if holes >= 2 {
                                    return None;
                                }
                            }
                            if j + 1 - matches > 7 {
                                return None;
                            }
                        }
                        // A neighbouring checkbox/card can have darker and longer
                        // walls. Prefer a nearby continuous wall over that neighbour.
                        Some((
                            matches.min(23) * 160 + contrast / 16 - u.abs_diff(x) * 10,
                            u,
                        ))
                    })
                    .max()
                    .map(|(_, u)| u)
            };
            let Some(left) = side(l.min(a), true) else {
                continue;
            };
            let Some(right) = side(r.max(b), false) else {
                continue;
            };
            // Very small outlines need stronger evidence. Text strokes of
            // equal height can otherwise imitate a toolbar button. Check
            // that the two corners are symmetric and most of both long
            // sides change colour in one direction.
            if r - l < 72 || b - a < 72 || bot - top < 45 {
                let supported = |start: usize, end: usize, v: usize| {
                    if left.abs_diff(start).abs_diff(right.abs_diff(end)) > 5 {
                        return false;
                    }
                    let mut up = 0;
                    let mut down = 0;
                    for j in 0..32 {
                        let u = start + (end - start) * (2 * j + 1) / 64;
                        let i = 4 * (v * w + u);
                        let mut d = 0i16;
                        for c in 0..3 {
                            let diff = data[i + c] as i16 - data[i + c - 4 * w] as i16;
                            if diff.abs() > d.abs() {
                                d = diff;
                            }
                        }
                        up += (d >= 4) as u32;
                        down += (d <= -4) as u32;
                    }
                    up.max(down) >= 28
                };
                if !supported(l, r, y) || !supported(a, b, z) {
                    continue;
                }
            }
            let rect = Rect(left as i32, top as i32, right as i32, bot as i32);
            if found.iter().any(|&p| similar(p, rect, 4)) {
                continue;
            }
            // A fixed set of probes can fall on either side of a narrow
            // gutter and mistakenly join consecutive cards. Check the two
            // walls in lockstep, ignoring rounded ends and isolated guide
            // lines. Only verified, distinct pairs reach this point.
            let linked = |row: usize| {
                [left, right].into_iter().any(|x| {
                    let i = 4 * (row * w + x);
                    (0..3).any(|c| data[i + c].abs_diff(data[i + c - 4]) >= 4)
                })
            };
            // If a horizontal run reaches both straight walls, it must
            // actually touch one of them, not the previous card across a
            // gap. Runs ending short of the corners may be rounded.
            let detached = |x: usize, end: usize, v: usize| {
                x.abs_diff(left) <= 1
                    && end.abs_diff(right) <= 1
                    && if v == top {
                        !linked(v) && !linked(v + 1)
                    } else {
                        !linked(v - 1) && !linked(v - 2)
                    }
            };
            if detached(l, r, y) || detached(a, b, z) {
                continue;
            }
            let margin = ((bot - top) / 12).max(10);
            let mut gap = 0;
            let mut missing = 0;
            for row in (top + margin)..(bot - margin) {
                if linked(row) {
                    gap = 0;
                } else {
                    gap += 1;
                    missing += 1;
                    if gap == 3 {
                        break;
                    }
                }
            }
            // Alternating one-pixel stripes can line up with every sparse
            // sample while never producing a gap of three adjacent pixels.
            if gap == 3 || missing * 5 > bot - top - 2 * margin {
                continue;
            }
            found.push(rect);
            if found.len() >= 128 {
                break 'pairs;
            }
        }
    }
    // A page can meet a same-colour ribbon, leaving just three strong
    // sides. Trace both side walls upward from wide bottom edges, within
    // a fixed budget. Isolated underlines and open text columns fail this.
    for &(l, r, y) in runs.iter().take(80) {
        if found.len() >= 128 || r - l < w / 3 || y < h / 4 || l < 4 || r + 4 >= w {
            continue;
        }
        let wall = |x: usize, j: usize| {
            (-2..=2).any(|d| {
                let i = 4 * (j * w + (x as i32 + d) as usize);
                edge(data, i, i - 4)
            })
        };
        let mut top = y;
        let mut count = 0;
        for j in (1..y).rev() {
            if wall(l, j) && wall(r, j) {
                top = j;
                count += 1
            } else if top - j >= 3 {
                break;
            }
        }
        if y - top < h / 4 || count * 10 < (y - top) * 9 {
            continue;
        }
        let rect = Rect(l as i32, top as i32, r as i32, y as i32);
        if !found.iter().any(|&p| similar(p, rect, 8)) {
            found.push(rect)
        }
    }
    // A thin guide can divide a slide into two apparent panels, especially
    // after downsampling. Suppress a split only if its enclosing outline was
    // verified and the background is continuous across that internal edge.
    let all = found.clone();
    found.retain(|p| {
        // Ignore thin placeholder outlines inside a larger panel if
        // opposite sides have the very same fill across all four edges.
        if all
            .iter()
            .any(|q| q.0 + 6 < p.0 && q.1 + 6 < p.1 && q.2 > p.2 + 6 && q.3 > p.3 + 6)
        {
            let across = (0..24)
                .filter(|j| {
                    let x = (p.0 + (p.2 - p.0) * (2 * j + 1) / 48) as usize;
                    let y = (p.1 + (p.3 - p.1) * (2 * j + 1) / 48) as usize;
                    let i = (p.1 as usize * w + x) * 4;
                    let k = (p.3 as usize * w + x) * 4;
                    let a = (y * w + p.0 as usize) * 4;
                    let b = (y * w + p.2 as usize) * 4;
                    edge(data, i - w * 4 * 5, i + w * 4 * 4)
                        || edge(data, k - w * 4 * 5, k + w * 4 * 4)
                        || edge(data, a - 20, a + 16)
                        || edge(data, b - 20, b + 16)
                })
                .count();
            // Form grids often use unfilled cards. A row of equal-height
            // siblings or a full-width card aligned with that grid provides
            // independent evidence even when the fill is identical.
            let aligned = all.iter().any(|q| {
                let same_row =
                    p.1.abs_diff(q.1) <= 4 && p.3.abs_diff(q.3) <= 4 && (p.2 <= q.0 || q.2 <= p.0);
                let grid_end = p.1 >= q.3
                    && p.1 - q.3 <= 40
                    && (p.3 - p.1).abs_diff(q.3 - q.1) <= 5
                    && p.2 - p.0 > (q.2 - q.0) * 2
                    && (p.0.abs_diff(q.0) <= 4 || p.2.abs_diff(q.2) <= 4);
                same_row || grid_end
            });
            if across < 5 && !aligned {
                return false;
            }
        }
        !all.iter().any(|q| {
            if q.0.abs_diff(p.0) > 4 || q.2.abs_diff(p.2) > 4 {
                return false;
            }
            let y = if p.1.abs_diff(q.1) <= 4 && q.3 > p.3 + 12 {
                p.3
            } else if p.3.abs_diff(q.3) <= 4 && q.1 + 12 < p.1 {
                p.1
            } else {
                return false;
            };
            let strong = (0..32)
                .filter(|j| {
                    let x = p.0 + (p.2 - p.0) * (2 * j + 1) / 64;
                    let i = 4 * (w * (y as usize - 4) + x as usize);
                    edge(data, i, i + 7 * w * 4)
                })
                .count();
            strong < 8
        })
    });
    found
}
pub fn similar(a: Rect, b: Rect, t: u32) -> bool {
    a.0.abs_diff(b.0) <= t
        && a.1.abs_diff(b.1) <= t
        && a.2.abs_diff(b.2) <= t
        && a.3.abs_diff(b.3) <= t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reversing_a_drag_does_not_flash_the_hover_proposal() {
        let mut drag = DragThreshold::default();
        let anchor = (-331, 25);
        for pt in [anchor, (-329, 27), (-334, 22)] {
            drag.update(anchor, pt);
            assert!(!drag.manual());
        }
        for pt in [(-331, 29), (-332, 26), anchor, (-328, 24), (-120, -327)] {
            drag.update(anchor, pt);
            assert!(drag.manual());
        }
        let mut released_without_move = DragThreshold::default();
        released_without_move.update(anchor, (-327, 25));
        assert!(released_without_move.manual());
    }
    #[test]
    fn eight_handles_move_and_clamp() {
        let b = Rect(-1920, -30, 1920, 1080);
        let r = Rect(-120, 20, 30, 250);
        for (x, y, e) in [
            (-120, 20, 5),
            (30, 20, 6),
            (-120, 250, 9),
            (30, 250, 10),
            (-120, 55, 1),
            (30, 60, 2),
            (-40, 20, 4),
            (0, 250, 8),
            (-90, 53, MOVE),
            (300, 90, 0),
        ] {
            assert_eq!(hit(r, x, y, 7), e);
            for d in [-8000, 0, 8000] {
                let p = adjust(r, e, d, d, b);
                assert!(p.0 >= b.0 && p.1 >= b.1 && p.2 <= b.2 && p.3 <= b.3 && p.valid());
                assert!(p.2 - p.0 >= 8 && p.3 - p.1 >= 8)
            }
        }
        assert_eq!(adjust(r, 10, 40, -60, b), Rect(-120, 20, 70, 190));
        assert_eq!(
            adjust(r, MOVE, -9999, -9999, b),
            Rect(-1920, -30, -1770, 200)
        );
    }
    #[test]
    fn slide_and_nested_panel_ignore_dashed_guides() {
        let (w, h) = (1366, 768);
        let mut img = vec![221u8; w * h * 4];
        for y in 80..701 {
            for x in 180..1280 {
                let c = if (300..1000).contains(&x) && (140..300).contains(&y) {
                    232
                } else {
                    255
                };
                img[(y * w + x) * 4..(y * w + x) * 4 + 3].fill(
                    if y == 360 && x % 8 < 4 || y == 435 {
                        145
                    } else {
                        c
                    },
                );
            }
        }
        let r = panels(&img, w, h);
        assert_eq!(r, vec![Rect(180, 80, 1280, 701), Rect(300, 140, 1000, 300)]);
    }
    #[test]
    fn small_button_needs_consistent_edges() {
        let (w, h) = (420, 136);
        let mut data = vec![240u8; w * h * 4];
        let target = Rect(24, 20, 86, 50);
        for y in 20..50 {
            for x in 24..86 {
                let i = 4 * (y * w + x);
                data[i..i + 3].fill(205);
            }
        }
        // A near-continuous but irregular row of character stems should
        // not be promoted to a 68 x 30 button.
        for y in 70..100 {
            for x in 112..180 {
                let i = 4 * (y * w + x);
                if x % 6 != 0 {
                    data[i..i + 3].fill(80);
                }
            }
        }
        assert_eq!(panels(&data, w, h), [target]);
    }

    #[test]
    fn narrow_gutters_between_identically_bordered_cards_survive_sampling() {
        let (w, h) = (900, 460);
        for gutter in 3..=9 {
            let mut img = vec![247u8; w * h * 4];
            let first = Rect(75, 154, 567, 232);
            let second = Rect(75, 232 + gutter, 567, 310 + gutter);
            for Rect(l, t, r, b) in [first, second] {
                for y in t..b {
                    for x in l..r {
                        if x == l || x + 1 == r || y == t || y + 1 == b {
                            let i = (y as usize * w + x as usize) * 4;
                            img[i..i + 3].fill(220);
                        }
                    }
                }
            }
            let found = panels(&img, w, h);
            for card in [first, second] {
                assert!(
                    found.iter().any(|&r| similar(r, card, 2)),
                    "{gutter} {found:?}"
                );
            }
            assert!(
                !found.iter().any(|p| p.1 < 180 && p.3 > 260),
                "{gutter} {found:?}"
            );
        }
    }
    #[test]
    fn dense_stripes_must_not_alias_into_aligned_sides() {
        let (w, h) = (512, 400);
        for interval in 2..=5 {
            let mut data = vec![0; w * h * 4];
            for y in (0..h).step_by(interval) {
                data[(y * w + 128) * 4..(y * w + w - 64) * 4].fill(210);
            }
            assert!(panels(&data, w, h).is_empty());
        }
    }

    #[test]
    fn flat_and_unconnected_lines_do_not_snap() {
        let mut img = vec![0u8; 800 * 600 * 4];
        for y in [40, 90, 155, 300] {
            img[(y * 800 + 40) * 4..(y * 800 + 650) * 4].fill(250)
        }
        assert!(panels(&img, 800, 600).is_empty());
        assert!(panels(&img[..80], 800, 600).is_empty());
    }
}
