//! Transient, local WebView2 shell. The only install payload is the embedded MSI.
use crate::engine;
use crate::layout;
use crate::upgrade::Mode;
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    collections::VecDeque,
    ffi::c_void,
    fs,
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::mpsc::channel,
    thread,
};
use webview2_com::{
    take_pwstr, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, Microsoft::Web::WebView2::Win32::*,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler, ProcessFailedEventHandler,
    WebMessageReceivedEventHandler,
};
use windows::{
    core::{w, Interface, HRESULT, HSTRING, PCWSTR, PWSTR},
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::{Com::*, LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
        UI::{Shell, WindowsAndMessaging::*},
    },
};

const INSTALL_POLL: usize = 78;
const BROADCAST: u32 = WM_APP + 1;
const COMMAND: u32 = WM_APP + 2;
const ERROR_UI: u32 = WM_APP + 3;
const TITLE: PCWSTR = w!("Perch · 安装程序");
const MARK: &str = include_str!("../perch/brand.svg");
const PAGE: &str = include_str!("setup.html");
const LOADER: &[u8] = include_bytes!("../perch/WebView2Loader.dll");
struct Work(PathBuf);
impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
impl Work {
    fn new() -> Result<Self> {
        let mut rnd = [0u8; 16];
        getrandom::fill(&mut rnd).map_err(|_| anyhow::anyhow!("不能创建安装会话。"))?;
        let id = u128::from_le_bytes(rnd);
        let dir = std::env::temp_dir().join(format!("Perch-{id:032x}"));
        ensure!(dir.is_absolute(), "临时目录不可用。");
        fs::create_dir(&dir)?;
        Ok(Self(dir))
    }
}
#[derive(Default)]
struct State {
    ctrl: Option<ICoreWebView2Controller>,
    pending: VecDeque<Value>,
    destination: Option<PathBuf>,
    mode: Option<Mode>,
    busy: bool,
    picker: bool,
    installed: bool,
    web_error: Option<String>,
    rx: crate::progress::Inbox,
    timed_out: Option<crate::closing::Instance>,
    failed: bool,
}
thread_local! {static UI:RefCell<State>=RefCell::new(State::default());}
fn controller() -> Option<ICoreWebView2Controller> {
    UI.with(|s| s.borrow().ctrl.clone())
}
unsafe fn post(h: HWND, msg: u32) {
    let _ = PostMessageW(Some(h), msg, WPARAM(0), LPARAM(0));
}
unsafe fn fatal(h: HWND, e: String) {
    UI.with(|s| s.borrow_mut().web_error = Some(e));
    post(h, ERROR_UI);
}
unsafe fn alert(msg: &str) {
    MessageBoxW(None, &HSTRING::from(msg), TITLE, MB_ICONERROR | MB_OK);
}
unsafe fn emit(data: Value) {
    if let Some(c) = controller() {
        if let Ok(web) = c.CoreWebView2() {
            let _ = web.PostWebMessageAsJson(&HSTRING::from(data.to_string()));
        }
    }
}
unsafe fn set_bounds(h: HWND, c: &ICoreWebView2Controller) -> Result<()> {
    let mut r = RECT::default();
    GetClientRect(h, &mut r)?;
    c.SetBounds(r)?;
    Ok(())
}
unsafe fn configure(h: HWND, ctrl: ICoreWebView2Controller) -> Result<()> {
    let web = ctrl.CoreWebView2()?;
    let s = web.Settings()?;
    s.SetAreDevToolsEnabled(false)?;
    s.SetAreDefaultContextMenusEnabled(false)?;
    s.SetIsStatusBarEnabled(false)?;
    s.SetIsZoomControlEnabled(false)?;
    s.SetAreHostObjectsAllowed(false)?;
    s.SetIsWebMessageEnabled(true)?;
    if let Ok(c) = ctrl.cast::<ICoreWebView2Controller4>() {
        let _ = c.SetAllowExternalDrop(false);
    }
    if let Ok(settings) = s.cast::<ICoreWebView2Settings3>() {
        let _ = settings.SetAreBrowserAcceleratorKeysEnabled(false);
    }
    let mut token = 0;
    let mut first = true;
    web.add_NavigationStarting(
        &NavigationStartingEventHandler::create(Box::new(move |_, args| {
            if let Some(a) = args {
                let mut uri = PWSTR::null();
                a.Uri(&mut uri)?;
                let uri = take_pwstr(uri);
                if !first || !(uri == "about:blank" || uri.starts_with("data:text/html")) {
                    a.SetCancel(true)?;
                }
                first = false;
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
                let mut k = COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED;
                a.ProcessFailedKind(&mut k)?;
                if matches!(
                    k,
                    COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
                        | COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
                ) {
                    fatal(h, "安装界面已意外关闭。".into())
                }
            }
            Ok(())
        })),
        &mut token,
    )?;
    web.add_WebMessageReceived(
        &WebMessageReceivedEventHandler::create(Box::new(move |_, evt| {
            if let Some(e) = evt {
                let mut p = PWSTR::null();
                e.Source(&mut p)?;
                let src = take_pwstr(p);
                if src != "about:blank" && !src.starts_with("data:text/html") {
                    return Ok(());
                }
                let mut raw = PWSTR::null();
                e.WebMessageAsJson(&mut raw)?;
                let raw = take_pwstr(raw);
                if raw.len() <= 100 {
                    if let Ok(data) = serde_json::from_str::<Value>(&raw) {
                        UI.with(|s| s.borrow_mut().pending.push_back(data));
                        post(h, COMMAND);
                    }
                }
            }
            Ok(())
        })),
        &mut token,
    )?;
    set_bounds(h, &ctrl)?;
    ctrl.SetIsVisible(true)?;
    UI.with(|s| s.borrow_mut().ctrl = Some(ctrl));
    web.NavigateToString(&HSTRING::from(crate::web_policy::seal(
        &PAGE.replace("<!--ART-->", MARK),
    )?))?;
    Ok(())
}
unsafe fn begin(h: HWND, work: &Path) -> Result<libloading::Library> {
    let loader = work.join("WebView2Loader.dll");
    fs::write(&loader, LOADER)?;
    let lib = libloading::Library::new(&loader)?;
    type Create = unsafe extern "system" fn(PCWSTR, PCWSTR, *mut c_void, *mut c_void) -> HRESULT;
    let create: libloading::Symbol<Create> =
        lib.get(b"CreateCoreWebView2EnvironmentWithOptions\0")?;
    let cb = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |status, env| {
        let r = (|| -> Result<()> {
            status?;
            let env = env.context("无法创建 WebView2 环境")?;
            let ready =
                CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |rc, c| {
                    let result = (|| -> Result<()> {
                        rc?;
                        configure(h, c.context("无法创建安装窗口")?)
                    })();
                    if let Err(e) = result {
                        fatal(h, format!("{e:#}"));
                    }
                    Ok(())
                }));
            env.CreateCoreWebView2Controller(h, &ready)?;
            Ok(())
        })();
        if let Err(e) = r {
            fatal(h, format!("{e:#}"));
        }
        Ok(())
    }));
    let folder = HSTRING::from(work.join("WebView").as_os_str());
    create(
        PCWSTR::null(),
        PCWSTR(folder.as_ptr()),
        null_mut(),
        cb.as_raw(),
    )
    .ok()?;
    Ok(lib)
}
unsafe fn choose(hwnd: HWND) -> Result<Option<PathBuf>> {
    let dialog: Shell::IFileOpenDialog =
        CoCreateInstance(&Shell::FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
    dialog.SetOptions(
        dialog.GetOptions()?
            | Shell::FOS_FORCEFILESYSTEM
            | Shell::FOS_NOCHANGEDIR
            | Shell::FOS_PICKFOLDERS
            | Shell::FOS_DONTADDTORECENT
            | Shell::FOS_PATHMUSTEXIST,
    )?;
    dialog.SetTitle(w!("选择安装位置 · 自动添加 Perch 子目录"))?;
    dialog.SetOkButtonLabel(w!("使用此位置"))?;
    if let Err(e) = dialog.Show(Some(hwnd)) {
        if e.code() == ERROR_CANCELLED.to_hresult() {
            return Ok(None);
        }
        return Err(e.into());
    }
    let path = take_pwstr(
        dialog
            .GetResult()?
            .GetDisplayName(Shell::SIGDN_FILESYSPATH)?,
    );
    Ok(Some(engine::select(Path::new(&path))?))
}
thread_local! {static STAGING:RefCell<PathBuf>=RefCell::new(PathBuf::new());}
unsafe fn start(h: HWND, desktop: bool, force: bool) -> Result<()> {
    let previous = UI.with(|s| s.borrow_mut().timed_out.take());
    let ticket = if force {
        Some(previous.context("请先重试正常退出。")?)
    } else {
        None
    };
    let dir = STAGING.with(|d| d.borrow().clone());
    let destination = UI
        .with(|s| s.borrow().destination.clone())
        .context("请先选择程序目录。")?;
    let mode = UI
        .with(|s| s.borrow().mode.clone())
        .context("未能确认安装方式。")?;
    let (tx, rx) = channel();
    let raw = h.0 as usize;
    thread::Builder::new()
        .name("PerchInstaller".into())
        .spawn(move || {
            let notify = |v: Value, instance| {
                if tx.send((v, instance)).is_ok() {
                    post(HWND(raw as *mut c_void), BROADCAST);
                }
            };
            let status = std::panic::catch_unwind(|| {
                engine::install(&dir, &destination, &mode, desktop, ticket, |text, value| {
                    notify(json!({"type":"stage","text":text,"value":value}), None)
                })
            });
            let message = match status {
                Ok(Ok(engine::Outcome::Blocked(instance))) => {
                    notify(
                        json!({"type":"blocked","text":"Perch 尚未退出。"}),
                        Some(instance),
                    );
                    return;
                }
                Ok(Ok(engine::Outcome::Done { text, reboot })) => {
                    json!({"type":"done","text":text,"reboot":reboot})
                }
                Ok(Err(e)) => json!({"type":"error","text":format!("{e:#}")}),
                Err(_) => json!({"type":"error","text":"操作中断，请检查可用空间后重试。"}),
            };
            notify(message, None);
        })?;
    UI.with(|s| {
        let mut s = s.borrow_mut();
        s.rx = Some(rx);
        s.busy = true;
    });
    // Poll only while installing, as a fallback for an unavailable message queue.
    let _ = SetTimer(Some(h), INSTALL_POLL, 500, None);
    Ok(())
}
unsafe fn handle(h: HWND, v: Value) -> Result<()> {
    let op = v["op"].as_str().unwrap_or_default();
    if UI.with(|s| s.borrow().picker) {
        return Ok(());
    }
    match op {
        "min" => {
            let _ = ShowWindow(h, SW_MINIMIZE);
            return Ok(());
        }
        "drag" => {
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
            SendMessageW(
                h,
                WM_NCLBUTTONDOWN,
                Some(WPARAM(HTCAPTION as usize)),
                Some(LPARAM(0)),
            );
            return Ok(());
        }
        _ => {}
    }
    if UI.with(|s| s.borrow().busy) {
        return Ok(());
    }
    match op {
        "ready" => {
            let (app, mode) = engine::plan()?;
            let previous = match &mode {
                Mode::Upgrade { version, .. } => Some(version),
                _ => None,
            };
            UI.with(|s| {
                let mut state = s.borrow_mut();
                state.timed_out = None;
                state.destination = Some(app.clone());
                state.mode = Some(mode.clone());
            });
            emit(json!({
                "type": "init", "path": app, "repair": mode == Mode::Repair,
                "running": mode != Mode::Fresh && crate::closing::native::running(),
                "upgradeFrom": previous, "version": crate::upgrade::VERSION,
                "license": include_str!("../LICENSE")
            }));
            let _ = KillTimer(Some(h), 77);
            let _ = ShowWindow(h, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(h);
            if let Some(c) = controller() {
                let _ = c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
            }
        }
        "close" => post(h, WM_CLOSE),
        "changeDestination" | "resetDestination" => {
            ensure!(
                UI.with(|s| s.borrow().mode == Some(Mode::Fresh)),
                "升级或修复时会保留当前程序位置。"
            );
            let (original, mode) = engine::plan()?;
            ensure!(
                mode == Mode::Fresh,
                "已安装的版本发生变化。请重新打开安装程序。"
            );
            let dest = if op == "changeDestination" {
                UI.with(|s| s.borrow_mut().picker = true);
                let picked = choose(h);
                UI.with(|s| s.borrow_mut().picker = false);
                let Some(path) = picked? else { return Ok(()) };
                path
            } else {
                original.clone()
            };
            let changed = !dest
                .to_string_lossy()
                .eq_ignore_ascii_case(&original.to_string_lossy());
            UI.with(|s| s.borrow_mut().destination = Some(dest.clone()));
            emit(json!({"type":"destination","path":dest,"changed":changed}));
        }
        "install" => start(h, v["desktop"].as_bool().unwrap_or(true), false)?,
        "forceClose" => start(h, false, true)?,

        "launch" if UI.with(|s| std::mem::take(&mut s.borrow_mut().installed)) => {
            let dir = UI
                .with(|s| s.borrow().destination.clone())
                .context("无法定位已安装的程序。")?;
            if let Err(e) = std::process::Command::new(dir.join("Perch.exe"))
                .current_dir(dir)
                .spawn()
            {
                alert(&format!("安装完成。从开始菜单打开 Perch 即可。\n{e}"))
            }
            post(h, WM_CLOSE);
        }
        _ => {}
    }
    Ok(())
}
unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        COMMAND => {
            let req = UI.with(|s| s.borrow_mut().pending.pop_front());
            if let Some(v) = req {
                let ready = v["op"] == "ready";
                if let Err(e) = handle(h, v) {
                    if ready {
                        // Version or registration conflicts are not WebView failures.
                        let _ = KillTimer(Some(h), 77);
                        alert(&format!("{e:#}"));
                        post(h, WM_CLOSE);
                    } else {
                        emit(json!({"type":"error","text":format!("{e:#}")}));
                    }
                }
            }
        }
        BROADCAST | WM_TIMER if m == BROADCAST || w.0 == INSTALL_POLL => {
            while let Some((v, instance)) =
                UI.with(|s| crate::progress::next(&mut s.borrow_mut().rx))
            {
                if v["type"] != "stage" {
                    let _ = KillTimer(Some(h), INSTALL_POLL);
                    let failed = UI.with(|s| {
                        let mut s = s.borrow_mut();
                        s.timed_out = instance;
                        s.installed = v["type"] == "done" && v["reboot"] == false;
                        s.busy = false;
                        s.failed
                    });
                    if failed {
                        alert(v["text"].as_str().unwrap_or("请检查已安装的应用列表。"));
                        post(h, WM_CLOSE);
                    }
                }
                emit(v);
            }
        }
        WM_TIMER if w.0 == 77 => {
            let _ = KillTimer(Some(h), 77);
            // KillTimer cannot withdraw a wake-up already in the queue.
            if UI.with(|s| s.borrow().mode.is_none()) {
                fatal(h, "安装页加载超时。".to_string());
            }
        }
        ERROR_UI => {
            let _ = KillTimer(Some(h), 77);
            if UI.with(|s| s.borrow().busy) {
                UI.with(|s| s.borrow_mut().failed = true);
            } else {
                let e = UI.with(|s| s.borrow_mut().web_error.take().unwrap_or_default());
                alert(&format!(
                    "安装界面无法加载。请确认已安装 Microsoft Edge WebView2 运行时。\n{e}"
                ));
                post(h, WM_CLOSE);
            }
        }
        WM_SIZE => {
            if let Some(c) = controller() {
                // Suspend presentation only. MSI and progress messages keep running.
                let visible = !IsIconic(h).as_bool();
                if visible {
                    let _ = set_bounds(h, &c);
                }
                let _ = c.SetIsVisible(visible);
            }
        }
        WM_MOVE => {
            if let Some(c) = controller() {
                let _ = c.NotifyParentWindowPositionChanged();
            }
        }
        WM_DPICHANGED if l.0 != 0 => {
            layout::reflow(h, Some(*(l.0 as *const RECT)));
            if let Some(c) = controller() {
                let _ = set_bounds(h, &c);
                let _ = c.NotifyParentWindowPositionChanged();
            }
        }
        WM_SYSCOMMAND if w.0 & 0xfff0 == SC_RESTORE as usize => {
            let result = DefWindowProcW(h, m, w, l);
            layout::reflow(h, None);
            return result;
        }
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE
            if m == WM_DISPLAYCHANGE || w.0 == SPI_SETWORKAREA.0 as usize =>
        {
            layout::reflow(h, None);
            return DefWindowProcW(h, m, w, l);
        }
        WM_CLOSE => {
            if !UI.with(|s| {
                let s = s.borrow();
                s.busy || s.picker
            }) {
                let _ = DestroyWindow(h);
            }
        }
        WM_DESTROY => {
            let c = UI.with(|s| s.borrow_mut().ctrl.take());
            if let Some(c) = c {
                let _ = c.Close();
            }
            PostQuitMessage(0)
        }
        _ => return DefWindowProcW(h, m, w, l),
    }
    LRESULT(0)
}
struct Guard(HANDLE);
impl Drop for Guard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
struct Com;
impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}
unsafe fn ui() -> Result<()> {
    let lock = CreateMutexW(None, false, w!("Local\\Perch.Setup.Singleton"))?;
    let _guard = Guard(lock);
    if GetLastError() == ERROR_ALREADY_EXISTS {
        bail!("已打开另一个 Perch 安装窗口。")
    }
    CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
    let _com = Com;
    let work = Work::new()?;
    STAGING.with(|d| d.replace(work.0.clone()));
    let app = HINSTANCE(GetModuleHandleW(None)?.0);
    let class = w!("Perch.Setup.Window");
    let wc = WNDCLASSW {
        lpszClassName: class,
        hInstance: app,
        lpfnWndProc: Some(proc),
        hIcon: LoadIconW(Some(app), PCWSTR(101usize as _))?,
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        hbrBackground: HBRUSH((COLOR_WINDOW.0 as usize + 1) as _),
        ..Default::default()
    };
    ensure!(RegisterClassW(&wc) != 0, "无法创建安装窗口。");
    let h = CreateWindowExW(
        WS_EX_APPWINDOW,
        class,
        TITLE,
        WS_POPUP | WS_CLIPCHILDREN | WS_SYSMENU | WS_MINIMIZEBOX,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        560,
        416,
        None,
        None,
        Some(app),
        None,
    )?;
    let rc = layout::work_area(h);
    let (w, height) = layout::size_for(h, 560, 416);
    SetWindowPos(
        h,
        None,
        (rc.left + rc.right - w) / 2,
        (rc.top + rc.bottom - height) / 2,
        w,
        height,
        SWP_NOACTIVATE | SWP_NOZORDER,
    )?;
    let round = DWMWCP_ROUND;
    let _ = DwmSetWindowAttribute(
        h,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        std::ptr::addr_of!(round).cast(),
        std::mem::size_of_val(&round) as _,
    );
    let _ = SetTimer(Some(h), 77, 30000, None);
    let _loader = begin(h, &work.0).context("请检查 Microsoft Edge WebView2 运行时和临时目录")?;
    let mut m = MSG::default();
    loop {
        match GetMessageW(&mut m, None, 0, 0).0 {
            0 => break,
            -1 => bail!("无法接收窗口消息。"),
            _ => {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }
    Ok(())
}
pub fn run() {
    unsafe {
        if let Err(e) = ui() {
            alert(&format!("{e:#}"));
        }
    }
}
