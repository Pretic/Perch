//! Discovery must not open online-only files or enumerate a virtual directory.
//! Windows advertises recall-on-open only in directory enumeration metadata.
//! Treat known Cloud Files tags separately from junctions and arbitrary providers.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Access {
    Local,
    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    NameOnly,
    Exclude,
}

#[cfg(any(test, windows))]
pub(super) const REPARSE: u32 = 0x400;
#[cfg(any(test, windows))]
fn classify(attributes: u32, tag: u32) -> Access {
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x40000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x400000;
    const CLOUD: u32 = 0x9000_001a;
    const CLOUD_MASK: u32 = 0xf000; // IO_REPARSE_TAG_CLOUD, CLOUD_1 .. CLOUD_F
    if attributes & REPARSE != 0 && (tag & !CLOUD_MASK) != CLOUD {
        Access::Exclude
    } else if attributes & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0 {
        Access::NameOnly
    } else {
        Access::Local
    }
}

#[cfg(windows)]
fn find(p: &Path) -> Result<windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW> {
    use windows::{
        core::HSTRING,
        Win32::Storage::FileSystem::{
            FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW,
            FIND_FIRST_EX_FLAGS, WIN32_FIND_DATAW,
        },
    };
    // Do not canonicalise via a data handle or interpret a name as a wildcard.
    let raw = p.to_str().context("文件路径不可用")?;
    let tail = raw.strip_prefix(r"\\?\").unwrap_or(raw);
    ensure!(!tail.contains(['*', '?', '\0']), "文件路径不可用");
    // Preserve absolute Windows paths beyond MAX_PATH with long paths disabled.
    let name = if raw.len() < 248 || raw.starts_with(r"\\?\") {
        HSTRING::from(p.as_os_str())
    } else if let Some(unc) = raw.strip_prefix(r"\\") {
        HSTRING::from(format!(r"\\?\UNC\{unc}").replace('/', r"\"))
    } else {
        ensure!(p.is_absolute(), "需要绝对路径");
        HSTRING::from(format!(r"\\?\{raw}").replace('/', r"\"))
    };
    let mut data = WIN32_FIND_DATAW::default();
    // SAFETY: exact path and live output, close the single successful find.
    unsafe {
        let h = FindFirstFileExW(
            &name,
            FindExInfoBasic,
            (&raw mut data).cast(),
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_FLAGS(0),
        )
        .map_err(|_| std::io::Error::last_os_error())?;
        let _ = FindClose(h);
    }
    Ok(data)
}

/// Called with directory enumeration metadata. Ordinary items need no additional
/// filesystem queries. Never infer availability from a provider or folder name.
pub(super) fn access(p: &Path, m: &fs::Metadata) -> Result<Access> {
    if m.is_symlink() {
        return Ok(Access::Exclude);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let attributes = m.file_attributes();
        if attributes & REPARSE != 0 {
            let data = find(p)?;
            ensure!(data.dwFileAttributes & REPARSE != 0, "文件状态已更改");
            return Ok(classify(
                attributes | data.dwFileAttributes,
                data.dwReserved0,
            ));
        }
        Ok(classify(attributes, 0))
    }
    #[cfg(not(windows))]
    {
        let _ = p;
        Ok(Access::Local)
    }
}

/// Revalidate immediately before actual file reads. A placeholder may replace
/// a local file without changing its timestamp or size while work is queued.
pub(crate) fn local_stat(p: &Path) -> Result<(i64, i64)> {
    #[cfg(windows)]
    {
        let data = find(p)?;
        ensure!(data.dwFileAttributes & 0x10 == 0, "文件已变为目录");
        match classify(data.dwFileAttributes, data.dwReserved0) {
            Access::Local => (),
            Access::NameOnly => bail!("文件尚未完整同步到本机，请先下载再更新索引"),
            Access::Exclude => bail!("不支持链接或未知重解析点"),
        }
        let time = data.ftLastWriteTime;
        let ticks = ((time.dwHighDateTime as u64) << 32) | time.dwLowDateTime as u64;
        let ns = ticks
            .saturating_sub(116_444_736_000_000_000)
            .wrapping_mul(100);
        let size = ((data.nFileSizeHigh as u64) << 32) | data.nFileSizeLow as u64;
        Ok((ns as i64, size as i64))
    }
    #[cfg(not(windows))]
    {
        let m = p.symlink_metadata()?;
        ensure!(m.is_file() && !m.is_symlink(), "需要本地常规文件");
        Ok((
            m.modified()?
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos() as i64,
            m.len() as i64,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attributes_do_not_depend_on_provider_name() {
        assert_eq!(classify(0x21, 0), Access::Local); // archive + read-only
        for variant in 0..16 {
            let tag = 0x9000_001a | (variant << 12);
            for recall in [0x1000, 0x40000, 0x400000, 0x401000] {
                assert_eq!(classify(REPARSE | recall, tag), Access::NameOnly);
                assert_eq!(classify(REPARSE | recall | 0x10, tag), Access::NameOnly);
                assert_eq!(classify(recall, 0), Access::NameOnly);
            }
            assert_eq!(classify(REPARSE, tag), Access::Local);
        }
        for tag in [0, 0xa000_0003, 0xa000_000c, 0x8000_001a, 0x8000_001b] {
            assert_eq!(classify(REPARSE, tag), Access::Exclude);
            assert_eq!(classify(REPARSE | 0x1000, tag), Access::Exclude);
        }
    }
}
