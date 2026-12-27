use super::*;
use libloading::Library;
use std::{
    ffi::{c_char, c_int, c_ulong, c_void, CString},
    sync::Mutex,
};
type Handle = *mut c_void;
type Close = unsafe extern "system" fn(Handle);
type Shutdown = unsafe extern "system" fn();
struct PageResource(Handle, Close);
impl Drop for PageResource {
    fn drop(&mut self) {
        unsafe { (self.1)(self.0) }
    }
}
// All PDFium calls, including creation/destruction, are serialized across
// previews, text extraction and background OCR. A document can remain open
// across a bounded group of pages without holding this gate during inference.
struct Runtime {
    library: Option<Library>,
    active: usize,
}
static LIB: Mutex<Runtime> = Mutex::new(Runtime {
    library: None,
    active: 0,
});

/// A caller-owned, thread-bound PDF document. It never shares raw handles or
/// borrows any of the returned bitmaps. Drop before yielding to another file.
pub struct PdfDocument {
    doc: Handle,
    pages: c_int,
    open_page: OpenPage,
    close_page: Close,
    close_document: Close,
    shutdown: Shutdown,
}

impl Drop for PdfDocument {
    fn drop(&mut self) {
        let mut lock = LIB.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the last open document owns the final library shutdown.
        // All page handles are scoped to with() and destroyed under LIB.
        unsafe {
            (self.close_document)(self.doc);
            lock.active -= 1;
            if lock.active == 0 {
                (self.shutdown)();
            }
        }
    }
}
macro_rules! sym {
    ($lib:ident,$name:literal,$sig:ty) => {
        *$lib
            .get::<$sig>(concat!($name, "\0").as_bytes())
            .context("PDF 组件版本不兼容")?
    };
}

type OpenPage = unsafe extern "system" fn(Handle, c_int) -> Handle;
// All paths are relative to the executable. Never try a bare library name.
fn module_path(exe: &Path) -> Result<std::path::PathBuf> {
    let dir = exe
        .parent()
        .filter(|p| p.is_absolute())
        .context("无法定位程序目录")?;
    let filename = libloading::library_filename("pdfium");
    #[cfg(target_os = "macos")]
    if let Some(frameworks) = app_frameworks(dir) {
        return Ok(frameworks.join(filename));
    }
    Ok(dir.join("runtime").join(filename))
}

#[cfg(any(target_os = "macos", test))]
fn app_frameworks(dir: &Path) -> Option<std::path::PathBuf> {
    let contents = dir.parent()?;
    let bundle = contents.parent()?;
    (dir.ends_with("Contents/MacOS") && bundle.extension()? == "app")
        .then(|| contents.join("Frameworks"))
}

impl PdfDocument {
    pub fn open(path: &Path) -> Result<Self> {
        let name = CString::new(path.to_str().context("PDF 文件路径编码无效")?)?;
        let mut lock = LIB
            .lock()
            .map_err(|_| anyhow::anyhow!("PDF 解析服务异常，请重启程序"))?;
        // SAFETY: ABI declarations follow the bundled PDFium fpdfview.h and fpdf_text.h.
        // The library, document, page and text page are kept alive until dependent
        // handles have been freed. The file name is UTF-8 and NUL-terminated.
        unsafe {
            if lock.library.is_none() {
                let module = module_path(&std::env::current_exe()?)?;
                lock.library =
                    Some(Library::new(module).context("无法加载 PDF 组件，请完整解压程序包")?);
            }
            let lib = lock.library.as_ref().unwrap();
            let init = sym!(lib, "FPDF_InitLibrary", Shutdown);
            let destroy = sym!(lib, "FPDF_DestroyLibrary", Shutdown);
            let load = sym!(
                lib,
                "FPDF_LoadDocument",
                unsafe extern "system" fn(*const c_char, *const c_char) -> Handle
            );
            let error = sym!(
                lib,
                "FPDF_GetLastError",
                unsafe extern "system" fn() -> c_ulong
            );
            let close = sym!(lib, "FPDF_CloseDocument", Close);
            let count = sym!(
                lib,
                "FPDF_GetPageCount",
                unsafe extern "system" fn(Handle) -> c_int
            );
            let open_page = sym!(
                lib,
                "FPDF_LoadPage",
                unsafe extern "system" fn(Handle, c_int) -> Handle
            );
            let close_page = sym!(lib, "FPDF_ClosePage", Close);
            if lock.active == 0 {
                init();
            }
            let doc = load(name.as_ptr(), std::ptr::null());
            if doc.is_null() {
                let reason = error();
                if lock.active == 0 {
                    destroy();
                }
                match reason {
                    4 => bail!("PDF 需要密码"),
                    2 => bail!("无法打开 PDF 文件"),
                    _ => bail!("PDF 无法读取，文件可能损坏或加密"),
                }
            }
            let pages = count(doc);
            if pages < 0 {
                close(doc);
                if lock.active == 0 {
                    destroy();
                }
                bail!("PDF 页数无效");
            }
            lock.active += 1;
            Ok(Self {
                doc,
                pages,
                open_page,
                close_page,
                close_document: close,
                shutdown: destroy,
            })
        }
    }
    pub fn pages(&self) -> i32 {
        self.pages
    }
    fn with<T>(
        &self,
        run: impl FnOnce(&Library, Handle, c_int, OpenPage, Close) -> Result<T>,
    ) -> Result<T> {
        let lock = LIB
            .lock()
            .map_err(|_| anyhow::anyhow!("PDF 解析服务异常，请重启程序"))?;
        run(
            lock.library.as_ref().unwrap(),
            self.doc,
            self.pages,
            self.open_page,
            self.close_page,
        )
    }
}
pub(super) fn read(path: &Path, out: &mut Collector) -> Result<()> {
    let document = PdfDocument::open(path)?;
    // SAFETY: the document keeps the runtime loaded. Resolve the API once,
    // and invoke it only inside with(), including page-handle destruction.
    let (open_text, close_text, char_count, get) = document.with(|lib, _, _, _, _| unsafe {
        let open_text = sym!(
            lib,
            "FPDFText_LoadPage",
            unsafe extern "system" fn(Handle) -> Handle
        );
        let close_text = sym!(lib, "FPDFText_ClosePage", Close);
        let char_count = sym!(
            lib,
            "FPDFText_CountChars",
            unsafe extern "system" fn(Handle) -> c_int
        );
        let get = sym!(
            lib,
            "FPDFText_GetText",
            unsafe extern "system" fn(Handle, c_int, c_int, *mut u16) -> c_int
        );
        Ok((open_text, close_text, char_count, get))
    })?;
    let pages = document.pages();
    let mut buf = Vec::new();
    let limit = if sampling() { pages.min(12) } else { pages };
    for i in 0..limit {
        sample_checkpoint()?;
        // Never take the global PDFium mutex across UTF-16 processing,
        // callbacks, spill I/O or a whole multi-page document. Other workers
        // may preview another file, and a callback may reenter this library.
        let chars = document.with(|_, doc, _, open_page, close_page| unsafe {
            sample_checkpoint()?;
            let page = open_page(doc, i);
            ensure!(!page.is_null(), "PDF 第 {} 页无法打开", i + 1);
            let page = PageResource(page, close_page);
            let text = open_text(page.0);
            ensure!(!text.is_null(), "PDF 第 {} 页无法解析", i + 1);
            let text = PageResource(text, close_text);
            let n = char_count(text.0);
            ensure!(
                (0..=1_000_000).contains(&n),
                "PDF 第 {} 页文字数量异常",
                i + 1
            );
            if n == 0 {
                return Ok(0);
            }
            buf.resize(n as usize + 1, 0u16);
            let len = get(text.0, 0, n, buf.as_mut_ptr());
            ensure!(len >= 0 && len <= n + 1, "PDF 第 {} 页文字读取失败", i + 1);
            Ok((len as usize).saturating_sub(1))
        })?;
        if chars == 0 {
            continue;
        }
        let raw = String::from_utf16_lossy(&buf[..chars]);
        let raw = raw.replace('\0', "");
        let loc = format!("第 {} 页", i + 1);
        // Join CJK text broken by PDF line wrapping. Preserve Latin word boundaries.
        let mut joined = String::with_capacity(raw.len());
        for line in raw.lines().map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(last) = joined.chars().next_back() {
                if !is_cjk(last) || !is_cjk(line.chars().next().unwrap()) {
                    joined.push('\n');
                }
            }
            joined.push_str(line);
        }
        out.add(&loc, &joined)?;
        out.flush()?;
    }
    Ok(())
}

pub(super) fn count(path: &Path) -> Result<i32> {
    Ok(PdfDocument::open(path)?.pages())
}
pub(super) fn image_pages(path: &Path, candidates: &[i32]) -> Result<Vec<i32>> {
    PdfDocument::open(path)?.image_pages(candidates)
}
pub(super) fn render(
    path: &Path,
    number: i32,
    max_width: f64,
    max_height: f64,
) -> Result<PdfFrame> {
    PdfDocument::open(path)?.render(number, max_width, max_height)
}

impl PdfDocument {
    pub fn image_pages(&self, candidates: &[i32]) -> Result<Vec<i32>> {
        self.with(|lib, doc, pages, open_page, close_page| unsafe {
            let width = sym!(
                lib,
                "FPDF_GetPageWidthF",
                unsafe extern "system" fn(Handle) -> f32
            );
            let height = sym!(
                lib,
                "FPDF_GetPageHeightF",
                unsafe extern "system" fn(Handle) -> f32
            );
            let count = sym!(
                lib,
                "FPDFPage_CountObjects",
                unsafe extern "system" fn(Handle) -> c_int
            );
            let object = sym!(
                lib,
                "FPDFPage_GetObject",
                unsafe extern "system" fn(Handle, c_int) -> Handle
            );
            let kind = sym!(
                lib,
                "FPDFPageObj_GetType",
                unsafe extern "system" fn(Handle) -> c_int
            );
            let bounds = sym!(
                lib,
                "FPDFPageObj_GetBounds",
                unsafe extern "system" fn(Handle, *mut f32, *mut f32, *mut f32, *mut f32) -> c_int
            );
            let mut scans = Vec::new();
            for &n in candidates {
                if !(1..=pages).contains(&n) {
                    continue;
                }
                let page = open_page(doc, n - 1);
                if page.is_null() {
                    continue;
                }
                let page = PageResource(page, close_page);
                let (w, h) = (width(page.0), height(page.0));
                if !w.is_finite() || !h.is_finite() || w <= 0. || h <= 0. {
                    continue;
                }
                // FPDF_PAGEOBJ_IMAGE. Ignore small logos on divider pages.
                for i in 0..count(page.0).min(8192) {
                    let obj = object(page.0, i);
                    if obj.is_null() || kind(obj) != 3 {
                        continue;
                    }
                    let (mut x, mut y, mut r, mut t) = (0., 0., 0., 0.);
                    if bounds(obj, &mut x, &mut y, &mut r, &mut t) == 0 {
                        continue;
                    }
                    let area = (r.min(w) - x.max(0.)).max(0.) * (t.min(h) - y.max(0.)).max(0.);
                    if area >= 0.20 * w * h {
                        scans.push(n);
                        break;
                    }
                }
            }
            Ok(scans)
        })
    }
    pub fn ocr_page(&self, number: i32) -> Result<PdfFrame> {
        self.render(number, 2400.0, 2400.0)
    }
    fn render(&self, number: i32, max_width: f64, max_height: f64) -> Result<PdfFrame> {
        self.with(|lib, doc, pages, open_page, close_page| unsafe {
            ensure!((1..=pages).contains(&number), "PDF 页码超出范围");
            let get_width = sym!(
                lib,
                "FPDF_GetPageWidthF",
                unsafe extern "system" fn(Handle) -> f32
            );
            let get_height = sym!(
                lib,
                "FPDF_GetPageHeightF",
                unsafe extern "system" fn(Handle) -> f32
            );
            let create = sym!(
                lib,
                "FPDFBitmap_CreateEx",
                unsafe extern "system" fn(c_int, c_int, c_int, *mut c_void, c_int) -> Handle
            );
            let destroy = sym!(lib, "FPDFBitmap_Destroy", Close);
            let draw = sym!(
                lib,
                "FPDF_RenderPageBitmap",
                unsafe extern "system" fn(Handle, Handle, c_int, c_int, c_int, c_int, c_int, c_int)
            );
            let page = open_page(doc, number - 1);
            ensure!(!page.is_null(), "PDF 第 {} 页无法打开", number);
            let page = PageResource(page, close_page);
            let (w, h) = (get_width(page.0) as f64, get_height(page.0) as f64);
            ensure!(
                w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0,
                "PDF 页面尺寸无效"
            );
            let scale = (max_width / w).min(max_height / h);
            let width = (w * scale).round().clamp(1.0, max_width) as usize;
            let height = (h * scale).round().clamp(1.0, max_height) as usize;
            // FPDFBitmap_BGRx = 3. The application owns and initializes the
            // buffer. Destroy the bitmap before handing the bytes back. No
            // forms, document actions, annotation overlays or link handling.
            let mut pixels = vec![255u8; width * height * 4];
            let bitmap = create(
                width as c_int,
                height as c_int,
                3,
                pixels.as_mut_ptr().cast(),
                (width * 4) as c_int,
            );
            ensure!(!bitmap.is_null(), "无法创建 PDF 页面预览");
            let bitmap = PageResource(bitmap, destroy);
            draw(
                bitmap.0,
                page.0,
                0,
                0,
                width as c_int,
                height as c_int,
                0,
                0,
            );
            drop(bitmap);
            Ok(PdfFrame {
                width,
                height,
                pixels,
                total: pages,
            })
        })
    }
}
fn is_cjk(c: char) -> bool {
    matches!(c,'\u{3400}'..='\u{9fff}'|'\u{f900}'..='\u{faff}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_layout_uses_native_pdfium_name() -> Result<()> {
        let root = std::env::temp_dir().canonicalize()?.join("Perch-portable");
        let path = module_path(&root.join("Perch"))?;
        #[cfg(windows)]
        assert_eq!(path, root.join("runtime/pdfium.dll"));
        #[cfg(target_os = "linux")]
        assert_eq!(path, root.join("runtime/libpdfium.so"));
        #[cfg(target_os = "macos")]
        assert_eq!(path, root.join("runtime/libpdfium.dylib"));
        assert!(module_path(Path::new("Perch")).is_err());
        Ok(())
    }

    #[test]
    fn frameworks_only_in_native_bundle() {
        let root = Path::new("Perch.app/Contents");
        assert_eq!(
            app_frameworks(&root.join("MacOS")),
            Some(root.join("Frameworks"))
        );
        assert_eq!(app_frameworks(Path::new("another/Contents/MacOS")), None);
        assert_eq!(app_frameworks(Path::new("Perch.app/MacOS")), None);
    }
}
