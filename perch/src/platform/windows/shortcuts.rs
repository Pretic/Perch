//! Win32 hotkey registration lives on the owning message thread. Registry
//! probes use a distinct ID and never unregister a working binding.
use super::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
pub(super) const READ: i32 = 29;
const PROBE_ID: i32 = 23;
pub(super) const CAPTURE: i32 = 22;

fn effective(s: &crate::Settings) -> &str {
    if s.tool_capture {
        &s.capture_hotkey
    } else {
        "Off"
    }
}
unsafe fn registration(hwnd: HWND, id: i32, m: u32, key: u32) -> windows::core::Result<()> {
    RegisterHotKey(Some(hwnd), id, HOT_KEY_MODIFIERS(m) | MOD_NOREPEAT, key)
}

/// No Windows API can tell who listens to modifier taps. Match only a few
/// recognizable executable names on demand. Do not open processes, inspect
/// command lines, keep a list or install another input hook.
pub(super) unsafe fn gesture_hint() -> String {
    use windows::Win32::System::{
        RemoteDesktop::ProcessIdToSessionId, Threading::GetCurrentProcessId,
    };
    const FAILED: &str = "未能检查当前会话。可改用组合键，或手动核对其他应用的手势设置。";
    let mut session = 0;
    if ProcessIdToSessionId(GetCurrentProcessId(), &mut session).is_err() {
        return FAILED.into();
    }
    let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
        return FAILED.into();
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut row = Process32FirstW(snapshot, &mut entry);
    let (mut listary, mut toys) = (false, false);
    while row.is_ok() {
        let n = entry
            .szExeFile
            .iter()
            .position(|&x| x == 0)
            .unwrap_or(entry.szExeFile.len());
        if let Some(owner) =
            assistant::possible_owner(&String::from_utf16_lossy(&entry.szExeFile[..n]))
        {
            let mut theirs = 0;
            if ProcessIdToSessionId(entry.th32ProcessID, &mut theirs).is_ok() && session == theirs {
                listary |= owner == "Listary";
                toys |= owner == "PowerToys";
            }
        }
        if listary && toys {
            break;
        }
        row = Process32NextW(snapshot, &mut entry);
    }
    let complete = row.is_ok()
        || row.is_err_and(|e| {
            e.code()
                == windows::core::HRESULT::from_win32(
                    windows::Win32::Foundation::ERROR_NO_MORE_FILES.0,
                )
        });
    let _ = CloseHandle(snapshot);
    let hint = match (listary, toys) {
        (true, true) => "Listary 和 PowerToys 的「查找我的鼠标」",
        (true, false) => "Listary",
        (false, true) => "PowerToys 的「查找我的鼠标」",
        _ if !complete => return FAILED.into(),
        _ => return "本次未发现已知的相关进程。双击 Ctrl 可由多个应用同时响应，仍有干扰时可改用组合键。".into(),
    };
    format!("本次发现与{hint}相关的进程，无法确认其手势设置。若同时弹出多个窗口，请只在一个应用中保留双击 Ctrl。")
}

impl Desk {
    unsafe fn test_key(&self, b: Binding, which: &str) -> Result<()> {
        let Binding::Key(m, k) = b else { return Ok(()) };
        // Swapping two registered shortcuts must be allowed. A currently
        // active picker registration is also one of our own.
        if self.owns(b) {
            return Ok(());
        }
        registration(self.main, PROBE_ID, m, k).map_err(|_| {
            anyhow::anyhow!("{which}快捷键已被其他程序占用或被 Windows 保留，请换一个组合键")
        })?;
        UnregisterHotKey(Some(self.main), PROBE_ID).context("快捷键预检未完成，请重启 Perch")?;
        Ok(())
    }
    fn owns(&self, b: Binding) -> bool {
        self.registered.get() && assistant::binding(&self.hotkey.borrow()).ok() == Some(b)
            || self.ocr_registered.get()
                && assistant::binding(&self.ocr_hotkey.borrow()).ok() == Some(b)
            || self.capture_registered.get()
                && assistant::binding(&self.capture_hotkey.borrow()).ok() == Some(b)
            || self.jump.get() && assistant::binding(&self.follow_key.borrow()).ok() == Some(b)
    }
    unsafe fn preflight(&self, q: &str, cap: &str, follow: &str) -> Result<()> {
        assistant::validate_bindings(q, cap, follow)?;
        self.test_key(assistant::binding(q)?, "快捷搜索")?;
        self.test_key(assistant::binding(cap)?, "截图")?;
        self.test_key(assistant::binding(follow)?, "文件夹跟随")?;
        Ok(())
    }
    pub(super) unsafe fn check_hotkeys(&self, r: &Value) -> Value {
        let quick = r["hotkey"].as_str().unwrap_or("DoubleCtrl");
        let cap = if r["toolCapture"] == false {
            "Off"
        } else {
            r["captureHotkey"].as_str().unwrap_or("Off")
        };
        let follow = if r["follow"] == false {
            "Off"
        } else {
            r["followKey"].as_str().unwrap_or("Ctrl+G")
        };
        let key = if r["toolOcr"] == false {
            "Off"
        } else {
            r["ocrHotkey"].as_str().unwrap_or("Off")
        };
        if let Err(err) = assistant::validate_bindings(quick, cap, follow) {
            return json!({"ok":false,"error":err.to_string(),"warning":""});
        }
        for (field, chord, title) in [
            ("hotkeyMode", quick, "快捷搜索"),
            ("captureHotkey", cap, "截图与标注"),
            ("ocrHotkey", key, "截图识别"),
            ("followKey", follow, "文件夹跟随"),
        ] {
            if let Err(err) = assistant::binding(chord).and_then(|b| self.test_key(b, title)) {
                return json!({"ok":false,"field":field,"error":err.to_string(),"warning":""});
            }
        }
        json!({"ok":true,"error":"","warning":""})
    }
    pub(super) unsafe fn check_save(&self, r: &Value) -> Result<()> {
        let s: crate::Settings = serde_json::from_value(r["settings"].clone())?;
        let jump = assistant::follow_key(&s.follow_key, s.follow)?;
        assistant::check_extra(&s)?;
        if s.tool_ocr {
            self.test_key(assistant::binding(&s.ocr_hotkey)?, "文字识别")?;
        }
        if *self.hotkey.borrow() != s.hotkey
            || *self.capture_hotkey.borrow() != effective(&s)
            || *self.follow_key.borrow() != jump
        {
            self.preflight(&s.hotkey, effective(&s), jump)?;
        }
        Ok(())
    }
    fn active_keys(&self) -> [Binding; 3] {
        let active = |on: bool, key: &str| {
            if on {
                assistant::binding(key).unwrap_or(Binding::Off)
            } else {
                Binding::Off
            }
        };
        [
            active(self.registered.get(), &self.hotkey.borrow()),
            active(self.capture_registered.get(), &self.capture_hotkey.borrow()),
            active(self.ocr_registered.get(), &self.ocr_hotkey.borrow()),
        ]
    }

    pub(super) unsafe fn release_key(&self, key: Binding) {
        if let Some(id) = assistant::registration_id(key) {
            let _ = UnregisterHotKey(Some(self.main), id);
        } else if key == Binding::Double {
            let _ = self.raw(false);
        }
    }

    pub(super) fn action_for(&self, id: i32) -> Option<i32> {
        if id == JUMP && self.jump.get() {
            return Some(JUMP);
        }
        self.active_keys()
            .into_iter()
            .zip([SHORTCUT, CAPTURE, READ])
            .find_map(|(key, action)| {
                (assistant::registration_id(key) == Some(id)).then_some(action)
            })
    }

    pub(super) unsafe fn release_keys(&self) {
        for key in self.active_keys() {
            self.release_key(key);
        }
        self.registered.set(false);
        self.capture_registered.set(false);
        self.ocr_registered.set(false);
    }

    pub(super) unsafe fn register_keys(&self, s: &crate::Settings, err: &mut Vec<&'static str>) {
        let cap = effective(s);
        let jump = assistant::follow_key(&s.follow_key, s.follow).unwrap_or("Off");
        self.follow_key.replace(jump.into());
        let read = if s.tool_ocr {
            s.ocr_hotkey.as_str()
        } else {
            "Off"
        };
        let names = [s.hotkey.as_str(), cap, read];
        let old = self.active_keys();
        let parse = |name: &str| assistant::binding(name).unwrap_or(Binding::Off);
        let requested = names.map(parse);
        let local = [jump, &s.file_key, &s.find_key].map(parse);
        let live = assistant::reserve_keys(old, requested, local, |key| match key {
            Binding::Key(m, k) => {
                registration(self.main, assistant::registration_id(key).unwrap(), m, k).is_ok()
            }
            Binding::Double => self.raw(true).is_ok(),
            Binding::Off => true,
        });
        for key in old {
            if !live.contains(&key) {
                self.release_key(key);
            }
        }
        if old[0] != live[0] {
            self.taps.borrow_mut().reset();
            self.escapes.borrow_mut().reset();
        }
        let fields = [&self.hotkey, &self.capture_hotkey, &self.ocr_hotkey];
        let enabled = [
            &self.registered,
            &self.capture_registered,
            &self.ocr_registered,
        ];
        for i in 0..3 {
            let active = live[i] != Binding::Off;
            enabled[i].set(active);
            if requested[i] != live[i] || assistant::binding(names[i]).is_err() {
                err.push(match (i, active) {
                    (0, true) => "快捷搜索新键注册失败，本次继续使用原快捷键",
                    (1, true) => "截图与标注新键注册失败，本次继续使用原快捷键",
                    (2, true) => "截图识别新键注册失败，本次继续使用原快捷键",
                    (0, false) => "快捷搜索注册失败，请更换快捷键",
                    (1, false) => "截图与标注注册失败，请更换快捷键",
                    _ => "截图识别注册失败，请更换快捷键",
                });
                if active {
                    continue;
                }
            }
            fields[i].replace(names[i].to_owned());
        }
    }
    pub(super) unsafe fn run_capture(&self, packed: usize) {
        if !self.capture_registered.get()
            || !assistant::matches_hotkey(&self.capture_hotkey.borrow(), packed)
        {
            return;
        }
        let Some(h) = host() else { return };
        if h.dialog.get()
            || popup().is_some_and(|q| q.dialog.get())
            || !h.app.settings.lock().unwrap().tool_capture
        {
            return;
        }
        // A global screenshot captures exactly the visible desktop, even
        // when the current foreground window is our own search palette.
        if let Err(e) = crate::shell::studio::open(&h, json!({"kind":"capture","fromHotkey":true}))
        {
            alert(&e.to_string());
        }
    }
}
