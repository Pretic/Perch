//! OCR is opt-in, local and page-scoped. The caller decides whether a page
//! needs OCR. Never run these functions on the WebView STA or inside a PDFium
//! callback. No bitmap or OCR text is persisted here.
use anyhow::{bail, ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    time::{Duration, Instant},
};

#[cfg(windows)]
mod native;
mod paddle;
#[cfg(any(windows, test))]
mod screen;
mod tess;

// Geometry belongs only to interactive recognition. Never persist it in the
// page cache or walk WinRT word collections during background indexing.
#[derive(serde::Serialize)]
pub(crate) struct TextBox {
    line: u32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    text: String,
}
#[derive(Default)]
struct Layout(Vec<TextBox>);
impl Layout {
    fn add(&mut self, line: u32, rect: [f32; 4], text: &str) {
        let [x, y, w, h] = rect;
        if self.0.len() < 8192
            && rect.iter().all(|n| n.is_finite())
            && w > 0.
            && h > 0.
            && !text.trim().is_empty()
        {
            self.0.push(TextBox {
                line,
                x,
                y,
                w,
                h,
                text: text.to_owned(),
            });
        }
    }
}
#[cfg(windows)]
pub(crate) struct Extraction {
    pub packed: Option<String>,
    pub text: String,
    pub boxes: Vec<TextBox>,
    pub width: usize,
    pub height: usize,
}

pub(crate) fn release() {
    paddle::release()
}

const BUDGET: Duration = Duration::from_secs(45);
const MAX_EDGE: u32 = 2400;
const MAX_TEXT: usize = 1024 * 1024;

pub(crate) fn supported(ext: &str) -> bool {
    matches!(ext, "png" | "jpg" | "jpeg" | "bmp" | "tif" | "tiff")
}

fn check_file(path: &Path, pdf: bool) -> Result<()> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    ensure!(
        path.is_absolute() && (if pdf { ext == "pdf" } else { supported(&ext) }),
        "未支持该 OCR 格式"
    );
    crate::scanner::local_stat(path).context("读取 OCR 文件信息失败")?;
    Ok(())
}

/// Only for an explicit probe or before starting a batch. Decode a small
/// blank raster to distinguish a registered provider from a functioning one.
pub(crate) fn probe(engine: &str, data: &str) -> Result<String> {
    match engine {
        "paddle" => paddle::probe(data),
        "windows" => {
            #[cfg(windows)]
            return native::probe();
            #[cfg(not(windows))]
            bail!("此平台没有 Windows OCR，请选择 Tesseract")
        }
        "tesseract" => {
            let mut app = tess::App::locate(data)?;
            // The CLI can exit successfully with just one of two language
            // packs loaded. Validate each one so a corrupt Chinese model
            // cannot silently leave this user with English-only recognition.
            let languages = app.lang;
            let end = Instant::now() + Duration::from_secs(20);
            for lang in languages.split('+') {
                app.lang = lang;
                app.run(Gray::blank().pgm(), end)
                    .with_context(|| format!("无法加载 {lang}.traineddata，请检查语言包"))?;
            }
            Ok(format!("Tesseract · {languages}"))
        }
        _ => bail!("不支持的 OCR 引擎"),
    }
}

pub(crate) fn document(path: &Path) -> Result<crate::parser::PdfDocument> {
    check_file(path, true)?;
    crate::parser::PdfDocument::open(path)
}

// Short-lived cache of *successful* recognitions. Never key by file name,
// partial content or perceptual hashes: a single changed digit matters.
// Never retain input pixels. At most 64 x 32 KiB of boxed text per worker.
#[derive(Default)]
struct Results(std::collections::VecDeque<([u8; 32], Box<str>)>);
impl Results {
    fn key(engine: &str, w: usize, h: usize, pixels: &[u8]) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(engine.as_bytes());
        hash.update(w.to_le_bytes());
        hash.update(h.to_le_bytes());
        hash.update(pixels);
        hash.finalize().into()
    }
    fn get(&self, key: &[u8; 32]) -> Option<String> {
        self.0
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, text)| text.to_string())
    }
    fn insert(&mut self, key: [u8; 32], text: &str) {
        if text.len() > 32 * 1024 {
            return;
        }
        if self.0.len() == 64 {
            self.0.pop_front();
        }
        self.0.push_back((key, text.into()));
    }
}

/// Owned by a single pass with immutable model settings, never by the UI.
#[derive(Default)]
pub(crate) struct Batch {
    #[cfg(windows)]
    native: Option<native::Session>,
    results: Results,
}
impl Batch {
    #[cfg(windows)]
    fn windows(&mut self) -> Result<&native::Session> {
        if self.native.is_none() {
            self.native = Some(native::Session::new()?);
        }
        Ok(self.native.as_ref().unwrap())
    }
    pub(crate) fn page(
        &mut self,
        pdf: &crate::parser::PdfDocument,
        index: i32,
        engine: &str,
        data: &str,
    ) -> Result<(String, bool)> {
        let frame = pdf.ocr_page(index)?;
        let raster = Gray::from_bgrx(frame)?;
        self.run(raster, engine, data, Instant::now() + BUDGET)
    }
    pub(crate) fn image(
        &mut self,
        path: &Path,
        engine: &str,
        data: &str,
    ) -> Result<(String, bool)> {
        check_file(path, false)?;
        let end = Instant::now() + BUDGET;
        #[cfg(windows)]
        {
            let limit = if engine == "windows" {
                self.windows()?.edge().min(MAX_EDGE)
            } else {
                MAX_EDGE
            };
            let raster = native::decode_gray(path, limit, end)?;
            self.run(raster, engine, data, end)
        }
        #[cfg(not(windows))]
        {
            // Linux test adapter. Use stdin rather than a path to avoid Leptonica's
            // interpretation of arbitrary text as a list of other image filenames.
            use std::io::Read;
            if engine == "paddle" {
                // The Linux regression suite supplies 24-bit bottom-up BMPs.
                // Windows uses the native image decoder for all supported formats.
                let mut f = std::fs::File::open(path)?;
                let mut header = [0u8; 54];
                f.read_exact(&mut header)?;
                let u32le =
                    |p: usize| u32::from_le_bytes(header[p..p + 4].try_into().unwrap()) as usize;
                let (w, h) = (u32le(18), u32le(22));
                ensure!(
                    &header[..2] == b"BM"
                        && u32le(10) == 54
                        && u32le(14) == 40
                        && u32le(26) == (24 << 16) + 1
                        && u32le(30) == 0
                        && (1..=MAX_EDGE as usize).contains(&w)
                        && (1..=MAX_EDGE as usize).contains(&h),
                    "Linux 测试适配器只接收 24 位 BMP 样本"
                );
                let mut pixels = vec![0; w * h];
                let mut row = vec![0u8; (3 * w + 3) & !3];
                for dst in pixels.chunks_exact_mut(w).rev() {
                    f.read_exact(&mut row)?;
                    for (out, bgr) in dst.iter_mut().zip(row.chunks_exact(3)) {
                        *out =
                            ((29 * bgr[0] as u32 + 150 * bgr[1] as u32 + 77 * bgr[2] as u32 + 128)
                                >> 8) as u8;
                    }
                }
                return self.run(
                    Gray {
                        width: w,
                        height: h,
                        pixels,
                    },
                    engine,
                    data,
                    end,
                );
            }
            ensure!(
                engine == "tesseract",
                "此平台没有 Windows OCR，请选择 Tesseract"
            );
            let mut f = std::fs::File::open(path)?.take(128 * 1024 * 1024 + 1);
            let mut buf = Vec::new();
            f.read_to_end(&mut buf)?;
            ensure!(buf.len() <= 128 * 1024 * 1024, "测试图片过大");
            ensure!(
                [
                    b"\x89PNG\r\n\x1a\n".as_slice(),
                    b"\xff\xd8\xff",
                    b"BM",
                    b"II*\0",
                    b"MM\0*"
                ]
                .iter()
                .any(|h| buf.starts_with(h)),
                "无法解码图片"
            );
            // Linux Tesseract consumes the encoded file, not our raw PDF raster.
            let key = Results::key(engine, 0, 0, &buf);
            if let Some(text) = self.results.get(&key) {
                return Ok((text, true));
            }
            let result = tess::App::locate(data)?.run(buf, end)?;
            self.results.insert(key, &result);
            Ok((result, false))
        }
    }
}

pub(crate) fn thumbnail(path: &Path, edge: u32) -> Result<String> {
    check_file(path, false)?;
    #[cfg(windows)]
    {
        let raster = native::decode(
            path,
            edge.clamp(128, 1600),
            Instant::now() + Duration::from_secs(10),
        )?;
        crate::pdf_preview::encode_png(raster)
    }
    #[cfg(not(windows))]
    {
        let _ = edge;
        bail!("原图预览需要 Windows 图像解码器")
    }
}

fn luma(p: &[u8]) -> u8 {
    ((29 * p[0] as u32 + 150 * p[1] as u32 + 77 * p[2] as u32 + 128) >> 8) as u8
}
struct Gray {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}
impl Gray {
    fn blank() -> Self {
        Self {
            width: 200,
            height: 100,
            pixels: vec![255; 200 * 100],
        }
    }
    fn from_bgrx(frame: crate::parser::PdfFrame) -> Result<Self> {
        let (w, h) = (frame.width, frame.height);
        ensure!(
            w > 0
                && h > 0
                && w <= MAX_EDGE as usize
                && h <= MAX_EDGE as usize
                && frame.pixels.len() == w * h * 4,
            "图像尺寸不正确"
        );
        // BT.601 luma. The PDF raster is BGRx on a white canvas. Native image
        // decode already composited transparent pixels against a white paper.
        let pixels = frame.pixels.chunks_exact(4).map(luma).collect();
        Ok(Self {
            width: w,
            height: h,
            pixels,
        })
    }
    fn pgm(self) -> Vec<u8> {
        let mut bytes = format!("P5\n{} {}\n255\n", self.width, self.height).into_bytes();
        bytes.extend_from_slice(&self.pixels);
        bytes
    }
}

impl Batch {
    fn run(
        &mut self,
        raster: Gray,
        engine: &str,
        data: &str,
        end: Instant,
    ) -> Result<(String, bool)> {
        let key = Results::key(engine, raster.width, raster.height, &raster.pixels);
        if let Some(text) = self.results.get(&key) {
            return Ok((text, true));
        }
        let text = clean(&self.raw(raster, engine, data, end, None)?);
        self.results.insert(key, &text);
        Ok((text, false))
    }
    fn raw(
        &mut self,
        raster: Gray,
        engine: &str,
        data: &str,
        end: Instant,
        layout: Option<&mut Layout>,
    ) -> Result<String> {
        // Pure white separators are common in duplex scans. An exactly uniform
        // raster carries no text. Don't spin up a process or a WinRT engine.
        if raster.pixels.iter().all(|v| *v == raster.pixels[0]) {
            return Ok(String::new());
        }
        let result = match engine {
            "paddle" => paddle::recognize(raster, data, end, layout)?,
            "tesseract" => tess::App::locate(data)?.read(raster.pgm(), end, layout)?,
            #[cfg(windows)]
            "windows" => self.windows()?.recognize(raster, end, layout)?,
            #[cfg(not(windows))]
            "windows" => bail!("此平台没有 Windows OCR，请选择 Tesseract"),
            _ => bail!("不支持的 OCR 引擎"),
        };
        ensure!(result.len() <= MAX_TEXT, "本页识别结果过长");
        Ok(result)
    }
}

#[cfg(windows)]
pub(crate) fn extract(
    width: usize,
    height: usize,
    pixels: Vec<u8>,
    engine: &str,
    data: &str,
    with_boxes: bool,
    regular: bool,
) -> Result<Extraction> {
    ensure!(
        width > 0
            && height > 0
            && width <= 2400
            && height <= 2400
            && pixels.len() == width * height,
        "图片尺寸无效"
    );
    let mut raster = Gray {
        width,
        height,
        pixels,
    };
    let mut edge = MAX_EDGE as usize;
    if engine == "windows" {
        edge = native::edge()?.min(MAX_EDGE) as usize;
        ensure!(edge > 0, "系统 OCR 尺寸不可用");
        if width.max(height) > edge {
            let w = (width * edge / width.max(height)).max(1);
            let h = (height * edge / width.max(height)).max(1);
            let mut arr = vec![0; w * h];
            for y in 0..h {
                for x in 0..w {
                    arr[y * w + x] = raster.pixels[(y * height / h) * width + x * width / w]
                }
            }
            raster = Gray {
                width: w,
                height: h,
                pixels: arr,
            };
        }
    }
    let mut batch = Batch::default();
    let end = Instant::now() + BUDGET;
    let windows = engine == "windows";
    let mut layout = Layout::default();
    // One pass in normal use. Retry at the original scale only if the system
    // saw no text on an enhanced image; both calls share one time budget.
    let (prepared, original) = match (windows && !regular)
        .then(|| screen::enhance(&raster, edge))
        .flatten()
    {
        Some(enhanced) => (enhanced, Some(raster)),
        None => (raster, None),
    };
    let mut size = (prepared.width, prepared.height);
    let mut res = batch.raw(
        prepared,
        engine,
        data,
        end,
        (windows || with_boxes).then_some(&mut layout),
    );
    if res.as_ref().is_ok_and(|s| s.trim().is_empty()) && Instant::now() < end {
        if let Some(first) = original {
            size = (first.width, first.height);
            layout.0.clear();
            res = batch.raw(first, engine, data, end, Some(&mut layout));
        }
    }
    release();
    let text = res?;
    Ok(Extraction {
        packed: if windows {
            screen::packed(&text, &layout)
        } else {
            None
        },
        text,
        boxes: if with_boxes { layout.0 } else { Vec::new() },
        width: size.0,
        height: size.1,
    })
}

// Tesseract and Windows OCR often insert spaces between adjacent Hanzi.
// Preserve line breaks and English word boundaries, discard OCR terminators.
fn clean(s: &str) -> String {
    fn han(c: char) -> bool {
        matches!(c as u32,0x3400..=0x9fff|0xf900..=0xfaff|0x20000..=0x323af)
    }
    let mut out = String::with_capacity(s.len());
    for line in s.lines() {
        let mut last = None;
        let mut pending = false;
        for c in line.chars() {
            if c.is_whitespace() {
                pending = true;
                continue;
            }
            if c.is_control() || matches!(c, '\u{200b}' | '\u{feff}') {
                continue;
            }
            if let Some(prev) = last {
                if pending && !(han(prev) && han(c)) {
                    out.push(' ')
                }
            } else if !out.is_empty() {
                out.push('\n')
            }
            out.push(c);
            last = Some(c);
            pending = false;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normalize_cjk_and_latin() {
        assert_eq!(
            clean(" 文 档  OCR   项 目 \r\n\t Perch  test \x0c\n\n"),
            "文档 OCR 项目\nPerch test"
        );
        assert_eq!(clean("  \0\t\n\x0c\u{200b}"), "");
    }
    #[test]
    fn exact_results_are_bounded_and_distinguish_layout_and_engine() {
        let key = Results::key("windows", 2, 1, &[1, 2]);
        let mut results = Results::default();
        results.insert(key, "编号501");
        assert_eq!(results.get(&key).as_deref(), Some("编号501"));
        assert_eq!(results.get(&Results::key("windows", 1, 2, &[1, 2])), None);
        assert_eq!(results.get(&Results::key("paddle", 2, 1, &[1, 2])), None);
        assert_eq!(results.get(&Results::key("windows", 2, 1, &[1, 3])), None);
        let large = Results::key("windows", 2, 1, &[1, 4]);
        results.insert(large, &"x".repeat(32 * 1024 + 1));
        assert_eq!(results.get(&large), None);
        for i in 0..64 {
            results.insert(Results::key("windows", 1, 1, &[i]), "ok");
        }
        assert_eq!(results.0.len(), 64);
        assert_eq!(results.get(&key), None);
    }
    #[test]
    fn homogeneous_pages_are_reused_without_starting_an_engine() -> Result<()> {
        let mut batch = Batch::default();
        for cached in [false, true] {
            assert_eq!(
                batch.run(Gray::blank(), "dummy", "", Instant::now() + BUDGET)?,
                (String::new(), cached)
            );
        }
        Ok(())
    }

    #[test]
    fn raster_and_limits() {
        let frame = crate::parser::PdfFrame {
            width: 2,
            height: 1,
            pixels: vec![0, 0, 0, 42, 255, 255, 255, 255],
            total: 1,
        };
        assert_eq!(
            Gray::from_bgrx(frame).unwrap().pgm(),
            b"P5\n2 1\n255\n\x00\xff"
        );
        assert!(!supported("pdf") && supported("jpeg") && !supported("exe"));
        assert!(probe("unknown", "").is_err());
        assert!(Batch::default()
            .image(Path::new("bad.jpg"), "windows", "")
            .is_err());
    }
}
