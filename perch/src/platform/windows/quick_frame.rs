//! A live controller and the boot-time JS ready event do not guarantee a
//! painted frame when reusing the same HWND. Never wait on a search worker.
use super::*;
use frame_watch::Action as Timeout;
use std::time::Instant;
use windows::Win32::Graphics::Gdi::InvalidateRect;

impl Host {
    pub(super) unsafe fn sync_palette(&self) {
        // Windows may recreate or defer the controller's child surface between
        // SetIsVisible(true) on a hidden parent and actually showing that parent.
        if !self.desk.shown.get()
            || !IsWindowVisible(self.hwnd).as_bool()
            || IsIconic(self.hwnd).as_bool()
        {
            return;
        }
        self.visible.set(None);
        self.resize();
        if let Some(c) = self.controller() {
            let _ = c.NotifyParentWindowPositionChanged();
        }
        let _ = InvalidateRect(Some(self.hwnd), None, false);
    }
}

impl Desk {
    pub(in super::super) unsafe fn arm_frame(&self, h: &Host) {
        let _ = KillTimer(Some(h.hwnd), FRAME_WATCH);
        if self.shown.get() {
            if let Some(ms) = self.frame.borrow().wait(Instant::now()) {
                let _ = SetTimer(Some(h.hwnd), FRAME_WATCH, ms, None);
            }
        }
    }

    pub(in super::super) unsafe fn restart_popup(&self, h: &Host) -> bool {
        if !h.popup
            || !self.shown.get()
            || h.dialog.get()
            || IsIconic(h.hwnd).as_bool()
            || !IsWindowVisible(h.hwnd).as_bool()
            || !self.frame.borrow_mut().restart_once(Instant::now())
        {
            return false;
        }
        h.drop_controller(false);
        if self.shown.get() {
            self.arm_frame(h);
            let _ = InvalidateRect(Some(h.hwnd), None, false);
            h.create_web();
        }
        true
    }

    pub(in super::super) unsafe fn check_frame(&self, h: &Host) {
        let _ = KillTimer(Some(h.hwnd), FRAME_WATCH);
        if !self.shown.get() {
            return;
        }
        // A Windows modal loop may still dispatch a timer for its owner.
        // Do not reset a picker, remove a selection or unminimize a window.
        if h.dialog.get() || IsIconic(h.hwnd).as_bool() || !IsWindowVisible(h.hwnd).as_bool() {
            return;
        }
        let next = self.frame.borrow_mut().tick(Instant::now());
        match next {
            Timeout::None => return,
            Timeout::Wait(ms) => {
                let _ = SetTimer(Some(h.hwnd), FRAME_WATCH, ms, None);
                return;
            }
            Timeout::Stalled => {
                // Only replace a controller that has not even bootstrapped
                // its page. Once JS is live, a late animation frame is not
                // permission to discard input, selections or active jobs.
                if !h.ready.get() && !self.restart_popup(h) {
                    fail(h.generation.get(), "快捷搜索启动超时。");
                }
                return;
            }
            Timeout::Solid(id) => {
                h.clear_backdrop();
                h.sync_palette();
                h.send_event(json!({"event":"backdrop","frameId":id,"glass":false}));
            }
            Timeout::Probe(id) | Timeout::Nudge(id) => {
                h.clear_backdrop();
                let already_failed = h.visible.get().is_none();
                h.sync_palette();
                // Only a repeated native failure with no focused child
                // qualifies for replacement. A slow JS reply alone never does.
                if matches!(next, Timeout::Nudge(_))
                    && already_failed
                    && h.visible.get().is_none()
                    && !IsChild(h.hwnd, GetFocus()).as_bool()
                    && self.restart_popup(h)
                {
                    return;
                }
                if self.shown.get() && h.ready.get() {
                    h.send_event(json!({"event":"frameProbe","frameId":id}));
                }
            }
        }
        self.arm_frame(h);
    }

    pub(super) unsafe fn painted(&self, h: &Host, id: u64, glass: bool) {
        if !h.ready.get()
            || !self.shown.get()
            || !IsWindowVisible(h.hwnd).as_bool()
            || IsIconic(h.hwnd).as_bool()
        {
            return;
        }
        let confirmed = self.frame.borrow_mut().acknowledge(id, glass);
        let Some(allow_glass) = confirmed else { return };
        self.startup.seed.take();
        let _ = KillTimer(Some(h.hwnd), FRAME_WATCH);
        // The page has already painted its opaque UI with nonzero bounds.
        // Slow frames and recovery stay opaque for the rest of this invocation.
        if allow_glass && h.visible.get() == Some(true) && h.apply_backdrop() {
            let msg = json!({"event":"backdrop","frameId":id,"glass":true});
            if !h.try_send(h.generation.get(), &msg.to_string()) {
                h.clear_backdrop();
            } else if self.frame.borrow_mut().glass(id, Instant::now()) {
                // DWM changed the presentation surface. Ask for one more
                // frame, then fall back to solid if rendering stopped.
                self.arm_frame(h);
                h.send_event(json!({"event":"frameProbe","frameId":id}));
            }
        }
        if let Some((start, cold)) = self.launching_since.take() {
            self.last_ready.set(Some((
                start.elapsed().as_millis() as u64,
                cold,
                GetForegroundWindow() == h.hwnd,
            )));
            self.report_shortcut();
        }
    }
}
