//! Windows 11 host. Only the UI thread touches WebView2/COM interfaces.
//! Win32 messages are wake-ups, never pointers to caller-controlled memory.
#![allow(unsafe_op_in_unsafe_fn)]
use crate::fileops::receipt;
use crate::layout::{self, size_for, work_area};
use crate::App;
#[path = "backdrop.rs"]
mod backdrop;
#[path = "sticky.rs"]
mod sticky;
#[path = "overlay.rs"]
mod overlay;
#[path = "../../studio.rs"]
mod studio;
#[path = "theme_links.rs"]
mod theme_links;
use anyhow::{bail, ensure, Context, Result};
use overlay::*;
use serde_json::{json, Value};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    mem::size_of,
    path::Path,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::Duration,
};
use webview2_com::{
    take_pwstr, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, Microsoft::Web::WebView2::Win32::*,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, ProcessFailedEventHandler, WebMessageReceivedEventHandler,
};
use windows::{
    core::{w, Interface, Owned, HSTRING, PCWSTR, PWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::{COLOR_WINDOW, HBRUSH, MONITOR_DEFAULTTONEAREST},
        System::{
            Com::*,
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            LibraryLoader::GetModuleHandleW,
            Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
            Threading::CreateMutexW,
        },
        UI::{
            HiDpi::*,
            Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, MOD_NOREPEAT},
            Shell::{self, Common::COMDLG_FILTERSPEC},
            WindowsAndMessaging::*,
        },
    },
};

const CLASS: PCWSTR = w!("Perch.Desktop.Host");
const TITLE: PCWSTR = w!("Perch · 本地文档检索");
const TRAY: u32 = WM_APP + 31;
const BRING_UP: u32 = WM_APP + 32;
const HANDLE_REQUEST: u32 = WM_APP + 33;
const HANDLE_RESPONSE: u32 = WM_APP + 34;
const FAILED: u32 = WM_APP + 35;
const EXIT: u32 = WM_APP + 36;
const UPDATE_TIMER: usize = 0x7054;
const PHASE_TIMER: usize = 0x4356;
const REFRESH_THEME: u32 = WM_APP + 37;
const FILE_RECEIPT: u32 = WM_APP + 38;
const RELOAD_RECOMMENDATIONS: u32 = WM_APP + 39;
// The command line only asks to open the consent screen. No data, scope,
 // command, or identity is taken from the caller.
const CHECK_REQUEST: usize = 0x504341;
static WANT_CHECK: AtomicBool = AtomicBool::new(false);
fn check_switch() -> bool {
    let mut args=std::env::args_os().skip(1);
    args.next().is_some_and(|a| a=="--local-check") && args.next().is_none()
}
const UI_HTML: &str = include_str!("../../../ui/index.html");

// Windows closes this process-scoped mutex on exit, even after an unexpected stop.
pub fn first_instance() -> Result<bool> {
    unsafe {
        let handle = CreateMutexW(None, false, w!("Local\\Perch.Desktop.Singleton"))?;
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return Ok(true);
        }
        let _ = CloseHandle(handle);
        for _ in 0..60 {
            if let Ok(hwnd) = FindWindowW(CLASS, PCWSTR::null()) {
                let mut pid = 0;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid != 0 {
                    let _ = AllowSetForegroundWindow(pid);
                }
                PostMessageW(Some(hwnd), BRING_UP, WPARAM(if check_switch() {CHECK_REQUEST} else {0}), LPARAM(0))?;
                return Ok(false);
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
    bail!("已有一个 Perch 正在启动或退出，请稍后重试。")
}

pub fn alert(message: &str) {
    unsafe {
        MessageBoxW(None, &HSTRING::from(message), TITLE, MB_ICONERROR | MB_OK);
    }
}

pub(crate) struct Apartment;
impl Apartment {
    pub(crate) fn enter() -> Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
        }
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

pub fn open_path(path: &Path, reveal: bool) -> Result<()> {
    ensure!(
        path.is_absolute() && path.exists(),
        "找不到文件或目录，请检查文件是否已移动。"
    );
    let _apt = Apartment::enter()?;
    let name = HSTRING::from(path.as_os_str());
    unsafe {
        if reveal {
            let id = Shell::ILCreateFromPathW(&name);
            ensure!(!id.is_null(), "无法在文件资源管理器中定位此文件。");
            let result = Shell::SHOpenFolderAndSelectItems(id, None, 0);
            Shell::ILFree(Some(id));
            result.context("无法在文件资源管理器中定位此文件")?;
        } else {
            let result = Shell::ShellExecuteW(None, w!("open"), &name, None, None, SW_SHOWNORMAL);
            ensure!(
                result.0 as isize > 32,
                "Windows 无法打开此文件，请检查默认应用。"
            );
        }
    }
    Ok(())
}

// Own dialogs have a real COM interface while Show pumps the STA message
// loop. Keep it on this thread. Never locate the filename edit by class.
thread_local! {
    static PICKER: RefCell<Option<Shell::IFileOpenDialog>>=const{RefCell::new(None)};
}
unsafe fn own_folder() -> Option<String> {
    let dlg = PICKER.with(|s| s.borrow().clone())?;
    let folder = dlg.GetFolder().ok()?;
    Some(take_pwstr(
        folder.GetDisplayName(Shell::SIGDN_FILESYSPATH).ok()?,
    ))
}
unsafe fn set_own_folder(d: crate::follow::Dialog, path: &str) -> Result<()> {
    let dlg = PICKER
        .with(|s| s.borrow().clone())
        .context("选择窗口已关闭")?;
    ensure!(
        d.is_own() && crate::follow::foreground() == Some(d),
        "选择窗口已切换"
    );
    if own_folder().is_some_and(|s| {
        s.trim_end_matches('\\').to_lowercase() == path.trim_end_matches('\\').to_lowercase()
    }) {
        return Ok(());
    }
    let target: Shell::IShellItem = Shell::SHCreateItemFromParsingName(&HSTRING::from(path), None)
        .context("无法识别此文件夹")?;
    ensure!(crate::follow::foreground() == Some(d), "选择窗口已切换");
    dlg.SetFolder(&target).context("系统未能定位该文件夹")?;
    Ok(())
}
unsafe fn pick(hwnd: HWND, folder: bool, checking: bool, destination: bool) -> Result<Value> {
    let dlg: Shell::IFileOpenDialog =
        CoCreateInstance(&Shell::FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
    let opts = dlg.GetOptions()?
        | Shell::FOS_FORCEFILESYSTEM
        | Shell::FOS_DONTADDTORECENT
        | Shell::FOS_NOCHANGEDIR;
    if folder {
        dlg.SetOptions(opts | Shell::FOS_PICKFOLDERS | Shell::FOS_PATHMUSTEXIST)?;
        dlg.SetTitle(if checking {
            w!("后台测试此目录及子目录 · 已收录原句对照全库")
        } else if destination || popup().is_some_and(|q| q.hwnd == hwnd) {
            w!("选择目标文件夹")
        } else {
            w!("选择要检索的资料文件夹")
        })?;
        dlg.SetOkButtonLabel(if checking {
            w!("后台测试")
        } else { w!("选择文件夹") })?;
    } else {
        dlg.SetOptions(opts | Shell::FOS_FILEMUSTEXIST)?;
        let browser = destination;
        dlg.SetTitle(if browser {
            w!("选择浏览器程序")
        } else if checking {
            w!("选择 llama.cpp b13267 Windows CPU x64 官方 ZIP")
        } else {
            w!("选择 Qwen3 Embedding 模型")
        })?;
        dlg.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: if browser {
                w!("浏览器程序")
            } else if checking {
                w!("语义引擎 ZIP")
            } else {
                w!("GGUF 模型文件")
            },
            pszSpec: if browser { w!("*.exe") } else if checking { w!("*.zip") } else { w!("*.gguf") },
        }])?;
    }
    PICKER.with(|s| s.replace(Some(dlg.clone())));
    crate::follow::own_picker(true);
    let shown = dlg.Show(Some(hwnd));
    crate::follow::own_picker(false);
    PICKER.with(|s| s.take());
    if let Some(h) = host() {
        h.desk.picker_closed()
    }
    if let Err(e) = shown {
        if e.code() == ERROR_CANCELLED.to_hresult() {
            return Ok(Value::Null);
        }
        return Err(e.into());
    }
    Ok(Value::String(take_pwstr(
        dlg.GetResult()?.GetDisplayName(Shell::SIGDN_FILESYSPATH)?,
    )))
}

unsafe fn copy_text(hwnd: HWND, text: &str) -> Result<Value> {
    copy_text_checked(hwnd, text, None)
}

// OCR is asynchronous. Check the sequence *inside* OpenClipboard, after allocation,
// so another application's newer copy always wins. Never read clipboard data.
unsafe fn copy_text_checked(hwnd: HWND, text: &str, expected: Option<u32>) -> Result<Value> {
    ensure!(
        !text.is_empty() && text.len() <= 2_000_000,
        "复制内容为空或过长。"
    );
    let data: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let mem = GlobalAlloc(GMEM_MOVEABLE, data.len() * 2)?;
    let target = GlobalLock(mem) as *mut u16;
    if target.is_null() {
        let _ = GlobalFree(Some(mem));
        bail!("无法分配剪贴板内存。");
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), target, data.len());
    let _ = GlobalUnlock(mem);
    let result = OpenClipboard(Some(hwnd)).and_then(|_| {
        if expected.is_some_and(|seq| {
            seq == 0
                || seq != windows::Win32::System::DataExchange::GetClipboardSequenceNumber()
                || GetForegroundWindow() != hwnd
                || !IsWindowVisible(hwnd).as_bool()
                || IsIconic(hwnd).as_bool()
        }) {
            let _ = CloseClipboard();
            return Ok(false);
        }
        let placed = EmptyClipboard().and_then(|_| SetClipboardData(13, Some(HANDLE(mem.0))));
        let _ = CloseClipboard();
        placed.map(|_| true)
    });
    if matches!(result, Ok(false)) {
        let _ = GlobalFree(Some(mem));
        return Ok(Value::Bool(false));
    }
    if let Err(e) = result {
        let _ = GlobalFree(Some(mem));
        return Err(e).context("剪贴板正在使用，请重试");
    }
    Ok(Value::Bool(true))
}

fn response(id: u64, result: Result<Value>) -> String {
    match result {
        Ok(value) => json!({"id":id,"result":value}),
        Err(err) => json!({"id":id,"error":format!("{err:#}")}),
    }
    .to_string()
}

struct Job {

    write: Option<receipt::Write>,
    generation: u64,
    id: u64,
    request: Value,
}
struct Host {
    media: Arc<crate::media::Session>,
    app: Arc<App>,
    hwnd: HWND,
    icon: HICON, // Shared class fallback, never destroy.
    last_phase: Cell<usize>,
    window_icons: Cell<Option<[Owned<HICON>; 2]>>,
    tray_icon: Cell<Option<Owned<HICON>>>,
    desk: Rc<Desk>,
    popup: bool,
    glass: Cell<bool>,
    ready: Cell<bool>,
    taskbar: u32,
    has_tray: Cell<bool>,
    generation: Cell<u64>,
    launching: Cell<bool>,
    dialog: Cell<bool>,
    controller: RefCell<Option<ICoreWebView2Controller>>,
    visible: Cell<Option<bool>>,
    pending: RefCell<VecDeque<Job>>,
    workers: mpsc::SyncSender<Job>,
    replies: Rc<mpsc::Receiver<(u64, String)>>,
    error: RefCell<Option<String>>,
}

thread_local! {
    static HOST: RefCell<Option<Rc<Host>>> = const { RefCell::new(None) };
}

fn host() -> Option<Rc<Host>> {
    HOST.with(|p| p.borrow().clone())
}

fn current(gen_id: u64) -> Option<Rc<Host>> {
    (if gen_id >= POPUP_BIT { popup() } else { host() }).filter(|h| h.generation.get() == gen_id)
}

unsafe fn signal(hwnd: HWND, event: u32) {
    let _ = PostMessageW(Some(hwnd), event, WPARAM(0), LPARAM(0));
}

fn fail(gen_id: u64, err: impl std::fmt::Display) {
    if let Some(h) = current(gen_id) {
        h.error.replace(Some(err.to_string()));
        unsafe {
            signal(h.hwnd, FAILED);
        }
    }
}

impl Host {
    fn controller(&self) -> Option<ICoreWebView2Controller> {
        self.controller.borrow().clone()
    }

    unsafe fn send(&self, gen_id: u64, payload: &str) {
        let _ = self.try_send(gen_id, payload);
    }
    unsafe fn try_send(&self, gen_id: u64, payload: &str) -> bool {
        self.generation.get() == gen_id
            && self.controller().is_some_and(|ctrl| {
                ctrl.CoreWebView2()
                    .and_then(|web| web.PostWebMessageAsJson(&HSTRING::from(payload)))
                    .is_ok()
            })
    }

    unsafe fn present_check(&self) {
        if !self.popup && self.ready.get() && WANT_CHECK.swap(false,Ordering::AcqRel) {
            self.send(self.generation.get(),r#"{"event":"localCheck"}"#);
        }
    }
    unsafe fn confirm_check(&self) -> Result<Option<crate::check_report::Visit>> {
        ensure!(!self.popup, "请从主窗口打开本机测试。");
        ensure!(!self.dialog.get() && !popup().is_some_and(|p|p.dialog.get()),
                "另一个选择窗口正在使用中。请先完成或关闭它。");
        ensure!(!crate::check_report::running(),"本机测试正在进行。");
        // Only the native picker authorizes traversal. Never take paths from JS.
        self.dialog.set(true);
        let result=(|| -> Result<_> {
            let picked = pick(self.hwnd,true,true,false)
                .map_err(|_| anyhow::anyhow!("无法打开系统选择窗口或读取所选路径。请选择本机磁盘上的实际文件夹。"))?;
            let Value::String(folder) = picked else { return Ok(None) };
            crate::check_report::Visit::new(folder.into()).map(Some)
        })();
        self.dialog.set(false);
        result
    }
    unsafe fn handle_request(&self) {
        // Native dialogs must start outside WebView2 event callbacks. A
        // native modal loop may dispatch other messages while this runs.
        let job = self.pending.borrow_mut().pop_front();
        let Some(mut job) = job else {
            return;
        };
        if self.generation.get() != job.generation {
            return;
        }
        let op = job.request["op"].as_str().unwrap_or("");
        if matches!(op, "remove" | "clearText" | "semantic" | "recheckOffice") {
            studio::close_reader();
        }
        if let Some(result) = self.desk.request(self, &job) {
            if op == "ready" {
                self.present_check();
                if let Some(receipt) = receipt::latest() {
                    self.send_event(receipt);
                }
            }
            if !(op == "pin" && matches!(result, Ok(Value::Null))) {
                self.send(job.generation, &response(job.id, result))
            }
            return;
        }
        let result = match op {
            "checkUpdate" | "updateStatus" | "installUpdate" if !self.popup =>
                crate::updates::request(&self.app, op, &job.request),
            "localCheckStatus" if !self.popup => Ok(crate::check_report::progress()),
            "localCheckPause" if !self.popup => Ok(json!(crate::real_check::pause(job.request["paused"]==true))),
            "localCheckRun" if !self.popup => self.confirm_check()
                .and_then(|v| match v {
                    Some(visit)=>{
                        let started=visit.launch(self.app.clone())?;
                        // Return focus to the user's previous app. Minimizing
                        // preserves any unsaved settings in this WebView.
                        if job.request["fromScript"]==true {
                            let _=ShowWindow(self.hwnd,SW_MINIMIZE);
                        }
                        Ok(started)
                    },
                    None=>Ok(json!({"cancelled":true}))
                }),
            "localCheckStop" if !self.popup => {
                Ok(json!(crate::check_report::cancel()))
            }
            "localCheckFolder" if !self.popup => crate::check_report::reveal(&self.app),
            "mediaStop" if !self.popup => {
                self.media.reset();
                Ok(json!(true))
            }
            "tool" if matches!(job.request["action"].as_str(), Some("notes" | "noteNew")) => {
                let result = sticky::launch(self, job.request["action"] == "noteNew");
                if let Err(error) = &result {
                    // Quick search is already hidden when spawning its replacement.
                    if self.popup {
                        alert(&format!("无法打开便签。{error:#}"));
                    }
                }
                result.map(|_| json!(true))
            }
            "tool" if job.request["action"] == "capture" => {
                studio::open(self, json!({"kind":"capture"})).map(|_| json!(true))
            }
            "studio" => {
                if self.popup {
                    self.desk.hide(false);
                }
                studio::open(self, job.request.clone()).map(|_| json!(true))
            }
            "closeReader" => {
                studio::close_reader();
                Ok(json!(true))
            }
            "relocateIndex" if !self.popup => {
                if !sticky::save_all() { Err(anyhow::anyhow!("有便签未保存，请先检查便签窗口。")) }
                else if self.dialog.get() || popup().is_some_and(|p|p.dialog.get()) || receipt::busy(){
                    Err(anyhow::anyhow!("请先完成文件操作，再迁移索引。"))
                } else {
                    self.dialog.set(true);
                    let result=(||->Result<Value>{
                        let chosen=if job.request["restore"]==true {Value::Null} else {
                            let folder=pick(self.hwnd,true,false,true)?;
                            if folder.is_null(){return Ok(Value::Bool(false))}
                            folder
                        };
                        let accepted=crate::entry::queue(self.hwnd,&self.app,chosen.as_str().map(Path::new))?;
                        if accepted{PostQuitMessage(0)}
                        Ok(json!(accepted))
                    })();
                    self.dialog.set(false);
                    result
                }
            }
            "pickFolder" | "pickModel" | "pickEngine" | "pickBrowser" => {
                if (self.popup && host().is_some_and(|p| p.dialog.get()))
                    || (!self.popup && popup().is_some_and(|p| p.dialog.get()))
                    || self.dialog.replace(true)
                {
                    Ok(Value::Null)
                } else {
                    if self.popup {
                        self.desk.before_picker(self);
                    }
                    let r = pick(
                        self.hwnd,
                        op == "pickFolder",
                        op == "pickEngine",
                        op == "pickBrowser",
                    );
                    self.dialog.set(false);
                    if self.popup {
                        self.desk.after_picker(self);
                    }
                    r
                }
            }
            "hide" => {
                signal(self.hwnd, WM_CLOSE);
                Ok(json!(true))
            }
            "quit" => {
                signal(self.hwnd, EXIT);
                return;
            }
            "copy" => copy_text(self.hwnd, job.request["text"].as_str().unwrap_or("")),
            "hotkey" => Ok(Value::Bool(self.desk.is_registered())),
            _ => {
                if op == "mediaPlay" && !self.popup {
                    job.request["_playTicket"] = json!(self.media.reset());
                } else if op == "open" {
                    job.request["_historyEpoch"] = json!(self.app.usage_ticket());
                    if self.popup && job.request["resume"].is_object() {
                        job.request["_remember"] = json!(self.app.resume.reserve());
                    }
                } else if op == "search" {
                    let scans = if self.popup {
                        &self.app.quick_scans
                    } else {
                        &self.app.scans
                    };
                    job.request["_token"] = json!(scans.reserve());
                }
                if job.request["op"] == "fileAction" {
                    // Only a native picker can supply an unindexed paste destination.
                    job.request
                        .as_object_mut()
                        .unwrap()
                        .remove("_pickedDestination");
                    match job.request["action"].as_str() {
                        Some("dismissReceipt") => {
                            receipt::dismiss(job.request["number"].as_u64().unwrap_or(0));
                            self.send(job.generation, &response(job.id, Ok(Value::Null)));
                            return;
                        }
                        Some("pastePick") if !self.popup => {
                            if popup().is_some_and(|q| q.dialog.get()) || self.dialog.replace(true)
                            {
                                self.send(job.generation, &response(job.id, Ok(Value::Null)));
                                return;
                            }
                            let folder = pick(self.hwnd, true, false, true);
                            self.dialog.set(false);
                            match folder {
                                Ok(Value::String(path)) => {
                                    job.request["action"] = json!("paste");
                                    job.request["_pickedDestination"] = json!(path);
                                }
                                other => {
                                    self.send(job.generation, &response(job.id, other));
                                    return;
                                }
                            }
                        }
                        Some("commit") => match receipt::Write::reserve(self.popup) {
                            Ok(write) => job.write = Some(write),
                            Err(e) => {
                                self.send(job.generation, &response(job.id, Err(e)));
                                return;
                            }
                        },
                        _ => {}
                    }
                    if job.write.is_some() {
                        signal(host().map_or(self.hwnd, |h| h.hwnd), FILE_RECEIPT);
                    }
                }
                let gen_id = job.generation;
                let id = job.id;
                if let Err(e) = self.workers.try_send(job) {
                    let (mpsc::TrySendError::Disconnected(failed)
                    | mpsc::TrySendError::Full(failed)) = e;
                    if let Some(write) = failed.write {
                        write.finish(&Err(anyhow::anyhow!("请求未提交，文件未更改。")));
                        signal(host().map_or(self.hwnd, |h| h.hwnd), FILE_RECEIPT);
                    }
                    self.send(
                        gen_id,
                        &response(id, Err(anyhow::anyhow!("操作过于频繁，请稍后重试。"))),
                    );
                }
                return;
            }
        };
        self.send(job.generation, &response(job.id, result));
    }

    unsafe fn display(&self) {
        let hwnd = self.hwnd;
        if self.desk.shown.get() {
            self.desk.hide(true)
        }
        let _ = ShowWindow(
            hwnd,
            if IsIconic(hwnd).as_bool() {
                SW_RESTORE
            } else {
                SW_SHOW
            },
        );
        layout::reflow(hwnd, None);
        let _ = SetForegroundWindow(hwnd);
        if let Some(c) = self.controller() {
            self.resize();
            let _ = c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
            if self.desk.transfer.borrow().is_some() {
                if self.ready.get() {
                    self.desk.on_ready(self)
                }
            } else {
                self.send(self.generation.get(), r#"{"event":"focus"}"#);
            }
            return;
        }
        self.create_web();
    }
    unsafe fn create_web(&self) {
        if self.controller().is_some() {
            return;
        }
        if self.launching.replace(true) {
            return;
        }
        let gen_id = self.generation.get();
        if let Err(e) = self.begin(gen_id) {
            fail(gen_id, format!("{e:#}"));
        }
    }

    unsafe fn begin(&self, gen_id: u64) -> Result<()> {
        let udf = crate::data_dir::webview()?;
        std::fs::create_dir_all(&udf)?;
        let completed =
            CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |status, env| {
                let Some(h) = current(gen_id) else {
                    return Ok(());
                };
                let result = (|| -> Result<()> {
                    status?;
                    let env = env.context("WebView2 环境不可用")?;
                    let ready = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                        move |status, ctrl| {
                            let Some(h) = current(gen_id) else {
                                if let Some(c) = ctrl {
                                    let _ = c.Close();
                                }
                                return Ok(());
                            };
                            let configured = (|| -> Result<()> {
                                status?;
                                let ctrl = ctrl.context("无法初始化 WebView2 控件")?;
                                h.controller.replace(Some(ctrl.clone()));
                                h.configure(gen_id, &ctrl)?;
                                h.launching.set(false);
                                Ok(())
                            })();
                            if let Err(e) = configured {
                                fail(gen_id, format!("{e:#}"));
                            }
                            Ok(())
                        },
                    ));
                    env.CreateCoreWebView2Controller(h.hwnd, &ready)?;
                    Ok(())
                })();
                if let Err(e) = result {
                    fail(gen_id, format!("{e:#}"));
                }
                Ok(())
            }));
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &HSTRING::from(udf.as_os_str()),
            None,
            &completed,
        )?;
        Ok(())
    }

    unsafe fn configure(&self, gen_id: u64, ctrl: &ICoreWebView2Controller) -> Result<()> {
        let web = ctrl.CoreWebView2()?;
        if !self.popup { crate::media::attach(&web, &self.media); }
        let settings = web.Settings()?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        settings.SetAreDevToolsEnabled(false)?;
        settings.SetIsStatusBarEnabled(false)?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings.SetIsWebMessageEnabled(true)?;
        if let Ok(s) = settings.cast::<ICoreWebView2Settings3>() {
            let _ = s.SetAreBrowserAcceleratorKeysEnabled(false);
        }
        if let Ok(s) = settings.cast::<ICoreWebView2Settings4>() {
            let _ = s.SetIsPasswordAutosaveEnabled(false);
            let _ = s.SetIsGeneralAutofillEnabled(false);
        }
        if let Ok(c) = ctrl.cast::<ICoreWebView2Controller4>() {
            let _ = c.SetAllowExternalDrop(false);
        }
        let mut token = 0;
        // Only the single embedded NavigateToString document is permitted.
        let mut initial = true;
        web.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                if let Some(a) = args {
                    let mut uri = PWSTR::null();
                    a.Uri(&mut uri)?;
                    let str_uri = take_pwstr(uri);
                    if !initial
                        || !(str_uri == "about:blank" || str_uri.starts_with("data:text/html"))
                    {
                        a.SetCancel(true)?;
                    }
                    initial = false;
                }
                Ok(())
            })),
            &mut token,
        )?;
        let mut initial_completion = true;
        web.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                if initial_completion {
                    initial_completion = false;
                    if let Some(a) = args {
                        let mut success = windows::core::BOOL::default();
                        a.IsSuccess(&mut success)?;
                        if !success.as_bool() {
                            fail(gen_id, "内置界面首次加载失败。");
                        }
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        web.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(|_, args| {
                if let Some(a) = args {
                    a.SetHandled(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        web.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                if let Some(a) = args {
                    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED;
                    a.ProcessFailedKind(&mut kind)?;
                    if matches!(
                        kind,
                        COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
                            | COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
                    ) {
                        fail(gen_id, "界面进程已停止，请从托盘重新打开。");
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        web.add_WebMessageReceived(
            &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                let (Some(h), Some(a)) = (current(gen_id), args) else {
                    return Ok(());
                };
                let mut raw = PWSTR::null();
                a.Source(&mut raw)?;
                let source = take_pwstr(raw);
                if source != "about:blank" && !source.starts_with("data:text/html") {
                    return Ok(());
                }
                let mut msg = PWSTR::null();
                a.WebMessageAsJson(&mut msg)?;
                let json = take_pwstr(msg);
                if json.len() > 2_100_000 {
                    return Ok(());
                }
                let Ok(request) = serde_json::from_str::<Value>(&json) else {
                    return Ok(());
                };
                let Some(id) = request["id"].as_u64() else {
                    return Ok(());
                };
                if request["op"].as_str().is_none() {
                    return Ok(());
                }
                if h.pending.borrow().len() >= 24 {
                    h.send(
                        gen_id,
                        &response(id, Err(anyhow::anyhow!("请求太多，请稍后再试。"))),
                    );
                    return Ok(());
                }
                h.pending.borrow_mut().push_back(Job {

                    write: None,
                    generation: gen_id,
                    id,
                    request,
                });
                signal(h.hwnd, HANDLE_REQUEST);
                Ok(())
            })),
            &mut token,
        )?;
        // A retained palette can have no controller at the time a theme is
        // changed. Never boot a new view using stale or platform-default white.
        self.color_controller();
        self.resize();
        let page = self.app.appearance.current().page(self.html());
        web.NavigateToString(&HSTRING::from(crate::web_policy::seal(page.as_ref())?))?;
        if !self.popup
            || (self.desk.shown.get() && !self.desk.editing() && self.desk.active() && GetForegroundWindow() == self.hwnd)
        {
            let _ = ctrl.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
        }
        Ok(())
    }

    unsafe fn resize(&self) {
        let Some(c) = self.controller() else {
            return;
        };
        let mut rect = RECT::default();
        let visible = (!self.popup || (self.desk.shown.get() && !self.desk.editing()))
            && !IsIconic(self.hwnd).as_bool()
            && GetClientRect(self.hwnd, &mut rect).is_ok()
            && rect.right > 0
            && rect.bottom > 0;
        if !visible && self.popup {
            self.clear_backdrop();
        }
        // An unsuccessful COM call must not poison the cached controller state.
        // A later show, restore or first-frame probe will retry both operations.
        let bounds_ok = !visible || c.SetBounds(rect).is_ok();
        if !bounds_ok {
            self.visible.set(None);
        }
        if self.visible.get() != Some(visible) {
            let visibility_ok = c.SetIsVisible(visible).is_ok();
            self.visible.set((visibility_ok && bounds_ok).then_some(visible));
            // Optional on older WebView2 installations. On minimize keep the
            // document but let the browser reduce its memory target.
            if let Ok(web) = c
                .CoreWebView2()
                .and_then(|web| web.cast::<ICoreWebView2_19>())
            {
                let _ = web.SetMemoryUsageTargetLevel(if visible {
                    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
                } else {
                    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
                });
            }
        }
    }

    unsafe fn dismiss(&self) {
        self.drop_controller(true);
    }

    // A renderer restart leaves the existing native palette and focus policy
    // alone. Invalidate old COM callbacks and worker replies before Close().
    unsafe fn drop_controller(&self, hide_window: bool) {
        if self.popup {
            self.clear_backdrop();
            self.app.quick_scans.clear()
        } else {
            self.app.scans.clear()
        }
        self.ready.set(false);
        self.media.reset();
        self.generation.set(self.generation.get().wrapping_add(1));
        self.launching.set(false);
        self.visible.set(None);
        self.pending.borrow_mut().clear();
        self.error.replace(None);
        let controller = self.controller.take();
        if hide_window {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        if let Some(c) = controller {
            let _ = c.Close();
        }
    }

    // Apply in place. Switching themes must not navigate either view or
    // move keyboard focus, selection, scroll position or a native dialog.
    // No background rendering loop. One coalesced wakeup at the hour when
    // automatic mode is active, plus Windows clock and resume notifications.
    unsafe fn arm_daylight(&self) {
        if self.popup {
            return;
        }
        let _ = KillTimer(Some(self.hwnd), PHASE_TIMER);
        if self.app.appearance.current() != crate::appearance::Theme::Auto {
            self.last_phase.set(usize::MAX);
            return;
        }
        let now = windows::Win32::System::SystemInformation::GetLocalTime();
        let elapsed = (u32::from(now.wMinute) * 60 + u32::from(now.wSecond)) * 1000
            + u32::from(now.wMilliseconds);
        let _ = SetTimer(
            Some(self.hwnd),
            PHASE_TIMER,
            3_600_300u32.saturating_sub(elapsed).max(500),
            None,
        );
    }
    unsafe fn tick_daylight(&self) {
        if self.popup {
            return;
        }
        if self.app.appearance.current() == crate::appearance::Theme::Auto
            && self.last_phase.get() != crate::appearance::local_phase()
        {
            self.refresh_theme();
            if let Some(q) = popup() {
                q.refresh_theme()
            }
            theme_links::schedule(&self.app);
        } else {
            self.arm_daylight()
        }
    }
    unsafe fn refresh_theme(&self) {
        if self.app.appearance.current() == crate::appearance::Theme::Auto {
            self.last_phase.set(crate::appearance::local_phase())
        }
        self.arm_daylight();
        self.apply_chrome();
        if !self.popup { sticky::refresh(); }
        self.refresh_icons();
        if self.has_tray.get() {
            self.tray(Shell::NIM_MODIFY);
        }
        if self.ready.get() {
            self.publish_theme();
        }
    }
    unsafe fn publish_theme(&self) {
        self.send_event(json!({"event":"appearance","theme":self.app.appearance.current().name()}));
    }

    // The selected icon group may be loaded at two DPI-specific sizes.
    // LR_SHARED could give the cached size of the first LoadImage call.
    unsafe fn icon_at(&self, dpi: u32, metric: SYSTEM_METRICS_INDEX) -> Option<Owned<HICON>> {
        let size = GetSystemMetricsForDpi(metric, dpi.max(96));
        let instance = HINSTANCE(GetModuleHandleW(None).ok()?.0);
        let handle = LoadImageW(
            Some(instance),
            PCWSTR(self.app.appearance.current().resource() as *const u16),
            IMAGE_ICON,
            size,
            size,
            LR_DEFAULTCOLOR,
        )
        .ok()?;
        Some(Owned::new(HICON(handle.0)))
    }

    unsafe fn refresh_icons(&self) {
        let dpi = GetDpiForWindow(self.hwnd);
        if let (Some(big), Some(small)) =
            (self.icon_at(dpi, SM_CXICON), self.icon_at(dpi, SM_CXSMICON))
        {
            for (kind, image) in [(ICON_BIG, *big), (ICON_SMALL, *small)] {
                SendMessageW(
                    self.hwnd,
                    WM_SETICON,
                    Some(WPARAM(kind as usize)),
                    Some(LPARAM(image.0 as isize)),
                );
            }
            // WM_SETICON borrows the handles. Release the previous pair only
            // after both replacements or after DestroyWindow at shutdown.
            self.window_icons.set(Some([big, small]));
        }
    }

    unsafe fn tray(&self, command: Shell::NOTIFY_ICON_MESSAGE) -> bool {
        let image = if command != Shell::NIM_DELETE {
            let dpi = FindWindowW(w!("Shell_TrayWnd"), None)
                .map(|taskbar| GetDpiForWindow(taskbar))
                .unwrap_or_else(|_| GetDpiForSystem());
            self.icon_at(dpi, SM_CXSMICON)
        } else {
            None
        };
        let mut n = Shell::NOTIFYICONDATAW {
            cbSize: size_of::<Shell::NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            uFlags: Shell::NIF_TIP | Shell::NIF_MESSAGE | Shell::NIF_ICON,
            uCallbackMessage: TRAY,
            hIcon: image.as_deref().copied().unwrap_or(self.icon),
            ..Default::default()
        };
        let tip = format!("Perch · {}", self.desk.label());
        for (to, from) in n.szTip.iter_mut().zip(tip.encode_utf16()) {
            *to = from;
        }
        let ok = Shell::Shell_NotifyIconW(command, &n).as_bool();
        if ok {
            self.tray_icon.set(image);
        }
        if command != Shell::NIM_MODIFY {
            self.has_tray.set(command == Shell::NIM_ADD && ok);
        }
        ok
    }

    unsafe fn menu(&self) -> Result<()> {
        let mut point = POINT::default();
        GetCursorPos(&mut point)?;
        let menu = CreatePopupMenu()?;
        let chosen = (|| -> Result<i32> {
            let open = w!("打开主窗口");
            let launch = HSTRING::from(format!("快捷搜索\t{}", self.desk.label()));
            AppendMenuW(menu, MF_STRING, 4, &launch)?;
            let pause = if self.app.paused() {
                w!("继续索引")
            } else {
                w!("暂停索引")
            };
            AppendMenuW(menu, MF_STRING, 1, open)?;
            if self.app.settings.lock().unwrap().tool_notes {
                AppendMenuW(menu, MF_STRING, 5, w!("桌面便签"))?;
                AppendMenuW(menu, MF_STRING, 6, w!("新建便签"))?;
            }
            AppendMenuW(menu, MF_STRING, 2, pause)?;
            AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
            AppendMenuW(menu, MF_STRING, 3, w!("退出程序"))?;
            let _ = SetForegroundWindow(self.hwnd);
            Ok(TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
                point.x,
                point.y,
                None,
                self.hwnd,
                None,
            )
            .0)
        })();
        let _ = DestroyMenu(menu);
        signal(self.hwnd, WM_NULL);
        match chosen? {
            1 => signal(self.hwnd, BRING_UP),
            2 => {
                // Waiting on SQLite or the last inference must never block
                // the native message pump. Generation zero is native-only.
                if self
                    .workers
                    .try_send(Job {
    
                    write: None,
                        generation: 0,
                        id: 0,
                        request: Value::Null,
                    })
                    .is_err()
                {
                    alert("当前任务较多，请稍后再试。");
                }
            }
            3 => signal(self.hwnd, EXIT),
            4 => signal(self.hwnd, OPEN_QUICK),
            id @ (5 | 6) => if let Err(error) = sticky::launch(self, id == 6) {
                alert(&format!("无法打开便签。{error:#}"))
            },
            _ => {}
        }
        Ok(())
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let is_popup = popup().is_some_and(|h| h.hwnd == hwnd);
    match msg {
        WM_GETMINMAXINFO if lp.0 != 0 && !is_popup => {
            let (x, y) = size_for(hwnd, 720, 465);
            (*(lp.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x, y };
            return LRESULT(0);
        }
        WM_DPICHANGED if lp.0 != 0 => {
            layout::reflow(hwnd, Some(*(lp.0 as *const RECT)));
            if let Some(h) = (if is_popup { popup() } else { host() }).filter(|h| h.hwnd == hwnd) {
                h.resize();
                if let Some(c) = h.controller() {
                    let _ = c.NotifyParentWindowPositionChanged();
                }
                h.refresh_icons();
                if h.has_tray.get() {
                    h.tray(Shell::NIM_MODIFY);
                }
            }
            return LRESULT(0);
        }
        WM_DESTROY => {
            if !is_popup && host().is_some_and(|h| h.hwnd == hwnd) {
                PostQuitMessage(0);
            }
            return LRESULT(0);
        }
        WM_QUERYENDSESSION => return LRESULT(sticky::save_all() as isize),
        WM_ENDSESSION if wp.0 != 0 => {
            sticky::save_all();
            PostQuitMessage(0);
            return LRESULT(0);
        }
        _ => {}
    }
    let Some(h) = (if is_popup {
        popup()
    } else {
        host().filter(|h| h.hwnd == hwnd)
    }) else {
        return DefWindowProcW(hwnd, msg, wp, lp);
    };
    match msg {
        WM_DISPLAYCHANGE => {
            layout::reflow(hwnd, None);
            if !is_popup && h.has_tray.get() {
                h.tray(Shell::NIM_MODIFY);
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_PAINT => h.paint_palette(),
        WM_ERASEBKGND => return LRESULT(1),
        FINISH_INPUT if is_popup => h.desk.commit_edit(&h,wp.0,lp.0==1),
        WM_TIMER if is_popup && wp.0 == WARM => {
            let _=KillTimer(Some(hwnd),WARM);
            h.desk.preheat(&h);
        }
        WM_TIMER if is_popup && wp.0 == FRAME_WATCH => h.desk.check_frame(&h),
        WM_TIMER if !is_popup && wp.0 == UPDATE_TIMER => {
            let _ = KillTimer(Some(hwnd), UPDATE_TIMER);
            if crate::updates::enabled(&h.app) {
                let _ = crate::updates::request(&h.app, "auto", &Value::Null);
                let _ = SetTimer(Some(hwnd), UPDATE_TIMER, 900_000, None);
            }
        }
        WM_TIMER if !is_popup && wp.0 == PHASE_TIMER => h.tick_daylight(),
        WM_TIMECHANGE | WM_POWERBROADCAST if !is_popup => {
            if msg == WM_POWERBROADCAST && matches!(wp.0, 7 | 18) {
                h.app.tools.resume();
            }
            if msg == WM_TIMECHANGE || matches!(wp.0, 7 | 18) {
                h.tick_daylight()
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_SYSCOMMAND if wp.0 & 0xfff0 == SC_RESTORE as usize => {
            let result = DefWindowProcW(hwnd, msg, wp, lp);
            layout::reflow(hwnd, None);
            return result;
        }
        WM_SETTINGCHANGE => {
            if wp.0 == SPI_SETWORKAREA.0 as usize {
                layout::reflow(hwnd, None);
            }
            if !is_popup && h.app.appearance.current() == crate::appearance::Theme::Auto {
                h.tick_daylight();
            }
            h.apply_chrome();
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_SIZE => {
            h.resize();
            if is_popup && h.desk.shown.get() && !IsIconic(hwnd).as_bool() {
                h.desk.arm_frame(&h);
            }
        }
        WM_MOVE | WM_MOVING => {
            if let Some(c) = h.controller() {
                let _ = c.NotifyParentWindowPositionChanged();
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_ACTIVATE if is_popup => {
            h.desk.popup_active(&h, wp.0 & 0xffff != 0);
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_SETFOCUS if !h.desk.paired.get() => {
            if is_popup && h.desk.focus_edit(&h) { return LRESULT(0) }
            if let Some(c) = h.controller() {
                let _ = c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
            }
        }
        WM_KEYDOWN | WM_KEYUP if is_popup && wp.0 == 27 && !h.desk.raw_enabled() => {
            h.desk
                .native_escape(&h, GetMessageTime() as u32, msg == WM_KEYDOWN);
        }
        WM_CLOSE if is_popup => {
            if h.dialog.get() {
                return LRESULT(0);
            }
            h.desk.forget_quick(&h);
            h.desk.hide(true);
        }
        WM_CLOSE => {
            if h.dialog.get() || popup().is_some_and(|q| q.dialog.get()) {
                return LRESULT(0);
            }
            if h.has_tray.get() || h.tray(Shell::NIM_ADD) {
                h.dismiss();
            } else if !sticky::save_all() {
                alert("有便签未保存，请先检查便签窗口。");
            } else if receipt::busy() {
                alert("文件操作尚未完成，请稍后再退出。");
            } else {
                PostQuitMessage(0);
            }
        }
        BRING_UP if !is_popup && !popup().is_some_and(|q| q.dialog.get()) => {
            if wp.0==CHECK_REQUEST {WANT_CHECK.store(true,Ordering::Release);}
            h.display();
            h.present_check();
        }
        WM_INPUT if !is_popup => {
            h.desk.input(lp);
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_HOTKEY if !is_popup => h.desk.on_hotkey(wp.0 as i32, lp.0 as usize),
        OPEN_QUICK if !is_popup => h.desk.launch(),
        DESKTOP if !is_popup => h.desk.desktop_event(),
        FOLDER_DONE if !is_popup => h.desk.replies(),
        REFRESH_THEME if !is_popup => {
            h.refresh_theme();
            if let Some(q) = popup() {
                q.refresh_theme();
            }
        }
        USAGE_CLEARED if !is_popup => h.desk.recent_changed(true),
        RELOAD_RECOMMENDATIONS if !is_popup => {
            h.send_event(json!({"event":"recommendationsChanged"}));
        }
        REFRESH_SETTINGS if !is_popup => {
            let _ = KillTimer(Some(hwnd), UPDATE_TIMER);
            if crate::updates::enabled(&h.app) {
                let _ = SetTimer(Some(hwnd), UPDATE_TIMER, 3_000, None);
            }
            h.desk.configure(&h.app);
            h.desk.recent_changed(false);
            if h.has_tray.get() {
                h.tray(Shell::NIM_MODIFY);
            }
        }
        WM_TIMER
            if matches!(
                wp.0,
                PROBE | PROBE_AGAIN | RELEASE | BLUR | ACTIVATE_RETRY | FOCUS_QUERY | WAIT_CLICK
            ) =>
        {
            let _ = KillTimer(Some(hwnd), wp.0);
            match wp.0 {
                PROBE | PROBE_AGAIN if !is_popup => h.desk.examine(),
                BLUR if is_popup => h.desk.blur(),
                WAIT_CLICK if is_popup => h.desk.click_timeout(&h),
                ACTIVATE_RETRY if is_popup => h.desk.retry_activation(&h),
                FOCUS_QUERY if is_popup => h.desk.focus_query(&h, false),
                RELEASE if is_popup && !h.desk.shown.get() => h.desk.release_if_idle(&h),
                _ => {}
            }
        }
        FILE_RECEIPT => {
            if let Some(receipt) = receipt::latest() {
                h.send_event(receipt.clone());
                if let Some(q) = popup() {
                    q.send_event(receipt);
                }
            }
        }
        EXIT => {
            if !sticky::save_all() {
                alert("有便签未保存，请先检查便签窗口。");
            } else if receipt::busy() {
                MessageBoxW(
                    Some(hwnd),
                    w!("文件操作尚未完成，请等待处理结束后再退出。"),
                    TITLE,
                    MB_OK,
                );
            } else if h.dialog.get() || popup().is_some_and(|q| q.dialog.get()) {
                MessageBoxW(Some(hwnd), w!("请先关闭文件选择窗口。"), TITLE, MB_OK);
            } else {
                PostQuitMessage(0);
            }
        }
        TRAY => match lp.0 as u32 {
            WM_LBUTTONUP | Shell::NIN_SELECT => signal(hwnd, BRING_UP),
            WM_RBUTTONUP | WM_CONTEXTMENU => {
                let _ = h.menu();
            }
            _ => {}
        },
        HANDLE_REQUEST => h.handle_request(),
        HANDLE_RESPONSE => {
            while let Ok((gen_id, value)) = h.replies.try_recv() {
                if let Some(dest) = current(gen_id) {
                    dest.send(gen_id, &value)
                }
            }
        }
        FAILED => {
            if let Some(e) = h.error.take() {
                let initial_failure = h.launching.get();
                if h.popup {
                    // An exited renderer belonging to a retained, hidden popup
                    // must not open a modal message box over another app.
                    if !h.desk.shown.get() {
                        h.dismiss();
                        return LRESULT(0);
                    }
                    if !h.dialog.get() && h.desk.restart_popup(&h) {
                        return LRESULT(0);
                    }
                    h.desk.hide(true)
                }
                h.dismiss();
                alert(&format!("Perch 无法显示界面。请检查 Microsoft Edge WebView2 运行时，并重新打开程序。\n\n{e}"));
                if !h.popup && (initial_failure || !h.has_tray.get()) {
                    PostQuitMessage(1);
                }
            }
        }
        _ if !h.popup && msg == h.taskbar && msg != 0 => {
            if !h.tray(Shell::NIM_ADD) && !IsWindowVisible(hwnd).as_bool() {
                signal(hwnd, BRING_UP);
            }
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

pub fn run(app: Arc<App>) -> Result<()> {
    let result = unsafe { run_host(app.clone()) };
    app.shutdown();
    result
}

unsafe fn run_host(app: Arc<App>) -> Result<()> {
    let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let _apt = Apartment::enter()?;
    let instance = HINSTANCE(GetModuleHandleW(None)?.0);
    let icon = LoadIconW(
        Some(instance),
        PCWSTR(app.appearance.current().resource() as *const u16),
    )
    .or_else(|_| LoadIconW(None, IDI_APPLICATION))?;
    let class = WNDCLASSW {
        lpszClassName: CLASS,
        lpfnWndProc: Some(wndproc),
        hInstance: instance,
        hIcon: icon,
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        hbrBackground: HBRUSH((COLOR_WINDOW.0 as usize + 1) as *mut _),
        ..Default::default()
    };
    ensure!(RegisterClassW(&class) != 0, "无法注册窗口类。");
    let hwnd = CreateWindowExW(
        WINDOW_EX_STYLE::default(),
        CLASS,
        TITLE,
        WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        None,
        None,
        Some(instance),
        None,
    )?;
    let rc = work_area(hwnd);
    let (w, h) = size_for(hwnd, 1216, 790);
    SetWindowPos(
        hwnd,
        None,
        (rc.right + rc.left - w) / 2,
        (rc.bottom + rc.top - h) / 2,
        w,
        h,
        SWP_NOACTIVATE | SWP_NOZORDER,
    )?;
    let quick_hwnd = new_surface(instance, class)?;
    let desk = Rc::new(Desk::new(hwnd, app.clone())?);
    let media = Arc::new(crate::media::Session::default());
    let (workers, jobs) = mpsc::sync_channel::<Job>(12);
    let (send, replies) = mpsc::channel();
    let jobs = Arc::new(Mutex::new(jobs));
    let stopping = Arc::new(AtomicBool::new(false));
    let mut pool = Vec::new();
    // Two blocked readers give UI metadata a lane during a slow query.
    // Do not create a timer or a per-request thread on every status update.
    for i in 0..2 {
        let media = media.clone();
        let rx = jobs.clone();
        let tx = send.clone();
        let address = hwnd.0 as usize;
        let app = app.clone();
        let stopping = stopping.clone();
        pool.push(
            thread::Builder::new()
                .name(format!("ui-work-{i}"))
                .spawn(move || loop {
                    let job = match rx.lock() {
                        Ok(q) => q.recv(),
                        Err(_) => break,
                    };
                    let Ok(job) = job else {
                        break;
                    };
                    if stopping.load(Ordering::Acquire) {
                        break;
                    }
                    if job.generation == 0 {
                        app.toggle();
                        continue;
                    }
                    let mut request = job.request;
                    let settings = job.generation < POPUP_BIT && request["op"] == "settings";
                    // Invalidate only the other window. The sender refreshes
                    // itself on success and may already be handling new input.
                    let cleared = matches!(request["op"].as_str(),
                        Some("clearUsage" | "clearChoices" | "forgetUsage"));
                    let appearance =
                        request["op"] == "appearance" && request.get("theme").is_some();
                    request["_popup"] = json!(job.generation >= POPUP_BIT);
                    request["_owner"] = json!(address as i64);
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        if job.generation < POPUP_BIT && request["op"] == "mediaPlay" {
                            media.prepare(&app, &request, request["_playTicket"].as_u64().context("请选择媒体文件")?)
                        } else {
                            app.request(request)
                        }
                    }))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("当前操作未完成，请重试。")));
                    if let Some(write) = job.write {
                        write.finish(&result);
                        signal(HWND(address as *mut _), FILE_RECEIPT);
                    }
                    if settings && result.is_ok() {
                        signal(HWND(address as *mut _), REFRESH_SETTINGS)
                    } else if cleared && result.is_ok() {
                        let event = if job.generation < POPUP_BIT {
                            USAGE_CLEARED
                        } else {
                            RELOAD_RECOMMENDATIONS
                        };
                        signal(HWND(address as *mut _), event)
                    }
                    let themed = appearance && result.is_ok();
                    if themed {
                        signal(HWND(address as *mut _), REFRESH_THEME);
                    }
                    if tx.send((job.generation, response(job.id, result))).is_err() {
                        break;
                    }
                    signal(HWND(address as *mut _), HANDLE_RESPONSE);
                    if themed {
                        theme_links::schedule(&app);
                    }
                })?,
        );
    }
    drop(jobs);
    drop(send);
    let replies = Rc::new(replies);
    let make = |hwnd: HWND, popup: bool| {
        Rc::new(Host {
            media: if popup { Arc::default() } else { media.clone() },
            app: app.clone(),
            hwnd,
            icon,
            window_icons: Cell::new(None),
            last_phase: Cell::new(usize::MAX),
            tray_icon: Cell::new(None),
            popup,
            desk: desk.clone(),
            ready: Cell::new(false),
            glass: Cell::new(false),
            taskbar: RegisterWindowMessageW(w!("TaskbarCreated")),
            has_tray: Cell::new(false),
            generation: Cell::new(if popup { POPUP_BIT } else { 1 }),
            launching: Cell::new(false),
            dialog: Cell::new(false),
            controller: RefCell::new(None),
            visible: Cell::new(None),
            pending: RefCell::new(VecDeque::new()),
            workers: workers.clone(),
            replies: replies.clone(),
            error: RefCell::new(None),
        })
    };
    let state = make(hwnd, false);
    let quick = make(quick_hwnd, true);
    POPUP.with(|p| p.replace(Some(quick.clone())));
    HOST.with(|p| p.replace(Some(state.clone())));
    state.refresh_theme();
    quick.refresh_theme();
    // Repair can reset links to Mint. Conversely, an earlier exit can interrupt
    // the async switch back to Mint. Reconcile both cases on installed launches.
    theme_links::schedule(&app);
    desk.configure(&app);
    WANT_CHECK.store(check_switch(),Ordering::Release);
    if !state.tray(Shell::NIM_ADD) || !std::env::args_os().any(|s| s == "--tray") {
        state.display();
    }
    sticky::restore(&state);
    if crate::updates::enabled(&state.app) {
        let _ = SetTimer(Some(hwnd), UPDATE_TIMER, 20_000, None);
    }
    // One opportunity after startup, never run file queries or touch focus.
    let _ = SetTimer(Some(quick_hwnd), WARM, 1800, None);
    let mut msg = MSG::default();
    let result = loop {
        match GetMessageW(&mut msg, None, 0, 0).0 {
            0 => break Ok(()),
            -1 => break Err(windows::core::Error::from_thread().into()),
            _ => {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    };
    crate::check_report::cancel();
    sticky::shutdown();
    stopping.store(true, Ordering::Release);
    HOST.with(|p| p.take());
    desk.stop();
    POPUP.with(|p| p.take());
    desk.free_edit();
    quick.dismiss();
    let _ = DestroyWindow(quick_hwnd);
    state.tray(Shell::NIM_DELETE);
    state.dismiss();
    let _ = DestroyWindow(hwnd);
    drop(state);
    // A worker may be waiting for a long model query. App::shutdown is
    // responsible for cancellation and teardown, not this GUI message loop.
    drop(pool);
    result
}
