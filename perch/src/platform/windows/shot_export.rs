//! Windows save dialog, atomic PNG replacement and clipboard ownership.
use anyhow::{ensure, Context, Result};
use perch_capture::{Destination, Export};
use std::io;
use std::{
    fs,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};
use windows::{
    core::{w, HSTRING},
    Win32::{
        Foundation::{GlobalFree, ERROR_CANCELLED, HANDLE, HWND},
        Storage::FileSystem::{
            MoveFileExW, FILE_ATTRIBUTE_REPARSE_POINT, MOVEFILE_REPLACE_EXISTING,
            MOVEFILE_WRITE_THROUGH,
        },
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
                COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
            },
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT},
            Ole::CF_DIB,
        },
        UI::{
            Shell::{self, Common::COMDLG_FILTERSPEC},
            WindowsAndMessaging::IsWindow,
        },
    },
};

pub(super) fn finish(img: &Export, owner: isize) -> Result<bool> {
    let hwnd = HWND(owner as *mut _);
    ensure!(unsafe { IsWindow(Some(hwnd)).as_bool() }, "截图窗口已关闭");
    if img.destination()? == Destination::Png {
        let Some(path) = choose(hwnd)? else {
            return Ok(false);
        };
        save(img, &path)?;
    } else {
        copy(img, hwnd)?;
    }
    Ok(true)
}

// Called on the export worker. Keep dialog and all COM interfaces in its STA.
fn choose(hwnd: HWND) -> Result<Option<PathBuf>> {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() }
        }
    }
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
        let _sta = Apartment;
        let d: Shell::IFileSaveDialog =
            CoCreateInstance(&Shell::FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
        d.SetOptions(
            d.GetOptions()?
                | Shell::FOS_FORCEFILESYSTEM
                | Shell::FOS_NOCHANGEDIR
                | Shell::FOS_PATHMUSTEXIST
                | Shell::FOS_STRICTFILETYPES
                | Shell::FOS_OVERWRITEPROMPT
                | Shell::FOS_DONTADDTORECENT
                | Shell::FOS_NODEREFERENCELINKS,
        )?;
        d.SetTitle(w!("保存截图"))?;
        d.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: w!("PNG 图片"),
            pszSpec: w!("*.png"),
        }])?;
        d.SetDefaultExtension(w!("png"))?;
        d.SetFileName(w!("Perch 截图.png"))?;
        if let Err(e) = d.Show(Some(hwnd)) {
            if e.code() == ERROR_CANCELLED.to_hresult() {
                return Ok(None);
            }
            return Err(e.into());
        }
        let path = PathBuf::from(webview2_com::take_pwstr(
            d.GetResult()?.GetDisplayName(Shell::SIGDN_FILESYSPATH)?,
        ));
        ensure!(
            path.is_absolute()
                && path
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("png"))
                && path
                    .file_name()
                    .is_some_and(|x| !x.to_string_lossy().contains(':')),
            "请选择 PNG 文件"
        );
        Ok(Some(path))
    }
}

fn stamp(path: &Path) -> Result<Option<(u64, u64, u64)>> {
    match fs::symlink_metadata(path) {
        Ok(m) => {
            ensure!(
                m.is_file()
                    && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0
                    && !m.permissions().readonly(),
                "请选择可写的普通 PNG 文件"
            );
            Ok(Some((
                m.creation_time(),
                m.last_write_time(),
                m.file_size(),
            )))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn save(img: &Export, path: &Path) -> Result<()> {
    let original = stamp(path)?;
    let token = getrandom::u64().map_err(|_| anyhow::anyhow!("无法生成保存文件名"))?;
    let tmp = path.with_file_name(format!(".perch-{token:016x}.tmp"));
    let file = fs::File::create_new(&tmp).context("无法在目标目录创建文件")?;
    struct Pending<'a>(Option<&'a Path>);
    impl Drop for Pending<'_> {
        fn drop(&mut self) {
            if let Some(p) = self.0 {
                let _ = fs::remove_file(p);
            }
        }
    }
    let mut pending = Pending(Some(&tmp));
    {
        let mut out = io::BufWriter::new(file);
        img.write_png(&mut out)
            .context("写入图片失败，请检查磁盘空间")?;
        out.get_ref().sync_all()?;
    }
    // Preserve the previous file until the entire PNG is on disk. Never
    // overwrite a newly created file while exporting to a fresh path.
    ensure!(
        stamp(path)? == original,
        "目标文件已更改，请重新选择保存位置"
    );
    let mut flags = MOVEFILE_WRITE_THROUGH;
    if original.is_some() {
        flags |= MOVEFILE_REPLACE_EXISTING;
    }
    unsafe {
        MoveFileExW(
            &HSTRING::from(tmp.as_os_str()),
            &HSTRING::from(path.as_os_str()),
            flags,
        )
    }
    .context("无法保存截图，请检查文件是否被占用")?;
    pending.0 = None;
    Ok(())
}

struct Clipboard;
impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}
fn copy(img: &Export, hwnd: HWND) -> Result<()> {
    let len = img.dib_len();
    unsafe {
        let mem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, len)?;
        let result = (|| -> Result<()> {
            let ptr = GlobalLock(mem).cast::<u8>();
            ensure!(!ptr.is_null(), "无法分配剪贴板内存");
            let written = img.write_dib(std::slice::from_raw_parts_mut(ptr, len));
            let _ = GlobalUnlock(mem);
            written?;
            for retry in 0..=5 {
                match OpenClipboard(Some(hwnd)) {
                    Ok(()) => break,
                    Err(e) if retry == 5 => return Err(e.into()),
                    Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
                }
            }
            let _clipboard = Clipboard;
            EmptyClipboard()?;
            SetClipboardData(CF_DIB.0 as u32, Some(HANDLE(mem.0)))?;
            Ok(())
        })();
        // Only SetClipboardData success transfers ownership to Windows.
        if result.is_err() {
            let _ = GlobalFree(Some(mem));
        }
        result.context("无法复制截图到剪贴板，请重试")
    }
}
