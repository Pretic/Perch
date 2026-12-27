//! Optional system composition for the transient palette. No desktop capture,
//! custom blur shader, renderer polling, or extra WebView while in the tray.
use super::*;
use crate::appearance::Theme;
use windows::Win32::{
    Graphics::{Dwm::*, Gdi::*},
    System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
    UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        Controls::MARGINS,
    },
};

unsafe fn high_contrast() -> bool {
    let mut hc = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    SystemParametersInfoW(
        SPI_GETHIGHCONTRAST,
        hc.cbSize,
        Some(std::ptr::addr_of_mut!(hc).cast()),
        Default::default(),
    )
    .is_ok()
        && hc.dwFlags.contains(HCF_HIGHCONTRASTON)
}

unsafe fn suitable() -> bool {
    if high_contrast() {
        return false;
    }
    let mut power = SYSTEM_POWER_STATUS::default();
    if GetSystemPowerStatus(&mut power).is_ok() && power.SystemStatusFlag == 1 {
        return false;
    }
    GetSystemMetrics(SM_REMOTESESSION) == 0 && DwmIsCompositionEnabled().is_ok_and(|v| v.as_bool())
}

// Win32 uses BGR COLORREF; WebView2 expects RGB channels.
fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(u32::from_le_bytes([r, g, b, 0]))
}
impl Host {
    fn native_colors(&self) -> (COLORREF, COLORREF) {
        match self.app.appearance.current() {
            Theme::Mint => (rgb(251, 253, 255), rgb(23, 110, 106)),
            Theme::Night => (rgb(16, 25, 35), rgb(229, 237, 246)),
            Theme::Neon => (rgb(243, 239, 255), rgb(48, 36, 81)),
            Theme::Auto => (
                match crate::appearance::local_phase() {
                    0 => rgb(255, 246, 235),
                    1 => rgb(235, 247, 255),
                    2 => rgb(234, 249, 241),
                    3 => rgb(255, 240, 242),
                    _ => rgb(235, 234, 251),
                },
                rgb(38, 42, 64),
            ),
            Theme::Cloud => (rgb(245, 246, 249), rgb(27, 35, 48)),
        }
    }
    pub(super) unsafe fn color_controller(&self) {
        if self.glass.get() {
            return;
        }
        if let Some(c) = self
            .controller()
            .and_then(|c| c.cast::<ICoreWebView2Controller2>().ok())
        {
            let color = if high_contrast() {
                GetSysColor(COLOR_WINDOW)
            } else {
                let (surface, _) = self.native_colors();
                surface.0
            };
            let [r, g, b, _] = color.to_le_bytes();
            let _ = c.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                A: 255,
                R: r,
                G: g,
                B: b,
            });
        }
    }
    pub(super) unsafe fn apply_chrome(&self) {
        let theme = self.app.appearance.current();
        let hc = high_contrast();
        let custom = !hc && theme != Theme::Mint;
        let (bg, text) = self.native_colors();
        for (attr, value) in [
            (
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                u32::from(!hc && theme == Theme::Night),
            ),
            (
                DWMWA_CAPTION_COLOR,
                if custom { bg.0 } else { DWMWA_COLOR_DEFAULT },
            ),
            (
                DWMWA_TEXT_COLOR,
                if custom { text.0 } else { DWMWA_COLOR_DEFAULT },
            ),
        ] {
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                attr,
                std::ptr::addr_of!(value).cast(),
                size_of::<u32>() as u32,
            );
        }
        if hc && self.glass.get() {
            self.clear_backdrop();
        }
        self.color_controller();
        let _ = InvalidateRect(Some(self.hwnd), None, false);
    }

    unsafe fn material(&self, material: DWM_SYSTEMBACKDROP_TYPE) -> bool {
        DwmSetWindowAttribute(
            self.hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            std::ptr::addr_of!(material).cast(),
            size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
        )
        .is_ok()
    }
    pub(super) unsafe fn clear_backdrop(&self) {
        if !self.glass.replace(false) {
            return;
        }
        self.color_controller();
        self.material(DWMSBT_NONE);
        let _ = DwmExtendFrameIntoClientArea(self.hwnd, &MARGINS::default());
        let _ = InvalidateRect(Some(self.hwnd), None, true);
    }
    pub(super) unsafe fn apply_backdrop(&self) -> bool {
        let enabled = self.app.settings.lock().unwrap().glass;
        // A passive folder hint may appear in many dialogs. Keep that path opaque.
        if !enabled || !self.popup || !self.desk.active() || !self.desk.shown.get() || !suitable() {
            self.clear_backdrop();
            return false;
        }
        if self.glass.get() {
            return true;
        }
        let Some(c) = self
            .controller()
            .and_then(|c| c.cast::<ICoreWebView2Controller2>().ok())
        else {
            return false;
        };
        if !self.material(DWMSBT_TRANSIENTWINDOW) {
            return false;
        }
        self.glass.set(true);
        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        if DwmExtendFrameIntoClientArea(self.hwnd, &margins).is_err()
            || c.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR::default())
                .is_err()
        {
            self.clear_backdrop();
            return false;
        }
        let _ = InvalidateRect(Some(self.hwnd), None, true);
        true
    }

    // Draw once while a cold WebView is coming up. Keep the background of
    // the extended frame black for DWM. The WebView draws the entire UI.
    pub(super) unsafe fn paint_palette(&self) {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(self.hwnd, &mut ps);
        if !dc.0.is_null() {
            let mut rect = RECT::default();
            let _ = GetClientRect(self.hwnd, &mut rect);
            if self.glass.get() {
                FillRect(dc, &rect, HBRUSH(GetStockObject(BLACK_BRUSH).0));
            } else {
                let (surface, label_color) = if high_contrast() {
                    (
                        COLORREF(GetSysColor(COLOR_WINDOW)),
                        COLORREF(GetSysColor(COLOR_WINDOWTEXT)),
                    )
                } else {
                    self.native_colors()
                };
                let brush = CreateSolidBrush(surface);
                FillRect(dc, &rect, brush);
                let _ = DeleteObject(brush.into());
                if self.popup && (!self.ready.get() || self.desk.editing()) && self.desk.active() {
                    if self.desk.editing() { rect.top=rect.bottom/2; }
                    let dpi = GetDpiForWindow(self.hwnd).max(96) as i32;
                    let font = CreateFontW(
                        -15 * dpi / 96,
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
                    let old = SelectObject(dc, font.into());
                    SetBkMode(dc, TRANSPARENT);
                    SetTextColor(dc, label_color);
                    let mut label = "Perch    正在准备搜索…"
                        .encode_utf16()
                        .collect::<Vec<_>>();
                    DrawTextW(
                        dc,
                        &mut label,
                        &mut rect,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                    SelectObject(dc, old);
                    let _ = DeleteObject(font.into());
                }
            }
        }
        let _ = EndPaint(self.hwnd, &ps);
    }
}
