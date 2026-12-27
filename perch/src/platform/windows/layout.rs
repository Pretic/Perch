//! Physical-pixel placement shared by the desktop and the standalone installer.
//! WebView2 tracks the monitor scale itself. Only scale preferred outer sizes,
//! never the physical rectangle Windows sends in WM_DPICHANGED.
fn pixels(dip: i32, dpi: u32) -> i32 {
    ((i64::from(dip) * i64::from(dpi.max(96)) + 48) / 96).clamp(1, i64::from(i32::MAX)) as i32
}

fn fit(start: i32, length: i32, lo: i32, hi: i32) -> (i32, i32) {
    let length = length.clamp(1, hi.saturating_sub(lo).max(1));
    (start.clamp(lo, hi.saturating_sub(length).max(lo)), length)
}

#[cfg(windows)]
pub(crate) use native::*;
#[cfg(windows)]
mod native {
    use super::{fit, pixels};
    use windows::Win32::{
        Foundation::{HWND, RECT},
        Graphics::Gdi::*,
        UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
    };

    unsafe fn work(mon: HMONITOR) -> RECT {
        let mut m = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut m).as_bool()
            && m.rcWork.right > m.rcWork.left
            && m.rcWork.bottom > m.rcWork.top
        {
            m.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: GetSystemMetrics(SM_CXSCREEN).max(1),
                bottom: GetSystemMetrics(SM_CYSCREEN).max(1),
            }
        }
    }

    pub(crate) unsafe fn work_area(h: HWND) -> RECT {
        work(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST))
    }

    pub(crate) unsafe fn size_for(h: HWND, width: i32, height: i32) -> (i32, i32) {
        let dpi = GetDpiForWindow(h);
        let r = work_area(h);
        (
            pixels(width, dpi).min(r.right - r.left),
            pixels(height, dpi).min(r.bottom - r.top),
        )
    }

    // Also used after a display disconnect, a change to the taskbar or a
    // tray restore. Leave maximized frame insets to Windows and don't touch
    // the sentinel coordinates of a minimized window.
    pub(crate) unsafe fn reflow(h: HWND, suggested: Option<RECT>) {
        if IsIconic(h).as_bool() {
            return;
        }
        let mut current = RECT::default();
        if GetWindowRect(h, &mut current).is_err() {
            return;
        }
        let r = suggested.unwrap_or(current);
        let w = r.right.saturating_sub(r.left);
        let ht = r.bottom.saturating_sub(r.top);
        if w <= 0 || ht <= 0 {
            return;
        }
        let (x, y, width, height) = if IsZoomed(h).as_bool() {
            (r.left, r.top, w, ht)
        } else {
            let a = work(MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST));
            let (x, w) = fit(r.left, w, a.left, a.right);
            let (y, ht) = fit(r.top, ht, a.top, a.bottom);
            (x, y, w, ht)
        };
        if (x, y, x.saturating_add(width), y.saturating_add(height))
            != (current.left, current.top, current.right, current.bottom)
        {
            let _ = SetWindowPos(h, None, x, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dimensions_round_once_and_fit_short_or_portrait_work_areas() {
        assert_eq!(pixels(465, 144), 698);
        assert_eq!(pixels(416, 0), 416);
        for dpi in [96, 120, 144, 168, 192, 216, 240, 288, 336, 384, 480] {
            for (lo, hi) in [(-1920, 0), (-760, -50), (0, 720), (1920, 3000), (20, 21)] {
                for dip in [106, 350, 416, 465, 680, 720, 1060, 1216] {
                    let ideal = pixels(dip, dpi);
                    for s in [-3100, -450, 0, 325, 2380, 5500] {
                        let (x, w) = fit(s, ideal, lo, hi);
                        assert_eq!(w, ideal.min(hi - lo));
                        assert!(x >= lo && x + w <= hi);
                        assert_eq!(fit(x, w, lo, hi), (x, w));
                    }
                }
            }
        }
    }

    #[test]
    fn docking_and_resolution_recovery() {
        assert_eq!(fit(-1740, 1520, 0, 1366), (0, 1366));
        assert_eq!(fit(920, 650, 0, 1366), (716, 650));
        assert_eq!(fit(-821, 600, -1920, 0), (-821, 600));
        assert_eq!(fit(-400, 600, -1920, 0), (-600, 600));
        assert_eq!(fit(18, 0, 40, 40), (40, 1));
    }
}
