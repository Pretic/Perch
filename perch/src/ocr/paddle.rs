//! Offline PP-OCRv5 Mobile: DB detector on a reduced page then CTC on
//! deskewed text strips from the full grayscale raster. A worker keeps
//! only its own sessions, released at the end of a pass. No OCR service,
//! script interpreter, provider plugins or remote model sources.
mod ort;

use super::{Gray, MAX_TEXT};
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    fs::{self, File, OpenOptions},
    io::Read,
    path::Path,
    time::Instant,
};

#[cfg(windows)]
const RUNTIME: (&str, usize, &str) = (
    "onnxruntime.dll",
    12_418_080,
    "579b636403983254346a5c1d80bd28f1519cd1e284cd204f8d4ff41f8d711559",
);
// Linux development fixture, not shipped in the Windows distribution.
#[cfg(not(windows))]
const RUNTIME: (&str, usize, &str) = (
    "libonnxruntime.so",
    21_042_416,
    "3da6146e14e7b8aaec625dde11d6114c7457c87a5f93d744897da8781e35c673",
);
const DET: (&str, usize, &str) = (
    "det.onnx",
    4_826_518,
    "a431985659dc921974177a95adcfbb90fd9e51989a5e04d70d0b75f597b6e61d",
);
const REC: (&str, usize, &str) = (
    "rec.onnx",
    16_534_782,
    "da72dc72ca4dc220df0dfde68c1dedc31c58d3e76a25871122e5056227d50092",
);
const KEYS: (&str, usize, &str) = (
    "keys.txt",
    74_012,
    "d1979e9f794c464c0d2e0b70a7fe14dd978e9dc644c0e71f14158cdf8342af1b",
);

// The CTC character table contains no model weights. Older offline bundles
// may have a separate keys.txt. Only accept it when it is byte-for-byte the
// expected table. Never fall back on a malformed file or a permission error.
fn alphabet(root: &Path) -> Result<String> {
    match fs::symlink_metadata(root.join(KEYS.0)) {
        Ok(_) => Ok(String::from_utf8(read_verified(root, KEYS)?.1)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let bytes = include_bytes!("ppkeys.txt");
            ensure!(
                bytes.len() == KEYS.1 && format!("{:x}", Sha256::digest(bytes)) == KEYS.2,
                "字符表校验失败，请检查 Perch 文件是否完整"
            );
            Ok(std::str::from_utf8(bytes)?.to_owned())
        }
        Err(e) => Err(e).context("无法读取增强包中的字符表"),
    }
}

fn read_verified(root: &Path, (name, len, digest): (&str, usize, &str)) -> Result<(File, Vec<u8>)> {
    let p = root.join(name);
    let m = fs::symlink_metadata(&p)
        .with_context(|| format!("无法读取 {name}，请选择含 det.onnx、rec.onnx 和运行库的文件夹"))?;
    ensure!(
        m.is_file() && m.len() == len as u64,
        "增强包中 {name} 的版本或大小不匹配"
    );
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        ensure!(
            m.file_attributes() & 0x441400 == 0,
            "请将增强包解压至普通的本地目录"
        );
        // FILE_SHARE_READ plus OPEN_REPARSE_POINT and OPEN_NO_RECALL. Check
        // the actual handle too if the leaf changed after symlink_metadata.
        opts.share_mode(1).custom_flags(0x0030_0000);
    }
    let mut f = opts.open(&p)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let actual = f.metadata()?;
        ensure!(
            actual.is_file() && actual.len() == len as u64 && actual.file_attributes() & 0x441400 == 0,
            "增强包 {name} 已变化，请重新选择本地目录"
        );
    }
    let mut bytes = Vec::with_capacity(len);
    (&mut f).take((len + 1) as u64).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() == len && format!("{:x}", Sha256::digest(&bytes)) == digest,
        "增强包 {name} 校验失败，请使用本版本配套的原始文件"
    );
    Ok((f, bytes))
}

struct Engine {
    runtime: ort::Runtime,
    keys: Vec<String>,
    directory: String,
}
thread_local! {static ENGINE:RefCell<Option<Engine>>=const{RefCell::new(None)};}
pub(super) fn release() {
    ENGINE.with(|c| c.borrow_mut().take());
}

pub(super) fn probe(data: &str) -> Result<String> {
    release();
    let engine = Engine::new(data)?;
    // Do both inferences to catch missing kernels, shape or dictionary
    // mismatches before submitting the first document.
    let blank = Gray::blank();
    engine.detect(&blank)?;
    engine.read_line(&blank, Line::page(&blank))?;
    ENGINE.with(|c| *c.borrow_mut() = Some(engine));
    Ok("PP-OCRv5 Mobile · 中文及英文 · 离线 CPU".into())
}
pub(super) fn recognize(
    image: Gray,
    data: &str,
    end: Instant,
    mut layout: Option<&mut super::Layout>,
) -> Result<String> {
    ENGINE.with(|c| {
        let mut slot = c.borrow_mut();
        if slot.as_ref().is_none_or(|m| m.directory != data) {
            *slot = Some(Engine::new(data)?);
        }
        let e = slot.as_ref().unwrap();
        let mut lines = e.detect(&image)?;
        // If the whole image looks like one tiny line, try the recognizer
        // even if the reduced DB map has no connected foreground.
        if lines.is_empty() && image.width >= image.height * 2 && image.height <= 160 {
            lines.push(Line::page(&image))
        }
        let mut text = String::new();
        for (id, line) in lines.into_iter().enumerate() {
            ensure!(Instant::now() < end, "增强识别本页超时，请拆分高密度图片");
            let s = e.read_line(&image, line)?;
            if !s.trim().is_empty() {
                if !text.is_empty() {
                    text.push('\n')
                }
                if let Some(out) = layout.as_deref_mut() {
                    out.add(id as u32, [line.x, line.y, line.w, line.h], &s);
                }
                text.push_str(&s);
                ensure!(text.len() <= MAX_TEXT, "本页识别结果过长");
            }
        }
        Ok(text)
    })
}

impl Engine {
    fn new(data: &str) -> Result<Self> {
        let root = Path::new(data);
        ensure!(
            root.is_absolute(),
            "请选择包含模型与运行库的本机文件夹"
        );
        // Keep every parent pinned through verification and LoadLibraryEx.
        let _path_locks = crate::local_models::pin(root)?;
        ensure!(root.is_dir(), "请选择包含 OCR 模型和运行库的文件夹");
        let raw = alphabet(root)?;
        let keys = std::iter::once("")
            .chain(raw.lines())
            .chain([" "])
            .map(String::from)
            .collect();
        let det = read_verified(root, DET)?.1;
        let rec = read_verified(root, REC)?.1;
        let (lock, dll) = read_verified(root, RUNTIME)?;
        drop(dll);
        // SAFETY: fixed local paths, pinned SHA-256 of all inputs. The DLL
        // resolves its dependencies from System32, not the model directory.
        let runtime = unsafe { ort::Runtime::open(&root.join(RUNTIME.0), &det, &rec) }?;
        drop(lock);
        Ok(Self {
            runtime,
            keys,
            directory: data.to_owned(),
        })
    }
    fn detect(&self, image: &Gray) -> Result<Vec<Line>> {
        let long = image.width.max(image.height);
        let ratio = (960.0 / long as f32).min(if long < 320 { 2.0 } else { 1.0 });
        let align = |n: usize| ((n as f32 * ratio / 32.0).round() as usize).max(1) * 32;
        let (w, h) = (align(image.width), align(image.height));
        let input = tensor(image, Line::page(image), w, h, true);
        self.runtime.run(true, w, h, input, |dims, map| {
            ensure!(
                dims == [1, 1, h as i64, w as i64],
                "检测模型输出不匹配：{dims:?}"
            );
            regions(map, w, h, image.width, image.height)
        })
    }
    fn read_line(&self, image: &Gray, line: Line) -> Result<String> {
        // Mild horizontal compression limits the cost of long lines. A
        // 3x3 box filter on wide strips suppresses jagged strokes after
        // rectification. Both operations precede recognition, not display.
        let width = (48.0 * 0.8 * line.w / line.h).ceil().clamp(32., 1536.) as usize;
        let mut input = tensor(image, line, width, 48, false);
        if line.w > 240.0 {
            let tmp = input[..width * 48].to_vec();
            for y in 1..47 {
                for x in 1..width - 1 {
                    let k = y * width + x;
                    let z = (tmp[k - 1]
                        + tmp[k + 1]
                        + tmp[k - width]
                        + tmp[k + width]
                        + tmp[k - width - 1]
                        + tmp[k - width + 1]
                        + tmp[k + width - 1]
                        + tmp[k + width + 1]
                        + tmp[k])
                        / 9.;
                    for c in 0..3 {
                        input[k + c * width * 48] = z
                    }
                }
            }
        }
        self.runtime.run(false, width, 48, input, |dims, data| {
            ensure!(
                dims.len() == 3 && dims[0] == 1 && dims[2] == self.keys.len() as i64,
                "识别模型字典不匹配：{dims:?} / {}",
                self.keys.len()
            );
            Ok(ctc(&self.keys, data))
        })
    }
}

fn ctc(keys: &[String], values: &[f32]) -> String {
    let mut prev = 0;
    let (mut score, mut n) = (0.0, 0usize);
    let mut s = String::new();
    for row in values.chunks_exact(keys.len()) {
        let mut best = 0;
        for (i, &x) in row.iter().enumerate().skip(1) {
            if x > row[best] {
                best = i
            }
        }
        if best != 0 && best != prev {
            s.push_str(&keys[best]);
            score += row[best];
            n += 1;
        }
        prev = best;
    }
    if n == 0 || score < 0.55 * n as f32 {
        s.clear()
    }
    s
}

#[derive(Debug, Clone, Copy)]
struct Line {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    slope: f32,
}
impl Line {
    fn page(img: &Gray) -> Self {
        Self {
            x: 0.,
            y: 0.,
            w: img.width as f32,
            h: img.height as f32,
            slope: 0.,
        }
    }
}

// Grayscale source is shared with the other engines. Bilinear resampling
// and normalization write directly to the model's NCHW float tensor.
fn tensor(img: &Gray, line: Line, w: usize, h: usize, det: bool) -> Vec<f32> {
    let area = w * h;
    let mut buf = vec![0f32; 3 * area];
    for i in 0..w {
        let dx = (i as f32 + 0.5) * line.w / w as f32;
        let x = (line.x + dx - 0.5).clamp(0., (img.width - 1) as f32);
        let ix = x as usize;
        let ix1 = (ix + 1).min(img.width - 1);
        let fx = x - ix as f32;
        let offset = line.y + (dx - 0.5 * line.w) * line.slope;
        let row = |y: usize| {
            let start = y * img.width;
            let a = img.pixels[start + ix] as f32;
            a + (img.pixels[start + ix1] as f32 - a) * fx
        };
        for j in 0..h {
            let y = (offset + (j as f32 + 0.5) * line.h / h as f32 - 0.5)
                .clamp(0., (img.height - 1) as f32);
            let iy = y as usize;
            let a = row(iy);
            let v = (a + (row((iy + 1).min(img.height - 1)) - a) * (y - iy as f32)) / 255.;
            let k = i + w * j;
            if det {
                buf[k] = (v - 0.485) / 0.229;
                buf[k + area] = (v - 0.456) / 0.224;
                buf[k + 2 * area] = (v - 0.406) / 0.225;
            } else {
                let z = 2. * v - 1.;
                buf[k] = z;
                buf[k + area] = z;
                buf[k + area * 2] = z;
            }
        }
    }
    buf
}

// Connected components on DB probability map. Fit the text baseline with
// least squares, expand the shrunken mask proportionally to area/perimeter and
// sample straight from the original. Designed for horizontal office text.
fn regions(map: &[f32], w: usize, h: usize, iw: usize, ih: usize) -> Result<Vec<Line>> {
    let mut on = map.iter().map(|&s| s > 0.30).collect::<Vec<_>>();
    let mut queue = Vec::new();
    let mut lines = Vec::new();
    let (xs, ys) = (iw as f32 / w as f32, ih as f32 / h as f32);
    for start in 0..on.len() {
        if !on[start] {
            continue;
        }
        queue.clear();
        queue.push(start);
        on[start] = false;
        let mut pos = 0;
        let (mut left, mut right) = (w, 0usize);
        let (mut sx, mut sy, mut sxx, mut sxy, mut sum) = (0f64, 0f64, 0f64, 0f64, 0f32);
        while pos < queue.len() {
            let p = queue[pos];
            pos += 1;
            let (x, y) = (p % w, p / w);
            sum += map[p];
            left = left.min(x);
            right = right.max(x + 1);
            sx += x as f64;
            sy += y as f64;
            sxx += (x * x) as f64;
            sxy += (x * y) as f64;
            for ny in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                for nx in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                    let q = ny * w + nx;
                    if on[q] {
                        on[q] = false;
                        queue.push(q)
                    }
                }
            }
        }
        let width = (right - left) as f32;
        if width < 3. || pos < 10 || sum < 0.60 * pos as f32 {
            continue;
        }
        let n = pos as f64;
        let slope = if width > 14. {
            ((n * sxy - sx * sy) / (n * sxx - sx * sx)) as f32
        } else {
            0.
        };
        let slope = if slope.abs() <= 0.40 { slope } else { 0. };
        let cx = left as f32 + 0.5 * width;
        let (mut top, mut bottom) = (f32::INFINITY, f32::NEG_INFINITY);
        for &p in &queue {
            let y = (p / w) as f32 - slope * ((p % w) as f32 + 0.5 - cx);
            top = top.min(y);
            bottom = bottom.max(y + 1.);
        }
        let height = bottom - top;
        if height < 2. || height > width * 3. || sum < 0.32 * width * height {
            continue;
        }
        let pad = 0.89 * width * height / (width + height);
        lines.push(Line {
            x: (left as f32 - pad) * xs,
            y: (top - pad) * ys,
            w: (width + pad * 2.) * xs,
            h: (height + pad * 2.) * ys,
            slope: slope * ys / xs,
        });
        ensure!(lines.len() <= 1000, "本页文本块过多，请拆分后重试");
    }
    lines.sort_by(|a, b| a.y.total_cmp(&b.y));
    let mut start = 0;
    while start < lines.len() {
        let threshold = lines[start].y + lines[start].h * 0.45;
        let mut end = start + 1;
        while end < lines.len() && lines[end].y < threshold {
            end += 1
        }
        lines[start..end].sort_by(|a, b| a.x.total_cmp(&b.x));
        start = end
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blank_splits_repeated_characters_and_drops_low_confidence() {
        let keys = vec![String::new(), String::from("书"), String::from("卷")];
        let probs = [
            0.0, 0.9, 0.1, 0.1, 0.8, 0.1, 0.9, 0.1, 0.0, 0.1, 0.8, 0.1, 0.0, 0.1, 0.9,
        ];
        assert_eq!(ctc(&keys, &probs), "书书卷");
        assert!(ctc(&keys, &[0.3, 0.4, 0.3]).is_empty());
    }
    #[test]
    fn detector_preserves_reading_order_and_filters_noise() {
        let mut data = vec![0f32; 100 * 60];
        for (x, y, p) in [(52, 7, 0.95), (4, 8, 0.92), (4, 39, 0.97), (55, 40, 0.44)] {
            for j in y..y + 7 {
                data[j * 100 + x..j * 100 + x + 27].fill(p)
            }
        }
        data[0] = 0.99;
        let lines = regions(&data, 100, 60, 200, 120).unwrap();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].x < lines[1].x && lines[1].y < lines[2].y);
    }
    #[test]
    fn unknown_package_cannot_be_loaded() {
        assert!(probe("").is_err());
        assert!(probe("relative").is_err());
        let dir = std::env::temp_dir().join(format!("perch-ocr-verify-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let table = alphabet(&dir).unwrap();
        assert_eq!(table.as_bytes(), include_bytes!("ppkeys.txt"));
        fs::write(dir.join(KEYS.0), table.as_bytes()).unwrap();
        assert_eq!(alphabet(&dir).unwrap(), table);
        fs::write(dir.join(KEYS.0), vec![0; KEYS.1]).unwrap();
        let result = alphabet(&dir);
        fs::remove_file(dir.join(KEYS.0)).unwrap();
        fs::remove_dir(dir).unwrap();
        assert!(result.is_err());
    }
}
