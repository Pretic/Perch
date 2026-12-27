//! Fixed NTFS drives only. These are the documented journal control codes,
//! not a parser for on-disk MFT sectors. Fail closed on unsupported versions.
use super::*;
use std::{mem::size_of, os::windows::fs::OpenOptionsExt, os::windows::io::AsRawHandle};
use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::{CloseHandle, ERROR_HANDLE_EOF, GENERIC_READ, HANDLE},
        Storage::FileSystem::*,
        System::{Ioctl::*, IO::DeviceIoControl},
    },
};

pub(super) struct Volume {
    pub(super) drive: u8,
    pub(super) serial: u32,
    pub(super) root: u64,
    device: HANDLE,
}
impl Drop for Volume {
    fn drop(&mut self) {
        // SAFETY: the only constructor owns one valid CreateFileW handle.
        unsafe {
            let _ = CloseHandle(self.device);
        }
    }
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
const BUFFER: usize = 256 * 1024;
impl Volume {
    pub(super) fn open(root: &Path) -> Result<Self> {
        let raw = root.to_str().context("路径编码不支持")?.as_bytes();
        ensure!(
            raw.len() >= 3 && raw[0].is_ascii_alphabetic() && raw[1..3] == *b":\\",
            "仅支持本地盘符"
        );
        let drive = raw[0].to_ascii_uppercase();
        let mount = wide(&format!("{}:\\", drive as char));
        let device = wide(&format!(r"\\.\{}:", drive as char));
        let mut name = [0u16; 32];
        let mut serial = 0u32;
        // SAFETY: NUL-terminated paths, validated drive letter and live outputs.
        unsafe {
            ensure!(
                GetDriveTypeW(PCWSTR(mount.as_ptr())) == 3,
                "只支持本地固定磁盘"
            );
            GetVolumeInformationW(
                PCWSTR(mount.as_ptr()),
                None,
                Some(&mut serial),
                None,
                None,
                Some(&mut name),
            )
            .context("无法读取卷信息")?;
        }
        ensure!(name.starts_with(&wide("NTFS")), "该磁盘不是 NTFS");
        let directory = fs::OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY.0 | FILE_READ_ATTRIBUTES.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(root)
            .context("无法读取目录标识")?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the directory remains open for the duration of the call.
        unsafe {
            GetFileInformationByHandle(HANDLE(directory.as_raw_handle()), &mut info)
                .context("无法读取目录标识")?;
        }
        ensure!(
            info.dwVolumeSerialNumber == serial && info.dwFileAttributes & (DIR | REPARSE) == DIR,
            "目录或卷发生变化"
        );
        let root = ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64;
        // No write access, no CREATE_* flags, no UAC prompt. Access denied is
        // expected for many desktop users, so retain the normal file watcher.
        let handle = unsafe {
            CreateFileW(
                PCWSTR(device.as_ptr()),
                GENERIC_READ.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .context("当前权限无法只读访问该卷")?;
        Ok(Self {
            drive,
            serial,
            root,
            device: handle,
        })
    }
    pub(super) fn query(&self) -> Result<Journal> {
        let mut j = USN_JOURNAL_DATA_V0::default();
        let mut used = 0u32;
        // SAFETY: synchronous request into an initialized V0 buffer.
        unsafe {
            DeviceIoControl(
                self.device,
                FSCTL_QUERY_USN_JOURNAL,
                None,
                0,
                Some((&mut j as *mut USN_JOURNAL_DATA_V0).cast()),
                size_of::<USN_JOURNAL_DATA_V0>() as u32,
                Some(&mut used),
                None,
            )
        }
        .context("USN 日志不可用或权限不足")?;
        ensure!(
            used as usize >= size_of::<USN_JOURNAL_DATA_V0>()
                && j.FirstUsn >= 0
                && j.NextUsn >= j.FirstUsn,
            "日志信息异常"
        );
        Ok(Journal {
            journal: j.UsnJournalID,
            first: j.FirstUsn.max(j.LowestValidUsn),
            next: j.NextUsn,
        })
    }

    fn fetch<T>(&self, code: u32, input: &T, out: &mut [u8]) -> windows::core::Result<usize> {
        let mut used = 0;
        // SAFETY: private call sites only submit the matching repr(C) SDK
        // structures, owned input and output buffers, blocking calls only.
        unsafe {
            DeviceIoControl(
                self.device,
                code,
                Some((input as *const T).cast()),
                size_of::<T>() as u32,
                Some(out.as_mut_ptr().cast()),
                out.len() as u32,
                Some(&mut used),
                None,
            )?
        };
        Ok(used as usize)
    }
    pub(super) fn inventory(&self, cancel: &dyn Fn() -> bool) -> Result<Inventory> {
        let mut inventory = Inventory::default();
        let mut start = MFT_ENUM_DATA_V0 {
            StartFileReferenceNumber: 0,
            LowUsn: 0,
            HighUsn: i64::MAX,
        };
        let mut out = vec![0u8; BUFFER];
        loop {
            ensure!(!cancel(), "已暂停");
            let n = match self.fetch(FSCTL_ENUM_USN_DATA, &start, &mut out) {
                Ok(n) => n,
                Err(e) if e.code() == ERROR_HANDLE_EOF.to_hresult() => break,
                Err(_) => bail!("无法完整读取 MFT 记录"),
            };
            ensure!((8..=out.len()).contains(&n), "枚举数据不完整");
            let next = u64::from_le_bytes(out[..8].try_into()?);
            ensure!(next > start.StartFileReferenceNumber, "枚举进度异常");
            records(&out[8..n], |record| inventory.push(record))
                .context("无法验证完整 MFT 数据")?;
            start.StartFileReferenceNumber = next;
        }
        ensure!(!inventory.rows.is_empty(), "未读到 MFT 记录");
        inventory.sort()?;
        Ok(inventory)
    }
    pub(super) fn changes(
        &self,
        root: &Path,
        cp: &Checkpoint,
        j: Journal,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Delta> {
        let mut data = READ_USN_JOURNAL_DATA_V0 {
            StartUsn: cp.next,
            ReasonMask: u32::MAX,
            ReturnOnlyOnClose: 0,
            Timeout: 0,
            BytesToWaitFor: 0,
            UsnJournalID: cp.journal,
        };
        ensure!(j.next - cp.next <= 32 * 1024 * 1024, "日志积压较多");
        let mut out = vec![0u8; BUFFER];
        let mut delta = Delta::default();
        let mut read = 0usize;
        while data.StartUsn < j.next {
            ensure!(!cancel(), "已暂停");
            let n = self
                .fetch(FSCTL_READ_USN_JOURNAL, &data, &mut out)
                .context("读取 USN 日志失败")?;
            ensure!((8..=out.len()).contains(&n), "日志数据不完整");
            read += n;
            ensure!(read <= 36 * 1024 * 1024, "变更记录过多");
            let next = i64::from_le_bytes(out[..8].try_into()?);
            ensure!(next > data.StartUsn, "日志位置停滞");
            records(&out[8..n], |rec| {
                ensure!(rec.usn >= data.StartUsn && rec.usn < next, "日志顺序错误");
                // Record the frozen high-water mark only. Concurrent events
                // beyond it will still be available after an interrupted scan.
                if rec.usn < j.next {
                    delta.observe(root, cp, rec)
                }
                Ok(())
            })?;
            data.StartUsn = next;
        }
        let end = self.query()?;
        ensure!(
            end.journal == j.journal && end.first <= cp.next && end.next >= j.next,
            "日志已重建或过期"
        );
        Ok(delta)
    }
}
