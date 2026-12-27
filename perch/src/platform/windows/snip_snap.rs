//! Snapshot geometry once, before our own overlay is visible. No UIA/COM
//! calls into foreign controls, message sends, window titles or saved images.
use super::*;
use perch_capture::{
    selection::Rect,
    snap::{panels, Targets},
};
use windows::core::BOOL;
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
fn rect(a: RECT) -> Rect {
    Rect(a.left, a.top, a.right, a.bottom)
}
fn overlap(r: RECT, b: RECT) -> RECT {
    RECT {
        left: r.left.max(b.left),
        top: r.top.max(b.top),
        right: r.right.min(b.right),
        bottom: r.bottom.min(b.bottom),
    }
}
#[derive(Default)]
struct Windows {
    items: Vec<(HWND, RECT)>,
    seen: usize,
    child: bool,
}
unsafe extern "system" fn visit(hw: HWND, ctx: LPARAM) -> BOOL {
    let list = &mut *(ctx.0 as *mut Windows);
    list.seen += 1;
    if list.seen > if list.child { 1024 } else { 256 } {
        return BOOL(0);
    }
    if !IsWindowVisible(hw).as_bool()
        || IsIconic(hw).as_bool()
        || GetWindowLongW(hw, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0
    {
        return BOOL(1);
    }
    let mut r = RECT::default();
    if !list.child {
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(hw, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4);
        if cloaked != 0 {
            return BOOL(1);
        }
        let _ = DwmGetWindowAttribute(
            hw,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut r as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        );
    }
    if r.right <= r.left && GetWindowRect(hw, &mut r).is_err() {
        return BOOL(1);
    }
    if r.right > r.left && r.bottom > r.top {
        list.items.push((hw, r))
    }
    BOOL(1)
}
unsafe fn contours(point: POINT) -> Vec<Rect> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !GetMonitorInfoW(MonitorFromPoint(point, MONITOR_DEFAULTTONULL), &mut info).as_bool() {
        return Vec::new();
    }
    let m = info.rcMonitor;
    let (w, h) = (m.right - m.left, m.bottom - m.top);
    let scale = (2304.0 / w as f64).min(1440.0 / h as f64).min(1.0);
    let (nx, ny) = (
        (w as f64 * scale).round() as i32,
        (h as f64 * scale).round() as i32,
    );
    if nx < 80 || ny < 48 {
        return Vec::new();
    }
    let Ok(mut surface) = Viewport::new(nx, ny) else {
        return Vec::new();
    };
    let Ok(data) = surface.read(m, false) else {
        return Vec::new();
    };
    let x = |u| m.left + (u * w + nx / 2) / nx;
    let y = |v| m.top + (v * h + ny / 2) / ny;
    panels(data, nx as usize, ny as usize)
        .into_iter()
        .map(|Rect(l, t, r, b)| Rect(x(l), y(t), x(r), y(b)))
        .collect()
}

pub(super) unsafe fn detect(point: POINT, bounds: RECT) -> Targets {
    let mut targets = Targets::new(contours(point));
    let palette = popup().map(|p| p.hwnd);
    let mut roots = Windows::default();
    let _ = EnumWindows(Some(visit), LPARAM(&mut roots as *mut Windows as isize));
    let mut children = Windows {
        child: true,
        ..Default::default()
    };
    for (i, (hw, r)) in roots.items.into_iter().enumerate() {
        let root = overlap(r, bounds);
        if !rect(root).valid() {
            continue;
        }
        if children.seen < 1024
            && i < 32
            && root.right - root.left >= 52
            && root.bottom - root.top >= 26
        {
            let _ = EnumChildWindows(
                Some(hw),
                Some(visit),
                LPARAM(&mut children as *mut Windows as isize),
            );
        }
        let center = POINT {
            x: root.left + (root.right - root.left) / 2,
            y: root.top + (root.bottom - root.top) / 2,
        };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let screen = (!IsZoomed(hw).as_bool()
            && GetMonitorInfoW(MonitorFromPoint(center, MONITOR_DEFAULTTONULL), &mut info)
                .as_bool())
        .then(|| rect(info.rcMonitor));
        targets.window(
            rect(root),
            children.items.drain(..).map(|(_, c)| rect(c)),
            screen,
            mask::dpi_at(center),
            Some(hw) == palette,
        );
    }
    targets
}
