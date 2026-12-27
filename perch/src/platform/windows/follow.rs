//! File-dialog companion for standard Windows shell dialogs. The UI thread
//! owns Monitor. Shell COM discovery and address navigation run on workers.
//! No global keystrokes, clipboard changes or filename/default-button actions.
#![allow(unsafe_op_in_unsafe_fn)]
use crate::return_trip::{Focus, Trip};
use anyhow::{bail, ensure, Context, Result};
use std::{
    cell::Cell,
    collections::HashSet,
    mem::size_of,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicIsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    core::{w, Interface, BOOL, HSTRING, PCWSTR, PWSTR},
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, RECT, WPARAM},
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IServiceProvider,
                CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
            },
            Threading::{
                OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION,
            },
            Variant::VARIANT,
        },
        UI::{
            Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK},
            HiDpi::{GetWindowDpiAwarenessContext, SetThreadDpiAwarenessContext},
            Input::KeyboardAndMouse::{IsWindowEnabled, VK_RETURN},
            Shell::{
                IFolderView, IPersistFolder2, IShellBrowser, IShellWindows, IWebBrowserApp,
                PathCreateFromUrlW, SHGetPathFromIDListEx, SID_STopLevelBrowser, ShellWindows,
                GPFIDL_DEFAULT,
            },
            WindowsAndMessaging::*,
        },
    },
};

// Out-of-context WinEvents run on the installing message-loop thread. The
// receiver re-reads the actual foreground HWND, never the posted parameters.
thread_local! {
    static RECEIVER: Cell<(isize,u32)> = const { Cell::new((0,0)) };
    static TRIP: Cell<Trip<Dialog, Explorer>> = const { Cell::new(Trip::Idle) };
}
static OWN_HOST: AtomicIsize = AtomicIsize::new(0);
static RESOLVING: AtomicBool = AtomicBool::new(false);
static LAST_EXPLORER: AtomicIsize = AtomicIsize::new(0);
static READING_WINDOWS: AtomicBool = AtomicBool::new(false);
static NAVIGATING: AtomicBool = AtomicBool::new(false);
struct Busy<'a>(&'a AtomicBool);
impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release)
    }
}
fn handle(id: isize) -> HWND {
    HWND(id as *mut _)
}
fn named(h: HWND, class: &str) -> bool {
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(h, &mut buf) }.max(0) as usize;
    n != 0 && buf[..n].iter().copied().eq(class.encode_utf16())
}
fn explorer_window(h: HWND) -> bool {
    named(h, "CabinetWClass") || named(h, "ExploreWClass")
}
/// Captured on foreground notification. Window handle reuse alone must not
/// redirect a file picker to a different process, frame or Explorer tab.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Explorer {
    frame: isize,
    process: u32,
    thread: u32,
    tab: Option<isize>,
}
impl Explorer {
    fn identify(frame: HWND) -> Option<Self> {
        if frame.0.is_null() || !explorer_window(frame) {
            return None;
        }
        let (process, thread) = owner(frame);
        if process == 0 || thread == 0 {
            return None;
        }
        Some(Self {
            frame: frame.0 as isize,
            process,
            thread,
            tab: child(frame, w!("ShellTabWindowClass")).map(|h| h.0 as isize),
        })
    }
    pub fn current(self) -> bool {
        let h = handle(self.frame);
        Self::identify(h) == Some(self) && unsafe { IsWindowVisible(h).as_bool() }
    }
}

fn switcher(h: HWND) -> bool {
    [
        "#32771",
        "MultitaskingViewFrame",
        "TaskSwitcherWnd",
        "TaskListThumbnailWnd",
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
    ]
    .iter()
    .any(|s| named(h, s))
}

/// Record each event synchronously in the out-of-context callback: reading
/// GetForegroundWindow after a timer alone misses fast Alt+Tab round trips.
/// Never enumerate COM objects or send any foreign messages in this callback.
fn record(h: HWND) {
    if h.0.is_null() {
        return;
    }
    let focus = if let Some(e) = Explorer::identify(h) {
        LAST_EXPLORER.store(e.frame, Ordering::Relaxed);
        Focus::Explorer(e)
    } else if let Some(d) = inspect(h) {
        Focus::Picker(d)
    } else if switcher(h) {
        Focus::Switcher
    } else {
        Focus::Other
    };
    let _ = TRIP.try_with(|slot| {
        let mut trip = slot.get();
        // The user can change tabs without changing foreground HWND. Freeze
        // the active tab at the moment of the return, not the departure.
        if let (Trip::Away(d, mut e), Focus::Picker(now)) = (trip, focus) {
            if d == now {
                e.tab = child(handle(e.frame), w!("ShellTabWindowClass")).map(|h| h.0 as isize);
                trip = Trip::Away(d, e);
            }
        }
        trip.observe(focus);
        slot.set(trip);
    });
}

/// Call from the UI thread around IFileDialog::Show. Only the actual modal
/// picker owned by our host is eligible, never arbitrary in-process dialogs.
pub fn own_picker(enabled: bool) {
    let host = if enabled {
        RECEIVER.with(|s| s.get().0)
    } else {
        0
    };
    OWN_HOST.store(host, Ordering::Release);
    TRIP.with(|s| s.set(Trip::Idle));
}

/// Consume a single confirmed return. Call even when automatic navigation is
/// disabled so a later setting change cannot trigger an old destination.
pub fn auto_target() -> Option<(Dialog, Explorer)> {
    let d = foreground()?;
    let e = TRIP.with(|slot| {
        let mut trip = slot.get();
        let e = trip.take(d);
        slot.set(trip);
        e
    })?;
    e.current().then_some((d, e))
}

unsafe extern "system" fn event(
    _: HWINEVENTHOOK,
    code: u32,
    window: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    if code == EVENT_SYSTEM_FOREGROUND {
        record(window);
    }
    if code == EVENT_SYSTEM_MOVESIZEEND && !named(window, "#32770") {
        return;
    }
    let _ = RECEIVER.try_with(|slot| {
        let (host, msg) = slot.get();
        if host != 0 {
            let _ = PostMessageW(Some(handle(host)), msg, WPARAM(0), LPARAM(0));
        }
    });
}
pub struct Monitor {
    focus: HWINEVENTHOOK,
    position: HWINEVENTHOOK,
}
impl Monitor {
    pub fn install(host: HWND, event_msg: u32) -> Result<Self> {
        ensure!(RECEIVER.with(Cell::get).0 == 0, "文件夹跟随已在运行");
        unsafe {
            let hook =
                |what| SetWinEventHook(what, what, None, Some(event), 0, 0, WINEVENT_OUTOFCONTEXT);
            let focus = hook(EVENT_SYSTEM_FOREGROUND);
            ensure!(!focus.is_invalid(), "未能监听文件对话框");
            let position = hook(EVENT_SYSTEM_MOVESIZEEND);
            RECEIVER.with(|s| s.set((host.0 as isize, event_msg)));
            TRIP.with(|s| s.set(Trip::Idle));
            record(GetForegroundWindow());
            Ok(Self { focus, position })
        }
    }
}
impl Drop for Monitor {
    fn drop(&mut self) {
        own_picker(false);
        RECEIVER.with(|s| s.set((0, 0)));
        unsafe {
            let _ = UnhookWinEvent(self.focus);
            if !self.position.is_invalid() {
                let _ = UnhookWinEvent(self.position);
            }
        }
        LAST_EXPLORER.store(0, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Dialog {
    pub hwnd: isize,
    process: u32,
    thread: u32,
    band: isize,
}
impl Dialog {
    pub fn is_own(self) -> bool {
        self.process == std::process::id()
    }
    fn window(self) -> HWND {
        handle(self.hwnd)
    }
    fn address(self) -> HWND {
        handle(self.band)
    }
    fn crumbs(self) -> Option<HWND> {
        let parent = child(self.address(), w!("Breadcrumb Parent"))?;
        child(parent, w!("ToolbarWindow32"))
    }
    fn edit(self) -> Option<HWND> {
        let container = child(self.address(), w!("ComboBoxEx32"))?;
        let combo = child(container, w!("ComboBox"))?;
        let entry = child(combo, w!("Edit"))?;
        // The nested address ComboBox is unrelated to the filename ComboBox.
        if owner(entry) == (self.process, self.thread)
            && unsafe { GetAncestor(entry, GA_ROOT) == self.window() }
        {
            Some(entry)
        } else {
            None
        }
    }
}
fn child(h: HWND, class: PCWSTR) -> Option<HWND> {
    if h.0.is_null() {
        return None;
    }
    unsafe { FindWindowExW(Some(h), None, class, PCWSTR::null()).ok() }
}
fn owner(h: HWND) -> (u32, u32) {
    let mut pid = 0u32;
    let tid = unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    (pid, tid)
}
// Office and Windows builds can wrap the rebar differently. Search only
// for the shell address band inside a validated #32770, never a generic Edit.
unsafe extern "system" fn find_address(h: HWND, param: LPARAM) -> BOOL {
    if named(h, "Address Band Root") {
        if let Some(band) = child(h, w!("msctls_progress32")) {
            *(param.0 as *mut HWND) = band;
            return BOOL(0);
        }
    }
    BOOL(1)
}
fn address_band(h: HWND) -> Option<HWND> {
    let direct = child(h, w!("WorkerW"))
        .and_then(|worker| child(worker, w!("ReBarWindow32")))
        .or_else(|| child(h, w!("ReBarWindow32")))
        .and_then(|rebar| child(rebar, w!("Address Band Root")))
        .and_then(|root| child(root, w!("msctls_progress32")));
    if direct.is_some() {
        return direct;
    }
    let mut result = HWND::default();
    unsafe {
        let _ = EnumChildWindows(
            Some(h),
            Some(find_address),
            LPARAM(std::ptr::addr_of_mut!(result) as isize),
        );
    }
    (!result.0.is_null()).then_some(result)
}
fn inspect(h: HWND) -> Option<Dialog> {
    if h.0.is_null() || !named(h, "#32770") {
        return None;
    }
    let (process, thread) = owner(h);
    if process == 0 || thread == 0 {
        return None;
    }
    unsafe {
        if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || !IsWindowEnabled(h).as_bool() {
            return None;
        }
    }
    if process == std::process::id() {
        let host = OWN_HOST.load(Ordering::Acquire);
        if host == 0 || unsafe { GetWindow(h, GW_OWNER) }.ok() != Some(handle(host)) {
            return None;
        }
        // Our modal picker has a direct IFileDialog, so its identity does
        // not depend on Windows lazily creating a nested breadcrumb control.
        return Some(Dialog {
            hwnd: h.0 as isize,
            process,
            thread,
            band: 0,
        });
    }
    // Distinguish Open / Save As / folder pickers from unrelated Office
    // modal dialogs. No title text or language assumptions.
    let address = address_band(h)?;
    if owner(address) != (process, thread) {
        return None;
    }
    let d = Dialog {
        hwnd: h.0 as isize,
        process,
        thread,
        band: address.0 as isize,
    };
    if d.crumbs().is_some() || d.edit().is_some() {
        Some(d)
    } else {
        None
    }
}
pub fn foreground() -> Option<Dialog> {
    inspect(unsafe { GetForegroundWindow() })
}
/// Check after foreground() returned None. A #32770 can
/// receive activation before the first shell control is created.
pub fn pending() -> bool {
    let window = unsafe { GetForegroundWindow() };
    if window.0.is_null() || !named(window, "#32770") {
        return false;
    }
    let (pid, tid) = owner(window);
    pid != 0 && tid != 0 && (pid != std::process::id() || OWN_HOST.load(Ordering::Acquire) != 0)
}
// A companion may itself be the foreground window when the user clicks it.
pub fn valid(d: Dialog) -> bool {
    inspect(d.window()) == Some(d)
}
pub fn app_key(d: Dialog) -> String {
    if !valid(d) {
        return String::new();
    }
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, d.process) else {
            return String::new();
        };
        let mut name = vec![0u16; 32768];
        let mut len = name.len() as u32;
        let r =
            QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(name.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        if r.is_err() {
            return String::new();
        }
        String::from_utf16_lossy(&name[..len as usize])
            .rsplit('\\')
            .next()
            .unwrap_or("")
            .to_ascii_uppercase()
    }
}

fn drive_path(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && b[2] == b'\\'
        && !s[3..].contains(['"', '*', '?', ':', '<', '>', '|', '/'])
        && !s.chars().any(char::is_control)
}
fn clean_path(s: &str) -> Option<String> {
    let s = s.trim_matches(['\u{200e}', '\u{200f}']);
    if !drive_path(s) {
        return None;
    }
    // A drive root is always absolute, including input with excess separators.
    let n = s.trim_end_matches('\\').len().max(3);
    Some(s[..n].to_owned())
}
fn from_caption(s: &str) -> Option<String> {
    // Localised toolbar captions can prefix the path with "地址" or "Address".
    let offset = s
        .as_bytes()
        .windows(3)
        .position(|a| a[0].is_ascii_alphabetic() && a[1..] == *b":\\")?;
    clean_path(&s[offset..])
}
fn send(h: HWND, msg: u32, wparam: usize, lparam: isize) -> Option<usize> {
    // Only system-defined messages are used across processes. Windows marshals
    // the text buffers for WM_GETTEXT / WM_SETTEXT. Avoid unbounded waits.
    if h.0.is_null() || owner(h).0 == std::process::id() {
        return None;
    }
    let mut ret = 0;
    let ack = unsafe {
        SendMessageTimeoutW(
            h,
            msg,
            WPARAM(wparam),
            LPARAM(lparam),
            SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT | SMTO_BLOCK,
            350,
            Some(&mut ret),
        )
    };
    (ack.0 != 0).then_some(ret)
}
fn caption(h: HWND) -> Option<String> {
    let mut buf = vec![0u16; 32768];
    let n = send(h, WM_GETTEXT, buf.len(), buf.as_mut_ptr() as isize)?;
    if n == 0 || n >= buf.len() - 1 {
        return None;
    }
    String::from_utf16(&buf[..n]).ok()
}
fn address_label(d: Dialog) -> Option<String> {
    if !valid(d) {
        return None;
    }
    let crumbs = d.crumbs()?;
    caption(crumbs).or_else(|| {
        let mut buf = vec![0u16; 32768];
        let len = unsafe { GetWindowTextW(crumbs, &mut buf) };
        if len <= 0 {
            return None;
        }
        String::from_utf16(&buf[..len as usize]).ok()
    })
}
pub fn current_path(d: Dialog) -> Option<String> {
    from_caption(&address_label(d)?)
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}
unsafe fn folder_from_view(browser: &IShellBrowser) -> Option<String> {
    let view = browser
        .QueryActiveShellView()
        .ok()?
        .cast::<IFolderView>()
        .ok()?;
    let location: IPersistFolder2 = view.GetFolder().ok()?;
    let id = location.GetCurFolder().ok()?;
    if id.is_null() {
        return None;
    }
    let mut buf = vec![0u16; 32768];
    let ok = SHGetPathFromIDListEx(id, &mut buf, GPFIDL_DEFAULT).as_bool();
    CoTaskMemFree(Some(id.cast()));
    if !ok {
        return None;
    }
    clean_path(&String::from_utf16(&buf[..buf.iter().position(|x| *x == 0)?]).ok()?)
}
unsafe fn folder_from_url(web: &IWebBrowserApp) -> Option<String> {
    let url = web.LocationURL().ok()?.to_string();
    if !url
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("file:///"))
    {
        return None;
    }
    let mut buf = vec![0u16; 32768];
    let mut n = buf.len() as u32;
    PathCreateFromUrlW(&HSTRING::from(url), PWSTR(buf.as_mut_ptr()), &mut n, 0).ok()?;
    clean_path(&String::from_utf16(&buf[..buf.iter().position(|x| *x == 0)?]).ok()?)
}
/// Resolve exactly the Explorer the user visited. Unlike the recommendation
/// list this never falls back to another frame, tab, history, or search result.
unsafe fn resolve_exact(source: Explorer) -> Result<String> {
    ensure!(source.current(), "资源管理器窗口或标签页已改变");
    CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
    let _com = Apartment;
    let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
    let frame = handle(source.frame);
    let start = Instant::now();
    let tab = source.tab.map(handle);
    let in_frame = |h: HWND| !h.0.is_null() && GetAncestor(h, GA_ROOT) == frame;
    let in_tab = |h: HWND| tab.is_some_and(|active| h == active || IsChild(active, h).as_bool());
    let mut unique = None;
    let mut count = 0;
    let total = windows.Count()?;
    for i in 0..total.clamp(0, 512) {
        ensure!(
            start.elapsed() < Duration::from_millis(1100),
            "资源管理器暂未响应"
        );
        let Ok(window) = windows.Item(&VARIANT::from(i)) else {
            continue;
        };
        let web = window.cast::<IWebBrowserApp>().ok();
        let top = web
            .as_ref()
            .and_then(|w| w.HWND().ok())
            .map(|h| handle(h.0));
        if top.is_some_and(|h| !h.0.is_null() && !in_frame(h)) {
            continue;
        }
        let browser = window
            .cast::<IServiceProvider>()
            .and_then(|p| p.QueryService::<IShellBrowser>(&SID_STopLevelBrowser))
            .ok();
        let shell = browser.as_ref().and_then(|b| b.GetWindow().ok());
        if shell.is_some_and(|h| !h.0.is_null() && !in_frame(h)) {
            continue;
        }
        if !top.is_some_and(in_frame) && !shell.is_some_and(in_frame) {
            continue;
        }
        count += 1;
        // Windows 11 can expose several IWebBrowserApp entries on the same
        // frame. IShellBrowser::GetWindow normally identifies the actual tab.
        // The active shell view also distinguishes hosts returning the frame.
        let exact = tab.is_some()
            && (shell.is_some_and(in_tab)
                || top.is_some_and(in_tab)
                || browser
                    .as_ref()
                    .and_then(|b| b.QueryActiveShellView().ok())
                    .and_then(|v| v.GetWindow().ok())
                    .is_some_and(in_tab));
        // In an ambiguous multi-tab frame, never substitute a background tab.
        if !exact
            && (count > 1
                || tab.is_some_and(|t| {
                    FindWindowExW(
                        Some(frame),
                        Some(t),
                        w!("ShellTabWindowClass"),
                        PCWSTR::null(),
                    )
                    .is_ok()
                }))
        {
            continue;
        }
        let path = browser
            .as_ref()
            .and_then(|b| folder_from_view(b))
            .or_else(|| web.as_ref().and_then(|w| folder_from_url(w)));
        if exact {
            ensure!(source.current(), "资源管理器窗口或标签页已改变");
            return path.context("当前标签页不是可切换的本地文件夹");
        }
        unique = path;
    }
    // Classic single-view Explorer, or one tab with no usable tab handle:
    // the frame and registered shell view must both be unambiguous.
    ensure!(
        source.current() && total <= 512 && count == 1,
        "无法确认刚才使用的资源管理器标签页"
    );
    unique.context("当前窗口不是可切换的本地文件夹")
}

/// Worker-only. Bound COM and filesystem resolution independently of the
/// regular suggestion worker in case an unrelated shell extension hangs.
pub fn explorer_path(source: Explorer) -> Result<String> {
    ensure!(
        !RESOLVING.swap(true, Ordering::AcqRel),
        "正在确认资源管理器位置"
    );
    let guard = Busy(&RESOLVING);
    let (tx, rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("ExplorerReturn".into())
        .spawn(move || {
            let _guard = guard;
            let result = (|| -> Result<String> {
                let path = unsafe { resolve_exact(source) }?;
                ensure!(Path::new(&path).is_dir(), "上次打开的文件夹已不可用");
                ensure!(source.current(), "资源管理器窗口或标签页已改变");
                Ok(path)
            })();
            let _ = tx.send(result);
        })?;
    rx.recv_timeout(Duration::from_millis(1450))
        .context("暂时无法确认资源管理器位置")?
}
unsafe extern "system" fn ordered_folders(win: HWND, ctx: LPARAM) -> BOOL {
    if IsWindowVisible(win).as_bool() && explorer_window(win) {
        // EnumWindows callbacks are synchronous on this thread.
        (*(ctx.0 as *mut Vec<isize>)).push(win.0 as isize);
    }
    BOOL(1)
}
unsafe fn collect() -> Result<Vec<String>> {
    CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
    let _com = Apartment;
    let mut order = Vec::<isize>::new();
    let _ = EnumWindows(
        Some(ordered_folders),
        LPARAM(&mut order as *mut Vec<isize> as isize),
    );
    if order.is_empty() {
        return Ok(vec![]);
    }
    let last = LAST_EXPLORER.load(Ordering::Relaxed);
    let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
    let mut items = Vec::new();
    let start = Instant::now();
    for i in 0..windows.Count()?.clamp(0, 512) {
        if start.elapsed() > Duration::from_millis(1000) {
            break;
        }
        let Ok(window) = windows.Item(&VARIANT::from(i)) else {
            continue;
        };
        let web = window.cast::<IWebBrowserApp>().ok();
        let browser = window
            .cast::<IServiceProvider>()
            .and_then(|p| p.QueryService::<IShellBrowser>(&SID_STopLevelBrowser))
            .ok();
        let tab = browser.as_ref().and_then(|b| b.GetWindow().ok());
        let frame = web
            .as_ref()
            .and_then(|w| w.HWND().ok())
            .map(|id| handle(id.0))
            .into_iter()
            .chain(tab)
            .map(|hwnd| GetAncestor(hwnd, GA_ROOT))
            .find_map(|frame| {
                order
                    .iter()
                    .position(|k| *k == frame.0 as isize)
                    .map(|z| (frame, z))
            });
        let Some((frame, z)) = frame else { continue };
        let id = frame.0 as isize;
        // Windows 11 exposes multiple tab windows with WS_VISIBLE. Compare
        // each tab with the top child of this Explorer frame instead.
        let active = child(frame, w!("ShellTabWindowClass"));
        let background = active.is_some() && tab != active;
        // A native PIDL preserves non-ASCII, '%' and '#' in office project names.
        // Both routes reject virtual namespaces and UNC addresses.
        let Some(path) = browser
            .as_ref()
            .and_then(|b| folder_from_view(b))
            .or_else(|| web.as_ref().and_then(|w| folder_from_url(w)))
        else {
            continue;
        };
        items.push(((background, id != last, IsIconic(frame).as_bool(), z), path));
    }
    items.sort_by_key(|x| x.0);
    let mut seen = HashSet::new();
    Ok(items
        .into_iter()
        .map(|(_, path)| path)
        .filter(|p| seen.insert(p.to_lowercase()))
        .collect())
}
pub fn explorers() -> Result<Vec<String>> {
    // A blocked third-party shell extension must never freeze the bar or
    // spawn an unlimited series of background shell enumeration requests.
    ensure!(
        !READING_WINDOWS.swap(true, Ordering::AcqRel),
        "正在读取资源管理器"
    );
    let guard = Busy(&READING_WINDOWS);
    let (tx, rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("ExplorerFolders".into())
        .spawn(move || {
            let _guard = guard;
            let result = unsafe { collect() };
            let _ = tx.send(result);
        })?;
    rx.recv_timeout(Duration::from_millis(1350))
        .context("资源管理器暂未响应")?
}
fn focused(d: Dialog) -> Option<HWND> {
    unsafe {
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        GetGUIThreadInfo(d.thread, &mut info).ok()?;
        (!info.hwndFocus.0.is_null()).then_some(info.hwndFocus)
    }
}
fn check_front(d: Dialog) -> Result<()> {
    ensure!(
        foreground() == Some(d),
        "目标选择窗口已切换，请返回原窗口重试"
    );
    Ok(())
}
fn address_edit(d: Dialog) -> Result<HWND> {
    check_front(d)?;
    if let Some(box_) = d.edit() {
        if unsafe { IsWindowVisible(box_).as_bool() } && focused(d) == Some(box_) {
            return Ok(box_);
        }
    }
    let bar = d.crumbs().context("此窗口不支持地址栏切换")?;
    // A breadcrumb creates its address edit lazily. Use only the blank
    // trailing region of this verified toolbar, in the target's DPI context.
    unsafe {
        let mut rect = RECT::default();
        let old = SetThreadDpiAwarenessContext(GetWindowDpiAwarenessContext(bar));
        let ok = GetClientRect(bar, &mut rect);
        if !old.0.is_null() {
            let _ = SetThreadDpiAwarenessContext(old);
        }
        ok?;
        ensure!(
            rect.right > 24
                && rect.bottom > 4
                && d.crumbs() == Some(bar)
                && owner(bar) == (d.process, d.thread),
            "窗口的地址栏尚未就绪"
        );
        check_front(d)?;
        let point = LPARAM((((rect.bottom / 2) << 16) | (rect.right - 3)) as isize);
        PostMessageW(Some(bar), WM_LBUTTONDOWN, WPARAM(1), point)?;
        PostMessageW(Some(bar), WM_LBUTTONUP, WPARAM(0), point)?;
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(650) {
        thread::sleep(Duration::from_millis(15));
        check_front(d)?;
        if let Some(edit) = d.edit() {
            if focused(d) == Some(edit) {
                return Ok(edit);
            }
        }
    }
    bail!("无法激活地址栏，请复制路径后手动定位")
}
fn ready(d: Dialog, h: HWND) -> Result<()> {
    check_front(d)?;
    ensure!(
        d.edit() == Some(h) && focused(d) == Some(h) && unsafe { IsWindowEnabled(h).as_bool() },
        "地址栏焦点已变更，请重新选择"
    );
    Ok(())
}
pub fn navigate(d: Dialog, path: &str) -> Result<()> {
    ensure!(!d.is_own(), "本程序的选择窗口需由主线程切换目录");
    ensure!(!NAVIGATING.swap(true, Ordering::AcqRel), "正在切换文件夹");
    let _guard = Busy(&NAVIGATING);
    // Returning focus from the popup can involve a second UI thread.
    // Wait only while we or the intended target have foreground ownership.
    let activation = Instant::now();
    while activation.elapsed() < Duration::from_millis(220) {
        let front = unsafe { GetForegroundWindow() };
        if front == d.window() && focused(d).is_some() {
            break;
        }
        if !front.0.is_null() && front != d.window() && owner(front).0 != std::process::id() {
            bail!("目标选择窗口已切换，请返回原窗口重试");
        }
        thread::sleep(Duration::from_millis(12));
    }
    check_front(d)?;
    let path = clean_path(path).context("请选择以盘符开头的文件夹")?;
    let folder = Path::new(&path);
    ensure!(folder.is_dir(), "文件夹不存在或暂时无法访问");
    let original = address_label(d);
    check_front(d)?;
    let target = path.to_lowercase();
    if original
        .as_deref()
        .and_then(from_caption)
        .is_some_and(|p| p.to_lowercase() == target)
    {
        return Ok(());
    }
    let previous = focused(d);
    let edit = address_edit(d)?;
    // Keep a trailing separator so even a moved or replaced directory cannot
    // be interpreted as a file to launch. Never target the default button.
    let typed = format!("{}\\", path.trim_end_matches('\\'));
    let text = HSTRING::from(&typed);
    ensure!(folder.is_dir(), "文件夹已移动或暂时无法访问");
    ready(d, edit)?;
    ensure!(
        send(edit, WM_SETTEXT, 0, text.as_ptr() as isize).is_some_and(|n| n != 0)
            && caption(edit).as_deref() == Some(typed.as_str()),
        "地址栏不允许写入，请复制路径后手动定位"
    );
    ready(d, edit)?;
    ensure!(
        send(edit, WM_KEYDOWN, VK_RETURN.0 as usize, 0x001C0001).is_some(),
        "对话框未响应，请检查当前位置"
    );
    if d.edit() == Some(edit) {
        let _ = send(edit, WM_KEYUP, VK_RETURN.0 as usize, 0xC01C0001u32 as isize);
    }
    let start = Instant::now();
    let mut reached = false;
    while start.elapsed() < Duration::from_millis(1200) {
        thread::sleep(Duration::from_millis(30));
        check_front(d)?;
        let now = address_label(d);
        if let Some(actual) = now.as_deref().and_then(from_caption) {
            reached = actual.to_lowercase() == target;
            if reached {
                break;
            }
        } else if now.is_some()
            && now != original
            && focused(d) != Some(edit)
            && !unsafe { IsWindowVisible(edit).as_bool() }
        {
            // Some folders have localised shell display names only.
            reached = true;
            break;
        }
    }
    if let Some(before) = previous {
        let now = focused(d);
        unsafe {
            if foreground() == Some(d)
                && IsChild(d.window(), before).as_bool()
                && !IsChild(d.address(), before).as_bool()
                && IsWindowVisible(before).as_bool()
                && IsWindowEnabled(before).as_bool()
                && now.is_none_or(|h| h == d.address() || IsChild(d.address(), h).as_bool())
            {
                let _ = send(d.window(), WM_NEXTDLGCTL, before.0 as usize, 1);
            }
        }
    }
    ensure!(reached, "未能确认目标位置，请检查选择窗口的地址栏");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_drive_paths() {
        for (path, expected) in [
            (r"D:\", r"D:\"),
            (r"d:\\", r"d:\"),
            (
                r"E:\办公室\资料\2026 #3 100%\",
                r"E:\办公室\资料\2026 #3 100%",
            ),
            ("C:\\2026\\表格👓", "C:\\2026\\表格👓"),
        ] {
            assert_eq!(clean_path(path).as_deref(), Some(expected))
        }
        for path in [
            r"C:",
            r"C:relative",
            r"\\example\share",
            r"\\?\C:\long",
            r"shell:Documents",
            r"C:\a\b:alt",
            r"C:\x?.txt",
            r"C:\files\*",
            "D:\\abc\r",
            "D:\\name\0file",
            r"https://example.org",
            r"此电脑",
            r"测:\路径",
        ] {
            assert!(clean_path(path).is_none(), "unexpected path: {path}")
        }
    }
    #[test]
    fn localised_caption() {
        assert_eq!(
            from_caption(r"地址: E:\工作文件夹\项目").as_deref(),
            Some(r"E:\工作文件夹\项目")
        );
        assert_eq!(from_caption(r"Address: C:\").as_deref(), Some(r"C:\"));
        assert_eq!(from_caption(r"地址: 此电脑"), None);
        assert_eq!(from_caption(r"Address: \\server\share"), None);
    }
}
