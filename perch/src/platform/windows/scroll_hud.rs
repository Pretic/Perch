//! Minimal native, non-activating controls. All painting is confined to the
//! toolbar, status line and side thumbnail, never the document itself.
use super::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum End {
    Edit,
    Save,
    Cancel,
    Copy,
    Idle,
}

const TOOLS: [(End, &str, &str); 4] = [
    (End::Edit, "pen", "编辑长图"),
    (End::Save, "save", "保存为 PNG"),
    (End::Cancel, "cancel", "取消长图"),
    (End::Copy, "copy", "完成并复制"),
];

pub(super) struct Hud {
    pub hint: Option<HWND>,
    hover: Option<usize>,
    pub pressed: Option<usize>,
    pub layout: scroll_layout::Layout,
    sheet: [(RECT, shot_bar::Glyph); 4],
    caption: i32,
    font: i32,
}

unsafe fn round(win: HWND, width: i32, height: i32, d: i32) {
    let r = CreateRoundRectRgn(0, 0, width + 1, height + 1, d, d);
    if !r.is_invalid() && SetWindowRgn(win, Some(r), false) == 0 {
        let _ = DeleteObject(r.into());
    }
}
unsafe fn hint_window(bar: HWND, r: RECT, instance: HINSTANCE) -> Option<HWND> {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let win = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
        CLASS,
        w!("Perch · 长图提示"),
        WS_POPUP | WS_DISABLED,
        r.left,
        r.top,
        w,
        h,
        Some(bar),
        None,
        Some(instance),
        None,
    )
    .ok()?;
    if SetLayeredWindowAttributes(win, COLORREF(0), 206, LWA_ALPHA).is_err() {
        let _ = DestroyWindow(win);
        return None;
    }
    round(win, w, h, h / 2);
    Some(win)
}

impl Hud {
    pub unsafe fn new(bar: HWND, a: RECT, work: RECT, instance: HINSTANCE) -> Result<Self> {
        let ideal = size_for(bar, 208, 48);
        let text = size_for(bar, 276, 28);
        let layout = scroll_layout::place(a, work, ideal, text);
        let r = layout.bar;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        SetWindowPos(bar, Some(HWND_TOPMOST), r.left, r.top, w, h, SWP_NOACTIVATE)?;
        round(bar, w, h, ideal.1 / 2);
        let hint = layout.hint.and_then(|loc| hint_window(bar, loc, instance));
        let caption = if hint.is_some() {
            0
        } else {
            (h - ideal.1).max(h / 3)
        };
        let t = h - caption;
        let pad = (t / 8).min(w / 24);
        let sheet = std::array::from_fn(|i| {
            let x = |j: usize| pad + (w - 2 * pad) * j as i32 / 4;
            let r = RECT {
                left: x(i),
                top: caption,
                right: x(i + 1),
                bottom: h,
            };
            let side = (ideal.1 * 10 / 21)
                .min(t * 2 / 3)
                .min(r.right - r.left)
                .max(1);
            (r, shot_bar::Glyph::new(TOOLS[i].1, side))
        });
        Ok(Self {
            hint,
            hover: None,
            pressed: None,
            layout,
            sheet,
            caption,
            font: (text.1 / 2).max(10),
        })
    }
    pub fn hit(&self, lp: LPARAM) -> Option<usize> {
        let point = POINT {
            x: lp.0 as i16 as i32,
            y: (lp.0 >> 16) as i16 as i32,
        };
        self.sheet.iter().position(|(r, _)| inside(*r, point))
    }
    pub fn released(&mut self, lp: LPARAM) -> Option<End> {
        let old = self.pressed.take()?;
        (Some(old) == self.hit(lp)).then_some(TOOLS[old].0)
    }
    pub unsafe fn hover(&mut self, bar: HWND, hit: Option<usize>) {
        if self.hover == hit {
            return;
        }
        self.hover = hit;
        if hit.is_some() {
            let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: bar,
                dwHoverTime: 0,
            });
        }
        self.invalidate(bar);
    }
    pub unsafe fn invalidate(&self, bar: HWND) {
        if let Some(hint) = self.hint {
            let _ = InvalidateRect(Some(hint), None, false);
        }
        let _ = InvalidateRect(Some(bar), None, false);
    }
    unsafe fn draw(&self, s: &Session, win: HWND, dc: HDC, r: RECT) {
        let detached = self.hint == Some(win);
        if !detached && win != s.bar {
            return;
        }
        let c = s.colors;
        let paper = if detached { 0x342b24 } else { c.paper };
        shot_bar::fill(dc, r, paper);
        if detached || self.caption > 0 {
            let note = if s.finishing.is_some() {
                "正在拼接最后一段…"
            } else if let Some(i) = self.hover {
                if s.unmerged && TOOLS[i].0 != End::Cancel {
                    "仅保留已拼接部分"
                } else {
                    TOOLS[i].2
                }
            } else {
                s.message.as_str()
            };
            let text = if !s.unmerged && self.hover.is_none() && r.right >= self.font * 17 {
                format!("{}  ·  {} px", note, s.stitch.height())
            } else {
                note.to_owned()
            };
            let top = if detached { r.bottom } else { self.caption };
            let mut title = RECT {
                left: self.font / 2,
                top: 0,
                right: r.right - self.font / 2,
                bottom: top,
            };
            let font = CreateFontW(
                -self.font.min(top * 3 / 4),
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
            SetTextColor(dc, COLORREF(if detached { 0xffffff } else { c.text }));
            DrawTextW(
                dc,
                &mut text.encode_utf16().collect::<Vec<_>>(),
                &mut title,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            SelectObject(dc, old);
            let _ = DeleteObject(font.into());
        }
        if detached {
            return;
        }
        for (i, (rect, glyph)) in self.sheet.iter().enumerate() {
            let bg = if self.hover == Some(i) {
                c.muted
            } else {
                paper
            };
            if bg != paper {
                let pad = (rect.bottom - rect.top) / 9;
                let button = RECT {
                    left: rect.left + 1,
                    top: rect.top + pad,
                    right: rect.right - 1,
                    bottom: rect.bottom - pad,
                };
                shot_bar::smooth(dc, button, bg, pad * 3, paper);
            }
            let fg = match TOOLS[i].0 {
                End::Cancel => {
                    if c.paper == 0xfefefe {
                        0x4547d5
                    } else {
                        0x858bff
                    }
                }
                End::Copy => {
                    if c.paper == 0xfefefe {
                        0x6b9c07
                    } else {
                        0xb7ec70
                    }
                }
                _ => c.text,
            };
            glyph.paint(dc, *rect, fg, bg);
        }
    }
    pub unsafe fn paint(&self, s: &Session, win: HWND, dc: HDC, r: RECT) {
        // Only the small controls get a back buffer. A large scroll doesn't
        // allocate another full-document copy for each status update.
        let buffer = CreateCompatibleDC(Some(dc));
        if !buffer.is_invalid() {
            let bmp = CreateCompatibleBitmap(dc, r.right, r.bottom);
            if !bmp.is_invalid() {
                let old = SelectObject(buffer, bmp.into());
                let ok = if old.is_invalid() {
                    false
                } else {
                    self.draw(s, win, buffer, r);
                    let ok =
                        BitBlt(dc, 0, 0, r.right, r.bottom, Some(buffer), 0, 0, SRCCOPY).is_ok();
                    SelectObject(buffer, old);
                    ok
                };
                let _ = DeleteObject(bmp.into());
                let _ = DeleteDC(buffer);
                if ok {
                    return;
                }
            } else {
                let _ = DeleteDC(buffer);
            }
        }
        self.draw(s, win, dc, r);
    }
}
