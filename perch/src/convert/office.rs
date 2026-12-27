//! Optional conversion through installed LibreOffice or Microsoft Office. Only known local
//! installation directories, never PATH. Independent user profile per task.
//! This protects the user's open office session. It is not a document sandbox.
use super::{pdf::check, Scratch};
use anyhow::{ensure, Context, Result};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
use windows::{
    core::{HSTRING, PWSTR},
    Win32::{Foundation::*, System::Threading::*, UI::Shell},
};
pub fn locate() -> Option<PathBuf> {
    for id in [
        Shell::FOLDERID_ProgramFiles,
        Shell::FOLDERID_ProgramFilesX86,
    ] {
        let Ok(dir) = (unsafe { Shell::SHGetKnownFolderPath(&id, Shell::KF_FLAG_DEFAULT, None) })
        else {
            continue;
        };
        let path = PathBuf::from(webview2_com::take_pwstr(dir))
            .join("LibreOffice")
            .join("program")
            .join("soffice.exe");
        if path.is_file() {
            return Some(path);
        }
    }
    None
}
fn url(p: &Path) -> String {
    let mut out = "file:///".to_string();
    for b in p.to_string_lossy().replace('\\', "/").bytes() {
        if b.is_ascii_alphanumeric() || b":/-._~".contains(&b) {
            out.push(b as char)
        } else {
            out.push_str(&format!("%{b:02X}"))
        }
    }
    out
}
pub fn export(
    path: &Path,
    target: &str,
    work: &Scratch,
    stop: &AtomicBool,
    use_ms: bool,
) -> Result<PathBuf> {
    if use_ms {
        ensure!(target == "pdf", "Microsoft Office 仅提供 PDF 或图片导出");
        return microsoft(path, &super::extension(path), work, stop);
    }
    let exe = locate().context("未找到 LibreOffice，请先安装，或在原应用另存为 PDF 后导入")?;
    let ext = super::extension(path);
    let class = super::kind(&ext);
    ensure!(matches!(class, "text" | "sheet" | "slides"), "不支持此文档");
    let filter = match target {
        "pdf" => match class {
            "text" => "pdf:writer_pdf_Export",
            "sheet" => "pdf:calc_pdf_Export",
            _ => "pdf:impress_pdf_Export",
        },
        "docx" if class == "text" => "docx:Office Open XML Text",
        "odt" if class == "text" => "odt:writer8",
        "xlsx" if class == "sheet" => "xlsx:Calc Office Open XML",
        "ods" if class == "sheet" => "ods:calc8",
        "pptx" if class == "slides" => "pptx:Impress Office Open XML",
        "odp" if class == "slides" => "odp:impress8",
        _ => anyhow::bail!("该文档无法转换为所选格式"),
    };
    let profile = work.0.join("profile");
    fs::create_dir_all(profile.join("user"))?;
    fs::write(
        profile.join("user/registrymodifications.xcu"),
        r#"<?xml version="1.0" encoding="UTF-8"?>
<oor:items xmlns:oor="http://openoffice.org/2001/registry">
<item oor:path="/org.openoffice.Office.Common/Security/Scripting"><prop oor:name="MacroSecurityLevel" oor:op="fuse"><value>3</value></prop></item>
<item oor:path="/org.openoffice.Office.Common/Security/Scripting"><prop oor:name="DisableMacrosExecution" oor:op="fuse"><value>true</value></prop></item>
</oor:items>"#,
    )?;
    let input = work.0.join(format!("source.{ext}"));
    let output = work.0.join(format!("source.{target}"));
    ensure!(input != output, "目标格式与原文件相同");
    fs::copy(path, &input)?;
    check(stop)?;
    let args = [
        exe.display().to_string(),
        format!("-env:UserInstallation={}", url(&profile)),
        "--headless".into(),
        "--nologo".into(),
        "--nodefault".into(),
        "--nofirststartwizard".into(),
        "--norestore".into(),
        "--convert-to".into(),
        filter.into(),
        "--outdir".into(),
        work.0.display().to_string(),
        input.display().to_string(),
    ];
    // Every path is internal (known executable or generated directory), with
    // no trailing backslash. No user text or shell is used in the command.
    ensure!(
        args.iter()
            .all(|s| !s.contains(['"', '\0']) && !s.ends_with('\\')),
        "临时路径无效"
    );
    let mut cmd = format!("\"{}\"", args.join("\" \""))
        .encode_utf16()
        .chain(Some(0))
        .collect::<Vec<_>>();
    unsafe { run(&exe, &mut cmd, stop) }?;
    let meta = fs::symlink_metadata(&output)
        .context("LibreOffice 未生成文件，请确认文档未加密且可以正常打开")?;
    ensure!(meta.is_file() && meta.len() > 16, "未能生成完整的文档");
    let mut signature = [0u8; 4];
    std::io::Read::read_exact(&mut fs::File::open(&output)?, &mut signature)?;
    ensure!(
        if target == "pdf" {
            signature == *b"%PDF"
        } else {
            signature == *b"PK\x03\x04"
        },
        "导出文件内容无效"
    );
    Ok(output)
}
#[link(name = "kernel32")]
extern "system" {
    fn CreateJobObjectW(attrs: *const std::ffi::c_void, name: *const u16) -> HANDLE;
    fn AssignProcessToJobObject(job: HANDLE, process: HANDLE) -> i32;
    fn TerminateJobObject(job: HANDLE, code: u32) -> i32;
}
struct Guard(HANDLE, bool);
impl Drop for Guard {
    fn drop(&mut self) {
        unsafe {
            if self.1 {
                TerminateJobObject(self.0, 1);
            }
            let _ = CloseHandle(self.0);
        }
    }
}
unsafe fn run(exe: &Path, cmd: &mut [u16], stop: &AtomicBool) -> Result<()> {
    let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
    ensure!(!job.is_invalid(), "无法建立独立转换任务");
    let job = Guard(job, true);
    let mut p = PROCESS_INFORMATION::default();
    let startup = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let dir = exe.parent().context("程序目录无效")?;
    CreateProcessW(
        &HSTRING::from(exe.as_os_str()),
        Some(PWSTR(cmd.as_mut_ptr())),
        None,
        None,
        false,
        CREATE_SUSPENDED | CREATE_NO_WINDOW,
        None,
        &HSTRING::from(dir.as_os_str()),
        &startup,
        &mut p,
    )?;
    let _child = Guard(p.hProcess, false);
    let _thread = Guard(p.hThread, false);
    if AssignProcessToJobObject(job.0, p.hProcess) == 0 {
        let _ = TerminateProcess(p.hProcess, 1);
        anyhow::bail!("系统无法隔离本次转换任务")
    }
    ensure!(ResumeThread(p.hThread) != u32::MAX, "无法启动 LibreOffice");
    let until = Instant::now() + Duration::from_secs(180);
    loop {
        check(stop)?;
        ensure!(Instant::now() < until, "文档转换超过 3 分钟，已停止");
        match WaitForSingleObject(p.hProcess, 100) {
            WAIT_OBJECT_0 => break,
            WAIT_TIMEOUT => continue,
            _ => anyhow::bail!("无法获取文档转换状态"),
        }
    }
    let mut code = 0;
    GetExitCodeProcess(p.hProcess, &mut code)?;
    ensure!(code == 0, "LibreOffice 未能完成转换，请检查文件格式");
    Ok(())
}

// Probe registered applications, never start them during discovery. The
// PowerShell helper additionally verifies the server's Microsoft signature.
pub fn registered(ext: &str) -> bool {
    use windows::Win32::System::Registry::*;
    let name = match ext {
        "docx" => "Word",
        "xlsx" => "Excel",
        "pptx" => "PowerPoint",
        _ => return false,
    };
    let cls = HSTRING::from(format!("{name}.Application\\CLSID"));
    let mut h = HKEY::default();
    unsafe {
        if RegOpenKeyExW(HKEY_CLASSES_ROOT, &cls, None, KEY_READ, &mut h).is_err() {
            return false;
        }
        let _ = RegCloseKey(h);
    }
    true
}
fn microsoft(path: &Path, ext: &str, work: &Scratch, stop: &AtomicBool) -> Result<PathBuf> {
    use std::{
        io::Read,
        os::windows::process::CommandExt,
        process::{Command, Stdio},
    };
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    ensure!(
        registered(ext),
        "没有相应的 Microsoft Office 应用，请改用 LibreOffice 或先另存为 PDF"
    );
    let mut sys = [0u16; 512];
    let len = unsafe { GetSystemDirectoryW(Some(&mut sys)) } as usize;
    ensure!(len > 0 && len < sys.len(), "无法定位系统目录");
    let sys = PathBuf::from(String::from_utf16(&sys[..len])?);
    let ps = sys.join("WindowsPowerShell/v1.0/powershell.exe");
    ensure!(ps.is_file(), "未找到系统 Windows PowerShell");
    let src = work.0.join(format!("source.{ext}"));
    let pdf = work.0.join("source.pdf");
    let mut zone = path.as_os_str().to_owned();
    zone.push(":Zone.Identifier");
    if let Ok(zone_file) = fs::File::open(zone) {
        let mut data = vec![];
        zone_file.take(8192).read_to_end(&mut data)?;
        let info = String::from_utf8_lossy(&data);
        ensure!(
            info.lines()
                .any(|l| matches!(l.trim(), "ZoneId=0" | "ZoneId=1")),
            "文档带有外部来源标记，请在原应用的受保护视图中检查并导出 PDF"
        );
    }
    fs::copy(path, &src)?;
    super::ooxml::inspect(&src, ext)?;
    check(stop)?;
    let mut child = Command::new(&ps)
        .current_dir(&sys)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-STA",
            "-Command",
            include_str!("office.ps1"),
        ])
        .env("PERCH_OFFICE_DIR", &work.0)
        .env("PERCH_OFFICE_TYPE", ext)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()
        .context("系统策略不允许启动 Office 转换助手")?;
    let start = Instant::now();
    let mut cancel_at = None;
    let code = loop {
        if let Some(status) = child.try_wait()? {
            break status.code();
        }
        if check(stop).is_err() && cancel_at.is_none() {
            let _ = fs::File::create_new(work.0.join("cancel"));
            cancel_at = Some(Instant::now());
        }
        if start.elapsed() > Duration::from_secs(180)
            || cancel_at.is_some_and(|t| t.elapsed() > Duration::from_secs(12))
        {
            // Only our own helper. Never end an Office process by PID or name.
            let _ = child.kill();
            let _ = child.wait();
            check(stop)?;
            anyhow::bail!("Office 导出超时，请在原应用中检查文件")
        }
        std::thread::sleep(Duration::from_millis(100))
    };
    check(stop)?;
    match code {
        Some(0) => {}
        Some(41) => anyhow::bail!("无法验证 Microsoft Office 组件签名，请用原应用另存为 PDF"),
        Some(42) => anyhow::bail!(
            "Office 正在使用，无法创建独立会话。请在原应用导出 PDF，或关闭相关应用再试"
        ),
        Some(43) => anyhow::bail!("Office 无法只读导出此文档，请检查受保护视图、密码或系统策略"),
        _ => anyhow::bail!("Office 助手未完成转换，请检查本机 Office 和系统策略"),
    }
    let mut sig = [0u8; 5];
    fs::File::open(&pdf)?.read_exact(&mut sig)?;
    ensure!(
        &sig == b"%PDF-" && pdf.metadata()?.len() > 64,
        "Office 未生成有效 PDF"
    );
    Ok(pdf)
}
