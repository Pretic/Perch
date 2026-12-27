//! Native file clipboard and Windows Shell operations. These calls run on a
//! worker, not in the popup's WebView message handler.
use super::*;
use ::windows::{
    core::{implement, HSTRING, PCWSTR},
    Win32::{
        Foundation::{GlobalFree, E_ABORT, HANDLE, HWND},
        Storage::FileSystem::{
            CopyFileW, GetFileInformationByHandle, GetFinalPathNameByHandleW, MoveFileExW,
            BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, MOVEFILE_COPY_ALLOWED,
            MOVEFILE_WRITE_THROUGH,
        },
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
                COINIT_APARTMENTTHREADED,
            },
            DataExchange::{
                CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
                OpenClipboard, SetClipboardData,
            },
            Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
        },
        UI::{
            Shell::{
                DragQueryFileW, FileOperation, IFileOperation, IFileOperationProgressSink,
                IFileOperationProgressSink_Impl, IShellItem, SHCreateItemFromParsingName,
                FOFX_ADDUNDORECORD, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FOF_ALLOWUNDO,
                FOF_NOERRORUI, FOF_NORECURSEREPARSE, FOF_NO_CONNECTED_ELEMENTS,
                FOF_RENAMEONCOLLISION, FOF_WANTNUKEWARNING, HDROP, TSF_DELETE_RECYCLE_IF_POSSIBLE,
            },
            WindowsAndMessaging::IsWindow,
        },
    },
};
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};

pub(super) fn owner(v: &Value) -> Result<isize> {
    let id = v["_owner"].as_i64().context("请从搜索窗口操作文件")? as isize;
    ensure!(
        unsafe { IsWindow(Some(HWND(id as *mut _))).as_bool() },
        "搜索窗口已关闭，请重新选择"
    );
    Ok(id)
}

pub(super) fn identity(p: &Path) -> Result<(u64, u64)> {
    let file = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
        .open(p)
        .context("无法确认文件身份，文件可能已被占用")?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let handle = HANDLE(file.as_raw_handle());
    unsafe { GetFileInformationByHandle(handle, &mut info)? };
    ensure!(
        info.dwFileAttributes & (0x400 | 0x1000 | 0x40000 | 0x400000) == 0,
        "不支持链接或脱机文件"
    );
    // Reject DOS 8.3 aliases and substituted drives that could bypass root
    // comparisons or make a descendant look like a safe paste target.
    let mut actual = vec![0u16; 512];
    let mut n =
        unsafe { GetFinalPathNameByHandleW(handle, &mut actual, FILE_NAME_NORMALIZED) } as usize;
    if n >= actual.len() && n <= 32768 {
        actual.resize(n + 1, 0);
        n = unsafe { GetFinalPathNameByHandleW(handle, &mut actual, FILE_NAME_NORMALIZED) }
            as usize;
    }
    ensure!(n > 0 && n < actual.len(), "无法确认完整的文件路径");
    let final_path = String::from_utf16(&actual[..n])?;
    let canonical = final_path.strip_prefix(r"\\?\").unwrap_or(&final_path);
    ensure!(
        key(Path::new(canonical)) == key(p),
        "请从原始文件路径操作，不支持磁盘别名或短路径"
    );
    Ok((
        info.dwVolumeSerialNumber as u64,
        ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64,
    ))
}

struct Clipboard;
impl Clipboard {
    fn open(owner: isize) -> Result<Self> {
        unsafe { OpenClipboard(Some(HWND(owner as *mut _))) }.context("剪贴板正在使用，请重试")?;
        Ok(Self)
    }
}
impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

const DROP: u32 = 15; // CF_HDROP
pub(super) fn put(owner: isize, paths: &[PathBuf]) -> Result<()> {
    let data = file_drop(paths)?;
    unsafe {
        let mem = GlobalAlloc(GMEM_MOVEABLE, data.len() * 2)?;
        let result = (|| -> Result<()> {
            let ptr = GlobalLock(mem).cast::<u16>();
            ensure!(!ptr.is_null(), "无法分配剪贴板内存");
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
            let _ = GlobalUnlock(mem);
            let _guard = Clipboard::open(owner)?;
            EmptyClipboard()?;
            SetClipboardData(DROP, Some(HANDLE(mem.0)))?;
            Ok(())
        })();
        // Only a successful SetClipboardData transfers memory ownership.
        if result.is_err() {
            let _ = GlobalFree(Some(mem));
        }
        result.context("无法复制文件到剪贴板，请重试")
    }
}

pub(super) fn clipboard(owner: isize) -> Result<Clip> {
    let _guard = Clipboard::open(owner)?;
    unsafe {
        // This HDROP is borrowed from the clipboard. Never call DragFinish.
        let drop = HDROP(
            GetClipboardData(DROP)
                .context("请先复制文件或文件夹，不能粘贴路径文字")?
                .0,
        );
        let count = DragQueryFileW(drop, u32::MAX, None);
        ensure!(
            (1..=BATCH_LIMIT as u32).contains(&count),
            "一次可粘贴 1 至 {BATCH_LIMIT} 项"
        );
        let mut paths = Vec::with_capacity(count as usize);
        let mut units = 0;
        for index in 0..count {
            let n = DragQueryFileW(drop, index, None);
            ensure!((1..=32767).contains(&n), "无法读取剪贴板中的路径");
            units += n as usize + 1;
            ensure!(units <= MAX_UNITS, "路径总长度过大，请分批粘贴");
            let mut buf = vec![0u16; n as usize + 1];
            ensure!(
                DragQueryFileW(drop, index, Some(&mut buf)) == n,
                "无法完整读取剪贴板中的路径"
            );
            paths.push(PathBuf::from(
                String::from_utf16(&buf[..n as usize]).context("无法识别文件名")?,
            ));
        }
        Ok(Clip {
            paths,
            seq: GetClipboardSequenceNumber(),
        })
    }
}

/// Protect redirected Known Folders as well as their ordinary profile names.
pub(super) fn check_known_folders(path: &Path) -> Result<()> {
    use ::windows::Win32::{System::Com::CoTaskMemFree, UI::Shell::*};
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _apartment = Apartment;
        for id in [
            FOLDERID_Desktop,
            FOLDERID_Documents,
            FOLDERID_Downloads,
            FOLDERID_Music,
            FOLDERID_Pictures,
            FOLDERID_Videos,
        ] {
            if let Ok(raw) = SHGetKnownFolderPath(&id, KF_FLAG_DONT_VERIFY, None) {
                let result = raw.to_string();
                CoTaskMemFree(Some(raw.0.cast()));
                ensure!(
                    !below_or_equal(Path::new(&result?), path),
                    "请在资源管理器中管理系统用户文件夹及其上级目录"
                );
            }
        }
    }
    Ok(())
}

// A queued DeleteItem alone does not imply recycling. Decline before the
// actual operation whenever the Shell drops its recycle flag. Demand a new
// Recycle Bin item in the completion event, not just a successful queue.
#[implement(IFileOperationProgressSink)]
struct ShellGuard {
    target: Option<PathBuf>,
    transfer: Arc<Mutex<transfer::Transfer>>,
    source: Snapshot,
    confirmed: Arc<AtomicBool>,
}

use ::windows::core::{Error as WinError, Ref, Result as WinResult, HRESULT};
type Item<'a> = Ref<'a, IShellItem>;

impl ShellGuard {
    fn report(&self, status: HRESULT, created: Item<'_>) -> WinResult<()> {
        let Some(expected) = &self.target else {
            return Ok(());
        };
        let actual = created.as_ref().and_then(|item| unsafe {
            let raw = item
                .GetDisplayName(::windows::Win32::UI::Shell::SIGDN_FILESYSPATH)
                .ok()?;
            Some(PathBuf::from(webview2_com::take_pwstr(raw)))
        });
        self.transfer
            .lock()
            .map_err(|_| WinError::from_hresult(E_ABORT))?
            .record(expected, status.0 == 0, actual);
        Ok(())
    }
}

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for ShellGuard_Impl {
    fn PreDeleteItem(&self, flags: u32, _: Item<'_>) -> WinResult<()> {
        if self.target.is_some() {
            return Ok(());
        }
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0
            || self.source.unchanged(false).is_err()
        {
            return Err(WinError::from_hresult(E_ABORT));
        }
        Ok(())
    }
    fn PostDeleteItem(
        &self,
        _: u32,
        _: Item<'_>,
        status: HRESULT,
        recycled: Item<'_>,
    ) -> WinResult<()> {
        self.confirmed
            .store(status.0 == 0 && !recycled.is_null(), SeqCst);
        Ok(())
    }
    fn StartOperations(&self) -> WinResult<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> WinResult<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Item<'_>, _: &PCWSTR) -> WinResult<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        _: Item<'_>,
        _: &PCWSTR,
        _: HRESULT,
        _: Item<'_>,
    ) -> WinResult<()> {
        Ok(())
    }
    fn PreMoveItem(&self, _: u32, _: Item<'_>, _: Item<'_>, _: &PCWSTR) -> WinResult<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Item<'_>,
        _: Item<'_>,
        _: &PCWSTR,
        status: HRESULT,
        created: Item<'_>,
    ) -> WinResult<()> {
        self.report(status, created)
    }
    fn PreCopyItem(&self, _: u32, _: Item<'_>, _: Item<'_>, _: &PCWSTR) -> WinResult<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Item<'_>,
        _: Item<'_>,
        _: &PCWSTR,
        status: HRESULT,
        created: Item<'_>,
    ) -> WinResult<()> {
        self.report(status, created)
    }
    fn PreNewItem(&self, _: u32, _: Item<'_>, _: &PCWSTR) -> WinResult<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Item<'_>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Item<'_>,
    ) -> WinResult<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> WinResult<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> WinResult<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> WinResult<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> WinResult<()> {
        Ok(())
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}
fn shell_operation(owner: isize, job: &Job) -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .context("无法初始化 Windows 文件服务")?;
        let _apartment = Apartment;
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
        op.SetOwnerWindow(HWND(owner as *mut _))?;
        let item: IShellItem =
            SHCreateItemFromParsingName(&HSTRING::from(text(&job.source.path)?), None)?;
        let common = FOF_NO_CONNECTED_ELEMENTS
            | FOF_NORECURSEREPARSE
            | FOF_NOERRORUI
            | FOFX_EARLYFAILURE
            | FOFX_ADDUNDORECORD;
        let confirmed = Arc::new(AtomicBool::new(false));
        let transfer = Arc::new(Mutex::new(transfer::Transfer::default()));
        let sink: IFileOperationProgressSink = ShellGuard {
            target: job.target.clone(),
            transfer: transfer.clone(),
            source: job.source.clone(),
            confirmed: confirmed.clone(),
        }
        .into();
        if job.action == Action::Trash {
            op.SetOperationFlags(
                common | FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE | FOF_WANTNUKEWARNING,
            )?;
            op.DeleteItem(&item, &sink)?;
        } else {
            op.SetOperationFlags(common | FOF_RENAMEONCOLLISION)?;
            let dest = job.dest.as_ref().context("请选择目标文件夹")?;
            let dir: IShellItem =
                SHCreateItemFromParsingName(&HSTRING::from(text(&dest.path)?), None)?;
            dest.unchanged(true)?;
            vacant(job.target.as_deref().context("目标不可用")?)?;
            job.source.unchanged(false)?;
            if job.action == Action::Paste {
                op.CopyItem(&item, &dir, PCWSTR::null(), &sink)?;
            } else {
                op.MoveItem(&item, &dir, PCWSTR::null(), &sink)?;
            }
        }
        op.PerformOperations()
            .context(if job.action == Action::Trash {
                "Windows 未能移入回收站，请刷新后检查原文件"
            } else {
                "Windows 未能完成文件夹操作，请核对原文件与目标文件夹"
            })?;
        ensure!(
            !op.GetAnyOperationsAborted()?.as_bool(),
            "操作已取消或未全部完成，请核对文件"
        );
        if job.action == Action::Trash {
            ensure!(
                confirmed.load(SeqCst),
                "Windows 未确认回收，请检查原位置和回收站"
            );
        } else {
            transfer
                .lock()
                .map_err(|_| anyhow::anyhow!("操作结果不可用，请核对文件夹"))?
                .verify()?;
        }
        Ok(())
    }
}

pub(super) fn run(owner: isize, job: &Job) -> Result<()> {
    // A same-volume folder move is one non-overwriting filesystem rename.
    // Use the Shell only when recursive copy / cross-volume work is needed.
    let rename = job.action == Action::Move
        && job
            .dest
            .as_ref()
            .is_some_and(|d| d.identity.0 == job.source.identity.0);
    if job.action == Action::Trash || job.source.folder && !rename {
        shell_operation(owner, job)?;
    } else {
        let target = job.target.as_ref().context("目标不可用")?;
        let src = HSTRING::from(text(&job.source.path)?);
        let to = HSTRING::from(text(target)?);
        unsafe {
            if job.action == Action::Paste {
                CopyFileW(&src, &to, true).context("无法复制，目标可能重名或无权限")?;
            } else {
                // No MOVEFILE_REPLACE_EXISTING. For cross-volume moves Windows
                // can report success after only a copy, so recheck below.
                MoveFileExW(&src, &to, MOVEFILE_COPY_ALLOWED | MOVEFILE_WRITE_THROUGH)
                    .context("无法移动，文件可能被占用、目标重名或无权限")?;
            }
        }
    }
    if job.action == Action::Move {
        ensure!(
            matches!(job.source.path.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound),
            "原位置仍可能保留此项目，请核对原文件和目标文件夹"
        );
    }
    if let Some(target) = &job.target {
        ensure!(
            target.is_dir() && job.source.folder || target.is_file() && !job.source.folder,
            "未找到目标，请在资源管理器中确认操作结果"
        );
    }
    Ok(())
}
