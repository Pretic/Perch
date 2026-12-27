//! Owned, disposable WebView controllers. No hidden OCR process and no extra profile.
use super::*;
#[path = "platform/windows/capture.rs"]
mod capture;
#[path = "platform/windows/shot_export.rs"]
mod shot_export;
#[path = "platform/windows/snip.rs"]
mod snip;
const ROLL: u32 = WM_APP + 108;
const FIRST_FRAME: u32 = WM_APP + 110;
const OPEN_EDITOR: u32 = WM_APP + 111;
const CLOSE_PANEL: u32 = WM_APP + 109;
const CLASSNAME: PCWSTR = w!("Perch.Desktop.Reader");
const READY: u32 = WM_APP + 105;
const SNIP: u32 = WM_APP + 106;
const FAIL: u32 = WM_APP + 107;
struct Panel {
    media: Arc<crate::media::Session>,
    hwnd: HWND,
    app: Arc<App>,
    seed: Value,
    ctrl: RefCell<Option<ICoreWebView2Controller>>,
    tx: mpsc::Sender<String>,
    rx: mpsc::Receiver<String>,
    busy: Cell<bool>,
    ready: Cell<bool>,
    pending: Cell<bool>,
    editor_starting: Cell<bool>,
    frame: RefCell<Option<capture::Shot>>,
    export: RefCell<Option<perch_capture::Export>>,
    saving: Cell<bool>,
    ocr_clipboard: Cell<Option<u32>>,
    deferred: RefCell<Option<(String, bool)>>,
}
thread_local! {static WINDOWS:RefCell<Vec<Rc<Panel>>>=const{RefCell::new(Vec::new())};}
fn find(win: HWND) -> Option<Rc<Panel>> {
    WINDOWS.with(|a| a.borrow().iter().find(|p| p.hwnd == win).cloned())
}
fn by_name(kind: &str) -> Option<Rc<Panel>> {
    WINDOWS.with(|a| a.borrow().iter().find(|p| p.seed["kind"] == kind).cloned())
}
pub(super) unsafe fn close_reader() {
    if let Some(p) = by_name("reader") {
        let _ = DestroyWindow(p.hwnd);
    }
}
pub(super) unsafe fn open(h: &Host, seed: Value) -> Result<()> {
    let ocr = seed["kind"] == "ocr";
    let shoot = seed["kind"] == "capture";
    let keep_quick = shoot && seed["fromHotkey"] == true;
    ensure!(!h.app.stop.load(Ordering::Acquire), "Perch 正在退出");
    if (ocr || shoot) && (snip::active() || capture::active()) {
        return Ok(());
    }
    let mut seed = seed;
    if shoot {
        let enabled = {
            let settings = h.app.settings.lock().unwrap();
            ensure!(settings.tool_capture, "请在设置中启用截图与标注");
            settings.tool_ocr
        };
        if let Some(old) = by_name("capture") {
            if old.ready.get() && !old.saving.get() {
                let _ = ShowWindow(
                    old.hwnd,
                    if IsIconic(old.hwnd).as_bool() {
                        SW_RESTORE
                    } else {
                        SW_SHOW
                    },
                );
                let _ = SetForegroundWindow(old.hwnd);
            }
            return Ok(());
        }
        let theme = h.app.appearance.current().name();
        let cycle = if theme == "auto" {
            crate::appearance::PHASES[crate::appearance::local_phase()]
        } else {
            ""
        };
        seed = json!({"kind":"capture","ocr":enabled,"ocrHint":enabled && seed["ocrHint"]==true,"theme":theme,"cycle":cycle});
    } else if ocr {
        ensure!(
            h.app.settings.lock().unwrap().tool_ocr,
            "请在设置中启用文字识别工具"
        );
        if let Some(p) = by_name("ocr") {
            ensure!(!p.busy.get(), "正在识别上一张图片，请稍后再试");
            let _ = ShowWindow(p.hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(p.hwnd);
            if seed["capture"] == true {
                if p.ready.get() {
                    signal(p.hwnd, SNIP)
                } else {
                    p.pending.set(true)
                }
            }
            return Ok(());
        }
    } else {
        ensure!(
            seed["kind"] == "reader" && seed["item"].is_object(),
            "请先选择一份文档"
        );
        close_reader();
    }
    let instance: HINSTANCE = GetModuleHandleW(None)?.into();
    let class = WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: instance,
        lpszClassName: CLASSNAME,
        hIcon: h.icon,
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        hbrBackground: HBRUSH((COLOR_WINDOW.0 as usize + 1) as *mut _),
        ..Default::default()
    };
    RegisterClassW(&class);
    // Create on the owner's monitor so the preferred size uses its DPI
    // immediately, even when the primary and secondary scales differ.
    let rect = work_area(h.hwnd);
    let hwnd = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        CLASSNAME,
        if shoot {
            w!("Perch  ·  截图与标注")
        } else if ocr {
            w!("Perch  ·  文字识别")
        } else {
            w!("Perch  ·  原文预览")
        },
        WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
        rect.left,
        rect.top,
        720.min(rect.right - rect.left),
        610.min(rect.bottom - rect.top),
        None,
        None,
        Some(instance),
        None,
    )?;
    let (w, hgt) = if shoot {
        size_for(hwnd, 1060, 750)
    } else if ocr {
        size_for(hwnd, 700, 520)
    } else {
        size_for(hwnd, 970, 820)
    };
    let (w, hgt) = (
        w.min(rect.right - rect.left),
        hgt.min(rect.bottom - rect.top),
    );
    let (tx, rx) = mpsc::channel();
    let p = Rc::new(Panel {
        media: Arc::default(),
        hwnd,
        app: h.app.clone(),
        seed,
        tx,
        rx,
        busy: Cell::new(false),
        ready: Cell::new(false),
        pending: Cell::new(false),
        editor_starting: Cell::new(false),
        frame: RefCell::new(None),
        export: RefCell::new(None),
        saving: Cell::new(false),
        ocr_clipboard: Cell::new(None),
        deferred: RefCell::new(None),
        ctrl: RefCell::new(None),
    });
    WINDOWS.with(|a| a.borrow_mut().push(p.clone()));
    if let Err(e) = SetWindowPos(
        hwnd,
        None,
        rect.left + (rect.right - rect.left - w) / 2,
        rect.top + (rect.bottom - rect.top - hgt) / 2,
        w,
        hgt,
        if shoot {
            SWP_NOZORDER | SWP_NOACTIVATE
        } else {
            SWP_NOZORDER | SWP_SHOWWINDOW
        },
    ) {
        let _ = DestroyWindow(hwnd);
        return Err(e.into());
    }
    // No WebView2 controller, canvas or renderer on a native quick copy.
    // The editor is bootstrapped exactly once, after an explicit action.
    let start = if shoot {
        if keep_quick {
            h.desk.hold_for_capture(hwnd);
        }
        PostMessageW(Some(hwnd), SNIP, WPARAM(0), LPARAM(0)).map_err(Into::into)
    } else {
        let _ = SetForegroundWindow(hwnd);
        start_controller(&p)
    };
    if start.is_err() {
        let _ = DestroyWindow(hwnd);
    }
    start
}

unsafe fn start_controller(p: &Rc<Panel>) -> Result<()> {
    let folder = crate::data_dir::webview()?;
    let weak = Rc::downgrade(p);
    let cb = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |status, env| {
        if let Some(panel) = weak.upgrade().filter(|p| p.live()) {
            let w = Rc::downgrade(&panel);
            let c =
                CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |hr, ctrl| {
                    if let Some(p) = w.upgrade().filter(|p| p.live()) {
                        if hr.is_err() || ctrl.is_none() || p.prepare(ctrl.unwrap()).is_err() {
                            signal(p.hwnd, FAIL)
                        }
                    }
                    Ok(())
                }));
            if status.is_err()
                || env.is_none()
                || env
                    .unwrap()
                    .CreateCoreWebView2Controller(panel.hwnd, &c)
                    .is_err()
            {
                signal(panel.hwnd, FAIL)
            }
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
unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let Some(p) = find(hwnd) else {
        return DefWindowProcW(hwnd, msg, wp, lp);
    };
    match msg {
        WM_SIZE => p.size(),
        WM_MOVE | WM_MOVING => {
            if let Some(c) = p.ctrl.borrow().clone() {
                let _ = c.NotifyParentWindowPositionChanged();
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_SETFOCUS => {
            if let Some(c) = p.ctrl.borrow().clone() {
                let _ = c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
            }
        }
        WM_KEYDOWN if wp.0 == 27 && p.ctrl.borrow().is_none() => {
            signal(hwnd, WM_CLOSE);
        }
        WM_DPICHANGED if lp.0 != 0 => {
            layout::reflow(hwnd, Some(*(lp.0 as *const RECT)));
            p.size();
            if let Some(c) = p.ctrl.borrow().clone() {
                let _ = c.NotifyParentWindowPositionChanged();
            }
        }
        WM_GETMINMAXINFO if lp.0 != 0 => {
            let (x, y) = size_for(hwnd, 452, 364);
            (*(lp.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x, y };
        }
        WM_SYSCOMMAND if wp.0 & 0xfff0 == SC_RESTORE as usize => {
            let result = DefWindowProcW(hwnd, msg, wp, lp);
            layout::reflow(hwnd, None);
            return result;
        }
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE
            if msg == WM_DISPLAYCHANGE || wp.0 == SPI_SETWORKAREA.0 as usize =>
        {
            layout::reflow(hwnd, None);
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_TIMER if wp.0 == 91 && p.seed["kind"] == "capture" && !p.ready.get() => {
            signal(hwnd, FAIL)
        }
        WM_CLOSE | CLOSE_PANEL if p.saving.get() => {}
        WM_CLOSE
            if p.ready.get()
                && p.seed["kind"] == "capture"
                && p.frame.borrow().is_some()
                && !capture::active()
                && !snip::active() =>
        {
            p.post(r#"{"event":"shotClose"}"#)
        }
        WM_CLOSE | CLOSE_PANEL => {
            let _ = DestroyWindow(hwnd);
        }
        WM_DESTROY => {
            WINDOWS.with(|a| a.borrow_mut().retain(|i| i.hwnd != hwnd));
            snip::detach(hwnd);
            capture::detach(hwnd);
            if let Some(main) = host() {
                main.desk.finish_capture(hwnd, true);
            }
            p.media.reset();
            let ctrl = p.ctrl.take();
            if let Some(c) = ctrl {
                let _ = c.Close();
            }
        }
        READY => {
            while let Ok(r) = p.rx.try_recv() {
                p.saving.set(false);
                p.busy.set(false);
                p.post(&r)
            }
        }
        OPEN_EDITOR
            if p.seed["kind"] == "capture"
                && p.deferred.borrow().is_some()
                && !p.ready.get()
                && !p.editor_starting.replace(true) =>
        {
            // Defer startup until after the native selection/scroll WndProc returns.
            if SetTimer(Some(hwnd), 91, 20000, None) == 0 || start_controller(&p).is_err() {
                signal(hwnd, FAIL)
            }
        }
        FIRST_FRAME => {
            let event = p.deferred.take();
            if let Some((msg, focus)) = event {
                capture::notify(&p, msg, focus)
            }
        }
        SNIP if !p.busy.get() && matches!(p.seed["kind"].as_str(), Some("capture" | "ocr")) => {
            let start = || -> Result<()> {
                ensure!(!capture::active(), "请先完成长截图");
                let enabled = {
                    let s = p.app.settings.lock().unwrap();
                    if p.seed["kind"] == "capture" {
                        s.tool_capture
                    } else {
                        s.tool_ocr
                    }
                };
                ensure!(enabled, "工具已关闭，请在设置中重新开启");
                snip::select(hwnd)
            };
            if let Err(e) = start() {
                if p.seed["kind"] == "capture" {
                    capture::error(&p, e)
                } else {
                    p.post(&json!({"event":"ocrError","message":e.to_string()}).to_string())
                }
            }
        }
        ROLL if p.seed["kind"] == "capture" && !p.busy.get() => {
            if let Err(e) = capture::start(&p) {
                capture::error(&p, e)
            }
        }
        FAIL if p.saving.get() => {
            let _ = SetTimer(Some(hwnd), 92, 500, None);
        }
        WM_TIMER if wp.0 == 92 && !p.saving.get() => signal(hwnd, FAIL),
        FAIL => {
            let _ = DestroyWindow(hwnd);
            alert("Perch 无法创建独立窗口，请检查 WebView2 运行时。")
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}
impl Panel {
    fn live(&self) -> bool {
        find(self.hwnd).is_some_and(|p| std::ptr::eq(p.as_ref(), self))
    }
    unsafe fn size(&self) {
        if let Some(c) = self.ctrl.borrow().clone() {
            let mut rc = RECT::default();
            if GetClientRect(self.hwnd, &mut rc).is_ok() {
                let _ = c.SetBounds(rc);
            }
        }
    }
    unsafe fn post(&self, str: &str) {
        if let Some(c) = self.ctrl.borrow().clone() {
            if let Ok(web) = c.CoreWebView2() {
                let _ = web.PostWebMessageAsJson(&HSTRING::from(str));
            }
        }
    }
    unsafe fn prepare(self: &Rc<Self>, c: ICoreWebView2Controller) -> Result<()> {
        let web = c.CoreWebView2()?;
        if self.seed["kind"] == "reader" {
            crate::media::attach(&web, &self.media);
        }
        let opts = web.Settings()?;
        opts.SetAreDevToolsEnabled(false)?;
        opts.SetIsStatusBarEnabled(false)?;
        opts.SetAreHostObjectsAllowed(false)?;
        opts.SetIsWebMessageEnabled(true)?;
        if let Ok(s) = opts.cast::<ICoreWebView2Settings3>() {
            s.SetAreBrowserAcceleratorKeysEnabled(false)?
        }
        let mut tok = 0;
        let mut first = true;
        web.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, a| {
                if let Some(a) = a {
                    let mut uri = PWSTR::null();
                    a.Uri(&mut uri)?;
                    let uri = take_pwstr(uri);
                    if !first || !(uri == "about:blank" || uri.starts_with("data:text/html")) {
                        a.SetCancel(true)?
                    }
                    first = false;
                }
                Ok(())
            })),
            &mut tok,
        )?;
        web.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(|_, a| {
                if let Some(a) = a {
                    a.SetHandled(true)?
                }
                Ok(())
            })),
            &mut tok,
        )?;
        let weak = Rc::downgrade(self);
        if self.seed["kind"] == "capture" {
            let weak = Rc::downgrade(self);
            web.add_ProcessFailed(
                &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                    if let (Some(a), Some(p)) = (args, weak.upgrade()) {
                        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED;
                        a.ProcessFailedKind(&mut kind)?;
                        if matches!(
                            kind,
                            COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
                                | COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
                        ) {
                            signal(p.hwnd, FAIL)
                        }
                    }
                    Ok(())
                })),
                &mut tok,
            )?;
        }
        web.add_WebMessageReceived(
            &WebMessageReceivedEventHandler::create(Box::new(move |_, a| {
                if let (Some(a), Some(p)) = (a, weak.upgrade()) {
                    let mut s = PWSTR::null();
                    a.Source(&mut s)?;
                    let source = take_pwstr(s);
                    if source != "about:blank" && !source.starts_with("data:text/html") {
                        return Ok(());
                    }
                    let mut m = PWSTR::null();
                    a.WebMessageAsJson(&mut m)?;
                    let m = take_pwstr(m);
                    if m.len() <= 9_000_000 {
                        if let Ok(v) = serde_json::from_str::<Value>(&m) {
                            if let Some(id) = v["id"].as_u64() {
                                match p.handle(id, v) {
                                    Ok(None) => {}
                                    Ok(Some(a)) => p.post(&response(id, Ok(a))),
                                    Err(e) => p.post(&response(id, Err(e))),
                                }
                            }
                        }
                    }
                }
                Ok(())
            })),
            &mut tok,
        )?;
        self.ctrl.replace(Some(c.clone()));
        self.size();
        c.SetIsVisible(true)?;
        let html = if self.seed["kind"] == "capture" {
            opts.SetAreDefaultContextMenusEnabled(false)?;
            self.app
                .appearance
                .current()
                .page(include_str!("../ui/capture.html"))
                .into_owned()
        } else {
            self.app.appearance.current().page(UI_HTML).replacen(
                "<head>",
                "<head><meta name=\"perch-panel\" content=\"1\">",
                1,
            )
        };
        web.NavigateToString(&HSTRING::from(crate::web_policy::seal(&html)?))?;
        if GetForegroundWindow() == self.hwnd {
            let _ = c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
        }
        Ok(())
    }
    unsafe fn begin_ocr(&self) {
        let seq = windows::Win32::System::DataExchange::GetClipboardSequenceNumber();
        self.ocr_clipboard.set((seq != 0).then_some(seq));
    }
    unsafe fn handle(&self, id: u64, v: Value) -> Result<Option<Value>> {
        let op = v["op"].as_str().unwrap_or("");
        let mut image = None;
        let shoot = self.seed["kind"] == "capture";
        match op {
            "panelInit" => {
                if !self.ready.replace(true) && shoot {
                    let _ = KillTimer(Some(self.hwnd), 91);
                    signal(self.hwnd, FIRST_FRAME);
                }
                let mut seed = self.seed.clone();
                if shoot {
                    let s = self.app.settings.lock().unwrap();
                    seed["windowsOcr"] = json!(crate::recognition::effective_engine(&s.ocr_engine) == "windows");
                }
                if self.pending.replace(false) {
                    seed["capture"] = json!(true)
                }
                return Ok(Some(seed));
            }
            "hide" => {
                signal(self.hwnd, CLOSE_PANEL);
                return Ok(Some(json!(true)));
            }
            "ocrBegin" if shoot || self.seed["kind"] == "ocr" => {
                ensure!(!self.busy.get(), "正在识别，请稍候");
                self.begin_ocr();
                return Ok(Some(json!(true)));
            }
            "copy" if v["automatic"] == true => {
                let Some(seq) = self.ocr_clipboard.take() else {
                    return Ok(Some(json!(false)));
                };
                if self.busy.get() || !self.live() || GetForegroundWindow() != self.hwnd {
                    return Ok(Some(json!(false)));
                }
                return copy_text_checked(self.hwnd, v["text"].as_str().unwrap_or(""), Some(seq))
                    .map(Some);
            }
            "copy" => {
                self.ocr_clipboard.set(None);
                return copy_text(self.hwnd, v["text"].as_str().unwrap_or("")).map(Some);
            }
            "traceSelection" => {
                // The selection is an ephemeral literal, never an action, web query or clipboard item.
                let q = v["q"].as_str().unwrap_or("").trim();
                ensure!(
                    !q.is_empty() && q.chars().count() <= 240,
                    "请选取 1 至 240 个字符"
                );
                let main = host().context("请打开 Perch 主窗口")?;
                ensure!(
                    !self.app.stop.load(Ordering::Acquire) && main.desk.transfer.borrow().is_none(),
                    "请稍候再试"
                );
                main.desk
                    .transfer
                    .replace(Some(json!({"event":"transfer","mode":"trace","q":q})));
                signal(main.hwnd, BRING_UP);
                return Ok(Some(json!(true)));
            }
            "appearance" => {
                return self
                    .app
                    .appearance_request(&json!({"op":"appearance"}))
                    .map(Some)
            }
            "snip" if shoot || self.seed["kind"] == "ocr" => {
                ensure!(!self.busy.get(), "正在识别，请稍候");
                signal(self.hwnd, SNIP);
                return Ok(Some(json!(true)));
            }
            "frame" | "scroll" | "exportBegin" | "exportPart" if shoot => {
                return capture::handle(self, &v).map(Some)
            }
            "exportFinish" if shoot => {
                ensure!(self.export.borrow().is_some(), "请重新导出截图");
            }
            "readImage" if shoot || self.seed["kind"] == "ocr" => {
                image = Some(decode(&v)?);
            }
            "mediaStop" if self.seed["kind"] == "reader" => {
                self.media.reset();
                return Ok(Some(json!(true)));
            }
            "mediaPlay" | "appIcons" | "preview" | "chunk" | "pdfPage" | "imagePage" | "open"
            | "status"
                if self.seed["kind"] == "reader" => {}
            _ => bail!("独立窗口不支持此操作"),
        }
        // Do not retain the base64 request alongside the OCR pixels while the worker runs.
        let request = if image.is_some() {
            json!({"layout":shoot,"regular":shoot && v["regular"]==true})
        } else {
            v
        };
        self.work(id, request, image)?;
        Ok(None)
    }
    fn work(&self, id: u64, v: Value, image: Option<(usize, usize, Vec<u8>)>) -> Result<()> {
        ensure!(!self.busy.replace(true), "读取中，请稍候");
        let export = if v["op"] == "exportFinish" {
            self.export.take()
        } else {
            None
        };
        self.saving.set(export.is_some());
        let tx = self.tx.clone();
        let key = self.hwnd.0 as usize;
        let app = self.app.clone();
        let play = (v["op"] == "mediaPlay").then(|| (self.media.clone(), self.media.reset()));
        if let Err(e) = thread::Builder::new()
            .name("PerchStudio".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if let Some(out) = export {
                        shot_export::finish(&out, key as isize).map(Value::Bool)
                    } else if let Some((w, h, pix)) = image {
                        read(&app, w, h, pix, v["layout"] == true, v["regular"] == true)
                    } else {
                        if let Some((session, ticket)) = play {
                            session.prepare(&app, &v, ticket)
                        } else {
                            app.request(v)
                        }
                    }
                }))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("处理失败，请更换内容后重试")));
                let reply = if id == 0 {
                    match result {
                        Ok(r) => json!({"event":"ocrText","result":r}),
                        Err(e) => json!({"event":"ocrError","message":e.to_string()}),
                    }
                    .to_string()
                } else {
                    response(id, result)
                };
                if tx.send(reply).is_ok() {
                    unsafe { signal(HWND(key as *mut _), READY) }
                }
            })
        {
            self.saving.set(false);
            self.busy.set(false);
            return Err(e.into());
        }
        Ok(())
    }
}
fn read(app: &App, w: usize, h: usize, pixels: Vec<u8>, layout: bool, regular: bool) -> Result<Value> {
    let s = app.settings.lock().unwrap().clone();
    ensure!(s.tool_ocr, "文字识别工具已禁用");
    let engine = crate::recognition::effective_engine(&s.ocr_engine);
    let data = match s.ocr_engine.as_str() {
        "paddle" | "tesseract" => s.ocr_data.as_str(),
        _ => "",
    };
    let value = crate::ocr::extract(w, h, pixels, engine, data, layout, regular)?;
    ensure!(
        !value.text.trim().is_empty(),
        "未识别出文字，请放大内容后重新截取"
    );
    Ok(
        json!({"text":value.text,"packed":value.packed,"engine":engine,"w":w,"h":h,"boxes":value.boxes,"boxWidth":value.width,"boxHeight":value.height}),
    )
}
fn decode(v: &Value) -> Result<(usize, usize, Vec<u8>)> {
    let w = v["w"].as_u64().unwrap_or(0) as usize;
    let h = v["h"].as_u64().unwrap_or(0) as usize;
    ensure!(w > 0 && h > 0 && w <= 2400 && h <= 2400, "图片尺寸不支持");
    let data = v["gray"].as_str().context("未收到图片")?;
    ensure!(data.len() == (w * h).div_ceil(3) * 4, "图片数据不完整");
    let mut out = Vec::with_capacity(w * h);
    let mut buf = 0u32;
    let mut bits = 0;
    for c in data.bytes() {
        let digit = match c {
            b'A'..=b'Z' => c - 65,
            b'a'..=b'z' => c - 71,
            b'0'..=b'9' => c + 4,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => bail!("图片字符无效"),
        };
        buf = (buf << 6) | digit as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8)
        }
    }
    ensure!(out.len() == w * h, "图片解码不完整");
    Ok((w, h, out))
}
