//! Single translucent mask above the desktop with an optional cursor lens.
//! GDI's global opacity also fades the border, so use per-pixel alpha where
//! possible and only paint solid, non-overlapping regions in the fallback.
use super::*;
use perch_capture::selection::{bgra, Frame, Ink, Rect};
use std::mem::MaybeUninit;

pub(super) const OPACITY: u8 = 94;
const KEY: u32 = 0xff00ff;

pub(super) fn shade(_accent: u32) -> u32 {
    0x121212
}

fn native(Rect(left, top, right, bottom): Rect) -> RECT {
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

pub(super) unsafe fn dpi_at(pt: POINT) -> u32 {
    let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    let (mut x, mut y) = (0, 0);
    if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y).is_err() {
        x = GetDpiForSystem();
    }
    x.clamp(96, 480)
}
impl Drag {
    fn frame(&self) -> Frame {
        let (x, y) = (self.bounds.left, self.bounds.top);
        let rect = self
            .rect()
            .map(|r| Rect(r.left - x, r.top - y, r.right - x, r.bottom - y));
        let mut frame = Frame::new(
            self.bounds.right - x,
            self.bounds.bottom - y,
            rect,
            (self.end.x - x, self.end.y - y),
            self.dpi,
        );
        if let Some(lens) = self
            .lens
            .as_ref()
            .and_then(|s| s.geometry(self, frame.hole))
        {
            frame.badge = Some(lens.bounds);
        }
        frame
    }
    fn color(&self, ink: Ink) -> u32 {
        match ink {
            Ink::Shade => shade(self.accent),
            Ink::Clear => KEY,
            Ink::Trim => TRIM,
            Ink::Accent => GREEN,
            Ink::Badge => self.accent,
        }
    }
    unsafe fn caption(&self, frame: Frame, dc: HDC) {
        let Some(r) = frame.badge else { return };
        if let Some(lens) = &self.lens {
            if let Some(position) = lens
                .geometry(self, frame.hole)
                .filter(|pos| pos.bounds == r)
            {
                lens.paint(self, dc, position, frame.hole);
                return;
            }
        }
        let p = frame.hole;
        let msg = if p.valid() {
            format!("{} × {} px", p.2 - p.0, p.3 - p.1)
        } else {
            "拖动框选区域  ·  Esc 取消".to_owned()
        };
        let mut text = msg.encode_utf16().collect::<Vec<_>>();
        let font = CreateFontW(
            -(((self.dpi * 13 + 48) / 96) as i32),
            0,
            0,
            0,
            550,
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
        SetTextColor(dc, COLORREF(self.contrast));
        DrawTextW(
            dc,
            &mut text,
            &mut native(r),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        if !old.is_invalid() {
            SelectObject(dc, old);
        }
        if !font.is_invalid() {
            let _ = DeleteObject(font.into());
        }
    }
    pub(super) unsafe fn fallback(&self) -> Result<()> {
        SetLayeredWindowAttributes(self.overlay, COLORREF(KEY), 133, LWA_ALPHA | LWA_COLORKEY)?;
        Ok(())
    }
    pub(super) unsafe fn fallback_invalidate(&self) {
        // No second full-desktop bitmap on oversized desktops. Let Windows
        // combine the damaged bands and clip WM_PAINT to the resulting region.
        // Use the last *painted* frame if several movements are coalesced.
        let frame = self.frame();
        frame.draw(self.fallback_frame.get(), |r, _| {
            let _ = InvalidateRect(Some(self.overlay), Some(&native(r)), false);
        });
    }
    pub(super) unsafe fn fallback_paint(&self, dc: HDC) {
        let frame = self.frame();
        let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
        frame.draw(None, |r, ink| {
            SetDCBrushColor(dc, COLORREF(self.color(ink)));
            FillRect(dc, &native(r), brush);
        });
        self.caption(frame, dc);
        self.fallback_frame.set(Some(frame));
    }
}

pub(super) struct Layer {
    surface: Surface,
    bits: *mut u32,
    count: usize,
    last: Cell<Option<Frame>>,
}
impl Layer {
    pub(super) unsafe fn new(bounds: RECT) -> Option<Rc<Self>> {
        let (w, h) = (bounds.right - bounds.left, bounds.bottom - bounds.top);
        let count = (w as usize).checked_mul(h as usize)?;
        // 32 Mi pixels (128 MiB) covers a single 8K screen or four 4K
        // monitors. Sparse or larger desktops keep the color-key path.
        if count > 32 * 1024 * 1024 {
            return None;
        }
        let mut surface = Surface {
            dc: CreateCompatibleDC(None),
            ..Default::default()
        };
        if surface.dc.is_invalid() {
            return None;
        }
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
        surface.bitmap =
            CreateDIBSection(Some(surface.dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        if bits.is_null() {
            return None;
        }
        surface.old = SelectObject(surface.dc, surface.bitmap.into());
        if surface.old.is_invalid() {
            return None;
        }
        Some(Rc::new(Self {
            surface,
            bits: bits.cast(),
            count,
            last: Cell::new(None),
        }))
    }
    pub(super) unsafe fn present(&self, d: &Drag) -> bool {
        let frame = d.frame();
        let last = self.last.get();
        if last == Some(frame) && d.lens.is_none() {
            return true;
        }
        let size = SIZE {
            cx: d.bounds.right - d.bounds.left,
            cy: d.bounds.bottom - d.bounds.top,
        };
        let stride = size.cx as usize;
        let mut dirty = RECT {
            left: size.cx,
            top: size.cy,
            right: 0,
            bottom: 0,
        };
        // Only touch the edge bands, badge, and newly covered/revealed area.
        // Never retain Rust slices while GDI has access to the selected DIB.
        {
            // The DIB's initial storage is unspecified. The first full draw
            // covers every pixel before we read back any of the alpha bytes.
            let pixels =
                std::slice::from_raw_parts_mut(self.bits.cast::<MaybeUninit<u32>>(), self.count);
            frame.draw(last, |r, ink| {
                let alpha = match ink {
                    // An alpha-zero hole would send clicks through to another app.
                    // Use one alpha unit only while selecting. This layer is
                    // destroyed before the final screenshot.
                    Ink::Clear => 1,
                    Ink::Shade => OPACITY,
                    _ => 255,
                };
                let value = MaybeUninit::new(bgra(
                    if ink == Ink::Clear { 0 } else { d.color(ink) },
                    alpha,
                ));
                for y in r.1 as usize..r.3 as usize {
                    pixels[y * stride + r.0 as usize..y * stride + r.2 as usize].fill(value)
                }
                dirty.left = dirty.left.min(r.0);
                dirty.top = dirty.top.min(r.1);
                dirty.right = dirty.right.max(r.2);
                dirty.bottom = dirty.bottom.max(r.3);
            });
        }
        if dirty.left >= dirty.right || dirty.top >= dirty.bottom {
            self.last.set(Some(frame));
            return true;
        }
        if let Some(r) = frame.badge {
            d.caption(frame, self.surface.dc);
            if !GdiFlush().as_bool() {
                return false;
            }
            // GDI text drawing does not preserve DIB alpha.
            let pixels = std::slice::from_raw_parts_mut(self.bits, self.count);
            for y in r.1 as usize..r.3 as usize {
                for pixel in &mut pixels[y * stride + r.0 as usize..y * stride + r.2 as usize] {
                    *pixel |= 0xff000000;
                }
            }
        }
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let origin = POINT::default();
        self.last.set(Some(frame));
        UpdateLayeredWindowIndirect(
            d.overlay,
            &UPDATELAYEREDWINDOWINFO {
                cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
                hdcSrc: self.surface.dc,
                pptSrc: &origin,
                psize: &size,
                dwFlags: ULW_ALPHA,
                pblend: &blend,
                prcDirty: &dirty,
                ..Default::default()
            },
        )
        .as_bool()
    }
}
