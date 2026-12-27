//! Windows built-in codecs. Decode at source size and honor EXIF orientation.
//! Encoders write to the staging file, never to a WebView data URL.
use super::pdf::{check, Frame};
use anyhow::{bail, ensure, Context, Result};
use std::{
    path::Path,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
use windows::{
    core::HSTRING,
    Graphics::Imaging::*,
    Storage::{FileAccessMode, StorageFile},
    Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
};
pub struct Apartment;
impl Apartment {
    pub fn enter() -> Result<Self> {
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.context("图像服务初始化失败")?;
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() }
    }
}
macro_rules! wait {
    ($future:expr,$stop:expr) => {{
        let op = $future?;
        let until = Instant::now() + Duration::from_secs(75);
        while op.Status()?.0 == 0 {
            if check($stop).is_err() || Instant::now() >= until {
                let _ = op.Cancel();
                check($stop)?;
                bail!("等待系统图像服务超时");
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        op.GetResults()?
    }};
}
pub fn decode(path: &Path, stop: &AtomicBool) -> Result<Frame> {
    check(stop)?;
    let file = wait!(
        StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_os_str())),
        stop
    );
    let stream = wait!(file.OpenAsync(FileAccessMode::Read), stop);
    let d = wait!(BitmapDecoder::CreateAsync(&stream), stop);
    let (w, h) = (d.OrientedPixelWidth()?, d.OrientedPixelHeight()?);
    ensure!(
        w > 0 && h > 0 && w <= 32000 && h <= 32000 && w as u64 * h as u64 <= 32_000_000,
        "图片超过 3200 万像素，请先缩小"
    );
    ensure!(d.FrameCount()? == 1, "请使用单帧图片");
    let px = wait!(
        d.GetPixelDataTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Straight,
            &BitmapTransform::new()?,
            ExifOrientationMode::RespectExifOrientation,
            ColorManagementMode::ColorManageToSRgb
        ),
        stop
    );
    let b = px.DetachPixelData()?;
    ensure!(b.len() == w as usize * h as usize * 4, "图像像素数据不完整");
    Ok(Frame {
        w,
        h,
        data: b.to_vec(),
    })
}
pub fn encode(path: &Path, mut f: Frame, fmt: &str, dpi: u32, stop: &AtomicBool) -> Result<()> {
    check(stop)?;
    let png = fmt == "png";
    let id = if png {
        BitmapEncoder::PngEncoderId()?
    } else {
        f.white();
        BitmapEncoder::JpegEncoderId()?
    };
    let file = wait!(
        StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_os_str())),
        stop
    );
    let stream = wait!(file.OpenAsync(FileAccessMode::ReadWrite), stop);
    let e = wait!(BitmapEncoder::CreateAsync(id, &stream), stop);
    let alpha = if png {
        BitmapAlphaMode::Straight
    } else {
        BitmapAlphaMode::Ignore
    };
    e.SetPixelData(
        BitmapPixelFormat::Bgra8,
        alpha,
        f.w,
        f.h,
        dpi as f64,
        dpi as f64,
        &f.data,
    )?;
    drop(f);
    wait!(e.FlushAsync(), stop);
    drop(e);
    ensure!(wait!(stream.FlushAsync(), stop), "系统未能写入图片");
    stream.Close()?;
    Ok(())
}
