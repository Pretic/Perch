//! Explicit selection. The cursor monitor is sampled once for panel outlines.
//! Retain only geometry, plus the tiny live color lens, until confirmation.
#[path = "snip_snap.rs"]
mod snap;
use super::*;
use perch_capture::selection::Rect;
use windows::Win32::{
    Graphics::{Dwm::DwmFlush, Gdi::*},
    UI::Input::KeyboardAndMouse::{
        GetCapture, GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_MENU, VK_SHIFT,
    },
};

#[path = "snip_lens.rs"]
mod lens;
#[path = "snip_layer.rs"]
mod mask;
pub(super) const GREEN: u32 = 0x91cf08;
pub(super) const TRIM: u32 = 0xffffff;

pub(super) unsafe fn copy_key(wp: WPARAM) -> bool {
    wp.0 == b'C' as usize
        && GetKeyState(VK_CONTROL.0 as i32) < 0
        && GetKeyState(VK_SHIFT.0 as i32) >= 0
        && GetKeyState(VK_MENU.0 as i32) >= 0
}
const FRAME_TIMER: usize = 2;
const CLASS: PCWSTR = w!("Perch.Desktop.Selection");

#[derive(Clone, Copy)]
pub(super) struct Adjust {
    pub old: RECT,
    pub edge: u8,
    pub down: POINT,
}
pub(super) fn cursor_for(edge: u8) -> PCWSTR {
    match edge {
        1 | 2 => IDC_SIZEWE,
        4 | 8 => IDC_SIZENS,
        5 | 10 => IDC_SIZENWSE,
        6 | 9 => IDC_SIZENESW,
        _ => IDC_SIZEALL,
    }
}
#[derive(Clone)]
struct Drag {
    overlay: HWND,
    owner: std::rc::Weak<Panel>,
    bounds: RECT,
    from: Option<POINT>,
    end: POINT,
    threshold: perch_capture::snap::DragThreshold,
    accent: u32,
    contrast: u32,
    dpi: u32,
    queued: bool,
    scene: Rc<perch_capture::snap::Targets>,
    wheel: perch_capture::snap::Wheel,
    adjust: Option<Adjust>,
    prior: Option<Rc<RefCell<Option<super::capture::Prior>>>>,
    layer: Option<Rc<mask::Layer>>,
    fallback_frame: Rc<Cell<Option<perch_capture::selection::Frame>>>,
    lens: Option<Rc<lens::Sampler>>,
}

impl Drag {
    fn move_to(&mut self, pt: POINT) {
        if let Some(anchor) = self.from {
            self.threshold.update((anchor.x, anchor.y), (pt.x, pt.y));
        }
        self.end = pt;
    }
    fn rect(&self) -> Option<RECT> {
        if let Some(a) = self.adjust {
            let r = |p: RECT| Rect(p.left, p.top, p.right, p.bottom);
            let Rect(left, top, right, bottom) = perch_capture::snap::adjust(
                r(a.old),
                a.edge,
                self.end.x - a.down.x,
                self.end.y - a.down.y,
                r(self.bounds),
            );
            return Some(RECT {
                left,
                top,
                right,
                bottom,
            });
        }
        let pt = self.from.unwrap_or(self.end);
        if self.threshold.manual() {
            return Some(area(pt, self.end));
        }
        if self.layer.is_none() {
            return None;
        }
        self.wheel
            .current(&self.scene, (pt.x, pt.y))
            .map(|Rect(left, top, right, bottom)| RECT {
                left,
                top,
                right,
                bottom,
            })
    }
}
// All panel windows and all Win32 selection messages run on the same thread.
thread_local! {static STATE: RefCell<Option<Drag>> = const { RefCell::new(None) };}

pub(super) fn active() -> bool {
    STATE.with(|s| s.borrow().is_some())
}

pub(super) unsafe fn detach(owner: HWND) {
    let overlay = STATE.with(|s| {
        s.borrow().as_ref().and_then(|d| {
            d.owner
                .upgrade()
                .filter(|p| p.hwnd == owner)
                .map(|_| d.overlay)
        })
    });
    if let Some(win) = overlay {
        STATE.with(|s| {
            if let Some(d) = s.borrow_mut().as_mut() {
                d.prior = None;
            }
        });
        finish(win, None)
    }
}
unsafe fn desktop() -> Result<RECT> {
    let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
    let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
    let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
    let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
    ensure!(w > 0 && h > 0, "屏幕尺寸不可用，请检查显示设置");
    Ok(RECT {
        left,
        top,
        right: left.checked_add(w).context("屏幕宽度无效")?,
        bottom: top.checked_add(h).context("屏幕高度无效")?,
    })
}

pub(super) unsafe fn select(owner: HWND) -> Result<()> {
    begin(owner, None, None, None)
}
pub(super) unsafe fn adjust(
    owner: HWND,
    adjust: Adjust,
    prior: super::capture::Prior,
    previous_veil: Option<Veil>,
) -> Result<()> {
    begin(owner, Some(adjust), Some(prior), previous_veil)
}
unsafe fn begin(
    owner: HWND,
    adjust: Option<Adjust>,
    prior: Option<super::capture::Prior>,
    previous_veil: Option<Veil>,
) -> Result<()> {
    ensure!(!active(), "已有截图正在进行，请先完成或按 Esc 取消");
    let panel = find(owner).context("截图窗口已关闭")?;
    let bounds = desktop()?;
    let module: HINSTANCE = GetModuleHandleW(None)?.into();
    let cursor = LoadCursorW(None, adjust.map_or(IDC_CROSS, |a| cursor_for(a.edge)))?;
    let class = RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: module,
        lpszClassName: CLASS,
        hCursor: cursor,
        ..Default::default()
    });
    ensure!(
        class != 0 || GetLastError() == ERROR_CLASS_ALREADY_EXISTS,
        "无法准备截图窗口"
    );
    let win = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TOPMOST,
        CLASS,
        w!("拖动框选区域 · Esc 取消"),
        WS_POPUP,
        bounds.left,
        bounds.top,
        bounds.right - bounds.left,
        bounds.bottom - bounds.top,
        None,
        None,
        Some(module),
        None,
    )?;
    let mut point = POINT {
        x: bounds.left,
        y: bounds.top,
    };
    let _ = GetCursorPos(&mut point);
    let (accent, contrast) = super::capture::selection_colors(&panel);
    let mut d = Drag {
        overlay: win,
        owner: Rc::downgrade(&panel),
        bounds,
        from: adjust.map(|a| a.down),
        adjust,
        prior: prior.map(|p| Rc::new(RefCell::new(Some(p)))),
        scene: Rc::default(),
        wheel: Default::default(),
        end: point,
        threshold: Default::default(),
        accent,
        contrast,
        dpi: mask::dpi_at(point),
        queued: false,
        layer: mask::Layer::new(bounds),
        fallback_frame: Rc::default(),
        lens: None,
    };
    if !d.layer.as_ref().is_some_and(|l| l.present(&d)) {
        d.layer = None;
        if let Err(e) = d.fallback() {
            let _ = DestroyWindow(win);
            return Err(e);
        }
    }
    STATE.with(|s| s.replace(Some(d.clone())));
    // A lost activation or a failed keyboard focus transfer must not leave
    // a transparent always-on-top window on the desktop indefinitely.
    if SetTimer(Some(win), 1, 120000, None) == 0 {
        STATE.with(|s| s.take());
        let _ = DestroyWindow(win);
        bail!("无法设置框选超时，请重试")
    }
    let _ = ShowWindow(owner, SW_HIDE);
    if !active() {
        return Ok(());
    }
    // Exclude our mask from the screen DC. Without DWM exclusion the
    // sampler omits layered windows from the source blit.
    let excluded = SetWindowDisplayAffinity(win, WDA_EXCLUDEFROMCAPTURE).is_ok();
    d.lens = lens::Sampler::new(excluded);
    if adjust.is_none() {
        let _ = DwmFlush();
        if d.layer.is_some() {
            d.scene = Rc::new(snap::detect(point, bounds));
        }
        let _ = GetCursorPos(&mut d.end);
    }
    if !active() {
        return Ok(());
    }
    STATE.with(|s| s.replace(Some(d.clone())));
    // On resize the first layer already contains the current rectangle.
    // Wait for the first move to sample a color, after the old veil is gone.
    if adjust.is_none() {
        redraw(d);
    }
    if !active() {
        return Ok(());
    }
    let _ = ShowWindow(win, SW_SHOW);
    drop(previous_veil);
    if !active() {
        return Ok(());
    }
    let _ = SetForegroundWindow(win);
    SetCursor(Some(cursor));
    if adjust.is_some() && active() {
        SetCapture(win);
        if GetCapture() != win {
            finish(win, None)
        } else if GetKeyState(1) >= 0 {
            let r = STATE.with(|s| s.borrow().as_ref().and_then(Drag::rect));
            finish(win, r)
        }
    }
    Ok(())
}

fn area(a: POINT, b: POINT) -> RECT {
    RECT {
        left: a.x.min(b.x),
        top: a.y.min(b.y),
        right: a.x.max(b.x),
        bottom: a.y.max(b.y),
    }
}

unsafe fn finish(hw: HWND, region: Option<RECT>) {
    // Drop session state before releasing capture. That call synchronously
    // sends WM_CAPTURECHANGED and must not cancel an accepted drag.
    let Some(d) = STATE.with(|s| s.borrow_mut().take_if(|d| d.overlay == hw)) else {
        return;
    };
    let restore = GetForegroundWindow() == hw;
    if GetCapture() == hw {
        let _ = ReleaseCapture();
    }
    let _ = DestroyWindow(hw);
    drop(d.layer);
    drop(d.lens);
    if let Some(p) = d.owner.upgrade() {
        if find(p.hwnd).is_some_and(|live| Rc::ptr_eq(&live, &p)) {
            let region = region.filter(|_| desktop().is_ok_and(|bounds| bounds == d.bounds));
            if let Some(prior) = d.prior.and_then(|s| s.take()) {
                super::capture::resized(&p, region, prior)
            } else {
                super::capture::selected(&p, region, restore);
            }
        }
    }
}

unsafe fn redraw(mut d: Drag) {
    let hw = d.overlay;
    if let Some(lens) = &d.lens {
        lens.sample(&d);
    }
    if let Some(layer) = &d.layer {
        if layer.present(&d) {
            return;
        }
        if !STATE.with(|s| s.borrow().as_ref().is_some_and(|a| a.overlay == hw)) {
            return;
        }
        d.layer = None;
        if d.fallback().is_err() {
            finish(hw, None);
            return;
        }
        STATE.with(|s| s.replace(Some(d.clone())));
    }
    d.fallback_invalidate();
}

// The drag layer is gone before we read the image. This separate click-through
// backdrop has a physical hole, so it can stay visible during the read as well.
pub(super) struct Veil(HWND);
impl Drop for Veil {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}
pub(super) unsafe fn veil(image: RECT, accent: u32) -> Option<Veil> {
    let b = desktop().ok()?;
    if image == b {
        return None;
    }
    let (w, h) = (b.right - b.left, b.bottom - b.top);
    let win = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
        CLASS,
        PCWSTR::null(),
        WS_POPUP | WS_DISABLED,
        b.left,
        b.top,
        w,
        h,
        None,
        None,
        Some(GetModuleHandleW(None).ok()?.into()),
        None,
    )
    .ok()?;
    let guard = Veil(win);
    SetWindowLongPtrW(win, GWLP_USERDATA, mask::shade(accent) as isize);
    SetLayeredWindowAttributes(win, COLORREF(0), mask::OPACITY, LWA_ALPHA).ok()?;
    let full = CreateRectRgn(0, 0, w, h);
    if full.is_invalid() {
        return None;
    }
    let hole = CreateRectRgn(
        image.left - b.left,
        image.top - b.top,
        image.right - b.left,
        image.bottom - b.top,
    );
    let ok = !hole.is_invalid()
        && CombineRgn(Some(full), Some(full), Some(hole), RGN_DIFF) != RGN_ERROR
        && SetWindowRgn(win, Some(full), false) != 0;
    if !hole.is_invalid() {
        let _ = DeleteObject(hole.into());
    }
    if !ok {
        let _ = DeleteObject(full.into());
        return None;
    }
    let _ = ShowWindow(win, SW_SHOWNOACTIVATE);
    let _ = UpdateWindow(win);
    Some(guard)
}

unsafe extern "system" fn proc(hw: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let Some(mut d) = STATE
        .with(|s| s.borrow().clone())
        .filter(|d| d.overlay == hw)
    else {
        if m == WM_PAINT {
            let color = GetWindowLongPtrW(hw, GWLP_USERDATA) as u32;
            if color != 0 {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hw, &mut ps);
                SetDCBrushColor(dc, COLORREF(color));
                FillRect(dc, &ps.rcPaint, HBRUSH(GetStockObject(DC_BRUSH).0));
                let _ = EndPaint(hw, &ps);
                return LRESULT(0);
            }
        }
        return DefWindowProcW(hw, m, wp, lp);
    };
    let mut pt = POINT {
        x: lp.0 as i16 as i32,
        y: (lp.0 >> 16) as i16 as i32,
    };
    if matches!(m, WM_LBUTTONDOWN | WM_MOUSEMOVE | WM_LBUTTONUP) {
        // Use coordinates at the time Windows dispatched the button event.
        // The signed 16-bit coordinates cannot represent very wide desktops.
        let valid = if d.bounds.right - d.bounds.left > i16::MAX as i32
            || d.bounds.bottom - d.bounds.top > i16::MAX as i32
        {
            GetCursorPos(&mut pt).is_ok()
        } else {
            ClientToScreen(hw, &mut pt).as_bool()
        };
        if !valid {
            finish(hw, None);
            return LRESULT(0);
        }
    }
    match m {
        WM_TIMER if wp.0 == 1 => finish(hw, None),
        WM_TIMER if wp.0 == FRAME_TIMER => {
            let _ = KillTimer(Some(hw), FRAME_TIMER);
            d.queued = false;
            d.dpi = mask::dpi_at(d.end);
            STATE.with(|s| s.replace(Some(d.clone())));
            redraw(d);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_KEYDOWN if wp.0 == 27 => finish(hw, None),
        WM_KEYDOWN if copy_key(wp) => {
            if lp.0 & (1 << 30) == 0 {
                if let Some(lens) = &d.lens {
                    lens.copy(&d);
                    redraw(d);
                }
            }
        }
        WM_CAPTURECHANGED if d.from.is_some() => finish(hw, None),
        WM_DESTROY => {
            STATE.with(|s| s.take());
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_CLOSE | WM_RBUTTONDOWN | WM_CANCELMODE => {
            finish(hw, None)
        }
        WM_ACTIVATE if wp.0 & 0xffff == 0 => finish(hw, None),
        WM_MOUSEWHEEL if d.from.is_none() => {
            let changed = d
                .wheel
                .turn(&d.scene, (d.end.x, d.end.y), (wp.0 >> 16) as i16);
            // d is a snapshot. Keep fractional wheel deltas even when a
            // redraw is not required yet.
            STATE.with(|s| s.replace(Some(d.clone())));
            if changed {
                redraw(d);
            }
        }
        WM_SETCURSOR if d.adjust.is_some() => {
            if let Some(a) = d.adjust {
                SetCursor(LoadCursorW(None, cursor_for(a.edge)).ok());
            }
            return LRESULT(1);
        }
        WM_LBUTTONDOWN => {
            d.from = Some(pt);
            d.threshold = Default::default();
            d.end = pt;
            d.dpi = mask::dpi_at(pt);
            STATE.with(|s| s.replace(Some(d.clone())));
            SetCapture(hw);
            if GetCapture() != hw {
                finish(hw, None);
            } else {
                redraw(d);
            }
        }
        WM_MOUSEMOVE if pt != d.end => {
            if d.from.is_some() && GetCapture() != hw {
                finish(hw, None);
                return LRESULT(0);
            }
            if d.from.is_none() {
                d.wheel.moved(&d.scene, (d.end.x, d.end.y), (pt.x, pt.y));
            }
            d.move_to(pt);
            if !d.queued {
                // Coalesce fast mice into one pending presentation. No timer at rest.
                d.queued = SetTimer(Some(hw), FRAME_TIMER, 10, None) != 0;
                if !d.queued {
                    d.dpi = mask::dpi_at(pt);
                }
            }
            STATE.with(|s| s.replace(Some(d.clone())));
            if !d.queued {
                redraw(d);
            }
        }
        WM_LBUTTONUP => {
            if d.from.is_some() {
                d.move_to(pt);
                let r = d.rect().unwrap_or_default();
                drop(d); // Release the large layer before allocating a color capture.
                finish(
                    hw,
                    (r.right.abs_diff(r.left) > 4 && r.bottom.abs_diff(r.top) > 4).then_some(r),
                );
            }
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hw, &mut ps);
            if d.layer.is_none() && !dc.is_invalid() {
                d.fallback_paint(dc);
            }
            let _ = EndPaint(hw, &ps);
        }
        _ => return DefWindowProcW(hw, m, wp, lp),
    }
    LRESULT(0)
}

// GetDC and CreateCompatibleDC require different release functions. Delete
// the memory DC before its bitmap even if restoring the stock bitmap failed.
#[derive(Default)]
struct Surface {
    screen: HDC,
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
}
impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            if !self.old.is_invalid() {
                SelectObject(self.dc, self.old);
            }
            if !self.dc.is_invalid() {
                let _ = DeleteDC(self.dc);
            }
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(self.bitmap.into());
            }
            if !self.screen.is_invalid() {
                ReleaseDC(None, self.screen);
            }
        }
    }
}

fn output_size(a: RECT, bounds: RECT, color: bool) -> Result<(i32, i32)> {
    ensure!(
        a.left >= bounds.left
            && a.right <= bounds.right
            && a.top >= bounds.top
            && a.bottom <= bounds.bottom
            && a.left < a.right
            && a.top < a.bottom,
        "选区已超出当前屏幕，请重新框选"
    );
    let x = a.right.checked_sub(a.left).context("截图宽度无效")?;
    let y = a.bottom.checked_sub(a.top).context("截图高度无效")?;
    if color {
        ensure!(
            perch_capture::valid_dimensions(x as usize, y as usize),
            "截图最大宽 8192、高 16000 像素，且不超过 1600 万像素，请缩小选区"
        );
        return Ok((x, y));
    }
    let scale = (2400.0 / x.max(y) as f64).min(1.0);
    Ok((
        ((x as f64 * scale) as i32).max(1),
        ((y as f64 * scale) as i32).max(1),
    ))
}

/// Color mode preserves physical pixels as top-down opaque BGRA. Direct OCR
/// uses a bounded, single-channel buffer to keep its existing memory budget.
unsafe fn with_surface<T>(
    a: RECT,
    color: bool,
    apply: impl FnOnce(usize, usize, &[u8]) -> Result<T>,
) -> Result<T> {
    let _ = DwmFlush();
    let (w, h) = output_size(a, desktop()?, color)?;
    let mut surface = Viewport::new(w, h)?;
    let pixels = surface.read(a, color)?;
    apply(w as usize, h as usize, pixels)
}

// Reuse only on the owning desktop thread, within one active wheel burst.
// Synchronize the DIB with GdiFlush. DwmFlush is needed for our own window
// visibility changes, not for every read of another application's pixels.
pub(super) struct Viewport {
    surface: Surface,
    bits: *mut u8,
    w: i32,
    h: i32,
}
impl Viewport {
    unsafe fn new(w: i32, h: i32) -> Result<Self> {
        let mut s = Surface {
            screen: GetDC(None),
            ..Default::default()
        };
        ensure!(!s.screen.is_invalid(), "无法读取屏幕");
        s.dc = CreateCompatibleDC(Some(s.screen));
        ensure!(!s.dc.is_invalid(), "截图设备不可用");
        let mut bits = std::ptr::null_mut();
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        s.bitmap = CreateDIBSection(Some(s.screen), &info, DIB_RGB_COLORS, &mut bits, None, 0)
            .context("无法分配截图，请缩小选区")?;
        ensure!(!bits.is_null(), "截图缓冲区不可用");
        s.old = SelectObject(s.dc, s.bitmap.into());
        ensure!(!s.old.is_invalid(), "无法准备截图缓冲区");
        // A virtual desktop can have gaps between differently sized monitors.
        std::ptr::write_bytes(bits.cast::<u8>(), 0, w as usize * h as usize * 4);
        Ok(Self {
            surface: s,
            bits: bits.cast(),
            w,
            h,
        })
    }
    unsafe fn read(&mut self, a: RECT, color: bool) -> Result<&[u8]> {
        let (w, h) = (self.w, self.h);
        let (x, y) = (a.right - a.left, a.bottom - a.top);
        let count = w as usize * h as usize;
        let s = &self.surface;
        if (x, y) == (w, h) {
            BitBlt(
                s.dc,
                0,
                0,
                w,
                h,
                Some(s.screen),
                a.left,
                a.top,
                SRCCOPY | CAPTUREBLT,
            )
            .context("无法截取所选区域")?;
        } else {
            ensure!(
                SetStretchBltMode(s.dc, HALFTONE) != 0
                    && SetBrushOrgEx(s.dc, 0, 0, None).as_bool()
                    && StretchBlt(
                        s.dc,
                        0,
                        0,
                        w,
                        h,
                        Some(s.screen),
                        a.left,
                        a.top,
                        x,
                        y,
                        SRCCOPY
                    )
                    .as_bool(),
                "无法缩放所选区域"
            );
        }
        ensure!(GdiFlush().as_bool(), "读取屏幕失败，请重试");
        // The borrow cannot outlive this DIB or span its next GDI write.
        let pixels = std::slice::from_raw_parts_mut(self.bits, count * 4);
        if color {
            for px in pixels.chunks_exact_mut(4) {
                px[3] = 255;
            }
        }
        Ok(pixels)
    }
}

pub(super) unsafe fn viewport(a: RECT, cache: &mut Option<Viewport>) -> Result<&[u8]> {
    let (w, h) = output_size(a, desktop()?, true)?;
    if cache.as_ref().is_none_or(|s| (s.w, s.h) != (w, h)) {
        *cache = Some(Viewport::new(w, h)?);
    }
    cache.as_mut().context("无法准备截图")?.read(a, true)
}
pub(super) unsafe fn grab(a: RECT, color: bool) -> Result<(usize, usize, Vec<u8>)> {
    with_surface(a, color, |w, h, pixels| {
        let count = w * h;
        let mut out = Vec::new();
        out.try_reserve_exact(if color { pixels.len() } else { count })
            .context("截图内存不足，请缩小选区")?;
        if color {
            out.extend_from_slice(pixels);
        } else {
            out.extend(pixels.chunks_exact(4).map(|c| {
                ((29 * c[0] as u32 + 150 * c[1] as u32 + 77 * c[2] as u32 + 128) >> 8) as u8
            }));
        }
        Ok((w, h, out))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_pixels_and_ocr_have_independent_limits() {
        let bounds = RECT {
            left: -3840,
            top: -100,
            right: 8192,
            bottom: 16000,
        };
        let mut a = RECT {
            left: -3840,
            top: -100,
            right: 160,
            bottom: 3900,
        };
        assert_eq!(output_size(a, bounds, true).unwrap(), (4000, 4000));
        assert_eq!(output_size(a, bounds, false).unwrap(), (2400, 2400));
        a.right += 1;
        assert!(output_size(a, bounds, true).is_err());
        a.top -= 1;
        assert!(output_size(a, bounds, false).is_err());
        a.right = a.left;
        a.top += 1;
        assert!(output_size(a, bounds, true).is_err());
    }
}
