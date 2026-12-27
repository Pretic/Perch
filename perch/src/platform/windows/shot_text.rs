//! A temporary native EDIT child supplies caret, selection, paste and IME.
//! Only glyph coverage reaches the selected pixels. Never capture the child.
use super::*;
use windows::Win32::Foundation::SIZE;
use windows::Win32::UI::{
    Controls::{EM_SETLIMITTEXT, EM_SETMARGINS},
    Input::KeyboardAndMouse::{GetKeyState, SetFocus, VK_SHIFT},
    Shell::{DefSubclassProc, SetWindowSubclass},
};
pub(super) const ACCEPT: u32 = WM_APP + 120;
pub(super) const ABANDON: u32 = WM_APP + 121;
pub(super) const RESIZE: u32 = WM_APP + 122;
thread_local! {static COMPOSING:Cell<bool>=const{Cell::new(false)};}
unsafe extern "system" fn input(
    win: HWND,
    m: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    owner: usize,
) -> LRESULT {
    match m {
        WM_IME_STARTCOMPOSITION => COMPOSING.set(true),
        WM_IME_ENDCOMPOSITION => COMPOSING.set(false),
        // TranslateMessage may already have posted this character before we
        // handle WM_KEYDOWN. Do not append a blank line on confirmation.
        WM_CHAR
            if !COMPOSING.get()
                && (w.0 == 27 || (w.0 == 13 && GetKeyState(VK_SHIFT.0.into()) >= 0)) =>
        {
            return LRESULT(0);
        }
        WM_KEYDOWN
            if !COMPOSING.get()
                && (w.0 == 27 || (w.0 == 13 && GetKeyState(VK_SHIFT.0.into()) >= 0)) =>
        {
            let _ = PostMessageW(
                Some(HWND(owner as _)),
                if w.0 == 13 { ACCEPT } else { ABANDON },
                WPARAM(win.0 as usize),
                LPARAM(0),
            );
            return LRESULT(0);
        }
        _ => {}
    }
    DefSubclassProc(win, m, w, l)
}
pub(super) struct Text {
    pub hwnd: HWND,
    image: RECT,
    origin: (i32, i32),
    font: HFONT,
    em: i32,
    extent: (i32, i32),
}
impl Drop for Text {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(Some(self.hwnd)).as_bool() {
                let _ = DestroyWindow(self.hwnd);
            }
            if !self.font.is_invalid() {
                let _ = DeleteObject(self.font.into());
            }
        }
    }
}
impl Text {
    pub unsafe fn open(parent: HWND, image: RECT, x: i32, y: i32, em: i32) -> Result<Self> {
        let edit = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            w!(""),
            WS_CHILD
                | WS_BORDER
                | WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL | ES_AUTOHSCROLL) as u32),
            x,
            y,
            1,
            1,
            Some(parent),
            None,
            None,
            None,
        )?;
        COMPOSING.set(false);
        let mut s = Self {
            hwnd: edit,
            image,
            origin: (x, y),
            font: HFONT::default(),
            em: 0,
            extent: (0, 0),
        };
        ensure!(
            SetWindowSubclass(edit, Some(input), 1, parent.0 as usize).as_bool(),
            "无法打开输入框"
        );
        SendMessageW(edit, EM_SETLIMITTEXT, Some(WPARAM(1024)), None);
        s.style(em)?;
        let _ = ShowWindow(edit, SW_SHOW);
        let _ = SetFocus(Some(edit));
        Ok(s)
    }
    pub unsafe fn style(&mut self, em: i32) -> Result<()> {
        if em != self.em {
            let f = CreateFontW(
                -em,
                0,
                0,
                0,
                600,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                0,
                w!("Microsoft YaHei UI"),
            );
            ensure!(!f.is_invalid(), "无法创建标注字体");
            SendMessageW(
                self.hwnd,
                WM_SETFONT,
                Some(WPARAM(f.0 as usize)),
                Some(LPARAM(1)),
            );
            SendMessageW(
                self.hwnd,
                EM_SETMARGINS,
                Some(WPARAM(3)),
                Some(LPARAM(2 | (2 << 16))),
            );
            if !self.font.is_invalid() {
                let _ = DeleteObject(self.font.into());
            }
            self.font = f;
            self.em = em;
        }
        self.resize();
        let _ = InvalidateRect(Some(self.hwnd), None, true);
        Ok(())
    }
    unsafe fn content(&self) -> Vec<u16> {
        let mut text = vec![0u16; 1025];
        let n = GetWindowTextW(self.hwnd, &mut text);
        text.truncate(n.max(0) as usize);
        text
    }
    pub unsafe fn resize(&mut self) {
        let dc = GetDC(Some(self.hwnd));
        if dc.is_invalid() {
            return;
        }
        let old = SelectObject(dc, self.font.into());
        let text = self.content();
        let mut max_w = self.em;
        let mut height = 0;
        for line in text.split(|&c| c == 10) {
            let mut size = SIZE::default();
            let line = line.strip_suffix(&[13]).unwrap_or(line);
            let _ =
                GetTextExtentPoint32W(dc, if line.is_empty() { &[0x20] } else { line }, &mut size);
            max_w = max_w.max(size.cx);
            height += size.cy.max(self.em);
        }
        SelectObject(dc, old);
        ReleaseDC(Some(self.hwnd), dc);
        let a = self.image;
        let w = (max_w + self.em / 2 + 10).min(a.right - a.left);
        let h = (height + 6).min(a.bottom - a.top);
        let left = (self.origin.0 - 3).clamp(a.left, a.right - w);
        let top = (self.origin.1 - 1).clamp(a.top, a.bottom - h);
        self.extent = (max_w, height);
        let mut rect = RECT::default();
        if GetWindowRect(self.hwnd, &mut rect).is_ok()
            && rect.right - rect.left == w
            && rect.bottom - rect.top == h
        {
            return;
        }
        let _ = SetWindowPos(
            self.hwnd,
            None,
            left,
            top,
            w,
            h,
            SWP_NOACTIVATE | SWP_NOZORDER,
        );
    }
    pub unsafe fn commit(
        &mut self,
        ink: &mut ink::Ink,
        pixels: &mut [u8],
        color: u32,
    ) -> Result<()> {
        let mut text = self.content();
        if text.is_empty() {
            return Ok(());
        }
        self.resize();
        let (w, h) = self.extent;
        ensure!(
            w + 6 <= self.image.right - self.image.left
                && h + 2 <= self.image.bottom - self.image.top,
            "文字超出选区，请换行、缩小字号或减少文字"
        );
        let mut r = RECT::default();
        GetWindowRect(self.hwnd, &mut r)?;
        let mut pt = POINT {
            x: r.left,
            y: r.top,
        };
        ensure!(
            ScreenToClient(GetParent(self.hwnd)?, &mut pt).as_bool(),
            "无法定位文字"
        );
        let w = (w + 4).min(self.image.right - pt.x - 3);
        let result = coverage(self.font, w, h, &mut text, DT_LEFT | DT_TOP | DT_EXPANDTABS);
        ink.label(
            pixels,
            (pt.x + 3 - self.image.left, pt.y + 1 - self.image.top),
            color,
            w as usize,
            &result?,
        );
        Ok(())
    }
}

// Shape each number once on pointer down. Dragging reuses its small coverage
// mask and never reads the screen or creates another font.
pub(super) unsafe fn number(step: usize, side: i32) -> Result<Vec<u8>> {
    let mut digits: Vec<_> = step.to_string().encode_utf16().collect();
    let em = (side
        * match digits.len() {
            1 => 58,
            2 => 49,
            3 => 40,
            n => 124 / n as i32,
        }
        + 50)
        / 100;
    ensure!(side >= 16 && em >= 7, "请使用较大的编号字号或扩大选区");
    let font = CreateFontW(
        -em,
        0,
        0,
        0,
        700,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        ANTIALIASED_QUALITY,
        0,
        w!("Arial"),
    );
    ensure!(!font.is_invalid(), "编号字体不可用");
    let mask = coverage(
        font,
        side,
        side,
        &mut digits,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
    let _ = DeleteObject(font.into());
    let mask = mask?;
    ensure!(mask.iter().any(|&v| v != 0), "无法生成编号");
    Ok(mask)
}
unsafe fn coverage(
    font: HFONT,
    w: i32,
    h: i32,
    text: &mut [u16],
    flags: DRAW_TEXT_FORMAT,
) -> Result<Vec<u8>> {
    let count = w as usize * h as usize;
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
    let mut bits = std::ptr::null_mut();
    let bmp = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
    let dc = CreateCompatibleDC(None);
    let result = (|| -> Result<Vec<u8>> {
        ensure!(!dc.is_invalid() && !bits.is_null(), "无法生成文字");
        ensure!(!SelectObject(dc, bmp.into()).is_invalid(), "无法创建画布");
        ensure!(!SelectObject(dc, font.into()).is_invalid(), "字体不可用");
        std::ptr::write_bytes(bits.cast::<u8>(), 0, count * 4);
        let mut bounds = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        let _ = SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, COLORREF(0xffffff));
        let drawn = DrawTextW(dc, text, &mut bounds, flags | DT_NOPREFIX);
        ensure!(GdiFlush().as_bool() && drawn > 0, "未能绘制文字，请重试");
        Ok(std::slice::from_raw_parts(bits.cast::<u8>(), count * 4)
            .chunks_exact(4)
            .map(|p| p[1])
            .collect())
    })();
    if !dc.is_invalid() {
        let _ = DeleteDC(dc);
    }
    let _ = DeleteObject(bmp.into());
    result
}
