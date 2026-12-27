//! WinRT desktop adapter. Windows.Media.Ocr availability depends on the OS,
//! installed language packs and package identity. Actually exercise the engine
//! rather than trusting a version string or assuming it is supported by MSI.
use super::{Gray, BUDGET, MAX_TEXT};
use anyhow::{bail, ensure, Context, Result};
use std::{path::Path, time::Instant};
use windows::{
    core::HSTRING,
    Globalization::Language,
    Graphics::Imaging::{
        BitmapAlphaMode, BitmapDecoder, BitmapInterpolationMode, BitmapPixelFormat,
        BitmapTransform, ColorManagementMode, ExifOrientationMode, SoftwareBitmap,
    },
    Media::Ocr::OcrEngine,
    Security::Cryptography::CryptographicBuffer,
    Storage::{FileAccessMode, StorageFile},
    Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
};

struct Apartment;
impl Apartment {
    fn start() -> Result<Self> {
        // SAFETY: called synchronously on the OCR/preview worker, never the UI STA.
        // Every successful initialization (including S_FALSE) is balanced in Drop.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.context("无法初始化 Windows 图像服务")?;
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() }
    }
}

// WinRT operations support a completion callback through IntoFuture. Wait on
// the OCR worker, not a UI apartment, with one deadline across all decode steps.
// Completion may arrive before parking or after cancellation. The waker has
// no reference to our stack or to the bitmap.
struct Ready(std::thread::Thread);
impl std::task::Wake for Ready {
    fn wake(self: std::sync::Arc<Self>) {
        self.0.unpark();
    }
}
fn until<T>(future: impl std::future::Future<Output = T>, end: Instant) -> Option<T> {
    use std::task::{Context, Poll, Waker};
    let wake = Waker::from(std::sync::Arc::new(Ready(std::thread::current())));
    let mut cx = Context::from_waker(&wake);
    let mut task = std::pin::pin!(future);
    loop {
        if let Poll::Ready(result) = task.as_mut().poll(&mut cx) {
            return Some(result);
        }
        std::thread::park_timeout(end.checked_duration_since(Instant::now())?);
    }
}
macro_rules! complete {
    ($op:expr, $until:expr) => {{
        let operation = $op?;
        match until(
            std::future::IntoFuture::into_future(operation.clone()),
            $until,
        ) {
            Some(result) => result?,
            None => {
                let _ = operation.Cancel();
                bail!("系统图片解码或识别超时，已请求取消")
            }
        }
    }};
}

fn engine() -> Result<OcrEngine> {
    let list = OcrEngine::AvailableRecognizerLanguages()
        .context("Windows OCR 不可用，请在「设置 → 增强」选择其他本地引擎")?;
    let count = list.Size()?;
    ensure!(
        count > 0,
        "未安装 OCR 语言包，请在 Windows 语言选项中安装文字识别功能，或选择其他本地引擎"
    );
    for tag in ["zh-Hans-CN", "zh-CN", "zh-Hans", "zh-Hant-TW", "zh-TW"] {
        let Ok(lang) = Language::CreateLanguage(&HSTRING::from(tag)) else {
            continue;
        };
        if OcrEngine::IsLanguageSupported(&lang).unwrap_or(false) {
            if let Ok(e) = OcrEngine::TryCreateFromLanguage(&lang) {
                return Ok(e);
            }
        }
    }
    if let Ok(e) = OcrEngine::TryCreateFromUserProfileLanguages() {
        return Ok(e);
    }
    OcrEngine::TryCreateFromLanguage(&list.GetAt(0)?)
        .context("未能启动 Windows OCR，请在「设置 → 增强」选择其他本地引擎")
}

pub(super) fn edge() -> Result<u32> {
    let _guard = Apartment::start()?;
    Ok(OcrEngine::MaxImageDimension().context("系统文字识别暂不可用，请在「设置 → 增强」选择其他本地引擎")?)
}

pub(super) fn probe() -> Result<String> {
    let _guard = Apartment::start()?;
    let engine = engine()?;
    let tag = engine
        .RecognizerLanguage()?
        .LanguageTag()?
        .to_string_lossy();
    read(&engine, Gray::blank(), Instant::now() + BUDGET, None)
        .context("Windows OCR 试识别失败，请检查语言包或选择其他本地引擎")?;
    let note = if tag.starts_with("zh") {
        ""
    } else {
        "（未启用中文识别，建议改用 Tesseract 中文模型）"
    };
    Ok(format!("Windows OCR · {tag}{note}"))
}

// Bound to its creator thread. Rust drops the engine before uninitializing
// the WinRT apartment. No model stays resident after a pass completes.
pub(super) struct Session {
    engine: OcrEngine,
    edge: u32,
    _apartment: Apartment,
    _thread: std::marker::PhantomData<std::rc::Rc<()>>,
}
impl Session {
    pub(super) fn new() -> Result<Self> {
        let apartment = Apartment::start()?;
        let engine = engine()?;
        let edge = OcrEngine::MaxImageDimension()?;
        ensure!(edge > 0, "系统 OCR 尺寸不可用");
        Ok(Self {
            engine,
            edge,
            _apartment: apartment,
            _thread: Default::default(),
        })
    }
    pub(super) fn edge(&self) -> u32 {
        self.edge
    }
    pub(super) fn recognize(
        &self,
        raster: Gray,
        end: Instant,
        layout: Option<&mut super::Layout>,
    ) -> Result<String> {
        read(&self.engine, raster, end, layout)
    }
}

fn read(
    engine: &OcrEngine,
    raster: Gray,
    end: Instant,
    mut layout: Option<&mut super::Layout>,
) -> Result<String> {
    let max = OcrEngine::MaxImageDimension()? as usize;
    ensure!(
        raster.width <= max && raster.height <= max,
        "本页超出系统 OCR 尺寸，请在「设置 → 增强」选择其他本地引擎"
    );
    let bitmap = {
        let buf = CryptographicBuffer::CreateFromByteArray(&raster.pixels)?;
        SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
            &buf,
            BitmapPixelFormat::Gray8,
            raster.width as i32,
            raster.height as i32,
            BitmapAlphaMode::Ignore,
        )?
    };
    drop(raster);
    let result = complete!(engine.RecognizeAsync(&bitmap), end);
    let lines = result.Lines()?;
    let mut text = String::new();
    for i in 0..lines.Size()? {
        let item = lines.GetAt(i)?;
        let line = item.Text()?.to_string_lossy();
        if let Some(out) = layout.as_deref_mut() {
            // Optional geometry failure must not discard a readable transcript.
            if let Ok(words) = item.Words() {
                for j in 0..words.Size().unwrap_or(0) {
                    let Ok(word) = words.GetAt(j) else { continue };
                    if let (Ok(r), Ok(s)) = (word.BoundingRect(), word.Text()) {
                        out.add(i, [r.X, r.Y, r.Width, r.Height], &s.to_string_lossy());
                    }
                }
            }
        }
        text.push_str(&line);
        text.push('\n');
        ensure!(text.len() <= MAX_TEXT, "系统识别的文字过长");
    }
    Ok(text)
}

fn decode_pixels(
    path: &Path,
    edge: u32,
    end: Instant,
) -> Result<(usize, usize, windows_core::Array<u8>)> {
    let _guard = Apartment::start()?;
    let file = complete!(
        StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_os_str())),
        end
    );
    let stream = complete!(file.OpenAsync(FileAccessMode::Read), end);
    let decoder = complete!(BitmapDecoder::CreateAsync(&stream), end);
    let (w, h) = (decoder.PixelWidth()?, decoder.PixelHeight()?);
    ensure!(
        w > 0 && h > 0 && u64::from(w) * u64::from(h) <= 100_000_000,
        "源图片超出安全解码范围（1 亿像素）"
    );
    let scale = (f64::from(edge) / f64::from(w.max(h))).min(1.0);
    let fit = |n: u32| ((f64::from(n) * scale).round() as u32).max(1);
    let (dw, dh) = (fit(w), fit(h));
    let transform = BitmapTransform::new()?;
    if scale < 1.0 {
        transform.SetScaledWidth(dw)?;
        transform.SetScaledHeight(dh)?;
        transform.SetInterpolationMode(BitmapInterpolationMode::Fant)?;
    }
    let oriented = decoder.OrientedPixelWidth()? != w;
    let (width, height) = if oriented {
        (dh as usize, dw as usize)
    } else {
        (dw as usize, dh as usize)
    };
    let result = complete!(
        decoder.GetPixelDataTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Straight,
            &transform,
            ExifOrientationMode::RespectExifOrientation,
            ColorManagementMode::DoNotColorManage,
        ),
        end
    );
    let source = result.DetachPixelData()?;
    ensure!(
        source.len() == width * height * 4,
        "系统返回的图片尺寸不一致"
    );
    Ok((width, height, source))
}

fn over_white(c: u8, a: u32) -> u8 {
    ((u32::from(c) * a + 255 * (255 - a) + 127) / 255) as u8
}

// OCR converts the detached WinRT pixels in one pass, retaining only a
// grayscale image. Match the preview's per-channel alpha rounding exactly.
pub(super) fn decode_gray(path: &Path, edge: u32, end: Instant) -> Result<Gray> {
    let (width, height, source) = decode_pixels(path, edge, end)?;
    let pixels = source
        .chunks_exact(4)
        .map(|p| {
            let a = u32::from(p[3]);
            if a == 255 {
                super::luma(p)
            } else {
                super::luma(&[
                    over_white(p[0], a),
                    over_white(p[1], a),
                    over_white(p[2], a),
                ])
            }
        })
        .collect();
    Ok(Gray {
        width,
        height,
        pixels,
    })
}

pub(super) fn decode(path: &Path, edge: u32, end: Instant) -> Result<crate::parser::PdfFrame> {
    let (width, height, source) = decode_pixels(path, edge, end)?;
    let mut pixels = source.to_vec();
    drop(source);
    // Composite alpha onto paper. Ignoring alpha turns transparent black text
    // on a transparent background into a completely black OCR input.
    for px in pixels.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a == 255 {
            continue;
        }
        for c in &mut px[..3] {
            *c = over_white(*c, a);
        }
        px[3] = 255;
    }
    Ok(crate::parser::PdfFrame {
        width,
        height,
        pixels,
        total: 1,
    })
}
