//! Opt-in expansion after a names-only first run. The marker is created before
//! the worker starts and consumed atomically with the initial roots. A valid,
//! empty catalog is a user choice, never a sign to repopulate folders.
use super::*;

const GUIDE: &str = "starter-v1";
#[derive(Default, Serialize, Deserialize)]
struct Guide {
    pending: bool,
    ready: bool,
    paths: Vec<String>,
}

pub(crate) fn schedule(db: &Connection, fresh: bool) -> Result<()> {
    if fresh && cfg!(all(windows, not(test))) {
        arm(db)?;
    }
    Ok(())
}
fn arm(db: &Connection) -> Result<()> {
    store::set(
        db,
        GUIDE,
        &Guide {
            pending: true,
            ..Default::default()
        },
    )
}
fn load(db: &Connection) -> Result<Option<Guide>> {
    store::pref(db, GUIDE)
}
fn hide(db: &Connection) -> Result<()> {
    db.execute("DELETE FROM prefs WHERE k=?", [GUIDE])?;
    Ok(())
}
pub(crate) fn guide(db: &Connection) -> Result<Value> {
    let Some(mut info) = load(db)? else {
        return Ok(Value::Null);
    };
    if info.ready && info.paths.is_empty() && !scanner::roots(db)?.is_empty() {
        return Ok(Value::Null);
    }
    if !info.paths.is_empty() {
        let roots = scanner::roots(db)?;
        info.paths
            .retain(|s| roots.iter().any(|(path, _)| path == s));
        if info.paths.is_empty() {
            return Ok(Value::Null);
        }
    }
    Ok(serde_json::to_value(info)?)
}
pub(crate) fn choose(db: &mut Connection, action: &str) -> Result<bool> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let full = match action {
        "full" => {
            let info = load(&tx)?.context("没有待设置的常用文件夹")?;
            ensure!(!info.pending, "正在读取常用文件夹，请稍候");
            let mut count = 0;
            for path in &info.paths {
                // No stale re-adds, and do not reduce an existing semantic policy.
                count += tx.execute(
                    "INSERT OR IGNORE INTO active(root) SELECT path FROM roots WHERE path=?",
                    [path],
                )?;
            }
            count != 0
        }
        "dismiss" => false,
        _ => bail!("请选择常用目录的收录方式"),
    };
    hide(&tx)?;
    tx.commit()?;
    Ok(full)
}

/// Runs on DocumentIndex, never during window creation. Failures to resolve
/// individual folders do not block the rest of the app or system launcher.
pub(crate) fn prepare(db: &mut Connection) -> Result<Vec<String>> {
    if cfg!(windows) && !store::pref::<bool>(db, "system-filter-v1")? {
        // Also honor the new default when opening a paused, older catalog.
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if store::pref::<Settings>(&tx, "settings")?.skip_system {
            purge_system(&tx)?;
        }
        store::set(&tx, "system-filter-v1", &true)?;
        tx.commit()?;
    }
    if load(db)?.is_some_and(|g| g.pending) {
        seed(db, known_folders())?;
    }
    Ok(load(db)?
        .filter(|g| !g.ready && !g.pending)
        .map(|g| g.paths)
        .unwrap_or_default())
}
fn seed(db: &mut Connection, paths: Vec<String>) -> Result<()> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if !load(&tx)?.is_some_and(|g| g.pending) {
        return Ok(());
    }
    if !scanner::roots(&tx)?.is_empty() {
        // The user picked a folder before discovery completed.
        hide(&tx)?;
    } else {
        for path in &paths {
            tx.execute("INSERT INTO roots(path) VALUES(?)", [path])?;
        }
        store::set(
            &tx,
            GUIDE,
            &Guide {
                ready: paths.is_empty(),
                pending: false,
                paths,
            },
        )?;
    }
    tx.commit()?;
    Ok(())
}
pub(crate) fn complete(db: &mut Connection) -> Result<()> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if let Some(mut g) = load(&tx)? {
        g.ready = true;
        store::set(&tx, GUIDE, &g)?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(not(windows))]
fn known_folders() -> Vec<String> {
    Vec::new()
}

#[cfg(windows)]
fn known_folders() -> Vec<String> {
    use windows::Win32::{System::Com::*, UI::Shell::*};
    let apartment =
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    let profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
    let ids = [
        FOLDERID_Desktop,
        FOLDERID_Documents,
        FOLDERID_Downloads,
        FOLDERID_Pictures,
    ];
    let paths = discover(
        profile.as_deref(),
        |i| unsafe {
            SHGetKnownFolderPath(&ids[i], KF_FLAG_DONT_VERIFY, None)
                .ok()
                .and_then(|raw| {
                    let path = raw.to_string().ok();
                    CoTaskMemFree(Some(raw.0.cast()));
                    path.map(PathBuf::from)
                })
        },
        |p| launcher::local_disk(p) && check_root(p, true).is_ok(),
    );
    if apartment.is_ok() {
        unsafe { CoUninitialize() }
    }
    paths
}

#[cfg(any(windows, test))]
fn discover(
    profile: Option<&Path>,
    known: impl Fn(usize) -> Option<PathBuf>,
    usable: impl Fn(&Path) -> bool,
) -> Vec<String> {
    let mut paths = Vec::new();
    let home = profile.map(|p| PathBuf::from(p.to_string_lossy().to_lowercase()));
    for (i, base) in ["Desktop", "Documents", "Downloads", "Pictures"]
        .into_iter()
        .enumerate()
    {
        // A known folder can be redirected to a share, the profile itself
        // or even a whole volume. Never broaden the scope on this basis.
        let valid = |p: &PathBuf| {
            p.is_absolute()
                && p.file_name().is_some()
                && !home
                    .as_ref()
                    .is_some_and(|h| h.starts_with(p.to_string_lossy().to_lowercase()))
                && usable(p)
        };
        let path = known(i)
            .filter(valid)
            .or_else(|| profile.map(|h| h.join(base)).filter(valid));
        if let Some(p) = path {
            push_path(&mut paths, p);
        }
    }
    paths
}

#[cfg(any(windows, test))]
fn push_path(paths: &mut Vec<String>, folder: PathBuf) {
    // SHGetKnownFolderPath does not include a trailing separator.
    let Some(path) = folder.to_str() else { return };
    let key = PathBuf::from(path.to_lowercase());
    if !paths.iter().any(|p| key.starts_with(p.to_lowercase())) {
        paths.retain(|p| !PathBuf::from(p.to_lowercase()).starts_with(&key));
        paths.push(path.to_owned());
    }
}

pub(crate) fn drives() -> Vec<String> {
    #[cfg(windows)]
    {
        let bits = unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() };
        (b'A'..=b'Z')
            .filter(|letter| bits & (1 << (letter - b'A')) != 0)
            .map(|letter| format!("{}:\\", letter as char))
            .filter(|root| launcher::local_disk(Path::new(root)))
            .collect()
    }
    #[cfg(not(windows))]
    Vec::new()
}

#[cfg(any(windows, test))]
fn system_components<'a>(
    drive: u8,
    system_drive: u8,
    mut it: impl Iterator<Item = &'a str>,
) -> bool {
    if !(drive.eq_ignore_ascii_case(&b'C') || drive.eq_ignore_ascii_case(&system_drive)) {
        return false;
    }
    let Some(first) = it.next() else { return false };
    if first.eq_ignore_ascii_case("Users") {
        // Only the actual profile AppData. A project such as Documents\AppData is valid.
        return it.nth(1).is_some_and(|n| n.eq_ignore_ascii_case("AppData"));
    }
    [
        "Windows",
        "Windows.old",
        "Program Files",
        "Program Files (x86)",
        "ProgramData",
        "PerfLogs",
        "Recovery",
        "Boot",
        "EFI",
        "Config.Msi",
        "MSOCache",
        "$Windows.~BT",
        "$Windows.~WS",
        "$WinREAgent",
        "Documents and Settings",
        "System Volume Information",
        "$Recycle.Bin",
    ]
    .iter()
    .any(|n| first.eq_ignore_ascii_case(n))
}
pub(crate) fn system_path(p: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        static DRIVE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
        let mut it = p.components();
        let Some(Component::Prefix(prefix)) = it.next() else {
            return false;
        };
        let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
            return false;
        };
        let system_drive = *DRIVE.get_or_init(|| {
            std::env::var("SystemDrive")
                .ok()
                .and_then(|s| s.bytes().next())
                .unwrap_or(b'C')
        });
        if it.next() != Some(Component::RootDir) {
            return false;
        }
        system_components(
            drive,
            system_drive,
            it.map(|c| c.as_os_str().to_str().unwrap_or("")),
        )
    }
    #[cfg(not(windows))]
    {
        let _ = p;
        false
    }
}

/// Called inside the settings transaction when system exclusion is turned on.
/// This also covers paused indexes, offline sources and previously cached OCR.
pub(crate) fn purge_system(db: &Connection) -> Result<()> {
    let roots = scanner::roots(db)?;
    let mut nested = false;
    for (root, _) in &roots {
        let p = Path::new(root);
        if system_path(p) {
            db.execute("DELETE FROM docs WHERE root=?", [root])?;
            db.execute("DELETE FROM entries WHERE root=?", [root])?;
        } else if (p.parent().is_none() && system_path(&p.join("Windows")))
            || (p.components().count() <= 4
                && p.components()
                    .nth(2)
                    .is_some_and(|c| c.as_os_str().eq_ignore_ascii_case("Users")))
        {
            // Only a drive, Users or an individual profile could contain hidden
            // system descendants. Filter all such roots in one pass at most.
            nested = true;
        }
    }
    if nested {
        purge_matching(db, |s| system_path(Path::new(s)))?;
    }
    Ok(())
}
fn purge_matching(db: &Connection, blocked: impl Fn(&str) -> bool) -> Result<()> {
    for table in ["docs", "entries"] {
        // A bounded page of rowids instead of materializing every path.
        let mut check = db.prepare(&format!(
            "SELECT id,path FROM {table} NOT INDEXED WHERE id>? ORDER BY id LIMIT 2048"
        ))?;
        let mut del = db.prepare(&format!("DELETE FROM {table} WHERE id=?"))?;
        let mut cursor = i64::MIN;
        loop {
            let mut matches = Vec::new();
            let mut count = 0;
            {
                let mut rows = check.query([cursor])?;
                while let Some(row) = rows.next()? {
                    cursor = row.get(0)?;
                    if blocked(row.get_ref(1)?.as_str()?) {
                        matches.push(cursor);
                    }
                    count += 1;
                }
            }
            for id in matches {
                del.execute([id])?;
            }
            if count < 2048 {
                break;
            }
        }
    }
    Ok(())
}

pub(crate) fn valid_root(p: &Path) -> bool {
    // Check parent components first. Otherwise an explicit root inside a
    // junction would follow the link even with WalkDir::follow_links(false).
    #[cfg(windows)]
    {
        let mut chain: Vec<_> = p.ancestors().filter(|x| x.has_root()).collect();
        chain.reverse();
        !chain.is_empty()
            && chain.into_iter().all(|dir| {
                dir.symlink_metadata().is_ok_and(|m| {
                    scanner::readable_directory(dir, &m)
                })
            })
    }
    #[cfg(not(windows))]
    {
        p.symlink_metadata()
            .is_ok_and(|m| m.is_dir() && !m.is_symlink())
    }
}

pub(crate) fn check_root(p: &Path, skip_system: bool) -> Result<()> {
    ensure!(
        !p.components().any(|x| x == std::path::Component::ParentDir),
        "请选择实际文件夹路径"
    );
    ensure!(
        !skip_system || !system_path(p),
        "此位置属于系统目录。若确需收录，请先在设置中关闭系统目录排除。"
    );
    ensure!(
        valid_root(p),
        "无法访问该目录，或路径包含链接、重解析点或脱机文件夹。请选择本地实际文件夹。"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn db() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        Ok(db)
    }
    #[test]
    fn fresh_only_and_no_repopulation() -> Result<()> {
        let mut db = db()?;
        schedule(&db, false)?;
        assert!(prepare(&mut db)?.is_empty());
        assert!(guide(&db)?.is_null());
        arm(&db)?;
        assert_eq!(guide(&db)?["pending"], true);
        seed(&mut db, vec!["Desktop".into(), "Downloads".into()])?;
        assert_eq!(guide(&db)?["pending"], false);
        assert_eq!(prepare(&mut db)?, vec!["Desktop", "Downloads"]);
        assert_eq!(
            db.query_row("SELECT count(*) FROM active", [], |r| r.get::<_, i64>(0))?,
            0
        );
        db.execute("DELETE FROM roots WHERE path='Desktop'", [])?;
        complete(&mut db)?;
        assert!(prepare(&mut db)?.is_empty());
        assert_eq!(
            guide(&db)?,
            json!({"paths":["Downloads"],"ready":true,"pending":false})
        );
        assert!(choose(&mut db, "full")?);
        assert_eq!(
            db.query_row("SELECT root FROM active", [], |r| r.get::<_, String>(0))?,
            "Downloads"
        );
        assert!(guide(&db)?.is_null());
        db.execute("DELETE FROM roots", [])?;
        schedule(&db, false)?;
        seed(&mut db, vec!["Desktop".into()])?;
        assert!(scanner::roots(&db)?.is_empty());
        Ok(())
    }
    #[test]
    fn explicit_selection_wins_discovery_race() -> Result<()> {
        let mut db = db()?;
        arm(&db)?;
        db.execute("INSERT INTO roots(path) VALUES('Mine')", [])?;
        seed(&mut db, vec!["Desktop".into()])?;
        assert_eq!(scanner::roots(&db)?, vec![("Mine".into(), 0)]);
        assert!(guide(&db)?.is_null());
        arm(&db)?;
        assert!(!choose(&mut db, "dismiss")?);
        seed(&mut db, vec!["Downloads".into()])?;
        assert!(guide(&db)?.is_null());
        assert_eq!(scanner::roots(&db)?, vec![("Mine".into(), 0)]);
        Ok(())
    }
    #[test]
    fn dedup_redirected_folders() {
        let mut paths = Vec::new();
        for path in ["Docs/Work", "docs", "Docs", "DOCS/More", "Docs-other"] {
            push_path(&mut paths, PathBuf::from(path));
        }
        assert_eq!(paths, vec!["docs", "Docs-other"]);
    }
    #[test]
    fn windows_exclusion_is_path_aware() {
        let is = |d: u8, rest: &str| system_components(d, b'E', rest.split('/'));
        for p in [
            "Windows/System32",
            "Program Files",
            "PROGRAM FILES (x86)/foo",
            "ProgramData/apps",
            "users/Me/appdata/Local",
            "PerfLogs",
        ] {
            assert!(is(b'C', p));
            assert!(is(b'e', p));
            assert!(!is(b'D', p));
        }
        for p in [
            "Users/Me/Downloads",
            "Projects/Windows/System32",
            "Windows Project",
            "Users/Public/Documents",
            "Users/Me/Documents/AppData",
        ] {
            assert!(!is(b'C', p));
        }
    }

    #[test]
    fn simulate_known_folder_api_and_fallback() {
        let root = if cfg!(windows) {
            PathBuf::from("C:/")
        } else {
            PathBuf::from("/")
        };
        let home = root.join("Users").join("Alice");
        let redirected = root.join("本地企业资料").join("文档");
        let invalid = root.join("offline");
        let found = discover(
            Some(&home),
            |i| {
                Some(match i {
                    0 => home.join("Desktop"),
                    1 => redirected.clone(),
                    2 => invalid.clone(),
                    _ => home.parent().unwrap().to_path_buf(),
                })
            },
            |path| path != invalid,
        );
        assert_eq!(
            found.into_iter().map(PathBuf::from).collect::<Vec<_>>(),
            vec![
                home.join("Desktop"),
                redirected,
                home.join("Downloads"),
                home.join("Pictures")
            ]
        );
        assert!(discover(None, |_| Some(root.clone()), |_| true).is_empty());
    }
    #[test]
    fn purge_previously_indexed_system_records_without_touching_projects() -> Result<()> {
        let db = db()?;
        db.execute_batch(r"INSERT INTO roots(path) VALUES('C:\');
            INSERT INTO active VALUES('C:\');
            INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
            VALUES('C:\','C:\Users\a\AppData\v.txt','v.txt','txt','text',0,1,'',''),
            ('C:\','C:\Windows\win.txt','win.txt','txt','text',0,1,'',''),
            ('C:\','C:\My\Windows\plan.txt','plan.txt','txt','text',0,1,'','');
            INSERT INTO docs(root,path,name,ext,kind,n,err) SELECT root,path,name,ext,kind,0,'' FROM entries;")?;
        purge_matching(&db, |p| system_components(b'C', b'C', p[3..].split('\\')))?;
        for table in ["entries", "docs"] {
            let sql = format!("SELECT count(*),min(name) FROM {table}");
            let r = db.query_row(&sql, [], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?;
            assert_eq!(r, (1, "plan.txt".into()));
        }
        Ok(())
    }

    #[cfg(not(windows))]
    #[test]
    fn starter_scan_then_enable_full_text() -> Result<()> {
        struct Tmp(PathBuf);
        impl Drop for Tmp {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        struct Running(Arc<App>);
        impl Drop for Running {
            fn drop(&mut self) {
                self.0.shutdown();
            }
        }
        let id = getrandom::u64().map_err(|_| anyhow::anyhow!("test id"))?;
        let tmp = Tmp(std::env::temp_dir().join(format!("perch-guide-{id:016x}")));
        let data = tmp.0.join("db");
        let docs = tmp.0.join("文档");
        let personal = tmp.0.join("桌面");
        let nested = docs.join("下级");
        fs::create_dir_all(&data)?;
        fs::create_dir_all(&nested)?;
        fs::create_dir(&personal)?;
        fs::write(nested.join("参考.txt"), "拟定审核意见")?;
        fs::write(personal.join("资料.txt"), "测试内容")?;
        fs::write(personal.join(".excluded.txt"), "忽略")?;
        std::os::unix::fs::symlink(&nested, personal.join("跳转"))?;
        {
            let mut db = store::create_new(&data.join("catalog.sqlite3"))?;
            store::init(&db)?;
            arm(&db)?;
            seed(
                &mut db,
                vec![docs.display().to_string(), personal.display().to_string()],
            )?;
        }
        let run = Running(App::start(data.clone())?);
        let app = &run.0;
        let wait = |full: bool| -> Result<Value> {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let state = app.request(json!({"op":"status"}))?;
                let ready = if full {
                    state["indexed"] == 2
                } else {
                    state["guide"]["ready"] == true
                };
                if ready {
                    return Ok(state);
                }
                ensure!(Instant::now() < deadline, "index timeout {state}");
                thread::sleep(Duration::from_millis(20));
            }
        };
        let state = wait(false)?;
        assert_eq!(state["files"], 2);
        assert_eq!(state["folders"], 1);
        assert_eq!(state["indexed"], 0);
        app.request(json!({"op":"guide","action":"full"}))?;
        assert!(wait(true)?["guide"].is_null());
        app.request(json!({"op":"remove","path":docs}))?;
        app.request(json!({"op":"remove","path":personal}))?;
        drop(run);
        let reopened = Running(App::start(data)?);
        assert_eq!(
            reopened.0.request(json!({"op":"status"}))?["roots"],
            json!([])
        );
        Ok(())
    }
}
