//! Desktop notes use native controls. No additional WebView, daemon or model.
//! All HWND access runs on the host STA. Never borrow the window map across
//! calls which may pump messages (menus, edit controls and window changes).
use super::*;
use crate::notes::{Note, Store, LIMIT};
use windows::Win32::{
    Graphics::Gdi::*,
    UI::{
        Controls::{DRAWITEMSTRUCT, EM_REPLACESEL, EM_SETLIMITTEXT, EM_SETSEL, ODS_SELECTED},
        Input::KeyboardAndMouse::{GetKeyState, SetFocus, VK_CONTROL, VK_MENU},
        Shell::{DefSubclassProc, SetWindowSubclass},
    },
};
const CLASSNAME: PCWSTR = w!("Perch.Sticky");
const SAVE: usize = 5;
const BODY: usize = 100;
const NEW: usize = 101;
const LIST: usize = 102;
const PIN: usize = 103;
const MORE: usize = 104;
const CLOSE: usize = 105;
const NAME: PCWSTR = w!("Perch · 桌面便签");
const MAX_OPEN: usize = 32;
const BUTTONS: [(usize, PCWSTR); 5] = [
    (NEW, w!("新建便签")),
    (LIST, w!("便签列表")),
    (PIN, w!("切换置顶")),
    (MORE, w!("更多操作")),
    (CLOSE, w!("收起便签")),
];
thread_local! {
    static OPEN: RefCell<Vec<Rc<Card>>>=const{RefCell::new(Vec::new())};
}
fn cards() -> Vec<Rc<Card>> {
    OPEN.with(|set| set.borrow().clone())
}
fn find(hwnd: HWND) -> Option<Rc<Card>> {
    OPEN.with(|set| set.borrow().iter().find(|n| n.win == hwnd).cloned())
}
fn store(h: &Host) -> Result<Store> {
    Ok(Store::at(&crate::data_dir::root(h.app.installed)?))
}
fn enabled(h: &Host) -> bool {
    !h.app.stop.load(Ordering::Acquire) && h.app.settings.lock().unwrap().tool_notes
}
pub(super) unsafe fn launch(h: &Host, new: bool) -> Result<()> {
    ensure!(enabled(h), "请先在「设置 → 小工具」启用桌面便签并保存");
    let db = store(h)?;
    if !new {
        if let Some(c) = cards().last() {
            c.show();
            return Ok(());
        }
        if let Some(item) = db.list()?.into_iter().find(|n| !n.state.archived) {
            return open(h, db.clone(), db.load(&item.id)?, true);
        }
    }
    create(h, &db, false, "")
}
unsafe fn create(h: &Host, db: &Store, md: bool, body: &str) -> Result<()> {
    ensure!(enabled(h), "请先启用桌面便签");
    ensure!(cards().len() < MAX_OPEN, "已打开 32 张便签，请先收起几张");
    open(h, db.clone(), db.create(md, body)?, true)
}
pub(super) unsafe fn restore(h: &Host) {
    if !enabled(h) {
        return;
    }
    let Ok(db) = store(h) else { return };
    let Ok(rows) = db.list() else { return };
    // Rebuild activation order without stealing foreground focus.
    let opened: Vec<_> = rows
        .into_iter()
        .filter(|n| n.state.visible && !n.state.archived)
        .take(MAX_OPEN)
        .collect();
    for item in opened.into_iter().rev() {
        if let Ok(note) = db.load(&item.id) {
            let _ = open(h, db.clone(), note, false);
        }
    }
}
pub(super) unsafe fn refresh() {
    for c in cards() {
        c.restyle();
    }
}
pub(super) unsafe fn save_all() -> bool {
    let mut ok = true;
    for c in cards() {
        if c.flush().is_err() {
            ok = false
        }
    }
    ok
}
pub(super) unsafe fn shutdown() {
    save_all();
    for c in cards() {
        let _ = DestroyWindow(c.win);
    }
}
#[derive(Clone, Copy)]
struct Palette {
    paper: COLORREF,
    bar: COLORREF,
    ink: COLORREF,
    accent: COLORREF,
}
fn rgb(n: u32) -> COLORREF {
    COLORREF(((n & 255) << 16) | (n & 0xff00) | ((n >> 16) & 255))
}
fn palette(colour: u8) -> Palette {
    let theme = host()
        .map(|h| h.app.appearance.current().name())
        .unwrap_or("mint");
    let dark = theme == "night";
    let chosen = if colour != 0 {
        colour
    } else {
        match theme {
            "cloud" => 3,
            "neon" => 4,
            "auto" => [1, 3, 2, 5, 4][crate::appearance::local_phase()],
            _ => 2,
        }
    };
    let (paper, bar, ink, accent) = match (dark, chosen) {
        (true, 1) => (0x312d24, 0x473e29, 0xfff4d6, 0xffdb8f),
        (true, 3) => (0x1c293b, 0x263d59, 0xe6f4ff, 0x9eceff),
        (true, 4) => (0x29253d, 0x42375b, 0xf6efff, 0xe6cbff),
        (true, 5) => (0x36272c, 0x52323c, 0xffedef, 0xffb6c7),
        (true, _) => (0x1b2b31, 0x253e44, 0xe6f8f6, 0x9cecd4),
        (_, 1) => (0xfffae9, 0xffedb8, 0x3e3321, 0x805716),
        (_, 3) => (0xf1f7ff, 0xd8e8ff, 0x193552, 0x26558d),
        (_, 4) => (0xf8f5ff, 0xe9e0ff, 0x322c50, 0x5b488b),
        (_, 5) => (0xfff5f7, 0xffdfe6, 0x482e3a, 0x91394c),
        _ => (0xf1fbf7, 0xd6f2e8, 0x1f3a36, 0x246553),
    };
    Palette {
        paper: rgb(paper),
        bar: rgb(bar),
        ink: rgb(ink),
        accent: rgb(accent),
    }
}
struct Card {
    win: HWND,
    edit: HWND,
    db: Store,
    note: RefCell<Note>,
    colours: Cell<Palette>,
    brush: Cell<HBRUSH>,
    font: Cell<HFONT>,
    small: Cell<HFONT>,
    mark: Cell<HFONT>,
    dirty: Cell<bool>,
    armed: Cell<bool>,
    ready: Cell<bool>,
    composing: Cell<bool>,
    busy: Cell<bool>,
    status: Cell<&'static str>,
}
impl Drop for Card {
    fn drop(&mut self) {
        unsafe {
            for f in [self.font.get(), self.small.get(), self.mark.get()] {
                if !f.is_invalid() {
                    let _ = DeleteObject(f.into());
                }
            }
            if !self.brush.get().is_invalid() {
                let _ = DeleteObject(self.brush.get().into());
            }
        }
    }
}
fn px(hwnd: HWND, n: i32) -> i32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.clamp(96, 768);
    (n * dpi as i32 + 48) / 96
}
unsafe fn font(size: i32, weight: i32) -> HFONT {
    CreateFontW(
        -size,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        CLEARTYPE_QUALITY,
        0,
        w!("Microsoft YaHei UI"),
    )
}
unsafe fn fill(dc: HDC, r: RECT, col: COLORREF) {
    let br = CreateSolidBrush(col);
    if !br.is_invalid() {
        FillRect(dc, &r, br);
        let _ = DeleteObject(br.into());
    }
}
unsafe fn label(
    dc: HDC,
    font: HFONT,
    colour: COLORREF,
    text: &str,
    mut r: RECT,
    align: DRAW_TEXT_FORMAT,
) {
    let old = SelectObject(dc, font.into());
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, colour);
    let mut line: Vec<_> = text.encode_utf16().collect();
    DrawTextW(
        dc,
        &mut line,
        &mut r,
        DT_NOPREFIX | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | align,
    );
    SelectObject(dc, old);
}
impl Card {
    unsafe fn show(&self) {
        let _ = ShowWindow(self.win, SW_RESTORE);
        let _ = SetForegroundWindow(self.win);
        let _ = SetFocus(Some(self.edit));
    }
    unsafe fn restyle(&self) {
        let c = palette(self.note.borrow().state.colour);
        self.colours.set(c);
        let old = self.brush.replace(CreateSolidBrush(c.paper));
        if !old.is_invalid() {
            let _ = DeleteObject(old.into());
        }
        self.repaint();
    }
    unsafe fn repaint(&self) {
        let _ = InvalidateRect(Some(self.win), None, false);
        let _ = InvalidateRect(Some(self.edit), None, true);
        for (id, _) in BUTTONS {
            if let Ok(b) = GetDlgItem(Some(self.win), id as i32) {
                let _ = InvalidateRect(Some(b), None, true);
            }
        }
    }
    unsafe fn fonts(&self) {
        for (slot, n, weight) in [
            (&self.font, 16, 400),
            (&self.small, 12, 400),
            (&self.mark, 19, 500),
        ] {
            let f = font(px(self.win, n), weight);
            if f.is_invalid() {
                continue;
            }
            let old = slot.replace(f);
            if n == 16 {
                SendMessageW(
                    self.edit,
                    WM_SETFONT,
                    Some(WPARAM(f.0 as usize)),
                    Some(LPARAM(1)),
                );
            }
            if !old.is_invalid() {
                let _ = DeleteObject(old.into());
            }
        }
    }
    unsafe fn layout(&self) {
        let mut r = RECT::default();
        if GetClientRect(self.win, &mut r).is_err() || IsIconic(self.win).as_bool() {
            return;
        }
        let d = |n| px(self.win, n);
        for (id, _) in BUTTONS {
            if let Ok(button) = GetDlgItem(Some(self.win), id as i32) {
                let (x, w) = match id {
                    NEW => (d(6), d(33)),
                    LIST => (d(40), d(44)),
                    PIN => (r.right - d(145), d(65)),
                    MORE => (r.right - d(78), d(36)),
                    _ => (r.right - d(42), d(36)),
                };
                let _ = MoveWindow(button, x, d(5), w, d(32), true);
            }
        }
        let _ = MoveWindow(
            self.edit,
            d(15),
            d(54),
            (r.right - d(27)).max(1),
            (r.bottom - d(86)).max(1),
            true,
        );
        self.repaint();
    }
    unsafe fn paint(&self) {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(self.win, &mut ps);
        let colours = self.colours.get();
        let mut r = RECT::default();
        let _ = GetClientRect(self.win, &mut r);
        let d = |n| px(self.win, n);
        fill(dc, r, colours.paper);
        fill(dc, RECT { bottom: d(42), ..r }, colours.bar);
        fill(
            dc,
            RECT {
                left: d(84),
                right: d(85),
                top: d(15),
                bottom: d(27),
            },
            colours.paper,
        );
        let foot = RECT {
            top: r.bottom - d(29),
            left: d(15),
            right: r.right - d(15),
            bottom: r.bottom - d(4),
        };
        let md = self.note.borrow().id.ends_with(".md");
        let state = self.status.get();
        let tone = if state.starts_with('未') || state.starts_with("已达") {
            rgb(0xc15447)
        } else {
            colours.accent
        };
        label(
            dc,
            self.small.get(),
            tone,
            state,
            RECT {
                right: foot.right - d(38),
                ..foot
            },
            DT_LEFT,
        );
        label(
            dc,
            self.small.get(),
            colours.accent,
            if md { "MD" } else { "TXT" },
            foot,
            DT_RIGHT,
        );
        let _ = EndPaint(self.win, &ps);
    }
    unsafe fn draw_button(&self, info: &DRAWITEMSTRUCT) {
        let c = self.colours.get();
        let (name, big) = match info.CtlID as usize {
            NEW => ("＋", true),
            LIST => ("列表", false),
            MORE => ("···", true),
            PIN => {
                if self.note.borrow().state.pin {
                    ("已置顶", false)
                } else {
                    ("置顶", false)
                }
            }
            _ => ("×", true),
        };
        let down = info.itemState.0 & ODS_SELECTED.0 != 0;
        fill(info.hDC, info.rcItem, if down { c.paper } else { c.bar });
        label(
            info.hDC,
            if big {
                self.mark.get()
            } else {
                self.small.get()
            },
            c.accent,
            name,
            info.rcItem,
            DT_CENTER,
        );
    }
    unsafe fn message(&self, text: &'static str) {
        self.status.set(text);
        let _ = InvalidateRect(Some(self.win), None, false);
    }
    unsafe fn input(&self) -> Result<String> {
        let n = GetWindowTextLengthW(self.edit);
        ensure!(n >= 0 && (n as usize) <= LIMIT, "便签超出长度限制");
        let mut buf = vec![0u16; n as usize + 1];
        let used = GetWindowTextW(self.edit, &mut buf);
        ensure!(used == n, "便签内容仍在更新");
        Ok(String::from_utf16(&buf[..n as usize])?)
    }
    unsafe fn edited(&self) {
        if !self.ready.get() {
            return;
        }
        self.dirty.set(true);
        self.message("正在编辑…");
        // Start once on the first edit, so continuous typing cannot defer
        // an autosave indefinitely. Only the dirty window owns a timer.
        if !self.armed.get() {
            self.armed
                .set(SetTimer(Some(self.win), SAVE, 600, None) != 0);
            if !self.armed.get() {
                let _ = self.flush();
            }
        }
    }
    unsafe fn flush(&self) -> Result<()> {
        if !self.ready.get() {
            return Ok(());
        }
        if self.armed.replace(false) {
            let _ = KillTimer(Some(self.win), SAVE);
        }
        let result = self.write();
        if result.is_err() {
            self.message("未保存，按 Ctrl+S 重试")
        }
        result
    }
    unsafe fn write(&self) -> Result<()> {
        let mut conflict = false;
        if self.dirty.get() {
            let text = self.input()?;
            conflict = self.db.save(&mut self.note.borrow_mut(), &text)?;
            self.dirty.set(false);
        }
        let mut rect = RECT::default();
        if !IsIconic(self.win).as_bool() && GetWindowRect(self.win, &mut rect).is_ok() {
            self.note.borrow_mut().state.rect = Some([
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
            ]);
        }
        {
            let n = self.note.borrow();
            self.db.remember(&n.id, n.state)?;
        }
        self.message(if conflict {
            "原文件已变化，已另存为新便签"
        } else {
            "已自动保存"
        });
        Ok(())
    }
    unsafe fn close(&self, archive: bool) -> Result<()> {
        self.flush()?;
        let mut state = self.note.borrow().state;
        state.visible = false;
        state.archived = archive;
        self.db.remember(&self.note.borrow().id, state)?;
        self.ready.set(false);
        DestroyWindow(self.win)?;
        Ok(())
    }
    unsafe fn pin(&self, pin: bool) -> Result<()> {
        SetWindowPos(
            self.win,
            Some(if pin { HWND_TOPMOST } else { HWND_NOTOPMOST }),
            0,
            0,
            0,
            0,
            SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE,
        )?;
        self.note.borrow_mut().state.pin = pin;
        self.repaint();
        self.flush()
    }
    unsafe fn menu(&self, list: bool) -> Result<()> {
        let menu = CreatePopupMenu()?;
        let mut entries = Vec::new();
        let selected = (|| -> Result<i32> {
            if list {
                let rows = self.db.list()?;
                let me = self.note.borrow().id.clone();
                AppendMenuW(menu, MF_STRING, 1, w!("新建便签\tCtrl+N"))?;
                AppendMenuW(menu, MF_STRING, 5, w!("打开便签文件夹"))?;
                for archived in [false, true] {
                    let group = rows.iter().filter(|n| n.state.archived == archived);
                    let mut section = false;
                    for n in group {
                        if !section {
                            AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
                            AppendMenuW(
                                menu,
                                MF_DISABLED | MF_GRAYED,
                                0,
                                if archived {
                                    w!("已归档 · 点击恢复")
                                } else {
                                    w!("我的便签")
                                },
                            )?;
                            section = true;
                        }
                        let id = 100 + entries.len();
                        if id >= 1100 {
                            break;
                        }
                        let title = self
                            .db
                            .title(&n.id)
                            .unwrap_or_else(|_| "无法读取的便签".to_owned());
                        let name = if n.id.ends_with(".md") {
                            format!("{title}   ·  MD")
                        } else {
                            title
                        };
                        AppendMenuW(
                            menu,
                            if n.id == me { MF_CHECKED } else { MF_STRING },
                            id,
                            &HSTRING::from(name),
                        )?;
                        entries.push(n.id.clone());
                    }
                }
            } else {
                AppendMenuW(menu, MF_STRING, 1, w!("新建 TXT 便签\tCtrl+N"))?;
                AppendMenuW(menu, MF_STRING, 2, w!("新建 Markdown 源文件"))?;
                AppendMenuW(menu, MF_STRING, 3, w!("插入待办\tCtrl+L"))?;
                AppendMenuW(menu, MF_STRING, 4, w!("立即保存\tCtrl+S"))?;
                AppendMenuW(menu, MF_STRING, 5, w!("打开便签文件夹"))?;
                AppendMenuW(menu, MF_STRING, 6, w!("用上一版新建便签"))?;
                AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
                let col = self.note.borrow().state.colour;
                for (i, name) in ["跟随 Perch", "暖杏", "薄荷", "云蓝", "浅紫", "玫瑰"]
                    .iter()
                    .enumerate()
                {
                    AppendMenuW(
                        menu,
                        if col as usize == i {
                            MF_CHECKED
                        } else {
                            MF_STRING
                        },
                        10 + i,
                        &HSTRING::from(*name),
                    )?;
                }
                AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
                AppendMenuW(menu, MF_STRING, 7, w!("放到桌面（取消置顶）"))?;
                AppendMenuW(menu, MF_STRING, 8, w!("归档到列表"))?;
                AppendMenuW(menu, MF_STRING, 9, w!("收起便签\tCtrl+W"))?;
            }
            let mut box_rect = RECT::default();
            let btn = GetDlgItem(Some(self.win), if list { LIST } else { MORE } as i32)?;
            GetWindowRect(btn, &mut box_rect)?;
            Ok(TrackPopupMenu(
                menu,
                TPM_NONOTIFY | TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN,
                box_rect.left,
                box_rect.bottom,
                None,
                self.win,
                None,
            )
            .0)
        })();
        let _ = DestroyMenu(menu);
        let chosen = selected?;
        if !self.ready.get() {
            return Ok(());
        }
        if chosen >= 100 {
            if let Some(id) = entries.get((chosen - 100) as usize) {
                let h = host().context("Perch 正在退出")?;
                open(&h, self.db.clone(), self.db.load(id)?, true)?;
            }
            return Ok(());
        }
        if chosen > 0 {
            self.command(chosen as usize)?;
        }
        Ok(())
    }
    unsafe fn command(&self, id: usize) -> Result<()> {
        match id {
            1 | 2 | 6 | NEW => {
                let h = host().context("Perch 正在退出")?;
                if id == 6 {
                    let key = self.note.borrow().id.clone();
                    create(&h, &self.db, key.ends_with(".md"), &self.db.previous(&key)?)?;
                } else {
                    create(&h, &self.db, id == 2, "")?
                }
            }
            3 => {
                let todo = if self.note.borrow().id.ends_with(".md") {
                    w!("- [ ] ")
                } else {
                    w!("☐ ")
                };
                SendMessageW(
                    self.edit,
                    EM_REPLACESEL,
                    Some(WPARAM(1)),
                    Some(LPARAM(todo.0 as isize)),
                );
            }
            4 => self.flush()?,
            5 => open_path(self.db.path(), false)?,
            7 => {
                self.pin(false)?;
                SetWindowPos(
                    self.win,
                    Some(HWND_BOTTOM),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOMOVE,
                )?;
                return Ok(());
            }
            8 => return self.close(true),
            9 | CLOSE => return self.close(false),
            PIN => {
                let pin = !self.note.borrow().state.pin;
                self.pin(pin)?
            }
            LIST | MORE => {
                self.flush()?;
                self.menu(id == LIST)?;
            }
            10..=15 => {
                self.note.borrow_mut().state.colour = (id - 10) as u8;
                self.restyle();
                self.flush()?;
            }
            _ => {}
        }
        if self.ready.get() && GetForegroundWindow() == self.win {
            let _ = SetFocus(Some(self.edit));
        }
        Ok(())
    }
    unsafe fn action(&self, id: usize) {
        if !self.ready.get() || self.busy.replace(true) {
            return;
        }
        if let Err(err) = self.command(id) {
            MessageBoxW(
                Some(self.win),
                &HSTRING::from(format!("{err:#}")),
                NAME,
                MB_OK | MB_ICONWARNING,
            );
        }
        self.busy.set(false);
    }
}

unsafe fn open(h: &Host, db: Store, mut note: Note, focus: bool) -> Result<()> {
    let active = cards();
    if let Some(c) = active.iter().find(|c| c.note.borrow().id == note.id) {
        if focus {
            c.show()
        }
        return Ok(());
    }
    ensure!(active.len() < MAX_OPEN, "已打开 32 张便签，请先收起几张");
    let instance: HINSTANCE = GetModuleHandleW(None)?.into();
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(note_proc),
        hInstance: instance,
        lpszClassName: CLASSNAME,
        hIcon: h.icon,
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        ..Default::default()
    });
    let area = work_area(h.hwnd);
    let (width, height) = size_for(h.hwnd, 360, 315);
    let shift = px(h.hwnd, (active.len() % 7) as i32 * 22);
    let [x, y, width, height] = note
        .state
        .rect
        .filter(|&[x, y, w, h]| {
            x.unsigned_abs() < 250000
                && y.unsigned_abs() < 250000
                && (200..=16384).contains(&w)
                && (140..=16384).contains(&h)
        })
        .unwrap_or([
            area.left + (area.right - area.left - width) / 2 + shift,
            area.top + (area.bottom - area.top - height) / 2 + shift,
            width,
            height,
        ]);
    let win = CreateWindowExW(
        WS_EX_TOOLWINDOW,
        CLASSNAME,
        NAME,
        WS_POPUP | WS_THICKFRAME | WS_CLIPCHILDREN | WS_SYSMENU,
        x,
        y,
        width.max(px(h.hwnd, 260)),
        height.max(px(h.hwnd, 172)),
        None,
        None,
        Some(instance),
        None,
    )?;
    let result = (|| -> Result<()> {
        let edit = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            w!(""),
            WS_CHILD
                | WS_VISIBLE
                | WS_VSCROLL
                | WINDOW_STYLE(
                    (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN | ES_NOHIDESEL) as u32,
                ),
            0,
            0,
            1,
            1,
            Some(win),
            Some(HMENU(BODY as *mut _)),
            Some(instance),
            None,
        )?;
        SendMessageW(edit, EM_SETLIMITTEXT, Some(WPARAM(LIMIT)), None);
        SetWindowTextW(edit, &HSTRING::from(note.body.as_str()))?;
        let end = GetWindowTextLengthW(edit);
        ensure!(
            end as usize == note.body.encode_utf16().count(),
            "便签载入不完整，为保护原件已停止打开"
        );
        SendMessageW(
            edit,
            EM_SETSEL,
            Some(WPARAM(end as usize)),
            Some(LPARAM(end as isize)),
        );
        for (id, label) in BUTTONS {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("BUTTON"),
                label,
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_OWNERDRAW as u32),
                0,
                0,
                1,
                1,
                Some(win),
                Some(HMENU(id as *mut _)),
                Some(instance),
                None,
            )?;
        }
        note.state.visible = true;
        note.state.archived = false;
        let pin = note.state.pin;
        let c = Rc::new(Card {
            win,
            edit,
            db,
            colours: Cell::new(palette(note.state.colour)),
            note: RefCell::new(note),
            brush: Cell::default(),
            font: Cell::default(),
            small: Cell::default(),
            mark: Cell::default(),
            dirty: Cell::default(),
            armed: Cell::default(),
            ready: Cell::default(),
            composing: Cell::default(),
            busy: Cell::default(),
            status: Cell::new("已自动保存"),
        });
        OPEN.with(|set| set.borrow_mut().push(c.clone()));
        ensure!(
            SetWindowSubclass(edit, Some(input_proc), 1, win.0 as usize).as_bool(),
            "无法启用便签编辑器"
        );
        c.fonts();
        c.restyle();
        layout::reflow(win, None);
        c.layout();
        c.ready.set(true);
        c.flush()?;
        let order = if pin {
            HWND_TOPMOST
        } else if focus {
            HWND_TOP
        } else {
            HWND_BOTTOM
        };
        SetWindowPos(
            win,
            Some(order),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW | SWP_NOACTIVATE,
        )?;
        if focus {
            c.show();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = DestroyWindow(win);
    }
    result
}

unsafe extern "system" fn input_proc(
    win: HWND,
    m: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    parent: usize,
) -> LRESULT {
    let hwnd = HWND(parent as *mut _);
    if let Some(c) = find(hwnd) {
        match m {
            WM_IME_STARTCOMPOSITION => c.composing.set(true),
            WM_IME_ENDCOMPOSITION => c.composing.set(false),
            WM_CHAR if !c.composing.get() && matches!(w.0, 1 | 12 | 14 | 19 | 23) => {
                return LRESULT(0)
            }
            WM_KEYDOWN
                if !c.composing.get()
                    && GetKeyState(VK_CONTROL.0 as i32) < 0
                    && GetKeyState(VK_MENU.0 as i32) >= 0 =>
            {
                let action = match w.0 {
                    0x41 => {
                        SendMessageW(win, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
                        return LRESULT(0);
                    }
                    0x4c => 3,
                    0x4e => 1,
                    0x53 => 4,
                    0x57 => 9,
                    _ => 0,
                };
                if action != 0 {
                    if l.0 & (1 << 30) == 0 {
                        let _ = PostMessageW(Some(hwnd), WM_COMMAND, WPARAM(action), LPARAM(0));
                    }
                    return LRESULT(0);
                }
            }
            _ => {}
        }
    }
    DefSubclassProc(win, m, w, l)
}

unsafe fn hit(hwnd: HWND, l: LPARAM) -> LRESULT {
    let mut r = RECT::default();
    if GetWindowRect(hwnd, &mut r).is_err() {
        return LRESULT(HTCLIENT as isize);
    }
    let x = l.0 as i16 as i32 - r.left;
    let y = (l.0 >> 16) as i16 as i32 - r.top;
    let d = |n| px(hwnd, n);
    let width = r.right - r.left;
    let code = match (
        x < d(5),
        x >= width - d(5),
        y < d(5),
        y >= r.bottom - r.top - d(5),
    ) {
        (true, _, true, _) => HTTOPLEFT,
        (_, true, true, _) => HTTOPRIGHT,
        (true, _, _, true) => HTBOTTOMLEFT,
        (_, true, _, true) => HTBOTTOMRIGHT,
        (true, _, _, _) => HTLEFT,
        (_, true, _, _) => HTRIGHT,
        (_, _, true, _) => HTTOP,
        (_, _, _, true) => HTBOTTOM,
        _ if y < d(42) && x >= d(84) && x < width - d(145) => HTCAPTION,
        _ => HTCLIENT,
    };
    LRESULT(code as isize)
}
unsafe extern "system" fn note_proc(hwnd: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_NCCALCSIZE {
        return LRESULT(0);
    }
    if m == WM_GETMINMAXINFO && l.0 != 0 {
        let info = &mut *(l.0 as *mut MINMAXINFO);
        info.ptMinTrackSize = POINT {
            x: px(hwnd, 260),
            y: px(hwnd, 172),
        };
        return LRESULT(0);
    }
    let Some(c) = find(hwnd) else {
        return DefWindowProcW(hwnd, m, w, l);
    };
    match m {
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => c.paint(),
        WM_NCHITTEST => return hit(hwnd, l),
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
            let dc = HDC(w.0 as _);
            SetBkColor(dc, c.colours.get().paper);
            SetTextColor(dc, c.colours.get().ink);
            return LRESULT(c.brush.get().0 as isize);
        }
        WM_DRAWITEM if l.0 != 0 => {
            c.draw_button(&*(l.0 as *const DRAWITEMSTRUCT));
            return LRESULT(1);
        }
        WM_SIZE => c.layout(),
        WM_SETFOCUS => {
            let _ = SetFocus(Some(c.edit));
        }
        WM_COMMAND => {
            let id = w.0 & 0xffff;
            if id == BODY {
                match (w.0 >> 16) as u32 {
                    EN_CHANGE => c.edited(),
                    EN_KILLFOCUS if c.dirty.get() => {
                        let _ = c.flush();
                    }
                    EN_MAXTEXT => c.message("已达长度上限，请新建便签"),
                    _ => {}
                }
            } else if w.0 >> 16 == 0
                && matches!(id, NEW | LIST | PIN | MORE | CLOSE | 1 | 3 | 4 | 9)
            {
                c.action(id)
            }
        }
        WM_TIMER if w.0 == SAVE => {
            let _ = c.flush();
        }
        WM_ACTIVATE => {
            if w.0 & 0xffff == 0 {
                if c.dirty.get() {
                    let _ = c.flush();
                }
            } else {
                OPEN.with(|set| {
                    let mut v = set.borrow_mut();
                    v.retain(|n| n.win != hwnd);
                    v.push(c.clone());
                });
            }
            return DefWindowProcW(hwnd, m, w, l);
        }
        WM_DPICHANGED if l.0 != 0 => {
            layout::reflow(hwnd, Some(*(l.0 as *const RECT)));
            c.fonts();
            c.layout();
        }
        WM_DISPLAYCHANGE => layout::reflow(hwnd, None),
        WM_EXITSIZEMOVE => {
            let _ = c.flush();
        }
        WM_QUERYENDSESSION => return LRESULT(c.flush().is_ok() as isize),
        WM_ENDSESSION if w.0 != 0 => {
            let _ = c.flush();
        }
        WM_CLOSE => c.action(CLOSE),
        WM_NCDESTROY => {
            OPEN.with(|set| set.borrow_mut().retain(|n| n.win != hwnd));
            return DefWindowProcW(hwnd, m, w, l);
        }
        _ => return DefWindowProcW(hwnd, m, w, l),
    }
    LRESULT(0)
}
