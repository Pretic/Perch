//! Settings that do not change the indexed scope may be persisted while
//! another connection holds SQLite's only writer. Coalesce to one small,
//! same-directory atomic record. The revision invalidates any stale record
//! left by a crash between a successful catalog commit and cleanup.
use super::*;
use rusqlite::{ErrorCode, OpenFlags, TransactionBehavior};
use std::io::{Read, Write};

const PENDING: &str = "catalog.sqlite3.settings-pending";
const REVISION: &str = "settings-revision";
const MAX_BYTES: u64 = 1024 * 1024;

pub(super) fn stage(catalog: &Path, name: &str, data: &[u8]) -> Result<()> {
    let id = getrandom::u64().map_err(|e| anyhow::anyhow!("创建设置临时文件失败 {e}"))?;
    let tmp = catalog.with_file_name(format!(".perch-prefs-{id:016x}.tmp"));
    let mut file = fs::File::create_new(&tmp)?;
    let result = (|| -> Result<()> {
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, catalog.with_file_name(name))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

pub(super) fn load_bytes(db: &Connection, name: &str, limit: u64) -> Option<Vec<u8>> {
    let catalog = db.path().filter(|s| !s.is_empty())?;
    let path = Path::new(catalog).with_file_name(name);
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > limit {
        return None;
    }
    let mut bytes = vec![];
    fs::File::open(path)
        .ok()?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

pub(super) fn immediate_db(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.busy_timeout(Duration::ZERO)?;
    Ok(db)
}

pub(super) fn busy(err: &anyhow::Error) -> bool {
    matches!(
        err.downcast_ref::<rusqlite::Error>()
            .and_then(rusqlite::Error::sqlite_error_code),
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
    )
}

#[derive(Deserialize, Serialize)]
struct Draft {
    revision: u64,
    settings: Settings,
}

fn committed(db: &Connection, settings: &Settings) -> Result<()> {
    let next = getrandom::u64().map_err(|e| anyhow::anyhow!("无法生成设置版本号 {e}"))?;
    store::set(db, "settings", settings)?;
    store::set(db, REVISION, &next)
}

// Called only after acquiring the profile and exclusive catalogue locks and
// validating the regular sidecar. A crash after commit can leave a draft whose
// revision is no longer current. Never treat a missing or damaged record as stale.
#[cfg(any(windows, test))]
pub(super) fn discard_superseded(db: &Connection, catalog: &Path) -> Result<()> {
    let file = catalog.with_file_name(PENDING);
    let record = load_bytes(db, PENDING, MAX_BYTES)
        .and_then(|raw| serde_json::from_slice::<Draft>(&raw).ok())
        .with_context(|| format!("无法核对待写设置。请备份并检查 {}", file.display()))?;
    let current = store::pref::<Option<u64>>(db, REVISION)?;
    ensure!(
        current.is_some_and(|revision| revision != record.revision),
        "有设置尚未写入，请等待索引空闲后重试"
    );
    fs::remove_file(&file).context("旧设置记录仍被占用，请稍后再试")
}

pub(super) fn restore(db: &Connection) -> Result<(Settings, bool)> {
    let old = store::pref::<Settings>(db, "settings")?;
    if let Some(record) = load_bytes(db, PENDING, MAX_BYTES)
        .and_then(|raw| serde_json::from_slice::<Draft>(&raw).ok())
    {
        if record.revision == store::pref::<u64>(db, REVISION)?
            && !old.scope_changed(&record.settings)
            && validate(&record.settings).is_ok()
        {
            return Ok((record.settings, true));
        }
    }
    Ok((old, false))
}

impl Settings {
    pub(super) fn scope_changed(&self, s: &Settings) -> bool {
        self.effective() != s.effective()
            || self.size_caps() != s.size_caps()
            || self.skip_system != s.skip_system
            || self.excluded != s.excluded
            || self.skip_build != s.skip_build
    }
}

impl App {
    // config_lock is held by the request handler. The ordinary lane never
    // waits for a long writer. Exclusions and type-filter changes must commit
    // together with their catalog updates and must not go into a side file.
    pub(super) fn save_preferences(
        &self,
        db: &mut Connection,
        old: &Settings,
        s: &Settings,
    ) -> Result<()> {
        let scope = old.scope_changed(s);
        db.busy_timeout(if scope {
            Duration::from_secs(4)
        } else {
            Duration::ZERO
        })?;
        let save = (|| -> Result<()> {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if !old.skip_system && s.skip_system {
                bootstrap::purge_system(&tx)?;
            }
            if old.excluded != s.excluded || old.skip_build != s.skip_build {
                scanner::Rules::build(s.clone(), &self.path, self.installed).purge(&tx)?;
            }
            if scope {
                s.apply_scope(&tx)?;
            }
            committed(&tx, s)?;
            let mut active = self.settings.lock().unwrap();
            if scope {
                self.version.fetch_add(1, SeqCst);
            }
            tx.commit()?;
            *active = s.clone();
            Ok(())
        })();
        if let Err(err) = save {
            if !busy(&err) {
                return Err(err);
            }
            if scope {
                bail!("索引正在更新，收录范围和其他更改均未保存。请暂停索引后重试。")
            }
            let record = Draft {
                revision: store::pref::<u64>(db, REVISION)?,
                settings: s.clone(),
            };
            let data = serde_json::to_vec(&record)?;
            ensure!(data.len() as u64 <= MAX_BYTES, "设置内容过长，未保存。");
            stage(&self.path, PENDING, &data)
                .context("未能写入设置，请检查数据目录的写入权限和剩余空间")?;
            *self.settings.lock().unwrap() = s.clone();
            self.pending_settings.store(true, SeqCst);
        } else {
            self.forget_pending();
        }
        Ok(())
    }

    fn forget_pending(&self) {
        if self.pending_settings.swap(false, SeqCst) {
            // A stale file cannot replay after the revision changed.
            let _ = fs::remove_file(self.path.with_file_name(PENDING));
        }
    }

    pub(super) fn flush_preferences(&self) {
        self.appearance.flush(&self.path);
        if !self.pending_settings.load(SeqCst) {
            return;
        }
        let Ok(_guard) = self.config_lock.try_lock() else {
            return;
        };
        if !self.pending_settings.load(SeqCst) {
            return;
        }
        let Ok(mut db) = immediate_db(&self.path) else {
            return;
        };
        let Ok(tx) = db.transaction_with_behavior(TransactionBehavior::Immediate) else {
            return;
        };
        let s = self.settings.lock().unwrap().clone();
        if committed(&tx, &s).is_ok() && tx.commit().is_ok() {
            self.forget_pending();
        }
    }

    pub(super) fn pending_preferences(&self) -> bool {
        self.pending_settings.load(SeqCst) || self.appearance.pending()
    }
}

pub(super) fn validate(s: &Settings) -> Result<()> {
    ensure!(
        s.size_caps().iter().all(|cap| (50..=500).contains(cap)),
        "各类文件的正文上限须为 50 至 500 MB 的整数"
    );
    ensure!(
        (1..=8).contains(&s.threads) && (1..=60).contains(&s.idle) && s.excluded.len() <= 4096,
        "请检查线程数、释放时间和排除名单"
    );
    ensure!(
        matches!(s.resume_minutes, 0 | 2 | 10 | 30),
        "请选择有效的搜索保留时间"
    );
    ensure!(
        names::Ranking::parse(&s.ranking).is_some(),
        "请选择有效的推荐排序"
    );
    recognition::validate(&s.ocr_engine, &s.ocr_data)?;
    ensure!(
        !s.ocr || s.ocr_pdf || s.ocr_images,
        "请至少勾选一类 OCR 文件"
    );
    assistant::validate_bindings(
        &s.hotkey,
        if s.tool_capture {
            &s.capture_hotkey
        } else {
            "Off"
        },
        assistant::follow_key(&s.follow_key, s.follow)?,
    )?;
    portal::validate(s)?;
    assistant::check_extra(s)?;
    ensure!(
        matches!(s.density.as_str(), "compact" | "standard"),
        "请选择界面密度"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Directory(PathBuf);
    impl Directory {
        fn new() -> Result<Self> {
            let id = getrandom::u64().map_err(|_| anyhow::anyhow!("temporary directory"))?;
            let path = std::env::temp_dir().join(format!("perch-prefs-{id:016x}"));
            fs::create_dir(&path)?;
            Ok(Self(path))
        }
    }
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn locked_catalog_preserves_latest_preferences_and_theme_independently() -> Result<()> {
        let dir = Directory::new()?;
        let app = App::start(dir.0.clone())?;
        struct Guard(Arc<App>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.shutdown();
            }
        }
        let guard = Guard(app);
        let app = &guard.0;
        app.request(json!({"op":"pause","enabled":true}))?;
        let mut db = store::connect(&app.path)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        thread::scope(|tasks| -> Result<()> {
            let colors = tasks.spawn(|| -> Result<()> {
                for id in ["night", "neon", "cloud", "auto", "mint", "neon"] {
                    let got = app.request(json!({"op":"appearance","theme":id}))?;
                    assert_eq!(got["theme"], id);
                }
                Ok(())
            });
            let keys = tasks.spawn(|| -> Result<()> {
                let mut s = app.settings.lock().unwrap().clone();
                s.ocr_hotkey = "Alt+Q".into();
                s.capture_hotkey = "Alt+A".into();
                s.remember_folders = false;
                for n in [2, 3, 5, 4] {
                    s.threads = n;
                    app.request(json!({"op":"settings","settings":s}))?;
                }
                Ok(())
            });
            colors.join().unwrap()?;
            keys.join().unwrap()?;
            Ok(())
        })?;
        let (settings, staged) = restore(&tx)?;
        assert!(staged);
        assert!(!settings.remember_folders);
        assert_eq!(settings.threads, 4);
        assert_eq!(settings.ocr_hotkey, "Alt+Q");
        assert_eq!(settings.capture_hotkey, "Alt+A");
        assert_eq!(app.appearance.current().name(), "neon");
        assert_ne!(store::pref::<Settings>(&tx, "settings")?.threads, 4);
        tx.rollback()?;
        app.flush_preferences();
        drop(db);
        drop(guard);
        let db = store::connect(&dir.0.join("catalog.sqlite3"))?;
        assert_eq!(store::pref::<Settings>(&db, "settings")?.threads, 4);
        assert_eq!(store::pref::<String>(&db, "theme")?, "neon");
        assert!(!dir.0.join(PENDING).exists());
        Ok(())
    }

    #[test]
    fn staged_settings_cannot_change_scope_or_resurrect_an_old_revision() -> Result<()> {
        let dir = Directory::new()?;
        let path = dir.0.join("catalog.sqlite3");
        let db = store::create_new(&path)?;
        store::init(&db)?;
        let old = Settings::default();
        let mut draft = Draft {
            revision: 0,
            settings: old.clone(),
        };
        draft.settings.excluded = "hidden".into();
        stage(&path, PENDING, &serde_json::to_vec(&draft)?)?;
        assert!(!restore(&db)?.1);
        draft.settings.excluded.clear();
        // Size changes have the same scope implications as excluding paths.
        draft.settings.word_max_mb = 50;
        stage(&path, PENDING, &serde_json::to_vec(&draft)?)?;
        assert!(!restore(&db)?.1);
        draft.settings.word_max_mb = old.word_max_mb;
        draft.settings.excel_max_mb = 500;
        stage(&path, PENDING, &serde_json::to_vec(&draft)?)?;
        assert!(!restore(&db)?.1);
        draft.settings.excel_max_mb = old.excel_max_mb;
        draft.settings.threads = 0;
        stage(&path, PENDING, &serde_json::to_vec(&draft)?)?;
        assert!(!restore(&db)?.1);
        draft.settings.threads = 4;
        stage(&path, PENDING, &serde_json::to_vec(&draft)?)?;
        assert!(restore(&db)?.1);
        let tx = db.unchecked_transaction()?;
        committed(&tx, &old)?;
        tx.commit()?;
        let (restored, pending) = restore(&db)?;
        assert!(!pending);
        assert_eq!(restored.threads, old.threads);
        Ok(())
    }
}
