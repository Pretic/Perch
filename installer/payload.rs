//! Validate committed program files against the exact manifest staged with this
//! installer. The application data directory is never a verification target.
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, Metadata, OpenOptions},
    io::{self, Read},
    path::Path,
};

const MAX_MANIFEST: u64 = 2 * 1024 * 1024;
const MAX_FILES: usize = 4_096;
const MAX_TOTAL: u64 = 1024 * 1024 * 1024;
const MANIFEST: &str = "SHA256SUMS.txt";
const REQUIRED: &[&str] = &[
    "Perch.exe",
    "Perch.installed",
    "WebView2Loader.dll",
    "Icons/Mint.ico",
    "Icons/Night.ico",
    "Icons/Neon.ico",
    "Icons/Cloud.ico",
    "runtime/pdfium.dll",
    "LICENSE",
    "licenses/Perch-MIT.txt",
    "licenses/Original-MIT.txt",
    "licenses/WebView2-LICENSE.txt",
    "licenses/WebView2-NOTICE.txt",
    "licenses/Rust-Dependencies.txt",
    "runtime/pdfium-licenses/LICENSE",
];

fn ordinary(m: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        m.file_attributes() & 0x400 == 0
    }
    #[cfg(not(windows))]
    {
        !m.is_symlink()
    }
}

fn allowed(name: &str) -> bool {
    if name.len() > 512 || name.split('/').count() > 12 {
        return false;
    }
    let scope = match name.split_once('/') {
        None => matches!(
            name,
            "Perch.exe" | "Perch.installed" | "WebView2Loader.dll" | "LICENSE" | "使用说明.txt"
        ),
        Some((folder, _)) => matches!(folder, "runtime" | "Icons" | "licenses"),
    };
    scope
        && name.split('/').all(|part| {
            let stem = part
                .split('.')
                .next()
                .unwrap_or("")
                .trim_end()
                .to_ascii_uppercase();
            !part.is_empty()
                && !part.starts_with('.')
                && !part.ends_with([' ', '.'])
                && !part
                    .chars()
                    .any(|c| c.is_control() || r#"\:*?"<>|"#.contains(c))
                && !matches!(
                    stem.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                )
                && !["COM", "LPT"].iter().any(|p| {
                    stem.strip_prefix(p)
                        .is_some_and(|s| s.chars().count() == 1 && "0123456789¹²³".contains(s))
                })
        })
}

fn plain_file(dir: &Path, name: &str, remaining: u64) -> Result<(fs::File, u64)> {
    let mut path = dir.to_owned();
    let mut parts = name.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        let m = fs::symlink_metadata(&path)?;
        ensure!(
            ordinary(&m)
                && if parts.peek().is_some() {
                    m.is_dir()
                } else {
                    m.is_file()
                },
            "不支持链接或异常文件。"
        );
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(1).custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let f = opts.open(path)?;
    let m = f.metadata()?;
    ensure!(
        ordinary(&m) && m.is_file() && m.len() <= remaining,
        "文件类型或大小异常。"
    );
    Ok((f, m.len()))
}

pub fn verify(dir: &Path, expected: &str) -> Result<usize> {
    let m = fs::symlink_metadata(dir)?;
    ensure!(ordinary(&m) && m.is_dir(), "程序目录无效。");
    let (file, len) = plain_file(dir, MANIFEST, MAX_MANIFEST)?;
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(len + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == len && format!("{:x}", Sha256::digest(&bytes)) == expected,
        "程序清单与此安装包不一致。"
    );
    let mut seen = HashSet::new();
    let mut budget = MAX_TOTAL;
    for line in std::str::from_utf8(&bytes)?.lines() {
        let (digest, name) = line.split_once("  ").context("程序清单格式有误。")?;
        ensure!(
            seen.len() < MAX_FILES
                && digest.len() == 64
                && digest.bytes().all(|b| b.is_ascii_hexdigit())
                && allowed(name)
                && seen.insert(name.to_lowercase()),
            "程序清单含无效项目。"
        );
        let (f, n) = plain_file(dir, name, budget).with_context(|| format!("无法检查 {name}"))?;
        budget -= n;
        let mut hash = Sha256::new();
        let read = io::copy(&mut f.take(n + 1), &mut hash)?;
        ensure!(
            read == n && format!("{:x}", hash.finalize()) == digest,
            "文件不一致，需修复 {name}"
        );
    }
    ensure!(
        REQUIRED.iter().all(|p| seen.contains(&p.to_lowercase())),
        "程序清单缺少必要组件。"
    );
    Ok(seen.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn fixture() -> (Fixture, String) {
        let mut tag = [0; 16];
        getrandom::fill(&mut tag).unwrap();
        let d = std::env::temp_dir().join(format!("perch-验证 {:032x}", u128::from_le_bytes(tag)));
        fs::create_dir(&d).unwrap();
        let mut manifest = String::new();
        for name in REQUIRED
            .iter()
            .copied()
            .chain(["使用说明.txt", "Icons/Dawn.ico"])
        {
            let path = d.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, name.as_bytes()).unwrap();
            manifest.push_str(&format!(
                "{:x}  {name}\r\n",
                Sha256::digest(name.as_bytes())
            ));
        }
        (Fixture(d), manifest)
    }
    fn write_manifest(dir: &Path, data: &str) -> String {
        fs::write(dir.join(MANIFEST), data).unwrap();
        format!("{:x}", Sha256::digest(data.as_bytes()))
    }
    #[test]
    fn committed_payload_is_checked_without_touching_unrelated_files() -> Result<()> {
        let (d, manifest) = fixture();
        let dir = &d.0;
        let expected = write_manifest(dir, &manifest);
        fs::write(dir.join("personal.tmp"), b"unchanged")?;
        assert_eq!(verify(dir, &expected)?, REQUIRED.len() + 2);
        for line in manifest.lines() {
            let name = line.split_once("  ").unwrap().1;
            let path = dir.join(name);
            fs::remove_file(&path)?;
            assert!(verify(dir, &expected).is_err());
            fs::write(&path, vec![b'x'; name.len()])?;
            assert!(verify(dir, &expected).is_err());
            fs::write(&path, name.as_bytes())?;
        }
        assert_eq!(verify(dir, &expected)?, REQUIRED.len() + 2);
        assert_eq!(fs::read(dir.join("personal.tmp"))?, b"unchanged");
        Ok(())
    }
    #[test]
    fn reject_altered_manifest_missing_members_and_oversized_files() -> Result<()> {
        let (d, manifest) = fixture();
        let dir = &d.0;
        let expected = write_manifest(dir, &manifest);
        for other in [
            "".to_owned(),
            manifest.lines().skip(1).collect::<Vec<_>>().join("\n"),
            manifest.repeat(2),
            "bad".to_owned(),
        ] {
            let digest = write_manifest(dir, &other);
            assert!(verify(dir, &digest).is_err() && verify(dir, &expected).is_err());
        }
        let changed = write_manifest(dir, &manifest.replace("\r\n", "\n"));
        assert!(verify(dir, &expected).is_err() && verify(dir, &changed).is_ok());
        fs::File::create(dir.join(MANIFEST))?.set_len(MAX_MANIFEST + 1)?;
        assert!(verify(dir, &expected).is_err());
        write_manifest(dir, &manifest);
        assert!(plain_file(dir, "Perch.exe", 4).is_err());
        Ok(())
    }
    #[test]
    fn reject_unsafe_and_out_of_scope_names() {
        for name in [
            "",
            "./file",
            "..",
            "C:/Perch",
            "/etc/passwd",
            "runtime/../Perch.exe",
            "runtime//a",
            r"runtime/a\b",
            "runtime/b:alt",
            "runtime/aux.dll",
            "runtime/com9.txt",
            "runtime/CON .txt",
            "runtime/.test",
            "runtime/dir /a",
            "runtime/dir./a",
            "tools/foo\0",
            "Data/a",
            "Perch.exe/other",
            "SHA256SUMS.txt",
            "arbitrary.dll",
        ] {
            assert!(!allowed(name), "{name}");
        }
        for i in 0..10_000 {
            let file = format!("runtime/dir-{i}/leaf.dll");
            assert!(allowed(&file));
            for part in ["../", "./", "a:/", "/", "d\\", "NUL/", "COM¹/", "a./"] {
                assert!(!allowed(&format!("runtime/{part}{file}")));
            }
        }
    }
    #[cfg(unix)]
    #[test]
    fn reject_linked_member_or_directory() -> Result<()> {
        use std::os::unix::fs::symlink;
        let (d, manifest) = fixture();
        let dir = &d.0;
        let expected = write_manifest(dir, &manifest);
        for object in ["Perch.exe", "runtime", MANIFEST] {
            let path = dir.join(object);
            let moved = dir.join("moved");
            fs::rename(&path, &moved)?;
            symlink(&moved, &path)?;
            assert!(verify(dir, &expected).is_err());
            fs::remove_file(&path)?;
            fs::rename(moved, path)?;
        }
        Ok(())
    }
    #[test]
    fn staged_payload_if_requested() -> Result<()> {
        if let Some(p) = std::env::var_os("PERCH_TEST_INSTALLED_ROOT") {
            let value = verify(Path::new(&p), &std::env::var("PERCH_TEST_INSTALLED_HASH")?)?;
            println!("verified installed files {value}");
        }
        Ok(())
    }
}
