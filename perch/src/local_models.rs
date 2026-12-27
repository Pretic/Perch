//! The model picker and persisted preferences are both untrusted path sources.
//! Check the spelling before any metadata/read. Re-check on every model load.
use anyhow::{ensure, Context, Result};
use std::path::{Component, Path};

const LOCAL: &str = "请将模型完整保存到本机磁盘的普通目录，避开网络盘、链接和云端占位文件";

pub(crate) fn check(path: &Path) -> Result<()> {
    pin(path).map(drop)
}

fn validate(path: &Path) -> Result<()> {
    let text = path.to_string_lossy();
    ensure!(
        path.is_absolute()
            && !text.starts_with("//")
            && !text.starts_with(r"\\")
            && !text.contains('\0')
            && !path.components().any(|c| matches!(c, Component::ParentDir)),
        "{LOCAL}"
    );
    #[cfg(windows)]
    ensure!(
        crate::launcher::local_disk(path)
            && path.components().all(|c| match c {
                Component::Normal(part) => !part.to_string_lossy().contains(':'),
                _ => true,
            }),
        "{LOCAL}"
    );
    Ok(())
}

// Keep these handles alive while opening the model, including while handing
// the name to a local engine. The engine opens the same file for reading.
#[cfg(windows)]
pub(crate) fn pin(path: &Path) -> Result<Vec<std::fs::File>> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    const READ_ATTRIBUTES: u32 = 0x80;
    const NO_RECALL: u32 = 0x0010_0000;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    // REPARSE_POINT, OFFLINE, RECALL_ON_OPEN, RECALL_ON_DATA_ACCESS.
    const NOT_LOCAL: u32 = 0x0044_1400;
    validate(path)?;
    let mut locks = Vec::new();
    // From the drive down, never traverse an unchecked reparse point.
    for part in path.ancestors().collect::<Vec<_>>().into_iter().rev().skip(1) {
        let model = part == path
            && part.extension().is_some_and(|x| {
                x.eq_ignore_ascii_case("gguf") || x.eq_ignore_ascii_case("traineddata")
            });
        let f = std::fs::OpenOptions::new()
            .read(true)
            .access_mode(READ_ATTRIBUTES)
            .share_mode(if model { 1 } else { 3 })
            .custom_flags(NO_RECALL | OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
            .open(part)
            .context("无法打开本地模型路径，请检查文件和权限")?;
        let meta = f.metadata()?;
        ensure!(
            meta.file_attributes() & NOT_LOCAL == 0
                && (meta.is_dir() || part == path && meta.is_file()),
            "{LOCAL}"
        );
        locks.push(f);
    }
    Ok(locks)
}

#[cfg(not(windows))]
pub(crate) fn pin(path: &Path) -> Result<Vec<std::fs::File>> {
    validate(path)?;
    for part in path.ancestors().collect::<Vec<_>>().into_iter().rev().skip(1) {
        let meta = std::fs::symlink_metadata(part).context("无法打开本地模型路径，请检查文件和权限")?;
        ensure!(meta.is_dir() || part == path && meta.is_file(), "{LOCAL}");
    }
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_non_local_spelling_without_resolving() {
        for s in [
            "a.gguf",
            "https://example.invalid/a.gguf",
            r"\\server\share\a.gguf",
            r"\\?\UNC\server\share\a.gguf",
            "//server/share/a.gguf",
            "C:/folder/../model.gguf",
            "/folder/../model.gguf",
        ] {
            assert!(validate(Path::new(s)).is_err(), "{s}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn deny_replaced_parent_and_leaf_links() -> Result<()> {
        use std::{fs, os::unix::fs::symlink};
        let root = std::env::temp_dir()
            .canonicalize()?
            .join(format!("perch-local-{}", getrandom::u64().unwrap()));
        fs::create_dir(&root)?;
        fs::create_dir(root.join("models"))?;
        fs::write(root.join("models/local.gguf"), b"synthetic")?;
        check(&root.join("models/local.gguf"))?;
        symlink(root.join("models"), root.join("link"))?;
        symlink(root.join("models/local.gguf"), root.join("other.gguf"))?;
        assert!(check(&root.join("link/local.gguf")).is_err());
        assert!(check(&root.join("other.gguf")).is_err());
        fs::remove_dir_all(root)?;
        Ok(())
    }
}
