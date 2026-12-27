//! Move only the index while no desktop workers are running. Never rename or
//! recursively delete either profile. The small location record is the commit point.
use super::profile::{metadata, validate};
use crate::{preferences, store};
use anyhow::{bail, ensure, Context, Result};
use perch_platform::path_key;
use rusqlite::{
    backup::{Backup, StepResult},
    Connection, OpenFlags,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
};

const DB: &str = "catalog.sqlite3";
const LOCATION: &str = ".perch-index.json";
const ID: &str = "index-location-id";
const SUBDIR: &str = "Perch-Index";
#[derive(Serialize, Deserialize)]
struct Location {
    path: Option<PathBuf>,
    id: String,
}

fn existing(path: &Path) -> Result<Connection> {
    ensure!(
        metadata(path)?.is_some_and(|m| m.is_file() && m.len() > 0),
        "索引文件不存在。请检查磁盘连接和位置 {}",
        path.display()
    );
    Ok(Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?)
}

pub(super) fn active(root: &Path) -> Result<PathBuf> {
    let record = root.join(LOCATION);
    let Some(m) = metadata(&record)? else {
        return validate(root.join("Data"));
    };
    ensure!(
        m.is_file() && m.len() < 65536,
        "索引位置记录异常，请检查 {}",
        record.display()
    );
    let mut buf = Vec::new();
    fs::File::open(record)?.take(65536).read_to_end(&mut buf)?;
    let loc: Location = serde_json::from_slice(&buf).context("无法读取索引位置记录")?;
    let dir = if let Some(path) = loc.path {
        ensure!(
            path.file_name().is_some_and(|f| f == SUBDIR),
            "索引位置记录无效"
        );
        check_local(&path)
            .with_context(|| format!("请连接索引所在的本地磁盘 {}", path.display()))?;
        path
    } else {
        root.join("Data")
    };
    let dir = validate(dir)?;
    let db = existing(&dir.join(DB))?;
    ensure!(
        !loc.id.is_empty() && store::pref::<String>(&db, ID)? == loc.id,
        "当前磁盘上的资料库与迁移记录不匹配，请连接正确的磁盘。"
    );
    Ok(dir)
}

fn check_local(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute() && !path.components().any(|c| matches!(c, Component::ParentDir)),
        "请选择本地绝对路径"
    );
    #[cfg(windows)]
    {
        use windows::{core::HSTRING, Win32::Storage::FileSystem::GetDriveTypeW};
        let Some(Component::Prefix(p)) = path.components().next() else {
            bail!("请使用本地盘符")
        };
        ensure!(
            matches!(p.kind(), std::path::Prefix::Disk(_)),
            "不支持网络或设备路径"
        );
        let drive = path.ancestors().last().unwrap();
        ensure!(
            unsafe { GetDriveTypeW(&HSTRING::from(drive.as_os_str())) } == 3,
            "请使用本地固定磁盘"
        );
        for part in path.components() {
            if let Component::Normal(name) = part {
                let n = name.to_string_lossy().to_lowercase();
                ensure!(
                    !n.ends_with(['.', ' '])
                        && !n.contains(':')
                        && !matches!(
                            n.as_str(),
                            "baidusyncdisk"
                                | "onedrive"
                                | "dropbox"
                                | "icloud drive"
                                | "iclouddrive"
                                | "google drive"
                        )
                        && !n.starts_with("onedrive - "),
                    "请把索引放在本地普通目录，避开同步盘"
                );
            }
        }
    }
    let mut current = PathBuf::new();
    for c in path.components() {
        current.push(c);
        if !current.is_absolute() {
            continue;
        }
        if let Some(m) = metadata(&current)? {
            ensure!(m.is_dir(), "所选位置已被文件占用");
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(
                    m.file_attributes() & (0x1000 | 0x40000 | 0x400000) == 0,
                    "索引不能放在未完整下载的目录内"
                );
            }
        }
    }
    Ok(())
}

pub(crate) fn target(root: &Path, current: &Path, base: Option<&Path>) -> Result<PathBuf> {
    let dest = base
        .map(|p| p.join(SUBDIR))
        .unwrap_or_else(|| root.join("Data"));
    check_local(&dest)?;
    let parent = dest.parent().context("目录无效")?;
    ensure!(parent.is_dir(), "目标磁盘或父目录不可用");
    let a = path_key(current);
    let b = path_key(&dest);
    ensure!(
        !a.starts_with(&b) && !b.starts_with(&a),
        "请在当前索引目录以外选择新位置"
    );
    if base.is_some() {
        ensure!(
            !b.starts_with(&path_key(&root.join("Data")))
                && !b.starts_with(&path_key(&root.join("WebView2"))),
            "请在程序数据目录以外选择新位置"
        );
        if dest.exists() {
            ensure!(
                fs::read_dir(&dest)?.next().transpose()?.is_none(),
                "目标下的 Perch-Index 已有内容，请换一个文件夹"
            )
        }
    }
    vacant(&dest)?;
    #[cfg(windows)]
    {
        use windows::{core::HSTRING, Win32::Storage::FileSystem::GetDiskFreeSpaceExW};
        let mut free = 0;
        unsafe {
            GetDiskFreeSpaceExW(
                &HSTRING::from(parent.as_os_str()),
                Some(&mut free),
                None,
                None,
            )
        }?;
        let required = fs::metadata(current.join(DB))?
            .len()
            .saturating_add(
                fs::metadata(current.join("catalog.sqlite3-wal")).map_or(0, |m| m.len()),
            )
            .saturating_add(32 * 1024 * 1024);
        ensure!(
            free > required,
            "目标磁盘空间不足，需要至少 {} MiB",
            required.div_ceil(1024 * 1024)
        );
    }
    Ok(dest)
}

fn vacant(dest: &Path) -> Result<()> {
    check_local(dest)?;
    for suf in [
        "",
        "-wal",
        "-shm",
        "-journal",
        ".theme-pending",
        ".settings-pending",
    ] {
        ensure!(
            metadata(&dest.join(format!("{DB}{suf}")))?.is_none(),
            "该位置已有资料库或待处理的设置，无法覆盖"
        );
    }

    Ok(())
}

const RECOVERY: &str = ".perch-copy.json";

/// Only a randomly named staging file can be removed during recovery.
/// Never remove a published SQLite database or a user folder on this path.
pub(crate) fn interrupted(root: &Path) -> Result<Option<String>> {
    let record = root.join(RECOVERY);
    let Some(m) = metadata(&record)? else {
        return Ok(None);
    };
    ensure!(m.is_file() && m.len() < 65536, "索引迁移记录异常");
    let loc: Location = serde_json::from_slice(&fs::read(&record)?)?;
    ensure!(
        loc.id.len() == 16 && loc.id.bytes().all(|n| n.is_ascii_hexdigit()),
        "无效的索引迁移记录"
    );
    let dir = loc.path.unwrap_or_else(|| root.join("Data"));
    ensure!(
        dir == root.join("Data") || dir.file_name().is_some_and(|f| f == SUBDIR),
        "迁移位置无效"
    );
    let current = active(root)?;
    if path_key(&current) == path_key(&dir) {
        fs::remove_file(&record)?;
        return Ok(Some(format!(
            "上次迁移已完成切换。当前索引位置为 {}。原位置可能仍留有副本。",
            current.display()
        )));
    }
    if !dir.is_dir() {
        fs::remove_file(&record)?;
        return Ok(Some(format!(
            "上次迁移中断，继续使用原索引。请检查目标磁盘 {} 是否有未完成的副本。",
            dir.display()
        )));
    }
    check_local(&dir)?;
    let tmp = dir.join(format!(".perch-{}.tmp", loc.id));
    let mut removed = false;
    for ext in ["-journal", "-shm", "-wal", ""] {
        let mut name = tmp.as_os_str().to_os_string();
        name.push(ext);
        let item = PathBuf::from(name);
        if metadata(&item)?.is_some_and(|m| m.is_file()) {
            fs::remove_file(&item)?;
            removed = true;
        }
    }
    let pending = metadata(&dir.join(DB))?.is_some();
    fs::remove_file(&record)?;
    Ok(if pending {
        Some(format!("未切换索引，仍使用 {}。目标 {} 中有一个未启用的资料库，已保留。请核对后移走副本，或改选其他空目录。",current.display(),dir.display()))
    } else if removed {
        Some("上次迁移中断，已清理未完成的临时副本。仍使用原索引。".into())
    } else {
        None
    })
}

// Run the expensive integrity check away from the progress dialog's thread.
// Only an interrupt handle crosses threads. All database work ends before rename.
fn verify(db: Connection, report: &mut impl FnMut(u64, u64, bool) -> bool) -> Result<()> {
    let cancel = db.get_interrupt_handle();
    let worker = std::thread::Builder::new()
        .name("PerchCheck".into())
        .spawn(move || -> Result<()> {
            let check: String = db.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
            ensure!(check == "ok", "复制后的索引未通过完整性检查");
            store::init(&db)?;
            Ok(())
        })?;
    let mut stopped = false;
    while !worker.is_finished() {
        std::thread::sleep(std::time::Duration::from_millis(80));
        if stopped || !report(1, 1, true) {
            cancel.interrupt();
            stopped = true
        }
    }
    let result = worker
        .join()
        .map_err(|_| anyhow::anyhow!("校验任务未完成"))?;
    ensure!(!stopped, "已取消迁移");
    result
}

// A failed/cancelled transfer only removes the random files we created.
struct Incomplete {
    file: PathBuf,
    armed: bool,
}
impl Drop for Incomplete {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.file);
        }
    }
}

fn publish(staging: &Path, dest: &Path) -> Result<()> {
    // Exclusive publish: never replace a catalog created by another process.
    #[cfg(windows)]
    unsafe {
        use windows::{core::HSTRING, Win32::Storage::FileSystem::MoveFileW};
        MoveFileW(
            &HSTRING::from(staging.as_os_str()),
            &HSTRING::from(dest.as_os_str()),
        )?;
    }
    #[cfg(not(windows))]
    {
        fs::hard_link(staging, dest)?;
        let _ = fs::remove_file(staging);
    }
    Ok(())
}

/// Do not expose an empty or half-initialized Data/catalog.sqlite3 on a
/// failed first launch. The profile lock is held by the Windows host. Keep
/// scratch outside Data so a process killed during schema creation cannot
/// make a subsequent launch reject the profile. This database is still empty
/// of user files and preferences when published.
pub(crate) fn create_first(
    dir: &Path,
    initialize: impl FnOnce(&Connection) -> Result<()>,
) -> Result<Connection> {
    let root = dir.parent().context("无法确定索引目录")?;
    let check = || -> Result<()> {
        ensure!(
            dir == root.join("Data")
                && metadata(&root.join(LOCATION))?.is_none()
                && metadata(dir)?.is_some_and(|m| m.is_dir())
                && fs::read_dir(dir)?.next().transpose()?.is_none(),
            "原索引位置已变化，请检查磁盘和目录后重试"
        );
        Ok(())
    };
    check()?;
    let id = getrandom::u64().map_err(|_| anyhow::anyhow!("无法分配索引标识"))?;
    let file = root.join(format!(".perch-first-{id:016x}.tmp"));
    fs::File::create_new(&file)?;
    let mut draft = Incomplete { file, armed: true };
    let db = store::connect(&draft.file)?;
    initialize(&db)?;
    let busy: i64 = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
    ensure!(busy == 0, "首次写入索引未完成");
    db.close().map_err(|(_, e)| e)?;
    fs::OpenOptions::new()
        .write(true)
        .open(&draft.file)?
        .sync_all()?;
    check()?;
    let path = dir.join(DB);
    publish(&draft.file, &path)?;
    draft.armed = false;
    store::connect(&path)
}

pub(crate) fn relocate(
    root: &Path,
    base: Option<&Path>,
    mut report: impl FnMut(u64, u64, bool) -> bool,
) -> Result<(PathBuf, bool)> {
    let src = active(root)?;
    let dst = target(root, &src, base)?;
    let from = src.join(DB);
    ensure!(
        metadata(&src.join("catalog.sqlite3.theme-pending"))?.is_none(),
        "有主题尚未写入，请等待索引空闲后重试"
    );
    let source = Connection::open_with_flags(&from, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    source.busy_timeout(std::time::Duration::from_secs(2))?;
    let busy: i64 = source.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
    ensure!(busy == 0, "资料库仍在使用，请稍后再试");
    // Drain WAL and acquire exclusive ownership, including against idle readers.
    // Keep the handle in exclusive locking mode until the pointer is committed.
    source.execute_batch("PRAGMA locking_mode=EXCLUSIVE;")?;
    let journal: String = source.query_row("PRAGMA journal_mode=DELETE", [], |r| r.get(0))?;
    ensure!(journal == "delete", "无法独占当前索引");
    source.execute_batch("BEGIN EXCLUSIVE; COMMIT;")?;
    if metadata(&src.join("catalog.sqlite3.settings-pending"))?.is_some() {
        preferences::discard_superseded(&source, &from)?;
    }
    let id = format!(
        "{:016x}",
        getrandom::u64().map_err(|_| anyhow::anyhow!("无法分配索引标识"))?
    );
    let loc = Location {
        path: base.map(|_| dst.clone()),
        id: id.clone(),
    };
    if !dst.exists() {
        fs::create_dir(&dst)?
    }
    check_local(&dst)?;
    let recovery = root.join(RECOVERY);
    ensure!(
        metadata(&recovery)?.is_none(),
        "请重新打开 Perch 后检查中断的迁移"
    );
    preferences::stage(&recovery, RECOVERY, &serde_json::to_vec(&loc)?)?;
    let _journal = Incomplete {
        file: recovery,
        armed: true,
    };
    let tmp = dst.join(format!(".perch-{id}.tmp"));
    fs::File::create_new(&tmp)?.sync_all()?;
    let mut tmp = Incomplete {
        file: tmp,
        armed: true,
    };
    let mut out = Connection::open_with_flags(&tmp.file, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    // This is a new disposable target. Source always stays transactional.
    out.execute_batch("PRAGMA synchronous=FULL; PRAGMA cache_size=-8192;")?;
    {
        let backup = Backup::new(&source, &mut out)?;
        loop {
            let step = backup.step(512)?;
            let p = backup.progress();
            ensure!(
                report(
                    (p.pagecount - p.remaining) as u64,
                    p.pagecount as u64,
                    false
                ),
                "已取消迁移"
            );
            match step {
                StepResult::Done => break,
                StepResult::More => continue,
                _ => bail!("资料库被占用，请稍后再试"),
            }
        }
    }
    ensure!(report(1, 1, true), "已取消迁移");
    out.execute_batch("PRAGMA journal_mode=DELETE;")?;
    store::set(&out, ID, &id)?;
    verify(out, &mut report)?;
    ensure!(report(1, 1, true), "已取消迁移");
    vacant(&dst)?;
    let final_file = dst.join(DB);
    publish(&tmp.file, &final_file)?;
    tmp.file = final_file;
    fs::OpenOptions::new()
        .write(true)
        .open(&tmp.file)?
        .sync_all()?;
    let db = Connection::open_with_flags(&tmp.file, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    ensure!(
        store::pref::<String>(&db, ID)? == id,
        "目标资料库重新打开失败"
    );
    drop(db);
    let pointer = root.join(LOCATION);
    let previous = if metadata(&pointer)?.is_some() {
        Some(fs::read(&pointer)?)
    } else {
        None
    };
    preferences::stage(&pointer, LOCATION, &serde_json::to_vec(&loc)?)?;
    tmp.armed = false;
    let reopened = (|| -> Result<()> {
        let a = active(root)?;
        ensure!(path_key(&a) == path_key(&dst), "迁移目标与配置不一致");
        let db = Connection::open_with_flags(a.join(DB), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        store::init(&db)?;
        db.execute_batch("BEGIN IMMEDIATE;ROLLBACK;")?;
        Ok(())
    })();
    if let Err(e) = reopened {
        if let Some(prior) = previous {
            preferences::stage(&pointer, LOCATION, &prior)?
        } else {
            fs::remove_file(&pointer)?
        }
        return Err(e).context("新位置读写校验未通过，原索引仍保留");
    }
    drop(source);
    let cleaned = fs::remove_file(&from).is_ok();
    if cleaned {
        let _ = fs::remove_dir(&src);
    }
    Ok((dst, cleaned))
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fixture {
        root: PathBuf,
        base: PathBuf,
        src: PathBuf,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
    impl Fixture {
        fn new() -> Result<Self> {
            let root = std::env::temp_dir().join(format!(
                "perch-relocation-{:016x}",
                getrandom::u64().unwrap()
            ));
            let base = root.join("索引盘");
            let src = root.join("Data");
            fs::create_dir_all(&base)?;
            fs::create_dir_all(src.join("Models"))?;
            fs::write(src.join("Models").join("demo.gguf"), b"unchanged")?;
            fs::write(src.join("notes.txt"), b"untouched")?;
            let db = store::create_new(&src.join(DB))?;
            store::init(&db)?;
            store::set(&db, "a", &"保留设置")?;
            db.execute("INSERT INTO roots(path) VALUES(?)", ["docs"])?;
            db.execute_batch(
                "CREATE TABLE extra (value BLOB); INSERT INTO extra VALUES (zeroblob(3145728));",
            )?;
            Ok(Self { root, base, src })
        }
        fn run(&self) -> Result<(PathBuf, bool)> {
            relocate(&self.root, Some(&self.base), |_, _, _| true)
        }
        fn check(&self, p: &Path) -> Result<()> {
            assert_eq!(active(&self.root)?, p);
            let db = existing(&p.join(DB))?;
            assert_eq!(store::pref::<String>(&db, "a")?, "保留设置");
            assert_eq!(
                db.query_row("SELECT count(*) FROM roots", [], |r| r.get::<_, i64>(0))?,
                1
            );
            assert_eq!(
                db.query_row("SELECT length(value) FROM extra", [], |r| r
                    .get::<_, i64>(0))?,
                3145728
            );
            assert_eq!(fs::read(self.src.join("notes.txt"))?, b"untouched");
            assert_eq!(fs::read(self.src.join("Models/demo.gguf"))?, b"unchanged");
            Ok(())
        }
    }
    #[test]
    fn round_trip_preserves_wal_and_files() -> Result<()> {
        let f = Fixture::new()?;
        let open = store::connect(&f.src.join(DB))?;
        store::set(&open, "wal", &true)?;
        drop(open);
        let (dst, clean) = f.run()?;
        assert!(clean && !f.src.join(DB).exists());
        f.check(&dst)?;
        assert!(store::pref::<bool>(&existing(&dst.join(DB))?, "wal")?);

        let (back, clean) = relocate(&f.root, None, |_, _, _| true)?;
        assert!(clean && !dst.join(DB).exists());
        assert_eq!(back, f.src);
        f.check(&back)
    }
    #[test]
    fn rollback_cancel_copy_and_validation() -> Result<()> {
        let f = Fixture::new()?;
        for when in [0, 1, 2] {
            let mut n = 0;
            let err = relocate(&f.root, Some(&f.base), |_, _, verify| {
                if verify {
                    n += 1
                }
                n != when
            })
            .unwrap_err();
            assert!(err.to_string().contains("取消"), "{err:?}");
            assert!(!f.root.join(LOCATION).exists());
            assert_eq!(fs::read_dir(f.base.join(SUBDIR))?.count(), 0);
            f.check(&f.src)?;
        }
        Ok(())
    }
    #[test]
    fn stale_pointer_or_missing_drive_never_creates_empty_catalog() -> Result<()> {
        let f = Fixture::new()?;
        let (p, _) = f.run()?;
        fs::rename(&p, f.base.join("detached"))?;
        assert!(active(&f.root).is_err());
        assert!(!p.exists() && !f.src.join(DB).exists());
        fs::create_dir(&p)?;
        let db = store::create_new(&p.join(DB))?;
        store::init(&db)?;
        assert!(active(&f.root).is_err());
        Ok(())
    }
    #[test]
    fn keep_existing_files_and_refuse_busy_source() -> Result<()> {
        let f = Fixture::new()?;
        assert!(target(&f.root, &f.src, Some(&f.src)).is_err());
        let d = f.base.join(SUBDIR);
        fs::create_dir(&d)?;
        fs::write(d.join("user.txt"), "preserve")?;
        assert!(f.run().is_err());
        assert_eq!(fs::read(d.join("user.txt"))?, b"preserve");
        fs::remove_file(d.join("user.txt"))?;
        let busy = store::connect(&f.src.join(DB))?;
        busy.execute_batch("BEGIN IMMEDIATE")?;
        assert!(f.run().is_err());
        busy.execute_batch("ROLLBACK")?;
        f.check(&f.src)
    }
    #[test]
    fn destination_race_preserves_both() -> Result<()> {
        let f = Fixture::new()?;
        let incoming = f.base.join(SUBDIR).join(DB);
        assert!(relocate(&f.root, Some(&f.base), |_, _, v| {
            if v {
                fs::write(&incoming, "untouched").unwrap()
            }
            true
        })
        .is_err());
        assert_eq!(fs::read(incoming)?, b"untouched");
        f.check(&f.src)
    }
    #[cfg(unix)]
    #[test]
    fn reject_redirected_or_parent_path() -> Result<()> {
        let f = Fixture::new()?;
        std::os::unix::fs::symlink(&f.src, f.base.join("link"))?;
        for sub in ["link", "..", "link/Models"] {
            assert!(target(&f.root, &f.src, Some(&f.base.join(sub))).is_err());
        }
        f.check(&f.src)
    }

    #[test]
    fn killed_copy_recovers_without_touching_source_or_unrelated_files() -> Result<()> {
        const NAME: &str = "PERCH_TEST_CRASH_PROFILE";
        if let Some(r) = std::env::var_os(NAME) {
            let r = PathBuf::from(r);
            assert!(r
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("perch-relocation-"));
            let _ = relocate(&r, Some(&r.join("索引盘")), |_, _, _| {
                std::process::exit(43)
            });
            panic!("copy did not start");
        }
        let f = Fixture::new()?;
        let child=std::process::Command::new(std::env::current_exe()?)
            .arg("--exact").arg("data_dir::relocation::tests::killed_copy_recovers_without_touching_source_or_unrelated_files")
            .env(NAME,&f.root).status()?;
        assert_eq!(child.code(), Some(43));
        let extra = f.base.join(SUBDIR).join(".perch-ffffffffffffffff.tmp");
        fs::write(&extra, "unrelated")?;
        assert!(interrupted(&f.root)?.is_some());
        assert_eq!(fs::read(&extra)?, b"unrelated");
        assert_eq!(fs::read_dir(f.base.join(SUBDIR))?.count(), 1);
        f.check(&f.src)?;
        fs::remove_file(extra)?;
        f.check(&f.run()?.0)
    }
    #[test]
    fn do_not_open_a_foreign_journal_at_publication() -> Result<()> {
        let f = Fixture::new()?;
        let wal = f.base.join(SUBDIR).join("catalog.sqlite3-wal");
        assert!(relocate(&f.root, Some(&f.base), |_, _, verify| {
            if verify {
                fs::write(&wal, "unrelated").unwrap()
            }
            true
        })
        .is_err());
        assert_eq!(fs::read(&wal)?, b"unrelated");
        f.check(&f.src)
    }

    #[test]
    fn runtime_reopen_does_not_create_catalog_when_storage_disappears() -> Result<()> {
        let f = Fixture::new()?;
        let path = f.src.join(DB);
        let detached = f.root.join("detached");
        fs::rename(&path, &detached)?;
        assert!(store::connect(&path).is_err());
        assert!(!path.exists());
        fs::rename(detached, &path)?;
        f.check(&f.src)
    }

    #[test]
    fn interrupted_settings_commit_does_not_permanently_block_migration() -> Result<()> {
        let f = Fixture::new()?;
        let name = "catalog.sqlite3.settings-pending";
        let source = f.src.join(DB);
        let db = store::connect(&source)?;
        let pending = serde_json::json!({"revision":1, "settings":crate::Settings::default()});
        store::set(&db, "settings-revision", &1u64)?;
        preferences::stage(&source, name, &serde_json::to_vec(&pending)?)?;
        drop(db);
        assert!(f.run().is_err());
        assert!(f.src.join(name).exists());
        let db = store::connect(&source)?;
        store::set(&db, "settings-revision", &2u64)?;
        drop(db);
        let (dst, _) = f.run()?;
        f.check(&dst)?;
        assert!(!f.src.join(name).exists());
        let (back, _) = relocate(&f.root, None, |_, _, _| true)?;
        f.check(&back)
    }

    #[test]
    fn unknown_draft_does_not_get_deleted_or_moved() -> Result<()> {
        let f = Fixture::new()?;
        let name = "catalog.sqlite3.settings-pending";
        store::set(
            &store::connect(&f.src.join(DB))?,
            "settings-revision",
            &2u64,
        )?;
        fs::write(f.src.join(name), b"unfinished")?;
        assert!(f.run().is_err());
        assert_eq!(fs::read(f.src.join(name))?, b"unfinished");
        f.check(&f.src)
    }

    #[test]
    fn killed_first_launch_retries_without_adopting_an_empty_or_foreign_catalog() -> Result<()> {
        const KEY: &str = "PERCH_TEST_NEW_PROFILE";
        if let Some(r) = std::env::var_os(KEY) {
            let r = PathBuf::from(r);
            assert!(r
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("perch-relocation-"));
            create_first(&r.join("Data"), |db| {
                db.execute_batch("PRAGMA journal_mode=WAL; BEGIN; CREATE TABLE interrupted(i);")?;
                std::process::exit(37)
            })?;
            panic!("test process unexpectedly continued");
        }
        let f = Fixture::new()?;
        let separate = f.root.join("Data");
        fs::rename(&separate, f.root.join("Original"))?;
        fs::create_dir(&separate)?;
        let child = std::process::Command::new(std::env::current_exe()?)
            .arg("--exact")
            .arg("data_dir::relocation::tests::killed_first_launch_retries_without_adopting_an_empty_or_foreign_catalog")
            .env(KEY, &f.root)
            .status()?;
        assert_eq!(child.code(), Some(37));
        assert_eq!(active(&f.root)?, separate);
        assert_eq!(fs::read_dir(&separate)?.count(), 0);
        let blocked = separate.join(DB);
        assert!(create_first(&separate, |db| {
            store::init(db)?;
            fs::write(&blocked, b"unrelated")?;
            Ok(())
        })
        .is_err());
        assert_eq!(fs::read(&blocked)?, b"unrelated");
        fs::remove_file(&blocked)?;
        assert!(create_first(&separate, |_| bail!("simulated write failure")).is_err());
        assert!(!blocked.exists());
        let fresh = create_first(&separate, store::init)?;
        assert_eq!(active(&f.root)?, separate);
        assert_eq!(
            fresh.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
            "ok"
        );
        Ok(())
    }

    #[test]
    fn sqlite_full_preserves_complete_settings_on_retry() -> Result<()> {
        let f = Fixture::new()?;
        let mut db = store::connect(&f.src.join(DB))?;
        let count: u64 = db.pragma_query_value(None, "page_count", |r| r.get(0))?;
        db.pragma_update(None, "max_page_count", count)?;
        for _ in 0..16 {
            let tx = db.transaction()?;
            store::set(&tx, "a", &"未提交的设置")?;
            let failure = tx
                .execute("INSERT INTO extra VALUES (zeroblob(1048576))", [])
                .unwrap_err();
            assert_eq!(
                failure.sqlite_error_code(),
                Some(rusqlite::ErrorCode::DiskFull)
            );
            drop(tx);
            assert!(db.is_autocommit());
            assert_eq!(store::pref::<String>(&db, "a")?, "保留设置");
        }
        drop(db);
        f.check(&f.src)?;
        let db = store::connect(&f.src.join(DB))?;
        db.execute("INSERT INTO extra VALUES (zeroblob(1048576))", [])?;
        assert_eq!(
            db.query_row("SELECT count(*) FROM extra", [], |r| r.get::<_, i64>(0))?,
            2
        );
        Ok(())
    }

    // Force an exit in a separate process so rusqlite never gets to roll
    // back or close its handles normally. Exercises WAL recovery, not OS power loss.
    #[test]
    #[ignore = "60 interrupted writers and integrity scans on disposable storage"]
    fn repeated_interrupted_writer_restarts() -> Result<()> {
        const KEY: &str = "PERCH_TEST_TORN_WAL_DIR";
        const ROUND: &str = "PERCH_TEST_TORN_WAL_ROUND";
        if let Some(root) = std::env::var_os(KEY) {
            let root = PathBuf::from(root);
            assert!(root
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("perch-relocation-"));
            let round: u32 = std::env::var(ROUND)?.parse()?;
            let mut db = store::connect(&root.join("Data").join(DB))?;
            db.execute_batch("PRAGMA cache_size=-64; PRAGMA wal_autocheckpoint=0;")?;
            let tx = db.transaction()?;
            store::set(&tx, "interruption-marker", &round)?;
            if round % 3 == 1 {
                std::process::exit(41);
            }
            tx.execute_batch(
                "WITH RECURSIVE t(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM t WHERE i<512)
                              INSERT INTO extra SELECT zeroblob(1024) FROM t;",
            )?;
            if round % 3 == 2 {
                std::process::exit(42);
            }
            tx.commit()?;
            std::process::exit(40);
        }
        let f = Fixture::new()?;
        for round in 1u32..=60 {
            let result = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--ignored",
                    "--exact",
                    "data_dir::relocation::tests::repeated_interrupted_writer_restarts",
                ])
                .env(KEY, &f.root)
                .env(ROUND, round.to_string())
                .output()?;
            assert_eq!(
                result.status.code(),
                Some(40 + (round % 3) as i32),
                "{result:?}"
            );
            f.check(&f.src)?;
            let db = store::connect(&f.src.join(DB))?;
            store::init(&db)?;
            assert_eq!(
                db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
                "ok"
            );
            assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
            assert_eq!(
                store::pref::<u32>(&db, "interruption-marker")?,
                round / 3 * 3
            );
            assert_eq!(
                db.query_row("SELECT count(*) FROM extra", [], |r| r.get::<_, u32>(0))?,
                1 + round / 3 * 512
            );
        }
        eprintln!("60 abrupt exits, 40 rolled back, 20 committed, 60 integrity and FK checks");
        Ok(())
    }
}
