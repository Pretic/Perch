//! Read Windows' local Recent shortcuts in a disposable STA. No Resolve,
//! ShellExecute, Jump List parsing, data access to the target or icon lookup.
use super::*;
use rusqlite::OpenFlags;
use std::{os::windows::fs::MetadataExt, ptr::null_mut};
use webview2_com::take_pwstr;
use windows::{
    core::{w, HSTRING, Interface, PCWSTR},
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND},
        System::{Com::*, Registry::*},
        UI::Shell::{FOLDERID_Recent, IShellLinkW, KF_FLAG_DONT_VERIFY,
            SHGetKnownFolderPath, ShellLink, SLGP_RAWPATH},
    },
};

fn permitted(hive: HKEY, path: PCWSTR, name: PCWSTR, required: u32) -> bool {
    let mut value = 0u32;
    let mut bytes = 4u32;
    let result = unsafe {
        RegGetValueW(hive, path, name, RRF_RT_REG_DWORD, None,
            Some((&mut value as *mut u32).cast()), Some(&mut bytes))
    };
    // Unconfigured values inherit Windows defaults. Fail closed on denied or
    // mis-typed values, so policy failures cannot expose another source.
    result == ERROR_FILE_NOT_FOUND || result == ERROR_PATH_NOT_FOUND
        || (result.is_ok() && bytes == 4 && value == required)
}

pub(super) fn enabled() -> bool {
    let policy = w!(r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer");
    let advanced = w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced");
    permitted(HKEY_CURRENT_USER, advanced, w!("Start_TrackDocs"), 1)
        && [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE].into_iter().all(|hive| {
            permitted(hive, policy, w!("NoRecentDocsHistory"), 0)
                && permitted(hive, policy, w!("NoRecentDocsMenu"), 0)
        })
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) { unsafe { CoUninitialize() } }
}

// Check every prefix before walking deeper, rejecting redirections, unmapped
// network paths, NT device paths and files Windows might hydrate on access.
fn plain_local(p: &Path, folder: bool) -> bool {
    const BLOCKED: u32 = 0x400 | 0x1000 | 0x40000 | 0x400000; // reparse / offline / recall
    if !launcher::local_disk(p) || p.to_str().is_none_or(|s| {
        s.get(2..).is_none_or(|tail| tail.contains([':', '*', '?', '\0']))
    }) {
        return false;
    }
    let parents: Vec<_> = p.ancestors().collect();
    for ancestor in parents.into_iter().rev() {
        let Ok(m) = fs::symlink_metadata(ancestor) else { return false };
        if m.file_attributes() & BLOCKED != 0 { return false; }
        if ancestor == p && !folder {
            if !m.is_file() { return false; }
        } else if !m.is_dir() {
            return false;
        }
    }
    true
}

fn target(link_path: &Path) -> Option<PathBuf> {
    let link: IShellLinkW =
        unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()? };
    let file: IPersistFile = link.cast().ok()?;
    let mut args = [0u16; 1024];
    let mut path = [0u16; 1024];
    unsafe {
        file.Load(&HSTRING::from(link_path.as_os_str()), STGM_READ).ok()?;
        link.GetArguments(&mut args).ok()?;
        if args[0] != 0 { return None; }
        link.GetPath(&mut path, null_mut(), SLGP_RAWPATH.0 as u32).ok()?;
    }
    let end = path.iter().position(|c| *c == 0)?;
    if end == 0 || end >= 259 { return None; }
    let s = String::from_utf16(&path[..end]).ok()?;
    // No expansion of environment variables, relative paths or network drives.
    let path = PathBuf::from(s);
    launcher::local_disk(&path).then_some(path)
}

pub(super) fn snapshot(database: &Path, cancelled: impl Fn() -> bool) -> Result<Vec<Observation>> {
    if cancelled() || !enabled() { return Ok(Vec::new()); }
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()? };
    let _apartment = Apartment;
    let dir = unsafe { SHGetKnownFolderPath(&FOLDERID_Recent, KF_FLAG_DONT_VERIFY, None)? };
    let dir = PathBuf::from(take_pwstr(dir));
    if !plain_local(&dir, true) { return Ok(Vec::new()); }

    let mut links = Vec::new();
    let stamp = now();
    // The shell normally maintains a short list. Bound both enumeration and
    // COM loads even if someone uses the Recent folder for ordinary storage.
    for item in fs::read_dir(&dir)?.take(1024).flatten() {
        if cancelled() { return Ok(Vec::new()); }
        let p = item.path();
        if !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) { continue; }
        let Ok(m) = item.metadata() else { continue };
        if !m.is_file() || m.len() > 256 * 1024
            || m.file_attributes() & (0x400 | 0x1000 | 0x40000 | 0x400000) != 0 {
            continue;
        }
        let Ok(time) = m.modified() else { continue };
        let Ok(elapsed) = time.duration_since(UNIX_EPOCH) else { continue };
        let Ok(ns) = i64::try_from(elapsed.as_nanos()) else { continue };
        if ns > 0 && ns <= stamp { links.push((ns, p)); }
    }
    links.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    if links.is_empty() || cancelled() { return Ok(Vec::new()); }
    let db = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_millis(30))?;
    let mut get = db.prepare(
        "SELECT id,kind,ext FROM entries WHERE path=?
         AND NOT EXISTS(SELECT 1 FROM cloud_names WHERE e=entries.id)",
    )?;
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    for (stamp, link) in links.into_iter().take(96) {
        if cancelled() { return Ok(Vec::new()); }
        let Some(p) = target(&link) else { continue };
        let Some(path) = p.to_str() else { continue };
        // Match only paths from the live index (its existing UNIQUE index).
        // Never fall back to a scan or an unindexed shell target on a miss.
        let Some((id, kind, ext)) = get.query_row([path], |r| Ok((
            r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?
        ))).optional()? else { continue };
        let folder = kind == "folder";
        if !folder && (!matches!(kind.as_str(),
                "word" | "excel" | "ppt" | "pdf" | "ofd" | "text" | "image" | "archive")
            && !matches!(ext.as_str(),
                "mp3" | "mp4" | "wav" | "mkv" | "avi" | "mov" | "flac" | "odt" | "ods" | "odp")) {
            continue;
        }
        if !seen.insert(id) || !plain_local(&p, folder) { continue; }
        rows.push(Observation { id, token: launcher::identity(path).0, stamp });
        if rows.len() == 32 { break; }
    }
    Ok(if enabled() { rows } else { Vec::new() })
}
