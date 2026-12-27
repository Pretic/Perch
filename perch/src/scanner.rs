use super::*;
use notify::{EventKind, RecursiveMode, Watcher};
#[cfg(not(windows))]
use walkdir::WalkDir;
mod cloud;
mod gaps;
mod hints;
pub(super) use hints::Hints;
#[cfg(any(windows, test))]
mod deferred;
pub(super) use cloud::local_stat;
use cloud::Access;

#[cfg(windows)]
pub(super) fn readable_directory(p: &Path, m: &fs::Metadata) -> bool {
    m.is_dir() && matches!(cloud::access(p, m), Ok(Access::Local))
}

// Preserve the stricter operation policy for renames, transfers and execution.
// Only the scanner understands read-only name discovery of placeholders.
fn catalog_access(p: &Path, m: &fs::Metadata) -> Result<Access> {
    #[cfg(windows)] {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & (2 | 4) != 0 {
            return Ok(Access::Exclude);
        }
    }
    cloud::access(p, m)
}

pub fn roots(db: &Connection) -> Result<Vec<(String, i64)>> {
    let mut st = db.prepare("SELECT path,sem FROM roots")?;
    let r = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(r)
}
pub(crate) use perch_platform::on_battery;
pub(super) struct Rules {
    settings: Settings,
    custom: HashSet<String>,
    system: Vec<PathBuf>,
}
impl Rules {
    pub(super) fn new(app: &App) -> Self {
        let settings = app.settings.lock().unwrap().clone();
        Self::build(settings, &app.path, app.installed)
    }
    pub(super) fn build(settings: Settings, database: &Path, _installed: bool) -> Self {
        let custom = settings
            .excluded
            .split([',', '，', ';', '；', '\n'])
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        let mut system = vec![database.parent().unwrap().to_path_buf()];
        #[cfg(windows)]
        if database.parent().and_then(Path::file_name).is_some_and(|s| s == "Perch-Index") {
            if let Ok(base) = crate::data_dir::root(_installed) {
                system.push(base.join("Data"));
            }
        }
        #[cfg(windows)]
        if let Ok(base) = crate::data_dir::root(_installed) {
            system.push(base.join(crate::notes::DIR));
        }
        if let Ok(profile) = crate::data_dir::webview() {
            system.push(profile);
        }
        if let Ok(exe) = std::env::current_exe() {
            system.push(exe.parent().unwrap().join("runtime"));
        }
        #[cfg(windows)]
        for path in &mut system {
            *path = perch_platform::path_key(path);
        }
        Self {
            settings,
            custom,
            system,
        }
    }
    pub(super) fn ignore_dir(&self, name: &str) -> bool {
        if name.starts_with('.') || name.starts_with("~$") || name.eq_ignore_ascii_case("Perch-Monitor-Data") {
            return true;
        }
        let s = name.to_lowercase();
        self.custom.contains(&s)
            || matches!(
                s.as_str(),
                ".git"
                    | ".svn"
                    | ".venv"
                    | "__pycache__"
                    | "node_modules"
                    | "system volume information"
                    | "$recycle.bin"
                    | "indexeddb"
                    | "local storage"
                    | "session storage"
                    | "service worker"
                    | "code cache"
                    | "gpucache"
                    | "crashpad"
                    | "webview2"
                    | "cache_storage"
                    | "cache_data"
                    | ".cache"
                    | "msedgewebview2"
            )
            || (self.settings.skip_build
                && (matches!(
                    s.as_str(),
                    "target"
                        | "build"
                        | "dist"
                        | "obj"
                        | ".vs"
                        | ".idea"
                        | ".next"
                        | "coverage"
                        | "profile"
                        | "profiles"
                        | "user data"
                        | "browser-profile"
                        | "playwright-report"
                        | "test-results"
                        | "simulation-inputs"
                        | "release-verification"
                        | "venv"
                ) || s.starts_with("release-verification-")
                    || s.starts_with("release-check-")))
    }
    /// The name catalogue also includes non-documents and archived builds.
    fn document(&self, p: &Path, ext: &str) -> bool {
        (parser::supported(ext) || ocr::supported(ext))
            && !(self.settings.skip_build
                && p.parent()
                    .is_some_and(|dir| dir.iter().any(|part| part == "历史构建")))
    }
    fn custom_ancestor(&self, dir: &Path) -> bool {
        !self.custom.is_empty()
            && dir
                .iter()
                .any(|s| self.custom.contains(&s.to_string_lossy().to_lowercase()))
    }
    // Apply a tighter policy in the settings transaction, even on a disconnected
    // volume, on battery or when the user has explicitly paused the scanner.
    // Use a disk-backed temp table instead of keeping the catalog in RAM.
    pub(super) fn purge(&self, db: &Connection) -> Result<()> {
        db.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS excluded_paths(path TEXT PRIMARY KEY) WITHOUT ROWID;
            DELETE FROM excluded_paths;",
        )?;
        {
            let mut add = db.prepare("INSERT OR IGNORE INTO excluded_paths VALUES(?)")?;
            let mut rows = db.prepare("SELECT root,path,kind='folder' FROM entries UNION ALL
                SELECT root,path,0 FROM docs WHERE NOT EXISTS(SELECT 1 FROM entries e WHERE e.path=docs.path)")?;
            let mut paths = rows.query([])?;
            let mut last = String::new();
            let mut ancestor_blocked = false;
            while let Some(row) = paths.next()? {
                let root = Path::new(row.get_ref(0)?.as_str()?);
                let raw = row.get_ref(1)?.as_str()?;
                let p = Path::new(raw);
                let dir = if row.get::<_, bool>(2)? {
                    p
                } else {
                    p.parent().unwrap_or(p)
                };
                let key = dir.to_str().unwrap_or("");
                if key != last {
                    ancestor_blocked = self.custom_ancestor(dir) || self.blocked_path(dir);
                    last.clear();
                    last.push_str(key);
                }
                if ancestor_blocked
                    || dir.strip_prefix(root).is_ok_and(|tail| {
                        tail.iter().any(|s| self.ignore_dir(&s.to_string_lossy()))
                    })
                {
                    add.execute([raw])?;
                }
            }
        }
        db.execute_batch(
            "DELETE FROM docs WHERE path IN excluded_paths;
            DELETE FROM entries WHERE path IN excluded_paths;
            DROP TABLE excluded_paths;",
        )?;
        if !self.custom.is_empty() {
            let mut recent: Vec<(String, String)> = store::pref(db, "folderRecent")?;
            recent.retain(|(_, p)| !self.custom_ancestor(Path::new(p)));
            store::set(db, "folderRecent", &recent)?;
        }
        Ok(())
    }
    pub(super) fn blocked_path(&self, p: &Path) -> bool {
        // Resolve the same casing policy as root ownership, once per directory.
        #[cfg(windows)]
        let folded = perch_platform::path_key(p);
        #[cfg(windows)]
        let p = folded.as_path();
        self.system.iter().any(|d| p.starts_with(d))
            || p.iter().any(|s| s.eq_ignore_ascii_case("Perch-Monitor-Data"))
            || (self.settings.skip_system && bootstrap::system_path(p))
    }
    pub(super) fn accept(&self, root: &Path, p: &Path) -> bool {
        let Ok(rel) = p.strip_prefix(root) else {
            return false;
        };
        if self.blocked_path(p) || self.custom_ancestor(root) {
            return false;
        }
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        !name.starts_with("~$")
            && !name.starts_with(".")
            && !rel.parent().is_some_and(|dir| {
                dir.iter()
                    .any(|part| self.ignore_dir(&part.to_string_lossy()))
            })
    }
}
pub(super) use perch_platform::hidden;
fn show(a: &App, phase: &str, path: &str, done: usize, total: usize) {
    let mut s = a.status.lock().unwrap();
    s.phase = phase.into();
    s.current = path.into();
    s.done = done;
    s.total = total;
}

// A path can have a body from 2.0 without a name entry, or a newer name
// stamp after an interrupted extraction. Keep the two comparisons separate.
#[derive(Default)]
struct Previous {
    name: Option<Stamp>,
    text: Option<(i64, i64, bool)>,
    forced: bool,
    reparse: bool,
}

// For a volume-sized names-only scan, retain each directory prefix once
// and only the metadata we actually compare. The full path remains the key,
// with no truncated hashes, no disk scratch table and no per-file SQL reads.
// Availability can change without touching the size or modified time.
type Stamp = (i64, i64, bool, bool);
type Directories<T = Stamp> = HashMap<Box<str>, HashMap<Box<str>, T>>;

fn remaining<T>(folders: Directories<T>) -> impl Iterator<Item = String> {
    folders.into_iter().flat_map(|(dir, children)| {
        children.into_keys().map(move |name| format!("{dir}{name}"))
    })
}

fn parts(raw: &str) -> (&str, &str) {
    raw.split_at(raw.rfind(std::path::MAIN_SEPARATOR).map_or(0, |i| i + 1))
}
fn large_names(db: &Connection, root: &str, cancel: &dyn Fn() -> bool) -> Result<Directories> {
    let mut folders = Directories::new();
    let mut q = db.prepare_cached("SELECT path,mt,sz,kind='folder',id IN cloud_names FROM entries WHERE root=?")?;
    let mut rows = q.query([root])?;
    while let Some(row) = rows.next()? {
        if cancel() {
            break;
        }
        let (folder, name) = parts(row.get_ref(0)?.as_str()?);
        let group = match folders.get_mut(folder) {
            Some(group) => group,
            None => folders.entry(folder.into()).or_default(),
        };
        group.insert(name.into(), (row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?));
    }
    Ok(folders)
}

fn previous(
    db: &Connection,
    root: &str,
    scope: &Path,
    active: bool,
    cancel: &dyn Fn() -> bool,
) -> Result<Directories<Previous>> {
    // Full-text roots can contain millions of non-document files. Keep one
    // copy of each directory and reuse the very same leaf for both stamps.
    let mut old = Directories::<Previous>::new();
    let all = scope == Path::new(root);
    let path = scope.to_string_lossy();
    // Binary range on the path's unique index. No LIKE wildcard interpretation
    // for filenames with % or _, and "work" does not select "work-old".
    let slash = std::path::MAIN_SEPARATOR;
    let lower = format!("{path}{slash}");
    let upper = format!("{path}{}", (slash as u8 + 1) as char);
    for text in [false, true] {
        if text && !active {
            continue;
        }
        let select = if text {
            "SELECT path,mt,sz,coalesce(err,''),
             COALESCE((SELECT CASE WHEN f.retry_after=-1 THEN 2 ELSE 1 END
                FROM office_cdata_refresh f WHERE f.d=docs.id AND f.retry_after<=unixepoch()),0)
             FROM docs"
        } else {
            "SELECT path,mt,sz,kind='folder',id IN cloud_names FROM entries"
        };
        let sql = if all {
            format!("{select} WHERE root=?")
        } else {
            // For an incremental scope, a root can hold millions of rows.
            // Use two disjoint unique-path seeks, never a root-wide scan per
            // USN event. Unary + keeps SQLite from choosing the root index.
            format!("{select} WHERE +root=?1 AND path=?2 UNION ALL {select} WHERE +root=?1 AND path>=?3 AND path<?4")
        };
        let mut st = db.prepare_cached(&sql)?;
        let mut rows = if all {
            st.query([root])?
        } else {
            st.query(params![root, path, lower, upper])?
        };
        while let Some(row) = rows.next()? {
            if cancel() {
                return Ok(old);
            }
            let (folder, name) = parts(row.get_ref(0)?.as_str()?);
            let group = match old.get_mut(folder) {
                Some(group) => group,
                None => old.entry(folder.into()).or_default(),
            };
            let entry = match group.get_mut(name) {
                Some(stamp) => stamp,
                None => group.entry(name.into()).or_default(),
            };
            let mt = row.get(1)?;
            let sz = row.get(2)?;
            if text {
                let err = row.get_ref(3)?.as_str()?;
                let due = row.get::<_, i64>(4)?;
                entry.forced = due == 2;
                entry.reparse = due == 1;
                let retry = due != 0
                    || err.starts_with("读取失败")
                    || err.contains("超过")
                    || err.contains("300 万")
                    || err.contains("300万");
                entry.text = Some((mt, sz, retry));
            } else {
                entry.name = Some((mt, sz, row.get(3)?, row.get(4)?));
            }
        }
    }
    Ok(old)
}

struct Change {
    path: String,
    ext: String,
    mt: i64,
    sz: i64,
    folder: bool,
    cloud_change: Option<bool>,
}
fn save_names(
    db: &mut Connection,
    root: &str,
    changes: &mut Vec<Change>,
    cancel: &dyn Fn() -> bool,
) -> Result<()> {
    if changes.is_empty() || cancel() {
        return Ok(());
    }
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if cancel()
        || !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM roots WHERE path=?)",
            [root],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Ok(());
    }
    {
        // Avoid REPLACE: references from the palette and open counts survive edits.
        let mut st = tx.prepare_cached(
            "INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
          VALUES(?,?,?,?,?,?,?,?,?) ON CONFLICT(path) DO UPDATE SET
          root=excluded.root,mt=excluded.mt,sz=excluded.sz,ext=excluded.ext,kind=excluded.kind",
        )?;
        let minimal=names::compact_names(&tx)?;
        for c in changes.drain(..) {
            let name = Path::new(&c.path)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            let kind = if c.folder {
                "folder"
            } else {
                store::kind(&c.ext)
            };
            let (py, initials) = if minimal && !name.is_ascii(){
                ("~".into(),String::new())
            }else { names::reading(&name) };
            st.execute(params![
                root, c.path, name, c.ext, kind, c.mt, c.sz, py, initials
            ])?;
            if let Some(online) = c.cloud_change {
                let sql = if online {
                    "INSERT OR IGNORE INTO cloud_names SELECT id FROM entries WHERE path=?"
                } else {
                    "DELETE FROM cloud_names WHERE e=(SELECT id FROM entries WHERE path=?)"
                };
                tx.prepare_cached(sql)?.execute([c.path])?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

// Surface the top level of each common folder before a deep subtree in
// Documents can delay Downloads. Only the first batch per folder is read here.
// The normal pass verifies timestamps, fills in the rest and removes old rows.
fn starter_names(a: &App, db: &mut Connection, starters: &[String], rules: &Rules) -> Result<()> {
    let ver = a.version.load(SeqCst);
    let cancel = || a.blocked() || a.version.load(SeqCst) != ver;
    for root in starters {
        if cancel() {
            break;
        }
        let r = Path::new(root);
        if rules.blocked_path(r) || rules.custom_ancestor(r) || !bootstrap::valid_root(r) {
            continue;
        }
        let Ok(level) = fs::read_dir(r) else { continue };
        let mut changes = Vec::with_capacity(256);
        for entry in level.take(256).flatten() {
            if cancel() {
                return Ok(());
            }
            let path = entry.path();
            if !rules.accept(r, &path) {
                continue;
            }
            let Ok(md) = entry.metadata() else { continue };
            if !matches!(catalog_access(&path, &md), Ok(Access::Local)) || (!md.is_dir() && !md.is_file()) {
                continue;
            }
            let folder = md.is_dir();
            if folder && rules.ignore_dir(&entry.file_name().to_string_lossy()) {
                continue;
            }
            let Some(mt) = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            else {
                continue;
            };
            let Some(raw) = path.to_str() else {
                continue;
            };
            changes.push(Change {
                path: raw.to_owned(),
                ext: if folder {
                    String::new()
                } else {
                    store::ext(&path)
                },
                mt: mt.as_nanos() as i64,
                sz: if folder { 0 } else { md.len() as i64 },
                folder,
                cloud_change: None,
            });
        }
        save_names(db, root, &mut changes, &cancel)?;
    }
    Ok(())
}

struct Document {
    root: Arc<str>,
    path: String,
    mt: i64,
    sz: i64,
    reread: bool,
    reparse: bool,
}

#[derive(Default)]
struct Queue {
    forms: templates::Pool,
    docs: Vec<Document>,
    done: usize,
    version: usize,
    write_failures: u32,
    isolate: usize,
}

impl Queue {
    fn retire(&mut self, a: &App, count: usize) {
        self.isolate = self.isolate.saturating_sub(count);
        let mut state = a.status.lock().unwrap();
        for doc in self.docs.drain(self.docs.len().saturating_sub(count)..) {
            if let Some(left) = state.pending_text.get_mut(&doc.root) {
                *left = left.saturating_sub(1);
            }
        }
    }
}

// File events can survive neither a restart nor an interrupted body queue.
// Record equal-stamp changes before advancing the journal cursor. Reuse the
// sparse document-ID refresh queue with -1 reserved for verified events.
// Zero and positive timestamps retain the Office migration semantics.
fn remember_rechecks(db: &mut Connection, docs: &[Document], cancel: &dyn Fn() -> bool) -> Result<()> {
    for chunk in docs.chunks(256) {
        if cancel() { return Ok(()); }
        if !chunk.iter().any(|d| d.reread) { continue; }
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        {
            let mut st = tx.prepare_cached(
                "INSERT INTO office_cdata_refresh(d,retry_after)
                 SELECT id,-1 FROM docs WHERE +root=? AND path=? AND mt=? AND sz=?
                 ON CONFLICT(d) DO UPDATE SET retry_after=-1
                 WHERE retry_after IS NULL OR retry_after>unixepoch()")?;
            for d in chunk.iter().filter(|d| d.reread) {
                st.execute(params![&*d.root, d.path, d.mt, d.sz])?;
            }
        }
        tx.commit()?;
    }
    Ok(())
}

// Called in the publication transaction. Failed real changes must never be
// mistaken for failed Office migrations and retain a stale searchable body.
fn consume_recheck(db: &Connection, d: &Document) -> Result<()> {
    if d.reread {
        db.prepare_cached(
            "DELETE FROM office_cdata_refresh WHERE retry_after=-1 AND d=(
             SELECT id FROM docs WHERE +root=? AND path=? AND mt=? AND sz=?)")?
            .execute(params![&*d.root, d.path, d.mt, d.sz])?;
    }
    Ok(())
}

fn scopes_for<'a>(root: &Path, paths: &'a HashSet<PathBuf>, rules: &Rules) -> Vec<&'a Path> {
    paths.iter().filter(|p| {
        p.to_str().is_some() && rules.accept(root, p)
            && !p.ancestors().skip(1).any(|q| q.starts_with(root)
                && paths.contains(q) && rules.accept(root, q))
    }).map(PathBuf::as_path).collect()
}

fn combined_scopes(root: &Path, plan: &mut ntfs::Plan, direct: &HashSet<PathBuf>, rules: &Rules)
    -> Option<Vec<PathBuf>>
{
    let paths = plan.paths.as_mut()?;
    // Watcher events, explicit refreshes and a partial USN interval are
    // independent sources. A frozen journal cannot override a newer event.
    paths.extend(direct.iter().filter(|p| p.starts_with(root)).cloned());
    Some(scopes_for(root, paths, rules).into_iter().map(Path::to_owned).collect())
}

fn scan(
    a: &App,
    db: &mut Connection,
    roots: &[(String, i64)],
    all: bool,
    direct: &HashSet<PathBuf>,
    spill: &Hints,
    rules: &Rules,
    queue: &mut Queue,
    ver: usize,
    inspect: impl Fn(&Path, &fs::Metadata) -> Result<Access>,
) -> Result<()> {
    let cancel = || a.blocked() || a.version.load(SeqCst) != ver;

    let dirty = (!all).then_some(direct);
    if let Some(paths) = dirty {
        // Discard stale work for renamed/removed files, including entire subtrees.
        let mut pending = a.status.lock().unwrap().pending_text.clone();
        queue.docs.retain(|d| {
            if !Path::new(&d.path).ancestors().any(|p| paths.contains(p)) {
                return true;
            }
            if let Some(left) = pending.get_mut(&d.root) {
                *left = left.saturating_sub(1);
            }
            false
        });
        a.status.lock().unwrap().pending_text = pending;
    } else {
        queue.docs.clear();
        queue.isolate = 0;
        a.status.lock().unwrap().non_utf8 = 0;
        queue.done = 0;
        queue.write_failures = 0;
        queue.version = ver;
    }
    // A spill requires a real walk to resolve its hashes. Leave the USN
    // checkpoint intact for the next pass rather than advancing it blindly.
    let mut pass = if dirty.is_none() && !spill.active() {
        ntfs::Pass::begin(db, rules.settings.ntfs)
    } else {
        ntfs::Pass::default()
    };
    let mut seen = 0;
    const PARTIAL: &str = "部分文件或目录暂时无法读取，已保留对应的旧索引。";
    let mut partial = false;
    if dirty.is_none() {
        let mut state = a.status.lock().unwrap();
        state.pending_text.clear();
        state.online_only.retain(|k, _| roots.iter().any(|(r, _)| r == k));
    }
    'volume: for (root, _) in roots {
        let r = Path::new(root);
        let key = perch_platform::path_key(Path::new(root));
        let children: HashSet<PathBuf> = roots
            .iter()
            .map(|(s, _)| perch_platform::path_key(Path::new(s)))
            .filter(|p| *p != key && p.starts_with(&key))
            .collect();
        let scopes = if let Some(paths) = dirty {
            scopes_for(r, paths, rules)
        } else {
            vec![r]
        };
        if scopes.is_empty() {
            continue;
        }
        if cancel() {
            return Ok(());
        }
        // If a former explicit system root becomes excluded, keep its policy
        // but remove its records, the same way we handle excluded descendants.
        if rules.blocked_path(r) || rules.custom_ancestor(r) {
            pass.invalidate(db, root);
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if cancel() {
                return Ok(());
            }
            tx.execute("DELETE FROM entries WHERE root=?", [root])?;
            tx.execute("DELETE FROM docs WHERE root=?", [root])?;
            tx.commit()?;
            let mut state = a.status.lock().unwrap();
            state.offline.remove(root);
            state.online_only.remove(root);
            continue;
        }
        if !bootstrap::valid_root(r) {
            pass.invalidate(db, root);
            a.status.lock().unwrap().offline.insert(root.clone());
            continue;
        }
        a.status.lock().unwrap().offline.remove(root);
        let active: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM active WHERE root=?)",
            [root],
            |row| row.get(0),
        )?;
        let mut plan = if pass.enabled() {
            show(a, "核对 NTFS 文件记录", root, seen, 0);
            let mut nested = children.iter().collect::<Vec<_>>();
            nested.sort_unstable();
            let policy = json!([
                env!("CARGO_PKG_VERSION"),
                root,
                active,
                nested,
                rules.system,
                rules.settings.excluded,
                rules.settings.skip_system,
                rules.settings.skip_build,
                rules.settings.effective(),
                rules.settings.size_caps()
            ]);
            pass.prepare(db, root, active, &policy, &cancel)
        } else {
            ntfs::Plan::default()
        };
        if cancel() {
            return Ok(());
        }
        let mut complete = true;
        // Own the path list separately while the MFT builder observes entries.
        let delta = combined_scopes(r, &mut plan, direct, rules);
        let scopes = if let Some(paths) = delta.as_ref() {
            paths.iter().map(PathBuf::as_path).collect()
        } else {
            scopes
        };
        let owner = Arc::<str>::from(root.as_str());
        show(
            a,
            if delta.is_some() {
                "应用 USN 文件变更"
            } else {
                "更新文件名索引"
            },
            root,
            seen,
            0,
        );
        let mut changes = Vec::with_capacity(256);
        let mut remove = Vec::new();
        let mut excluded = Vec::new();
        let mut online_only = 0usize;
        let before = queue.docs.len();
        for scope in scopes {
            if cancel() {
                return Ok(());
            }
            if !children.is_empty()
                && perch_platform::path_key(scope)
                    .ancestors()
                    .skip(1)
                    .any(|parent| children.contains(parent))
            {
                continue;
            }
            // A watcher can report a nested file without its hidden parent.
            if scope != r
                && scope
                    .ancestors()
                    .skip(1)
                    .take_while(|q| *q != r)
                    .any(|q| q.symlink_metadata().is_ok_and(|m|
                        !matches!(catalog_access(q, &m), Ok(Access::Local))))
            {
                complete = false;
                continue;
            }
            let compact = !active
                && scope == r
                && db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM entries WHERE root=? LIMIT 1 OFFSET 32767)",
                    [root],
                    |row| row.get::<_, bool>(0),
                )?;
            let mut by_dir = if compact {
                large_names(db, root, &cancel)?
            } else {
                Directories::new()
            };
            let mut old = if compact {
                Directories::new()
            } else {
                previous(db, root, scope, active, &cancel)?
            };
            if cancel() {
                return Ok(());
            }
            let mut gaps = gaps::Gaps::default();
            let mut unavailable_dirs = HashSet::new();
            #[cfg(windows)]
            let mut walk = deferred::Walk::new(scope);
            #[cfg(not(windows))]
            let mut walk = WalkDir::new(scope)
                .follow_links(false)
                .follow_root_links(false)
                .into_iter();
            let mut walked = 0usize;
            while let Some(item) = walk.next() {
                walked += 1;
                if walked % 256 == 0 && a.yield_index() {
                    thread::sleep(a.foreground.delay().min(Duration::from_millis(22)));
                }
                if cancel() {
                    return Ok(());
                }
                let e = match item {
                    Ok(e) => e,
                    Err(err) => {
                        // A vanished dirty scope is a normal deletion. On access or
                        // I/O errors, retain its unvisited records until a safe scan.
                        if !(scope != r
                            && err.depth() == 0
                            && err
                                .io_error()
                                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound))
                        {
                            gaps.mark(scope, err.path());
                        }
                        continue;
                    }
                };
                let p = e.path();
                if p == r {
                    // A root may have gone offline while loading prior records.
                    #[cfg(windows)]
                    if !e.metadata().is_ok_and(|m| readable_directory(p, &m)) {
                        walk.skip_current_dir();
                        gaps.mark(scope, Some(p));
                    }
                    continue;
                }
                let folder = e.file_type().is_dir();
                let nested = folder
                    && !children.is_empty()
                    && children.contains(&perch_platform::path_key(p));
                // Database paths are UTF-8. Never use a lossy replacement as a key:
                // it may collide with a genuine U+FFFD entry in the same folder.
                let Some(path) = p.to_str() else {
                    if folder { walk.skip_current_dir(); }
                    a.status.lock().unwrap().non_utf8 += 1;
                    continue;
                };
                let name = e.file_name().to_string_lossy();
                if e.file_type().is_symlink()
                    || (!folder && !e.file_type().is_file())
                    || name.starts_with("~$")
                    || name.starts_with('.')
                    || (folder && rules.ignore_dir(&name))
                    || (folder && rules.blocked_path(p))
                {
                    if folder {
                        walk.skip_current_dir()
                    }
                    continue;
                }
                // Reuse directory enumeration metadata for the name pass.
                let Ok(m) = e.metadata() else {
                    gaps.mark(scope, Some(p));
                    if folder {
                        walk.skip_current_dir()
                    }
                    continue;
                };
                let online = match inspect(p, &m) {
                    Ok(Access::Local) => false,
                    Ok(Access::NameOnly) => {
                        online_only += 1;
                        if folder {
                            // Absence below an unenumerated placeholder is not
                            // evidence of deletion. Still reconcile sibling folders.
                            unavailable_dirs.insert(p.to_owned());
                            complete = false;
                        }
                        true
                    }
                    result => {
                        if result.is_err() { gaps.mark(scope, Some(p)); }
                        if folder { walk.skip_current_dir(); }
                        continue;
                    }
                };
                if nested || (online && folder) {
                    walk.skip_current_dir()
                }
                let Ok(modified) = m.modified() else {
                    gaps.mark(scope, Some(p));
                    continue;
                };
                let mt = modified
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos() as i64;
                let sz = if folder { 0 } else { m.len() as i64 };
                if pass.enabled() {
                    plan.observe(&pass, r, p, folder);
                }
                let (dir, name) = parts(path);
                let prev = if compact {
                    let metadata = by_dir.get_mut(dir).and_then(|d| d.remove(name));
                    Previous {
                        name: metadata,
                        text: None,
                        forced: false,
                        reparse: false,
                    }
                } else {
                    old.get_mut(dir).and_then(|d| d.remove(name)).unwrap_or_default()
                };
                let changed = prev.name != Some((mt, sz, folder, online));
                let was_online = prev.name.is_some_and(|s| s.3);
                seen += 1;
                if !changed && !active {
                    continue;
                }
                let ext = if folder { String::new() } else { store::ext(p) };
                if active && !folder && rules.document(p, &ext) {
                    if online
                        || ocr::supported(&ext)
                        || !rules.settings.body_types.includes(&ext)
                        || !rules.settings.within_limit(&ext, sz)
                    {
                        // A scope preference does not erase existing indexes. Drop
                        // outdated snapshots so re-enabling never revives stale text.
                        if prev.text.is_some_and(|(t, b, _)| (t, b) != (mt, sz)) {
                            excluded.push(path.to_owned())
                        }
                    } else if prev.text != Some((mt, sz, false))
                        || plan.paths.as_ref().is_some_and(|paths| paths.contains(p))
                        || direct.contains(p) || spill.matches(p) || plan.hints.matches(p)
                    {
                        // Sync clients can preserve both size and mtime. Recheck
                        // explicitly reported leaves, even when coalesced into a
                        // parent walk. Never force the entire directory to parse.
                        queue.docs.push(Document {
                            root: owner.clone(),
                            reparse: prev.reparse,
                            reread: prev.forced || prev.text == Some((mt, sz, false)),
                            path: path.to_owned(),
                            mt,
                            sz,
                        });
                    }
                } else if prev.text.is_some() {
                    excluded.push(path.to_owned());
                }
                if changed {
                    changes.push(Change {
                        path: path.to_owned(),
                        ext,
                        mt,
                        sz,
                        folder,
                        cloud_change: (was_online != online).then_some(online),
                    });
                    if changes.len() >= 256 {
                        save_names(db, root, &mut changes, &cancel)?;
                        show(a, "更新文件名索引", path, seen, 0);
                    }
                }
            }
            // An offline directory can have children from an earlier local
            // snapshot. Mark only that subtree unavailable for temporary reads.
            if !unavailable_dirs.is_empty() {
                for parent in &unavailable_dirs {
                    if cancel() { return Ok(()); }
                    let path = parent.to_string_lossy();
                    let slash = std::path::MAIN_SEPARATOR;
                    let lower = format!("{path}{slash}");
                    let upper = format!("{path}{}", (slash as u8 + 1) as char);
                    db.prepare_cached("INSERT OR IGNORE INTO cloud_names
                        SELECT id FROM entries WHERE +root=? AND path>=? AND path<?")?
                        .execute(params![root, lower, upper])?;
                }
            }
            let omitted = remaining(old).chain(remaining(by_dir))
                .filter(|p| unavailable_dirs.is_empty()
                    || !Path::new(p).ancestors().any(|q| unavailable_dirs.contains(q)));
            if !gaps.any() {
                remove.extend(omitted)
            } else {
                complete = false;
                partial = true;
                // Protect unseen records under access failures while still
                // reconciling readable siblings and explicit policy exclusions.
                remove.extend(omitted.filter(|p| {
                    let path = Path::new(p);
                    !gaps.covers(path) || rules.blocked_path(path)
                }));
                a.status.lock().unwrap().error = PARTIAL.into()
            }
        }
        // A volume can disappear during the walk. Keep its old records, skip
        // newly queued reads from it and continue reconciling unrelated roots.
        // In particular, an empty deletion list must not skip this check.
        if !bootstrap::valid_root(r) {
            pass.invalidate(db, root);
            a.status.lock().unwrap().offline.insert(root.clone());
            queue.docs.truncate(before);
            continue;
        }
        save_names(db, root, &mut changes, &cancel)?;
        for (paths, forget_name) in [(remove, true), (excluded, false)] {
            for group in paths.chunks(32) {
                if cancel() {
                    return Ok(());
                }
                if !r.is_dir() {
                    pass.invalidate(db, root);
                    a.status.lock().unwrap().offline.insert(root.clone());
                    queue.docs.truncate(before);
                    continue 'volume;
                }
                let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                if cancel() {
                    return Ok(());
                }
                for path in group {
                    if forget_name {
                        tx.prepare_cached("DELETE FROM entries WHERE root=? AND path=?")?
                            .execute(params![root, path])?;
                    }
                    if active {
                        tx.prepare_cached("DELETE FROM docs WHERE root=? AND path=?")?
                            .execute(params![root, path])?;
                    }
                }
                tx.commit()?;
            }
        }
        {
            let mut state = a.status.lock().unwrap();
            *state.pending_text.entry(owner.clone()).or_default() += queue.docs.len() - before;
            if dirty.is_none() && delta.is_none() {
                state.online_only.insert(root.clone(), online_only);
            }
        }
        remember_rechecks(db, &queue.docs[before..], &cancel)?;
        pass.finish(db, root, plan, complete, &cancel);
    }
    if dirty.is_none() && !partial && !cancel() {
        let mut state = a.status.lock().unwrap();
        if state.error == PARTIAL && state.offline.is_empty() {
            state.error.clear();
        }
    }
    queue.docs.sort_unstable_by_key(|d| d.mt);
    Ok(())
}
fn watch(a: &Arc<App>, rs: &[(String, i64)]) -> Option<notify::RecommendedWatcher> {
    if rs.is_empty() {
        return None;
    }
    let app = Arc::downgrade(a);
    let rules = Rules::new(a);
    let roots = rs.to_vec();
    let cb = move |result: notify::Result<notify::Event>| {
        let Some(a) = app.upgrade() else { return };
        let Ok(ev) = result else {
            a.missed.store(true, SeqCst);
            a.send(Signal::Wake);
            return;
        };
        if ev.need_rescan() {
            a.send(Signal::Full);
            return;
        }
        if matches!(ev.kind, EventKind::Access(_)) {
            return;
        }
        for p in ev.paths {
            if roots
                .iter()
                .any(|(root, _)| rules.accept(Path::new(root), &p))
            {
                a.send(Signal::Dirty(p))
            }
        }
    };
    let mut w = match notify::recommended_watcher(cb) {
        Ok(w) => w,
        Err(_) => {
            a.status.lock().unwrap().error = "文件监听不可用，将定时检查。".into();
            return None;
        }
    };
    let filters = Rules::new(a);
    for (root, _) in rs {
        if filters.blocked_path(Path::new(root))
            || filters.custom_ancestor(Path::new(root))
            || !bootstrap::valid_root(Path::new(root))
        {
            continue;
        }
        if w.watch(Path::new(root), RecursiveMode::Recursive).is_err() {
            a.status.lock().unwrap().error = "部分文件夹无法实时监听，将定时检查。".into()
        }
    }
    Some(w)
}
// Back off on the existing worker. Watcher traffic wakes it for cancellation
// and path coalescing but cannot make the next retry run early.
#[derive(Default)]
struct Recovery {
    deadline: Option<Instant>,
    delay: u64,
    error: String,
}
impl Recovery {
    fn fail(&mut self, a: &App, error: String) {
        if self.deadline.is_none() {
            self.delay = (self.delay * 2).clamp(2, 300);
            self.deadline = Some(Instant::now() + Duration::from_secs(self.delay));
        }
        self.error = error;
        a.status.lock().unwrap().error.clone_from(&self.error);
    }
    fn recovered(&mut self, a: &App) {
        if !self.error.is_empty() {
            let mut s = a.status.lock().unwrap();
            if s.error == self.error {
                s.error.clear();
            }
            *self = Self::default();
        }
    }
}

pub fn run<const ONCE: bool>(a: &Arc<App>, rx: &mpsc::Receiver<Signal>) -> Result<()> {
    perch_platform::background_thread();
    let mut db = store::connect(&a.path)?;
    let mut starters = bootstrap::prepare(&mut db).unwrap_or_else(|e| {
        a.status.lock().unwrap().error = format!("常用目录初始化失败，可手动添加文件夹。{e:#}");
        Vec::new()
    });
    let mut full = true;
    let mut dirty = HashSet::new();
    let mut queue = Queue::default();
    let mut name_retry = Recovery::default();
    let mut body_retry = Recovery::default();
    let mut storage_retry = Recovery::default();
    let mut deferred = HashSet::<PathBuf>::new();
    let mut overflow = Hints::default();
    let mut spill = Hints::default();
    let mut last = Instant::now();
    let mut check = last;
    let mut watchdog = None;
    let mut retry = Instant::now();
    let mut signal = None;
    let mut rate = scheduling::Progress::default();
    let mut pacing = scheduling::Pacing::default();
    let mut poll_jobs = true;
    let mut courtesy = Instant::now();
    let mut window = scheduling::Window::default();
    let mut poll_ocr = false;
    let mut last_mode = 0;
    let mut due = false;
    let mut first_change = None;
    let mut warm_names = true;
    let mut names_due = Instant::now();
    let mut next_power = Instant::now();
    let mut next_preferences = Instant::now();
    let mut retry_preferences = 1;
    let mut battery = false;
    while !a.stop.load(SeqCst) {
        for ev in signal.take().into_iter().chain(rx.try_iter().take(2048)) {
            match ev {
                Signal::Full => {
                    full = true;
                    retry = Instant::now();
                    rate = scheduling::Progress::default()
                }
                Signal::Dirty(p) => {
                    first_change.get_or_insert_with(Instant::now);
                    if dirty.len() < 2048 {
                        dirty.insert(p);
                    } else {
                        spill.mark(&p);
                        due = true
                    }
                    last = Instant::now()
                }
                Signal::Wake => {
                    poll_jobs = true;
                }
            }
        }
        if a.missed.swap(false, SeqCst) {
            let extra = std::mem::take(&mut *a.spill.lock().unwrap());
            spill.merge(extra);
            first_change.get_or_insert_with(Instant::now);
            due = true;
            last = Instant::now()
        }
        let settings = a.settings.lock().unwrap().clone();
        a.poll_load(&settings);
        window.observe(a);
        if Instant::now() >= next_power || !settings.battery {
            next_power = Instant::now() + Duration::from_secs(8);
            let was = battery;
            battery = settings.battery && on_battery();
            a.status.lock().unwrap().battery = battery;
            if was && !battery {
                full = true
            }
        }
        // Reuse the existing scheduler wakeup; no extra timer when idle.
        a.resume.expire();
        a.expire_status_reader();
        if a.pending_preferences() && Instant::now() >= next_preferences {
            a.flush_preferences();
            next_preferences = Instant::now() + Duration::from_secs(retry_preferences);
            retry_preferences = (2 * retry_preferences).min(30);
        } else if !a.pending_preferences() {
            retry_preferences = 1;
        }
        if let Ok(mut idle) = a.names_reader.try_lock() {
            if idle
                .as_ref()
                .is_some_and(|(used, _)| used.elapsed() >= Duration::from_secs(30))
            {
                idle.take();
            }
        }
        if let Ok(mut rt) = a.runtime.try_lock() {
            if rt.engine.loaded()
                && (rt.last.elapsed() >= Duration::from_secs(settings.idle * 60) || battery)
            {
                rt.unload();
                a.loaded.store(false, SeqCst);
            }
        }
        if let Some(deadline) = name_retry.deadline.or(storage_retry.deadline) {
            if deadline > Instant::now() {
                let wait = deadline.saturating_duration_since(Instant::now());
                signal = rx.recv_timeout(wait.min(Duration::from_secs(5))).ok();
                continue;
            }
            name_retry.deadline = None;
            storage_retry.deadline = None;
        }
        if !ONCE && check.elapsed().as_secs() >= 1800 {
            full = true
        }
        let replay = !a.blocked()
            && body_retry.deadline.is_some_and(|at| at <= Instant::now());
        if replay {
            body_retry.deadline = None;
            due |= overflow.active();
            spill.merge(std::mem::take(&mut overflow));
            dirty.extend(deferred.drain());
        }
        // Continuous writes in one folder may never leave a quiet gap.
        let ready = last.elapsed() >= Duration::from_millis(1400)
            || first_change.is_some_and(|t| t.elapsed() >= Duration::from_secs(5));
        let active = !a.blocked() && !battery;
        if !a.blocked() && (full || replay || ready && (due || !dirty.is_empty())) {
            let all = full || due;
            full = false;
            due = false;
            // Keep a single generation through folder resolution and watcher
            // installation, so changing exclusions cancels a stale pass too.
            let version = a.version.load(SeqCst);
            let rs = roots(&db)?;
            let rules = Rules::new(a);
            if all {
                // A policy change or resume can rebuild a still pending queue.
                // Keep explicit same-stamp refreshes within the event budget.
                for d in queue.docs.iter().filter(|d| d.reread) {
                    if dirty.len() < 4096 {
                        dirty.insert(PathBuf::from(&d.path));
                    } else {
                        spill.mark(Path::new(&d.path));
                    }
                }
                if !starters.is_empty() {
                    show(a, "快速收录常用目录", "", 0, 0);
                    let _ = starter_names(a, &mut db, &starters, &rules);
                }
                if !ONCE { watchdog = watch(a, &rs); }
            }
            if let Err(e) = scan(
                a,
                &mut db,
                &rs,
                all,
                &dirty,
                &spill,
                &rules,
                &mut queue,
                version,
                catalog_access,
            ) {
                if ONCE { return Err(e.context("索引更新失败")); }
                // Keep every scope and retry before publishing any partially
                // staged bodies. The next pass replaces work for these paths.
                full = all;
                name_retry.fail(a, format!("索引更新失败，稍后自动重试。{e:#}"));
                show(a, "", "", 0, 0);
                continue;
            } else if all
                && !starters.is_empty()
                && !a.blocked()
                && a.version.load(SeqCst) == version
            {
                if bootstrap::complete(&mut db).is_ok() {
                    starters.clear();
                }
            }
            if all {
                // Count from completion, so a slow pass does not immediately
                // throw away its entire extraction queue and start over.
                check = Instant::now();
            }
            if !a.blocked() && a.version.load(SeqCst) == version {
                name_retry.recovered(a);
                if queue.docs.is_empty() { storage_retry.recovered(a); }
                if queue.docs.is_empty() && body_retry.deadline.is_none() {
                    body_retry.recovered(a);
                }
                dirty.clear();
                spill = Hints::default();
                first_change = None;
            } else {
                full = true;
            }
            poll_ocr = true;
            poll_jobs = true;
            warm_names = true;
            rate = scheduling::Progress::default();
            a.status.lock().unwrap().speed = 0.;
            show(a, "", "", 0, 0);
            let _ = db.execute_batch("PRAGMA shrink_memory;");
            continue;
        }
        // Fill the optional palette alongside the extraction backlog. Yield
        // between blocks and never wait for this cache on a search.
        if active && warm_names && !a.yield_index() && Instant::now() >= names_due {
            warm_names = names::maintain(&mut db).unwrap_or(false);
            names_due = Instant::now() + Duration::from_millis(25);
        }
        // Bounded batches amortize FTS segment merges and WAL commits.
        // The name pass covers every root before any extraction commences.
        if active && !queue.docs.is_empty() {
            if queue.version != a.version.load(SeqCst) {
                full = true;
                continue;
            }
            // A sustained stream of keys may borrow most, but not all, of
            // the scanner budget. Admit a small single file once per 1.5 s.
            if a.yield_index() && (courtesy.elapsed() < Duration::from_millis(1500)
                || queue.docs.last().is_some_and(|d| d.sz > 1024*1024)) {
                show(
                    a,
                    "等待检索完成",
                    "",
                    queue.done,
                    queue.done + queue.docs.len(),
                );
                signal = rx.recv_timeout(a.foreground.delay()).ok();
                continue;
            }
            courtesy = Instant::now();
            let budget = window.next(a);
            let run_version = queue.version;
            let cancel = || a.blocked() || a.version.load(SeqCst) != run_version;
            let result = (|| -> Result<()> {
                let started = Instant::now();
                let mut bytes = 0i64;
                let mut extracted = Vec::new();
                let mut sizes = HashSet::new();
                let io = scheduling::LowIo::enter();
                // The fairness gap allows progress but keeps individual commits
                // small while someone is still typing.
                let max_batch = if queue.isolate > 0 { 1 } else { budget.files };
                for (i, d) in queue.docs.iter().rev().take(max_batch).enumerate() {
                    // Commit the first same-size file before testing duplicate
                    // candidates. This preserves native duplicate replay.
                    if cancel()
                        || (i > 0
                            && (queue.write_failures > 0 || (sizes.contains(&d.sz)
                                && !db.prepare_cached("SELECT EXISTS(SELECT 1 FROM docs WHERE sz=? AND sz>0 AND n>0)")?
                                    .query_row([d.sz], |row| row.get::<_,bool>(0))?)
                                || d.sz > 1_048_576
                                || bytes + d.sz > 2_097_152
                                || started.elapsed() >= budget.quantum
                                || a.yield_index()))
                    {
                        break;
                    }
                    sizes.insert(d.sz);
                    show(
                        a,
                        "建立全文索引",
                        &d.path,
                        queue.done,
                        queue.done + queue.docs.len(),
                    );
                    let stage = store::stage(&db, &d.path, d.mt, d.sz, d.reread || d.reparse, &cancel);
                    bytes += d.sz.max(stage.as_ref().map_or(0, |s| s.bytes as i64));
                    extracted.push((d, stage));
                }
                drop(io);
                // Yield before BEGIN, never sleep holding a writer lock.
                if a.yield_index() && !extracted.is_empty() {
                    thread::sleep(a.foreground.delay().min(Duration::from_millis(30)));
                }
                if cancel() {
                    return Ok(());
                }
                let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let mut batch = store::Prepared::default();
                batch.forms=std::mem::take(&mut queue.forms);
                let mut count = 0;
                let group_len = extracted.len();
                for (d, stage) in extracted {
                    if count>0 && a.yield_index() { break; }
                    count+=1;
                    consume_recheck(&tx, d)?;
                    if let Err(e) = store::publish(
                        &tx, &mut batch, &d.root, &d.path, d.mt, d.sz, &cancel, stage, group_len > 1,
                    ) {
                        if group_len == 1 {
                            return Err(e);
                        }
                        // No work retired. Roll back the entire group (including
                        // pooled IDs) and replay these inputs in isolation.
                        queue.isolate = group_len;
                        tx.rollback()?;
                        return Ok(());
                    }
                    if cancel() {
                        return Ok(());
                    }
                }
                tx.commit()?;
                queue.forms=batch.forms;
                queue.retire(a, count);
                storage_retry.recovered(a);
                queue.done += count;
                queue.write_failures = 0;
                Ok(())
            })();
            if let Err(e) = result {
                use rusqlite::ErrorCode;
                // Storage-wide failures affect every file. Hold the queue in
                // place instead of re-reading each document on a full disk.
                if !ONCE && matches!(e.downcast_ref::<rusqlite::Error>()
                    .and_then(rusqlite::Error::sqlite_error_code),
                    Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked
                        | ErrorCode::ReadOnly | ErrorCode::SystemIoFailure
                        | ErrorCode::DiskFull | ErrorCode::CannotOpen)) {
                    storage_retry.fail(a, format!("全文索引暂时无法写入，稍后自动重试。{e:#}"));
                    show(a, "", "", 0, 0);
                    continue;
                }
                // Keep the uncommitted batch. Retry just the first file with
                // backoff, then revalidate failed paths independently.
                queue.write_failures += 1;
                if queue.write_failures >= 3 {
                    if ONCE { return Err(e.context("全文索引更新失败")); }
                    if deferred.len() < 2048 {
                        if let Some(d) = queue.docs.last() {
                            deferred.insert(PathBuf::from(&d.path));
                        }
                    } else if let Some(d) = queue.docs.last() {
                        overflow.mark(Path::new(&d.path));
                    }
                    body_retry.fail(a, format!("全文索引更新失败，稍后自动重试。{e:#}"));
                    queue.retire(a, 1);
                    queue.write_failures = 0;
                } else {
                    signal = rx
                        .recv_timeout(Duration::from_millis(250 * u64::from(queue.write_failures)))
                        .ok();
                }
            }
            if queue.docs.is_empty() {
                if body_retry.deadline.is_none() { body_retry.recovered(a); }
                queue = Queue::default();
                queue.version = a.version.load(SeqCst);
                let _ = db.execute_batch("PRAGMA shrink_memory;");
            }
            if !budget.rest.is_zero() { thread::sleep(budget.rest); }
            continue;
        }
        if active && poll_ocr {
            poll_ocr = false;
            if settings.ocr {
                recognition::kick(a);
            }
        }
        if active && poll_jobs && !a.yield_index() && Instant::now() >= retry {
            let mut budget = window.next(a);
            let mut count = 0usize;
            let mut ran_model = false;
            let mut rest = Duration::ZERO;
            let batch_started = Instant::now();
            let result = (|| -> Result<()> {
                let remaining: bool =
                    db.query_row("SELECT EXISTS(SELECT 1 FROM jobs)", [], |r| r.get(0))?;
                if !remaining {
                    poll_jobs = false;
                    return Ok(());
                }
                if budget.defer_vectors {
                    // Only defer if jobs actually exist. When idle, don't
                    // add scanner polling throughout a long search.
                    return Ok(());
                }
                rest = pacing.prepare(&mut budget, settings.adaptive_threads);
                let m: Model = store::pref(&db, "model")?;
                let (batch, reused) = store::next_batch_budget(&mut db, budget.vectors)?;
                count = reused;
                if batch.is_empty() {
                    return Ok(());
                }
                let d: String = db
                    .query_row(
                        "SELECT path FROM docs d JOIN c ON d.id=c.d WHERE c.id=?",
                        [batch[0].0],
                        |row| row.get(0),
                    )
                    .optional()?
                    .unwrap_or_default();
                if last_mode != batch[0].1 {
                    rate = scheduling::Progress::default();
                    last_mode = batch[0].1;
                    a.status.lock().unwrap().speed = 0.;
                }
                show(a, "建立语义索引", &d, 0, 0);
                let texts = batch.iter().map(|(_, _, s)| s.clone()).collect::<Vec<_>>();
                if a.yield_index() || a.blocked() { return Ok(()); }
                let started = Instant::now();
                let vs = a.embed(&m, &texts, None)?;
                pacing.record(started.elapsed(), batch.len(), Instant::now());
                ran_model = true;
                count += store::write_batch_count(&mut db, &batch, vs, &m)?;
                Ok(())
            })();
            if let Err(e) = result {
                if !a.blocked() {
                    a.status.lock().unwrap().error = format!("语义索引已暂缓。{e:#}");
                    retry = Instant::now() + Duration::from_secs(90)
                }
                rate = scheduling::Progress::default();
                a.status.lock().unwrap().speed = 0.;
            } else if poll_jobs {
                if count > 0 {
                    a.status.lock().unwrap().speed = rate.commit(batch_started, Instant::now(), count);
                }
                if budget.defer_vectors || (!ran_model && count == 0) {
                    // No writer or model lock held. Also avoid hot polling
                    // when the pending rows changed between the two reads.
                    // Shutdown, pause and watcher signals wake us early.
                    signal = rx.recv_timeout(Duration::from_millis(240)).ok();
                } else if ran_model {
                    signal = rx.recv_timeout(rest).ok();
                } else if count > 0 && !budget.rest.is_zero() {
                    signal = rx.recv_timeout(budget.rest).ok();
                }
                continue;
            }
        }
        if !active || !poll_jobs {
            rate = scheduling::Progress::default();
            a.status.lock().unwrap().speed = 0.;
        }
        show(
            a,
            if !active {
                ""
            } else if a.yield_index() && poll_jobs {
                "等待检索完成"
            } else {
                ""
            },
            "",
            0,
            0,
        );
        // The command-line owner drives one pass synchronously. Never sleep
        // waiting for a future filesystem event or install background watchers.
        if ONCE && !(active && poll_jobs && a.yield_index()) {
            let status = a.status.lock().unwrap();
            ensure!(status.error.is_empty(), "{}", status.error);
            ensure!(status.offline.is_empty(), "有目录离线，已保留对应索引");
            ensure!(active, "索引已暂停");
            return Ok(());
        }
        let wait = if active && poll_jobs && a.yield_index() {
            a.foreground.delay()
        } else if !a.blocked() && (due || !dirty.is_empty()) {
            Duration::from_millis(1450).saturating_sub(last.elapsed())
        } else if a.loaded.load(SeqCst) || battery {
            Duration::from_secs(5)
        } else {
            Duration::from_secs(30)
        };
        crate::care::idle(a, &db);
        if active && !poll_jobs && queue.docs.is_empty() {
            if let Err(err) = crate::duplicates::backfill(a, &mut db) {
                a.status.lock().unwrap().error = format!("重复文件核对已暂缓。{err:#}");
            }
        }
        // Launch counts can change without a filesystem event. Check on
        // an existing idle wake-up without a dedicated polling timer.
        if active && !warm_names && !a.yield_index() && Instant::now() >= names_due {
            warm_names = names::maintain(&mut db).unwrap_or(false);
            names_due = Instant::now() + Duration::from_millis(25);
        }
        let wait = if active && warm_names {
            wait.min(if a.yield_index() {
                a.foreground.delay()
            } else {
                names_due.saturating_duration_since(Instant::now())
            })
        } else {
            wait
        };
        let wait = if a.pending_preferences() {
            wait.min(next_preferences.saturating_duration_since(Instant::now()))
        } else {
            wait
        };
        let wait = match body_retry.deadline {
            Some(at) if !a.blocked() => wait.min(at.saturating_duration_since(Instant::now())),
            _ => wait,
        };
        signal = rx.recv_timeout(wait).ok();
    }
    drop(watchdog);
    Ok(())
}

#[cfg(test)]
#[test]
fn large_name_scan_retains_exact_paths_and_metadata() -> Result<()> {
    let db = Connection::open_in_memory()?;
    store::init(&db)?;
    let root = "Test";
    db.execute("INSERT INTO roots(path) VALUES(?)", [root])?;
    let mut expected = HashMap::new();
    for (i, dir) in ["A", "A-old", "A %", "A_", "评审"].into_iter().enumerate() {
        let path = Path::new(root)
            .join(dir)
            .join("结论.txt")
            .display()
            .to_string();
        db.execute("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials) VALUES(?,?,'结论.txt','txt','text',?,10,'','')",params![root,path,i])?;
        expected.insert(path, (i as i64, 10, false, false));
    }
    let compact = large_names(&db, root, &|| false)?;
    let actual: HashMap<_, _> = compact
        .into_iter()
        .flat_map(|(dir, children)| {
            children
                .into_iter()
                .map(move |(name, meta)| (format!("{dir}{name}"), meta))
        })
        .collect();
    assert_eq!(expected, actual);
    for dir in ["A", "A %", "A_", "评审"] {
        let scope = Path::new(root).join(dir);
        let prior = previous(&db, root, &scope, false, &|| false)?;
        assert_eq!(remaining(prior).collect::<Vec<_>>(), [scope.join("结论.txt").to_str().unwrap()]);
    }
    assert!(large_names(&db, root, &|| true)?.is_empty());

    let leaf = Path::new(root).join("评审").join("结论.txt");
    let ghost = leaf.with_file_name("旧记录.txt");
    for file in [&leaf, &ghost] {
        db.execute(
            "INSERT INTO docs(root,path,name,ext,kind,mt,sz,n,err) VALUES(?,?,'sample','txt','text',7,15,0,'读取失败')",
            params![root, file.to_str().unwrap()],
        )?;
    }
    let mut history = previous(&db, root, Path::new(root), true, &|| false)?;
    let (dir, name) = parts(leaf.to_str().unwrap());
    let both = history.get_mut(dir).unwrap().remove(name).unwrap();
    assert_eq!(both.name, Some((4, 10, false, false)));
    assert_eq!(both.text, Some((7, 15, true)));
    let obsolete = &history[dir]["旧记录.txt"];
    assert_eq!(obsolete.name, None);
    assert_eq!(obsolete.text, Some((7, 15, true)));
    expected.remove(leaf.to_str().unwrap());
    let mut paths = expected.into_keys().collect::<HashSet<_>>();
    paths.insert(ghost.to_str().unwrap().to_owned());
    assert_eq!(remaining(history).collect::<HashSet<_>>(), paths);
    assert!(previous(&db, root, Path::new(root), true, &|| true)?.is_empty());
    Ok(())
}

#[cfg(test)]
mod cloud_tests;

#[cfg(test)]
#[test]
fn posting_group_rollback_and_isolated_replay() -> Result<()> {
    let mut db = Connection::open_in_memory()?;
    store::init(&db)?;
    let dir = std::env::temp_dir().join(format!("perch-group-{}", std::process::id()));
    fs::create_dir(&dir)?;
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _guard = Cleanup(dir.clone());
    let root = dir.to_str().unwrap();
    db.execute("INSERT INTO roots(path) VALUES(?)", [root])?;
    db.execute("INSERT OR IGNORE INTO active(root) VALUES(?)", [root])?;
    db.execute("INSERT OR IGNORE INTO body_ext VALUES('txt')", [])?;
    let mut docs = vec![];
    for name in ["a.txt", "b.txt"] {
        let file = dir.join(name);
        fs::write(&file, format!("项目技术评审 {name} 上海发电 001"))?;
        let (mt, sz) = local_stat(&file)?;
        docs.push((file.to_string_lossy().into_owned(), mt, sz));
    }
    let write = |conn: &Connection, cache: &mut store::Prepared, i: usize, grouped: bool| {
        let (ref path, mt, sz) = docs[i];
        let stage = store::stage(conn, path, mt, sz, false, &|| false);
        store::publish(conn, cache, root, path, mt, sz, &|| false, stage, grouped)
    };
    db.execute_batch("CREATE TRIGGER test_interrupt BEFORE INSERT ON docs
        WHEN new.name='b.txt' BEGIN SELECT RAISE(ABORT,'test abort'); END;")?;
    {
        let tx = db.transaction()?;
        let mut batch = store::Prepared::default();
        write(&tx, &mut batch, 0, true)?;
        assert_eq!(tx.query_row("SELECT count(*) FROM c", [], |r| r.get::<_, i64>(0))?, 1);
        assert!(write(&tx, &mut batch, 1, true).is_err());
        tx.rollback()?;
    }
    for table in ["docs", "c", "ft", "tri"] {
        assert_eq!(db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get::<_, i64>(0))?, 0);
    }
    db.execute_batch("DROP TRIGGER test_interrupt")?;
    for i in 0..2 {
        let tx = db.transaction()?;
        write(&tx, &mut store::Prepared::default(), i, false)?;
        tx.commit()?;
    }
    assert_eq!(db.query_row("SELECT count(*) FROM docs WHERE n>0 AND err=''", [], |r| r.get::<_, i64>(0))?, 2);
    db.execute_batch("INSERT INTO ft(ft) VALUES('integrity-check')")?;
    Ok(())
}
