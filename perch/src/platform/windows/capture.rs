//! Explicit, local region capture. No background frames or synthetic input.
//! The scroll session samples only on explicit input within the selected area.
#[path = "scroll_hud.rs"]
mod scroll_hud;
#[path = "scroll_layout.rs"]
mod scroll_layout;
use scroll_hud::{End, Hud};
#[path = "scroll_preview.rs"]
mod scroll_preview;
#[path = "scroll_timing.rs"]
mod scroll_timing;
#[path = "shot_bar.rs"]
mod shot_bar;
use super::*;
use perch_capture::{scrollable, Export, LiveStitch};
use scroll_timing::{Clock, SAMPLE_MS};
use std::time::Instant;
use windows::Win32::{Graphics::Gdi::*, UI::Input::*};

pub(super) fn selection_colors(p: &Panel) -> (u32, u32) {
    let palette = shot_bar::colors(p);
    (palette.accent, palette.on_accent)
}

pub(super) struct Shot {
    area: RECT,
    target: Option<Target>,
    height: usize,
    pixels: Vec<u8>,
    long: bool,
    annotated: bool,
}
impl Shot {
    fn width(&self) -> usize {
        (self.area.right - self.area.left) as usize
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Target {
    win: HWND,
    pid: u32,
    bounds: RECT,
}

unsafe fn target(a: RECT) -> Option<Target> {
    let point = |x, y| GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT);
    let win = point((a.left + a.right) / 2, (a.top + a.bottom) / 2);
    if win.is_invalid() || !IsWindowVisible(win).as_bool() || IsIconic(win).as_bool() {
        return None;
    }
    let mut bounds = RECT::default();
    GetWindowRect(win, &mut bounds).ok()?;
    if bounds.left > a.left
        || bounds.top > a.top
        || bounds.bottom < a.bottom
        || bounds.right < a.right
    {
        return None;
    }
    // Refuse e.g. a different tab's popup, taskbar or foreground app covering the viewport.
    for i in 0..=4 {
        for j in 0..=4 {
            if point(
                a.left + 1 + (a.right - a.left - 3) * i / 4,
                a.top + 1 + (a.bottom - a.top - 3) * j / 4,
            ) != win
            {
                return None;
            }
        }
    }
    let mut pid = 0;
    GetWindowThreadProcessId(win, Some(&mut pid));
    (pid != 0).then_some(Target { win, pid, bounds })
}

unsafe fn show(p: &Panel, focus: bool) {
    // End a native selection hold before exposing the separate editor.
    if let Some(main) = host() {
        main.desk.finish_capture(p.hwnd, false);
    }
    let _ = ShowWindow(p.hwnd, if focus { SW_SHOW } else { SW_SHOWNOACTIVATE });
    if focus {
        let _ = SetForegroundWindow(p.hwnd);
    }
}
pub(super) unsafe fn notify(p: &Panel, msg: String, focus: bool) {
    if !p.ready.get() {
        if p.deferred.replace(Some((msg, focus))).is_none()
            && PostMessageW(Some(p.hwnd), OPEN_EDITOR, WPARAM(0), LPARAM(0)).is_err()
            && p.live()
        {
            let _ = DestroyWindow(p.hwnd);
            alert("无法打开截图编辑器，请重新截图。");
        }
        return;
    }
    show(p, focus);
    p.post(&msg);
}
pub(super) unsafe fn error(p: &Panel, e: anyhow::Error) {
    notify(
        p,
        json!({"event":"shotError","message":e.to_string()}).to_string(),
        true,
    )
}
unsafe fn present(p: &Panel, pic: Shot, focus: bool, tool: &str) {
    let msg = json!({"event":"shot","w":pic.width(),"h":pic.height,"scroll":pic.long, "annotated":pic.annotated, "tool":tool});
    p.export.take();
    p.frame.replace(Some(pic));
    notify(p, msg.to_string(), focus);
}
unsafe fn cancel(p: &Panel, focus: bool) {
    if p.frame.borrow().is_none() {
        signal(p.hwnd, CLOSE_PANEL);
        return;
    }
    show(p, focus);
    p.post(r#"{"event":"shotCancel"}"#)
}
pub(super) struct Prior {
    shot: Shot,
    ink: Option<perch_capture::ink::Ink>,
    style: (usize, usize, i32),
}
// Do not lose the frozen frame on Escape, an oversized resize or a failed read.
pub(super) unsafe fn resized(p: &Panel, region: Option<RECT>, old: Prior) {
    let Prior {
        shot: prior,
        mut ink,
        style,
    } = old;
    let color = p.seed["kind"] == "capture";
    let mut next = None;
    let mut failed = false;
    // Install the exterior mask before the compositor flush for the read.
    // Its physical hole matches the read rectangle exactly. Keep it through
    // the toolbar handoff, including cancellation or a failed resize.
    let mut veil = snip::veil(region.unwrap_or(prior.area), snip::GREEN);
    if let Some(area) = region.filter(|a| *a != prior.area) {
        match snip::grab(area, color) {
            Ok((w, height, pixels)) => {
                next = Some(Shot {
                    area,
                    height,
                    pixels,
                    long: false,
                    annotated: false,
                    target: if color && scrollable(w, height) {
                        target(area)
                    } else {
                        None
                    },
                })
            }
            Err(_) => failed = true,
        }
    }
    if let Some(ref mut new) = next {
        if let Some(ref mut history) = ink {
            let w = new.width();
            let dx = prior.area.left - new.area.left;
            let dy = prior.area.top - new.area.top;
            if !history.reframe(&prior.pixels, &mut new.pixels, w, new.height, (dx, dy)) {
                next = None;
                failed = true;
            }
        }
    }
    if failed {
        drop(veil);
        veil = snip::veil(prior.area, snip::GREEN);
    }
    if let Err(e) = shot_bar::offer_with(p, next.unwrap_or(prior), ink, Some(style), veil) {
        error(p, e)
    } else if failed {
        shot_bar::resize_warning()
    }
}

pub(super) unsafe fn selected(p: &Panel, region: Option<RECT>, restore: bool) {
    let Some(area) = region else {
        dismissed(p, restore);
        return;
    };
    let color = p.seed["kind"] == "capture";
    let veil = snip::veil(area, snip::GREEN);
    let result = snip::grab(area, color).and_then(|(w, height, pixels)| {
        let pic = Shot {
            area,
            height,
            pixels,
            long: false,
            annotated: false,
            target: if color && scrollable(w, height) {
                target(area)
            } else {
                None
            },
        };
        shot_bar::offer_with(p, pic, None, None, veil)
    });
    if let Err(e) = result {
        if color {
            error(p, e)
        } else {
            show(p, restore);
            p.post(&json!({"event":"ocrError","message":e.to_string()}).to_string());
        }
    }
}

unsafe fn dismissed(p: &Panel, focus: bool) {
    if p.seed["kind"] == "ocr" {
        show(p, focus);
        p.post(r#"{"event":"ocrCancel"}"#);
    } else {
        cancel(p, focus);
    }
}

unsafe fn choose(p: &Panel, pic: Shot, tool: &str) {
    if tool == "ocr" {
        // Capture this before WebView creation and frame transfer, not after.
        p.begin_ocr();
    }
    if p.seed["kind"] == "ocr" {
        // Legacy text-only panel holds a scaled gray frame. Never start the
        // worker on mouse release, Enter, or the global shortcut.
        if tool != "ocr" {
            return dismissed(p, true);
        }
        show(p, true);
        p.post(r#"{"event":"ocrBusy"}"#);
        let w = pic.pixels.len() / pic.height;
        if let Err(e) = p.work(0, Value::Null, Some((w, pic.height, pic.pixels))) {
            p.post(&json!({"event":"ocrError","message":e.to_string()}).to_string());
        }
        return;
    }
    if tool == "copy" {
        let result = Export::clipboard(pic.width(), pic.height, &pic.pixels)
            .and_then(|out| shot_export::finish(&out, p.hwnd.0 as isize));
        if result.is_ok() {
            signal(p.hwnd, CLOSE_PANEL);
            return;
        }
        // Open a recoverable editor if another program is using the clipboard.
        present(p, pic, true, "copyFailed");
    } else if tool == "scroll" {
        p.frame.replace(Some(pic));
        if let Err(e) = begin(p, true) {
            let previous = p.frame.take();
            if let Some(pic) = previous {
                present(p, pic, true, "scrollFailed");
            } else {
                error(p, e);
            }
        }
    } else {
        present(p, pic, true, tool);
    }
}
pub(super) unsafe fn handle(p: &Panel, v: &Value) -> Result<Value> {
    ensure!(
        !p.busy.get() && !active() && !snip::active(),
        "请先完成当前操作"
    );
    let mut frame = p.frame.borrow_mut();
    let pic = frame.as_mut().context("请重新截图")?;
    let (w, h) = (pic.width(), pic.height);
    match v["op"].as_str() {
        Some("frame") => {
            let y = v["y"].as_u64().context("缺少图片行号")? as usize;
            let strip = perch_capture::strip(w, h, &pic.pixels, y)?;
            // Only a potential scroll baseline needs to remain in native memory.
            if (pic.long || pic.annotated || !scrollable(w, h)) && strip.rows == h - y {
                pic.pixels = Vec::new();
            }
            let mut message = json!({"rows":strip.rows});
            message["data"] = Value::String(strip.data);
            return Ok(message);
        }
        Some("exportBegin") => {
            ensure!(v["w"] == w && v["h"] == h, "截图尺寸已改变，请重试");
            p.export.take();
            p.export
                .replace(Some(Export::new(w, h, v["action"].as_str().unwrap_or(""))?));
        }
        Some("exportPart") => {
            let mut out = p.export.take().context("请重新导出截图")?;
            out.push(v["data"].as_str().context("缺少图像数据")?)?;
            p.export.replace(Some(out));
        }
        Some("scroll") => {
            ensure!(
                !pic.long && scrollable(w, h),
                "请重新框选至少 64 × 96 像素的正文区域"
            );
            ensure!(!pic.annotated, "请重新框选后再截长图");
            signal(p.hwnd, ROLL);
        }
        _ => bail!("操作无效"),
    }
    Ok(json!(true))
}

const CLASS: PCWSTR = w!("Perch.Capture.Scroll");
const TIMEOUT: usize = 17;
const NEXT: usize = 18;

const WHEEL_PULSE: u32 = WM_APP + 112;
const SAMPLE_NOW: u32 = WM_APP + 113;
struct Session {
    bar: HWND,
    hud: Hud,
    veil: Option<snip::Veil>,
    preview: Option<scroll_preview::Preview>,
    owner: HWND,
    area: RECT,
    target: Target,
    stitch: LiveStitch,
    message: String,
    colors: shot_bar::Colors,
    from_bar: bool,
    sampling: bool,
    clock: Clock,
    cadence: scroll_timing::Cadence,
    viewport: Option<snip::Viewport>,
    wheel_listener: Option<WheelHook>,
    listening: bool,
    finishing: Option<End>,
    hidden: bool,
    unmerged: bool,
}
thread_local! {static SESSION:RefCell<Option<Session>>=const{RefCell::new(None)};}
pub(super) fn active() -> bool {
    shot_bar::active() || SESSION.with(|s| s.borrow().is_some())
}
unsafe fn teardown(bar: HWND) {
    if mouse_registration() == Some(Some(bar)) {
        let _ = mouse_sink(HWND::default());
    }
    for id in [TIMEOUT, NEXT] {
        let _ = KillTimer(Some(bar), id);
    }
    let _ = UnregisterHotKey(Some(bar), 3);
    let _ = DestroyWindow(bar);
}
pub(super) unsafe fn detach(owner: HWND) {
    shot_bar::detach(owner);
    let old = SESSION.with(|s| s.borrow_mut().take_if(|a| a.owner == owner));
    if let Some(s) = old {
        teardown(s.bar)
    }
}

// Raw input registration is per application AND device class. Leave a
// pre-existing mouse consumer alone. Never redirect keyboard or block input.
// None means a failed query. Some(None) is the sole free state. A NULL
// target is a real registration for the foreground window.
fn mouse_owner(entries: &[RAWINPUTDEVICE]) -> Option<HWND> {
    entries
        .iter()
        .find(|d| d.usUsagePage == 1 && (d.usUsage == 2 || d.usUsage == 0))
        .map(|d| d.hwndTarget)
}

unsafe fn mouse_registration() -> Option<Option<HWND>> {
    let mut entries = [RAWINPUTDEVICE::default(); 16];
    let mut n = entries.len() as u32;
    let got = GetRegisteredRawInputDevices(
        Some(entries.as_mut_ptr()),
        &mut n,
        size_of::<RAWINPUTDEVICE>() as u32,
    ) as usize;
    entries.get(..got).map(mouse_owner)
}
unsafe fn mouse_sink(win: HWND) -> bool {
    let d = RAWINPUTDEVICE {
        usUsagePage: 1,
        usUsage: 2,
        dwFlags: if win.is_invalid() {
            RIDEV_REMOVE
        } else {
            RIDEV_INPUTSINK
        },
        hwndTarget: win,
    };
    RegisterRawInputDevices(&[d], size_of::<RAWINPUTDEVICE>() as u32).is_ok()
}

// Temporary low-level wheel listener. The callback never consumes
// events. It posts a pulse for wheel events in the active selection and
// leaves all window validation, timers and sampling to the bar procedure.
// Input can arrive while the session is temporarily moved out of its cell
// for BitBlt/ShowWindow. Keep only the route and the latest in-box position.
// Coalesce pending pulses so a busy queue cannot starve the sample message.
thread_local! {
    static WHEEL_ROUTE: std::cell::Cell<Option<(HWND, RECT)>> = const {std::cell::Cell::new(None)};
    static WHEEL_POINT: std::cell::Cell<Option<POINT>> = const {std::cell::Cell::new(None)};
}
struct WheelHook(HHOOK);
impl Drop for WheelHook {
    fn drop(&mut self) {
        unsafe {
            WHEEL_ROUTE.set(None);
            WHEEL_POINT.set(None);
            let _ = UnhookWindowsHookEx(self.0);
        }
    }
}

fn inside(area: RECT, p: POINT) -> bool {
    p.x >= area.left && p.x < area.right && p.y >= area.top && p.y < area.bottom
}

unsafe extern "system" fn wheel_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && wp.0 == WM_MOUSEWHEEL as usize && lp.0 != 0 {
        if let Some((bar, area)) = WHEEL_ROUTE.get() {
            let pt = (*(lp.0 as *const MSLLHOOKSTRUCT)).pt;
            if inside(area, pt)
                && WHEEL_POINT.replace(Some(pt)).is_none()
                && PostMessageW(Some(bar), WHEEL_PULSE, WPARAM(0), LPARAM(0)).is_err()
            {
                WHEEL_POINT.set(None);
            }
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

unsafe fn wheel(bar: HWND, lp: LPARAM) {
    let mut event = RAWINPUT::default();
    let mut n = size_of::<RAWINPUT>() as u32;
    let got = GetRawInputData(
        HRAWINPUT(lp.0 as *mut _),
        RID_INPUT,
        Some(std::ptr::addr_of_mut!(event).cast()),
        &mut n,
        size_of::<RAWINPUTHEADER>() as u32,
    );
    if got == u32::MAX
        || got < (size_of::<RAWINPUTHEADER>() + size_of::<RAWMOUSE>()) as u32
        || event.header.dwType != RIM_TYPEMOUSE.0
        || event.data.mouse.Anonymous.Anonymous.usButtonFlags & (RI_MOUSE_WHEEL as u16) == 0
    {
        return;
    }
    let mut pt = POINT::default();
    if GetCursorPos(&mut pt).is_ok() {
        wheel_pulse(bar, pt);
    }
}

unsafe fn wheel_pulse(bar: HWND, pt: POINT) {
    let source = GetAncestor(WindowFromPoint(pt), GA_ROOT);
    SESSION.with(|a| {
        let mut slot = a.borrow_mut();
        let Some(s) = slot
            .as_mut()
            .filter(|s| s.bar == bar && s.finishing.is_none())
        else {
            return;
        };
        if !inside(s.area, pt) || source != s.target.win {
            return;
        }
        // Never restart the sampling clock on every notch. Keep sampling
        // through the easing tail, then stop reading the viewport entirely.
        let _ = SetTimer(Some(bar), TIMEOUT, 180000, None);
        let now = Instant::now();
        s.clock = Clock::start(now);
        if !s.sampling {
            s.sampling = SetTimer(Some(bar), NEXT, SAMPLE_MS, None) != 0;
        }
        if s.sampling && s.cadence.post_due(now) {
            s.cadence
                .posted(PostMessageW(Some(bar), SAMPLE_NOW, WPARAM(0), LPARAM(0)).is_ok());
        }
    });
}

pub(super) unsafe fn start(p: &Panel) -> Result<()> {
    begin(p, false)
}
unsafe fn begin(p: &Panel, from_bar: bool) -> Result<()> {
    ensure!(!active() && !snip::active(), "已有截图正在进行");
    ensure!(
        p.app.settings.lock().unwrap().tool_capture,
        "截图工具已关闭"
    );
    let (area, source) = {
        let f = p.frame.borrow();
        let x = f.as_ref().context("请重新框选正文")?;
        ensure!(!x.long, "请重新框选正文");
        ensure!(!x.annotated, "请重新框选后再截长图");
        ensure!(
            scrollable(x.width(), x.height),
            "请框选至少 64 × 96 像素的滚动区域"
        );
        (x.area, x.target)
    };
    let instance: HINSTANCE = GetModuleHandleW(None)?.into();
    let class = RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(bar_proc),
        hInstance: instance,
        lpszClassName: CLASS,
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        ..Default::default()
    });
    ensure!(
        class != 0 || GetLastError() == ERROR_CLASS_ALREADY_EXISTS,
        "无法创建长截图控制栏"
    );
    let bar = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
        CLASS,
        w!("Perch · 长截图"),
        WS_POPUP,
        area.left,
        area.top,
        32,
        32,
        None,
        None,
        Some(instance),
        None,
    )?;
    let work = work_area(bar);
    let hud = match Hud::new(bar, area, work, instance) {
        Ok(hud) => hud,
        Err(e) => {
            teardown(bar);
            return Err(e);
        }
    };
    if SetTimer(Some(bar), TIMEOUT, 180000, None) == 0 {
        teardown(bar);
        bail!("无法初始化长截图，请重试")
    }
    let _ = RegisterHotKey(Some(bar), 3, MOD_NOREPEAT, 0x1b);
    let _ = ShowWindow(p.hwnd, SW_HIDE);
    let _ = windows::Win32::Graphics::Dwm::DwmFlush();
    // During the initial grab our own fading overlay may have made hit
    // testing inconclusive. Validate again only after the editor is hidden.
    // A changed known target is never silently replaced by another window.
    let Some(confirmed) = target(area).filter(|t| source.is_none_or(|old| old == *t)) else {
        teardown(bar);
        bail!("原窗口已移动或被遮挡，请重新框选滚动正文")
    };
    let stitch = if source.is_none() {
        // Avoid combining an unverified first frame with a newly identified
        // window. Preserve the original pixels for Esc and editor recovery.
        snip::grab(area, true).and_then(|(w, h, mut pixels)| {
            ensure!(target(area) == Some(confirmed), "窗口已改变，请重新框选");
            LiveStitch::take_frame(w, h, &mut pixels)
        })
    } else {
        let mut f = p.frame.borrow_mut();
        f.as_mut()
            .context("请重新框选正文")
            .and_then(|x| LiveStitch::take_frame(x.width(), x.height, &mut x.pixels))
    };
    let stitch = match stitch {
        Ok(value) => value,
        Err(e) => {
            teardown(bar);
            return Err(e);
        }
    };

    // Physical mouse events and touchpad-generated wheel messages can take
    // different routes. Use a session-only wheel listener. No keystrokes or
    // button events are consumed. Raw input is a fallback if hooks are disabled.
    let wheel_listener = SetWindowsHookExW(WH_MOUSE_LL, Some(wheel_hook), Some(instance), 0)
        .ok()
        .map(WheelHook);
    if wheel_listener.is_some() {
        WHEEL_ROUTE.set(Some((bar, area)));
    }
    let raw = wheel_listener.is_none() && mouse_registration() == Some(None) && mouse_sink(bar);
    let listening = raw || wheel_listener.is_some();
    let message = if listening {
        "滚动页面截取更多内容"
    } else {
        "滚轮不可用，点完成时尝试拼接末帧"
    }
    .to_owned();
    // The cutout is exactly the sampled viewport, including its edge pixels.
    // Make the toolbar topmost after creating the backdrop so it stays bright.
    let veil = snip::veil(area, snip::GREEN);
    let mut preview = scroll_preview::Preview::new(bar, area, work, hud.layout, instance);
    let first = preview.as_mut().and_then(|m| m.refresh(&stitch, false));
    let hint = hud.hint;
    SESSION.with(|s| {
        s.replace(Some(Session {
            bar,
            hud,
            veil,
            preview,
            owner: p.hwnd,
            area,
            target: confirmed,
            stitch,
            colors: shot_bar::colors(p),
            from_bar,
            sampling: false,
            clock: Clock::start(Instant::now()),
            cadence: scroll_timing::Cadence::default(),
            viewport: None,
            wheel_listener,
            listening,
            finishing: None,
            hidden: false,
            unmerged: false,
            message,
        }))
    });
    let _ = SetWindowPos(
        bar,
        Some(HWND_TOPMOST),
        0,
        0,
        0,
        0,
        SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
    );
    for win in [first, hint].into_iter().flatten() {
        let _ = ShowWindow(win, SW_SHOWNOACTIVATE);
    }
    Ok(())
}

unsafe fn finish(s: Session, end: End) {
    teardown(s.bar);
    drop(s.veil);
    drop(s.wheel_listener);
    drop(s.viewport);
    drop(s.preview);
    let Some(p) = find(s.owner) else { return };
    if end == End::Cancel {
        if s.from_bar {
            // Cancel from the desktop closes directly. Returning to an
            // already open editor must preserve its original unstitched image.
            signal(p.hwnd, CLOSE_PANEL);
        } else {
            if let Some(pic) = p
                .frame
                .borrow_mut()
                .as_mut()
                .filter(|pic| pic.pixels.is_empty())
            {
                pic.pixels = s.stitch.cancel();
            }
            cancel(&p, true);
        }
        return;
    }
    let height = s.stitch.height();
    let long = height > (s.area.bottom - s.area.top) as usize;
    let pic = Shot {
        area: s.area,
        height,
        target: if long { None } else { Some(s.target) },
        pixels: s.stitch.finish(),
        long,
        annotated: false,
    };
    // Release the stored baseline before a potentially large export.
    p.frame.take();
    match end {
        End::Copy => choose(&p, pic, "copy"),
        End::Save => present(&p, pic, true, "save"),
        _ => present(&p, pic, end != End::Idle, ""),
    }
}

unsafe fn end_scroll(hw: HWND, end: End) {
    let Some(mut s) = SESSION.with(|a| a.borrow_mut().take_if(|s| s.bar == hw)) else {
        return;
    };
    if end == End::Cancel || end == End::Idle {
        finish(s, end);
        return;
    }
    if s.sampling {
        s.finishing = Some(end);
        s.hud.invalidate(hw);
        SESSION.with(|a| a.replace(Some(s)));
        return;
    }
    if !s.listening && !s.unmerged {
        // Do not start periodic screen reads if Windows denies both input
        // routes. A user's explicit completion may still add a single frame.
        s.finishing = Some(end);
        SESSION.with(|a| a.replace(Some(s)));
        capture_sample(hw);
        return;
    }
    finish(s, end);
}

unsafe fn capture_sample(hw: HWND) {
    // Never hold the RefCell across Win32 callbacks or the editor bridge.
    let Some(mut s) = SESSION.with(|a| a.borrow_mut().take_if(|s| s.bar == hw)) else {
        return;
    };
    if s.hud.layout.covers && !s.hidden {
        let _ = ShowWindow(hw, SW_HIDE);
        let _ = windows::Win32::Graphics::Dwm::DwmFlush();
        s.hidden = true;
    }
    let mut same_target = false;
    let result = (|| -> Result<isize> {
        ensure!(
            target(s.area) == Some(s.target),
            "原窗口已移动或被挡住，请还原后继续"
        );
        let next = snip::viewport(s.area, &mut s.viewport)?;
        ensure!(
            target(s.area) == Some(s.target),
            "窗口发生变化，未拼接，请重试"
        );
        same_target = true;
        s.stitch.track_frame(next)
    })();
    let appended = s.stitch.height() - (s.area.bottom - s.area.top) as usize;
    if !s.sampling
        || !same_target
        || !s
            .clock
            .more_frames(Instant::now(), result.as_ref().ok().copied())
    {
        let _ = KillTimer(Some(hw), NEXT);
        s.sampling = false;
        s.viewport = None;
        s.cadence = scroll_timing::Cadence::default();
        if let Some(end) = s.finishing.take() {
            if result.is_ok() {
                finish(s, end);
                return;
            }
        }
    }
    s.unmerged = result.is_err() && !s.sampling;
    let message = match result {
        Ok(_) if appended > 0 && !s.sampling => "继续滚动，或点击 ✓ 复制".to_owned(),
        Ok(_) if appended > 0 => "滚动页面截取更多内容".to_owned(),
        Ok(_) => "请在框内向下滚动".to_owned(),
        Err(_) if s.sampling => "正在对齐页面…".to_owned(),
        Err(e) => e.to_string(),
    };
    if find(s.owner).is_none() {
        teardown(hw);
        return;
    }
    let update = s.message != message || !s.sampling;
    s.message = message;
    let overview = s
        .preview
        .as_mut()
        .and_then(|m| m.refresh(&s.stitch, s.sampling));
    let reveal = !s.sampling && std::mem::take(&mut s.hidden);
    if update || overview.is_some() {
        s.hud.invalidate(hw);
    }
    SESSION.with(|a| a.replace(Some(s)));
    if let Some(win) = overview {
        if !IsWindowVisible(win).as_bool() {
            let _ = ShowWindow(win, SW_SHOWNOACTIVATE);
        }
        let _ = InvalidateRect(Some(win), None, false);
    }
    if reveal {
        let _ = ShowWindow(hw, SW_SHOWNOACTIVATE);
    }
}

unsafe fn paint(hw: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let dc = BeginPaint(hw, &mut ps);
    let mut rc = RECT::default();
    let _ = GetClientRect(hw, &mut rc);
    SESSION.with(|a| {
        if let Some(s) = a.borrow().as_ref() {
            if s.preview
                .as_ref()
                .is_some_and(|m| m.paint(hw, dc, rc, s.colors))
            {
                return;
            }
            s.hud.paint(s, hw, dc, rc)
        }
    });
    let _ = EndPaint(hw, &ps);
}

unsafe fn sample_due(hw: HWND, posted: bool) {
    let due = SESSION.with(|a| {
        a.borrow_mut()
            .as_mut()
            .filter(|s| s.bar == hw)
            .is_some_and(|s| {
                if posted {
                    s.cadence.posted(false);
                }
                s.sampling && s.cadence.sample(Instant::now())
            })
    });
    if due {
        capture_sample(hw);
    }
}
unsafe extern "system" fn bar_proc(hw: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    use windows::Win32::UI::Controls::WM_MOUSELEAVE;
    match m {
        WM_PAINT => paint(hw),
        WM_HOTKEY if wp.0 == 3 => end_scroll(hw, End::Cancel),
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE | WM_MOUSELEAVE => {
            let end = SESSION.with(|a| {
                let mut slot = a.borrow_mut();
                let s = slot.as_mut().filter(|s| s.bar == hw)?;
                let hit = s.hud.hit(lp);
                match m {
                    WM_LBUTTONDOWN => s.hud.pressed = hit,
                    WM_LBUTTONUP => return s.hud.released(lp),
                    WM_MOUSEMOVE => s.hud.hover(hw, hit),
                    _ => {
                        s.hud.pressed = None;
                        s.hud.hover(hw, None);
                    }
                }
                None
            });
            if let Some(end) = end {
                end_scroll(hw, end)
            }
        }
        WHEEL_PULSE => {
            if WHEEL_ROUTE.get().is_some_and(|(bar, _)| bar == hw) {
                if let Some(pt) = WHEEL_POINT.take() {
                    wheel_pulse(hw, pt)
                }
            }
        }
        WM_INPUT => {
            wheel(hw, lp);
            return DefWindowProcW(hw, m, wp, lp);
        }
        WM_TIMER if wp.0 == NEXT => sample_due(hw, false),
        SAMPLE_NOW => sample_due(hw, true),
        WM_TIMER if wp.0 == TIMEOUT => end_scroll(hw, End::Idle),
        WM_DISPLAYCHANGE | WM_DPICHANGED => end_scroll(hw, End::Idle),
        WM_CLOSE => end_scroll(hw, End::Cancel),
        _ => return DefWindowProcW(hw, m, wp, lp),
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_steal_an_app_mouse_registration() {
        let mut device = RAWINPUTDEVICE {
            usUsagePage: 1,
            usUsage: 6,
            ..Default::default()
        };
        assert_eq!(mouse_owner(&[device]), None);
        device.usUsage = 2;
        assert_eq!(mouse_owner(&[device]), Some(HWND::default()));
        device.hwndTarget = HWND(47usize as *mut _);
        assert_eq!(mouse_owner(&[device]), Some(device.hwndTarget));
        device.usUsage = 0;
        assert_eq!(mouse_owner(&[device]), Some(device.hwndTarget));
    }
}
