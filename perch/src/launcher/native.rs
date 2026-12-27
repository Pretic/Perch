//! Native discovery is local and bounded. Do not add a recursive drive scan
//! here: users opt into ordinary file indexing separately.
use super::{Catalog, Entry, Origin};
use anyhow::{ensure, Context, Result};
use std::{
    collections::HashSet,
    fs,
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf, Prefix},
    ptr::null_mut,
};
use webview2_com::take_pwstr;
use windows::{
    core::{w, Interface, Owned, GUID, HSTRING, PCWSTR, PWSTR},
    Win32::{
        Foundation::ERROR_NO_MORE_ITEMS,
        Storage::FileSystem::GetDriveTypeW,
        System::{
            Com::*,
            Registry::*,
            SystemInformation::{GetSystemDirectoryW, GetWindowsDirectoryW},
        },
        UI::{Shell::*, WindowsAndMessaging::SW_SHOWNORMAL},
    },
};

const CAP: usize = 12_000;
const REPARSE: u32 = 0x400;
const FIXED: u32 = 3; // DRIVE_FIXED
pub(super) struct Apartment;
impl Apartment {
    pub(super) fn enter() -> Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
        }
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

// Reject UNC, device paths, relative paths, parent traversal and mapped drives.
pub(crate) fn local_disk(p: &Path) -> bool {
    let mut comps = p.components();
    let Some(Component::Prefix(pre)) = comps.next() else {
        return false;
    };
    let Prefix::Disk(letter) = pre.kind() else {
        return false;
    };
    if comps.next() != Some(Component::RootDir) || !comps.all(|c| matches!(c, Component::Normal(_)))
    {
        return false;
    }
    let root = [letter as u16, 58, 92, 0];
    unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) == FIXED }
}
fn wide(buf: &[u16]) -> Option<String> {
    let end = buf.iter().position(|n| *n == 0)?;
    String::from_utf16(&buf[..end]).ok()
}
pub(super) fn system_dirs() -> Option<(String, String)> {
    let mut win = [0u16; 512];
    let mut sys = [0u16; 512];
    let (w, s) = unsafe {
        (
            GetWindowsDirectoryW(Some(&mut win)),
            GetSystemDirectoryW(Some(&mut sys)),
        )
    };
    if w == 0 || s == 0 || w as usize >= win.len() || s as usize >= sys.len() {
        return None;
    }
    Some((wide(&win)?, wide(&sys)?))
}
fn folder(id: &GUID) -> Option<PathBuf> {
    let path = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None).ok()? };
    let p = PathBuf::from(take_pwstr(path));
    local_disk(&p).then_some(p)
}
fn ext(p: &Path, expected: &str) -> bool {
    p.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(expected))
}
fn stem(p: &Path) -> Option<&str> {
    p.file_stem()?.to_str()
}
fn launchable(p: &Path) -> bool {
    ext(p, "exe")
        && local_disk(p)
        && fs::symlink_metadata(p).is_ok_and(|m| m.is_file() && m.file_attributes() & REPARSE == 0)
}
fn clean_name(name: &str) -> bool {
    !name.trim().is_empty() && !name.chars().any(char::is_control) && !name.starts_with('.')
}
fn insert(cat: &mut Catalog, p: &Path, title: Option<&str>, origin: Origin, extra: &str) {
    let (Some(stem), Some(path)) = (stem(p), p.to_str()) else {
        return;
    };
    let lower = stem.to_lowercase();
    let name = title.unwrap_or(stem);
    if !clean_name(name) || cat.list.len() >= CAP {
        return;
    }
    let (icon, aliases) = match lower.as_str() {
        "cmd" => ("cmd", "命令提示符"),
        "powershell" | "pwsh" => ("powershell", "PowerShell"),
        "wt" | "windowsterminal" => ("terminal", "终端|Windows Terminal|terminal|wt|wt.exe"),
        "winword" => ("word", "Word|word.exe|微软 Word|文档编辑"),
        "excel" => ("excel", "Excel|电子表格"),
        "powerpnt" => ("ppt", "PowerPoint|PPT|ppt.exe|演示文稿"),
        "chrome" => ("browser", "Chrome|谷歌浏览器|浏览器"),
        "msedge" => ("browser", "Edge|微软浏览器|浏览器"),
        "firefox" => ("browser", "火狐|Firefox|浏览器"),
        "code" => ("app", "Visual Studio Code|VSCode"),
        "wechat" | "weixin" => ("app", "微信|wechat|weixin"),
        "feishu" | "lark" => ("app", "飞书|feishu"),
        "dingtalk" => ("app", "钉钉|dingtalk"),
        _ => ("app", ""),
    };
    let mut item = Entry::new(name, path, origin, icon, 0);
    item.alias(extra);
    for alias in aliases.split('|') {
        item.alias(alias)
    }
    cat.add(item)
}

// Never resolve a shortcut, invoke its command line, or accept script
// arguments from a search. Read only its stored path. Zero-argument shortcuts
// become the same direct executable entry as App Paths and PATH.
fn add_link(cat: &mut Catalog, p: &Path) -> Option<()> {
    let link: IShellLinkW =
        unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()? };
    let pf: IPersistFile = link.cast().ok()?;
    let mut args = [0u16; 1024];
    let mut file = [0u16; 1024];
    unsafe {
        pf.Load(&HSTRING::from(p.as_os_str()), STGM_READ).ok()?;
        link.GetArguments(&mut args).ok()?;
        if args[0] != 0 {
            return None;
        }
        link.GetPath(&mut file, null_mut(), SLGP_RAWPATH.0 as u32)
            .ok()?;
    }
    let path = wide(&file)?;
    let path = Path::new(&path);
    if launchable(path) {
        insert(cat, path, Some(stem(p)?), Origin::Menu, "")
    }
    Some(())
}
fn menus(cat: &mut Catalog) {
    for folder_id in [FOLDERID_Programs, FOLDERID_CommonPrograms] {
        let Some(root) = folder(&folder_id) else {
            continue;
        };
        let is_local = |e: &walkdir::DirEntry| {
            e.metadata()
                .is_ok_and(|m| m.file_attributes() & REPARSE == 0)
        };
        for e in walkdir::WalkDir::new(root)
            .follow_root_links(false)
            .follow_links(false)
            .max_depth(8)
            .into_iter()
            .filter_entry(is_local)
            .take(6000)
            .flatten()
        {
            if !e.file_type().is_file() {
                continue;
            }
            let p = e.path();
            if ext(p, "lnk") && e.metadata().is_ok_and(|m| m.len() <= 1024 * 1024) {
                let _ = add_link(cat, p);
            } else if ext(p, "exe") {
                insert(cat, p, None, Origin::Menu, "")
            }
        }
    }
}

fn registry(cat: &mut Catalog) {
    for (root, view) in [
        (HKEY_CURRENT_USER, KEY_WOW64_64KEY),
        (HKEY_CURRENT_USER, KEY_WOW64_32KEY),
        (HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY),
        (HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY),
    ] {
        let mut handle = HKEY::default();
        let rc = unsafe {
            RegOpenKeyExW(
                root,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\App Paths"),
                None,
                KEY_READ | view,
                &mut handle,
            )
        };
        if rc.is_err() {
            continue;
        }
        let handle = unsafe { Owned::new(handle) };
        for i in 0..2048 {
            let mut key = [0u16; 260];
            let mut size = key.len() as u32;
            let rc = unsafe {
                RegEnumKeyExW(
                    *handle,
                    i,
                    Some(PWSTR(key.as_mut_ptr())),
                    &mut size,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if rc == ERROR_NO_MORE_ITEMS {
                break;
            }
            if rc.is_err() {
                continue;
            }
            let Some(alias) = wide(&key) else { continue };
            if !ext(Path::new(&alias), "exe") {
                continue;
            }
            let mut buf = [0u16; 2048];
            let mut bytes = std::mem::size_of_val(&buf) as u32;
            let rc = unsafe {
                RegGetValueW(
                    *handle,
                    PCWSTR(key.as_ptr()),
                    None,
                    RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
                    None,
                    Some(buf.as_mut_ptr().cast()),
                    Some(&mut bytes),
                )
            };
            if rc.is_err() {
                continue;
            }
            let Some(value) = wide(&buf) else { continue };
            let file = Path::new(value.trim().trim_matches('"'));
            if launchable(file) {
                insert(cat, file, None, Origin::Desktop, &alias)
            }
        }
    }
}

const APPS: &str = r"shell:AppsFolder\";
pub(super) fn package_id(value: &str) -> bool {
    value.len() <= 256
        && value
            .split_once('!')
            .is_some_and(|(pkg, app)| pkg.contains('_') && !app.is_empty() && !app.contains('!'))
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_!".contains(&b))
}
fn packaged(cat: &mut Catalog) -> Result<()> {
    let folder: IShellItem =
        unsafe { SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)? };
    let iter: IEnumShellItems = unsafe { folder.BindToHandler(None, &BHID_EnumItems)? };
    let present: HashSet<_> = cat.list.iter().map(|e| e.keys[0].clone()).collect();
    for _ in 0..4096 {
        let mut items = [None];
        unsafe {
            iter.Next(&mut items, None)?;
        }
        let Some(item) = items[0].take() else { break };
        let Ok(raw) = (unsafe { item.GetDisplayName(SIGDN_PARENTRELATIVEPARSING) }) else {
            continue;
        };
        let raw = take_pwstr(raw);
        let id = raw.rsplit('\\').next().unwrap_or_default();
        if !package_id(id) {
            continue;
        }
        let Ok(title) = (unsafe { item.GetDisplayName(SIGDN_NORMALDISPLAY) }) else {
            continue;
        };
        let title = take_pwstr(title);
        let lower = id.to_ascii_lowercase();
        if !clean_name(&title)
            || present.contains(&title.to_lowercase())
            || lower.starts_with("windows.immersivecontrolpanel_")
        {
            continue;
        }
        let mut entry = Entry::new(&title, &format!("{APPS}{id}"), Origin::Store, "app", 0);
        if lower.starts_with("microsoft.windowsterminal_") {
            entry.icon = "terminal";
            for s in ["Windows Terminal", "终端", "wt", "wt.exe", "terminal"] {
                entry.alias(s)
            }
        }
        if let Some(key) = id.split('_').next().and_then(|p| p.rsplit('.').next()) {
            entry.alias(key)
        }
        cat.add(entry);
    }
    Ok(())
}

fn path_entries(cat: &mut Catalog) {
    let Some(paths) = std::env::var_os("PATH") else {
        return;
    };
    let mut visited = HashSet::new();
    let aliases = folder(&FOLDERID_LocalAppData).map(|p| p.join(r"Microsoft\WindowsApps"));
    let mut scanned = 0;
    for dir in std::env::split_paths(&paths).take(256) {
        if !local_disk(&dir) || !visited.insert(dir.to_string_lossy().to_lowercase()) {
            continue;
        }
        if !fs::symlink_metadata(&dir)
            .is_ok_and(|m| m.is_dir() && m.file_attributes() & REPARSE == 0)
        {
            continue;
        }
        let Ok(children) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in children.flatten() {
            scanned += 1;
            if scanned > 60_000 || cat.list.len() >= CAP {
                return;
            }
            let path = entry.path();
            if !ext(&path, "exe") {
                continue;
            }
            let linked_alias = aliases
                .as_ref()
                .is_some_and(|a| a.as_os_str().eq_ignore_ascii_case(dir.as_os_str()));
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() || meta.file_attributes() & REPARSE != 0 && !linked_alias {
                continue;
            }
            if linked_alias {
                let file = entry.file_name().to_string_lossy().to_lowercase();
                if cat
                    .list
                    .iter()
                    .any(|item| item.origin == Origin::Store && item.keys.contains(&file))
                {
                    continue;
                }
            }
            insert(cat, &path, None, Origin::Path, "");
        }
    }
}
pub(super) fn discover(mut cat: Catalog) -> Catalog {
    let apt = Apartment::enter().ok();
    if apt.is_some() {
        menus(&mut cat)
    }
    registry(&mut cat);
    if apt.is_some() {
        let _ = packaged(&mut cat);
    }
    path_entries(&mut cat);
    cat
}

pub(super) fn open(entry: &Entry, reveal: bool) -> Result<()> {
    match entry.origin {
        Origin::Store => {
            let id = entry
                .path
                .strip_prefix(APPS)
                .filter(|id| package_id(id))
                .context("应用标识已过期。")?;
            let _apt = Apartment::enter()?;
            unsafe {
                let launcher: IApplicationActivationManager =
                    CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)?;
                launcher
                    .ActivateApplication(&HSTRING::from(id), PCWSTR::null(), AO_NONE)
                    .context("Windows 无法打开此应用，请检查应用是否可用。")?;
            }
            Ok(())
        }
        Origin::Settings => {
            let _apt = Apartment::enter()?;
            let rc = unsafe {
                ShellExecuteW(
                    None,
                    w!("open"),
                    &HSTRING::from(&entry.path),
                    None,
                    None,
                    SW_SHOWNORMAL,
                )
            };
            ensure!(rc.0 as isize > 32, "当前系统无法打开此设置页。");
            Ok(())
        }
        _ => {
            let path = Path::new(&entry.path);
            let app_alias = entry.origin == Origin::Path
                && folder(&FOLDERID_LocalAppData).is_some_and(|d| {
                    path.parent().is_some_and(|p| {
                        p.as_os_str()
                            .eq_ignore_ascii_case(d.join(r"Microsoft\WindowsApps").as_os_str())
                    })
                });
            ensure!(
                launchable(path) || app_alias && ext(path, "exe") && local_disk(path),
                "应用已移动或不可访问，请刷新后重试。"
            );
            crate::shell::open_path(path, reveal)
        }
    }
}
