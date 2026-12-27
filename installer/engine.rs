//! Per-user Windows Installer transaction.
use crate::{
    destination,
    upgrade::{self, Mode, Related},
};
use anyhow::{bail, ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use windows::{
    core::{w, Owned, HSTRING, PCWSTR},
    Win32::{
        Foundation::{
            GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS,
            ERROR_PATH_NOT_FOUND,
        },
        System::{Registry::*, Threading::CreateMutexW},
    },
};

static DATA: &[u8] = include_bytes!(env!("PERCH_SETUP_MSI"));
const INSTALLSTATE_DEFAULT: i32 = 5;
const INSTALLUILEVEL_NONE: u32 = 2;

#[link(name = "msi")]
unsafe extern "system" {
    fn MsiQueryProductStateW(code: *const u16) -> i32;
    fn MsiEnumRelatedProductsW(
        upgrade_code: *const u16,
        reserved: u32,
        index: u32,
        product: *mut u16,
    ) -> u32;
    fn MsiGetProductInfoW(
        code: *const u16,
        property: *const u16,
        value: *mut u16,
        size: *mut u32,
    ) -> u32;
    fn MsiSetInternalUI(level: u32, owner: *mut *mut std::ffi::c_void) -> u32;
    fn MsiInstallProductW(path: *const u16, options: *const u16) -> u32;
}

fn local() -> Result<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .context("无法定位当前用户的本地应用目录。")
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetDriveTypeW(root: *const u16) -> u32;
}

fn registered() -> Result<Option<PathBuf>> {
    let mut buffer = [0u16; 512];
    let mut size = std::mem::size_of_val(&buffer) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Perch\\Installer"),
            w!("InstallDir"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if matches!(status, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        return Ok(None);
    }
    status.ok().context("无法读取已安装的程序位置。")?;
    let n = buffer
        .iter()
        .position(|&x| x == 0)
        .context("安装记录不完整。")?;
    let text = String::from_utf16(&buffer[..n])?;
    Ok(Some(PathBuf::from(destination::install_path(&text)?)))
}

// One thread enumerates the entire UpgradeCode family, including any
// advertised or conflicting installations. Registry values alone never
// confer permission to replace the contents of a non-empty directory.
fn related_products() -> Result<Vec<Related>> {
    let family = HSTRING::from(upgrade::FAMILY);
    let mut products = Vec::new();
    for index in 0.. {
        let mut code = [0u16; 39]; // {GUID} plus terminator
        let status =
            unsafe { MsiEnumRelatedProductsW(family.as_ptr(), 0, index, code.as_mut_ptr()) };
        if status == ERROR_NO_MORE_ITEMS.0 {
            break;
        }
        ensure!(
            status == 0,
            "无法检查已安装的 Perch 版本。Windows Installer 错误 {status}"
        );
        ensure!(
            unsafe { MsiQueryProductStateW(code.as_ptr()) } == INSTALLSTATE_DEFAULT,
            "检测到未完成的 Perch 安装。请先使用原安装包修复。"
        );
        let info = |name: PCWSTR| -> Result<String> {
            let mut buf = [0u16; 512];
            let mut n = buf.len() as u32;
            let status =
                unsafe { MsiGetProductInfoW(code.as_ptr(), name.0, buf.as_mut_ptr(), &mut n) };
            ensure!(
                status == 0,
                "无法读取已安装的 Perch 信息。Windows Installer 错误 {status}"
            );
            Ok(String::from_utf16(&buf[..n as usize])?)
        };
        ensure!(
            info(w!("ProductName"))? == "Perch",
            "检测到产品标识冲突，已停止安装。"
        );
        products.push(Related {
            product: String::from_utf16(&code[..38])?,
            version: info(w!("VersionString"))?,
            location: info(w!("InstallLocation"))?,
            per_user: info(w!("AssignmentType"))? == "0",
        });
    }
    Ok(products)
}

pub fn plan() -> Result<(PathBuf, Mode)> {
    let path = registered()?;
    let mode = upgrade::decide(&related_products()?, path.as_deref())?;
    let current = unsafe { MsiQueryProductStateW(HSTRING::from(upgrade::PRODUCT).as_ptr()) };
    ensure!(
        (current == INSTALLSTATE_DEFAULT) == (mode == Mode::Repair),
        "Windows Installer 的 Perch 版本记录不一致。请关闭安装程序后重试。"
    );
    Ok((
        path.unwrap_or(local()?.join("Programs").join("Perch")),
        mode,
    ))
}

pub fn select(folder: &Path) -> Result<PathBuf> {
    let (original, mode) = plan()?;
    ensure!(mode == Mode::Fresh, "升级或修复时会保留当前程序位置。");
    let dir = PathBuf::from(destination::selected(
        folder.to_str().context("请选择有效的文件夹。")?,
    )?);
    validate_destination(&dir, &original, &mode)?;
    Ok(dir)
}

fn validate_destination(dir: &Path, original: &Path, mode: &Mode) -> Result<()> {
    let path = dir.to_str().context("安装路径无效。")?;
    destination::install_path(path)?;
    let drive = HSTRING::from(&path[..3]);
    ensure!(
        unsafe { GetDriveTypeW(drive.as_ptr()) } == 3,
        "请选择本地固定磁盘上的文件夹。"
    );
    let maintenance = *mode != Mode::Fresh;
    let same = path.eq_ignore_ascii_case(&original.to_string_lossy());
    ensure!(same || !maintenance, "升级和修复必须使用原安装位置。");
    let data = local()?.join("Perch");
    let lower = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
    ensure!(
        !lower(dir).starts_with(lower(&data)),
        "请选择程序目录，避开 Perch 的索引数据目录。"
    );
    let mut nearest = None;
    for ancestor in dir.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            other => {
                let meta = other.context("无法访问安装路径，请改选本地文件夹。")?;
                ensure!(
                    meta.is_dir() && meta.file_attributes() & 0x400 == 0,
                    "安装路径含有链接、挂载点或文件，请选择普通文件夹。"
                );
                nearest.get_or_insert(ancestor);
            }
        }
    }
    check_location(dir, maintenance)?;
    if matches!(mode, Mode::Upgrade { .. }) {
        let marker = fs::symlink_metadata(dir.join("Perch.installed"))
            .context("原安装目录缺少安装标记，请先用原安装包修复。")?;
        ensure!(
            marker.is_file() && marker.file_attributes() & 0x400 == 0,
            "原安装目录的安装标记无效，已停止升级。"
        );
    }
    let parent = nearest.context("无法访问所选磁盘。")?;
    // A non-overwriting, delete-on-close probe verifies the current user.
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|_| anyhow::anyhow!("无法创建写入测试。"))?;
    let probe = parent.join(format!(".perch-{:032x}.tmp", u128::from_le_bytes(nonce)));
    drop(
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .custom_flags(0x0400_0000)
            .open(probe)
            .context("当前账户无法写入此位置，请选择有写入权限的本地文件夹。")?,
    );
    Ok(())
}

fn desktop_link() -> Result<bool> {
    let mut value = 0u32;
    let mut size = 4;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Perch\\Installer"),
            w!("DesktopLink"),
            RRF_RT_REG_DWORD,
            None,
            Some(std::ptr::addr_of_mut!(value).cast()),
            Some(&mut size),
        )
    };
    if matches!(status, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        return Ok(false);
    }
    status.ok().context("无法读取既有桌面快捷方式选项。")?;
    Ok(value == 1)
}

fn check_location(dir: &Path, maintenance: bool) -> Result<()> {
    let metadata = match fs::symlink_metadata(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        other => other.context("无法检查程序目录。")?,
    };
    // An existing portable copy may have neither data nor an MSI marker.
    ensure!(
        metadata.is_dir() && metadata.file_attributes() & 0x400 == 0,
        "程序目录不是普通文件夹，请检查 {}",
        dir.display()
    );
    ensure!(
        !dir.join("Data").try_exists()?
            && (maintenance || fs::read_dir(dir)?.next().transpose()?.is_none()),
        "目标文件夹中已有其他文件，请选择空文件夹或其他安装位置。"
    );
    Ok(())
}

struct Package(PathBuf);
impl Drop for Package {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
fn extract(work: &Path) -> Result<(Package, File)> {
    let file = work.join("Perch.msi");
    let mut output = File::create_new(&file).context("无法创建临时安装包。")?;
    let package = Package(file);
    let result = output.write_all(DATA).and_then(|_| output.sync_all());
    drop(output);
    result.context("写入安装包失败，请检查可用磁盘空间。")?;
    // Keep read sharing only during payload verification.
    let mut input = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&package.0)?;
    let mut hash = Sha256::new();
    let n = std::io::copy(&mut input, &mut hash)?;
    ensure!(
        n == DATA.len() as u64 && hash.finalize() == Sha256::digest(DATA),
        "临时安装包校验失败，请重新下载安装程序。"
    );
    Ok((package, input))
}

fn execute(package: &Path, destination_path: &Path, desktop: bool, mode: &Mode) -> Result<bool> {
    let file = HSTRING::from(package.as_os_str());
    let options = destination::options(
        destination_path.to_str().context("程序目录无效。")?,
        desktop,
        mode,
    )?;
    let args = HSTRING::from(options);
    let code = unsafe {
        let level = MsiSetInternalUI(INSTALLUILEVEL_NONE, std::ptr::null_mut());
        ensure!(level != 0, "无法初始化 Windows Installer。");
        let status = MsiInstallProductW(file.as_ptr(), args.as_ptr());
        MsiSetInternalUI(level, std::ptr::null_mut());
        status
    };
    let detail = match code {
        0 => return Ok(false),
        1641 | 3010 => return Ok(true),
        1601 => "无法启动 Windows Installer 服务。",
        1602 => "已取消安装。",
        1603 => "请检查磁盘空间、当前用户的写入权限和已安装版本。",
        1612 => "找不到安装源，请使用完整安装包重试。",
        1618 => "另一项安装正在进行，请等待完成。",
        1619 | 1620 => "无法打开安装包，请重新下载。",
        1625 => "系统策略禁止此项安装，请联系管理员。",
        1633 => "需要 64 位 Windows。",
        1638 => "已有其他版本，请检查已安装的 Perch。",
        _ => "安装未完成，请在系统事件查看器中检查 MsiInstaller 记录。",
    };
    bail!("{detail} Windows Installer 错误 {code}")
}

pub enum Outcome {
    Done { text: String, reboot: bool },
    Blocked(crate::closing::Instance),
}

fn acquire() -> Result<Option<Owned<windows::Win32::Foundation::HANDLE>>> {
    unsafe {
        let handle = CreateMutexW(None, false, w!("Local\\Perch.Desktop.Singleton"))?;
        let existed = GetLastError() == ERROR_ALREADY_EXISTS;
        let guard = Owned::new(handle);
        Ok((!existed).then_some(guard))
    }
}

pub fn install(
    work: &Path,
    dir: &Path,
    expected: &Mode,
    desktop: bool,
    ticket: Option<crate::closing::Instance>,
    stage: impl Fn(&str, u8),
) -> Result<Outcome> {
    stage("正在检查安装位置", 4);
    // Verify the payload while Perch still has all its unsaved state.
    // A staging I/O failure must never result in an unnecessary shutdown.
    let (before, prior) = plan()?;
    ensure!(
        &prior == expected,
        "已安装的版本发生变化。请重新打开安装程序。"
    );
    validate_destination(dir, &before, &prior)?;
    if prior != Mode::Fresh {
        desktop_link()?;
    }
    stage("正在校验安装包", 5);
    let (package, read_guard) = extract(work)?;
    // A probe handle must be closed before waiting for the application's
    // process-scoped mutex to disappear. Reacquire before touching the MSI.
    let _guard = if let Some(guard) = acquire()? {
        guard
    } else {
        let (original, mode) = plan()?;
        ensure!(
            &mode == expected && mode != Mode::Fresh,
            "已有 Perch 正在运行，未确认原安装位置。请退出便携版或等待其他安装完成后重试。"
        );
        validate_destination(dir, &original, &mode)?;
        stage(
            if ticket.is_some() {
                "正在关闭已确认的 Perch"
            } else {
                "正在等待 Perch 保存并退出"
            },
            6,
        );
        let result = crate::closing::native::close(&original, ticket);
        // An already-exiting process can lose its HWND before we open it.
        if let Some(guard) = acquire()? {
            guard
        } else {
            if let Some(instance) = result? {
                return Ok(Outcome::Blocked(instance));
            }
            bail!("另一实例已启动，未继续安装。请重试。");
        }
    };
    let (original, mode) = plan()?;
    ensure!(
        &mode == expected,
        "已安装的版本发生变化。请重新打开安装程序。"
    );
    validate_destination(dir, &original, &mode)?;
    let desktop = if mode != Mode::Fresh {
        desktop_link()?
    } else {
        desktop
    };
    stage(
        match mode {
            Mode::Repair => "正在修复程序文件",
            Mode::Upgrade { .. } => "正在升级 Perch",
            Mode::Fresh => "正在安装 Perch",
        },
        48,
    );
    // MSI may request exclusive access to its source database.
    drop(read_guard);
    let reboot = match execute(&package.0, dir, desktop, &mode) {
        Ok(value) => value,
        Err(error) if mode != Mode::Fresh => {
            // Check actual post-failure registration before displaying recovery
            // guidance. Do not claim the user's data or every file was restored.
            let intact = plan().is_ok_and(|(found, state)| {
                state == mode
                    && found.as_os_str().eq_ignore_ascii_case(dir.as_os_str())
                    && found.join("Perch.exe").is_file()
                    && found.join("Perch.installed").is_file()
            });
            return Err(error.context(if intact {
                "仍可识别原安装记录和主程序。请检查以下原因，再重新运行安装包。"
            } else {
                "无法确认原安装是否恢复。请保留资料和索引，不要卸载，先核对安装状态。"
            }));
        }
        Err(error) => return Err(error),
    };
    drop(package);
    stage("正在检查安装结果", 92);
    // Restart-pending files may still be the previous revision. Do not present
    // that as a failed installation, and never offer to launch a mixed build.
    if !reboot {
        let (installed_dir, installed_mode) = plan()?;
        ensure!(
            installed_mode == Mode::Repair
                && installed_dir
                    .as_os_str()
                    .eq_ignore_ascii_case(dir.as_os_str())
                && desktop_link()? == desktop,
            "Windows Installer 已返回，但注册信息不完整。请重新启动系统后使用本安装包修复。"
        );
        crate::payload::verify(dir, env!("PERCH_SETUP_SUMS_SHA256"))
            .context("程序文件未通过安装后核验，已阻止启动。请重新打开本安装包修复。")?;
    }
    stage("已完成", 100);
    let message = if reboot {
        "请重启 Windows 后再使用 Perch。"
    } else if mode == Mode::Repair {
        "已修复程序文件，索引和设置保持不变。"
    } else if matches!(mode, Mode::Upgrade { .. }) {
        "已保留原安装位置、索引和设置。"
    } else {
        "首次启动自动收录常用目录文件名。双击 Ctrl 搜索。"
    };
    Ok(Outcome::Done {
        text: message.into(),
        reboot,
    })
}
