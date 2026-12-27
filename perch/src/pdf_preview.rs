//! On-demand PDF page previews. The UI provides a catalog ID. No document
//! bytes are sent to the web page, and no preview files are written.
use super::*;
use flate2::{write::ZlibEncoder, Compression};
use std::io::Write;

pub fn page(db: Connection, v: &Value) -> Result<Value> {
    let index = v["page"]
        .as_i64()
        .filter(|p| (1..=i32::MAX as i64).contains(p))
        .context("PDF 页码无效")? as i32;
    let id = v["doc"].as_i64().context("缺少文件编号")?;
    let sql = if v["entry"].as_bool().context("缺少文件类型")? {
        "SELECT path,mt,sz,id FROM entries WHERE id=? AND kind='pdf' AND ext='pdf'"
    } else {
        "SELECT d.path,d.mt,d.sz,e.id FROM selected_docs d JOIN entries e ON e.path=d.path AND e.mt=d.mt AND e.sz=d.sz WHERE d.id=? AND d.ext='pdf' AND e.kind='pdf'"
    };
    let (path, mt, size, entry): (String, i64, i64, i64) = db
        .query_row(sql, [id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .context("PDF 已更新，请重新搜索")?;
    store::require_local_entry(&db, entry)?;
    scope::check_size(&db, Path::new(&path), size)?;
    drop(db);
    ensure!(string(v, "expectedPath")? == path, "路径已变更，请重新搜索");
    let path = Path::new(&path);
    ensure!(
        path.is_absolute() && store::ext(path) == "pdf",
        "仅可查看已收录的 PDF 文件"
    );
    ensure!(
        scanner::local_stat(path)? == (mt, size),
        "PDF 已变更，请重新搜索"
    );
    let frame = parser::pdf_page(path, index)?;
    ensure!(
        scanner::local_stat(path)? == (mt, size),
        "PDF 已变更，请重新搜索"
    );
    let total = frame.total;
    let image = encode_png(frame)?;
    // Transfer ownership rather than cloning a potentially large data URL.
    let mut result = json!({"page":index,"total":total});
    result["image"] = Value::String(image);
    Ok(result)
}

fn chunk(out: &mut Vec<u8>, name: &[u8; 4], bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(name);
    out.extend_from_slice(bytes);
    let mut crc = crc32fast::Hasher::new();
    crc.update(name);
    crc.update(bytes);
    out.extend_from_slice(&crc.finalize().to_be_bytes());
}

pub(crate) fn encode_png(frame: parser::PdfFrame) -> Result<String> {
    encode_bgra(frame.width, frame.height, frame.pixels, false)
}

// Shell icons use premultiplied alpha. PDF pages stay opaque RGB.
pub(crate) fn encode_bgra(
    width: usize,
    height: usize,
    pixels: Vec<u8>,
    alpha: bool,
) -> Result<String> {
    ensure!(
        width > 0
            && height > 0
            && width.checked_mul(height).and_then(|v| v.checked_mul(4)) == Some(pixels.len()),
        "无效的预览图像尺寸"
    );
    let mut header = [0u8; 13];
    header[..4].copy_from_slice(&(width as u32).to_be_bytes());
    header[4..8].copy_from_slice(&(height as u32).to_be_bytes());
    header[8] = 8; // depth
    header[9] = if alpha { 6 } else { 2 }; // RGBA or RGB
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
    let channels = if alpha { 4 } else { 3 };
    let mut line = vec![0u8; 1 + width * channels]; // PNG filter 0
    for row in pixels.chunks_exact(4 * width) {
        for (bgr, rgb) in row
            .chunks_exact(4)
            .zip(line[1..].chunks_exact_mut(channels))
        {
            rgb[..3].copy_from_slice(&[bgr[2], bgr[1], bgr[0]]);
            if alpha {
                let a = bgr[3] as u32;
                rgb[3] = a as u8;
                if a < 255 {
                    for v in &mut rgb[..3] {
                        *v = if a == 0 {
                            0
                        } else {
                            ((*v as u32 * 255 + a / 2) / a).min(255) as u8
                        };
                    }
                }
            }
        }
        enc.write_all(&line)?;
    }
    drop(pixels);
    let data = enc.finish()?;
    let mut png = Vec::with_capacity(data.len() + 57);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    chunk(&mut png, b"IHDR", &header);
    chunk(&mut png, b"IDAT", &data);
    drop(data);
    chunk(&mut png, b"IEND", &[]);
    Ok(data_url(&png))
}

fn data_url(bytes: &[u8]) -> String {
    const BASE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(22 + bytes.len().div_ceil(3) * 4);
    out.push_str("data:image/png;base64,");
    for part in bytes.chunks(3) {
        let (a, b, c) = (
            part[0] as usize,
            part.get(1).copied().unwrap_or_default() as usize,
            part.get(2).copied().unwrap_or_default() as usize,
        );
        out.push(BASE[a >> 2] as char);
        out.push(BASE[(a & 3) << 4 | b >> 4] as char);
        out.push(if part.len() > 1 {
            BASE[(b & 15) << 2 | c >> 6] as char
        } else {
            '='
        });
        out.push(if part.len() > 2 {
            BASE[c & 63] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn icon_alpha_and_bounds() {
        let pixel = vec![16, 64, 128, 128];
        let rgba = super::encode_bgra(1, 1, pixel.clone(), true).unwrap();
        let rgb = super::encode_bgra(1, 1, pixel.clone(), false).unwrap();
        assert!(rgba.starts_with("data:image/png;base64,iVBOR"));
        assert_ne!(rgba, rgb);
        assert!(super::encode_bgra(2, 2, pixel.clone(), true).is_err());
        assert!(super::encode_bgra(0, 0, vec![], true).is_err());
        assert!(super::encode_bgra(usize::MAX, usize::MAX, pixel, true).is_err());
    }
    #[test]
    fn padding_and_high_bytes() {
        for (bytes, b64) in [
            (b"f".as_slice(), "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (&[0xfb, 0xff, 0x80], "+/+A"),
        ] {
            assert_eq!(
                super::data_url(bytes),
                format!("data:image/png;base64,{b64}")
            );
        }
    }
}
