//! Overview of the accepted image only. No screen reads, desktop markup,
//! or full-size scratch bitmap. Keep the newest rows when the image is tall.
use crate::valid_dimensions;

#[derive(Default)]
pub struct Thumbnail {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}
impl Thumbnail {
    pub fn update(&mut self, pixels: &[u8], width: usize, max_w: usize, max_h: usize) -> bool {
        if width == 0 || width > 8192 || max_w == 0 || max_h == 0 {
            return false;
        }
        let rows = pixels.len() / (width * 4);
        if !valid_dimensions(width, rows) || rows * width * 4 != pixels.len() {
            return false;
        }
        // Bounded 512 KiB BGRA raster, independent of monitor scale.
        let w = width.min(max_w).min(256);
        let h = (rows * w / width).max(1).min(max_h).min(512);
        let bytes = w * h * 4;
        if self
            .pixels
            .try_reserve(bytes.saturating_sub(self.pixels.len()))
            .is_err()
        {
            return false;
        }
        self.pixels.resize(bytes, 255);
        self.width = w;
        self.height = h;
        let sy = rows.saturating_sub(h * width / w);
        let step = width / (2 * w);
        for (y, row) in self.pixels.chunks_exact_mut(w * 4).enumerate() {
            let py = sy + ((4 * y + 1) * (rows - sy) / (4 * h));
            let bottom = (py + step).min(rows - 1);
            for (x, d) in row.chunks_exact_mut(4).enumerate() {
                let px = (4 * x + 1) * width / (4 * w);
                let right = (px + step).min(width - 1);
                let (a, b, c, e) = (
                    (py * width + px) * 4,
                    (py * width + right) * 4,
                    (bottom * width + px) * 4,
                    (bottom * width + right) * 4,
                );
                for k in 0..3 {
                    d[k] = ((pixels[a + k] as u16
                        + pixels[b + k] as u16
                        + pixels[c + k] as u16
                        + pixels[e + k] as u16
                        + 2)
                        / 4) as u8;
                }
            }
        }
        true
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overview_follows_tail_and_caps_work() {
        let mut t = Thumbnail::default();
        let input: Vec<_> = (0..80)
            .flat_map(|y| std::iter::repeat_n(y, 64 * 4))
            .collect();
        assert!(t.update(&input, 64, 32, 10));
        assert_eq!((t.width, t.height), (32, 10));
        assert_eq!(t.pixels[0], 61);
        assert_eq!(&t.pixels[t.pixels.len() - 4..], &[79, 79, 79, 255]);
        assert!(!t.update(&input[1..], 64, 32, 10));
        assert!(!t.update(&input, 0, 32, 10));
        assert!(t.update(&vec![255; 800 * 1600 * 4], 800, 400, 900));
        assert!(t.pixels.len() <= 512 * 1024);
    }
}
