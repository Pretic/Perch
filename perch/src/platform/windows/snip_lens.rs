//! Cursor-only local sampler. The 21 x 13 source bitmap never leaves this
//! window. Only an explicit Ctrl+C publishes its center pixel as text.
use super::*;
use perch_capture::selection::{hex_rgb, Lens, Rect, SAMPLE_H, SAMPLE_W};

pub(super) struct Sampler {
    bitmap: Surface,
    excluded: bool,
    last: Cell<Option<(POINT, u32, Rect)>>,
    copied: Cell<Option<bool>>,
}

impl Sampler {
    pub(super) unsafe fn new(excluded: bool) -> Option<Rc<Self>> {
        let mut bitmap = Surface {
            screen: GetDC(None),
            ..Default::default()
        };
        if bitmap.screen.is_invalid() {
            return None;
        }
        bitmap.dc = CreateCompatibleDC(Some(bitmap.screen));
        if bitmap.dc.is_invalid() {
            return None;
        }
        bitmap.bitmap = CreateCompatibleBitmap(bitmap.screen, SAMPLE_W, SAMPLE_H);
        if bitmap.bitmap.is_invalid() {
            return None;
        }
        bitmap.old = SelectObject(bitmap.dc, bitmap.bitmap.into());
        if bitmap.old.is_invalid() {
            return None;
        }
        Some(Rc::new(Self {
            bitmap,
            excluded,
            last: Cell::new(None),
            copied: Cell::new(None),
        }))
    }

    pub(super) unsafe fn sample(&self, d: &Drag) {
        if self.last.get().is_some_and(|(p, _, _)| p == d.end) {
            return;
        }
        self.last.set(None);
        self.copied.set(None);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(MonitorFromPoint(d.end, MONITOR_DEFAULTTONULL), &mut info).as_bool() {
            return;
        }
        let m = info.rcMonitor;
        // A topology change can be visible before WM_DISPLAYCHANGE reaches
        // this window. Never index the old mask with a new monitor's bounds.
        if m.left < d.bounds.left
            || m.top < d.bounds.top
            || m.right > d.bounds.right
            || m.bottom > d.bounds.bottom
        {
            return;
        }
        let (x, y) = (d.end.x - SAMPLE_W / 2, d.end.y - SAMPLE_H / 2);
        let (l, t) = (x.max(m.left), y.max(m.top));
        let (r, b) = ((x + SAMPLE_W).min(m.right), (y + SAMPLE_H).min(m.bottom));
        let dc = self.bitmap.dc;
        let rop = if self.excluded {
            SRCCOPY | CAPTUREBLT
        } else {
            SRCCOPY
        };
        if !PatBlt(dc, 0, 0, SAMPLE_W, SAMPLE_H, BLACKNESS).as_bool()
            || BitBlt(
                dc,
                l - x,
                t - y,
                r - l,
                b - t,
                Some(self.bitmap.screen),
                l,
                t,
                rop,
            )
            .is_err()
        {
            return;
        }
        let c = GetPixel(dc, SAMPLE_W / 2, SAMPLE_H / 2).0;
        if c == u32::MAX {
            return;
        }
        let (ox, oy) = (d.bounds.left, d.bounds.top);
        self.last.set(Some((
            d.end,
            c,
            Rect(m.left - ox, m.top - oy, m.right - ox, m.bottom - oy),
        )));
    }

    pub(super) unsafe fn copy(&self, d: &Drag) {
        self.sample(d);
        if let Some((_, color, _)) = self.last.get() {
            self.copied
                .set(Some(copy_text(d.overlay, &hex_rgb(color)).is_ok()));
        }
    }

    pub(super) fn geometry(&self, d: &Drag, hole: Rect) -> Option<Lens> {
        let (point, _, monitor) = self.last.get()?;
        Lens::place(
            monitor,
            // Until mouse-down a proposal may cover the entire display.
            // Allow the lens over it so the color, cursor and click hint
            // remain visible. Real drags still keep the HUD outside.
            if d.from.is_none() {
                Rect::default()
            } else {
                hole
            },
            (point.x - d.bounds.left, point.y - d.bounds.top),
            d.dpi,
        )
    }

    pub(super) unsafe fn paint(&self, d: &Drag, dc: HDC, lens: Lens, hole: Rect) {
        let Some((point, color, _)) = self.last.get() else {
            return;
        };
        let Lens {
            bounds: Rect(l, t, r, b),
            pad,
            cell,
            line,
        } = lens;
        let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
        let fill = |left, top, right, bottom, c| {
            SetDCBrushColor(dc, COLORREF(c));
            FillRect(
                dc,
                &RECT {
                    left,
                    top,
                    right,
                    bottom,
                },
                brush,
            );
        };
        let dark = 0x272421;
        fill(l, t, r, b, dark);
        let (x, y, w, h) = (l + pad, t + pad, SAMPLE_W * cell, SAMPLE_H * cell);
        let old_mode = SetStretchBltMode(dc, COLORONCOLOR);
        let _ = StretchBlt(
            dc,
            x,
            y,
            w,
            h,
            Some(self.bitmap.dc),
            0,
            0,
            SAMPLE_W,
            SAMPLE_H,
            SRCCOPY,
        );
        if old_mode != 0 {
            SetStretchBltMode(dc, STRETCH_BLT_MODE(old_mode));
        }
        let (cx, cy) = (x + w / 2, y + h / 2);
        // Four independent arms leave the sample's actual color visible.
        for (i, ink) in [(2, dark), (1, GREEN)] {
            let gap = cell / 2 + 1;
            fill(x, cy - i, cx - gap, cy + i, ink);
            fill(cx + gap, cy - i, x + w, cy + i, ink);
            fill(cx - i, y, cx + i, cy - gap, ink);
            fill(cx - i, cy + gap, cx + i, y + h, ink);
        }
        let k = cell / 2;
        SetDCBrushColor(dc, COLORREF(TRIM));
        FrameRect(
            dc,
            &RECT {
                left: cx - k - 1,
                top: cy - k - 1,
                right: cx - k + cell + 1,
                bottom: cy - k + cell + 1,
            },
            brush,
        );
        let font = CreateFontW(
            -(((d.dpi * 12 + 48) / 96) as i32),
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
            ANTIALIASED_QUALITY,
            0,
            w!("Microsoft YaHei UI"),
        );
        let old = SelectObject(dc, font.into());
        SetBkMode(dc, TRANSPARENT);
        let text = |s: String, left, top, right, c| {
            SetTextColor(dc, COLORREF(c));
            DrawTextW(
                dc,
                &mut s.encode_utf16().collect::<Vec<_>>(),
                &mut RECT {
                    left,
                    top,
                    right,
                    bottom: top + line,
                },
                DT_SINGLELINE | DT_CENTER | DT_VCENTER | DT_NOPREFIX,
            );
        };
        let y = y + h + pad;
        text(
            format!("X {}    Y {}", point.x, point.y),
            x,
            y,
            x + w,
            0xe7e1dc,
        );
        let swatch = line * 2 / 3;
        let sx = x + pad;
        let sy = y + line + (line - swatch) / 2;
        fill(sx - 1, sy - 1, sx + swatch + 1, sy + swatch + 1, TRIM);
        fill(sx, sy, sx + swatch, sy + swatch, color);
        text(
            hex_rgb(color),
            sx + swatch + pad,
            y + line,
            x + w / 2 + pad * 2,
            TRIM,
        );
        text(
            match self.copied.get() {
                Some(true) => "已复制",
                Some(false) => "请重试",
                None => "Ctrl+C 复制",
            }
            .into(),
            x + w / 2 + pad * 2,
            y + line,
            x + w,
            GREEN,
        );
        let hint = if d.from.is_none() && hole.valid() {
            "单击选取 · 滚轮切换".into()
        } else if d.from.is_some() {
            format!("{} × {} px", hole.2 - hole.0, hole.3 - hole.1)
        } else {
            "拖动框选 · Esc 取消".into()
        };
        text(hint, x, y + line * 2, x + w, 0xdbd3cb);
        if !old.is_invalid() {
            SelectObject(dc, old);
        }
        if !font.is_invalid() {
            let _ = DeleteObject(font.into());
        }
    }
}
