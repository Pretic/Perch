//! Best-effort icon refresh for exactly two shortcuts owned by the per-user
//! installer. No creation, shell-wide refresh, folder scans or pinned-link edits.
use super::*;
use crate::appearance::Theme;
use std::{fs, os::windows::fs::MetadataExt, path::PathBuf, sync::atomic::Ordering::SeqCst};
use windows::core::GUID;

static ACTIVE: AtomicBool = AtomicBool::new(false);

// COM and redirected folders must never block the UI or the search workers.
// Rapid changes coalesce into one worker that always rechecks the last color.
pub(super) fn schedule(app: &Arc<App>) {
    if !app.installed || ACTIVE.swap(true, SeqCst) {
        return;
    }
    let app = app.clone();
    if thread::Builder::new()
        .name("PerchShortcutIcons".into())
        .spawn(move || loop {
            let theme = app.appearance.current();
            let _ = unsafe { sync(theme) };
            ACTIVE.store(false, SeqCst);
            if theme == app.appearance.current() || ACTIVE.swap(true, SeqCst) {
                break;
            }
        })
        .is_err()
    {
        ACTIVE.store(false, SeqCst);
    }
}

unsafe fn folder(id: &GUID) -> Result<PathBuf> {
    let raw = Shell::SHGetKnownFolderPath(id, Shell::KF_FLAG_DEFAULT, None)?;
    Ok(PathBuf::from(take_pwstr(raw)))
}
fn matches_path(actual: &Path, expected: &Path) -> bool {
    actual
        .as_os_str()
        .eq_ignore_ascii_case(expected.as_os_str())
}
unsafe fn sync(theme: Theme) -> Result<()> {
    let _apt = Apartment::enter()?;
    let exe = std::env::current_exe()?;
    if !exe.with_file_name("Perch.installed").is_file() {
        return Ok(());
    }
    for id in [Shell::FOLDERID_Desktop, Shell::FOLDERID_Programs] {
        if let Ok(dir) = folder(&id) {
            let _ = update(&dir.join("Perch.lnk"), &exe, theme);
        }
    }
    Ok(())
}
fn wide_path(buf: &[u16]) -> Result<PathBuf> {
    let end = buf
        .iter()
        .position(|&c| c == 0)
        .context("快捷方式路径过长")?;
    Ok(PathBuf::from(String::from_utf16(&buf[..end])?))
}
unsafe fn update(path: &Path, exe: &Path, theme: Theme) -> Result<()> {
    if !path.is_absolute() || path.to_string_lossy().starts_with(r"\\") {
        return Ok(());
    }
    let before = fs::symlink_metadata(path)?;
    if !before.is_file()
        || before.file_attributes() & 0x400 != 0
        || before.permissions().readonly()
        || before.len() > 1_048_576
    {
        return Ok(());
    }
    let lnk: Shell::IShellLinkW = CoCreateInstance(&Shell::ShellLink, None, CLSCTX_INPROC_SERVER)?;
    let persisted: IPersistFile = lnk.cast()?;
    let link_path = HSTRING::from(path.as_os_str());
    persisted.Load(&link_path, STGM_READ)?;
    let mut details = [0u16; 512];
    lnk.GetDescription(&mut details)?;
    if wide_path(&details)?.as_os_str() != "Perch · 本地文档检索" {
        return Ok(());
    }
    details.fill(0);
    lnk.GetArguments(&mut details)?;
    if details[0] != 0 {
        return Ok(());
    }
    // Resolve the local object ID only. IShellLink::Resolve could display
    // UI or search for a new target; it is intentionally not called.
    let mut text = vec![0u16; 32768];
    let pidl = lnk.GetIDList()?;
    if pidl.is_null() {
        return Ok(());
    }
    let ok = Shell::SHGetPathFromIDListEx(pidl, &mut text, Shell::GPFIDL_DEFAULT);
    CoTaskMemFree(Some(pidl.cast()));
    if !ok.as_bool() || !matches_path(&wide_path(&text)?, exe) {
        return Ok(());
    }
    let mut current = 0;
    text.fill(0);
    lnk.GetIconLocation(&mut text, &mut current)?;
    let old = wide_path(&text)?;
    let app_icon = matches_path(&old, exe);
    let desired = -(theme.resource() as i32);
    if app_icon && current == desired {
        return Ok(());
    }
    // Empty location inherits icon 0 from the verified link target. The
    // product icon in the MSI cache is only used for Add/Remove Programs.
    let stock = current == 0 && (app_icon || old.as_os_str().is_empty());
    let themed = app_icon && (-109..=-101).contains(&current);
    if (stock && theme == Theme::Mint) || !(stock || themed) {
        return Ok(());
    }
    lnk.SetIconLocation(&HSTRING::from(exe.as_os_str()), desired)?;
    let now = fs::symlink_metadata(path)?;
    if now.file_attributes() != before.file_attributes()
        || now.len() != before.len()
        || now.last_write_time() != before.last_write_time()
        || now.creation_time() != before.creation_time()
    {
        return Ok(());
    }
    persisted.Save(&link_path, true)?;
    Shell::SHChangeNotify(
        Shell::SHCNE_UPDATEITEM,
        Shell::SHCNF_PATHW,
        Some(link_path.as_ptr().cast()),
        None,
    );
    Ok(())
}
