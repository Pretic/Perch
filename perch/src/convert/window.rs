//! Modal pickers and WebView live only on the STA thread. The worker owns
//! file processing, Windows Imaging and LibreOffice lifecycle.
use super::{extension, kind, validate, Batch, LIMIT};
use crate::appearance::Theme;
use crate::layout;
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::{
    cell::RefCell,
    collections::VecDeque,
    ffi::c_void,
    fs,
    path::{Path, PathBuf},
    sync::mpsc::{channel, Receiver},
    thread,
};
use webview2_com::{
    take_pwstr, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, Microsoft::Web::WebView2::Win32::*,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler, ProcessFailedEventHandler,
    WebMessageReceivedEventHandler,
};
use windows::{
    core::{w, Interface, HSTRING, PCWSTR, PWSTR},
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::{Com::*, LibraryLoader::GetModuleHandleW},
        UI::{Shell, WindowsAndMessaging::*},
    },
};

const BROADCAST: u32 = WM_APP + 1;
const COMMAND: u32 = WM_APP + 2;
const ERROR_UI: u32 = WM_APP + 3;
const TITLE: PCWSTR = w!("Perch · 格式转换");
// Order mirrors the application icon resources (101–109). No file lookup at runtime.
const MARKS: [&str; 9] = [
    include_str!("../../brand.svg"),
    include_str!("../../art/night.svg"),
    include_str!("../../art/neon.svg"),
    include_str!("../../art/cloud.svg"),
    include_str!("../../art/dawn.svg"),
    include_str!("../../art/day.svg"),
    include_str!("../../art/breeze.svg"),
    include_str!("../../art/sunset.svg"),
    include_str!("../../art/dusk.svg"),
];
const PAGE: &str = include_str!("../../ui/convert.html");

#[derive(Default)]
struct State {
    html: String,
    ctrl: Option<ICoreWebView2Controller>,
    pending: VecDeque<Value>,
    files: Vec<PathBuf>,
    destination: Option<PathBuf>,
    stop: Option<Arc<AtomicBool>>,
    picker: bool,
    closing: bool,
    rx: Option<Receiver<Value>>,
    web_error: Option<String>,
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
        let _ = c.SetAllowExternalDrop(true);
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
                    fatal(h, "转换界面已意外关闭。".into())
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
                if raw.len() <= 2048 {
                    if let Ok(mut data) = serde_json::from_str::<Value>(&raw) {
                        if data["op"] == "drop" {
                            // Only accept actual OS-backed WebView2 File objects.
                            let mut paths = vec![];
                            if let Ok(objs) = e
                                .cast::<ICoreWebView2WebMessageReceivedEventArgs2>()
                                .and_then(|a| a.AdditionalObjects())
                            {
                                let mut count = 0;
                                objs.Count(&mut count)?;
                                for i in 0..count.min(LIMIT as u32 + 1) {
                                    if let Ok(file) =
                                        objs.GetValueAtIndex(i)?.cast::<ICoreWebView2File>()
                                    {
                                        let mut p = PWSTR::null();
                                        file.Path(&mut p)?;
                                        paths.push(take_pwstr(p));
                                    }
                                }
                            }
                            data["paths"] = json!(paths);
                        }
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
    let html = UI.with(|s| {
        let mut s = s.borrow_mut();
        s.ctrl = Some(ctrl);
        std::mem::take(&mut s.html)
    });
    web.NavigateToString(&HSTRING::from(crate::web_policy::seal(&html)?))?;
    Ok(())
}
unsafe fn begin(h: HWND) -> Result<()> {
    let folder = crate::data_dir::webview()?;
    fs::create_dir_all(&folder)?;
    let cb = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |status, env| {
        let r = (|| -> Result<()> {
            status?;
            let env = env.context("无法创建 WebView2 环境")?;
            let ready =
                CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |rc, c| {
                    let result = (|| -> Result<()> {
                        rc?;
                        configure(h, c.context("无法创建转换窗口")?)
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

    CreateCoreWebView2EnvironmentWithOptions(
        PCWSTR::null(),
        &HSTRING::from(folder.as_os_str()),
        None,
        &cb,
    )?;
    Ok(())
}
unsafe fn choose(hwnd: HWND, folder: bool) -> Result<Vec<PathBuf>> {
    let d: Shell::IFileOpenDialog =
        CoCreateInstance(&Shell::FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
    let opts = d.GetOptions()?
        | Shell::FOS_FORCEFILESYSTEM
        | Shell::FOS_NOCHANGEDIR
        | Shell::FOS_DONTADDTORECENT
        | Shell::FOS_PATHMUSTEXIST;
    if folder {
        d.SetOptions(opts | Shell::FOS_PICKFOLDERS)?;
        d.SetTitle(w!("选择输出文件夹"))?;
    } else {
        d.SetOptions(opts | Shell::FOS_ALLOWMULTISELECT | Shell::FOS_FILEMUSTEXIST)?;
        d.SetTitle(w!("添加要转换的文件"))?;
        use Shell::Common::COMDLG_FILTERSPEC as Filter;
        d.SetFileTypes(&[
            Filter{pszName:w!("支持的文件"),pszSpec:w!("*.pdf;*.png;*.jpg;*.jpeg;*.bmp;*.doc;*.docx;*.rtf;*.odt;*.xls;*.xlsx;*.ods;*.ppt;*.pptx;*.odp")},
            Filter{pszName:w!("图片"),pszSpec:w!("*.png;*.jpg;*.jpeg;*.bmp")},
            Filter{pszName:w!("PDF"),pszSpec:w!("*.pdf")},
            Filter{pszName:w!("办公文档"),pszSpec:w!("*.doc;*.docx;*.rtf;*.odt;*.xls;*.xlsx;*.ods;*.ppt;*.pptx;*.odp")}
        ])?;
    }
    if let Err(e) = d.Show(Some(hwnd)) {
        if e.code() == ERROR_CANCELLED.to_hresult() {
            return Ok(vec![]);
        }
        return Err(e.into());
    }
    let list = d.GetResults()?;
    let count = list.GetCount()?;
    ensure!(count <= LIMIT as u32, "每批最多添加 128 个文件");
    let mut paths = vec![];
    for i in 0..count {
        paths.push(PathBuf::from(take_pwstr(
            list.GetItemAt(i)?
                .GetDisplayName(Shell::SIGDN_FILESYSPATH)?,
        )))
    }
    Ok(paths)
}

impl State {
    fn dest(&self) -> Option<&Path> {
        self.destination
            .as_deref()
            .or_else(|| self.files.first().and_then(|p| p.parent()))
    }
    fn add(&mut self, files: Vec<PathBuf>) -> Result<()> {
        let mut next = self.files.clone();
        for path in files {
            validate(&path)?;
            if !next.contains(&path) {
                next.push(path)
            }
        }
        ensure!(next.len() <= LIMIT, "每批最多添加 128 个文件");
        self.files = next;
        Ok(())
    }
}
unsafe fn sync() {
    let data=UI.with(|s|{
        let s=s.borrow();
        let files=s.files.iter().map(|p|{
            let ext=extension(p);
            json!({"name":p.file_name().unwrap_or_default().to_string_lossy(),"path":p,"kind":kind(&ext),"ext":ext})
        }).collect::<Vec<_>>();
        json!({"type":"state","files":files,"destination":s.dest(),"auto":s.destination.is_none(),"office":super::office::locate().is_some(),"mso":(["docx","xlsx","pptx"]).into_iter().filter(|ext|super::office::registered(ext)).collect::<Vec<_>>()})
    });
    emit(data)
}

unsafe fn start(h: HWND, v: Value) -> Result<()> {
    let (files, dest) = UI.with(|s| {
        let s = s.borrow();
        (s.files.clone(), s.dest().map(Path::to_path_buf))
    });
    let dest = dest.context("请先添加文件")?;
    let use_ms = files
        .iter()
        .any(|p| matches!(kind(&extension(p)), "text" | "slides" | "sheet"))
        && super::office::locate().is_none();
    if use_ms {
        ensure!(
            files.iter().all(|p| {
                let ext = extension(p);
                matches!(kind(&ext), "pdf" | "image") || super::office::registered(&ext)
            }),
            "请安装相应的 Office 应用，或先在原应用导出 PDF"
        );
        UI.with(|s| s.borrow_mut().picker = true);
        let answer=MessageBoxW(Some(h),w!("Perch 将通过系统 PowerShell 调用本机 Microsoft Office，以只读方式打开文档副本并导出 PDF。含宏或外部关系的文档会被拒绝。\n\n仅当你信任这批文档时才继续。"),w!("使用本机 Office 转换？"),MB_YESNO|MB_DEFBUTTON2|MB_ICONQUESTION);
        UI.with(|s| s.borrow_mut().picker = false);
        if answer != IDYES {
            emit(json!({"type":"finish","text":"已取消，未开始转换。","ok":true,"written":0}));
            return Ok(());
        }
    }
    let stop = Arc::new(AtomicBool::new(false));
    let cancel = stop.clone();
    let (tx, rx) = channel();
    let target = h.0 as usize;
    thread::Builder::new()
        .name("PerchConvert".into())
        .spawn(move || {
            let notify = |data| {
                if tx.send(data).is_ok() {
                    post(HWND(target as *mut c_void), BROADCAST)
                }
            };
            let mut task = Batch {
                files: &files,
                dest: &dest,
                fmt: v["format"].as_str().unwrap_or(""),
                dpi: v["dpi"].as_u64().unwrap_or(150) as u32,
                range: v["range"].as_str().unwrap_or(""),
                merge: v["merge"] == true,
                stop: &cancel,
                notify: &notify,
                written: 0,
                use_ms,
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| task.run()))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("系统组件意外中断")));
            let written = task.written;
            let (ok, why) = match result {
                Ok(()) => (true, format!("转换完成，已保存 {written} 个文件")),
                Err(_) if cancel.load(Ordering::Relaxed) => {
                    (false, format!("已取消，保留已完成的 {written} 个文件"))
                }
                Err(e) => (
                    false,
                    format!(
                        "{e:#}{}",
                        if written > 0 {
                            format!("。已保留 {written} 个文件")
                        } else {
                            String::new()
                        }
                    ),
                ),
            };
            notify(json!({"type":"finish","text":why,"ok":ok,"written":written}));
        })?;
    UI.with(|s| {
        let mut s = s.borrow_mut();
        s.rx = Some(rx);
        s.stop = Some(stop)
    });
    Ok(())
}
unsafe fn handle(h: HWND, v: Value) -> Result<()> {
    let op = v["op"].as_str().unwrap_or("");
    if op == "cancel" {
        UI.with(|s| {
            if let Some(stop) = &s.borrow().stop {
                stop.store(true, Ordering::Relaxed)
            }
        });
        return Ok(());
    }
    if UI.with(|s| {
        let s = s.borrow();
        s.stop.is_some() || s.picker
    }) {
        return Ok(());
    }
    match op {
        "ready" => {
            let _ = KillTimer(Some(h), 77);
            let _ = ShowWindow(h, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(h);
            if let Some(c) = controller() {
                let _ = c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
            }
            let paths = std::env::args_os()
                .skip(2)
                .take(LIMIT)
                .map(PathBuf::from)
                .collect();
            let result = UI.with(|s| s.borrow_mut().add(paths));
            sync();
            return result;
        }
        "add" | "dest" => {
            let folder = op == "dest";
            UI.with(|s| s.borrow_mut().picker = true);
            let choices = choose(h, folder);
            UI.with(|s| s.borrow_mut().picker = false);
            let mut choices = choices?;
            if choices.is_empty() {
                return Ok(());
            }
            if folder {
                UI.with(|s| s.borrow_mut().destination = choices.pop())
            } else {
                UI.with(|s| s.borrow_mut().add(choices))?
            }
        }
        "drop" => {
            let files = serde_json::from_value::<Vec<PathBuf>>(v["paths"].clone())?;
            ensure!(!files.is_empty(), "请使用“添加文件”选择本地文件");
            UI.with(|s| s.borrow_mut().add(files))?
        }
        "reset" => UI.with(|s| s.borrow_mut().destination = None),
        "clear" => UI.with(|s| s.borrow_mut().files.clear()),
        "up" | "down" | "remove" => UI.with(|s| {
            let mut s = s.borrow_mut();
            let i = v["index"].as_u64().unwrap_or(u64::MAX) as usize;
            if i < s.files.len() {
                match op {
                    "remove" => {
                        s.files.remove(i);
                    }
                    "up" if i > 0 => s.files.swap(i, i - 1),
                    "down" if i + 1 < s.files.len() => s.files.swap(i, i + 1),
                    _ => {}
                }
            }
        }),
        "open" => {
            let dir = UI
                .with(|s| s.borrow().dest().map(Path::to_path_buf))
                .context("输出目录不可用")?;
            ensure!(dir.is_dir() && super::local(&dir), "无法打开文件夹");
            return crate::shell::open_path(&dir, false);
        }
        "start" => return start(h, v),
        "close" => {
            post(h, WM_CLOSE);
            return Ok(());
        }
        _ => return Ok(()),
    }
    sync();
    Ok(())
}
unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        COMMAND => {
            if let Some(v) = UI.with(|s| s.borrow_mut().pending.pop_front()) {
                if let Err(e) = handle(h, v) {
                    emit(json!({"type":"error","text":format!("{e:#}")}))
                }
            }
        }
        BROADCAST => {
            if let Some(v) = UI.with(|s| s.borrow().rx.as_ref().and_then(|r| r.try_recv().ok())) {
                if v["type"] == "finish" {
                    let close = UI.with(|s| {
                        let mut s = s.borrow_mut();
                        s.rx = None;
                        s.stop = None;
                        s.closing
                    });
                    if close {
                        post(h, WM_CLOSE)
                    }
                }
                emit(v)
            }
        }
        WM_TIMER if w.0 == 77 => {
            let _ = KillTimer(Some(h), 77);
            fatal(h, "转换界面加载超时。".into())
        }
        ERROR_UI => {
            let _ = KillTimer(Some(h), 77);
            let msg = UI.with(|s| s.borrow_mut().web_error.take().unwrap_or_default());
            alert(&msg);
            post(h, WM_CLOSE)
        }
        WM_SIZE => {
            if let Some(c) = controller() {
                let _ = set_bounds(h, &c);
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
        WM_GETMINMAXINFO if l.0 != 0 => {
            let (x, y) = layout::size_for(h, 420, 400);
            (*(l.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x, y };
        }
        WM_CLOSE => {
            if UI.with(|s| s.borrow().picker) {
                return LRESULT(0);
            }
            let running = UI.with(|s| {
                let mut s = s.borrow_mut();
                if let Some(stop) = &s.stop {
                    stop.store(true, Ordering::Relaxed);
                    s.closing = true;
                    true
                } else {
                    false
                }
            });
            if running {
                emit(json!({"type":"closing"}))
            } else {
                let _ = DestroyWindow(h);
            }
        }
        WM_DESTROY => {
            if let Some(c) = UI.with(|s| s.borrow_mut().ctrl.take()) {
                let _ = c.Close();
            }
            PostQuitMessage(0)
        }
        _ => return DefWindowProcW(h, m, w, l),
    }
    LRESULT(0)
}
struct Com;
impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}
unsafe fn ui() -> Result<()> {
    CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
    let _com = Com;
    let app = HINSTANCE(GetModuleHandleW(None)?.0);
    // Snapshot the calling window's theme without reopening the user's catalog.
    let theme = std::env::var(super::THEME)
        .ok()
        .and_then(|s| Theme::parse(&s))
        .unwrap_or_default();
    let icon = theme.resource();
    let mark = MARKS
        .get(icon.saturating_sub(101))
        .copied()
        .unwrap_or(MARKS[0]);
    UI.with(|s| s.borrow_mut().html = theme.page(PAGE).replace("<!--ART-->", mark));
    let class = w!("Perch.Desktop.Convert");
    let wc = WNDCLASSW {
        lpszClassName: class,
        hInstance: app,
        lpfnWndProc: Some(proc),
        hIcon: LoadIconW(Some(app), PCWSTR(icon as _))?,
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        hbrBackground: HBRUSH((COLOR_WINDOW.0 as usize + 1) as _),
        ..Default::default()
    };
    ensure!(RegisterClassW(&wc) != 0, "无法创建转换窗口。");
    let h = CreateWindowExW(
        WS_EX_APPWINDOW,
        class,
        TITLE,
        WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        678,
        668,
        None,
        None,
        Some(app),
        None,
    )?;
    let rc = layout::work_area(h);
    let (w, height) = layout::size_for(h, 678, 668);
    SetWindowPos(
        h,
        None,
        (rc.left + rc.right - w) / 2,
        (rc.top + rc.bottom - height) / 2,
        w,
        height,
        SWP_NOACTIVATE | SWP_NOZORDER,
    )?;
    let dark = u32::from(theme == Theme::Night);
    let _ = DwmSetWindowAttribute(
        h,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        std::ptr::addr_of!(dark).cast(),
        std::mem::size_of_val(&dark) as _,
    );
    let round = DWMWCP_ROUND;
    let _ = DwmSetWindowAttribute(
        h,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        std::ptr::addr_of!(round).cast(),
        std::mem::size_of_val(&round) as _,
    );
    let _ = SetTimer(Some(h), 77, 30000, None);
    begin(h).context("请检查 Microsoft Edge WebView2 运行时和临时目录")?;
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
pub fn run() -> Result<()> {
    unsafe { ui() }
}
