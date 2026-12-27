//! One persisted theme per catalog. This preference is deliberately independent
//! of the settings form, so changing color never submits an unfinished edit.
use crate::{preferences, store, App};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

#[derive(Default, Copy, Clone, Eq, PartialEq, Debug)]
#[repr(u8)]
pub(crate) enum Theme {
    #[default]
    Mint,
    Night,
    Neon,
    Cloud,
    Auto,
}

#[cfg(any(windows, test))]
pub(crate) const PHASES: [&str; 5] = ["dawn", "day", "breeze", "sunset", "dusk"];
#[cfg(any(windows, test))]
pub(crate) fn phase_at(hour: u16) -> usize {
    match hour {
        5..=8 => 0,
        9..=13 => 1,
        14..=16 => 2,
        17..=20 => 3,
        _ => 4,
    }
}
#[cfg(windows)]
pub(crate) fn local_phase() -> usize {
    phase_at(unsafe { windows::Win32::System::SystemInformation::GetLocalTime() }.wHour)
}
#[cfg(all(test, not(windows)))]
pub(crate) fn local_phase() -> usize {
    phase_at(12)
}

impl Theme {
    const ALL: [Self; 5] = [Self::Mint, Self::Night, Self::Neon, Self::Cloud, Self::Auto];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Mint => "mint",
            Self::Night => "night",
            Self::Neon => "neon",
            Self::Cloud => "cloud",
            Self::Auto => "auto",
        }
    }
    pub(crate) fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.name() == s)
    }

    #[cfg(any(windows, test))]
    pub(crate) fn resource(self) -> usize {
        if self == Self::Auto {
            105 + local_phase()
        } else {
            101 + self as usize
        }
    }

    // Only replace the default on the root tag. CSS, preview cards and
    // scripts are allowed to use the very same attribute later in the page.
    #[cfg(any(windows, test))]
    pub(crate) fn page(self, html: &'static str) -> std::borrow::Cow<'static, str> {
        use std::borrow::Cow;
        if self == Self::Mint {
            return Cow::Borrowed(html);
        }
        let Some(start) = html.find("<html ") else {
            return Cow::Borrowed(html);
        };
        let Some(end) = html[start..].find('>').map(|i| start + i) else {
            return Cow::Borrowed(html);
        };
        let attr = if self == Self::Auto {
            format!(
                r#"data-theme="cloud" data-cycle="{}""#,
                PHASES[local_phase()]
            )
        } else {
            format!(r#"data-theme="{}""#, self.name())
        };
        let mut page = html.to_owned();
        let marker = "data-theme=\"mint\"";
        if let Some(offset) = html[start..end].find(marker) {
            let pos = start + offset;
            page.replace_range(pos..pos + marker.len(), &attr);
        } else {
            page.insert_str(end, &format!(" {attr}"));
        }
        Cow::Owned(page)
    }
}

pub(crate) struct Appearance {
    current: AtomicU8,
    pending: AtomicBool,
    writer: std::sync::Mutex<()>,
}

// A single, replaceable preference while an index transaction owns SQLite's
// writer slot. It lives beside the catalog, never in the working directory.
// Only a known theme name is accepted, not a path or an arbitrary preference.
const PENDING: &str = "catalog.sqlite3.theme-pending";

fn persist(catalog: &Path, theme: Theme) -> Result<()> {
    let db = preferences::immediate_db(catalog)?;
    store::set(&db, "theme", &theme.name())
}

impl Appearance {
    pub(crate) fn load(db: &Connection) -> Result<Self> {
        let raw: Option<String> = db
            .query_row("SELECT v FROM prefs WHERE k='theme'", [], |row| row.get(0))
            .optional()?;
        // Future/unknown themes and malformed optional values must never
        // lock a user out of the catalog.
        let theme = raw
            .as_deref()
            .and_then(|v| serde_json::from_str::<String>(v).ok())
            .and_then(|v| Theme::parse(&v))
            .unwrap_or_default();
        let staged = preferences::load_bytes(db, PENDING, 16)
            .and_then(|bytes| Theme::parse(std::str::from_utf8(&bytes).ok()?));
        Ok(Self {
            current: AtomicU8::new(staged.unwrap_or(theme) as u8),
            pending: AtomicBool::new(staged.is_some()),
            writer: std::sync::Mutex::new(()),
        })
    }

    pub(crate) fn current(&self) -> Theme {
        Theme::ALL[self.current.load(Ordering::Acquire) as usize]
    }

    fn save(&self, catalog: &Path, next: Theme) -> Result<()> {
        let _guard = self.writer.lock().unwrap();
        if self.current() == next {
            return Ok(());
        }
        // Once staged, every newer choice must replace the file first.
        // Otherwise a late retry or restart could resurrect an older choice.
        let stage_next = self.pending.load(Ordering::Acquire)
            || match persist(catalog, next) {
                Ok(()) => false,
                Err(e) if preferences::busy(&e) => true,
                Err(e) => return Err(e),
            };
        if stage_next {
            preferences::stage(catalog, PENDING, next.name().as_bytes())?;
            self.pending.store(true, Ordering::Release);
        }
        self.current.store(next as u8, Ordering::Release);
        Ok(())
    }

    pub(crate) fn pending(&self) -> bool {
        self.pending.load(Ordering::Acquire)
    }

    // Idempotent even if the application exits between commit and removal.
    // Never block the scanner on a UI worker or touch a running index job.
    pub(crate) fn flush(&self, catalog: &Path) {
        if !self.pending() {
            return;
        }
        let Ok(_guard) = self.writer.try_lock() else {
            return;
        };
        if !self.pending() || persist(catalog, self.current()).is_err() {
            return;
        }
        if let Err(e) = fs::remove_file(catalog.with_file_name(PENDING)) {
            if e.kind() != std::io::ErrorKind::NotFound {
                return;
            }
        }
        self.pending.store(false, Ordering::Release);
    }
}

impl App {
    pub(crate) fn appearance_request(&self, request: &Value) -> Result<Value> {
        if let Some(value) = request.get("theme") {
            let next = value
                .as_str()
                .and_then(Theme::parse)
                .context("请选择有效的主题。")?;
            self.appearance
                .save(&self.path, next)
                .context("无法保存主题，已保留原有配色")?;
        }
        Ok(json!({"theme":self.appearance.current().name()}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::PathBuf};

    #[test]
    fn shortcut_icons_follow_the_installed_exe_and_not_the_arp_cache() {
        let maker = include_str!("../../installer/make_msi.py");
        let product = maker
            .lines()
            .find_map(|line| line.strip_prefix("PRODUCT_CODE = '"))
            .and_then(|tail| tail.strip_suffix('\''))
            .expect("missing MSI product code");
        assert!(include_str!("../../installer/upgrade.rs")
            .contains(&format!("const PRODUCT: &str = \"{product}\";")));
        assert!(include_str!("../../installer/engine.rs").contains("upgrade::PRODUCT"));
        assert!(maker.contains("ARP_ICON = 'Perch.ico'"));
        assert!(maker.contains("'ARPPRODUCTICON':ARP_ICON"));
        let links = include_str!("platform/windows/theme_links.rs");
        assert!(!links.contains(product) && !links.contains(r"Microsoft\Installer"));
        assert!(links.contains("old.as_os_str().is_empty()"));
        assert!(links.contains("SetIconLocation(&HSTRING::from(exe.as_os_str()), desired)"));
    }

    #[test]
    fn theme_ids_and_root_attribute() {
        const HTML: &str = concat!(
            r#"<!doctype html><html lang="zh-CN" data-theme="mint">"#,
            r#"<style>[data-theme="mint"]{}</style>"#
        );
        for (i, theme) in Theme::ALL[..4].iter().enumerate() {
            assert_eq!(theme.resource(), 101 + i);
            let page = theme.page(HTML);
            assert!(page.contains(&format!(
                "<html lang=\"zh-CN\" data-theme=\"{}\">",
                theme.name()
            )));
            assert!(page.ends_with("<style>[data-theme=\"mint\"]{}</style>"));
            for original in [
                include_str!("../ui/index.html"),
                include_str!("../ui/quick.html"),
            ] {
                let rendered = theme.page(original);
                let root = rendered
                    .split_once("<html ")
                    .unwrap()
                    .1
                    .split('>')
                    .next()
                    .unwrap();
                assert_eq!(root.matches("data-theme=").count(), 1);
                assert!(root.contains(&format!("data-theme=\"{}\"", theme.name())));
                assert_eq!(
                    rendered.split_once("<head>").unwrap().1,
                    original.split_once("<head>").unwrap().1
                );
            }
        }
    }

    #[test]
    fn clock_wraps_in_soft_light() {
        for (hour, key) in "444440000111112223333444".bytes().enumerate() {
            assert_eq!(phase_at(hour as u16), usize::from(key - b'0'));
        }
        assert!((105..=109).contains(&Theme::Auto.resource()));
        for html in [
            include_str!("../ui/index.html"),
            include_str!("../ui/quick.html"),
        ] {
            let page = Theme::Auto.page(html);
            let header = page.split_once("<head>").unwrap().0;
            assert!(header.contains(r#"data-theme="cloud" data-cycle="#));
            assert_eq!(header.matches("data-cycle=").count(), 1);
        }
    }

    #[test]
    fn old_or_unknown_theme_is_mint() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE prefs(k TEXT PRIMARY KEY, v TEXT NOT NULL)")?;
        assert_eq!(Appearance::load(&db)?.current(), Theme::Mint);
        for value in ["{invalid", "\"future\"", "null", "42"] {
            db.execute("INSERT OR REPLACE INTO prefs VALUES('theme',?)", [value])?;
            assert_eq!(Appearance::load(&db)?.current(), Theme::Mint);
        }
        Ok(())
    }

    #[test]
    fn restore_isolation_and_write_failure() -> Result<()> {
        struct Dir(PathBuf);
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let n = getrandom::u64().map_err(|_| anyhow::anyhow!("temp directory"))?;
        let path = std::env::temp_dir().join(format!("perch-theme-{n:016x}"));
        fs::create_dir(&path)?;
        let dir = Dir(path);
        let app = App::start(dir.0.clone())?;
        let read = || app.request(json!({"op":"appearance"}));
        let write = |value: Value| app.request(json!({"op":"appearance","theme":value}));
        assert_eq!(read()?["theme"], "mint");
        let db = store::connect(&app.path)?;
        let prefs = serde_json::to_value(store::pref::<crate::Settings>(&db, "settings")?)?;
        for id in ["night", "neon", "cloud", "mint", "auto", "night"] {
            assert_eq!(write(json!(id))?["theme"], id);
            assert_eq!(read()?["theme"], id);
            assert_eq!(Appearance::load(&db)?.current().name(), id);
        }
        assert_eq!(
            prefs,
            serde_json::to_value(store::pref::<crate::Settings>(&db, "settings")?)?
        );
        let mut saved = prefs;
        saved["theme"] = json!("mint");
        saved["threads"] = json!(3);
        app.request(json!({"op":"settings","settings":saved}))?;
        assert_eq!(read()?["theme"], "night");
        for invalid in [
            json!("bad"),
            json!("Night"),
            json!(true),
            Value::Null,
            json!("<script>"),
        ] {
            assert!(write(invalid).is_err());
        }
        db.execute_batch("CREATE TRIGGER block_theme BEFORE INSERT ON prefs WHEN NEW.k='theme' BEGIN SELECT RAISE(ABORT,'read-only test'); END;")?;
        assert!(write(json!("cloud")).is_err());
        assert_eq!(read()?["theme"], "night");
        assert_eq!(Appearance::load(&db)?.current(), Theme::Night);
        drop(db);
        app.shutdown();
        drop(app);
        let reopened = App::start(dir.0.clone())?;
        assert_eq!(reopened.appearance.current(), Theme::Night);
        assert_eq!(reopened.settings.lock().unwrap().threads, 3);
        reopened.shutdown();
        Ok(())
    }
}
