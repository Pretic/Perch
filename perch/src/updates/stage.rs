//! Stage one explicitly selected package. No extraction or in-place replacement.
use super::Asset;
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom};

const BAD: &str = "更新包大小、格式或 SHA-256 校验不通过，已停止";
const IO_ERROR: &str = "无法保存或检查本地更新文件，请检查可用空间与权限";

fn check_name(asset: &Asset, installed: bool) -> Result<()> {
    let suffix = if installed {
        "-Setup-x64.exe"
    } else {
        "-Portable-x64.zip"
    };
    let v = asset
        .name
        .strip_prefix("Perch-")
        .and_then(|x| x.strip_suffix(suffix))
        .context(BAD)?;
    ensure!(
        v.len() <= 13
            && v.split('.').count() == 3
            && v.split('.')
                .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            && asset.url
                == format!(
                    "https://github.com/Pretic/Perch/releases/download/v{v}/{}",
                    asset.name
                ),
        BAD
    );
    Ok(())
}

fn verify(file: &mut (impl Read + Seek), asset: &Asset, installed: bool) -> Result<()> {
    ensure!(
        file.seek(SeekFrom::End(0)).context(IO_ERROR)? == asset.size as u64,
        BAD
    );
    file.rewind().context(IO_ERROR)?;
    if installed {
        let mut dos = [0; 64];
        file.read_exact(&mut dos).context(BAD)?;
        let at = u32::from_le_bytes(dos[60..].try_into().unwrap()) as u64;
        ensure!(
            &dos[..2] == b"MZ" && at >= 64 && at + 26 <= asset.size as u64,
            BAD
        );
        file.seek(SeekFrom::Start(at)).context(BAD)?;
        let mut pe = [0; 26];
        file.read_exact(&mut pe).context(BAD)?;
        // PE32+, AMD64, executable image, not a DLL.
        ensure!(
            &pe[..6] == b"PE\0\0\x64\x86"
                && &pe[24..] == b"\x0b\x02"
                && u16::from_le_bytes([pe[22], pe[23]]) & 0x2002 == 2,
            BAD
        );
    } else {
        let mut header = [0; 4];
        file.read_exact(&mut header).context(BAD)?;
        ensure!(header == *b"PK\x03\x04", BAD);
    }
    file.rewind().context(IO_ERROR)?;
    let mut hasher = Sha256::new();
    let n = std::io::copy(&mut file.take(asset.size as u64 + 1), &mut hasher).context(IO_ERROR)?;
    ensure!(
        n == asset.size as u64 && format!("{:x}", hasher.finalize()) == asset.digest,
        BAD
    );
    Ok(())
}

#[cfg(windows)]
pub(super) fn download(asset: &Asset, installed: bool) -> Result<()> {
    check_name(asset, installed)?;
    native::stage(asset, installed, |file| {
        super::transport::get(&asset.url, asset.size, file)
    })
}

#[cfg(windows)]
mod native {
    use super::*;
    use std::{
        fs::{self, File, OpenOptions},
        io::Write,
        os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
        path::{Path, PathBuf},
    };
    use windows::{
        core::{w, HSTRING},
        Win32::{
            Foundation::HANDLE,
            Storage::FileSystem::*,
            System::Com::CoTaskMemFree,
            UI::{
                Shell::{
                    FOLDERID_LocalAppData, SHGetKnownFolderPath, ShellExecuteW, KF_FLAG_DEFAULT,
                },
                WindowsAndMessaging::SW_SHOWNORMAL,
            },
        },
    };

    const DIRECTORY: &str = "请确认本机更新目录可写且没有链接或云端占位文件";
    const FLAGS: u32 = FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_OPEN_NO_RECALL.0;
    const ZONE: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";
    const MARK_ERROR: &str = "无法标记更新包的网络来源，请在支持 NTFS 数据流的本地磁盘上重试";

    fn root() -> Result<PathBuf> {
        // Resolve the current user's OS-known folder, not a process-supplied temp path.
        let s = unsafe {
            let p = SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None)
                .context(DIRECTORY)?;
            let s = p.to_string();
            CoTaskMemFree(Some(p.0.cast()));
            s.context(DIRECTORY)?
        };
        let dir = PathBuf::from(s);
        ensure!(crate::launcher::local_disk(&dir), DIRECTORY);
        Ok(dir)
    }

    type Key = (u32, u32, u32, u32, u32);
    fn key(file: &File, directory: bool) -> Result<Key> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe {
            GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info)
                .context(IO_ERROR)?;
        }
        // Reparse point, offline, recall-on-open, recall-on-data-access.
        ensure!(
            info.dwFileAttributes & 0x0044_1400 == 0
                && (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0) == directory
                && (directory || info.nNumberOfLinks == 1),
            DIRECTORY
        );
        Ok((
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
            info.ftCreationTime.dwHighDateTime,
            info.ftCreationTime.dwLowDateTime,
        ))
    }

    fn pin_dir(path: &Path) -> Result<File> {
        let f = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
            .custom_flags(FLAGS | FILE_FLAG_BACKUP_SEMANTICS.0)
            .open(path)
            .context(DIRECTORY)?;
        key(&f, true)?;
        Ok(f)
    }

    // Never recursively remove a directory. On failure mark only the object
    // created in this attempt for deletion, and only if its handle still matches.
    struct Cleanup {
        path: PathBuf,
        id: Option<Key>,
        dir: bool,
    }
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let Some(id) = self.id else { return };
            let Ok(file) = OpenOptions::new()
                .access_mode(DELETE.0 | FILE_READ_ATTRIBUTES.0)
                .share_mode(0)
                .custom_flags(FLAGS | FILE_FLAG_BACKUP_SEMANTICS.0)
                .open(&self.path)
            else {
                return;
            };
            if key(&file, self.dir).ok() == Some(id) {
                let info = FILE_DISPOSITION_INFO { DeleteFile: true };
                unsafe {
                    let _ = SetFileInformationByHandle(
                        HANDLE(file.as_raw_handle()),
                        FileDispositionInfo,
                        std::ptr::addr_of!(info).cast(),
                        std::mem::size_of_val(&info) as u32,
                    );
                }
            }
        }
    }

    fn publish(file: &File, dest: &Path) -> Result<()> {
        // Inline space for the variable-length FILE_RENAME_INFO name. No replace.
        #[repr(C)]
        struct Rename {
            flags: u32,
            root: HANDLE,
            bytes: u32,
            name: [u16; 260],
        }
        let mut info = Rename {
            flags: 0,
            root: HANDLE::default(),
            bytes: 0,
            name: [0; 260],
        };
        let wide: Vec<_> = dest.as_os_str().encode_wide().collect();
        ensure!(wide.len() < info.name.len(), "本机更新目录路径过长");
        info.name[..wide.len()].copy_from_slice(&wide);
        info.bytes = (wide.len() * 2) as u32;
        unsafe {
            SetFileInformationByHandle(
                HANDLE(file.as_raw_handle()),
                FileRenameInfo,
                std::ptr::addr_of!(info).cast(),
                std::mem::size_of_val(&info) as u32,
            )
            .context(IO_ERROR)?;
        }
        Ok(())
    }

    fn zone(path: &Path) -> PathBuf {
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        stream.into()
    }

    pub(super) fn stage(
        asset: &Asset,
        installed: bool,
        fetch: impl FnOnce(&mut File) -> Result<usize>,
    ) -> Result<()> {
        let _apt = crate::shell::Apartment::enter().context("无法初始化系统更新窗口")?;
        let mut base = root()?;
        let mut pins = Vec::new();
        for path in base
            .ancestors()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .skip(1)
        {
            pins.push(pin_dir(path)?);
        }
        for part in ["Perch", "Updates"] {
            base.push(part);
            if let Err(e) = fs::create_dir(&base) {
                ensure!(e.kind() == std::io::ErrorKind::AlreadyExists, DIRECTORY);
            }
            pins.push(pin_dir(&base)?);
        }
        stage_file(&base, asset, installed, fetch, |path, dir| {
            if installed {
                let exe = HSTRING::from(path.as_os_str());
                let cwd = HSTRING::from(dir.as_os_str());
                let status =
                    unsafe { ShellExecuteW(None, w!("open"), &exe, None, &cwd, SW_SHOWNORMAL) };
                ensure!(
                    status.0 as isize > 32,
                    "未打开安装向导。请检查系统提示后重试"
                );
            } else {
                crate::shell::open_path(path, true)
                    .map_err(|_| anyhow::anyhow!("无法在文件资源管理器中定位更新包"))?;
            }
            Ok(())
        })
    }

    fn stage_file(
        base: &Path,
        asset: &Asset,
        installed: bool,
        fetch: impl FnOnce(&mut File) -> Result<usize>,
        handoff: impl FnOnce(&Path, &Path) -> Result<()>,
    ) -> Result<()> {
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|_| anyhow::anyhow!(DIRECTORY))?;
        let dir = base.join(format!("{:032x}", u128::from_le_bytes(random)));
        fs::create_dir(&dir).context(DIRECTORY)?;
        let mut folder = Cleanup {
            path: dir.clone(),
            id: None,
            dir: true,
        };
        let pin = pin_dir(&dir)?;
        folder.id = Some(key(&pin, true)?);
        let mut candidate = Cleanup {
            path: dir.join("download.part"),
            id: None,
            dir: false,
        };
        let mut writer = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .access_mode(FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0 | DELETE.0)
            .custom_flags(FLAGS)
            .share_mode(0)
            .open(&candidate.path)
            .context(IO_ERROR)?;
        candidate.id = Some(key(&writer, false)?);
        ensure!(fetch(&mut writer)? == asset.size, BAD);
        writer.sync_all().context(IO_ERROR)?;
        verify(&mut writer, asset, installed)?;

        // NTFS shares read/write access per stream. The writer owns DELETE
        // access while renaming, so the alternate stream must share deletion.
        {
            let mut mark = OpenOptions::new()
                .write(true)
                .create_new(true)
                .share_mode(FILE_SHARE_DELETE.0)
                .custom_flags(FLAGS)
                .open(zone(&candidate.path))
                .context(MARK_ERROR)?;
            mark.write_all(ZONE)
                .and_then(|_| mark.sync_all())
                .context(MARK_ERROR)?;
        }
        let dest = dir.join(&asset.name);
        publish(&writer, &dest)?;
        candidate.path = dest;
        drop(writer);

        // Re-read the actual named object under a read-only, no-delete lease.
        // Hold it and every directory until the Shell accepts the request.
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(FLAGS)
            .share_mode(FILE_SHARE_READ.0)
            .open(&candidate.path)
            .context(IO_ERROR)?;
        ensure!(Some(key(&file, false)?) == candidate.id, BAD);
        verify(&mut file, asset, installed)?;
        let mut mark = vec![];
        File::open(zone(&candidate.path))
            .and_then(|f| f.take(ZONE.len() as u64 + 1).read_to_end(&mut mark))
            .context(MARK_ERROR)?;
        ensure!(mark == ZONE, MARK_ERROR);
        // Do not launch from a directory containing any unexpected sibling.
        let mut items = fs::read_dir(&dir).context(DIRECTORY)?;
        ensure!(
            items
                .next()
                .transpose()
                .context(DIRECTORY)?
                .is_some_and(|e| e.path() == candidate.path)
                && items.next().is_none(),
            DIRECTORY
        );
        drop(items);
        handoff(&candidate.path, &dir)?;
        candidate.id = None;
        folder.id = None;
        Ok(())
    }

    // A simulated user cancellation exercises real NTFS handles and deletion
    // without starting an installer, opening Explorer or accessing the network.
    #[test]
    fn internet_mark_locked_handoff_and_cancel_cleanup() -> Result<()> {
        let _apt = crate::shell::Apartment::enter()?;
        let base = root()?;
        let data = b"PK\x03\x04local-fixture";
        let asset = super::tests::asset(data, false);
        let mut staged = None;
        let result = stage_file(
            &base,
            &asset,
            false,
            |file| {
                file.write_all(data)?;
                Ok(data.len())
            },
            |path, dir| {
                assert_eq!(fs::read(zone(path))?, ZONE);
                assert_eq!(fs::read(path)?, data);
                assert!(OpenOptions::new().write(true).open(path).is_err());
                assert!(fs::remove_file(path).is_err());
                staged = Some(dir.to_owned());
                anyhow::bail!("cancelled")
            },
        );
        assert_eq!(result.unwrap_err().to_string(), "cancelled");
        assert!(!staged.unwrap().try_exists()?);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    pub(super) fn asset(data: &[u8], installed: bool) -> Asset {
        let kind = if installed {
            "Setup-x64.exe"
        } else {
            "Portable-x64.zip"
        };
        let name = format!("Perch-1.2.3-{kind}");
        Asset {
            url: format!("https://github.com/Pretic/Perch/releases/download/v1.2.3/{name}"),
            name,
            size: data.len(),
            digest: format!("{:x}", Sha256::digest(data)),
        }
    }
    fn setup() -> Vec<u8> {
        let mut data = vec![0; 1024];
        data[..2].copy_from_slice(b"MZ");
        data[60] = 128;
        data[128..134].copy_from_slice(b"PE\0\0\x64\x86");
        data[150] = 2;
        data[152..154].copy_from_slice(b"\x0b\x02");
        data
    }
    #[test]
    fn only_offer_matching_project_names_and_channels() {
        for installed in [false, true] {
            let mut a = asset(&[], installed);
            assert!(check_name(&a, installed).is_ok());
            assert!(check_name(&a, !installed).is_err());
            a.name = format!("../{}", a.name);
            assert!(check_name(&a, installed).is_err());
            a = asset(&[], installed);
            a.url = a.url.replace("Pretic/", "example/");
            assert!(check_name(&a, installed).is_err());
        }
    }

    #[test]
    fn reject_wrong_machine_dll_truncation_and_replaced_content() {
        let data = setup();
        let expected = asset(&data, true);
        assert!(verify(&mut Cursor::new(&data), &expected, true).is_ok());
        for n in 0..154 {
            assert!(verify(&mut Cursor::new(&data[..n]), &asset(&data[..n], true), true).is_err());
        }
        for at in [0, 60, 128, 132, 150, 151, 152] {
            let mut broken = data.clone();
            broken[at] ^= if at == 151 {
                0x20
            } else if at == 150 {
                2
            } else {
                1
            };
            assert!(verify(&mut Cursor::new(&broken), &asset(&broken, true), true).is_err());
        }
        let mut other = data.clone();
        other[560] = 1;
        assert!(verify(&mut Cursor::new(other), &expected, true).is_err());
        assert!(verify(&mut Cursor::new(&data[..512]), &expected, true).is_err());
    }

    #[test]
    fn portable_signature_and_digest_are_both_required() {
        let data = b"PK\x03\x04example";
        let a = asset(data, false);
        assert!(verify(&mut Cursor::new(data), &a, false).is_ok());
        assert!(verify(&mut Cursor::new(data), &a, true).is_err());
        assert!(verify(&mut Cursor::new(b"PK\x03\x04examplf"), &a, false).is_err());
        let bad = b"Not a ZIP";
        assert!(verify(&mut Cursor::new(bad), &asset(bad, false), false).is_err());
    }
}
