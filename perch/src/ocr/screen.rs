//! Local preconditioning for interactive Windows OCR only. No changes to the
//! preview, exported image, stored text or background index. All transforms
//! preserve the pixel origin, so the selection layer can map box dimensions.
use super::{Gray, Layout, TextBox};

const AREA: usize = 2_400_000;
const ONE: i32 = 1024;

// Separable Catmull-Rom interpolation. Precompute the four taps once per axis;
// signed intermediate samples avoid clipping a thin stroke between passes.
struct Tap([usize; 4], [i32; 4]);
fn axis(from: usize, to: usize) -> Vec<Tap> {
    (0..to)
        .map(|pos| {
            let x = (pos as f64 + 0.5) * from as f64 / to as f64 - 0.5;
            let i = x.floor() as isize;
            let t = x - i as f64;
            let u = 1.0 - t;
            let a = (-0.5 * t * u * u * ONE as f64).round() as i32;
            let d = (-0.5 * u * t * t * ONE as f64).round() as i32;
            let c = (0.5 * t * (1.0 + t * (4.0 - 3.0 * t)) * ONE as f64).round() as i32;
            let index = |offset: isize| (i + offset).clamp(0, from as isize - 1) as usize;
            Tap(
                [index(-1), index(0), index(1), index(2)],
                [a, ONE - a - c - d, c, d],
            )
        })
        .collect()
}
fn scale(source: &Gray, width: usize, height: usize, lut: &[u8; 256]) -> Gray {
    let xs = axis(source.width, width);
    let mut temp = Vec::<i16>::with_capacity(width * source.height);
    for row in source.pixels.chunks_exact(source.width) {
        for &Tap([a, b, c, d], [i, j, k, l]) in &xs {
            let v = i * row[a] as i32 + j * row[b] as i32 + k * row[c] as i32 + l * row[d] as i32;
            temp.push(((v + ONE / 2) >> 10) as i16);
        }
    }
    let mut pixels = Vec::with_capacity(width * height);
    for Tap([a, b, c, d], [i, j, k, l]) in axis(source.height, height) {
        let row = |y: usize| &temp[y * width..(y + 1) * width];
        let (a, b, c, d) = (row(a), row(b), row(c), row(d));
        for x in 0..width {
            let v = i * a[x] as i32 + j * b[x] as i32 + k * c[x] as i32 + l * d[x] as i32;
            pixels.push(lut[((v + ONE / 2) >> 10).clamp(0, 255) as usize]);
        }
    }
    Gray {
        width,
        height,
        pixels,
    }
}

// Estimate a uniform UI background, invert dark themes and stretch contrast
// with bounded gain. Never hard-threshold anti-aliased Chinese strokes.
// Keep natural photos, split dark/light panes and near-flat noise untouched.
fn levels(source: &Gray) -> Option<[u8; 256]> {
    let mut hist = [0usize; 256];
    for &v in &source.pixels {
        hist[v as usize] += 1
    }
    let n = source.pixels.len();
    let mode = (0..256usize).max_by_key(|&i| hist[i])?;
    if hist[mode] == n {
        return None;
    }
    let identity = std::array::from_fn(|i| i as u8);
    let mass = hist[mode.saturating_sub(10)..=(mode + 10).min(255)]
        .iter()
        .sum::<usize>();
    if mass * 5 < n * 2 {
        return Some(identity);
    }
    let dark = mode < 100 && hist[..128].iter().sum::<usize>() * 4 >= 3 * n;
    if !dark && mode < 160 {
        return Some(identity);
    }
    if dark {
        hist.reverse()
    }
    let bg = if dark { 255 - mode } else { mode };
    let mut count = 0;
    let low = (0..bg)
        .find(|&i| {
            count += hist[i];
            count * 500 >= n
        })
        .unwrap_or(bg);
    let delta = bg - low;
    if delta < 12 || (!dark && delta >= 210 && bg >= 238) {
        return Some(identity);
    }
    let gain = (222 * 256 / delta).clamp(256, 2 * 256);
    Some(std::array::from_fn(|i| {
        let v = if dark { 255 - i } else { i };
        (248 + ((v as i32 - bg as i32) * gain as i32 + 128) / 256).clamp(0, 255) as u8
    }))
}

// Median horizontal stroke-band height, ignoring isolated separators and
// tall regions of non-text. Stop scanning each row once enough edges are seen.
fn text_zoom(source: &Gray) -> f64 {
    let mut bins = [0usize; 49];
    let mut count = 0usize;
    let mut run = 0;
    let required = (source.width / 96).clamp(3, 10);
    for row in source
        .pixels
        .chunks_exact(source.width)
        .chain(std::iter::once(&[][..]))
    {
        if row
            .windows(2)
            .filter(|p| p[0].abs_diff(p[1]) >= 10)
            .take(required)
            .count()
            == required
        {
            run += 1;
        } else {
            if (4..bins.len()).contains(&run) {
                bins[run] += 1;
                count += 1
            }
            run = 0;
        }
    }
    if count == 0 {
        return 1.5;
    }
    let mut remaining = count.div_ceil(2);
    for (height, n) in bins.into_iter().enumerate() {
        if n >= remaining {
            return match height {
                0..=8 => 2.25,
                9..=10 => 2.0,
                11..=17 => 1.5,
                18..=22 => 1.25,
                _ => 1.0,
            };
        }
        remaining -= n;
    }
    1.5
}

pub(super) fn enhance(source: &Gray, edge: usize) -> Option<Gray> {
    let lut = levels(source)?;
    let n = source.pixels.len();
    // Narrow UI strips (e.g. a one-line path) benefit most. Never inflate a
    // long screenshot tile beyond the fixed working-set ceiling.
    let zoom = text_zoom(source)
        .min(edge as f64 / source.width.max(source.height) as f64)
        .min((AREA as f64 / n as f64).sqrt());
    if zoom >= 1.12 {
        let width = (source.width as f64 * zoom).round() as usize;
        let height = (source.height as f64 * zoom).round() as usize;
        return Some(scale(source, width, height.min(AREA / width), &lut));
    }
    if lut.iter().enumerate().all(|(i, &v)| v as usize == i) {
        return None;
    }
    Some(Gray {
        width: source.width,
        height: source.height,
        pixels: source.pixels.iter().map(|&x| lut[x as usize]).collect(),
    })
}

// A Chinese recognizer can split identifiers into single glyphs. Only join
// mechanically adjacent fragments when the complete layout agrees byte-for-byte
// with the original transcript. Never guess characters or merge numeric columns.
fn tight(a: &TextBox, b: &TextBox) -> bool {
    let h = a.h.min(b.h);
    let gap = b.x - (a.x + a.w);
    if gap < -0.22 * h || gap > 0.16 * h || (a.y + a.h - b.y - b.h).abs() > 0.38 * h {
        return false;
    }
    let (x, y) = (a.text.trim(), b.text.trim());
    let (Some(left), Some(right)) = (x.chars().last(), y.chars().next()) else {
        return false;
    };
    let sep = |c| matches!(c, '.' | '/' | '\\' | '@' | '_');
    let part = |c: char| c.is_ascii_alphanumeric() || sep(c);
    (part(left) && part(right) && (sep(left) || sep(right)))
        || (gap <= 0.08 * h
            && left.is_ascii_alphabetic()
            && right.is_ascii_alphabetic()
            && (x.len() == 1 || y.len() == 1))
}
pub(super) fn packed(raw: &str, layout: &Layout) -> Option<String> {
    if layout.0.len() < 2 {
        return None;
    }
    let mut out = String::with_capacity(raw.len());
    let mut words = layout.0.iter().peekable();
    for (i, line) in raw.split_inclusive('\n').enumerate() {
        let mut tail = line;
        let mut prev = None;
        while let Some(w) = words.next_if(|w| w.line as usize == i) {
            let token = w.text.trim();
            let next = tail.trim_start();
            if !prev.is_some_and(|p| tight(p, w)) {
                out.push_str(&tail[..tail.len() - next.len()]);
            }
            tail = next.strip_prefix(token)?;
            out.push_str(token);
            prev = Some(w);
        }
        if !tail.trim().is_empty() {
            return None;
        }
        out.push_str(tail);
    }
    (words.next().is_none() && out.len() < raw.len()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dimensions_contrast_and_dark_theme() {
        for (bg, ink) in [(226, 146), (31, 129), (255, 0)] {
            let mut sample = Gray {
                width: 826,
                height: 61,
                pixels: vec![bg; 826 * 61],
            };
            for y in 10..26 {
                for x in 90..300 {
                    sample.pixels[y * 826 + x] = ink
                }
            }
            let enlarged = enhance(&sample, 2400).unwrap();
            assert_eq!(enlarged.width, 1239);
            assert_eq!(enlarged.pixels.len(), enlarged.width * enlarged.height);
            assert!(enlarged.pixels[0] >= 235);
            assert!(enlarged.pixels[25 * enlarged.width + 200] < 100);
        }
        assert!(enhance(&Gray::blank(), 2400).is_none());
    }
    #[test]
    fn bounds_and_constant_taps() {
        for w in [1, 2, 3, 16, 826, 1199, 2400] {
            for h in [1, 2, 3, 21, 119, 520, 1900, 2400] {
                let source = Gray {
                    width: w,
                    height: h,
                    pixels: (0..w * h).map(|i| (i % 11) as u8).collect(),
                };
                if let Some(out) = enhance(&source, 2400) {
                    assert!(
                        out.width <= 2400
                            && out.height <= 2400
                            && out.width >= w
                            && out.height >= h
                    );
                    assert!(out.pixels.len() <= AREA.max(source.pixels.len()));
                    assert_eq!(out.pixels.len(), out.width * out.height);
                }
                for Tap(x, weights) in axis(w, h) {
                    assert!(x.iter().all(|&v| v < w));
                    assert_eq!(weights.iter().sum::<i32>(), ONE);
                }
            }
        }
    }
    #[test]
    fn geometry_never_invents_or_reorders_characters() {
        let mut layout = Layout::default();
        for (x, s) in [
            (0., "C"),
            (11., "M"),
            (22., "D"),
            (34., "."),
            (45., "exe"),
            (91., "1"),
            (102., "2"),
        ] {
            layout.add(0, [x, 1., 10., 16.], s);
        }
        assert_eq!(
            packed("C M D . exe 1 2\n", &layout).as_deref(),
            Some("CMD.exe 1 2\n")
        );
        assert!(packed("C M D . exe 1 3\n", &layout).is_none());
        assert!(packed("C M D . exe 1 2\nmore", &layout).is_none());
        layout.0.remove(2);
        assert!(packed("C M D . exe 1 2\n", &layout).is_none());
    }
}
