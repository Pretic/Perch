//! Window-independent shortcuts and folder suggestions. No document text or
//! other keystrokes are stored with a shortcut, pin, or dialog selection.
use super::*;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Binding {
    Double,
    Off,
    Key(u32, u32),
}
pub fn binding(s: &str) -> Result<Binding> {
    match s {
        "DoubleCtrl" => return Ok(Binding::Double),
        "Off" => return Ok(Binding::Off),
        _ => {}
    }
    let mut parts = s.split('+');
    let key = parts.next_back().context("请设置快捷键")?;
    let mut mods = 0;
    for m in parts {
        let bit = match m {
            "Alt" => 1,
            "Ctrl" => 2,
            "Shift" => 4,
            _ => bail!("快捷键修饰键无效"),
        };
        ensure!(mods & bit == 0, "请勿重复快捷键修饰键");
        mods |= bit;
    }
    ensure!(mods & 3 != 0, "组合键需包含 Ctrl 或 Alt");
    let vk = if key == "Space" {
        32
    } else if key.len() == 1
        && key
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        key.as_bytes()[0] as u32
    } else if let Some(n) = key
        .strip_prefix('F')
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|n| (1..=11).contains(n))
    {
        111 + n
    } else {
        bail!("请使用数字、字母、空格或 F1 至 F11")
    };
    Ok(Binding::Key(mods, vk))
}
/// A picker shortcut is dormant while the folder bar is switched off.
pub fn follow_key(key: &str, enabled: bool) -> Result<&str> {
    ensure!(
        binding(key)? != Binding::Double,
        "请选择有效的文件夹跟随快捷键"
    );
    Ok(if enabled { key } else { "Off" })
}
pub(crate) fn check_extra(s: &Settings) -> Result<()> {
    ensure!(
        (4..=10).contains(&s.p_ctrl_taps),
        "P 模式须连按 Ctrl 4 至 10 次"
    );
    let mut assigned = Vec::new();
    for (key, on) in [
        (&s.hotkey, true),
        (&s.capture_hotkey, s.tool_capture),
        (&s.follow_key, s.follow),
        (&s.ocr_hotkey, s.tool_ocr),
        (&s.file_key, true),
        (&s.find_key, true),
    ] {
        let b = binding(key)?;
        if !std::ptr::eq(key, &s.hotkey) {
            ensure!(b != Binding::Double, "仅快捷搜索可用双击 Ctrl");
        }
        if !on || b == Binding::Off {
            continue;
        }
        ensure!(
            !matches!(
                b,
                Binding::Key(2, 65 | 67 | 86 | 88 | 90) | Binding::Key(1, 115)
            ),
            "请保留编辑和关闭窗口所用快捷键"
        );
        ensure!(!assigned.contains(&b), "快捷键重复，请修改后保存");
        assigned.push(b)
    }
    Ok(())
}
/// Keep the same grammar for the editor, the settings transaction and startup.
pub fn validate_bindings(quick: &str, capture: &str, follow: &str) -> Result<()> {
    let quick = binding(quick)?;
    let capture = binding(capture)?;
    ensure!(
        capture != Binding::Double,
        "截图请使用组合键，双击 Ctrl 仅用于快捷搜索"
    );
    ensure!(
        quick == Binding::Off || quick != capture,
        "快捷搜索和截图不能使用同一组合键"
    );
    let jump = binding(follow_key(follow, true)?)?;
    ensure!(
        jump == Binding::Off || ![quick, capture].contains(&jump),
        "文件夹跟随快捷键与快捷搜索或截图冲突，请选择其他组合键"
    );
    Ok(())
}

// Identify the combination itself instead of the command. This permits a live
// swap between OCR and screenshot without briefly releasing either binding.
// Keep IDs below 0xC000 and away from the probe and temporary picker.
#[cfg(any(windows, test))]
pub(crate) fn registration_id(b: Binding) -> Option<i32> {
    match b {
        Binding::Key(m, k) => Some((0x2000 | (m << 8) | k) as i32),
        _ => None,
    }
}

#[cfg(any(windows, test))]
pub(crate) fn reserve_keys(
    old: [Binding; 3],
    requested: [Binding; 3],
    other: [Binding; 3],
    mut reserve: impl FnMut(Binding) -> bool,
) -> [Binding; 3] {
    // Preflight already rejected known conflicts. A different program may
    // still take a chord during the SQLite commit. Reserve new keys first,
    // and only keep a previous key if no other command needs it.
    let mut live = requested;
    for (slot, &key) in requested.iter().enumerate() {
        if key == Binding::Off || old.contains(&key) || reserve(key) {
            continue;
        }
        let prev = old[slot];
        live[slot] = if requested.contains(&prev) || other.contains(&prev) {
            Binding::Off
        } else {
            prev
        };
    }
    live
}

pub(crate) fn matches_hotkey(key: &str, packed: usize) -> bool {
    let mods = (packed & 0x0f) as u32;
    let vk = ((packed >> 16) & 0xffff) as u32;
    binding(key).is_ok_and(|b| b == Binding::Key(mods, vk))
}
/// Seeing an application is only a hint. It may use a different shortcut.
pub(crate) fn possible_owner(exe: &str) -> Option<&'static str> {
    if ["Listary.exe", "Listary64.exe"]
        .iter()
        .any(|n| exe.eq_ignore_ascii_case(n))
    {
        Some("Listary")
    } else if exe.eq_ignore_ascii_case("PowerToys.FindMyMouse.exe") {
        Some("PowerToys")
    } else {
        None
    }
}

#[derive(Default, Debug)]
pub struct Taps {
    down: Option<u32>,
    up: Option<u32>,
    count: u8,
    spoiled: bool,
}
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Gesture {
    Wait,
    Quick,
    Direct,
}
impl Taps {
    pub fn reset(&mut self) {
        *self = Self::default()
    }
    #[cfg(test)]
    fn press(&mut self, now: u32, down: bool, other: bool, interval: u32) -> bool {
        self.gesture(now, down, other, interval, 4) == Gesture::Quick
    }
    // Report the double immediately. A later clean release may only modify the
    // still-live quick popup, so typing a Ctrl shortcut cannot upgrade it.
    pub fn gesture(
        &mut self,
        now: u32,
        down: bool,
        other: bool,
        interval: u32,
        p_taps: u8,
    ) -> Gesture {
        use Gesture::*;
        if other {
            self.reset();
            return Wait;
        }
        if down {
            if let Some(previous) = self.down.replace(now) {
                self.spoiled = now.wrapping_sub(previous) < 2000;
                self.up = None;
                self.count = 0;
            }
            return Wait;
        }
        let Some(start) = self.down.take() else {
            return Wait;
        };
        if now.wrapping_sub(start) >= 260 || self.spoiled {
            self.reset();
            return Wait;
        }
        // Consecutive short releases form one burst, even across the u32
        // GetMessageTime wrap. Extra taps must not invoke another popup.
        let consecutive = self.up.replace(now).is_some_and(|end| {
            start.wrapping_sub(end) <= interval.clamp(450, 700) && now.wrapping_sub(end) >= 35
        });
        self.count = if consecutive {
            self.count.saturating_add(1)
        } else {
            1
        };
        match self.count {
            2 => Quick,
            4..=10 if self.count == p_taps => Direct,
            _ => Wait,
        }
    }
}

// Native emergency dismissal is only used before WebView has keyboard
// focus. A held key produces one press, not a stream of Esc pairs.
#[derive(Default, Debug)]
pub struct Escapes {
    down: bool,
    first: Option<u32>,
}
impl Escapes {
    pub fn reset(&mut self) {
        *self = Self::default();
    }
    pub fn press(&mut self, now: u32, down: bool) -> bool {
        let repeated = self.down;
        self.down = down;
        if !down || repeated {
            return false;
        }
        if self
            .first
            .replace(now)
            .is_some_and(|ms| now.wrapping_sub(ms) <= 520)
        {
            self.first = None;
            return true;
        }
        false
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Activation {
    Focus,
    Retry(u32),
    WaitForClick,
    Cancel,
}

// Only retry while Windows is handing off activation from the original
// foreground window. Do not steal it back if the user has already switched.
pub fn activation(
    origin: isize,
    target: isize,
    current: isize,
    attempts: usize,
    elapsed_ms: u128,
) -> Activation {
    if current == target {
        return Activation::Focus;
    }
    if current != 0 && current != origin {
        return Activation::Cancel;
    }
    if elapsed_ms < 700 {
        // Get one chance after the WM_INPUT callback unwinds, before the
        // next typed letter. Keep later attempts spaced out and bounded.
        if let Some(&ms) = [12, 76, 218].get(attempts) {
            return Activation::Retry(ms);
        }
    }
    if current == 0 {
        Activation::Cancel
    } else {
        Activation::WaitForClick
    }
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Suggestion {
    pub path: String,
    pub label: String,
    pub source: String,
    pub pinned: bool,
}

fn key(s: &str) -> String {
    s.trim_end_matches(['\\', '/'])
        .replace('/', "\\")
        .to_lowercase()
}
fn leaf(s: &str) -> &str {
    let t = s.trim_end_matches(['\\', '/']);
    if t.len() <= 2 {
        s
    } else {
        t.rsplit(['\\', '/']).next().unwrap_or(s)
    }
}
pub fn pin(db: &mut Connection, path: &str, enabled: bool) -> Result<()> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut pins: Vec<String> = store::pref(&tx, "folderPins")?;
    pins.retain(|p| key(p) != key(path));
    if enabled {
        ensure!(pins.len() < 64, "最多收藏 64 个文件夹，请先取消部分收藏");
        pins.insert(0, path.into())
    }
    store::set(&tx, "folderPins", &pins)?;
    tx.commit()?;
    Ok(())
}
pub fn remember(db: &mut Connection, app: &str, path: &str) -> Result<()> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if !preferences::restore(&tx)?.0.remember_folders {
        return Ok(());
    }
    let mut recent: Vec<(String, String)> = store::pref(&tx, "folderRecent")?;
    recent.retain(|(a, p)| a != app || key(p) != key(path));
    recent.insert(0, (app.to_owned(), path.to_owned()));
    recent.truncate(40);
    store::set(&tx, "folderRecent", &recent)?;
    tx.commit()?;
    Ok(())
}
pub fn suggestions(
    db: &Connection,
    active: &[String],
    current: &str,
    app: &str,
) -> Result<Vec<Suggestion>> {
    let pins: Vec<String> = store::pref(db, "folderPins")?;
    let remember = preferences::restore(db)?.0.remember_folders;
    let recent: Vec<(String, String)> = if remember {
        store::pref(db, "folderRecent")?
    } else {
        vec![]
    };
    let pinned: HashSet<_> = pins.iter().map(|x| key(x)).collect();
    let mut seen = HashSet::from([key(current)]);
    let mut out = Vec::new();
    let mut add = |s: &str, src: &str| {
        let k = key(s);
        if s.is_empty() || !seen.insert(k.clone()) {
            return;
        }
        out.push(Suggestion {
            path: s.into(),
            label: leaf(s).into(),
            source: src.into(),
            pinned: pinned.contains(&k),
        });
    };
    // An active Explorer folder is a deliberate signal. Among the remaining
    // open tabs, put folders used by this application near the top.
    if let Some(first) = active.first() {
        add(first, "资源管理器")
    }
    if !app.is_empty() {
        for (_, p) in recent
            .iter()
            .filter(|(a, _)| a.eq_ignore_ascii_case(app))
            .take(3)
        {
            add(p, "本应用最近")
        }
    }
    for p in active.iter().skip(1).take(63) {
        add(p, "资源管理器")
    }
    for p in pins {
        add(&p, "已收藏")
    }
    for (_, p) in recent.iter().take(20) {
        add(p, "最近使用")
    }
    if remember {
        let mut st=db.prepare_cached("SELECT path,kind FROM entries WHERE last_open>0 ORDER BY last_open DESC,mt DESC,id DESC LIMIT 20")?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let path = r.get_ref(0)?.as_str()?;
            if r.get_ref(1)?.as_str()? == "folder" {
                add(path, "最近打开")
            } else if let Some(parent) = Path::new(path).parent() {
                add(&parent.to_string_lossy(), "最近打开")
            }
        }
    }
    for (root, _) in scanner::roots(db)?.iter().take(50) {
        add(root, "资料文件夹")
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ctrl_requires_two_clean_taps() {
        let mut t = Taps::default();
        for (ms, d, other, want) in [
            (0, true, false, false),
            (25, false, false, false),
            (110, true, false, false),
            (150, false, false, true),
            (220, true, false, false),
            (265, false, false, false),
            (333, true, true, false),
            (355, false, false, false),
            (420, true, false, false),
            (710, false, false, false),
            (820, true, false, false),
            (875, false, false, false),
            (1490, true, false, false),
            (1501, false, false, false),
            (1610, true, false, false),
            (1688, false, false, true),
        ] {
            assert_eq!(t.press(ms, d, other, 500), want)
        }
        t.press(u32::MAX - 65, true, false, 500);
        t.press(u32::MAX - 35, false, false, 500);
        t.press(30, true, false, 500);
        assert!(t.press(50, false, false, 500));
        t.press(100, true, false, 500);
        t.press(132, false, false, 500);
        t.reset();
        t.press(162, true, false, 500);
        assert!(!t.press(182, false, false, 500));
    }
    #[test]
    fn timing_uses_gap_and_tolerates_a_missing_break_after_resume() {
        let mut t = Taps::default();
        for (ms, down, want) in [
            (0, true, false),
            (65, false, false),
            (455, true, false),
            (575, false, true),
            (700, true, false),
            (750, false, false),
            (1500, true, false),
            (1550, false, false),
            (1800, true, false),
            (1830, true, false),
            (1950, false, false),
            (2000, true, false),
            (5000, true, false),
            (5050, false, false),
            (5051, false, false),
            (5250, true, false),
            (5300, false, true),
        ] {
            assert_eq!(t.press(ms, down, false, 900), want, "time {ms}");
        }
        t.press(6000, true, false, 500);
        t.press(6070, false, false, 500);
        t.press(6520, true, false, 500);
        assert!(t.press(6670, false, false, 500));
    }
    #[test]
    fn p_mode_only_on_configured_release_and_never_on_chords() {
        use Gesture::*;
        let mut t = Taps::default();
        for taps in [0, 3, 4, 5, 6, 7, 8, 9, 10, 11, 255] {
            for speed in [70u32, 115, 290, 540] {
                for base in [0u32, u32::MAX - 800] {
                    t.reset();
                    for i in 1..=14 {
                        let ms = base.wrapping_add((i - 1) * speed);
                        assert_eq!(t.gesture(ms, true, false, 500, taps), Wait);
                        let expected = match i {
                            2 => Quick,
                            4..=10 if i == u32::from(taps) => Direct,
                            _ => Wait,
                        };
                        assert_eq!(
                            t.gesture(ms.wrapping_add(50), false, false, 500, taps),
                            expected
                        );
                    }
                }
            }
        }
        for taps in 4..=10 {
            for interrupt in 1..=taps {
                for cause in 0..5 {
                    t.reset();
                    for i in 1..=taps {
                        let ms = u32::from(i) * 100;
                        assert_eq!(t.gesture(ms, true, false, 500, taps), Wait);
                        let cause = if i == interrupt { cause } else { 99 };
                        match cause {
                            0 => t.reset(), // Ctrl+C, hotkey recording, dismissal
                            1 => assert_eq!(t.gesture(ms + 10, true, false, 500, taps), Wait), // auto-repeat
                            _ => (),
                        }
                        let release = if cause == 2 { ms + 275 } else { ms + 50 };
                        if cause != 4 {
                            assert_ne!(t.gesture(release, false, cause == 3, 500, taps), Direct);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn p_preferences_keep_legacy_default_and_reject_invalid_tap_count() -> Result<()> {
        for value in [true, false] {
            let old: Settings = serde_json::from_value(serde_json::json!({"pMode":value}))?;
            assert!(old.p_enabled && old.p_ctrl_taps == 4 && old.p_mode == value);
        }
        for taps in 0u8..=255 {
            let cfg = Settings {
                p_ctrl_taps: taps,
                ..Default::default()
            };
            assert_eq!(check_extra(&cfg).is_ok(), (4..=10).contains(&taps));
        }
        let off: Settings =
            serde_json::from_value(serde_json::json!({"pEnabled":false,"pCtrlTaps":10}))?;
        assert!(!off.p_enabled && !off.p_mode && off.p_ctrl_taps == 10);
        Ok(())
    }
    #[test]
    fn emergency_escape_requires_two_presses_with_a_break() {
        let mut e = Escapes::default();
        assert!(!e.press(30, true));
        assert!(!e.press(60, true));
        assert!(!e.press(100, false));
        assert!(e.press(240, true));
        e.reset();
        assert!(!e.press(300, true));
        assert!(!e.press(320, false));
        assert!(!e.press(870, true));
        e.reset();
        assert!(!e.press(u32::MAX - 140, true));
        assert!(!e.press(u32::MAX - 110, false));
        assert!(e.press(80, true));
    }

    #[test]
    fn activation_is_bounded_and_never_reclaims_a_switched_window() {
        use Activation::*;
        assert_eq!(activation(1, 2, 1, 0, 0), Retry(12));
        assert_eq!(activation(1, 2, 0, 1, 12), Retry(76));
        assert_eq!(activation(1, 2, 1, 2, 88), Retry(218));
        assert_eq!(activation(1, 2, 1, 3, 375), WaitForClick);
        assert_eq!(activation(1, 2, 1, 1, 701), WaitForClick);
        assert_eq!(activation(1, 2, 0, 3, 375), Cancel);
        assert_eq!(activation(1, 2, 3, 1, 100), Cancel);
        assert_eq!(activation(1, 2, 2, 3, 1200), Focus);
    }
    #[test]
    fn shortcut_center_validates_actual_bindings_and_does_not_infer_ownership() {
        assert!(validate_bindings("DoubleCtrl", "Off", "Ctrl+G").is_ok());
        assert!(validate_bindings("Off", "Off", "Off").is_ok());
        assert!(validate_bindings("Off", "DoubleCtrl", "Off").is_err());
        assert!(validate_bindings("Ctrl+Alt+A", "Alt+Ctrl+A", "Off").is_err());
        assert!(validate_bindings("Ctrl+G", "Alt+F9", "Ctrl+G").is_err());
        assert!(validate_bindings("DoubleCtrl", "Ctrl+G", "Off").is_ok());
        assert!(validate_bindings("DoubleCtrl", "Alt+Ctrl+G", "Ctrl+Alt+G").is_err());
        assert!(validate_bindings("DoubleCtrl", "Off", "DoubleCtrl").is_err());
        for key in [
            "Ctrl+G",
            "Ctrl+Shift+G",
            "Alt+G",
            "Ctrl+Alt+G",
            "Ctrl+Shift+L",
        ] {
            assert_eq!(follow_key(key, false).unwrap(), "Off");
            assert_eq!(follow_key(key, true).unwrap(), key);
            assert!(validate_bindings("DoubleCtrl", "Off", key).is_ok());
            assert!(validate_bindings(key, "Off", key).is_err());
        }
        assert_eq!(crate::Settings::default().follow_key, "Ctrl+G");
        assert_eq!(
            serde_json::from_str::<crate::Settings>("{}")
                .unwrap()
                .follow_key,
            "Ctrl+G"
        );
        assert_eq!(possible_owner("LiStArY.exe"), Some("Listary"));
        assert_eq!(possible_owner("NotListary.exe"), None);
        assert_eq!(possible_owner("explorer.exe"), None);
        assert_eq!(possible_owner("PowerToys.exe"), None);
        assert_eq!(
            possible_owner("PowerToys.FindMyMouse.exe"),
            Some("PowerToys")
        );
        assert_eq!(possible_owner("ListaryService.exe"), None);
        assert_eq!(possible_owner("Listary64.exe"), Some("Listary"));
        assert!(matches_hotkey("Ctrl+Alt+A", (65 << 16) | 0x4003));
        assert!(!matches_hotkey("Ctrl+Shift+A", (65 << 16) | 0x4003));
        assert!(!matches_hotkey("Off", (65 << 16) | 0x4003));
    }
    #[test]
    fn shot_and_ocr_can_swap_without_gaps_and_recover_late_conflicts() -> Result<()> {
        use Binding::{Double, Off};
        let (shot, read, busy) = (binding("Alt+A")?, binding("Alt+Q")?, binding("Ctrl+F9")?);
        assert_ne!(registration_id(shot), registration_id(read));
        assert!(matches_hotkey("Alt+A", (65 << 16) | 1));
        assert!(matches_hotkey("Alt+Q", (81 << 16) | 1));
        assert!(!matches_hotkey("Alt+A", (81 << 16) | 1));
        let old = [Double, shot, read];
        let swapped = [Double, read, shot];
        assert_eq!(
            reserve_keys(old, swapped, [Off; 3], |_| panic!("already registered")),
            swapped
        );
        assert_eq!(
            reserve_keys(old, [Double, shot, busy], [Off; 3], |_| false),
            old
        );
        assert_eq!(
            reserve_keys(old, [Double, read, busy], [Off; 3], |_| false),
            [Double, read, Off]
        );
        assert_eq!(
            reserve_keys(old, [Double, Off, busy], [read, Off, Off], |_| false),
            [Double, Off, Off]
        );
        assert_eq!(
            reserve_keys(old, [busy, Off, Off], [Off; 3], |_| false),
            [Double, Off, Off]
        );
        assert_eq!(
            reserve_keys(old, [Off; 3], [Off; 3], |_| panic!()),
            [Off; 3]
        );
        Ok(())
    }

    #[test]
    fn shortcuts() {
        assert_eq!(binding("DoubleCtrl").unwrap(), Binding::Double);
        assert_eq!(binding("Ctrl+Alt+Space").unwrap(), Binding::Key(3, 32));
        assert_eq!(binding("Alt+F11").unwrap(), Binding::Key(1, 122));
        for s in ["Ctrl+Ctrl+K", "Shift+X", "Alt+F12", "A", "Ctrl+", "Meta+R"] {
            assert!(binding(s).is_err())
        }
    }
    #[test]
    fn ranking_and_privacy() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        store::init(&db)?;
        pin(&mut db, r"D:\Docs", true)?;
        remember(&mut db, "Word.exe", r"D:\Word")?;
        remember(&mut db, "Excel.exe", r"E:\Tables")?;
        let list = suggestions(
            &db,
            &[r"d:\docs\".into(), r"C:\drive".into()],
            r"C:\Drive",
            "word.exe",
        )?;
        assert_eq!(list.len(), 3);
        assert!(list[0].pinned);
        assert_eq!(list[1].label, "Word");
        assert_eq!(list[1].source, "本应用最近");
        assert_eq!(list[2].label, "Tables");
        store::set(
            &db,
            "settings",
            &Settings {
                remember_folders: false,
                ..Settings::default()
            },
        )?;
        remember(&mut db, "Word.exe", r"D:\Private")?;
        assert_eq!(suggestions(&db, &[], "", "word.exe")?.len(), 1);
        pin(&mut db, r"d:\docs", false)?;
        assert!(suggestions(&db, &[], "", "")?.is_empty());
        let old: Settings = serde_json::from_str(r#"{"threads":4}"#)?;
        assert!(
            old.follow
                && old.hotkey == "DoubleCtrl"
                && old.density == "compact"
                && old.threads == 4
        );
        Ok(())
    }
}
