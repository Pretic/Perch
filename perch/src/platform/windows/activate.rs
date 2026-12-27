//! Foreground and stacking transitions for the one reusable launcher.
//! No polling loop. Timers are armed only during an explicit hand-off.
use super::*;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetLastInputInfo, SetActiveWindow, LASTINPUTINFO,
};

fn last_input() -> Option<u32> {
    let mut v = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetLastInputInfo(&mut v).as_bool().then_some(v.dwTime) }
}

#[derive(Clone, Copy)]
pub(super) struct Lease {
    pub origin: HWND,
    pub start: std::time::Instant,
    pub attempts: usize,
    pub input: Option<u32>,
    pub release: Option<u32>,
    pub attempted_pair: bool,
}
impl Lease {
    pub fn new(origin: HWND, release: Option<u32>) -> Self {
        Self {
            origin,
            start: std::time::Instant::now(),
            attempts: 0,
            input: last_input(),
            release,
            attempted_pair: false,
        }
    }
    pub fn unchanged(&self) -> bool {
        crate::launch_health::same_input(self.input, self.release, last_input())
    }
}

impl Desk {
    pub(crate) unsafe fn raise(&self, h: &Host, yes: bool) {
        let top = GetWindowLongPtrW(h.hwnd, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as isize != 0;
        if top == yes {
            return;
        }
        let _ = SetWindowPos(
            h.hwnd,
            Some(if yes { HWND_TOPMOST } else { HWND_NOTOPMOST }),
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER,
        );
    }
    // A normal foreground request is always tried first. Raw Input does
    // not grant WM_HOTKEY's foreground entitlement. One extra, synchronous
    // handoff is allowed once on an eligible retry, while the original
    // foreground is unchanged, responsive and not in a menu or move loop.
    // Never send keystrokes, replay text or change system foreground policy.
    unsafe fn user_handoff(&self, h: &Host, lease: &mut Lease) {
        let old = lease.origin;
        if old.0.is_null()
            || old == h.hwnd
            || GetForegroundWindow() != old
            || lease.attempted_pair
            || lease.input.is_none()
            || !lease.unchanged()
            || lease.start.elapsed() >= Duration::from_millis(180)
            || self.hotkey.borrow().as_str() != "DoubleCtrl"
            || [1, 2, 0x10, 0x11, 0x12, 0x5b, 0x5c]
                .into_iter()
                .any(|k| GetAsyncKeyState(k) < 0)
        {
            return;
        }
        let tid = GetWindowThreadProcessId(old, None);
        let current = GetCurrentThreadId();
        let mut state = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if tid == 0
            || tid == current
            || IsHungAppWindow(old).as_bool()
            || GetGUIThreadInfo(tid, &mut state).is_err()
            || state.hwndActive != old
            || (state.flags.0 & !GUI_CARETBLINKING.0) != 0
            || !state.hwndCapture.0.is_null()
            || SendMessageTimeoutW(
                old,
                WM_NULL,
                WPARAM(0),
                LPARAM(0),
                SMTO_ABORTIFHUNG | SMTO_BLOCK | SMTO_ERRORONEXIT,
                25,
                None,
            )
            .0 == 0
            || GetForegroundWindow() != old
            || !lease.unchanged()
        {
            return;
        }
        // Never run a WebView/COM focus call while the queues are paired.
        // Restore the original thread relationship even on an early return.
        struct Pair<'a>(u32, u32, &'a Cell<bool>);
        impl Drop for Pair<'_> {
            fn drop(&mut self) {
                unsafe {
                    let _ = AttachThreadInput(self.0, self.1, false);
                }
                self.2.set(false);
            }
        }
        lease.attempted_pair = true;
        if AttachThreadInput(current, tid, true).as_bool() {
            self.paired.set(true);
            let _guard = Pair(current, tid, &self.paired);
            if GetForegroundWindow() == old && lease.unchanged() {
                let _ = SetForegroundWindow(h.hwnd);
            }
        }
    }
    pub(crate) unsafe fn expose(&self, h: &Host) {
        let activate = self.active();
        let quick = self.dialog.get().is_none();
        if quick {
            let _ = KillTimer(Some(h.hwnd), BLUR);
            let _ = KillTimer(Some(h.hwnd), ACTIVATE_RETRY);
            let _ = KillTimer(Some(h.hwnd), WAIT_CLICK);
            self.activation.set(Some(Lease::new(
                GetForegroundWindow(),
                self.release_tick.get(),
            )));
            // Raised only for the initial hand-off, before we can be
            // obscured by the application that still has the keyboard.
            self.raise(h, true);
        }
        // An invisible retained WebView ignores MoveFocus. Make its controller
        // visible before ShowWindow triggers WM_SETFOCUS on a warm invocation.
        h.resize();
        let _ = ShowWindow(h.hwnd, if activate { SW_SHOW } else { SW_SHOWNOACTIVATE });
        h.sync_palette();
        if activate {
            let _ = SetForegroundWindow(h.hwnd);
        }
        if quick {
            self.check_activation(h, false);
        } else if activate && GetForegroundWindow() == h.hwnd {
            h.focus_web()
        }
    }
    pub(crate) unsafe fn popup_active(&self, h: &Host, active: bool) {
        if !self.shown.get() || h.dialog.get() {
            return;
        }
        if self.capture_loan.get().active() {
            return;
        }
        if !active {
            if self.dialog.get().is_none() && !self.sticky.get() && !self.paired.get() {
                self.raise(h, false);
            }
            let _ = SetTimer(Some(h.hwnd), BLUR, 90, None);
        } else {
            let _ = KillTimer(Some(h.hwnd), BLUR);
            let _ = KillTimer(Some(h.hwnd), WAIT_CLICK);
            if self.dialog.get().is_none() {
                // WM_ACTIVATE arrives before native default focus handling.
                // Recheck after the child HWND and compositor have caught up.
                let _ = SetTimer(Some(h.hwnd), FOCUS_QUERY, 28, None);
            }
        }
    }
    pub(crate) unsafe fn focus_query(&self, h: &Host, first: bool) {
        if !h.popup
            || !self.shown.get()
            || h.dialog.get()
            || self.paired.get()
            || self.dialog.get().is_some()
            || !IsWindowVisible(h.hwnd).as_bool()
            || GetForegroundWindow() != h.hwnd
        {
            return;
        }
        self.raise(h, self.sticky.get());
        self.activation.take();
        let _ = KillTimer(Some(h.hwnd), ACTIVATE_RETRY);
        let _ = KillTimer(Some(h.hwnd), WAIT_CLICK);
        if self.focus_edit(h) || !h.ready.get() || self.capture_loan.get().active() {
            return;
        }
        let existing = GetFocus();
        if first || !IsChild(h.hwnd, existing).as_bool() {
            if existing != h.hwnd && !IsChild(h.hwnd, existing).as_bool() {
                let _ = SetActiveWindow(h.hwnd);
                let _ = SetFocus(Some(h.hwnd));
            }
            if GetForegroundWindow() == h.hwnd {
                h.focus_web()
            }
        }
        if GetForegroundWindow() != h.hwnd {
            return;
        }
        let frame_id = self.health.borrow().frame();
        if frame_id == 0 {
            return;
        }
        h.send_event(json!({"event":"focusQuery","force":first,"frameId":frame_id}));
        let next = self.health.borrow_mut().next_check();
        if let Some(ms) = next {
            let _ = SetTimer(Some(h.hwnd), FOCUS_QUERY, ms, None);
        }
    }
    pub(crate) unsafe fn retry_activation(&self, h: &Host) {
        self.check_activation(h, true);
    }
    unsafe fn check_activation(&self, h: &Host, retry: bool) {
        use assistant::Activation::*;
        if self.capture_loan.get().active() {
            return;
        }
        if !h.popup || !self.shown.get() || h.dialog.get() || self.dialog.get().is_some() {
            return;
        }
        let _ = KillTimer(Some(h.hwnd), ACTIVATE_RETRY);
        let Some(mut lease) = self.activation.get() else {
            // KillTimer cannot remove a message already queued. A late retry
            // cannot dismiss another visit or a palette returning from capture.
            // BLUR handles actual deactivation separately.
            return;
        };
        let outcome = |lease: Lease| {
            assistant::activation(
                lease.origin.0 as isize,
                h.hwnd.0 as isize,
                GetForegroundWindow().0 as isize,
                lease.attempts,
                lease.start.elapsed().as_millis(),
            )
        };
        let mut result = outcome(lease);
        if retry
            && matches!(result, Retry(_) | WaitForClick)
            && lease.attempts <= 3
            && lease.start.elapsed() < Duration::from_millis(700)
        {
            if lease.unchanged() {
                let accepted = SetForegroundWindow(h.hwnd).as_bool();
                if !accepted && GetForegroundWindow() == lease.origin {
                    self.user_handoff(h, &mut lease);
                }
                result = outcome(lease);
            } else {
                // The user resumed work in the original application before
                // Windows transferred focus. Leave their keyboard there.
                result = WaitForClick
            }
        }
        match result {
            Focus => {
                self.activation.take();
                self.focus_query(h, true)
            }
            Retry(ms) => {
                lease.attempts += 1;
                self.activation.set(Some(lease));
                let _ = SetTimer(Some(h.hwnd), ACTIVATE_RETRY, ms, None);
            }
            WaitForClick => {
                let waiting = lease.attempts == 4;
                lease.attempts = 4;
                self.activation.set(Some(lease));
                self.raise(h, false);
                if !waiting {
                    let _ = SetTimer(Some(h.hwnd), WAIT_CLICK, 3000, None);
                }
                let id = self.health.borrow().frame();
                if h.ready.get() && id != 0 && !waiting {
                    h.send_event(json!({"event":"activationFailed","frameId":id}));
                }
            }
            Cancel => self.hide(false),
        }
    }
    pub(crate) unsafe fn click_timeout(&self, h: &Host) {
        if self.shown.get()
            && self.activation.get().is_some_and(|l| l.attempts == 4)
            && !h.dialog.get()
            && !self.sticky.get()
            && GetForegroundWindow() != h.hwnd
        {
            self.hide(false)
        }
    }
    pub(crate) unsafe fn activating(&self, h: &Host, fg: HWND) -> bool {
        if self.capture_loan.get().active() || h.dialog.get() {
            return true;
        }
        if fg == h.hwnd {
            self.activation.take();
            let _ = KillTimer(Some(h.hwnd), ACTIVATE_RETRY);
            return true;
        }
        if self.sticky.get() && self.dialog.get().is_none() {
            return true;
        }
        self.activation.get().is_some_and(|lease| {
            (fg == lease.origin || fg.0.is_null())
                && (lease.attempts == 4 || lease.start.elapsed() < Duration::from_millis(700))
        })
    }
    pub(crate) unsafe fn hold_for_capture(&self, owner: HWND) {
        let Some(h) = popup() else { return };
        let loan = crate::shot_focus::Loan::begin(
            owner.0 as usize,
            self.shown.get() && IsWindowVisible(h.hwnd).as_bool() && !h.dialog.get(),
            GetForegroundWindow() == h.hwnd,
            self.sticky.get(),
            self.dialog.get().is_some(),
        );
        if !loan.active() {
            return;
        }
        self.capture_loan.set(loan);
        self.activation.take();
        self.taps.borrow_mut().reset();
        self.escapes.borrow_mut().reset();
        for id in [ACTIVATE_RETRY, BLUR, FOCUS_QUERY, WAIT_CLICK] {
            let _ = KillTimer(Some(h.hwnd), id);
        }
    }
    pub(crate) unsafe fn finish_capture(&self, owner: HWND, restore: bool) {
        use crate::shot_focus::Return;
        let Some(h) = popup() else { return };
        let fg = GetForegroundWindow();
        let local = fg.0.is_null() || fg == self.main || fg == owner || fg == h.hwnd;
        let mut loan = self.capture_loan.get();
        let action = loan.finish(owner.0 as usize, restore, local);
        self.capture_loan.set(loan);
        if action == Return::Ignore || !self.shown.get() || h.dialog.get() {
            return;
        }
        if action == Return::Focus && fg != h.hwnd {
            let _ = SetForegroundWindow(h.hwnd);
        }
        // Re-use the existing WebView, query, selected row and P state.
        // Never send a fresh show event or steal focus from another app.
        self.after_picker(&h);
    }
    pub(crate) unsafe fn before_picker(&self, h: &Host) {
        self.activation.take();
        for id in [ACTIVATE_RETRY, BLUR, FOCUS_QUERY, WAIT_CLICK] {
            let _ = KillTimer(Some(h.hwnd), id);
        }
        self.raise(h, false);
        self.taps.borrow_mut().reset();
        self.escapes.borrow_mut().reset();
    }
    pub(crate) unsafe fn after_picker(&self, h: &Host) {
        if !self.shown.get() {
            return;
        }
        self.raise(h, self.sticky.get());
        self.arm_frame(h);
        if GetForegroundWindow() == h.hwnd {
            h.focus_web();
            self.focus_query(h, false);
        } else {
            let _ = SetTimer(Some(h.hwnd), BLUR, 150, None);
        }
    }
    pub(crate) unsafe fn native_escape(&self, h: &Host, time: u32, down: bool) {
        if !self.shown.get() || h.dialog.get() || self.dialog.get().is_some() {
            return;
        }
        let fg = GetForegroundWindow();
        // Only the unactivated window or a host without a focused WebView
        // child needs this fallback. The page owns IME and normal Esc.
        if fg == h.hwnd {
            if h.ready.get() && IsChild(h.hwnd, GetFocus()).as_bool() {
                return;
            }
        } else if self.activation.get().is_none_or(|lease| lease.origin != fg) {
            return;
        }
        let close = self.escapes.borrow_mut().press(time, down);
        if close {
            self.forget_quick(h);
            self.hide(true);
        }
    }
}
