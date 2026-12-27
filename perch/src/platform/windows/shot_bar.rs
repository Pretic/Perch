//! Native, selection-anchored toolbar. Freeze only the selected pixels.
//! This window accepts input only over the toolbar and the frozen image.
use super::*;
use perch_capture::ink;
#[path = "shot_inline.rs"]
mod inline;
#[path = "shot_text.rs"]
mod text;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_SHIFT,
};
use windows::Win32::UI::{
    Controls::WM_MOUSELEAVE,
    Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT},
};

const CLASS: PCWSTR = w!("Perch.Capture.Tools");
#[derive(Clone, Copy)]
pub(super) struct Colors {
    pub paper: u32,
    pub text: u32,
    pub accent: u32,
    pub muted: u32,
    pub on_accent: u32,
}
pub(super) fn colors(p: &Panel) -> Colors {
    // COLORREF is BGR. Keep equal emphasis in the Win32 controls and WebView.
    match p.app.appearance.current().resource() {
        102 => Colors {
            paper: 0x372b1f,
            text: 0xfbf6eb,
            accent: 0xd6e78e,
            muted: 0x514535,
            on_accent: 0x312618,
        },
        id => {
            let (accent, muted) = match id {
                103 => (0xbd4071, 0xffedee),
                104 | 106 => (0xb56718, 0xfff1e5),
                105 => (0x3547a1, 0xe6ecf9),
                107 => (0x5c7423, 0xeff5e9),
                108 => (0x5d3cad, 0xede8f9),
                109 => (0x9e4658, 0xfce8e9),
                _ => (0x5f741d, 0xf2f6de),
            };
            Colors {
                paper: 0xfefefe,
                text: 0x433628,
                accent,
                muted,
                on_accent: 0xffffff,
            }
        }
    }
}

pub(super) unsafe fn fill(dc: HDC, r: RECT, c: u32) {
    let brush = CreateSolidBrush(COLORREF(c));
    if !brush.is_invalid() {
        FillRect(dc, &r, brush);
        let _ = DeleteObject(brush.into());
    }
}
// Rasterize the four curved corners with sub-pixel coverage, keeping
// straight spans on the pixel grid. No readback from a display DC.
pub(super) unsafe fn smooth(dc: HDC, r: RECT, fg: u32, d: i32, bg: u32) {
    let w = r.right - r.left;
    let h = r.bottom - r.top;
    if w <= 0 || h <= 0 {
        return;
    }
    let rad = d.min(w).min(h) / 2;
    if rad < 1 {
        fill(dc, r, fg);
        return;
    }
    let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
    SetDCBrushColor(dc, COLORREF(fg));
    if h > 2 * rad {
        FillRect(
            dc,
            &RECT {
                top: r.top + rad,
                bottom: r.bottom - rad,
                ..r
            },
            brush,
        );
    }
    for i in 0..rad {
        let dy = (rad - i) as f32 - 0.5;
        let a = rad as f32;
        let width = a - (a * a - dy * dy).sqrt();
        let start = (width - 1.5).floor().max(0.) as i32;
        let stop = ((width + 1.5).ceil() as i32).min(rad);
        for y in [r.top + i, r.bottom - 1 - i] {
            if w > 2 * stop {
                FillRect(
                    dc,
                    &RECT {
                        left: r.left + stop,
                        right: r.right - stop,
                        top: y,
                        bottom: y + 1,
                    },
                    brush,
                );
            }
            for j in start..stop {
                let dx = (rad - j) as f32 - 0.5;
                let k =
                    ((a + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0., 1.) * 255.).round() as u32;
                if k == 0 {
                    continue;
                }
                let chan = |n: u32| {
                    ((((fg >> n) & 255) * k + ((bg >> n) & 255) * (255 - k) + 127) / 255) << n
                };
                let c = COLORREF(chan(0) | chan(8) | chan(16));
                let _ = SetPixelV(dc, r.left + j, y, c);
                let _ = SetPixelV(dc, r.right - 1 - j, y, c);
            }
        }
    }
}
// A 24-unit grid keeps the strokes consistent at fractional display scales.
// Build the small coverage masks once per selection, without relying on a
// symbol font or allocating a second desktop-sized surface.
pub(super) struct Glyph {
    side: i32,
    mask: Vec<u8>,
}
impl Glyph {
    pub(super) fn new(action: &str, side: i32) -> Self {
        let mut mask = vec![0; (side * side) as usize];
        let scale = side as f32 / 24.;
        let mut sample = |distance: &dyn Fn(f32, f32) -> f32| {
            for (i, pixel) in mask.iter_mut().enumerate() {
                let x = (i as i32 % side) as f32 + 0.5;
                let y = (i as i32 / side) as f32 + 0.5;
                let mut coverage = 0.;
                for dy in [-0.25, 0.25] {
                    for dx in [-0.25, 0.25] {
                        coverage += 0.25
                            * (0.5 - scale * distance((x + dx) / scale, (y + dy) / scale))
                                .clamp(0., 1.);
                    }
                }
                *pixel = (*pixel).max((255. * coverage + 0.5) as u8);
            }
        };
        let radius = if matches!(action, "copy" | "cancel") {
            1.28
        } else {
            0.94
        };
        let mut path = |points: &[(i32, i32)]| {
            for segment in points.windows(2) {
                let (ax, ay) = segment[0];
                let (bx, by) = segment[1];
                let (dx, dy) = ((bx - ax) as f32, (by - ay) as f32);
                let len2 = dx * dx + dy * dy;
                sample(&|x, y| {
                    let (x, y) = (x - ax as f32, y - ay as f32);
                    let t = ((x * dx + y * dy) / len2).clamp(0., 1.);
                    let (u, v) = (x - t * dx, y - t * dy);
                    (u * u + v * v).sqrt() - radius
                });
            }
        };
        match action {
            "again" => {
                path(&[(4, 11), (6, 7), (10, 4), (15, 4), (20, 8)]);
                path(&[(20, 3), (20, 8), (15, 8)]);
                path(&[(20, 13), (18, 17), (14, 20), (9, 20), (4, 16)]);
                path(&[(4, 21), (4, 16), (9, 16)]);
            }
            "rect" => sample(&|u, v| {
                let (x, y) = ((u - 12.).abs() - 7., (v - 12.).abs() - 5.);
                (x.max(0.).hypot(y.max(0.)) + x.max(y).min(0.) - 2.).abs() - radius
            }),
            "ellipse" => sample(&|x, y| {
                let (x, y) = ((x - 12.) / 9., (y - 12.) / 7.5);
                ((x * x + y * y).sqrt() - 1.).abs() * 8.25 - radius
            }),
            "arrow" => {
                path(&[(4, 20), (20, 4)]);
                path(&[(9, 4), (20, 4), (20, 15)]);
            }
            "pen" => {
                path(&[(3, 21), (4, 15), (16, 3), (21, 8), (9, 20), (3, 21)]);
                path(&[(13, 6), (18, 11)]);
                path(&[(4, 15), (9, 20)]);
            }
            "label" => {
                path(&[(4, 8), (4, 4), (20, 4), (20, 8)]);
                path(&[(12, 4), (12, 20)]);
                path(&[(8, 20), (16, 20)]);
            }
            "step" => {
                path(&[(9, 10), (12, 8), (12, 16)]);
                path(&[(9, 16), (15, 16)]);
                sample(&|u, v| ((u - 12.).hypot(v - 12.) - 9.5).abs() - radius);
            }
            "undo" | "redo" => {
                path(&[(8, 4), (3, 9), (8, 14)]);
                path(&[
                    (3, 9),
                    (15, 9),
                    (18, 10),
                    (20, 12),
                    (20, 16),
                    (18, 18),
                    (15, 19),
                    (9, 19),
                ]);
            }
            "cover" => {
                path(&[(4, 5), (17, 5)]);
                path(&[(7, 19), (20, 19)]);
                sample(&|u, v| (u - 12.).abs().max((v - 12.).abs() * 3.) - 9.);
            }
            "mosaic" => {
                for (x, y) in [(6., 6.), (18., 6.), (12., 12.), (6., 18.), (18., 18.)] {
                    sample(&|u, v| (u - x).abs().max((v - y).abs()) - 2.8);
                }
            }
            "ocr" => {
                for (x, y) in [(3, 3), (3, 21), (21, 3), (21, 21)] {
                    path(&[(x + (12 - x) / 2, y), (x, y), (x, y + (12 - y) / 2)]);
                }
                path(&[(11, 6), (12, 8)]);
                path(&[(6, 9), (18, 9)]);
                path(&[(15, 9), (13, 13), (10, 16), (7, 17)]);
                path(&[(9, 10), (11, 13), (14, 16), (17, 17)]);
            }
            "scroll" => {
                path(&[(4, 8), (4, 2), (20, 2), (20, 8)]);
                path(&[(4, 16), (4, 22), (20, 22), (20, 16)]);
                path(&[(12, 6), (12, 18)]);
                path(&[(9, 9), (12, 6), (15, 9)]);
                path(&[(9, 15), (12, 18), (15, 15)]);
            }
            "save" => {
                path(&[(12, 3), (12, 15)]);
                path(&[(6, 10), (12, 16), (18, 10)]);
                path(&[(3, 15), (3, 20), (21, 20), (21, 15)]);
            }
            "cancel" => {
                path(&[(5, 5), (19, 19)]);
                path(&[(5, 19), (19, 5)]);
            }
            "copy" => path(&[(3, 12), (9, 18), (21, 5)]),
            _ => debug_assert!(false, "missing toolbar icon: {action}"),
        }
        if action == "redo" {
            for row in mask.chunks_exact_mut(side as usize) {
                row.reverse();
            }
        }
        Self { side, mask }
    }
    pub(super) unsafe fn paint(&self, dc: HDC, r: RECT, fg: u32, bg: u32) {
        let n = self.side;
        let x = r.left + (r.right - r.left - n) / 2;
        let y = r.top + (r.bottom - r.top - n) / 2;
        let bits: Vec<u32> = self
            .mask
            .iter()
            .map(|&a| {
                // COLORREF has red in the low byte; a top-down 32-bpp DIB has blue.
                let a = u32::from(a);
                let channel = |shift: u32| {
                    (((fg >> shift) & 255) * a + ((bg >> shift) & 255) * (255 - a) + 127) / 255
                };
                channel(0) << 16 | channel(8) << 8 | channel(16)
            })
            .collect();
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: n,
                biHeight: -n,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        StretchDIBits(
            dc,
            x,
            y,
            n,
            n,
            0,
            0,
            n,
            n,
            Some(bits.as_ptr().cast()),
            &info,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
    }
}

struct Tool {
    action: &'static str,
    tip: Vec<u16>,
    rect: RECT,
    separator: Option<i32>,
    glyph: Glyph,
}

fn commands(
    text_only: bool,
    ocr_enabled: bool,
    scroll_size: bool,
) -> Vec<(&'static str, &'static str)> {
    let mut tools = vec![("again", "重新截图")];
    if !text_only {
        tools.extend([
            ("rect", "矩形  R · 按住 Shift 画正方形"),
            ("ellipse", "椭圆  O · 按住 Shift 画正圆"),
            ("arrow", "箭头  A · 按住 Shift 对齐 45°"),
            ("pen", "画笔  P · 按 1 / 2 / 3 切换粗细"),
            ("label", "文字  T · Shift+Enter 换行"),
            ("step", "连续编号  N · 点击放置，按住拖动调整"),
            ("mosaic", "马赛克  M · 按 1 / 2 / 3 切换大小"),
            ("cover", "实心遮盖  B"),
        ]);
    }
    if text_only || ocr_enabled {
        tools.push(("ocr", "识别文字"));
    }
    if !text_only {
        tools.push((
            "scroll",
            if scroll_size {
                "截长图 · 向下滚动"
            } else {
                "截长图 · 需至少 64 × 96 像素"
            },
        ));
        tools.push(("undo", "撤销  Ctrl+Z"));
        tools.push(("redo", "重做  Ctrl+Y / Ctrl+Shift+Z"));
        tools.push(("save", "另存为图片  Ctrl+S"));
    }
    tools.push(("cancel", "取消  Esc"));
    if !text_only {
        tools.push(("copy", "复制截图  Enter / Ctrl+C"))
    }
    tools
}

fn group(action: &str) -> u8 {
    match action {
        "again" => 0,
        "ocr" | "scroll" => 2,
        "undo" | "redo" | "save" => 3,
        "cancel" | "copy" => 4,
        _ => 1,
    }
}

fn hotkey(key: usize) -> Option<&'static str> {
    Some(match u8::try_from(key).ok()? {
        b'R' => "rect",
        b'O' => "ellipse",
        b'A' => "arrow",
        b'P' => "pen",
        b'T' => "label",
        b'N' => "step",
        b'M' => "mosaic",
        b'B' => "cover",
        _ => return None,
    })
}

fn arrange(tray: RECT, columns: usize, items: &[(&'static str, &str)]) -> Vec<Tool> {
    let line = (tray.bottom - tray.top) / items.len().div_ceil(columns) as i32;
    let split = |i: usize| {
        i < items.len() && !i.is_multiple_of(columns) && group(items[i - 1].0) != group(items[i].0)
    };
    items
        .iter()
        .enumerate()
        .map(|(i, &(action, caption))| {
            let mut rect = button_rect(tray, items.len(), columns, i);
            let space = (line / 12).min((rect.right - rect.left) / 8);
            let separator = split(i).then_some(rect.left - 1);
            if separator.is_some() {
                rect.left += space
            }
            if split(i + 1) {
                rect.right -= space
            }
            let side = (line / 2)
                .min((rect.right - rect.left) * 3 / 4)
                .clamp(1, 120);
            Tool {
                action,
                tip: caption.encode_utf16().chain([0]).collect(),
                rect,
                separator,
                glyph: Glyph::new(action, side),
            }
        })
        .collect()
}

// Owned by the toolbar window. Its subclass tracks hover on our actual hit
// rectangles, and the UTF-16 buffers stay alive until DestroyWindow returns.
unsafe fn hints(win: HWND, tools: &mut [Tool]) {
    use windows::Win32::UI::Controls::*;
    if !InitCommonControlsEx(&INITCOMMONCONTROLSEX {
        dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_BAR_CLASSES,
    })
    .as_bool()
    {
        return;
    }
    let Ok(tip) = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
        TOOLTIPS_CLASSW,
        PCWSTR::null(),
        WS_POPUP | WINDOW_STYLE(TTS_NOPREFIX | TTS_ALWAYSTIP),
        0,
        0,
        0,
        0,
        Some(win),
        None,
        None,
        None,
    ) else {
        return;
    };
    SendMessageW(
        tip,
        TTM_SETDELAYTIME,
        Some(WPARAM(TTDT_INITIAL as usize)),
        Some(LPARAM(300)),
    );
    for (i, tool) in tools.iter_mut().enumerate() {
        let info = TTTOOLINFOW {
            cbSize: size_of::<TTTOOLINFOW>() as u32,
            uFlags: TTF_SUBCLASS | TTF_TRANSPARENT,
            hwnd: win,
            uId: i + 1,
            rect: tool.rect,
            lpszText: PWSTR(tool.tip.as_mut_ptr()),
            ..Default::default()
        };
        SendMessageW(
            tip,
            TTM_ADDTOOLW,
            None,
            Some(LPARAM(&info as *const _ as isize)),
        );
    }
}

struct Bar {
    owner: HWND,
    win: HWND,
    image: RECT,
    veil: Option<snip::Veil>,
    border: i32,
    tray: RECT,
    columns: usize,
    colors: Colors,
    tools: Vec<Tool>,
    pic: Shot,
    text_only: bool,
    highlighted: bool,
    hover: Option<usize>,
    pressed: Option<usize>,
    grab: Option<snip::Adjust>,
    tap: Option<CopyTap>,
    edit: inline::Inline,
}
struct CopyTap {
    x: i32,
    y: i32,
    added: bool,
}
thread_local! {static BAR: RefCell<Option<Bar>> = const {RefCell::new(None)};}
pub(super) fn active() -> bool {
    BAR.with(|s| s.borrow().is_some())
}
pub(super) unsafe fn detach(owner: HWND) {
    if let Some(bar) = BAR.with(|s| s.borrow_mut().take_if(|b| b.owner == owner)) {
        let _ = DestroyWindow(bar.win);
    }
}
unsafe fn close(win: HWND, action: &str) {
    let Some(mut bar) = BAR.with(|state| state.borrow_mut().take_if(|b| b.win == win)) else {
        return;
    };
    let focused = GetForegroundWindow() == win;
    if action == "reframe" {
        if let Some(a) = bar.grab {
            let style = (bar.edit.color, bar.edit.size, bar.edit.width);
            let ink = bar.edit.ink;
            let keep = ink.dirty() || ink.can_redo();
            let prior = Prior {
                shot: bar.pic,
                ink: keep.then_some(ink),
                style,
            };
            let _ = DestroyWindow(win);
            if let Some(p) = find(bar.owner) {
                if let Err(e) = snip::adjust(p.hwnd, a, prior, bar.veil) {
                    error(&p, e)
                }
            }
        }
        return;
    }
    bar.pic.annotated = bar.edit.ink.dirty();
    drop(bar.edit);
    drop(bar.veil);
    let _ = DestroyWindow(win);
    if let Some(p) = find(bar.owner) {
        if action == "saved" {
            signal(p.hwnd, CLOSE_PANEL);
        } else if action == "cancel" {
            dismissed(&p, focused);
        } else if action == "again" {
            signal(p.hwnd, SNIP);
        } else {
            choose(&p, bar.pic, action);
        }
    }
}

fn shifted(r: RECT, x: i32, y: i32) -> RECT {
    RECT {
        left: r.left + x,
        right: r.right + x,
        top: r.top + y,
        bottom: r.bottom + y,
    }
}
fn padded(r: RECT, n: i32) -> RECT {
    RECT {
        left: r.left - n,
        right: r.right + n,
        top: r.top - n,
        bottom: r.bottom + n,
    }
}
fn contains(r: RECT, x: i32, y: i32) -> bool {
    (r.left..r.right).contains(&x) && (r.top..r.bottom).contains(&y)
}
// At high scaling in a narrow work area, wrap the controls. No action
// disappears and hit testing uses exactly the rectangles used for drawing.
fn columns(count: usize, width: i32, line_height: i32) -> usize {
    let max = ((width * 46 - line_height * 12) / (line_height * 34).max(1)).max(1) as usize;
    count.div_ceil(count.div_ceil(max))
}
fn button_rect(r: RECT, count: usize, columns: usize, i: usize) -> RECT {
    let rows = count.div_ceil(columns);
    let line = (r.bottom - r.top) / rows as i32;
    let pad = line / 8;
    let col = i % columns;
    let row = i / columns;
    let n = (count - row * columns).min(columns);
    let edge = |k: usize| r.left + pad + (r.right - r.left - 2 * pad) * k as i32 / n as i32;
    let y = r.top + line * row as i32;
    RECT {
        left: edge(col) + 1,
        top: y + pad,
        right: edge(col + 1) - 1,
        bottom: y + line - pad,
    }
}
fn position(work: RECT, image: RECT, w: i32, h: i32) -> RECT {
    let gap = (h / 6).max(2);
    let w = w.min(work.right - work.left);
    let h = h.min(work.bottom - work.top);
    let left = (image.right - w).clamp(work.left, work.right - w);
    let top = if image.bottom + gap + h <= work.bottom {
        image.bottom + gap
    } else if image.top - gap - h >= work.top {
        image.top - gap - h
    } else {
        image.bottom - gap - h
    }
    .clamp(work.top, work.bottom - h);
    RECT {
        left,
        top,
        right: left + w,
        bottom: top + h,
    }
}

// SetWindowRgn takes ownership only on success.
unsafe fn clip(
    win: HWND,
    image: RECT,
    tray: RECT,
    border: i32,
    text_only: bool,
    pop: Option<RECT>,
) -> Result<()> {
    let r = padded(image, border);
    let outer = CreateRectRgn(r.left, r.top, r.right, r.bottom);
    ensure!(!outer.is_invalid(), "无法绘制截图选区");
    let merge = |other: HRGN, mode| {
        if other.is_invalid() {
            return false;
        }
        let ok = CombineRgn(Some(outer), Some(outer), Some(other), mode) != RGN_ERROR;
        let _ = DeleteObject(other.into());
        ok
    };
    let round = ((tray.bottom - tray.top) / 2).min(border * 6);
    if (text_only
        && !merge(
            CreateRectRgn(image.left, image.top, image.right, image.bottom),
            RGN_DIFF,
        ))
        || !merge(
            CreateRoundRectRgn(
                tray.left,
                tray.top,
                tray.right + 1,
                tray.bottom + 1,
                round,
                round,
            ),
            RGN_OR,
        )
        || pop.is_some_and(|r| {
            let radius = ((r.bottom - r.top) / 3).max(1);
            !merge(
                CreateRoundRectRgn(r.left, r.top, r.right + 1, r.bottom + 1, radius, radius),
                RGN_OR,
            )
        })
        || SetWindowRgn(win, Some(outer), true) == 0
    {
        let _ = DeleteObject(outer.into());
        bail!("无法显示截图工具栏，请重试")
    }
    Ok(())
}
pub(super) unsafe fn offer_with(
    p: &Panel,
    pic: Shot,
    history: Option<ink::Ink>,
    style: Option<(usize, usize, i32)>,
    veil: Option<snip::Veil>,
) -> Result<()> {
    let instance: HINSTANCE = GetModuleHandleW(None)?.into();
    let class = RegisterClassW(&WNDCLASSW {
        style: CS_DBLCLKS,
        lpfnWndProc: Some(proc),
        hInstance: instance,
        lpszClassName: CLASS,
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        ..Default::default()
    });
    ensure!(
        class != 0 || GetLastError() == ERROR_CLASS_ALREADY_EXISTS,
        "无法初始化截图工具栏"
    );
    let a = pic.area;
    let win = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        CLASS,
        w!("Perch · 截图操作"),
        WS_POPUP | WS_CLIPCHILDREN,
        a.left,
        a.top,
        a.right - a.left,
        a.bottom - a.top,
        None,
        None,
        Some(instance),
        None,
    )?;
    let text_only = p.seed["kind"] == "ocr";
    let tools = commands(
        text_only,
        p.seed["ocr"] == true,
        scrollable(pic.width(), pic.height),
    );
    let work = work_area(win);
    let (max_width, line_height) = size_for(win, tools.len() as i32 * 44 + 12, 46);
    let columns = columns(tools.len(), max_width, line_height);
    let rows = tools.len().div_ceil(columns);
    let (w, h) = size_for(win, columns as i32 * 44 + 12, 46 * rows as i32);
    let bar = position(work, a, w, h);
    let border = border_width(win);
    let opt = inline::pop_rect(work, bar, a, size_for(win, 464, 42));
    let x = (a.left - border).min(bar.left).min(opt.left);
    let y = (a.top - border).min(bar.top).min(opt.top);
    let width = (a.right + border).max(bar.right).max(opt.right) - x;
    let height = (a.bottom + border).max(bar.bottom).max(opt.bottom) - y;
    let image = shifted(a, -x, -y);
    let tray = shifted(bar, -x, -y);
    let init = || -> Result<()> {
        SetWindowPos(win, Some(HWND_TOPMOST), x, y, width, height, SWP_NOACTIVATE)?;
        clip(win, image, tray, border, text_only, None)?;
        ensure!(
            SetTimer(Some(win), 1, 120000, None) != 0,
            "无法设置截图超时"
        );
        Ok(())
    };
    if let Err(e) = init() {
        let _ = DestroyWindow(win);
        return Err(e);
    }
    let palette = colors(p);
    let mut tools = arrange(tray, columns, &tools);
    hints(win, &mut tools);
    let mut edit = inline::Inline::new(&pic, shifted(opt, -x, -y), GetDpiForWindow(win), text_only);
    if let Some(history) = history {
        edit.ink = history
    }
    if let Some((color, size, width)) = style {
        edit.color = color;
        edit.size = size;
        edit.width = width;
    }
    BAR.with(|s| {
        s.replace(Some(Bar {
            veil,
            border,
            owner: p.hwnd,
            win,
            image,
            tray,
            columns,
            colors: palette,
            tools,
            edit,
            pic,
            text_only,
            highlighted: p.seed["ocrHint"] == true,
            hover: None,
            pressed: None,
            grab: None,
            tap: None,
        }))
    });
    let _ = ShowWindow(win, SW_SHOW);
    let _ = SetForegroundWindow(win);
    Ok(())
}

pub(super) unsafe fn border_width(win: HWND) -> i32 {
    (3 * GetDpiForWindow(win).clamp(96, 480) as i32 + 48) / 96 + 1
}

pub(super) unsafe fn resize_warning() {
    BAR.with(|s| {
        if let Some(b) = s.borrow_mut().as_mut() {
            b.notice("选区过大或读取失败，已保留原图")
        }
    })
}
impl Bar {
    fn copyable(&self, x: i32, y: i32) -> bool {
        !self.text_only
            && self.edit.saving.is_none()
            && self.edit.label.is_none()
            && self.edit.active != Some("label")
            && self.edit.note.is_empty()
            && !self.edit.sliding
            && !self.edit.ink.dragging()
            && self.grab.is_none()
            && !contains(self.tray, x, y)
            && !(self.edit.popup() && contains(self.edit.pop, x, y))
            && contains(padded(self.image, -self.border * 2), x, y)
    }
    fn double_click(&mut self, x: i32, y: i32) -> bool {
        let Some(tap) = self.tap.take() else {
            return false;
        };
        if !self.copyable(x, y) {
            return false;
        }
        if tap.added {
            self.edit.ink.undo(&mut self.pic.pixels, false);
        }
        true
    }
    fn grip(&self, x: i32, y: i32) -> u8 {
        if self.edit.saving.is_some()
            || self.edit.label.is_some()
            || self.edit.sliding
            || contains(self.tray, x, y)
            || (self.edit.popup() && contains(self.edit.pop, x, y))
        {
            return 0;
        }
        let a = self.image;
        let e = perch_capture::snap::hit(
            perch_capture::selection::Rect(a.left, a.top, a.right, a.bottom),
            x,
            y,
            self.border * 2,
        );
        if (self.edit.ink.dirty() || self.edit.ink.can_redo()) && e == perch_capture::snap::MOVE {
            return 0;
        }
        if self.edit.active.is_some()
            && contains(a, x, y)
            && x >= a.left + self.border
            && y >= a.top + self.border
            && x < a.right - self.border
            && y < a.bottom - self.border
        {
            return 0;
        }
        e
    }
    fn hit(&self, x: i32, y: i32) -> Option<usize> {
        self.tools.iter().position(|tool| contains(tool.rect, x, y))
    }
    // Double buffer only control hovers. On large selections a toolbar
    // mouse move must never re-blit the screenshot or allocate a full frame.
    unsafe fn paint(&self, dc: HDC, dirty: RECT) {
        let inside = |r: RECT| {
            r.left <= dirty.left
                && r.right >= dirty.right
                && r.top <= dirty.top
                && r.bottom >= dirty.bottom
        };
        let (w, h) = (dirty.right - dirty.left, dirty.bottom - dirty.top);
        if w <= 0 || h <= 0 {
            return;
        }
        if !inside(self.tray) && !(self.edit.popup() && inside(self.edit.pop)) {
            self.draw(dc, dirty, true);
            return;
        }
        let mem = CreateCompatibleDC(Some(dc));
        if !mem.is_invalid() {
            let surface = CreateCompatibleBitmap(dc, w, h);
            if !surface.is_invalid() {
                let previous = SelectObject(mem, surface.into());
                let ok = !previous.is_invalid()
                    // Preserve any pixels outside the rounded corners where
                    // a control is floating over the captured image.
                    && BitBlt(mem, 0, 0, w, h, Some(dc), dirty.left, dirty.top, SRCCOPY).is_ok()
                    && SetViewportOrgEx(mem, -dirty.left, -dirty.top, None).as_bool()
                    && {
                        self.draw(mem, dirty, false);
                        BitBlt(dc, dirty.left, dirty.top, w, h, Some(mem),
                            dirty.left, dirty.top, SRCCOPY).is_ok()
                    };
                if !previous.is_invalid() {
                    SelectObject(mem, previous);
                }
                let _ = DeleteObject(surface.into());
                let _ = DeleteDC(mem);
                if ok {
                    return;
                }
            } else {
                let _ = DeleteDC(mem);
            }
        }
        self.draw(dc, dirty, false);
    }
    unsafe fn draw(&self, dc: HDC, dirty: RECT, draw_picture: bool) {
        let c = self.colors;
        let a = self.image;
        let (w, h) = (a.right - a.left, a.bottom - a.top);
        if draw_picture {
            // Keep frame paint away from the original image, including if
            // Windows invalidates a sub-rectangle during a focus change.
            let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
            for i in 1..=self.border {
                SetDCBrushColor(
                    dc,
                    COLORREF(if i == self.border {
                        snip::TRIM
                    } else {
                        snip::GREEN
                    }),
                );
                FrameRect(dc, &padded(a, i), brush);
            }
            if !self.text_only {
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
                StretchDIBits(
                    dc,
                    a.left,
                    a.top,
                    w,
                    h,
                    0,
                    0,
                    w,
                    h,
                    Some(self.pic.pixels.as_ptr().cast()),
                    &info,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
            }
            if self.edit.label.is_none() {
                let midx = (a.left + a.right) / 2;
                let midy = (a.top + a.bottom) / 2;
                let u = self.border;
                for (x, y) in [
                    (a.left, a.top),
                    (midx, a.top),
                    (a.right, a.top),
                    (a.left, midy),
                    (a.right, midy),
                    (a.left, a.bottom),
                    (midx, a.bottom),
                    (a.right, a.bottom),
                ] {
                    if (w < 6 * u && x == midx) || (h < 6 * u && y == midy) {
                        continue;
                    }
                    let grip = RECT {
                        left: x - u,
                        top: y - u,
                        right: x + u,
                        bottom: y + u,
                    };
                    smooth(dc, grip, snip::GREEN, 2 * u, 0xffffff);
                    smooth(
                        dc,
                        padded(grip, -(u / 2).max(1)),
                        0xffffff,
                        2 * u,
                        snip::GREEN,
                    )
                }
            }
        }
        let t = self.tray;
        let height = (t.bottom - t.top) / self.tools.len().div_ceil(self.columns) as i32;
        let dark = c.paper == 0x372b1f;
        let rule = if dark { 0x675745 } else { 0xe3ddd7 };
        let danger = if dark { 0x8c90ff } else { 0x3c42dd };
        let pen = SelectObject(dc, GetStockObject(NULL_PEN));
        let brush = SelectObject(dc, GetStockObject(DC_BRUSH));
        let round = |r, color, diameter| smooth(dc, r, color, diameter, c.paper);
        let diameter = ((t.bottom - t.top) / 2).min(self.border * 6);
        fill(dc, t, rule);
        smooth(dc, padded(t, -1), c.paper, diameter - 2, rule);
        for (i, tool) in self.tools.iter().enumerate() {
            let r = tool.rect;
            if let Some(x) = tool.separator {
                let y = (r.top + r.bottom) / 2;
                fill(
                    dc,
                    RECT {
                        left: x,
                        right: x + (height / 46).max(1),
                        top: y - height / 5,
                        bottom: y + height / 5,
                    },
                    rule,
                );
            }
            if dirty.right <= r.left
                || dirty.left >= r.right
                || dirty.bottom <= r.top
                || dirty.top >= r.bottom
            {
                continue;
            }
            let action = tool.action;
            let disabled = (action == "undo"
                && !self.edit.ink.can_undo()
                && self.edit.label.is_none())
                || (action == "redo" && (!self.edit.ink.can_redo() || self.edit.label.is_some()))
                || (action == "scroll"
                    && (!scrollable(self.pic.width(), self.pic.height) || self.edit.ink.dirty()));
            let over = self.hover == Some(i) && !disabled;
            let main = action == "copy" || (self.text_only && action == "ocr");
            let pressed = over && self.pressed == Some(i);
            let selected = self.edit.active == Some(action);
            let emphasized = over || selected || (self.highlighted && action == "ocr");
            let bg = if main && over {
                // Keep the active checkmark readable in the dark theme too.
                let target = if dark { 0xffffff } else { 0 };
                let channel =
                    |n: u32| ((((c.accent >> n) & 255) * 7 + ((target >> n) & 255)) / 8) << n;
                channel(0) | channel(8) | channel(16)
            } else if main || (selected && over) {
                c.accent
            } else if over && action == "cancel" {
                if dark {
                    0x3e3559
                } else {
                    0xe9e9ff
                }
            } else if emphasized {
                c.muted
            } else {
                c.paper
            };
            if bg != c.paper {
                if selected && !over {
                    round(r, c.accent, height / 3);
                    smooth(
                        dc,
                        padded(r, -(height / 37).max(1)),
                        bg,
                        height / 3 - 2,
                        c.accent,
                    );
                } else {
                    round(r, bg, height / 3);
                }
            }
            let fg = if disabled {
                if dark {
                    0x907e71
                } else {
                    0xc0b8b1
                }
            } else if main || (selected && over) {
                c.on_accent
            } else if action == "cancel" {
                danger
            } else if emphasized || action == "ocr" {
                c.accent
            } else {
                c.text
            };
            tool.glyph.paint(
                dc,
                if pressed {
                    shifted(r, 0, (height / 46).max(1))
                } else {
                    r
                },
                fg,
                bg,
            );
        }
        let popup = self.edit.pop;
        if dirty.left < popup.right
            && dirty.right > popup.left
            && dirty.top < popup.bottom
            && dirty.bottom > popup.top
        {
            self.options(dc);
        }
        SelectObject(dc, brush);
        SelectObject(dc, pen);
    }
}
unsafe extern "system" fn proc(win: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32);
    // Creating and resizing the child EDIT and releasing mouse capture can
    // synchronously re-enter our window procedure.
    if m == WM_COMMAND && wp.0 >> 16 == EN_CHANGE as usize {
        let _ = PostMessageW(Some(win), text::RESIZE, WPARAM(lp.0 as usize), LPARAM(0));
        return LRESULT(0);
    }
    if m == WM_CTLCOLOREDIT {
        if let Some(color) = BAR.with(|s| s.try_borrow().ok()?.as_ref().map(|b| b.edit.color())) {
            let dc = HDC(wp.0 as _);
            let bg = if color == 0xffffff || color == 0x0016c9ff {
                0x433628
            } else {
                0xffffff
            };
            SetTextColor(dc, COLORREF(color));
            SetBkColor(dc, COLORREF(bg));
            SetDCBrushColor(dc, COLORREF(bg));
            return LRESULT(GetStockObject(DC_BRUSH).0 as isize);
        }
    }
    if BAR.with(|s| s.try_borrow_mut().is_err()) {
        return DefWindowProcW(win, m, wp, lp);
    }
    if matches!(m, WM_KEYDOWN | WM_CANCELMODE | WM_CAPTURECHANGED) {
        BAR.with(|s| {
            if let Some(b) = s.borrow_mut().as_mut().filter(|b| b.win == win) {
                b.tap = None;
            }
        });
    }
    if m == WM_SETCURSOR && wp.0 == win.0 as usize {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() && ScreenToClient(win, &mut pt).as_bool() {
            let edge = BAR.with(|s| s.borrow().as_ref().map_or(0, |b| b.grip(pt.x, pt.y)));
            if edge != 0 {
                SetCursor(LoadCursorW(None, snip::cursor_for(edge)).ok());
                return LRESULT(1);
            }
        }
    }
    let action = match m {
        text::RESIZE | text::ACCEPT | text::ABANDON => BAR.with(|s| {
            let mut g = s.borrow_mut();
            let b = g.as_mut()?;
            let label = b
                .edit
                .label
                .as_mut()
                .filter(|e| e.hwnd.0 as usize == wp.0)?;
            if m == text::RESIZE {
                label.resize()
            } else {
                b.end_label(m == text::ACCEPT);
            }
            None
        }),
        WM_TIMER if wp.0 == inline::SAVE => BAR.with(|s| s.borrow_mut().as_mut()?.saved()),
        WM_TIMER if wp.0 == inline::NOTICE => BAR.with(|s| {
            let _ = KillTimer(Some(win), inline::NOTICE);
            let mut g = s.borrow_mut();
            let b = g.as_mut()?;
            if !b.edit.note.is_empty() {
                b.edit.note.clear();
                b.layout_options();
            }
            None
        }),
        WM_CAPTURECHANGED | WM_CANCELMODE => BAR.with(|s| {
            s.borrow_mut().as_mut()?.interrupt();
            None
        }),
        WM_SETCURSOR
            if wp.0 == win.0 as usize
                && BAR.with(|s| {
                    s.borrow().as_ref().is_some_and(|b| {
                        let mut pt = POINT::default();
                        GetCursorPos(&mut pt).is_ok()
                            && ScreenToClient(win, &mut pt).as_bool()
                            && (b.hit(pt.x, pt.y).is_some() || b.edit.hit(pt.x, pt.y).is_some())
                    })
                }) =>
        {
            SetCursor(LoadCursorW(None, IDC_HAND).ok());
            return LRESULT(1);
        }
        WM_SETCURSOR
            if BAR.with(|s| {
                s.borrow().as_ref().is_some_and(|b| {
                    let mut pt = POINT::default();
                    b.edit.active.is_some()
                        && GetCursorPos(&mut pt).is_ok()
                        && ScreenToClient(win, &mut pt).as_bool()
                        && contains(b.image, pt.x, pt.y)
                        && !contains(b.tray, pt.x, pt.y)
                        && !contains(b.edit.pop, pt.x, pt.y)
                })
            }) && wp.0 == win.0 as usize =>
        {
            let cursor = if BAR.with(|s| {
                s.borrow()
                    .as_ref()
                    .is_some_and(|b| b.edit.active == Some("label"))
            }) {
                IDC_IBEAM
            } else {
                IDC_CROSS
            };
            SetCursor(LoadCursorW(None, cursor).ok());
            return LRESULT(1);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(win, &mut ps);
            BAR.with(|s| {
                if let Some(b) = s.borrow().as_ref().filter(|b| b.win == win) {
                    b.paint(dc, ps.rcPaint)
                }
            });
            let _ = EndPaint(win, &ps);
            None
        }
        WM_LBUTTONDOWN | WM_MOUSEMOVE | WM_LBUTTONUP | WM_LBUTTONDBLCLK => BAR.with(|s| {
            let mut g = s.borrow_mut();
            let b = g.as_mut().filter(|b| b.win == win)?;
            if b.edit.saving.is_some() {
                return None;
            }
            // Both clicks must be on the image. The first one can leave a
            // dot while a drawing tool is active. Undo just that tap before
            // invoking the normal copy pipeline, retaining prior annotations.
            if m == WM_LBUTTONDOWN {
                b.tap = b.copyable(x, y).then_some(CopyTap { x, y, added: false });
            } else if m == WM_LBUTTONDBLCLK {
                if b.double_click(x, y) {
                    return Some("copy");
                }
            } else if b
                .tap
                .as_ref()
                .is_some_and(|tap| x.abs_diff(tap.x) >= 3 || y.abs_diff(tap.y) >= 3)
            {
                b.tap = None;
            }
            if b.edit.sliding {
                b.slide(x);
                if m == WM_LBUTTONUP {
                    b.edit.sliding = false;
                    if GetCapture() == win {
                        let _ = ReleaseCapture();
                    }
                }
                return None;
            }
            if let Some(a) = b.grab {
                let mut pt = POINT { x, y };
                if ClientToScreen(win, &mut pt).as_bool()
                    && (pt.x.abs_diff(a.down.x) >= 3 || pt.y.abs_diff(a.down.y) >= 3)
                {
                    return Some("reframe");
                }
                if m == WM_LBUTTONUP {
                    b.grab = None;
                    if GetCapture() == win {
                        let _ = ReleaseCapture();
                    }
                }
                return None;
            }
            if m == WM_LBUTTONDOWN {
                let edge = b.grip(x, y);
                let mut down = POINT { x, y };
                if edge != 0 && ClientToScreen(win, &mut down).as_bool() {
                    SetCapture(win);
                    if GetCapture() == win {
                        b.grab = Some(snip::Adjust {
                            old: b.pic.area,
                            edge,
                            down,
                        });
                    }
                    b.pressed = None;
                    return None;
                }
            }
            if m != WM_MOUSEMOVE || b.edit.ink.dragging() {
                let _ = SetTimer(Some(win), 1, 120000, None);
            }
            if b.edit.ink.dragging() {
                b.drag(x, y, m == WM_LBUTTONUP);
                if m == WM_LBUTTONUP && GetCapture() == win {
                    let _ = ReleaseCapture();
                }
                return None;
            }
            let hit = b.hit(x, y);
            let option = b.edit.hit(x, y);
            if option != b.edit.hot {
                if option.is_some() && b.edit.hot.is_none() {
                    let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: win,
                        dwHoverTime: 0,
                    });
                }
                b.edit.hot = option;
                let _ = InvalidateRect(Some(win), Some(&b.edit.pop), false);
            }
            if b.hover != hit {
                if let Some(previous) = b.hover {
                    let _ = InvalidateRect(Some(win), Some(&b.tools[previous].rect), false);
                } else if hit.is_some() {
                    let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: win,
                        dwHoverTime: 0,
                    });
                }
                if let Some(next) = hit {
                    let _ = InvalidateRect(Some(win), Some(&b.tools[next].rect), false);
                }
                b.hover = hit;
            }
            if m == WM_LBUTTONDOWN
                || (m == WM_LBUTTONDBLCLK && (hit.is_some() || b.edit.active.is_some()))
            {
                b.pressed = hit;
                if hit.is_none() {
                    b.press(x, y);
                    return None;
                }
                if let Some(i) = hit {
                    let _ = InvalidateRect(Some(win), Some(&b.tools[i].rect), false);
                }
            }
            if m == WM_LBUTTONUP && b.pressed.take() == hit {
                return hit.map(|i| b.tools[i].action);
            }
            None
        }),
        WM_MOUSELEAVE => BAR.with(|s| {
            let mut g = s.borrow_mut();
            let b = g.as_mut().filter(|b| b.win == win)?;
            b.pressed = None;
            if let Some(i) = b.hover.take() {
                let _ = InvalidateRect(Some(win), Some(&b.tools[i].rect), false);
            }
            if b.edit.hot.take().is_some() {
                let _ = InvalidateRect(Some(win), Some(&b.edit.pop), false);
            }
            None
        }),
        WM_RBUTTONDOWN | WM_DISPLAYCHANGE | WM_DPICHANGED | WM_CLOSE => Some("cancel"),
        WM_TIMER if wp.0 == 1 => BAR.with(|s| {
            let g = s.borrow();
            let b = g.as_ref()?;
            (!b.edit.ink.dirty() && b.edit.label.is_none()).then_some("cancel")
        }),
        WM_ACTIVATE if wp.0 & 0xffff == 0 => Some("cancel"),
        WM_KEYDOWN if wp.0 == 27 => BAR.with(|s| {
            let mut g = s.borrow_mut();
            let b = g.as_mut()?;
            if b.edit.ink.dragging() {
                b.interrupt();
                if GetCapture() == win {
                    let _ = ReleaseCapture();
                }
            } else if b.edit.label.is_some() {
                b.end_label(false);
            } else if b.edit.active.take().is_some() {
                b.layout_options();
            } else {
                return Some("cancel");
            }
            None
        }),
        WM_KEYDOWN
            if GetKeyState(VK_CONTROL.0.into()) < 0
                && BAR.with(|s| s.borrow().as_ref().is_some_and(|b| !b.text_only))
                && matches!(wp.0, 83 | 89 | 90) =>
        {
            match wp.0 {
                83 => Some("save"),
                90 if GetKeyState(VK_SHIFT.0.into()) >= 0 => Some("undo"),
                _ => Some("redo"),
            }
        }
        WM_KEYDOWN if wp.0 == 13 || snip::copy_key(wp) => {
            BAR.with(|s| s.borrow().as_ref().filter(|b| !b.text_only).map(|_| "copy"))
        }
        WM_KEYDOWN | WM_KEYUP if wp.0 == VK_SHIFT.0 as usize => BAR.with(|s| {
            let mut g = s.borrow_mut();
            let b = g.as_mut()?;
            if b.edit.ink.dragging() && matches!(b.edit.active, Some("rect" | "arrow" | "ellipse"))
            {
                let mut pt = POINT::default();
                if GetCursorPos(&mut pt).is_ok() && ScreenToClient(win, &mut pt).as_bool() {
                    b.drag(pt.x, pt.y, false);
                }
            }
            None
        }),
        // Native EDIT children own text, input method and clipboard shortcuts.
        // Ignore key autorepeat so holding a shortcut cannot toggle the tool off.
        WM_KEYDOWN if lp.0 & (1 << 30) == 0 && GetKeyState(VK_CONTROL.0.into()) >= 0 => {
            BAR.with(|s| {
                let mut g = s.borrow_mut();
                let b = g
                    .as_mut()
                    .filter(|b| !b.text_only && b.edit.label.is_none())?;
                if (49..=51).contains(&wp.0) {
                    b.size_key(wp.0 - 49);
                    return None;
                }
                hotkey(wp.0)
            })
        }
        WM_DESTROY => {
            BAR.with(|s| s.borrow_mut().take_if(|b| b.win == win));
            None
        }
        _ => return DefWindowProcW(win, m, wp, lp),
    };
    if action == Some("reframe") {
        close(win, "reframe");
        return LRESULT(0);
    }
    if let Some(tool) = action {
        let next = BAR.with(|s| s.borrow_mut().as_mut()?.command(tool));
        if let Some(tool) = next {
            close(win, tool)
        }
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn double_click_skips_tools_edges_drag_and_ocr_but_accepts_painted_image() {
        let rect = |left, top, right, bottom| RECT {
            left,
            top,
            right,
            bottom,
        };
        let image = rect(0, 0, 400, 320);
        let pic = Shot {
            area: image,
            target: None,
            height: 320,
            pixels: vec![255; 400 * 320 * 4],
            long: false,
            annotated: false,
        };
        let edit = inline::Inline::new(&pic, rect(80, 220, 370, 255), 96, false);
        let mut bar = Bar {
            owner: HWND::default(),
            win: HWND::default(),
            image,
            veil: None,
            border: 4,
            tray: rect(20, 260, 390, 305),
            columns: 1,
            tools: vec![],
            colors: Colors {
                paper: 0,
                text: 0,
                accent: 0,
                muted: 0,
                on_accent: 0,
            },
            pic,
            text_only: false,
            highlighted: false,
            hover: None,
            pressed: None,
            grab: None,
            tap: None,
            edit,
        };
        assert!(!bar.double_click(100, 100));
        assert!(bar.copyable(100, 100));
        assert!(!bar.copyable(100, 280));
        assert!(!bar.copyable(399, 200));
        bar.text_only = true;
        assert!(!bar.copyable(100, 100));
        bar.text_only = false;
        bar.edit.active = Some("label");
        assert!(!bar.copyable(100, 100));
        bar.edit.active = Some("pen");
        assert!(!bar.copyable(100, 240));
        let pen = ink::Brush {
            tool: ink::Tool::Pen,
            color: 0xff,
            size: 5,
        };
        bar.edit.ink.begin((30, 40));
        assert!(!bar.copyable(100, 100));
        bar.edit.ink.drag(&mut bar.pic.pixels, (200, 200), pen);
        assert!(bar.edit.ink.commit());
        assert!(bar.copyable(100, 100));
        let original = bar.pic.pixels.clone();
        bar.edit.ink.begin((100, 100));
        bar.edit.ink.drag(&mut bar.pic.pixels, (100, 100), pen);
        bar.tap = Some(CopyTap {
            x: 100,
            y: 100,
            added: bar.edit.ink.commit(),
        });
        assert!(bar.pic.pixels != original);
        assert!(bar.double_click(101, 100));
        assert!(bar.pic.pixels == original);
        assert!(!bar.double_click(101, 100));
    }
    #[test]
    fn shortcuts_and_history_buttons_match_ink_tools() {
        let tools = commands(false, true, true);
        for (&k, &(name, _)) in b"ROAPTNMB".iter().zip(tools.iter().skip(1)) {
            assert_eq!(hotkey(k as usize), Some(name));
        }
        assert_eq!(hotkey(49), None);
        assert_eq!(hotkey(0x152), None);
        let mut mirror = Glyph::new("undo", 23);
        for row in mirror.mask.chunks_exact_mut(23) {
            row.reverse();
        }
        assert_eq!(Glyph::new("redo", 23).mask, mirror.mask);
    }
    #[test]
    fn toolbar_masks_and_hit_targets_match_every_command() {
        for (text_only, ocr, scroll) in [
            (true, true, false),
            (false, true, true),
            (false, false, true),
            (false, true, false),
            (false, false, false),
        ] {
            let items = commands(text_only, ocr, scroll);
            assert_eq!(items.iter().any(|&(key, _)| key == "ocr"), text_only || ocr);
            assert_eq!(items.iter().any(|&(key, _)| key == "scroll"), !text_only);
            assert_eq!(
                items.last().unwrap().0,
                if text_only { "cancel" } else { "copy" }
            );
            for (w, h) in [(540, 46), (640, 92), (768, 138), (1280, 230)] {
                let cols = columns(items.len(), w, h);
                let t = RECT {
                    left: 0,
                    top: 0,
                    right: w.min((cols as i32 * 44 + 12) * h / 46),
                    bottom: (h * items.len().div_ceil(cols) as i32).min(720),
                };
                let tools = arrange(t, cols, &items);
                assert_eq!(tools.len(), items.len());
                for (i, tool) in tools.iter().enumerate() {
                    let a = tool.rect;
                    let x = (a.left + a.right) / 2;
                    let y = (a.top + a.bottom) / 2;
                    assert!(contains(t, x, y));
                    assert_eq!(tool.action, items[i].0);
                    assert_eq!(tool.tip.last(), Some(&0));
                    assert!(tool.glyph.side <= (a.right - a.left).min(a.bottom - a.top));
                    assert!(tool.glyph.mask.iter().any(|&a| a > 200));
                    assert!(tool.glyph.mask.iter().any(|&a| a > 0 && a < 255));
                    assert_eq!(
                        tool.separator.is_some(),
                        !i.is_multiple_of(cols) && group(items[i - 1].0) != group(tool.action)
                    );
                    assert_eq!(
                        tools
                            .iter()
                            .filter(|other| contains(other.rect, x, y))
                            .count(),
                        1
                    );
                }
            }
        }
    }
    #[test]
    fn anchor_prefers_below_then_above_the_right_edge() {
        let work = RECT {
            left: -1920,
            top: -100,
            right: 0,
            bottom: 940,
        };
        for (bottom, below) in [(730, true), (930, false)] {
            let selection = RECT {
                left: -1280,
                top: 230,
                right: -120,
                bottom,
            };
            let bar = position(work, selection, 810, 69);
            assert_eq!(bar.right, selection.right);
            if below {
                assert!(bar.top > selection.bottom)
            } else {
                assert!(bar.bottom < selection.top)
            }
        }
    }
    #[test]
    fn all_buttons_remain_clickable_on_a_narrow_display() {
        for width in [640, 768, 1080, 1920] {
            for dpi in [96, 120, 144, 168, 192, 240, 288, 384, 480] {
                let cols = columns(12, width, 46 * dpi / 96);
                let t = RECT {
                    left: 0,
                    right: width,
                    top: 0,
                    bottom: (46 * dpi / 96 * 12usize.div_ceil(cols) as i32).min(720),
                };
                for i in 0..12 {
                    let r = button_rect(t, 12, cols, i);
                    let x = (r.left + r.right) / 2;
                    let y = (r.top + r.bottom) / 2;
                    assert!(contains(t, x, y));
                    for j in 0..12 {
                        assert_eq!(contains(button_rect(t, 12, cols, j), x, y), i == j);
                    }
                }
            }
        }
    }
    #[test]
    fn bar_stays_on_the_chosen_monitor() {
        for work in [
            RECT {
                left: -3840,
                top: -380,
                right: 0,
                bottom: 1600,
            },
            RECT {
                left: 0,
                top: 0,
                right: 800,
                bottom: 520,
            },
        ] {
            for size in [1, 2, 3, 4] {
                let w = (size * 540).min(work.right - work.left);
                let h = size * 46;
                for r in [work, shifted(work, 400, 120), shifted(work, -400, -700)] {
                    let t = position(work, r, w, h);
                    assert!(
                        t.left >= work.left
                            && t.right <= work.right
                            && t.top >= work.top
                            && t.bottom <= work.bottom
                    );
                }
            }
        }
    }
}
