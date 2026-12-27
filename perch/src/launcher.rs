//! Searchable local launch targets. The WebView can ask to activate *only* a
//! member of this snapshot, never a path, command, argument list or URI.
//! Windows discovery runs in the background. Queries do no filesystem I/O.
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::Arc};
#[cfg(windows)]
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        RwLock,
    },
    time::{Duration, Instant},
};

mod defaults;
#[cfg(windows)]
mod native;
#[cfg(windows)]
mod icons;
#[cfg(windows)]
pub(crate) use native::local_disk;

#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
enum Origin {
    System,
    Settings,
    Menu,
    Desktop,
    Store,
    Path,
}
impl Origin {
    fn label(self) -> &'static str {
        match self {
            Self::System => "Windows 工具",
            Self::Settings => "Windows 设置",
            Self::Menu => "开始菜单",
            Self::Desktop => "桌面应用",
            Self::Store => "应用商店",
            Self::Path => "命令行工具",
        }
    }
}

#[derive(Clone)]
struct Entry {
    token: String,
    number: i64,
    name: String,
    path: String,
    origin: Origin,
    icon: &'static str,
    rank: i64,
    keys: Vec<String>,
    py: String,
    ab: String,
}
// Identity survives restarts, a reordered directory and display-name changes.
// Use an opaque negative 52-bit JS-safe row key, and a separate 128-bit ID
// for validation and history. No code interprets the query as a command.
pub(crate) fn identity(path: &str) -> (String, i64) {
    let hash = Sha256::digest(path.to_lowercase().as_bytes());
    let token = format!(
        "a{:032x}",
        u128::from_be_bytes(hash[..16].try_into().unwrap())
    );
    let number = -1 - (u64::from_be_bytes(hash[..8].try_into().unwrap()) >> 12) as i64;
    (token, number)
}

impl Entry {
    fn new(name: &str, path: &str, origin: Origin, icon: &'static str, rank: i64) -> Self {
        let (token, number) = identity(path);
        let (py, ab) = crate::names::reading(name);
        let mut entry = Self {
            token,
            number,
            name: name.into(),
            path: path.into(),
            origin,
            icon,
            rank,
            keys: vec![name.to_lowercase()],
            py,
            ab,
        };
        // A localized shortcut title may be unrelated to the executable.
        // Use only the basename of an already-vetted direct launch target.
        if !matches!(origin, Origin::Store | Origin::Settings) {
            if let Some(file) = path.rsplit(['\\', '/']).next() {
                entry.alias(file);
            }
        }
        entry
    }
    fn alias(&mut self, s: &str) {
        let lower = s.trim().to_lowercase();
        if !lower.is_empty() && !self.keys.contains(&lower) && self.keys.len() < 24 {
            self.keys.push(lower)
        }
    }
    fn setting(&self) -> bool {
        self.origin == Origin::Settings
    }
    fn kind(&self) -> &'static str {
        if self.setting() {
            "setting"
        } else {
            "app"
        }
    }
    fn reveal(&self) -> bool {
        !matches!(self.origin, Origin::Store | Origin::Settings)
    }
    fn row(&self, source: &str) -> Value {
        json!({"launchId":self.token,"id":self.number,"kind":self.kind(),
               "path":self.path,"name":self.name,"canReveal":self.reveal(),
               "category":self.origin.label(),"iconKey":self.icon,"defaultRank":self.rank,
               "source":source,"ext":if self.setting(){"setting"}else{"exe"},"mt":0,"sz":0})
    }
    fn score<'a>(&'a self, s: &str, literal: bool) -> (i64, &'a str) {
        let mut found = (0, "");
        for (n, key) in self.keys.iter().enumerate() {
            if key.starts_with("ms-settings:") && !s.starts_with("ms-settings:") {
                continue;
            }
            // App Paths can register an alias unrelated to the target filename.
            // Match its stem without consuming two catalog slots per alias.
            // The suffix itself must not make every program match "e" or "x".
            let key = match key.strip_suffix(".exe") {
                Some(stem) if s == stem || (!s.contains('.') && s != "exe") => stem,
                _ => key.as_str(),
            };
            let strength = if key == s {
                1280
            } else if key.starts_with(s) {
                990
            } else if key.contains(s) {
                860
            } else {
                0
            };
            if strength > found.0 {
                found = (strength, if n == 0 { self.origin.label() } else { key });
                if strength == 1280 {
                    return found;
                }
            }
        }
        if !literal && s.is_ascii() && s.len() >= 2 {
            let v = if self.py == s {
                925
            } else if self.py.starts_with(s) {
                810
            } else {
                0
            };
            if v > found.0 {
                found = (v, "拼音")
            }
            let v = if self.ab == s {
                915
            } else if self.ab.starts_with(s) {
                800
            } else {
                0
            };
            if v > found.0 {
                found = (v, "首字母")
            }
        }
        found
    }
}
#[derive(Clone, Default)]
struct Catalog {
    list: Vec<Entry>,
    by_id: HashMap<String, usize>,
}
impl Catalog {
    fn add(&mut self, item: Entry) {
        if let Some(&pos) = self.by_id.get(&item.token) {
            // Sources are scanned in descending quality. For example, a
            // Chinese name in Start and the exe stem should yield one result.
            for alias in item.keys {
                self.list[pos].alias(&alias)
            }
        } else {
            self.by_id.insert(item.token.clone(), self.list.len());
            self.list.push(item);
        }
    }
    fn lookup(&self, id: &str) -> Option<&Entry> {
        self.by_id.get(id).map(|&i| &self.list[i])
    }
}

pub(crate) struct Launcher {
    #[cfg(windows)]
    shared: Arc<Discovery>,
    #[cfg(windows)]
    pictures: icons::Pictures,
    #[cfg(not(windows))]
    base: Arc<Catalog>,
}
#[cfg(windows)]
struct Discovery {
    base: Arc<Catalog>,
    data: RwLock<(Arc<Catalog>, Instant)>,
    busy: AtomicBool,
}
#[cfg(windows)]
impl Discovery {
    fn refresh(self: &Arc<Self>) {
        if self.busy.swap(true, Ordering::AcqRel) {
            return;
        }
        let state = Arc::clone(self);
        let started = std::thread::Builder::new()
            .name("PerchApplications".into())
            .spawn(move || {
                // Retain the previous complete catalog until the new one is ready.
                let fresh = std::panic::catch_unwind(|| native::discover((*state.base).clone()));
                if let Ok(new) = fresh {
                    let updated = (Arc::new(new), Instant::now());
                    let old = std::mem::replace(&mut *state.data.write().unwrap(), updated);
                    drop(old);
                } else {
                    state.data.write().unwrap().1 = Instant::now();
                }
                state.busy.store(false, Ordering::Release);
            });
        if started.is_err() {
            self.data.write().unwrap().1 = Instant::now();
            self.busy.store(false, Ordering::Release);
        }
    }
}
impl Launcher {
    pub fn new() -> Self {
        let base = Arc::new(defaults::catalog());
        #[cfg(windows)]
        {
            let shared = Arc::new(Discovery {
                data: RwLock::new((Arc::clone(&base), Instant::now())),
                base,
                busy: AtomicBool::new(false),
            });
            shared.refresh();
            Self { shared, pictures: icons::Pictures::default() }
        }
        #[cfg(not(windows))]
        Self { base }
    }
    pub fn loading(&self) -> bool {
        #[cfg(windows)]
        {
            self.shared.busy.load(Ordering::Acquire)
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
    fn snapshot(&self) -> Arc<Catalog> {
        #[cfg(windows)]
        {
            let (copy, last) = self.shared.data.read().unwrap().clone();
            // There is no polling timer, watcher or persistent worker. Expire
            // on user demand, once every ten minutes at most.
            if last.elapsed() >= Duration::from_secs(600) {
                self.shared.refresh()
            }
            copy
        }
        #[cfg(not(windows))]
        Arc::clone(&self.base)
    }
    pub fn lookup(&self, id: &str) -> Option<Value> {
        self.snapshot().lookup(id).map(|e| e.row(e.origin.label()))
    }
    pub fn search(&self, q: &str, kind: &str) -> Vec<(i64, Value)> {
        if !matches!(kind, "" | "app" | "setting") || q.len() > 1024 {
            return vec![];
        }
        let input = q.trim().to_lowercase();
        let literal = input.starts_with('"') && input.ends_with('"');
        let q = if literal {
            input.trim_matches('"')
        } else {
            input.as_str()
        };
        // Leave file-specific syntax and paths to the file engine.
        if q.contains(['/', '\\', '!', '*']) || q.contains(':') && !q.starts_with("ms-settings:") {
            return vec![];
        }
        let parts: Vec<_> = if literal {
            vec![q]
        } else {
            q.split_whitespace().collect()
        };
        if parts.len() > 12 {
            return vec![];
        }
        let only_exe = q.ends_with(".exe");
        let catalog = self.snapshot();
        let mut out = Vec::new();
        for entry in &catalog.list {
            if !kind.is_empty() && entry.kind() != kind || only_exe && entry.setting() {
                continue;
            }
            if input.is_empty() {
                if entry.rank > 0 || !kind.is_empty() {
                    out.push((entry.rank, entry.row(entry.origin.label())))
                }
                continue;
            }
            if q.is_empty() {
                continue;
            }
            let (mut strength, mut source) = entry.score(q, literal);
            if strength == 0 && parts.len() > 1 {
                let mut total = 0;
                for part in &parts {
                    let (piece, why) = entry.score(part, literal);
                    if piece == 0 {
                        total = 0;
                        break;
                    }
                    if total == 0 {
                        source = why
                    }
                    total += piece;
                }
                strength = (total / parts.len() as i64).min(960);
            }
            if strength > 0 {
                out.push((strength, entry.row(source)))
            }
        }
        out
    }
    pub fn open(&self, id: &str, reveal: bool) -> Result<()> {
        let catalog = self.snapshot();
        let item = catalog.lookup(id).context("该应用已变更，请重新搜索。")?;
        ensure!(!reveal || item.reveal(), "此项目不支持在资源管理器中定位。");
        #[cfg(windows)]
        native::open(item, reveal)?;
        // The non-Windows CLI is a test harness. Never invoke a local command.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_are_stable_unique_and_js_safe() {
        let a = Entry::new("Perch", r"C:\Perch\Perch.exe", Origin::Menu, "app", 0);
        let b = Entry::new("知更鸟", r"c:\PERCH\perch.EXE", Origin::Desktop, "app", 0);
        let c = Entry::new("Perch", r"D:\Perch\Perch.exe", Origin::Path, "app", 0);
        assert_eq!(a.token, b.token);
        assert_ne!(a.token, c.token);
        assert!(a.number < 0 && a.number.unsigned_abs() <= 1 << 52);
        let mut catalog = Catalog::default();
        catalog.add(a);
        catalog.add(b);
        catalog.add(c);
        assert_eq!(catalog.list.len(), 2);
        assert_eq!(catalog.list[0].score("知更鸟", false).0, 1280);
        assert_eq!(catalog.list[1].score("知更鸟", false).0, 0);
    }
    #[test]
    fn app_paths_alias_survives_a_localized_shortcut_for_the_same_target() {
        let mut catalog = Catalog::default();
        let target = r"E:\Soft\Client\Client64.exe";
        let shortcut = Entry::new("聊天工具", target, Origin::Menu, "app", 0);
        let mut registered = Entry::new("Client64", target, Origin::Desktop, "app", 0);
        registered.alias("Telegram.EXE");
        registered.alias("Chat.Desktop.exe");
        catalog.add(shortcut);
        catalog.add(registered);
        let item = catalog.lookup(&identity(target).0).unwrap();
        assert_eq!(catalog.list.len(), 1);
        assert_eq!(item.name, "聊天工具");
        for q in ["telegram", "telegram.exe", "client64", "chat.desktop"] {
            assert_eq!(item.score(q, false).0, 1280, "{q}");
        }
        assert_eq!(item.score("telegr", true).0, 990);
        assert_eq!(item.score("telegr", true).1, "telegram");
        assert_eq!(item.score("telegram.pdf", false).0, 0);
        assert_eq!(item.score("soft", false).0, 0);
        assert!(catalog.lookup(&identity("Telegram.exe").0).is_none());
    }

    #[test]
    fn executable_stem_does_not_match_letters_only_present_in_the_suffix() {
        let item = Entry::new("工具", r"D:\Bin\Pilot.EXE", Origin::Path, "app", 0);
        assert_eq!(item.score("pilot", false).0, 1280);
        assert_eq!(item.score("pil", false).0, 990);
        assert_eq!(item.score("pilot.exe", false).0, 1280);
        assert_eq!(item.score("x", false).0, 0);
        assert_eq!(item.score("e", false).0, 0);
        assert_eq!(item.score("ex", false).0, 0);
    }

    #[test]
    fn static_settings_and_bounded_defaults() {
        let catalog = defaults::catalog();
        let home = catalog.list.iter().filter(|e| e.rank > 0).count();
        assert!((1..=10).contains(&home));
        for entry in &catalog.list {
            assert_eq!(entry.setting(), entry.path.starts_with("ms-settings:"));
            if entry.setting() {
                assert!(!entry.reveal());
                assert!(!entry.path.contains([' ', '?', '&', ';']));
            }
        }
        let page = catalog
            .list
            .iter()
            .find(|e| e.path == "ms-settings:bluetooth")
            .unwrap();
        assert_eq!(page.score("lanya", false).1, "拼音");
        assert_eq!(page.score("ly", false).1, "首字母");
        assert_eq!(page.score("bluetooth", false).0, 1280);
        assert_eq!(page.score("ms", false).0, 0);
    }
    #[test]
    #[cfg(not(windows))]
    fn shell_and_settings_aliases_do_not_turn_input_into_commands() {
        let launcher = Launcher::new();
        assert!(!launcher.loading());
        for (q, base) in [
            ("CMD", "cmd.exe"),
            ("powershell.exe", "powershell.exe"),
            ("poweshell", "powershell.exe"),
            ("控制面板", "control.exe"),
            ("命令提示符", "cmd.exe"),
            ("jsq", "calc.exe"),
            ("设置", "ms-settings:"),
            ("wifi", "ms-settings:network-wifi"),
            ("显示设置", "ms-settings:display"),
        ] {
            let (score, item) = launcher
                .search(q, "")
                .into_iter()
                .max_by_key(|(s, _)| *s)
                .unwrap();
            assert_eq!(score, 1280);
            assert!(
                item["path"].as_str().unwrap().ends_with(base),
                "{}",
                item["path"]
            );
            let token = item["launchId"].as_str().unwrap();
            assert_eq!(item["name"], launcher.lookup(token).unwrap()["name"]);
            assert!(launcher.open(token, false).is_ok());
            assert_eq!(
                launcher.open(token, true).is_ok(),
                item["canReveal"] == true
            );
            assert!(launcher
                .open(item["path"].as_str().unwrap(), false)
                .is_err());
        }
        assert!(launcher.search("cmd", "setting").is_empty());
        assert!(launcher.search("蓝牙", "app").is_empty());
        assert!(launcher.search("calc", "folder").is_empty());
        assert!(launcher.search("", "").len() < launcher.search("", "app").len());
        assert!(launcher.search("", "setting").len() >= 50);
        assert!(launcher.search("cmd /c calc", "").is_empty());
        assert!(launcher.search("path:cmd", "").is_empty());
        assert!(launcher.search("cmd.exe & calc.exe", "").is_empty());
        assert!(launcher.open("cmd.exe", false).is_err());
        assert!(launcher.open("ms-settings:", false).is_err());
    }
}
