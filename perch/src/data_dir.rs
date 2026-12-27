//! A single profile for this Perch product. No probing of sibling directories.
#[cfg(any(windows, test))]
use anyhow::Context;
use anyhow::Result;
use std::path::PathBuf;

pub(crate) use perch_platform::profile_root as desktop;

pub(crate) fn webview() -> Result<PathBuf> {
    Ok(desktop()?.join("WebView2"))
}

#[cfg(any(windows, test))]
mod profile {
    use super::*;
    use anyhow::ensure;
    use std::{fs, io::ErrorKind, path::Path};

    pub(super) fn metadata(path: &Path) -> Result<Option<fs::Metadata>> {
        let m = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("无法检查 {}", path.display())),
        };
        #[cfg(windows)]
        let linked = {
            use std::os::windows::fs::MetadataExt;
            m.file_attributes() & 0x400 != 0
        };
        #[cfg(not(windows))]
        let linked = m.is_symlink();
        ensure!(
            !linked,
            "数据位置不能是链接或重解析点。请检查 {}",
            path.display()
        );
        Ok(Some(m))
    }

    /// An unrelated folder called Data, including pending settings without a
    /// catalog, must never silently become the user's active profile.
    pub(crate) fn resolve(root: &Path) -> Result<PathBuf> {
        super::relocation::active(root)
    }
    pub(super) fn validate(dir: PathBuf) -> Result<PathBuf> {
        let Some(meta) = metadata(&dir)? else {
            return Ok(dir);
        };
        ensure!(
            meta.is_dir(),
            "数据位置已被文件占用，请检查 {}",
            dir.display()
        );
        if fs::read_dir(&dir)?.next().transpose()?.is_none() {
            return Ok(dir);
        }
        let catalog = dir.join("catalog.sqlite3");
        let conflict = || {
            format!(
                "数据目录 {} 已被占用或无法识别。请使用空白目录或本版创建的资料库。",
                dir.display()
            )
        };
        let found = metadata(&catalog)?.with_context(conflict)?;
        ensure!(found.is_file() && found.len() > 0, "{}", conflict());
        for suffix in [
            "-wal",
            "-shm",
            "-journal",
            ".theme-pending",
            ".settings-pending",
        ] {
            if let Some(m) = metadata(&dir.join(format!("catalog.sqlite3{suffix}")))? {
                ensure!(m.is_file(), "{}", conflict());
            }
        }
        let db = rusqlite::Connection::open_with_flags(
            &catalog,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .with_context(conflict)?;
        let id: i64 = db
            .pragma_query_value(None, "application_id", |r| r.get(0))
            .with_context(conflict)?;
        let version: i64 = db
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .with_context(conflict)?;
        ensure!(
            id == crate::store::APPLICATION_ID && matches!(version, crate::store::SCHEMA_VERSION | crate::store::COMPACT_VERSION | crate::store::SPAN_VERSION),
            "{}",
            conflict()
        );
        Ok(dir)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        struct Profile(PathBuf);
        impl Drop for Profile {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        fn tmp() -> Result<Profile> {
            let dir =
                std::env::temp_dir().join(format!("perch-new-{:016x}", getrandom::u64().unwrap()));
            fs::create_dir(&dir)?;
            Ok(Profile(dir))
        }

        #[test]
        fn fresh_start_does_not_adopt_sibling_profiles() -> Result<()> {
            let base = tmp()?;
            let other = base.0.join("other");
            let dir = base.0.join("Data");
            fs::create_dir(&other)?;
            fs::write(other.join("catalog.sqlite3"), b"do not touch")?;
            assert_eq!(resolve(&base.0)?, dir);
            assert!(!dir.exists());
            fs::create_dir(&dir)?;
            assert_eq!(resolve(&base.0)?, dir);
            {
                let db = crate::store::create_new(&dir.join("catalog.sqlite3"))?;
                crate::store::init(&db)?;
                crate::store::set(&db, "paused", &true)?;
            }
            assert_eq!(resolve(&base.0)?, dir);
            let db = crate::store::connect(&dir.join("catalog.sqlite3"))?;
            crate::store::init(&db)?;
            assert!(crate::store::pref::<bool>(&db, "paused")?);
            assert_eq!(fs::read(other.join("catalog.sqlite3"))?, b"do not touch");
            Ok(())
        }
        #[test]
        fn occupied_directory_and_unrelated_catalog_are_left_alone() -> Result<()> {
            let base = tmp()?;
            let dir = base.0.join("Data");
            fs::create_dir(&dir)?;
            fs::write(dir.join("catalog.sqlite3.settings-pending"), b"orphan")?;
            assert!(resolve(&base.0).is_err());
            let path = dir.join("catalog.sqlite3");
            assert!(!path.exists());
            rusqlite::Connection::open(&path)?.execute_batch("CREATE TABLE unrelated(name);")?;
            let before = fs::read(&path)?;
            assert!(resolve(&base.0).is_err());
            assert_eq!(fs::read(&path)?, before);
            assert_eq!(
                fs::read(dir.join("catalog.sqlite3.settings-pending"))?,
                b"orphan"
            );
            Ok(())
        }
        #[cfg(unix)]
        #[test]
        fn reject_redirected_profile() -> Result<()> {
            let base = tmp()?;
            std::os::unix::fs::symlink(&base.0, base.0.join("Data"))?;
            assert!(resolve(&base.0).is_err());
            Ok(())
        }
    }
}
#[cfg(windows)]
pub(crate) use profile::resolve;

#[cfg(any(test, windows))]
pub(crate) mod relocation;

#[cfg(windows)]
pub(crate) fn root(installed: bool) -> Result<PathBuf> {
    if installed {
        return desktop();
    }
    Ok(std::env::current_exe()?
        .parent()
        .context("无法读取程序目录")?
        .to_owned())
}

