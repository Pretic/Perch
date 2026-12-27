//! Selection-local editing. No WebView is created until OCR or long capture.
use super::*;
use ink::{Brush, Ink, Tool as Mode};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
const PALETTE: [u32; 7] = [
    0x005757ff, 0x00ffac18, 0x0040bd0a, 0x0016c9ff, 0x0063584c, 0xffffff, 0x0026211a,
];
pub(super) const NOTICE: usize = 2;
pub(super) const SAVE: usize = 3;
pub(super) struct Inline {
    pub active: Option<&'static str>,
    pub ink: Ink,
    pub label: Option<text::Text>,
    pub saving: Option<mpsc::Receiver<Result<bool>>>,
    pub note: String,
    pub pop: RECT,
    slot: RECT,
    pub hot: Option<usize>,
    badge: Option<(usize, Vec<u8>)>,
    dpi: i32,
    pub size: usize,
    pub sliding: bool,
    pub width: i32,
    pub color: usize,
}
pub(super) fn pop_rect(work: RECT, bar: RECT, image: RECT, (w, h): (i32, i32)) -> RECT {
    let width = w.min(work.right - work.left);
    let height = h.min(work.bottom - work.top);
    let gap = (height / 6).max(2);
    let left = ((bar.left + bar.right - width) / 2).clamp(work.left, work.right - width);
    let above = bar.top - height - gap;
    let below = bar.bottom + gap;
    let top = if (bar.bottom < image.top && above >= work.top) || below + height > work.bottom {
        above
    } else {
        below
    };
    let top = top.clamp(work.top, work.bottom - height);
    RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}
fn tool(action: &str) -> Option<Mode> {
    Some(match action {
        "rect" => Mode::Rect,
        "ellipse" => Mode::Ellipse,
        "pen" => Mode::Pen,
        "arrow" => Mode::Arrow,
        "label" => Mode::Text,
        "cover" => Mode::Cover,
        "mosaic" => Mode::Mosaic,
        _ => return None,
    })
}
impl Inline {
    pub fn new(pic: &Shot, pop: RECT, dpi: u32, text_only: bool) -> Self {
        Self {
            active: None,
            label: None,
            ink: if text_only {
                Ink::new(1, 1)
            } else {
                Ink::new(pic.width(), pic.height)
            },
            saving: None,
            note: String::new(),
            pop,
            slot: pop,
            hot: None,
            badge: None,
            dpi: dpi.clamp(96, 480) as i32,
            size: 1,
            sliding: false,
            width: 4,
            color: 0,
        }
    }
    pub fn color(&self) -> u32 {
        PALETTE[self.color]
    }
    fn em(&self) -> i32 {
        ([15, 21, 30][self.size] * self.dpi + 48) / 96
    }
    fn brush(&self) -> Option<Brush> {
        Some(Brush {
            tool: tool(self.active?)?,
            color: self.color(),
            size: self.width,
        })
    }
    fn fine(&self) -> bool {
        matches!(
            self.active,
            Some("rect" | "ellipse" | "arrow" | "pen" | "mosaic")
        )
    }
    fn preset(&self, i: usize) -> bool {
        if self.fine() {
            self.width == [2, 4, 8][i]
        } else {
            self.size == i
        }
    }
    fn choose_size(&mut self, i: usize) {
        self.size = i;
        if self.fine() {
            self.width = [2, 4, 8][i]
        }
    }
    fn slider(&self) -> Option<RECT> {
        if !self.fine() || !self.note.is_empty() {
            return None;
        }
        let r = self.pop;
        let h = r.bottom - r.top;
        let left = r.right - (r.right - r.left) * 5 / (self.cells() as i32 + 6) + h / 5;
        let right = r.right - h;
        (right - left >= 24).then_some(RECT { left, right, ..r })
    }
    fn cells(&self) -> usize {
        match self.active {
            Some("mosaic") => 3,
            Some("cover") => 7,
            _ => 10,
        }
    }
    fn cell(&self, i: usize) -> RECT {
        let mut r = self.pop;
        if let Some(track) = self.slider() {
            r.right = track.left - (r.bottom - r.top) / 5;
        }
        let pad = ((r.bottom - r.top) / 7).min((r.right - r.left) / 12);
        let split = if self.cells() == 10 { pad * 2 } else { 0 };
        let stride = r.right - r.left - 2 * pad - split;
        let edge = |k| r.left + pad + stride * k as i32 / self.cells() as i32;
        let offset = if i < 3 { 0 } else { split };
        RECT {
            left: edge(i) + offset,
            right: edge(i + 1) + offset,
            ..r
        }
    }
    pub fn hit(&self, x: i32, y: i32) -> Option<usize> {
        if self.active.is_none() || !self.note.is_empty() || !contains(self.pop, x, y) {
            return None;
        }
        (0..self.cells()).find(|&i| contains(self.cell(i), x, y))
    }
    pub fn popup(&self) -> bool {
        self.active.is_some() || !self.note.is_empty()
    }
}
impl Bar {
    pub(super) unsafe fn repaint(&self) {
        let _ = InvalidateRect(Some(self.win), None, false);
    }
    pub(super) unsafe fn layout_options(&mut self) {
        // Align the small palette with its active tool. Keep the popover inside
        // the original window, including wrapped bars and negative monitors.
        let edit = &mut self.edit;
        edit.hot = None;
        edit.pop = edit.slot;
        if let Some(tool) = self
            .tools
            .iter()
            .find(|t| edit.active == Some(t.action) && edit.note.is_empty())
        {
            let width = ((edit.slot.right - edit.slot.left)
                * (edit.cells() as i32 + if edit.fine() { 6 } else { 1 })
                / 16)
                .max(1);
            let center = (tool.rect.left + tool.rect.right) / 2;
            edit.pop.left = (center - width / 2).clamp(
                self.tray.left.min(edit.slot.left),
                self.tray.right.max(edit.slot.right) - width,
            );
            edit.pop.right = edit.pop.left + width;
        }
        let _ = clip(
            self.win,
            self.image,
            self.tray,
            self.border,
            self.text_only,
            self.edit.popup().then_some(self.edit.pop),
        );
        self.repaint();
    }
    pub(super) unsafe fn notice(&mut self, message: &str) {
        self.edit.note = message.to_owned();
        self.layout_options();
        let _ = SetTimer(Some(self.win), NOTICE, 2600, None);
    }
    pub(super) unsafe fn options(&self, dc: HDC) {
        let edit = &self.edit;
        if !edit.popup() {
            return;
        }
        let r = edit.pop;
        let h = r.bottom - r.top;
        let paper = self.colors.paper;
        let rule = if paper == 0x372b1f {
            0x675745
        } else {
            0xe3ddd7
        };
        let round = |rect, bg, rad| smooth(dc, rect, bg, rad, paper);
        fill(dc, r, rule);
        smooth(dc, padded(r, -1), paper, (h / 3 - 2).max(1), rule);
        let font = CreateFontW(
            -(h * 4 / 10).max(10),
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
        let _ = SetBkMode(dc, TRANSPARENT);
        let caption = |message: &str, mut rect: RECT, color: u32| {
            SetTextColor(dc, COLORREF(color));
            let _ = DrawTextW(
                dc,
                &mut message.encode_utf16().collect::<Vec<_>>(),
                &mut rect,
                DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        };
        if !edit.note.is_empty() {
            caption(&edit.note, padded(r, -3), self.colors.text)
        } else {
            if edit.cells() == 10 {
                let x = (edit.cell(2).right + edit.cell(3).left) / 2;
                fill(
                    dc,
                    RECT {
                        left: x,
                        right: x + (h / 40).max(1),
                        top: r.top + h / 4,
                        bottom: r.bottom - h / 4,
                    },
                    rule,
                );
            }
            if let Some(track) = edit.slider() {
                let mid = (track.top + track.bottom) / 2;
                let x = track.left + ((track.right - track.left) * (edit.width - 1) + 11) / 23;
                let v = (h / 24).max(1);
                let bar = RECT {
                    top: mid - v,
                    bottom: mid + v,
                    ..track
                };
                round(bar, rule, 2 * v);
                round(RECT { right: x, ..bar }, self.colors.accent, 2 * v);
                let k = (h / 6).max(3);
                let dot = RECT {
                    left: x - k,
                    right: x + k,
                    top: mid - k,
                    bottom: mid + k,
                };
                round(dot, self.colors.accent, k * 2);
                smooth(
                    dc,
                    padded(dot, -(k / 2).max(1)),
                    paper,
                    k * 2,
                    self.colors.accent,
                );
                caption(
                    &edit.width.to_string(),
                    RECT {
                        left: track.right + h / 6,
                        right: r.right - h / 10,
                        ..track
                    },
                    self.colors.text,
                );
            }
            for i in 0..edit.cells() {
                let cell = edit.cell(i);
                if edit.hot == Some(i) {
                    round(
                        RECT {
                            top: cell.top + h / 8,
                            bottom: cell.bottom - h / 8,
                            ..cell
                        },
                        self.colors.muted,
                        h / 3,
                    );
                }
                let mid = (cell.left + cell.right) / 2;
                let radius = ((cell.right - cell.left).min(h) * 3 / 10).max(1);
                let y = (r.top + r.bottom) / 2;
                let outer = |n| RECT {
                    left: mid - n,
                    top: y - n,
                    right: mid + n,
                    bottom: y + n,
                };
                if i < 3 && edit.active != Some("cover") {
                    if edit.preset(i) {
                        round(outer(h * 3 / 10), self.colors.muted, h / 4)
                    }
                    if matches!(edit.active, Some("label" | "step")) {
                        caption(
                            ["小", "中", "大"][i],
                            cell,
                            if edit.preset(i) {
                                self.colors.accent
                            } else {
                                self.colors.text
                            },
                        );
                    } else {
                        let size = (h * [5, 10, 15][i] / 100).max(2);
                        round(
                            outer(size),
                            if edit.preset(i) {
                                self.colors.accent
                            } else {
                                self.colors.text
                            },
                            h,
                        );
                    }
                } else {
                    let index = if edit.active == Some("cover") {
                        i
                    } else {
                        i - 3
                    };
                    if index == edit.color {
                        round(outer(radius + h / 10), self.colors.accent, h);
                        round(outer(radius + h / 16), paper, h);
                    }
                    round(outer(radius), rule, h);
                    round(outer((radius - 1).max(1)), PALETTE[index], h);
                }
            }
        }
        SelectObject(dc, old);
        let _ = DeleteObject(font.into());
    }
    pub(super) unsafe fn end_label(&mut self, accept: bool) -> bool {
        let color = self.edit.color();
        if let Some(edit) = self.edit.label.as_mut() {
            if accept {
                if let Err(e) = edit.commit(&mut self.edit.ink, &mut self.pic.pixels, color) {
                    self.notice(&e.to_string());
                    return false;
                }
            }
            self.edit.label.take();
            let _ = SetFocus(Some(self.win));
            self.repaint();
        }
        true
    }
    pub(super) unsafe fn drag(&mut self, x: i32, y: i32, finish: bool) {
        let mut pos = (x - self.image.left, y - self.image.top);
        if let Some((side, digits)) = &self.edit.badge {
            let color = self.edit.color();
            self.edit
                .ink
                .step(&mut self.pic.pixels, pos, color, *side, digits);
        } else if let Some(brush) = self.edit.brush() {
            if GetKeyState(VK_SHIFT.0.into()) < 0 {
                pos = self.edit.ink.constrained(pos, brush.tool);
            }
            if finish {
                self.edit.ink.drag(&mut self.pic.pixels, pos, brush);
            } else {
                self.edit.ink.preview(&mut self.pic.pixels, pos, brush);
            }
        }
        let _ = InvalidateRect(Some(self.win), Some(&self.image), false);
        if finish {
            let added = self.edit.ink.commit();
            if let Some(tap) = &mut self.tap {
                tap.added = added;
            }
            self.edit.badge = None;
            let _ = InvalidateRect(Some(self.win), Some(&self.tray), false);
        }
    }
    pub(super) unsafe fn slide(&mut self, x: i32) {
        if let Some(track) = self.edit.slider() {
            let w = track.right - track.left;
            self.edit.width = 1 + ((x - track.left).clamp(0, w) * 23 + w / 2) / w;
            let _ = InvalidateRect(Some(self.win), Some(&self.edit.pop), false);
        }
    }
    pub(super) unsafe fn press(&mut self, x: i32, y: i32) {
        if self.edit.popup() && contains(self.edit.pop, x, y) {
            if !self.edit.note.is_empty() {
                self.edit.note.clear();
                self.layout_options();
                return;
            }
            if let Some(track) = self.edit.slider() {
                let margin = (track.bottom - track.top) / 6;
                if x >= track.left - margin && x <= track.right + margin {
                    SetCapture(self.win);
                    self.edit.sliding = GetCapture() == self.win;
                    self.slide(x);
                    return;
                }
            }
            if let Some(i) = self.edit.hit(x, y) {
                if self.edit.active == Some("cover") {
                    self.edit.color = i
                } else if i < 3 {
                    self.edit.choose_size(i)
                } else {
                    self.edit.color = i - 3
                }
                let em = self.edit.em();
                if let Some(label) = self.edit.label.as_mut() {
                    let _ = label.style(em);
                    let _ = SetFocus(Some(label.hwnd));
                }
                let _ = InvalidateRect(Some(self.win), Some(&self.edit.pop), false);
            }
            return;
        }
        if self.text_only || !contains(self.image, x, y) || contains(self.tray, x, y) {
            return;
        }
        if self.edit.label.is_some() {
            self.end_label(true);
            return;
        }
        if self.edit.active == Some("label") {
            match text::Text::open(self.win, self.image, x, y, self.edit.em()) {
                Ok(child) => self.edit.label = Some(child),
                Err(e) => self.notice(&e.to_string()),
            }
        } else if self.edit.active.is_some() {
            let badge = if self.edit.active == Some("step") {
                let radius = ([12, 16, 22][self.edit.size] * self.edit.dpi + 48) / 96;
                let side = (radius as usize * 2)
                    .min(self.pic.width())
                    .min(self.pic.height);
                match text::number(self.edit.ink.next_step(), side as i32) {
                    Ok(digits) => Some((side, digits)),
                    Err(e) => {
                        self.notice(&e.to_string());
                        return;
                    }
                }
            } else {
                None
            };
            SetCapture(self.win);
            if GetCapture() == self.win {
                self.edit.badge = badge;
                self.edit
                    .ink
                    .begin((x - self.image.left, y - self.image.top));
                self.drag(x, y, false);
            }
        }
    }
    pub(super) unsafe fn size_key(&mut self, i: usize) {
        let edit = &mut self.edit;
        if edit.active.is_some()
            && edit.active != Some("cover")
            && !edit.ink.dragging()
            && edit.label.is_none()
            && edit.saving.is_none()
            && edit.note.is_empty()
            && i < 3
        {
            edit.choose_size(i);
            let _ = InvalidateRect(Some(self.win), Some(&edit.pop), false);
        }
    }
    pub(super) unsafe fn interrupt(&mut self) {
        self.grab = None;
        self.edit.sliding = false;
        if self.edit.ink.dragging() {
            self.edit.badge = None;
            self.edit.ink.cancel(&mut self.pic.pixels);
            self.repaint()
        }
    }
    unsafe fn save(&mut self) -> Result<()> {
        let out = Export::from_bgra(self.pic.width(), self.pic.height, &self.pic.pixels, "save")?;
        let (tx, rx) = mpsc::channel();
        let key = self.win.0 as isize;
        ensure!(
            SetTimer(Some(self.win), SAVE, 100, None) != 0,
            "保存初始化失败"
        );
        thread::Builder::new()
            .name("perch-save-selection".into())
            .spawn(move || {
                let _ = tx.send(shot_export::finish(&out, key));
            })?;
        self.edit.saving = Some(rx);
        if let Some(panel) = find(self.owner) {
            panel.saving.set(true);
        }
        Ok(())
    }
    pub(super) unsafe fn saved(&mut self) -> Option<&'static str> {
        let result = match self.edit.saving.as_ref()?.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(_) => Err(anyhow::anyhow!("保存失败，请重试")),
        };
        let _ = KillTimer(Some(self.win), SAVE);
        self.edit.saving = None;
        if let Some(panel) = find(self.owner) {
            panel.saving.set(false);
        }
        match result {
            Ok(true) => return Some("saved"),
            Ok(false) => {}
            Err(e) => self.notice(&e.to_string()),
        }
        let _ = SetForegroundWindow(self.win);
        None
    }
    pub(super) unsafe fn command(&mut self, a: &'static str) -> Option<&'static str> {
        if self.edit.saving.is_some() {
            return None;
        }
        if a == "cancel" {
            return Some("cancel");
        }
        if self.edit.ink.dragging() {
            return None;
        }
        if a == "redo" && (!self.edit.ink.can_redo() || self.edit.label.is_some()) {
            return None;
        }
        if !self.end_label(true) {
            return None;
        }
        self.edit.note.clear();
        if tool(a).is_some() || a == "step" {
            self.edit.active = if self.edit.active == Some(a) {
                None
            } else {
                Some(a)
            };
            self.layout_options();
        } else if a == "undo" || a == "redo" {
            self.edit.ink.undo(&mut self.pic.pixels, a == "redo");
            self.layout_options();
        } else if a == "save" {
            if let Err(e) = self.save() {
                let _ = KillTimer(Some(self.win), SAVE);
                self.notice(&e.to_string())
            }
        } else if a == "scroll" && self.edit.ink.dirty() {
            self.notice("请撤销全部标注或重截后再拼接");
        } else if a == "scroll" && !scrollable(self.pic.width(), self.pic.height) {
            self.notice("请框选至少 64 × 96 像素");
        } else {
            return Some(a);
        }
        None
    }
}
