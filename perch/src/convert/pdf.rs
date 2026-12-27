//! Local fixed-layout conversion. The converter process is single-job, so PDFium
//! is initialized once per file here. Never hold the resident searcher's lock.
use anyhow::{bail, ensure, Context, Result};
use flate2::{write::ZlibEncoder, Compression};
use std::{
    ffi::{c_void, CString},
    fs::File,
    io::{Seek, Write},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

pub(super) struct Frame {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}
impl Frame {
    pub fn white(&mut self) {
        for p in self.data.chunks_exact_mut(4) {
            let a = p[3] as u32;
            if a < 255 {
                for c in &mut p[..3] {
                    *c = ((*c as u32 * a + 255 * (255 - a) + 127) / 255) as u8;
                }
                p[3] = 255;
            }
        }
    }
}
pub(super) fn check(cancel: &AtomicBool) -> Result<()> {
    ensure!(!cancel.load(Ordering::Relaxed), "转换已取消");
    Ok(())
}
// A streaming PDF writer for image pages. Explicit page-sized resources,
// indirect stream lengths, no file attachments or active content. The writer
// never retains previous rasters, even when merging a large selection.
pub(super) struct Writer {
    out: File,
    offsets: Vec<u64>,
    count: usize,
}
impl Writer {
    pub fn new(mut out: File, count: usize) -> Result<Self> {
        ensure!((1..=128).contains(&count), "请添加 1 至 128 张图片");
        out.write_all(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n")?;
        let mut s = Self {
            out,
            offsets: vec![0],
            count,
        };
        s.object()?;
        writeln!(s.out, "<< /Type /Catalog /Pages 2 0 R >>\nendobj")?;
        s.object()?;
        write!(s.out, "<< /Type /Pages /Count {count} /Kids [")?;
        for i in 0..count {
            write!(s.out, "{} 0 R ", 3 + i * 4)?;
        }
        writeln!(s.out, "] >>\nendobj")?;
        Ok(s)
    }
    fn object(&mut self) -> Result<()> {
        let id = self.offsets.len();
        let off = self.out.stream_position()?;
        ensure!(off < 10_000_000_000, "合并文件过大，请分批导出");
        self.offsets.push(off);
        writeln!(self.out, "{id} 0 obj")?;
        Ok(())
    }
    pub fn page(&mut self, mut f: Frame, cancel: &AtomicBool) -> Result<()> {
        let id = self.offsets.len();
        let (w, h) = (f.w, f.h);
        ensure!(
            w > 0 && h > 0 && w as u64 * h as u64 * 4 == f.data.len() as u64,
            "图片数据不完整"
        );
        let (pw, ph) = if w > h { (842, 595) } else { (595, 842) };
        let scale = (pw as f64 / w as f64).min(ph as f64 / h as f64);
        let (x, y) = (w as f64 * scale, h as f64 * scale);
        let ops = format!(
            "q\n{x:.5} 0 0 {y:.5} {:.5} {:.5} cm\n/Im Do\nQ\n",
            (pw as f64 - x) / 2.,
            (ph as f64 - y) / 2.
        );
        self.object()?;
        writeln!(self.out,"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {pw} {ph}] /Resources << /XObject << /Im {} 0 R >> >> /Contents {} 0 R >>\nendobj",id+2,id+1)?;
        self.object()?;
        writeln!(
            self.out,
            "<< /Length {} >>\nstream\n{ops}endstream\nendobj",
            ops.len()
        )?;
        self.object()?;
        writeln!(self.out,"<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /Length {} 0 R >>\nstream",id+3)?;
        let start = self.out.stream_position()?;
        f.white();
        let mut z = ZlibEncoder::new(&mut self.out, Compression::fast());
        let mut row = vec![0u8; w as usize * 3];
        for scan in f.data.chunks_exact(4 * w as usize) {
            check(cancel)?;
            for (src, dst) in scan.chunks_exact(4).zip(row.chunks_exact_mut(3)) {
                dst.copy_from_slice(&[src[2], src[1], src[0]]);
            }
            z.write_all(&row)?;
        }
        z.finish()?;
        let len = self.out.stream_position()? - start;
        writeln!(self.out, "\nendstream\nendobj")?;
        self.object()?;
        writeln!(self.out, "{len}\nendobj")?;
        Ok(())
    }
    pub fn finish(mut self) -> Result<()> {
        ensure!(self.offsets.len() == 3 + self.count * 4, "合并页数不一致");
        let pos = self.out.stream_position()?;
        let size = self.offsets.len();
        writeln!(self.out, "xref\n0 {size}\n0000000000 65535 f ")?;
        for off in self.offsets.iter().skip(1) {
            writeln!(self.out, "{off:010} 00000 n ")?;
        }
        writeln!(
            self.out,
            "trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{pos}\n%%EOF"
        )?;
        self.out.sync_all()?;
        Ok(())
    }
}

pub(super) fn pages(input: &str, total: i32) -> Result<Vec<i32>> {
    ensure!(total > 0, "没有可导出的页面");
    let cleaned = input.replace('，', ",");
    let text = cleaned.trim();
    if text.is_empty() {
        ensure!(total <= 5000, "单次最多 5000 页，请指定页码范围");
        return Ok((1..=total).collect());
    }
    let mut result = std::collections::BTreeSet::new();
    let parse = |s: &str| -> Result<i32> {
        let n = s.trim().parse::<i32>().context("页码示例：1,3-5")?;
        ensure!(
            (1..=total).contains(&n),
            "页码超出范围，本文件共 {total} 页"
        );
        Ok(n)
    };
    for part in text.split(',') {
        let (a, b) = part.split_once('-').unwrap_or((part, part));
        let (a, b) = (parse(a)?, parse(b)?);
        ensure!(
            a <= b && b - a < 5000,
            "请按从小到大填写页码，每次最多 5000 页"
        );
        result.extend(a..=b);
        ensure!(result.len() <= 5000, "单次最多导出 5000 页");
    }
    Ok(result.into_iter().collect())
}
type Handle = *mut c_void;
type Close = unsafe extern "system" fn(Handle);
struct Owned(Handle, Close);
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { (self.1)(self.0) }
    }
}
struct Session(unsafe extern "system" fn());
impl Drop for Session {
    fn drop(&mut self) {
        unsafe { (self.0)() }
    }
}

pub(super) fn render(
    path: &Path,
    dpi: u32,
    range: &str,
    cancel: &AtomicBool,
    mut output: impl FnMut(i32, usize, usize, Frame) -> Result<()>,
) -> Result<()> {
    let libpath = std::env::current_exe()?
        .parent()
        .context("无法定位应用")?
        .join("runtime")
        .join(if cfg!(windows) {
            "pdfium.dll"
        } else {
            "libpdfium.so"
        });
    let name = CString::new(path.to_str().context("文件名无效")?)?;
    ensure!(matches!(dpi, 96 | 150 | 200 | 300), "分辨率无效");
    // SAFETY: declarations correspond to fpdfview.h. All symbols resolve
    // before initialization. Drop order is bitmap, page, document, runtime, DLL.
    unsafe {
        let lib = libloading::Library::new(libpath).context("未找到 PDFium 组件")?;
        macro_rules! sym {
            ($name:literal,$t:ty) => {
                *lib.get::<$t>(concat!($name, "\0").as_bytes())?
            };
        }
        let init = sym!("FPDF_InitLibrary", unsafe extern "system" fn());
        let finish = sym!("FPDF_DestroyLibrary", unsafe extern "system" fn());
        let open = sym!(
            "FPDF_LoadDocument",
            unsafe extern "system" fn(*const i8, *const i8) -> Handle
        );
        let close = sym!("FPDF_CloseDocument", Close);
        let count = sym!(
            "FPDF_GetPageCount",
            unsafe extern "system" fn(Handle) -> i32
        );
        let form = sym!("FPDF_GetFormType", unsafe extern "system" fn(Handle) -> i32);
        let load = sym!(
            "FPDF_LoadPage",
            unsafe extern "system" fn(Handle, i32) -> Handle
        );
        let end = sym!("FPDF_ClosePage", Close);
        let width = sym!(
            "FPDF_GetPageWidthF",
            unsafe extern "system" fn(Handle) -> f32
        );
        let height = sym!(
            "FPDF_GetPageHeightF",
            unsafe extern "system" fn(Handle) -> f32
        );
        let bitmap = sym!(
            "FPDFBitmap_CreateEx",
            unsafe extern "system" fn(i32, i32, i32, Handle, i32) -> Handle
        );
        let destroy = sym!("FPDFBitmap_Destroy", Close);
        let draw = sym!(
            "FPDF_RenderPageBitmap",
            unsafe extern "system" fn(Handle, Handle, i32, i32, i32, i32, i32, i32)
        );
        init();
        let _session = Session(finish);
        let doc = open(name.as_ptr(), std::ptr::null());
        if doc.is_null() {
            bail!("PDF 无法打开，请检查是否损坏或加密")
        }
        let doc = Owned(doc, close);
        ensure!(
            form(doc.0) == 0,
            "PDF 含交互表单或签章域，请先用原应用导出扁平化副本，以免漏掉内容"
        );
        let list = pages(range, count(doc.0))?;
        for (i, &page) in list.iter().enumerate() {
            check(cancel)?;
            let pg = load(doc.0, page - 1);
            ensure!(!pg.is_null(), "无法打开第 {page} 页");
            let pg = Owned(pg, end);
            let px = |pt: f32| (pt as f64 * dpi as f64 / 72.).round() as u32;
            let (w, h) = (px(width(pg.0)), px(height(pg.0)));
            ensure!(
                w > 0 && h > 0 && w <= 32000 && h <= 32000 && w as u64 * h as u64 <= 32_000_000,
                "第 {page} 页像素过大，请降低分辨率"
            );
            let mut data = vec![255u8; w as usize * h as usize * 4];
            let bm = bitmap(
                w as i32,
                h as i32,
                3,
                data.as_mut_ptr().cast(),
                w as i32 * 4,
            );
            ensure!(!bm.is_null(), "页面内存不足");
            let bm = Owned(bm, destroy);
            // FPDF_ANNOT draws annotation appearances, but not interactive forms.
            draw(bm.0, pg.0, 0, 0, w as i32, h as i32, 0, 1);
            drop(bm);
            drop(pg);
            for p in data.chunks_exact_mut(4) {
                p[3] = 255;
            }
            check(cancel)?;
            output(page, i + 1, list.len(), Frame { w, h, data })?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn page_ranges() {
        assert_eq!(pages("2，1,2, 4-5", 5).unwrap(), vec![1, 2, 4, 5]);
        for q in ["0", "1-6", "5-4", "3-", "-2", ",", "1.3", "1,"] {
            assert!(pages(q, 5).is_err())
        }
        assert!(pages("", 6000).is_err());
        assert_eq!(pages("5050", 6000).unwrap(), vec![5050]);
    }
    #[test]
    fn cancel_and_alpha() {
        let mut f = Frame {
            w: 2,
            h: 1,
            data: vec![1, 2, 3, 0, 40, 50, 60, 255],
        };
        f.white();
        assert_eq!(f.data, vec![255, 255, 255, 255, 40, 50, 60, 255]);
        assert!(check(&AtomicBool::new(true)).is_err());
    }
    #[test]
    fn merge_render_roundtrip() {
        if std::env::var_os("PERCH_PDF_ROUNDTRIP").is_none() {
            return;
        }
        let path = std::env::temp_dir().join(format!("Perch-转换验证-{}.pdf", std::process::id()));
        let cancel = AtomicBool::new(false);
        let mut pdf = Writer::new(File::create_new(&path).unwrap(), 2).unwrap();
        for (w, h) in [(16, 10), (10, 16)] {
            pdf.page(
                Frame {
                    w,
                    h,
                    data: [0, 0, 255, 255].repeat((w * h) as usize),
                },
                &cancel,
            )
            .unwrap();
        }
        pdf.finish().unwrap();
        let mut done = 0;
        render(&path, 150, "", &cancel, |n, _, count, f| {
            assert_eq!(count, 2);
            assert_eq!(f.w > f.h, n == 1);
            let idx = 4 * ((f.h / 2 * f.w + f.w / 2) as usize);
            assert_eq!(&f.data[idx..idx + 4], &[0, 0, 255, 255]);
            done += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(done, 2);
        std::fs::remove_file(path).unwrap();
    }
}
