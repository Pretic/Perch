//! Windows search launcher and file dialog companion.
//! Only UI-thread callbacks deal with HWND/WebView2. Directory enumeration,
//! SQLite and COM work run outside the message loop.
use super::*;
#[path = "activate.rs"]
mod activate;
#[path = "frame_watch.rs"]
mod frame_watch;
#[path = "quick_frame.rs"]
mod quick_frame;
#[path = "quick_start.rs"]
mod quick_start;
pub(super) use quick_start::{FINISH_INPUT, WARM};
#[path = "shortcuts.rs"]
mod shortcuts;
use crate::{
    assistant::{self, Binding, Suggestion, Taps},
    follow::{self, Dialog},
    store,
};
use activate::Lease;
use std::sync::atomic::AtomicU64;
use windows::Win32::{
    Graphics::Dwm::*,
    UI::Input::{
        KeyboardAndMouse::{
            GetAsyncKeyState, GetDoubleClickTime, GetFocus, ReleaseCapture, SetFocus,
            HOT_KEY_MODIFIERS, VK_CONTROL, VK_LCONTROL, VK_RCONTROL,
        },
        *,
    },
};
pub(super) const QUICK_CLASS: PCWSTR = w!("Perch.Desktop.Palette");
pub(super) const POPUP_BIT: u64 = 1 << 55;
pub(super) const OPEN_QUICK: u32 = WM_APP + 40;
pub(super) const REFRESH_SETTINGS: u32 = WM_APP + 41;
pub(super) const DESKTOP: u32 = WM_APP + 42;
pub(super) const FOLDER_DONE: u32 = WM_APP + 43;
pub(super) const USAGE_CLEARED: u32 = WM_APP + 44;
pub(super) const PROBE: usize = 0x4351;
pub(super) const PROBE_AGAIN: usize = 0x4352;
pub(super) const RELEASE: usize = 0x4353;
pub(super) const BLUR: usize = 0x4354;
pub(super) const ACTIVATE_RETRY: usize = 0x4355;
pub(super) const FOCUS_QUERY: usize = 0x4357;
pub(super) const WAIT_CLICK: usize = 0x4358;
pub(super) const FRAME_WATCH: usize = 0x4359;
const SHORTCUT: i32 = 20;
const JUMP: i32 = 21;

const POPUP_HTML: &str = include_str!("../../../ui/quick.html");
thread_local! {pub(super) static POPUP:RefCell<Option<Rc<Host>>>=const{RefCell::new(None)};}
pub(super) fn popup() -> Option<Rc<Host>> {
    POPUP.with(|s| s.borrow().clone())
}
fn window(d: Dialog) -> HWND {
    HWND(d.hwnd as *mut _)
}
enum Action {
    Load,
    Pin(String, bool),
    Go(String),
    Auto(follow::Explorer, std::time::Instant),
    Remember(String),
}
struct Work {
    rev: u64,
    dialog: Option<Dialog>,
    id: u64,
    action: Action,
    known: bool,
    own_path: Option<String>,
}
enum Payload {
    Rows(Vec<Suggestion>, String),
    Switched,
    SetFolder(String),
}
struct Answer {
    rev: u64,
    id: u64,
    dialog: Option<Dialog>,
    path: Option<String>,
    auto: bool,
    result: Result<Payload>,
}
fn execute(app: &App, mut w: Work, live: &AtomicU64) -> Result<Payload> {
    let auto = matches!(w.action, Action::Auto(..));
    if let Action::Auto(frame, since) = w.action {
        // Never navigate from the generic recommendations. Resolve the exact
        // Explorer that was in the foreground between visits to this picker.
        let path = follow::explorer_path(frame)?;
        ensure!(
            since.elapsed() < Duration::from_millis(2100) && live.load(Ordering::Acquire) == w.rev,
            "目录切换已过期"
        );
        ensure!(frame.current(), "资源管理器标签页已经切换");
        w.action = Action::Go(path);
    }
    // No clipboard or foreground operation for arbitrary text from the page.
    if let Action::Go(ref path) | Action::Pin(ref path, _) = w.action {
        let p = Path::new(path);
        ensure!(
            p.is_absolute() && !path.contains(['\n', '\r', '\0']),
            "仅支持有效的文件夹路径"
        );
        if !w.known {
            let db = store::connect(&app.path)?;
            ensure!(
                db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM entries WHERE path=? AND kind='folder')",
                    [path],
                    |r| r.get::<_, bool>(0)
                )?,
                "文件夹已更新，请重新查找"
            );
        }
    }
    let key = w.dialog.map(follow::app_key).unwrap_or_default();
    if let Action::Go(path) = w.action {
        if let Some(d) = w.dialog {
            ensure!(live.load(Ordering::Acquire) == w.rev, "选择窗口已切换");
            if d.is_own() {
                if !auto {
                    ensure!(Path::new(&path).is_dir(), "文件夹暂时不可用");
                }
                return Ok(Payload::SetFolder(path));
            }
            follow::navigate(d, &path)?;
            if let Ok(mut db) = store::connect(&app.path) {
                let _ = db.busy_timeout(Duration::from_millis(120));
                let _ = assistant::remember(&mut db, &key, &path);
            }
        } else {
            ensure!(Path::new(&path).is_dir(), "目录暂不可用");
            open_path(Path::new(&path), false)?;
        }
        return Ok(Payload::Switched);
    }
    let mut db = store::connect(&app.path)?;
    if let Action::Pin(path, enabled) = w.action {
        assistant::pin(&mut db, &path, enabled)?
    }
    let current = w
        .own_path
        .or_else(|| {
            w.dialog
                .filter(|d| !d.is_own())
                .and_then(follow::current_path)
        })
        .unwrap_or_default();
    let open = if w.dialog.is_some() {
        follow::explorers().unwrap_or_default()
    } else {
        vec![]
    };
    Ok(Payload::Rows(
        assistant::suggestions(&db, &open, &current, &key)?,
        current,
    ))
}
pub(super) struct Desk {
    pub main: HWND,
    hotkey: RefCell<String>,
    ocr_hotkey: RefCell<String>,
    ocr_registered: Cell<bool>,
    capture_hotkey: RefCell<String>,
    follow_key: RefCell<String>,
    capture_registered: Cell<bool>,
    capture_loan: Cell<crate::shot_focus::Loan>,
    error: RefCell<String>,
    registered: Cell<bool>,
    monitor: RefCell<Option<follow::Monitor>>,
    recording: Cell<Option<std::time::Instant>>,
    taps: RefCell<Taps>,
    // Cached on the UI thread. WM_INPUT never waits for the settings lock.
    p_taps: Cell<u8>,
    // Current-process diagnostics only. No keystrokes, paths or event log.
    shortcut_count: Cell<u64>,
    frame: RefCell<frame_watch::Watch>,
    health: RefCell<crate::launch_health::Health>,
    startup: quick_start::Startup,
    release_tick: Cell<Option<u32>>,
    launching_since: Cell<Option<(std::time::Instant, bool)>>,
    last_ready: Cell<Option<(u64, bool, bool)>>,
    activation: Cell<Option<Lease>>,
    direct: Cell<bool>,
    sticky: Cell<bool>,
    pub(super) paired: Cell<bool>,
    escapes: RefCell<assistant::Escapes>,
    dialog: Cell<Option<Dialog>>,
    dismissed: Cell<Option<Dialog>>,
    returning: Cell<Option<Dialog>>,
    show_bar: Cell<bool>,
    automatic: Cell<bool>,
    jump: Cell<bool>,
    expanded: Cell<bool>,
    pub shown: Cell<bool>,
    current: RefCell<String>,
    rows: RefCell<Vec<Suggestion>>,
    revision: Arc<AtomicU64>,
    tx: mpsc::SyncSender<Work>,
    rx: mpsc::Receiver<Answer>,
    pub transfer: RefCell<Option<Value>>,
    pub note: RefCell<Option<Value>>,
}
impl Desk {
    pub fn new(main: HWND, app: Arc<App>) -> Result<Self> {
        let address = main.0 as usize;
        let (tx, jobs) = mpsc::sync_channel::<Work>(6);
        let (reply, rx) = mpsc::channel::<Answer>();
        let revision = Arc::new(AtomicU64::new(1));
        let live = revision.clone();
        thread::Builder::new()
            .name("FolderSwitch".into())
            .spawn(move || {
                for work in jobs {
                    if app.stop.load(Ordering::Acquire) {
                        break;
                    }
                    let (rev, id, dialog) = (work.rev, work.id, work.dialog);
                    if let Action::Remember(p) = &work.action {
                        if let Some(d) = dialog {
                            if let Ok(mut db) = store::connect(&app.path) {
                                let _ = db.busy_timeout(Duration::from_millis(120));
                                let _ = assistant::remember(&mut db, &follow::app_key(d), p);
                            }
                        }
                        continue;
                    }
                    let auto = matches!(&work.action, Action::Auto(..));
                    let path = match &work.action {
                        Action::Go(p) => Some(p.clone()),
                        _ => None,
                    };
                    if rev != live.load(Ordering::Acquire)
                        && !matches!(work.action, Action::Pin(..))
                    {
                        continue;
                    }
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        execute(&app, work, &live)
                    }))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("无法读取文件夹，请重试")));
                    if reply
                        .send(Answer {
                            rev,
                            id,
                            dialog,
                            path,
                            auto,
                            result,
                        })
                        .is_err()
                    {
                        break;
                    }
                    unsafe { signal(HWND(address as *mut _), FOLDER_DONE) }
                }
            })?;
        Ok(Self {
            main,
            hotkey: Default::default(),
            ocr_hotkey: Default::default(),
            ocr_registered: Default::default(),
            capture_hotkey: Default::default(),
            follow_key: Default::default(),
            capture_registered: Cell::new(false),
            capture_loan: Default::default(),
            error: Default::default(),
            registered: Cell::new(false),
            monitor: Default::default(),
            recording: Default::default(),
            taps: Default::default(),
            p_taps: Cell::new(0),
            shortcut_count: Default::default(),
            frame: Default::default(),
            health: Default::default(),
            startup: Default::default(),
            release_tick: Default::default(),
            launching_since: Default::default(),
            last_ready: Default::default(),
            dialog: Cell::new(None),
            dismissed: Cell::new(None),
            activation: Cell::new(None),
            direct: Default::default(),
            sticky: Default::default(),
            paired: Default::default(),
            escapes: Default::default(),
            returning: Cell::new(None),
            show_bar: Cell::new(false),
            automatic: Cell::new(false),
            jump: Cell::new(false),
            expanded: Cell::new(false),
            shown: Cell::new(false),
            current: Default::default(),
            rows: Default::default(),
            revision,
            tx,
            rx,
            transfer: Default::default(),
            note: Default::default(),
        })
    }
    unsafe fn raw(&self, on: bool) -> windows::core::Result<()> {
        let device = RAWINPUTDEVICE {
            usUsagePage: 1,
            usUsage: 6,
            dwFlags: if on { RIDEV_INPUTSINK } else { RIDEV_REMOVE },
            hwndTarget: if on { self.main } else { HWND::default() },
        };
        RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32)
    }
    pub(super) fn raw_enabled(&self) -> bool {
        self.registered.get() && self.hotkey.borrow().as_str() == "DoubleCtrl"
    }
    pub unsafe fn input(&self, lp: LPARAM) {
        if !self.raw_enabled() {
            return;
        }
        let mut input = RAWINPUT::default();
        let mut n = size_of::<RAWINPUT>() as u32;
        let got = GetRawInputData(
            HRAWINPUT(lp.0 as *mut _),
            RID_INPUT,
            Some(std::ptr::addr_of_mut!(input).cast()),
            &mut n,
            size_of::<RAWINPUTHEADER>() as u32,
        );
        if got == u32::MAX
            || got < (size_of::<RAWINPUTHEADER>() + size_of::<RAWKEYBOARD>()) as u32
            || input.header.dwType != RIM_TYPEKEYBOARD.0
        {
            return;
        }
        if self.capture_loan.get().active() || self.capturing() {
            self.taps.borrow_mut().reset();
            return;
        }
        let k = input.data.keyboard;
        let now = GetMessageTime() as u32;
        let down = k.Flags & 1 == 0;
        if k.VKey == 0x1b
            && self.shown.get()
            && [0x10, 0x11, 0x12, 0x5b, 0x5c]
                .iter()
                .all(|&key| GetAsyncKeyState(key) >= 0)
        {
            if let Some(h) = popup() {
                self.native_escape(&h, now, down);
            }
        } else {
            self.escapes.borrow_mut().reset();
        }
        if ![VK_CONTROL.0, VK_LCONTROL.0, VK_RCONTROL.0].contains(&k.VKey) {
            // No key conversion or text capture. Other input cancels a gesture.
            self.taps.borrow_mut().reset();
            return;
        }
        let chord = [0x10, 0x12, 0x5b, 0x5c, 1, 2]
            .iter()
            .any(|&key| GetAsyncKeyState(key) < 0);
        let gesture = self
            .taps
            .borrow_mut()
            .gesture(now, down, chord, GetDoubleClickTime(), self.p_taps.get());
        match gesture {
            assistant::Gesture::Quick => {
                self.count_shortcut();
                self.release_tick.set(Some(now));
                self.launch();
                self.release_tick.take();
            }
            assistant::Gesture::Direct => {
                // Do not promote a pinned background window after an unrelated
                // focus switch. Cold starts may still await the first handoff.
                let fg = GetForegroundWindow();
                if popup().is_some_and(|h| h.hwnd == fg)
                    || self.activation.get().is_some_and(|lease| lease.origin == fg)
                {
                    self.promote();
                }
            }
            assistant::Gesture::Wait => (),
        }
    }
    unsafe fn jump_key(&self, on: bool) {
        if !on {
            if self.jump.replace(false) {
                let _ = UnregisterHotKey(Some(self.main), JUMP);
            }
        } else if !self.jump.get()
            && self
                .dialog
                .get()
                .is_some_and(|d| window(d) == GetForegroundWindow())
        {
            if let Ok(Binding::Key(mods, vk)) = assistant::binding(&self.follow_key.borrow()) {
                self.jump.set(
                    RegisterHotKey(
                        Some(self.main),
                        JUMP,
                        HOT_KEY_MODIFIERS(mods) | MOD_NOREPEAT,
                        vk,
                    )
                    .is_ok(),
                );
            }
        }
    }
    pub unsafe fn configure(&self, app: &App) {
        let prefs = app.settings.lock().unwrap().clone();
        let mut err = Vec::new();
        self.jump_key(false);
        self.show_bar.set(prefs.follow);
        self.register_keys(&prefs, &mut err);
        let target = if prefs.p_enabled && (4..=10).contains(&prefs.p_ctrl_taps) {
            prefs.p_ctrl_taps
        } else { 0 };
        if self.p_taps.replace(target) != target {
            self.taps.borrow_mut().reset();
            if target == 0 { self.direct.set(false); }
            if let Some(h) = popup().filter(|h| self.shown.get() && h.ready.get()) {
                h.send_event(json!({"event":"pEnabled","enabled":target!=0}));
            }
        }
        self.automatic.set(prefs.auto_follow);
        if !prefs.auto_follow && self.returning.take().is_some() {
            self.revision.fetch_add(1, Ordering::Release);
        }
        if !prefs.follow && self.dialog.get().is_some() {
            self.hide(false)
        }
        if prefs.follow || prefs.auto_follow {
            if self.monitor.borrow().is_none() {
                match follow::Monitor::install(self.main, DESKTOP) {
                    Ok(w) => {
                        self.monitor.replace(Some(w));
                    }
                    Err(_) => err.push("文件夹跟随启动失败，请检查系统权限"),
                }
            }
            signal(self.main, DESKTOP);
        } else {
            self.monitor.take();
            self.dismissed.set(None);
            if self.dialog.get().is_some() {
                self.hide(false)
            }
            let _ = KillTimer(Some(self.main), PROBE);
            let _ = KillTimer(Some(self.main), PROBE_AGAIN);
        }
        self.error.replace(err.join("。"));
    }
    pub unsafe fn stop(&self) {
        self.jump_key(false);
        self.release_keys();
        self.monitor.take();
        self.revision.fetch_add(1, Ordering::Release);
    }
    fn count_shortcut(&self) {
        self.shortcut_count
            .set(self.shortcut_count.get().saturating_add(1));
    }
    unsafe fn report_shortcut(&self) {
        if let Some(h) = host().filter(|h| h.ready.get()) {
            h.send_event(json!({"event":"quickStats","info":self.info()}));
        }
    }
    pub fn info(&self) -> Value {
        json!({"shortcutCount":self.shortcut_count.get(),
            "followKey":self.follow_key.borrow().as_str(),"captureHotkey":self.capture_hotkey.borrow().as_str(),"ocrHotkey":self.ocr_hotkey.borrow().as_str(),"ocrRegistered":self.ocr_registered.get(),"captureRegistered":self.capture_registered.get(),"warning":"",
            "lastReady":self.last_ready.get().map(|(ms,cold,foreground)|json!({"ms":ms,"cold":cold,"foreground":foreground})),
            "hotkey":self.hotkey.borrow().as_str(),"registered":self.registered.get(),"follow":self.show_bar.get()&&self.monitor.borrow().is_some(),"autoFollow":self.automatic.get()&&self.monitor.borrow().is_some(),"error":self.error.borrow().as_str()})
    }
    pub fn label(&self) -> String {
        match self.hotkey.borrow().as_str() {
            "Off" => "快捷键已关闭".into(),
            _ if !self.registered.get() => "快捷键不可用".into(),
            "DoubleCtrl" => "双击 Ctrl".into(),
            other => other.into(),
        }
    }
    pub fn is_registered(&self) -> bool {
        self.registered.get()
    }
    pub fn active(&self) -> bool {
        self.dialog.get().is_none() || self.expanded.get()
    }
    unsafe fn close_session(&self, h: &Host) {
        self.capture_loan.take();
        self.direct.set(false);
        self.sticky.set(false);
        self.escapes.borrow_mut().reset();
        self.taps.borrow_mut().reset();
        self.activation.take();
        self.frame.borrow_mut().stop();
        self.health.borrow_mut().close();
        self.free_edit();
        for id in [ACTIVATE_RETRY, FOCUS_QUERY, WAIT_CLICK, BLUR, FRAME_WATCH] {
            let _ = KillTimer(Some(h.hwnd), id);
        }
        self.raise(h, false);
    }
    pub unsafe fn hide(&self, manual: bool) {
        if !self.shown.replace(false) {
            return;
        }
        self.revision.fetch_add(1, Ordering::Release);
        self.jump_key(false);
        let d = self.dialog.take();
        if d.is_none() && self.launching_since.take().is_some() {
            self.last_ready.take();
            self.report_shortcut();
        }
        if manual && d.is_some() {
            self.dismissed.set(d)
        }
        self.expanded.set(false);
        self.note.take();
        self.rows.take();
        self.current.take();
        if let Some(h) = popup() {
            h.app.quick_scans.clear();
            // A retained WebView sends ready only once. A blur can hide
            // the popup between queuing ready and dispatching its message.
            // Discard old user actions, never that lifecycle notification.
            h.pending.borrow_mut().retain(|job| {
                if d.is_none()
                    && (job.request["op"] == "forgetResume"
                        || (job.request["op"] == "hide" && job.request["forget"] == true))
                {
                    h.app.resume.clear();
                }
                job.request["op"] == "ready"
            });
            h.send_event(json!({"event":"hidden"}));
            let _ = ShowWindow(h.hwnd, SW_HIDE);
            self.close_session(&h);
            h.resize();
            self.park(&h);
        }
    }
    unsafe fn folders(&self, id: u64, action: Action) -> Result<()> {
        let known = match &action {
            Action::Load | Action::Remember(_) | Action::Auto(..) => true,
            Action::Pin(p, _) | Action::Go(p) => self.rows.borrow().iter().any(|x| x.path == *p),
        };
        self.tx
            .try_send(Work {
                rev: self.revision.load(Ordering::Acquire),
                dialog: self.dialog.get(),
                own_path: if self.dialog.get().is_some_and(|d| d.is_own()) {
                    own_folder()
                } else {
                    None
                },
                action,
                id,
                known,
            })
            .map_err(|_| anyhow::anyhow!("正在读取文件夹，请稍后重试"))
    }
    pub unsafe fn jump_first(&self) {
        if !self.jump.get()
            || self
                .dialog
                .get()
                .is_none_or(|d| GetForegroundWindow() != window(d))
        {
            return;
        }
        let path = self.rows.borrow().first().map(|s| s.path.clone());
        if let Some(s) = path {
            if let Err(e) = self.go(s) {
                self.notice(json!({"event":"notice","text":e.to_string()}))
            }
        }
    }
    unsafe fn go(&self, path: String) -> Result<()> {
        ensure!(self.shown.get(), "当前窗口已关闭");
        let dlg = self.dialog.get();
        if let Some(d) = dlg {
            let fg = GetForegroundWindow();
            ensure!(
                follow::valid(d) && (fg == window(d) || popup().is_some_and(|p| p.hwnd == fg)),
                "请重新激活原来的文件选择窗口"
            );
            self.jump_key(false);
            self.dismissed.set(Some(d));
            let _ = SetForegroundWindow(window(d));
        }
        self.folders(0, Action::Go(path))?;
        // Hide until the folder worker confirms success. A failure restores
        // the suggestion bar only if the same dialog is still foreground.
        if let Some(h) = popup() {
            self.shown.set(false);
            h.send_event(json!({"event":"hidden"}));
            let _ = ShowWindow(h.hwnd, SW_HIDE);
            self.close_session(&h);
            h.resize();
            h.app.quick_scans.clear();
            self.park(&h);
        }
        Ok(())
    }
    unsafe fn notice(&self, t: Value) {
        if let Some(h) = popup() {
            if h.ready.get() {
                h.send_event(t)
            } else {
                self.note.replace(Some(t));
            }
        }
    }
    pub unsafe fn replies(&self) {
        while let Ok(a) = self.rx.try_recv() {
            if a.rev != self.revision.load(Ordering::Acquire) {
                continue;
            }
            let Some(h) = popup() else { continue };
            if a.auto {
                self.returning.set(None);
                if !self.automatic.get() || follow::foreground() != a.dialog {
                    continue;
                }
            }
            let result = match a.result {
                Ok(Payload::SetFolder(path)) => {
                    let Some(d) = a.dialog else { continue };
                    set_own_folder(d, &path).map(|()| {
                        let _ = self.tx.try_send(Work {
                            rev: a.rev,
                            dialog: Some(d),
                            id: 0,
                            known: true,
                            own_path: None,
                            action: Action::Remember(path),
                        });
                        Payload::Switched
                    })
                }
                other => other,
            };
            match result {
                Ok(Payload::SetFolder(_)) => continue,
                Ok(Payload::Switched) => {
                    self.dialog.set(None);
                    self.rows.take();
                    self.current.take();
                }
                Ok(Payload::Rows(rows, path)) => {
                    self.rows.replace(rows);
                    self.current.replace(path);
                    self.jump_key(self.shown.get() && !self.rows.borrow().is_empty());
                    if a.id > 0 {
                        h.send(
                            h.generation.get(),
                            &response(a.id, Ok(json!(&*self.rows.borrow()))),
                        )
                    }
                    if h.ready.get() && self.shown.get() {
                        self.send_folders(&h)
                    }
                }
                Err(e) => {
                    if a.id > 0 {
                        h.send(h.generation.get(), &response(a.id, Err(e)));
                        continue;
                    }
                    if a.auto {
                        self.dismissed.set(None);
                        if self.show_bar.get() && follow::foreground() == a.dialog {
                            self.show(a.dialog, false);
                            self.notice(
                                json!({"event":"notice","text":"自动定位未完成，可手动选择目录"}),
                            );
                        }
                        continue;
                    }
                    if a.path.is_some() {
                        if a.dialog.is_some_and(|d| {
                            window(d) != GetForegroundWindow() || !follow::valid(d)
                        }) {
                            continue;
                        }
                        self.show(a.dialog, a.dialog.is_some());
                    }
                    self.notice(json!({"event":"notice","text":format!("{e:#}"),"path":a.path}))
                }
            }
        }
    }
    fn jump_active(&self) -> bool {
        // While the bar itself has focus, its WebView handles the configured
        // chord locally. The global registration is scoped to the picker.
        self.jump.get()
            || (self.dialog.get().is_some()
                && self.expanded.get()
                && *self.follow_key.borrow() != "Off"
                && assistant::validate_bindings(
                    &self.hotkey.borrow(),
                    &self.capture_hotkey.borrow(),
                    &self.follow_key.borrow(),
                )
                .is_ok())
    }
    unsafe fn send_folders(&self, h: &Host) {
        h.send_event(json!({"event":"folders","folders":&*self.rows.borrow(),"current":self.current.borrow().as_str(),"followKey":self.follow_key.borrow().as_str(),"jumpActive":self.jump_active()}))
    }
    pub fn forget_quick(&self, h: &Host) {
        if self.dialog.get().is_none() {
            h.app.resume.clear();
        }
    }
    pub(super) unsafe fn recent_changed(&self, cleared: bool) {
        // The next show reads current settings and usage directly. Never
        // create a WebView, interrupt a dialog companion or reset a query.
        if !self.shown.get() || self.dialog.get().is_some() {
            return;
        }
        if let Some(h) = popup().filter(|h| h.ready.get()) {
            let (recent, windows_recent) = {
                let cfg = h.app.settings.lock().unwrap();
                (cfg.show_recent, cfg.windows_recent)
            };
            h.send_event(json!({"event":"recentChanged","showRecent":recent,"windowsRecent":windows_recent,"cleared":cleared}));
        }
    }
    pub unsafe fn on_ready(&self, h: &Host) {
        self.send_show(h, None);
    }
    unsafe fn send_show(&self, h: &Host, replay: Option<u64>) {
        if h.popup {
            if !h.ready.get() || !self.shown.get() {
                return;
            }
            // A live IME composition belongs to the native EDIT until
            // WM_IME_ENDCOMPOSITION. Never steal it during NavigateToString.
            if self.startup.busy() { return }
            if self.editing() {
                self.startup.transfer();
                h.sync_palette();
            }
            if !self.shown.get() { return }
            let is_follow = self.dialog.get().is_some();
            let (can_resume, launcher, ranking, find_key, file_key, show_recent, sites, windows_recent) = {
                let cfg = h.app.settings.lock().unwrap();
                (
                    !is_follow && cfg.resume_minutes != 0,
                    cfg.launcher,
                    cfg.ranking.clone(),
                    cfg.find_key.clone(),
                    cfg.file_key.clone(),
                    cfg.show_recent,
                    cfg.websites.clone(),
                    cfg.windows_recent,
                )
            };
            let seed=self.startup.seed.borrow().clone();
            let page = if can_resume && seed.is_none() {
                h.app.resume.restore()
            } else {
                None
            };
            h.clear_backdrop();
            let frame_id = replay.unwrap_or_else(|| self.frame.borrow_mut().show(std::time::Instant::now()));
            if replay.is_none() && !is_follow { self.health.borrow_mut().bind(frame_id); }
            let message = json!({"event":"show","frameId":frame_id,"initialText":seed,"eco":perch_platform::on_battery(),"sites":sites,"windowsRecent":windows_recent,"pEnabled":self.p_taps.get()!=0,"pMode":!is_follow && self.direct.get(),"showRecent":show_recent,"findKey":find_key,"fileKey":file_key,"launcher":launcher,"ranking":ranking,"resume":page,"resumeEnabled":can_resume,"glass":false,"mode":if is_follow{"follow"}else{"quick"},"folders":&*self.rows.borrow(),"current":self.current.borrow().as_str(),"expanded":self.expanded.get(),"followKey":self.follow_key.borrow().as_str(),"jumpActive":self.jump_active(),"hotkey":self.hotkey.borrow().as_str()});
            if !h.try_send(h.generation.get(), &message.to_string()) {
                self.frame.borrow_mut().missed_send(frame_id, std::time::Instant::now());
            }
            self.arm_frame(h);
            // 'show' sets the input value and any resumed selection. Focus
            // afterwards, with one bounded pass after the compositor handoff.
            if !is_follow {
                self.focus_query(h, true);
                if self
                    .activation
                    .get()
                    .is_some_and(|lease| lease.attempts == 4)
                {
                    h.send_event(json!({"event":"activationFailed","frameId":frame_id}));
                }
            }
            if let Some(t) = self.note.take() {
                h.send_event(t)
            }
        } else if let Some(t) = self.transfer.take() {
            h.send_event(t)
        }
    }
    // The final tap changes presentation in place. Never launch again, reset
    // the query, stack windows, or reopen a popup dismissed between taps.
    unsafe fn promote(&self) {
        let Some(h) = popup() else { return };
        if self.p_taps.get() == 0 || !self.shown.get() || self.dialog.get().is_some() || h.dialog.get() {
            return;
        }
        self.direct.set(true);
        if h.ready.get() {
            // The in-window switch may have left P mode since the last show.
            h.send_event(json!({"event":"pMode","enabled":true}));
        } else {
            self.fit_quick(&h, 106);
        }
        if GetForegroundWindow() == h.hwnd {
            self.focus_query(&h, true);
        } else if self
            .activation
            .get()
            .is_some_and(|lease| lease.origin == GetForegroundWindow())
        {
            // The final physical release is itself a new activation request.
            // Refresh its input timestamp, never a previously visited HWND.
            self.expose(&h);
        }
    }
    pub unsafe fn launch(&self) {
        self.launch_mode(false);
    }
    unsafe fn launch_mode(&self, direct: bool) {
        if popup().is_some_and(|h| h.dialog.get()) {
            return;
        }
        if host().is_some_and(|h| h.dialog.get())
            && self.dialog.get().is_none()
            && (self.monitor.borrow().is_none() || follow::foreground().is_none())
        {
            return;
        }
        if self.shown.get() {
            if self.dialog.get().is_some() {
                self.expanded.set(true);
                if let Some(h) = popup() {
                    self.place(&h);
                    self.expose(&h);
                    self.on_ready(&h);
                }
            } else if let Some(h) = popup() {
                if h.ready.get() && GetForegroundWindow() == h.hwnd {
                    h.sync_palette();
                    self.report_shortcut();
                    self.focus_query(&h, true);
                    // A repeated user gesture may explicitly return from a
                    // previously tabbed control without resetting the query.
                    let id=self.health.borrow().frame();
                    if id!=0 { h.send_event(json!({"event":"refocus","frameId":id})); }
                } else {
                    // A second gesture while starting or still unfocused
                    // should bring up this search, never promote it to main.
                    self.expose(&h);
                    if self.shown.get() {
                        h.create_web();
                    }
                }
            }
            if direct {
                self.promote()
            }
            return;
        }
        // Manually invoking the launcher from a supported picker means the
        // matching folder should be sent to that picker, not opened separately.
        let d = if self.monitor.borrow().is_some() {
            follow::foreground()
        } else {
            None
        };
        self.show_mode(d, d.is_some(), direct)
    }
    unsafe fn show(&self, dialog: Option<Dialog>, expanded: bool) {
        self.show_mode(dialog, expanded, false)
    }
    unsafe fn show_mode(&self, dialog: Option<Dialog>, expanded: bool, direct: bool) {
        let Some(h) = popup() else { return };
        self.returning.set(None);
        if dialog.is_none() {
            let start = std::time::Instant::now();
            let cold = !h.ready.get();
            self.launching_since.set(Some((start,cold)));
            self.health.borrow_mut().begin();
            // Yield background admissions before the page can send a query.
            drop(h.app.foreground.enter(if cold { 420 } else { 130 }));
        }
        let _ = KillTimer(Some(h.hwnd), RELEASE);
        let _ = KillTimer(Some(h.hwnd), BLUR);
        self.revision.fetch_add(1, Ordering::Release);
        self.jump_key(false);
        self.dialog.set(dialog);
        self.direct
            .set(self.p_taps.get() != 0 && dialog.is_none() && (direct || h.app.settings.lock().unwrap().p_mode));
        self.sticky.set(false);
        self.escapes.borrow_mut().reset();
        self.dismissed.set(None);
        self.shown.set(true);
        self.frame.borrow_mut().start(std::time::Instant::now());
        self.arm_frame(&h);
        self.expanded.set(expanded);
        self.rows.take();
        self.current.take();
        self.note.take();
        h.app.quick_scans.clear();
        self.place(&h);
        if dialog.is_none() && !h.ready.get() { self.startup.create(&h); }
        self.expose(&h);
        if h.ready.get() {
            self.on_ready(&h)
        }
        if !self.shown.get() {
            return;
        }
        h.create_web();
        let _ = self.folders(0, Action::Load);
    }
    // Only grow toward the bottom. Preserve the original top, including
    // after the user drags the palette, unless it would leave the work area.
    unsafe fn fit_quick(&self, h: &Host, css_height: i32) {
        let mut rect = RECT::default();
        if GetWindowRect(h.hwnd, &mut rect).is_err() {
            return;
        }
        let area = work_area(h.hwnd);
        let dpi = GetDpiForWindow(h.hwnd).max(96) as i32;
        let px = |n: i32| (n * dpi + 48) / 96;
        let gap = px(6);
        let width = (rect.right - rect.left).min((area.right - area.left - 2 * gap).max(1));
        let height = px(css_height).min((area.bottom - area.top - 2 * gap).max(1));
        let x = rect.left.min(area.right - gap - width).max(area.left + gap);
        let y = rect.top.min(area.bottom - gap - height).max(area.top + gap);
        if height != rect.bottom - rect.top
            || y != rect.top
            || width != rect.right - rect.left
            || x != rect.left
        {
            let _ = SetWindowPos(
                h.hwnd,
                None,
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
    }
    unsafe fn place(&self, h: &Host) {
        let fg = GetForegroundWindow();
        let target = self.dialog.get().map(window).unwrap_or(fg);
        let anchor = if target.0.is_null() {
            self.main
        } else {
            target
        };
        let area = work_area(anchor);
        let mut target_rect = RECT::default();
        let follow = self.dialog.get().is_some() && GetWindowRect(anchor, &mut target_rect).is_ok();
        let (width, height) = if follow {
            (600, if self.expanded.get() { 350 } else { 98 })
        } else {
            (680, if self.direct.get() || !h.ready.get() { 106 } else { 398 })
        };
        // Monitor DPI, independent of the awareness mode of the foreign app.
        let mut dx = 0;
        let mut dy = 0;
        let monitor =
            windows::Win32::Graphics::Gdi::MonitorFromWindow(anchor, MONITOR_DEFAULTTONEAREST);
        let dpi = if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() {
            dx as i32
        } else {
            GetDpiForWindow(anchor).max(96) as i32
        };
        let px = |n: i32| (n * dpi + 48) / 96;
        let gap = px(6);
        let w = px(width).min((area.right - area.left - 2 * gap).max(1));
        let height = px(height).min((area.bottom - area.top - 2 * gap).max(1));
        let (x, y) = if follow {
            let r = target_rect;
            let x = (r.right + r.left - w) / 2;
            let y = if r.bottom + height + gap <= area.bottom {
                r.bottom + gap / 2
            } else if r.top - height - gap >= area.top {
                r.top - height - gap / 2
            }
            // Avoid covering the name edit and the open/save controls.
            else {
                r.bottom - height - px(114)
            };
            (x, y)
        } else {
            (
                (area.left + area.right - w) / 2,
                // Keep the bar at its warm position when the results grow.
                area.top + (area.bottom - area.top - if self.direct.get() {height} else {px(398)}) / 3,
            )
        };
        let clamp = |v: i32, lo: i32, hi: i32| v.clamp(lo, hi.max(lo));
        let x = clamp(x, area.left + gap, area.right - w - gap);
        let y = clamp(y, area.top + gap, area.bottom - height - gap);
        let moved = SetWindowPos(
            h.hwnd,
            Some(if follow || self.sticky.get() {
                HWND_TOPMOST
            } else {
                HWND_TOP
            }),
            x,
            y,
            w,
            height,
            SWP_NOACTIVATE,
        );
        // Crossing a monitor can synchronously apply a second scaled
        // WM_DPICHANGED rectangle. Our target is already in physical pixels.
        // Reconcile once, without changing activation or z-order.
        let mut actual = RECT::default();
        if moved.is_ok()
            && GetWindowRect(h.hwnd, &mut actual).is_ok()
            && (actual.left, actual.top, actual.right, actual.bottom) != (x, y, x + w, y + height)
        {
            let _ = SetWindowPos(h.hwnd, None, x, y, w, height, SWP_NOACTIVATE | SWP_NOZORDER);
        }
    }
    pub unsafe fn picker_closed(&self) {
        if self.dialog.get().is_some_and(|d| d.is_own())
            || self.returning.get().is_some_and(|d| d.is_own())
        {
            self.hide(false);
            self.returning.set(None);
            self.dialog.set(None);
            self.revision.fetch_add(1, Ordering::Release);
        }
        if self.dismissed.get().is_some_and(|d| d.is_own()) {
            self.dismissed.set(None)
        }
    }
    unsafe fn return_to(&self, d: Dialog, frame: follow::Explorer) -> bool {
        self.hide(false);
        self.jump_key(false);
        let rev = self.revision.fetch_add(1, Ordering::AcqRel) + 1;
        self.dialog.set(None);
        self.returning.set(Some(d));
        self.dismissed.set(Some(d));
        if self
            .tx
            .try_send(Work {
                rev,
                dialog: Some(d),
                id: 0,
                action: Action::Auto(frame, std::time::Instant::now()),
                known: true,
                own_path: None,
            })
            .is_ok()
        {
            true
        } else {
            self.returning.set(None);
            self.dismissed.set(None);
            false
        }
    }
    pub unsafe fn desktop_event(&self) {
        if self.monitor.borrow().is_none() {
            return;
        }
        let _ = KillTimer(Some(self.main), PROBE_AGAIN);
        RETRIES.with(|n| n.set(0));
        let fg = GetForegroundWindow();
        if self.returning.get().is_some_and(|d| fg != window(d)) {
            self.returning.set(None);
            self.revision.fetch_add(1, Ordering::Release);
        }
        if self.jump.get() && self.dialog.get().is_none_or(|d| fg != window(d)) {
            self.jump_key(false)
        }
        let _ = SetTimer(Some(self.main), PROBE, 65, None);
    }
    pub unsafe fn examine(&self) {
        if self.monitor.borrow().is_none() {
            return;
        }
        let Some(h) = popup() else { return };
        let fg = GetForegroundWindow();
        if self.activating(&h, fg) {
            return;
        }
        if self.dismissed.get().is_some_and(|d| window(d) != fg) {
            self.dismissed.set(None)
        }
        let d = follow::foreground();
        if let Some(dlg) = d {
            if let Some((picker, frame)) = follow::auto_target() {
                if self.automatic.get() && picker == dlg && self.return_to(picker, frame) {
                    return;
                }
            }
            if !self.show_bar.get() {
                if self.shown.get() {
                    self.hide(false)
                }
                return;
            }
            if self.dismissed.get() == Some(dlg) {
                return;
            }
            if self.shown.get() && self.dialog.get() == d {
                let registered = self.jump.get();
                self.jump_key(!self.rows.borrow().is_empty());
                if self.expanded.replace(false) {
                    self.on_ready(&h)
                } else if self.jump.get() != registered {
                    self.send_folders(&h)
                }
                self.place(&h);
                return;
            }
            if self.shown.get() {
                self.hide(false)
            }
            self.show(d, false)
        } else {
            if self.shown.get() {
                self.hide(false)
            }
            if follow::pending() {
                RETRIES.with(|n| {
                    let i = n.get();
                    if let Some(delay) = [140, 260, 450, 700, 1050, 1500].get(i) {
                        n.set(i + 1);
                        let _ = SetTimer(Some(self.main), PROBE_AGAIN, *delay, None);
                    }
                });
            }
        }
    }
    pub unsafe fn blur(&self) {
        if !self.shown.get() {
            return;
        }
        let fg = GetForegroundWindow();
        if popup().is_some_and(|h| self.activating(&h, fg)) {
            return;
        }
        if self.dialog.get().is_some_and(|d| fg == window(d)) {
            self.examine()
        } else {
            self.hide(false)
        }
    }
    pub unsafe fn request(&self, h: &Host, job: &Job) -> Option<Result<Value>> {
        let r = &job.request;
        let op = r["op"].as_str()?;
        match op {
            "ready" => {
                if h.ready.replace(true) {
                    return Some(Ok(json!(true)));
                }
                // Cover a save that raced the initial HTML navigation.
                h.publish_theme();
                self.on_ready(h);
                return Some(Ok(json!(true)));
            }
            "appearance" if r.get("theme").is_none() => return Some(h.app.appearance_request(r)),
            "shortcutInfo" => return Some(Ok(self.info())),
            "gestureHint" if !h.popup => return Some(Ok(json!(shortcuts::gesture_hint()))),
            "recordBinding" if !h.popup => {
                self.recording
                    .set((r["active"] == true).then(std::time::Instant::now));
                self.taps.borrow_mut().reset();
                return Some(Ok(json!(true)));
            }
            "checkHotkeys" if !h.popup => return Some(Ok(self.check_hotkeys(r))),
            "settings" if !h.popup => {
                if let Err(e) = self.check_save(r) {
                    return Some(Err(e));
                }
            }
            "quick" => {
                if r["pMode"] == true {
                    if self.p_taps.get() == 0 {
                        return Some(Err(anyhow::anyhow!("请先启用 P 模式并保存设置")));
                    }
                    self.launch_mode(true)
                } else {
                    signal(self.main, OPEN_QUICK)
                }
                return Some(Ok(json!(true)));
            }
            _ => {}
        }
        if !h.popup {
            return None;
        }
        if op == "forgetResume" {
            self.forget_quick(h);
            return Some(Ok(json!(true)));
        }
        if !self.shown.get() {
            return Some(Err(anyhow::anyhow!("窗口已收起")));
        }
        let path = r["path"].as_str().unwrap_or("").to_owned();
        let result = match op {
            "quickFocused" => {
                if let Some(id) = r["frameId"].as_u64() {
                    if GetForegroundWindow() == h.hwnd && !h.dialog.get() && self.dialog.get().is_none()
                        && self.health.borrow_mut().focused(id) {
                        let _ = KillTimer(Some(h.hwnd), FOCUS_QUERY);
                    }
                }
                Ok(json!(true))
            }
            "quickPainted" => {
                if let Some(id) = r["frameId"].as_u64() {
                    self.painted(h, id, r["glass"] == true);
                }
                Ok(json!(true))
            }
            "needShow" => {
                let replay = r["frameId"].as_u64().filter(|&id| self.frame.borrow_mut().allow_replay(id, std::time::Instant::now()));
                if replay.is_some() && h.ready.get() && !h.dialog.get() && IsWindowVisible(h.hwnd).as_bool()
                    && !IsIconic(h.hwnd).as_bool() {
                    self.send_show(h, replay);
                }
                Ok(json!(true))
            }
            "stayTop" if self.dialog.get().is_none() => {
                let enabled = r["enabled"] == true;
                self.sticky.set(enabled);
                self.raise(h, enabled);
                Ok(json!(enabled))
            }
            "clearUsage" | "forgetUsage" | "fileAction" | "preview" | "chunk" | "pdfPage"
            | "imagePage" | "pickFolder" | "studio" | "convertWindow" | "webSearch"
            | "webConfig" | "appIcons"
                if self.dialog.get().is_none() =>
            {
                return None
            }
            "fit" => {
                if self.dialog.get().is_none() {
                    if let Some(height) = r["height"].as_i64() {
                        self.fit_quick(h, height.clamp(98, 610) as i32);
                    }
                }
                Ok(json!(true))
            }
            "expand" => {
                if self.dialog.get().is_some() {
                    self.expanded.set(r["expanded"] == true);
                    self.place(h);
                    if self.expanded.get() {
                        self.expose(h)
                    } else if let Some(d) = self.dialog.get() {
                        if follow::valid(d) {
                            let _ = SetForegroundWindow(window(d));
                        }
                    }
                }
                Ok(json!(true))
            }
            "hide" => {
                if r["forget"] == true {
                    self.forget_quick(h);
                }
                self.hide(true);
                Ok(json!(true))
            }
            "main" => {
                self.forget_quick(h);
                let mode = match r["mode"].as_str() {
                    Some("settings") => "settings",
                    Some("keyword") => "keyword",
                    _ => "file",
                };
                let ext = r["ext"]
                    .as_str()
                    .unwrap_or("")
                    .trim()
                    .trim_start_matches('.');
                self.transfer.replace(Some(
                    json!({"event":"transfer","mode":mode,"q":r["q"].as_str().unwrap_or(""),"ext":ext}),
                ));
                self.hide(true);
                signal(self.main, BRING_UP);
                Ok(json!(true))
            }
            "refreshFolders" => self.folders(0, Action::Load).map(|_| json!(true)),
            "go" => self.go(path).map(|_| json!(true)),
            "pin" => match self.folders(job.id, Action::Pin(path, r["enabled"] == true)) {
                Err(e) => Err(e),
                Ok(()) => return Some(Ok(Value::Null)),
            },
            "drag" => {
                if self.dialog.get().is_none() {
                    let _ = ReleaseCapture();
                    let mut p = POINT::default();
                    let _ = GetCursorPos(&mut p);
                    let _ = PostMessageW(
                        Some(h.hwnd),
                        WM_NCLBUTTONDOWN,
                        WPARAM(HTCAPTION as usize),
                        LPARAM((((p.y as u32) << 16) | (p.x as u32 & 65535)) as isize),
                    );
                }
                Ok(json!(true))
            }
            // Forward only a visible, explicit quick search action. The
            // worker validates enabled tools, duration and confirmation.
            "tool" if self.dialog.get().is_none() => {
                if matches!(r["action"].as_str(), Some("capture" | "notes" | "noteNew")) {
                    self.hide(true);
                }
                return None;
            }
            "search" | "open" | "scanResults" | "cancelScan" | "copy" => return None,
            _ => Err(anyhow::anyhow!("快捷窗不支持此操作")),
        };
        Some(result)
    }
    unsafe fn capturing(&self) -> bool {
        self.recording
            .get()
            .is_some_and(|v| v.elapsed().as_secs() < 60 && GetForegroundWindow() == self.main)
    }
    pub unsafe fn on_hotkey(&self, id: i32, packed: usize) {
        let Some(id) = self.action_for(id) else {
            return;
        };
        if self.capture_loan.get().active() { return; }
        if self.capturing() {
            // The OS consumes chords we already own. Forward only the registered
            // action's name to the focused editor, without firing the action.
            let chord = match id {
                shortcuts::READ => self.ocr_hotkey.borrow().clone(),
                shortcuts::CAPTURE => self.capture_hotkey.borrow().clone(),
                SHORTCUT => self.hotkey.borrow().clone(),
                JUMP => self.follow_key.borrow().clone(),
                _ => return,
            };
            if assistant::matches_hotkey(&chord, packed) {
                if let Some(h) = host() {
                    h.send_event(json!({"event":"recordChord","chord":chord}));
                }
            }
            return;
        }
        if id == shortcuts::READ
            && self.ocr_registered.get()
            && assistant::matches_hotkey(&self.ocr_hotkey.borrow(), packed)
        {
            if let Some(h) = host() {
                let enabled = {
                    let s = h.app.settings.lock().unwrap();
                    if !s.tool_ocr {
                        return;
                    }
                    s.tool_capture
                };
                let seed = if enabled {
                    json!({"kind":"capture","ocrHint":true,"fromHotkey":true})
                } else {
                    self.hide(false);
                    json!({"kind":"ocr","capture":true})
                };
                if let Err(e) = super::studio::open(&h, seed) {
                    super::alert(&e.to_string())
                }
            }
        } else if id == shortcuts::CAPTURE {
            self.run_capture(packed);
        } else if id == SHORTCUT
            && self.registered.get()
            && assistant::matches_hotkey(&self.hotkey.borrow(), packed)
        {
            self.count_shortcut();
            self.launch()
        } else if id == JUMP && assistant::matches_hotkey(&self.follow_key.borrow(), packed) {
            self.jump_first()
        }
    }
}
thread_local! {static RETRIES:Cell<usize>=const{Cell::new(0)};}
pub(super) unsafe fn new_surface(instance: HINSTANCE, base: WNDCLASSW) -> Result<HWND> {
    let class = WNDCLASSW {
        lpszClassName: QUICK_CLASS,
        style: CS_DROPSHADOW,
        ..base
    };
    ensure!(RegisterClassW(&class) != 0, "无法注册快捷窗口");
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW,
        QUICK_CLASS,
        w!("Perch · 快捷搜索"),
        WS_POPUP | WS_CLIPCHILDREN,
        0,
        0,
        680,
        456,
        None,
        None,
        Some(instance),
        None,
    )?;
    let corner = DWMWCP_ROUND;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        std::ptr::addr_of!(corner).cast(),
        4,
    );
    Ok(hwnd)
}
impl Host {
    pub(super) unsafe fn send_event(&self, v: Value) {
        self.send(self.generation.get(), &v.to_string())
    }
    pub(super) unsafe fn focus_web(&self) {
        if let Some(c) = self.controller() {
            let _ = c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
        }
    }
    pub(super) fn html(&self) -> &'static str {
        if self.popup {
            POPUP_HTML
        } else {
            UI_HTML
        }
    }
}
