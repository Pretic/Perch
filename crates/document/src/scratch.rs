use anyhow::{bail, Context, Result};
use std::fs::File;

/// Open anonymous read/write storage for large documents. A crash must not
/// leave named copies of extracted text on disk.
pub fn scratch() -> Result<File> {
    use std::hash::{BuildHasher, RandomState};
    let random = RandomState::new();
    for i in 0..8u64 {
        let name = format!("Perch-{:016x}.tmp", random.hash_one(i));
        let path = std::env::temp_dir().join(name);
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true).write(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_FLAG_DELETE_ON_CLOSE and no sharing.
            opts.share_mode(0).custom_flags(0x0400_0000);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let f = match opts.open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).context("读取大型文档需要可写的临时目录"),
        };
        #[cfg(unix)]
        std::fs::remove_file(&path)?;
        return Ok(f);
    }
    bail!("无法准备读取大型文档所需的临时文件");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Seek, Write};

    #[test]
    fn private_and_seekable() -> Result<()> {
        let mut file = scratch()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = file.metadata()?;
            assert_eq!(meta.mode() & 0o077, 0);
            assert_eq!(meta.nlink(), 0);
        }
        file.write_all(b"safe")?;
        file.rewind()?;
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        assert_eq!(text, "safe");
        Ok(())
    }
}
