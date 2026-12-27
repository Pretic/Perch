//! An EDIT is only created while a user-requested palette is loading. It
//! receives text through normal Win32 focus. No key replay or global text hooks.
use super::*;
use crate::launch_health::{next_release, retention_ms};
use std::time::Instant;
use windows::Win32::{
    Graphics::Gdi::*,
    System::{
        Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
        SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
    },
    UI::{
        Controls::{EM_SETCUEBANNER, EM_SETLIMITTEXT, EM_SETMARGINS},
        Shell::{DefSubclassProc, SetWindowSubclass},
    },
};
pub(in super::super) const FINISH_INPUT: u32 = WM_APP + 46;
pub(in super::super) const WARM: usize = 0x435a;

#[derive(Default)]
pub(super) struct Startup {
    edit: Cell<Option<HWND>>,
    font: Cell<HFONT>,
    composing: Cell<bool>,
    hidden_since: Cell<Option<Instant>>,
    // For one failed PostWebMessage. Drop on paint, dismissal or a new launch.
    pub(super) seed: RefCell<Option<String>>,
}

unsafe extern "system" fn edit_proc(
    win: HWND,
    m: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if let Some(h) = popup().filter(|h| h.desk.startup.edit.get() == Some(win)) {
        let edit = &h.desk.startup;
        match m {
            WM_IME_STARTCOMPOSITION => edit.composing.set(true),
            WM_IME_ENDCOMPOSITION => {
                edit.composing.set(false);
                // Let the IME deliver the committed characters first.
                let r = DefSubclassProc(win, m, w, l);
                let _ = PostMessageW(
                    Some(h.hwnd),
                    FINISH_INPUT,
                    WPARAM(win.0 as usize),
                    LPARAM(0),
                );
                return r;
            }
            WM_KEYDOWN if w.0 == 27 && !edit.composing.get() => {
                let _ = PostMessageW(
                    Some(h.hwnd),
                    FINISH_INPUT,
                    WPARAM(win.0 as usize),
                    LPARAM(1),
                );
                return LRESULT(0);
            }
            // Enter is never replayed after startup: it could run an app
            // before the user has seen which item won.
            WM_CHAR if matches!(w.0, 13 | 27) && !edit.composing.get() => return LRESULT(0),
            _ => (),
        }
    }
    DefSubclassProc(win, m, w, l)
}

impl Startup {
    pub(super) unsafe fn create(&self, h: &Host) {
        if h.ready.get() || self.edit.get().is_some() {
            return;
        }
        let Ok(win) = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("EDIT"),
            w!(""),
            WS_CHILD | WS_CLIPSIBLINGS | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            0,
            0,
            1,
            1,
            Some(h.hwnd),
            None,
            None,
            None,
        ) else {
            return;
        };
        if !SetWindowSubclass(win, Some(edit_proc), 1, 0).as_bool() {
            let _ = DestroyWindow(win);
            return;
        }
        self.edit.set(Some(win));
        self.composing.set(false);
        let dpi = GetDpiForWindow(h.hwnd).max(96) as i32;
        let px = |n: i32| (n * dpi + 48) / 96;
        let font = CreateFontW(
            -px(18),
            0,
            0,
            0,
            500,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("Microsoft YaHei UI"),
        );
        self.font.set(font);
        if !font.is_invalid() {
            SendMessageW(win, WM_SETFONT, Some(WPARAM(font.0 as _)), None);
        }
        SendMessageW(win, EM_SETLIMITTEXT, Some(WPARAM(500)), None);
        SendMessageW(
            win,
            EM_SETMARGINS,
            Some(WPARAM(3)),
            Some(LPARAM(px(5) as isize * 65537)),
        );
        SendMessageW(
            win,
            EM_SETCUEBANNER,
            Some(WPARAM(1)),
            Some(LPARAM(w!("输入关键词").as_ptr() as _)),
        );
        let mut r = RECT::default();
        let _ = GetClientRect(h.hwnd, &mut r);
        let _ = SetWindowPos(
            win,
            Some(HWND_TOP),
            px(16),
            px(13),
            (r.right - px(32)).max(1),
            px(32),
            SWP_SHOWWINDOW | SWP_NOACTIVATE,
        );
    }
    pub(super) fn busy(&self) -> bool {
        self.edit.get().is_some() && self.composing.get()
    }
    pub(super) unsafe fn transfer(&self) {
        if let Some(edit) = self.edit.get() {
            let mut buf = [0u16; 501];
            let n = GetWindowTextW(edit, &mut buf).max(0) as usize;
            if n > 0 {
                self.seed.replace(Some(String::from_utf16_lossy(&buf[..n])));
            }
            self.dispose();
        }
    }
    pub(super) unsafe fn dispose(&self) {
        if let Some(win) = self.edit.take() {
            let _ = DestroyWindow(win);
        }
        let font = self.font.take();
        if !font.is_invalid() {
            let _ = DeleteObject(font.into());
        }
        self.composing.set(false);
    }
}

impl Desk {
    pub(in super::super) fn editing(&self) -> bool {
        self.startup.edit.get().is_some()
    }
    pub(in super::super) unsafe fn focus_edit(&self, h: &Host) -> bool {
        let Some(edit) = self.startup.edit.get() else {
            return false;
        };
        if self.shown.get()
            && GetForegroundWindow() == h.hwnd
            && !self.paired.get()
            && !self.capture_loan.get().active()
            && !h.dialog.get()
        {
            if GetFocus() != edit {
                let _ = SetFocus(Some(edit));
            }
        }
        true
    }
    pub(in super::super) unsafe fn commit_edit(&self, h: &Host, hw: usize, cancel: bool) {
        if !self.shown.get()
            || self.startup.edit.get().is_none_or(|e| e.0 as usize != hw)
            || self.startup.busy()
        {
            return;
        }
        if cancel {
            self.forget_quick(h);
            self.hide(true);
        } else if h.ready.get() {
            self.on_ready(h);
        }
    }
    pub(in super::super) unsafe fn free_edit(&self) {
        self.startup.dispose();
        self.startup.seed.take();
    }
    unsafe fn keep_ms(&self) -> u32 {
        let mut power = SYSTEM_POWER_STATUS::default();
        let ac = GetSystemPowerStatus(&mut power).is_ok() && power.ACLineStatus == 1;
        let mut mem = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as _,
            ..Default::default()
        };
        let free = if GlobalMemoryStatusEx(&mut mem).is_ok() {
            mem.ullAvailPhys >> 20
        } else {
            0
        };
        retention_ms(
            free,
            ac,
            power.SystemStatusFlag == 1,
            self.health.borrow().reuse_tier(),
        )
    }
    pub(in super::super) unsafe fn preheat(&self, h: &Host) {
        if !self.registered.get()
            || self.shown.get()
            || h.launching.get()
            || h.ready.get()
            || h.controller().is_some()
            || self.keep_ms() <= crate::launch_health::TICK_MS
            || self.capturing()
        {
            return;
        }
        h.create_web(); // Hidden, no show message and no search.
        self.park(h);
    }
    pub(super) unsafe fn park(&self, h: &Host) {
        if self.shown.get() {
            return;
        }
        self.startup.hidden_since.set(Some(Instant::now()));
        self.release_if_idle(h);
    }
    pub(in super::super) unsafe fn release_if_idle(&self, h: &Host) {
        if self.shown.get() {
            return;
        }
        let Some(since) = self.startup.hidden_since.get() else {
            return;
        };
        if let Some(ms) = next_release(since.elapsed(), self.keep_ms()) {
            if SetTimer(Some(h.hwnd), RELEASE, ms, None) != 0 {
                return;
            }
        }
        self.startup.hidden_since.take();
        h.dismiss();
    }
}
