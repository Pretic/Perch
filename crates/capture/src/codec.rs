//! Screenshot bridge. Only complete bounded rows cross the WebView boundary.
//! Keep the rendered result once as opaque RGB. The web page never supplies a path.
use crate::valid_dimensions;
use anyhow::{ensure, Context, Result};
use flate2::{write::ZlibEncoder, Compression};
use std::io::{self, Write};

const PART: usize = 512 * 1024;
const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn check_size(w: usize, h: usize) -> Result<()> {
    ensure!(valid_dimensions(w, h), "截图尺寸过大，请缩小选区或分段截取");
    Ok(())
}

/// Bounded batch of top-down RGBA rows. Transfer the String by value to
/// keep the application protocol independent of this codec.
pub struct Strip {
    pub rows: usize,
    pub data: String,
}

#[inline]
fn triplet(a: u8, b: u8, c: u8) -> [u8; 4] {
    [
        B64[(a >> 2) as usize],
        B64[((a & 3) << 4 | b >> 4) as usize],
        B64[((b & 15) << 2 | c >> 6) as usize],
        B64[(c & 63) as usize],
    ]
}

/// Convert opaque BGRA to base64 RGBA directly. Three input pixels always
/// form four complete base64 triplets, so no temporary RGBA plane is needed.
pub fn strip(width: usize, height: usize, bgra: &[u8], y: usize) -> Result<Strip> {
    check_size(width, height)?;
    let stride = width * 4;
    ensure!(bgra.len() == stride * height && y < height, "无效截图范围");
    let rows = (height - y).min(PART / stride);
    let data = &bgra[y * stride..(y + rows) * stride];
    let mut out = Vec::with_capacity(data.len().div_ceil(3) * 4);
    let mut groups = data.chunks_exact(12);
    for p in &mut groups {
        out.extend_from_slice(&triplet(p[2], p[1], p[0]));
        out.extend_from_slice(&triplet(255, p[6], p[5]));
        out.extend_from_slice(&triplet(p[4], 255, p[10]));
        out.extend_from_slice(&triplet(p[9], p[8], 255));
    }
    let p = groups.remainder();
    if !p.is_empty() {
        out.extend_from_slice(&triplet(p[2], p[1], p[0]));
        if p.len() == 4 {
            out.extend_from_slice(b"/w==");
        } else {
            out.extend_from_slice(&triplet(255, p[6], p[5]));
            let mut tail = triplet(p[4], 255, 0);
            tail[3] = b'=';
            out.extend_from_slice(&tail);
        }
    }
    Ok(Strip {
        rows,
        data: String::from_utf8(out)?,
    })
}

fn decode(data: &str, stride: usize, remaining: usize) -> Result<Vec<u8>> {
    const DIGITS: [u8; 256] = {
        let mut a = [255; 256];
        let mut i = 0;
        while i < B64.len() {
            a[B64[i] as usize] = i as u8;
            i += 1;
        }
        a
    };
    let bytes = data.as_bytes();
    ensure!(
        !bytes.is_empty() && bytes.len() <= PART.div_ceil(3) * 4 && bytes.len().is_multiple_of(4),
        "截图分块长度无效"
    );
    let pad = if data.ends_with("==") {
        2
    } else if data.ends_with('=') {
        1
    } else {
        0
    };
    let n = bytes.len() / 4 * 3 - pad;
    ensure!(
        n <= PART && n <= remaining && n.is_multiple_of(stride),
        "截图行数无效"
    );
    let mut out = Vec::with_capacity(n);
    let mut acc = 0u32;
    let mut bits = 0;
    for &b in &bytes[..bytes.len() - pad] {
        let d = DIGITS[b as usize];
        ensure!(d < 64, "截图分块编码无效");
        acc = acc << 6 | u32::from(d);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    ensure!(
        out.len() == n && (acc & ((1 << bits) - 1)) == 0,
        "截图分块尾部无效"
    );
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    Clipboard,
    Png,
}

/// Collect annotated RGBA strips as opaque RGB. Hosts control where images go.
pub struct Export {
    w: usize,
    h: usize,
    destination: Destination,
    rgb: Vec<u8>,
}

impl Export {
    pub fn new(w: usize, h: usize, action: &str) -> Result<Self> {
        check_size(w, h)?;
        let destination = match action {
            "copy" => Destination::Clipboard,
            "save" => Destination::Png,
            _ => anyhow::bail!("无效的导出方式"),
        };
        let mut rgb = Vec::new();
        rgb.try_reserve_exact(w * h * 3)
            .context("可用内存不足，请缩小截图范围")?;
        Ok(Self {
            w,
            h,
            destination,
            rgb,
        })
    }

    /// Quick copy goes straight from the native selection to the output.
    /// No round trip through base64, JavaScript or an editable canvas.
    pub fn clipboard(w: usize, h: usize, pixels: &[u8]) -> Result<Self> {
        Self::from_bgra(w, h, pixels, "copy")
    }
    pub fn from_bgra(w: usize, h: usize, pixels: &[u8], action: &str) -> Result<Self> {
        check_size(w, h)?;
        ensure!(pixels.len() == w * h * 4, "截图数据不完整");
        let mut out = Self::new(w, h, action)?;
        for p in pixels.chunks_exact(4) {
            out.rgb.extend_from_slice(&[p[2], p[1], p[0]]);
        }
        Ok(out)
    }

    pub fn push(&mut self, data: &str) -> Result<()> {
        let remaining = self.w * self.h - self.rgb.len() / 3;
        // Reject malformed strips before committing any pixels to the result.
        let rgba = decode(data, self.w * 4, remaining * 4)?;
        for p in rgba.chunks_exact(4) {
            if p[3] == 255 {
                self.rgb.extend_from_slice(&p[..3]);
            } else {
                // Flatten transparency on white, never expose invisible pixels.
                let a = p[3] as u32;
                for &c in &p[..3] {
                    self.rgb
                        .push(((c as u32 * a + 255 * (255 - a) + 127) / 255) as u8);
                }
            }
        }
        Ok(())
    }

    fn complete(&self) -> Result<()> {
        ensure!(
            self.rgb.len() == self.w * self.h * 3,
            "截图尚未传输完成，请重新导出"
        );
        Ok(())
    }

    /// Check the full transfer before opening a dialog or a clipboard.
    pub fn destination(&self) -> Result<Destination> {
        self.complete()?;
        Ok(self.destination)
    }

    pub fn dib_len(&self) -> usize {
        40 + self.dib_stride() * self.h
    }

    fn dib_stride(&self) -> usize {
        (self.w * 3).next_multiple_of(4)
    }

    // CF_DIB, 24-bit BI_RGB. Bottom-up DWORD-aligned BGR, no file header and
    // no alpha interpretation ambiguity for clipboard readers.
    pub fn write_dib(&self, dst: &mut [u8]) -> Result<()> {
        self.complete()?;
        let stride = self.dib_stride();
        ensure!(dst.len() == self.dib_len(), "剪贴板缓冲区尺寸无效");
        let (head, body) = dst.split_at_mut(40);
        head.fill(0);
        head[0..4].copy_from_slice(&40u32.to_le_bytes());
        head[4..8].copy_from_slice(&(self.w as i32).to_le_bytes());
        head[8..12].copy_from_slice(&(self.h as i32).to_le_bytes());
        head[12..14].copy_from_slice(&1u16.to_le_bytes());
        head[14..16].copy_from_slice(&24u16.to_le_bytes());
        head[20..24].copy_from_slice(&(body.len() as u32).to_le_bytes());
        for (source, line) in self
            .rgb
            .chunks_exact(self.w * 3)
            .rev()
            .zip(body.chunks_exact_mut(stride))
        {
            for (p, d) in source.chunks_exact(3).zip(line.chunks_exact_mut(3)) {
                d.copy_from_slice(&[p[2], p[1], p[0]]);
            }
            line[self.w * 3..].fill(0);
        }
        Ok(())
    }

    // Stream the deflated scanlines as consecutive IDAT chunks so long
    // screenshots don't need a second full image buffer for the PNG.
    pub fn write_png(&self, out: &mut impl Write) -> Result<()> {
        self.complete()?;
        let mut ihdr = [0u8; 13];
        ihdr[..4].copy_from_slice(&(self.w as u32).to_be_bytes());
        ihdr[4..8].copy_from_slice(&(self.h as u32).to_be_bytes());
        ihdr[8] = 8;
        ihdr[9] = 2;
        out.write_all(b"\x89PNG\r\n\x1a\n")?;
        chunk(out, b"IHDR", &ihdr)?;
        let mut enc = ZlibEncoder::new(Idat(out), Compression::fast());
        let mut line = vec![0; 1 + self.w * 3];
        line[0] = 1; // PNG Sub filter
        for row in self.rgb.chunks_exact(self.w * 3) {
            line[1..4].copy_from_slice(&row[..3]);
            for (i, d) in line[4..].iter_mut().enumerate() {
                *d = row[i + 3].wrapping_sub(row[i]);
            }
            enc.write_all(&line)?;
        }
        enc.finish()?;
        chunk(out, b"IEND", &[])?;
        out.flush()?;
        Ok(())
    }
}

fn chunk(w: &mut impl Write, name: &[u8; 4], data: &[u8]) -> io::Result<()> {
    let mut crc = crc32fast::Hasher::new();
    crc.update(name);
    crc.update(data);
    w.write_all(&(data.len() as u32).to_be_bytes())?;
    w.write_all(name)?;
    w.write_all(data)?;
    w.write_all(&crc.finalize().to_be_bytes())
}

struct Idat<'a, W>(&'a mut W);
impl<W: Write> Write for Idat<'_, W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if !data.is_empty() {
            chunk(self.0, b"IDAT", data)?;
        }
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn native_copy_preserves_opaque_bgr_and_padding() -> Result<()> {
        assert!(Export::clipboard(1, 2, &[25; 4]).is_err());
        let out = Export::clipboard(1, 2, &[25, 51, 123, 255, 100, 30, 5, 255])?;
        assert_eq!(out.destination()?, Destination::Clipboard);
        let mut bytes = vec![255u8; out.dib_len()];
        out.write_dib(&mut bytes)?;
        assert_eq!(&bytes[40..], &[100, 30, 5, 0, 25, 51, 123, 0]);
        Ok(())
    }

    #[test]
    fn reject_invalid_dimensions_and_action() {
        for (w, h) in [
            (0, 1),
            (1, 0),
            (8193, 1),
            (1, 16001),
            (4001, 4000),
            (usize::MAX, usize::MAX),
        ] {
            assert!(Export::new(w, h, "save").is_err());
        }
        assert!(Export::new(1, 1, "upload").is_err());
        assert!(strip(1, 2, &[0; 4], 0).is_err());
        assert!(strip(1, 1, &[0; 4], 1).is_err());
    }

    #[test]
    fn strict_base64_and_frame_boundaries() {
        let mut img = Export::new(1, 1, "copy").unwrap();
        for bad in [
            "", "=AA=", "AAAA", "AAECA/==", "AAECABA=", "AAEC=Q==", "AAEC_===", "AA ECQ==",
        ] {
            assert!(img.push(bad).is_err(), "{bad:?}");
            assert!(img.rgb.is_empty());
        }
        assert!(decode(&"A".repeat(PART.div_ceil(3) * 4 + 4), 4, PART + 8).is_err());
        let mut wide = Export::new(2, 1, "save").unwrap();
        assert!(wide.push("AAECAw==").is_err()); // half a row
        assert!(wide.write_png(&mut Vec::new()).is_err());
        img.push("AQIDAA==").unwrap(); // fully transparent, flatten to white
        assert_eq!(img.rgb, [255; 3]);
        assert!(img.push("AAECAw==").is_err());
        assert!(img.complete().is_ok());
    }

    #[test]
    fn inline_label_survives_both_export_paths_and_undo() {
        let original = vec![90, 42, 120, 0, 0, 0, 0, 0];
        let mut pixels = original.clone();
        let mut ink = crate::ink::Ink::new(2, 1);
        ink.label(&mut pixels, (0, 0), 0x0000ff, 2, &[255, 128]);
        let png = Export::from_bgra(2, 1, &pixels, "save").unwrap();
        let copy = Export::clipboard(2, 1, &pixels).unwrap();
        assert_eq!(copy.rgb, [255, 0, 0, 128, 0, 0]);
        assert_eq!(png.rgb, copy.rgb);
        let mut bytes = Vec::new();
        png.write_png(&mut bytes).unwrap();
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        let mut raw = vec![0; copy.dib_len()];
        copy.write_dib(&mut raw).unwrap();
        assert_eq!(&raw[40..46], &[0, 0, 255, 0, 0, 128]);
        ink.undo(&mut pixels, false);
        assert_eq!(pixels, original);
    }

    #[test]
    fn strip_round_trip_and_dib_orientation() {
        let data = strip(1, 2, &[0, 0, 255, 0, 255, 0, 0, 0], 0).unwrap();
        assert_eq!(data.rows, 2);
        assert_eq!(data.data, "/wAA/wAA//8=");
        let mut img = Export::new(1, 2, "copy").unwrap();
        assert!(img.destination().is_err());
        img.push(&data.data).unwrap();
        assert_eq!(img.destination().unwrap(), Destination::Clipboard);
        assert_eq!(img.dib_len(), 48);
        assert_eq!(img.rgb, [255, 0, 0, 0, 0, 255]);
        let mut dib = [99; 48];
        assert!(img.write_dib(&mut dib[..47]).is_err());
        img.write_dib(&mut dib).unwrap();
        assert_eq!(
            &dib[..16],
            &[40, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 1, 0, 24, 0]
        );
        assert_eq!(&dib[40..], &[255, 0, 0, 0, 0, 0, 255, 0]);
    }

    #[test]
    fn multiple_strips_preserve_all_rows() {
        let (w, h) = (8192, 17);
        let mut bgra = vec![0; w * h * 4];
        bgra[PART] = 23;
        let mut img = Export::new(w, h, "save").unwrap();
        for (y, rows) in [(0, 16), (16, 1)] {
            let part = strip(w, h, &bgra, y).unwrap();
            assert_eq!(part.rows, rows);
            img.push(&part.data).unwrap();
        }
        assert!(img.complete().is_ok());
        assert_eq!(&img.rgb[PART / 4 * 3..][..3], &[0, 0, 23]);
    }

    #[test]
    fn direct_bgra_transfer_handles_all_triplet_boundaries() -> Result<()> {
        for width in [1, 2, 3, 4, 5, 6, 97, 301, 8191, 8192] {
            for height in [1, 2, 7] {
                let input = (0..width * height * 4)
                    .map(|i| (i * 83 + i / 32) as u8)
                    .collect::<Vec<_>>();
                let batch = strip(width, height, &input, 0)?;
                assert_eq!(batch.rows, height);
                let actual = decode(&batch.data, width * 4, input.len())?;
                for (decoded, src) in actual.chunks_exact(4).zip(input.chunks_exact(4)) {
                    assert_eq!(decoded, [src[2], src[1], src[0], 255]);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn png_crc_and_filtered_pixels() {
        let mut img = Export::new(2, 1, "save").unwrap();
        img.push("/wAA/wD/AP8=").unwrap();
        let mut png = Vec::new();
        img.write_png(&mut png).unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        let mut rest = &png[8..];
        let mut z = Vec::new();
        let mut names = Vec::new();
        while !rest.is_empty() {
            let len = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
            let name = &rest[4..8];
            let bytes = &rest[8..8 + len];
            assert_eq!(
                crc32fast::hash(&rest[4..8 + len]).to_be_bytes(),
                rest[8 + len..12 + len]
            );
            match name {
                b"IHDR" => assert_eq!(bytes, &[0, 0, 0, 2, 0, 0, 0, 1, 8, 2, 0, 0, 0]),
                b"IDAT" => z.extend_from_slice(bytes),
                b"IEND" => assert_eq!(len, 0),
                _ => panic!("unexpected chunk"),
            }
            names.push(name);
            rest = &rest[12 + len..];
        }
        assert_eq!(names[0], b"IHDR");
        assert_eq!(names.last().unwrap(), b"IEND");
        let mut pixels = Vec::new();
        flate2::read::ZlibDecoder::new(&z[..])
            .read_to_end(&mut pixels)
            .unwrap();
        assert_eq!(pixels, [1, 255, 0, 0, 1, 255, 0]);
    }
}
