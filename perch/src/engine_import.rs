//! Offline import of the CPU runtime for local embeddings. No process launch.
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Cursor, Read},
    path::{Path, PathBuf},
};

const ARCHIVE_LEN: u64 = 27_237_007;
const ARCHIVE_HASH: &str = "d1ece60cfb215e689e3e75bbfafd9e12f32a063d293e1a8b319710325bc30d01";
use perch_embedding::model::ENGINE_DIRECTORY as DIRECTORY;
const BAD_ZIP: &str =
    "请选择原始的 llama.cpp b13267 Windows x64 CPU ZIP。文件版本不符或下载不完整。";
const CONFLICT: &str = "本地语义引擎文件缺失、已更改或目录含其他内容，未覆盖原文件。";

// Exact names from the pinned archive. Only the server executable is needed.
#[rustfmt::skip]
const FILES: &[(&str, u64, &str)] = &[
    ("LICENSE-LLVM-OpenMP", 19741, "fdad1758a9e1f9d5a81e18879b3406772115edc92c24bfa36b70c654f325e8e4"),
    ("ggml-base.dll", 858112, "4332395cd208e8fbdee9fcf6fd03fc6a3809dd102a149d0cc180289ebc3e16d9"),
    ("ggml-cpu-alderlake.dll", 1521664, "891674663c4ae3c95e447029bc7684a70a34c82053f7dfa34cb1bd44a74b597d"),
    ("ggml-cpu-cannonlake.dll", 1756672, "ff75d036fc2475c748433b9d3b7c404ab056e27b2d56bbe3d093e88528a532fa"),
    ("ggml-cpu-cascadelake.dll", 1726464, "a10c1fb184cecec9f4d630d403ac0fde811474e705988eb1556c738fdaa8dfb4"),
    ("ggml-cpu-cooperlake.dll", 1735168, "2c20d1719561a4e0511dbeb0f8043b352ff6e15650cce07ff96a507a4531b609"),
    ("ggml-cpu-haswell.dll", 1528320, "01fee646716ea746a48ef224b1d238480092f4cc3660a0fa7e371c7b4a485a9e"),
    ("ggml-cpu-icelake.dll", 1735168, "44439fb7f6989057e08fd68e38376871aecc1e017b9f813d240ef13355d4a507"),
    ("ggml-cpu-ivybridge.dll", 1393664, "d6da95fc93981f9b11821e700f49c9f8224a6696d93650cec79e42b3415a35f5"),
    ("ggml-cpu-piledriver.dll", 1389056, "1fd16d1d2cc4658d84c843a52b2ca1060fafbf74ef45c5ca04ef706cd0baa0f2"),
    ("ggml-cpu-sandybridge.dll", 1364992, "1a24fa90214690b4cac0868516c873447cd59e4a970551ffc052921565c2ee07"),
    ("ggml-cpu-sapphirerapids.dll", 2013696, "fe583635d5941a1c3f7be9c974da255ff04c89fb1c2033a61696e9cb66384f5e"),
    ("ggml-cpu-skylakex.dll", 1747968, "090af566febfaef6b1219d62d2a06903f256464f646c29142ce79508c854db8f"),
    ("ggml-cpu-sse42.dll", 988160, "cc031a7b08f5738749e291fd4d0fdd44b13e97fc3815646876361c3f347bbeb5"),
    ("ggml-cpu-x64.dll", 979968, "f56afd04d928eeafa2bde0a83eaa84066d58c8e90af4f07de526ede2f8d35a7b"),
    ("ggml-cpu-zen4.dll", 1743872, "a81c8de7bf3389017061c90edfc5d136a89b6c0c76ee844840b2a4063e89b522"),
    ("ggml.dll", 78848, "fd68dda583c8a57f2d88a756c8b1da096edbb0185322439999a34656f842830d"),
    ("libomp.dll", 856064, "1e4222f195d84e7355109d778e751dfe3c085e42c947f7fe3d7853181329dd40"),
    ("llama-common.dll", 8875008, "f16665cc8d87f750cf7aee151bd6a6c9fe89d505eb7400d9912da8dd17436571"),
    ("llama-server-impl.dll", 10349568, "54b8b743b331d11eed21ba4e65ada0a1e2be135dbaf7ef117c2e0ddf00e78acb"),
    ("llama-server.exe", 10240, "3f66daa0c5ab3d8c3df4a7d01f0de8d044caaf90ed12434b1b59111f0bfff903"),
    ("llama.dll", 4420608, "8e38df3b9a0e2b837355b3ed50a2503ac9b11adae3f1c1dc8c262e02b23262b0"),
    ("mtmd.dll", 3364352, "dee4a52e9b54b4c66739a5cb19b9a3487249fc93749744a9e5258c546655e33e"),
];

fn regular(path: &Path, length: u64) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL.
        options.share_mode(1).custom_flags(0x0030_0000);
    }
    let valid = |m: &fs::Metadata| -> bool {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if m.file_attributes() & 0x0044_1400 != 0 {
                return false;
            }
        }
        m.is_file() && m.len() == length
    };
    ensure!(valid(&fs::symlink_metadata(path)?), "文件类型或大小异常");
    let file = options.open(path)?;
    ensure!(valid(&file.metadata()?), "文件在导入过程中发生变化");
    Ok(file)
}

// Keep each hashed file open without write/delete sharing until the child exits.
pub(crate) fn verify(dir: &Path) -> Result<Vec<File>> {
    let mut pins = crate::local_models::pin(dir)?;
    let mut count = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let &(_, size, digest) = FILES
            .iter()
            .find(|(s, _, _)| name == *s)
            .context(CONFLICT)?;
        let mut file = regular(&entry.path(), size).context(CONFLICT)?;
        let mut hash = Sha256::new();
        let bytes = io::copy(&mut file.by_ref().take(size + 1), &mut hash)?;
        ensure!(
            bytes == size && format!("{:x}", hash.finalize()) == digest,
            "{CONFLICT}"
        );
        pins.push(file);
        count += 1;
    }
    ensure!(count == FILES.len(), "{CONFLICT}");
    Ok(pins)
}

struct Stage {
    path: PathBuf,
    created: Vec<&'static str>,
    published: bool,
}

impl Stage {
    fn new(root: &Path) -> Result<Self> {
        let id = getrandom::u64().map_err(|_| anyhow::anyhow!("不能创建临时导入目录"))?;
        let path = root.join(format!(".perch-engine-{id:016x}"));
        fs::create_dir(&path).context("无法创建引擎目录，请检查引擎目录权限和可用空间")?;
        Ok(Self {
            path,
            created: Vec::new(),
            published: false,
        })
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if self.published {
            return;
        }
        if let Ok(_pin) = crate::local_models::pin(&self.path) {
            for name in &self.created {
                let _ = fs::remove_file(self.path.join(name));
            }
        }
        let _ = fs::remove_dir(&self.path);
    }
}

#[cfg(windows)]
fn publish(from: &Path, to: &Path) -> Result<()> {
    use windows::{
        core::HSTRING,
        Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH},
    };
    unsafe {
        MoveFileExW(
            &HSTRING::from(from.as_os_str()),
            &HSTRING::from(to.as_os_str()),
            MOVEFILE_WRITE_THROUGH,
        )?;
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn publish(from: &Path, to: &Path) -> Result<()> {
    // Plain POSIX rename may replace another importer's empty directory.
    use std::{
        ffi::{c_char, CString},
        os::unix::ffi::OsStrExt,
    };
    let a = CString::new(from.as_os_str().as_bytes())?;
    let b = CString::new(to.as_os_str().as_bytes())?;
    #[cfg(target_os = "linux")]
    let rc = unsafe {
        unsafe extern "C" {
            fn renameat2(
                oldfd: i32,
                old: *const c_char,
                newfd: i32,
                new: *const c_char,
                flags: u32,
            ) -> i32;
        }
        const AT_FDCWD: i32 = -100;
        const RENAME_NOREPLACE: u32 = 1;
        renameat2(AT_FDCWD, a.as_ptr(), AT_FDCWD, b.as_ptr(), RENAME_NOREPLACE)
    };
    #[cfg(target_os = "macos")]
    let rc = unsafe {
        unsafe extern "C" {
            fn renamex_np(old: *const c_char, new: *const c_char, flags: u32) -> i32;
        }
        const RENAME_EXCL: u32 = 4;
        renamex_np(a.as_ptr(), b.as_ptr(), RENAME_EXCL)
    };
    if rc != 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn publish(_: &Path, _: &Path) -> Result<()> {
    anyhow::bail!("该系统不支持导入 Windows 语义引擎")
}

pub(crate) fn install(zip_path: &Path, root: &Path) -> Result<()> {
    let _root = crate::local_models::pin(root)?;
    ensure!(root.is_dir(), "找不到语义引擎目录");
    let _source = crate::local_models::pin(zip_path)?;
    let mut bytes = Vec::with_capacity(ARCHIVE_LEN as usize);
    regular(zip_path, ARCHIVE_LEN)
        .context(BAD_ZIP)?
        .take(ARCHIVE_LEN + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == ARCHIVE_LEN
            && format!("{:x}", Sha256::digest(&bytes)) == ARCHIVE_HASH,
        "{BAD_ZIP}"
    );
    let target = root.join(DIRECTORY);
    match fs::symlink_metadata(&target) {
        Ok(_) => return verify(&target).map(drop).context(CONFLICT),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).context(BAD_ZIP)?;
    let mut stage = Stage::new(root)?;
    {
        let _pin = crate::local_models::pin(&stage.path)?;
        for &(name, size, _) in FILES {
            let member = archive.by_name(name).context(BAD_ZIP)?;
            ensure!(member.is_file() && member.size() == size, "{BAD_ZIP}");
            let mut file = File::create_new(stage.path.join(name))?;
            stage.created.push(name);
            ensure!(
                io::copy(&mut member.take(size + 1), &mut file)? == size,
                "{BAD_ZIP}"
            );
            file.sync_all()?;
        }
        verify(&stage.path)?;
    }
    publish(&stage.path, &target).context("无法提交语义引擎，目录可能已存在或正在使用")?;
    stage.published = true;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDir(PathBuf);
    impl TestDir {
        fn new() -> Result<Self> {
            let mut base = std::env::temp_dir();
            #[cfg(unix)]
            {
                base = base.canonicalize()?;
            }
            base.push(format!(
                "perch-engine-test-{:016x}",
                getrandom::u64().unwrap()
            ));
            fs::create_dir(&base)?;
            Ok(Self(base))
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn refuse_corrupt_and_oversized_inputs_without_staging() -> Result<()> {
        let temp = TestDir::new()?;
        let source = temp.0.join("source.zip");
        for len in [0, ARCHIVE_LEN + 1, ARCHIVE_LEN] {
            File::create(&source)?.set_len(len)?;
            assert!(install(&source, &temp.0).is_err());
            assert_eq!(fs::read_dir(&temp.0)?.count(), 1);
        }
        Ok(())
    }

    #[test]
    fn stage_failure_preserves_external_files_and_existing_target() -> Result<()> {
        let temp = TestDir::new()?;
        let target = temp.0.join(DIRECTORY);
        fs::create_dir(&target)?;
        assert!(verify(&target).is_err());
        let mut stage = Stage::new(&temp.0)?;
        let src = stage.path.clone();
        let name = FILES[0].0;
        fs::write(src.join(name), b"partial")?;
        stage.created.push(name);
        let other = src.join("unrelated.txt");
        fs::write(&other, b"external")?;
        assert!(publish(&src, &target).is_err());
        drop(stage);
        assert!(!src.join(name).exists());
        assert_eq!(fs::read(&other)?, b"external");
        assert_eq!(fs::read_dir(target)?.count(), 0);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn reject_redirected_source_directory_and_file() -> Result<()> {
        use std::os::unix::fs::symlink;
        let temp = TestDir::new()?;
        let path = temp.0.join("temp.zip");
        File::create_new(&path)?.set_len(ARCHIVE_LEN)?;
        let link = temp.0.join("source.zip");
        symlink(&path, &link)?;
        assert!(regular(&link, ARCHIVE_LEN).is_err());
        assert!(install(&link, &temp.0).is_err());
        let dir = temp.0.join(DIRECTORY);
        symlink(&temp.0, &dir)?;
        assert!(verify(&dir).is_err());
        Ok(())
    }

    #[test]
    #[ignore = "Set PERCH_TEST_LLAMA_ZIP to the local official x64 CPU ZIP. Does not execute its contents."]
    fn import_official_runtime_twice_and_reject_changes() -> Result<()> {
        let source = PathBuf::from(
            std::env::var_os("PERCH_TEST_LLAMA_ZIP").context("Missing PERCH_TEST_LLAMA_ZIP")?,
        );
        let temp = TestDir::new()?;
        let target = temp.0.join(DIRECTORY);
        install(&source, &temp.0)?;
        assert_eq!(fs::read_dir(&temp.0)?.count(), 1);
        assert_eq!(fs::read_dir(&target)?.count(), 23);
        assert!(!target.join("llama-cli.exe").exists() && !target.join("ggml-rpc.dll").exists());
        install(&source, &temp.0)?;
        {
            let pins = verify(&target)?;
            assert!(pins.len() >= FILES.len());
            #[cfg(windows)]
            assert!(OpenOptions::new()
                .write(true)
                .open(target.join("llama-server.exe"))
                .is_err());
        }
        let other = target.join("unexpected.dll");
        fs::write(&other, b"unexpected")?;
        assert!(verify(&target).is_err());
        assert_eq!(fs::read(&other)?, b"unexpected");
        fs::remove_file(&other)?;
        let server = target.join("llama-server.exe");
        let mut damaged = fs::read(&server)?;
        damaged[1] ^= 1;
        fs::write(&server, &damaged)?;
        assert!(install(&source, &temp.0).is_err());
        assert_eq!(fs::read(&server)?, damaged);
        assert_eq!(fs::read_dir(&temp.0)?.count(), 1);
        Ok(())
    }
}
