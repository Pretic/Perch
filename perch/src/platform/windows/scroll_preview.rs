//! Non-activating, click-through preview in free space next to the selection.
//! Windows destroys the owned preview with the scroll bar on every exit.
use super::*;
use perch_capture::Thumbnail;

pub(super) struct Preview {
    win: HWND,
    area: RECT,
    left: bool,
    w: usize,
    height: usize,
    at: Instant,
    mini: Thumbnail,
}

impl Preview {
    pub(super) unsafe fn new(
        bar: HWND,
        a: RECT,
        work: RECT,
        layout: scroll_layout::Layout,
        instance: HINSTANCE,
    ) -> Option<Self> {
        let (limit, gap) = size_for(bar, 248, 12);
        let min = size_for(bar, 90, 80).0;
        let area = scroll_layout::preview(a, work, layout, limit, gap, min)?;
        let win = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
            CLASS,
            w!("Perch · 长图预览"),
            WS_POPUP | WS_DISABLED,
            area.left,
            area.top,
            1,
            1,
            Some(bar),
            None,
            Some(instance),
            None,
        )
        .ok()?;
        if SetLayeredWindowAttributes(win, COLORREF(0), 255, LWA_ALPHA).is_err() {
            let _ = DestroyWindow(win);
            return None;
        }
        Some(Self {
            win,
            area,
            left: area.right <= a.left,
            w: (a.right - a.left) as usize,
            height: 0,
            at: Instant::now(),
            mini: Thumbnail::default(),
        })
    }
    pub(super) unsafe fn refresh(&mut self, image: &LiveStitch, sampling: bool) -> Option<HWND> {
        let height = image.height();
        if self.height == height
            || (sampling && self.height != 0 && self.at.elapsed().as_millis() < 70)
        {
            return None;
        }
        let area = self.area;
        if !self.mini.update(
            image.pixels(),
            self.w,
            (area.right - area.left - 4) as usize,
            (area.bottom - area.top - 4) as usize,
        ) {
            return None;
        }
        let (w, h) = (self.mini.width as i32 + 4, self.mini.height as i32 + 4);
        SetWindowPos(
            self.win,
            Some(HWND_TOPMOST),
            if self.left { area.right - w } else { area.left },
            area.bottom - h,
            w,
            h,
            SWP_NOACTIVATE | SWP_NOCOPYBITS,
        )
        .ok()?;
        self.height = height;
        self.at = Instant::now();
        Some(self.win)
    }
    pub(super) unsafe fn paint(
        &self,
        hw: HWND,
        dc: HDC,
        r: RECT,
        colors: shot_bar::Colors,
    ) -> bool {
        if self.win != hw {
            return false;
        }
        let pic = &self.mini;
        let (w, h) = (pic.width as i32, pic.height as i32);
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
        shot_bar::fill(dc, r, colors.paper);
        StretchDIBits(
            dc,
            2,
            2,
            w,
            h,
            0,
            0,
            w,
            h,
            Some(pic.pixels.as_ptr().cast()),
            &info,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
        SetDCBrushColor(dc, COLORREF(colors.accent));
        FrameRect(dc, &r, HBRUSH(GetStockObject(DC_BRUSH).0));
        true
    }
}
