//! Native Windows shell icons. No shell work in application discovery, typing or
//! ranking. The WebView sends visible catalog IDs, never a shell parsing name.
use super::{native, Launcher, Origin};
use anyhow::{ensure, Result};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    mem::size_of,
    path::Path,
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};
use windows::{
    core::{Owned, HSTRING},
    Win32::{
        Foundation::SIZE,
        Graphics::Gdi::*,
        UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_ICONONLY},
    },
};

const BATCH: usize = 12;
const CAP: usize = 160;
const APPS: &str = r"shell:AppsFolder\";
const SETTINGS: &str = "ms-settings:";

#[derive(Clone, PartialEq, Eq)]
struct Target(Origin, String);

impl Target {
    // Only trusted launch records, or exact local EXE rows, can reach Shell.
    // The expected path is for comparison only, never used as an input path.
    fn resolve(launcher: &Launcher, db: Option<&Connection>, row: &Value) -> Option<Self> {
        if let Some(key) = row["launchId"].as_str() {
            let snapshot = launcher.snapshot();
            let entry = snapshot.lookup(key)?;
            return Some(if entry.setting() {
                Self(Origin::Settings, SETTINGS.to_owned())
            } else {
                Self(entry.origin, entry.path.clone())
            });
        }
        let id = row["entry"].as_i64().filter(|&x| x > 0)?;
        let name: String = db?
            .query_row(
                "SELECT path FROM entries WHERE id=? AND kind!='folder' AND ext='exe'
             AND NOT EXISTS(SELECT 1 FROM cloud_names WHERE e=entries.id)",
                [id],
                |r| r.get(0),
            )
            .ok()?;
        (row["expectedPath"].as_str()? == name).then_some(Self(Origin::Path, name))
    }

    fn load(&self) -> Option<String> {
        match self.0 {
            Origin::Settings => {
                let key = "windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel";
                package(key).or_else(|| {
                    let (dir, _) = native::system_dirs()?;
                    executable(
                        Path::new(&dir)
                            .join(r"ImmersiveControlPanel\SystemSettings.exe")
                            .as_path(),
                    )
                })
            }
            Origin::Store => package(self.1.strip_prefix(APPS)?),
            Origin::System => {
                // The System32 entry can be a tiny redirector with a legacy
                // resource (notably calc.exe). Ask AppsFolder for the app first.
                let file = Path::new(&self.1);
                let alias = match file.file_name()?.to_str()?.to_ascii_lowercase().as_str() {
                    "calc.exe" => Some("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"),
                    "notepad.exe" => Some("Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"),
                    "snippingtool.exe" => Some("Microsoft.ScreenSketch_8wekyb3d8bbwe!App"),
                    "mspaint.exe" => Some("Microsoft.Paint_8wekyb3d8bbwe!App"),
                    _ => None,
                };
                alias.and_then(package).or_else(|| executable(file))
            }
            _ => executable(Path::new(&self.1)),
        }
    }
}

fn package(id: &str) -> Option<String> {
    if !native::package_id(id) {
        return None;
    }
    shell_image(&HSTRING::from(format!("{APPS}{id}")))
}

fn executable(path: &Path) -> Option<String> {
    if !path.extension()?.eq_ignore_ascii_case("exe") {
        return None;
    }
    // Reject UNC, mapped drives, ADS, redirects and recall-on-open placeholders.
    // Hold the full path until the shell is done. Never run the target.
    let locks = crate::local_models::pin(path).ok()?;
    if !locks.last()?.metadata().ok()?.is_file() {
        return None;
    }
    shell_image(&HSTRING::from(path.as_os_str()))
}

fn shell_image(name: &HSTRING) -> Option<String> {
    unsafe {
        let factory: IShellItemImageFactory = SHCreateItemFromParsingName(name, None).ok()?;
        let bitmap = Owned::new(
            factory
                .GetImage(SIZE { cx: 48, cy: 48 }, SIIGBF_ICONONLY)
                .ok()?,
        );
        let mut meta = BITMAP::default();
        if GetObjectW(
            (*bitmap).into(),
            size_of::<BITMAP>() as i32,
            Some((&mut meta as *mut BITMAP).cast()),
        ) == 0
        {
            return None;
        }
        let (w, h) = (meta.bmWidth, meta.bmHeight);
        if !(1..=64).contains(&w) || !(1..=64).contains(&h) {
            return None;
        }
        let mut info = BITMAPINFO::default();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        let dc = GetDC(None);
        if dc.is_invalid() {
            return None;
        }
        let lines = GetDIBits(
            dc,
            *bitmap,
            0,
            h as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        let _ = ReleaseDC(None, dc);
        if lines != h || !pixels.chunks_exact(4).any(|p| p[3] > 0) {
            return None;
        }
        crate::pdf_preview::encode_bgra(w as usize, h as usize, pixels, true).ok()
    }
}

// The resolver owns one short-lived STA at most, even if an icon handler is
// stalled. Never wait indefinitely on a search worker, or keep a thread idle.
#[derive(Default)]
pub(super) struct Pictures {
    cache: Arc<Mutex<VecDeque<(Target, Instant, String)>>>,
    gate: Arc<Mutex<()>>,
}

impl Launcher {
    pub(crate) fn pictures(&self, db_path: &Path, v: &Value) -> Result<Value> {
        let Some(rows) = v["items"].as_array() else {
            return Ok(json!([]));
        };
        ensure!(rows.len() <= BATCH, "一次最多读取 12 个应用图标");
        let db = rows
            .iter()
            .any(|x| x["entry"].is_i64())
            .then(|| {
                let c =
                    Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
                c.busy_timeout(Duration::from_millis(15)).ok()?;
                Some(c)
            })
            .flatten();
        let targets: Vec<_> = rows
            .iter()
            .map(|r| Target::resolve(self, db.as_ref(), r))
            .collect();
        drop(db);
        let cache = self.pictures.cache.clone();
        let mut jobs = Vec::new();
        {
            let mut saved = cache.lock().unwrap();
            saved.retain(|(_, at, _)| at.elapsed() < Duration::from_secs(600));
            for t in targets.iter().flatten() {
                if !saved.iter().any(|(key, _, _)| key == t) && !jobs.contains(t) {
                    jobs.push(t.clone());
                }
            }
        }
        if !jobs.is_empty() {
            let gate = self.pictures.gate.clone();
            let storage = cache.clone();
            let (tx, rx) = mpsc::channel::<()>();
            let _ = std::thread::Builder::new()
                .name("PerchIcons".into())
                .spawn(move || {
                    let Ok(_guard) = gate.try_lock() else { return };
                    let Ok(_sta) = native::Apartment::enter() else {
                        return;
                    };
                    let start = Instant::now();
                    for key in jobs {
                        if start.elapsed() > Duration::from_millis(450) {
                            break;
                        }
                        let data = key.load().unwrap_or_default();
                        let mut store = storage.lock().unwrap();
                        if store.len() >= CAP {
                            store.pop_front();
                        }
                        store.push_back((key, Instant::now(), data));
                    }
                    let _ = tx.send(());
                });
            let _ = rx.recv_timeout(Duration::from_millis(65));
        }
        let saved = cache.lock().unwrap();
        // null = pending (UI may retry); "" = unavailable, retain inline glyph.
        Ok(Value::Array(
            targets
                .iter()
                .map(|t| match t {
                    None => Value::String(String::new()),
                    Some(key) => saved
                        .iter()
                        .find(|(k, _, _)| k == key)
                        .map_or(Value::Null, |(_, _, s)| Value::String(s.clone())),
                })
                .collect(),
        ))
    }
}
