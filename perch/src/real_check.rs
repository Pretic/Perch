//! Opt-in, folder-scoped probes. The production catalog is opened read-only.
//! Use a current indexed excerpt or sample a pinned file directly in memory. No document
//! bodies, paths, derived keys, or parser errors leave here.
//! A separate read-only keyword ranking lane competes against already indexed
//! documents. Recheck source text at each reported position before counting a verified hit.
use super::*;
use rusqlite::OpenFlags;

mod campaign;
mod direct;
mod folder;

const DOCUMENTS: usize = 96;
#[cfg(test)]
const CANDIDATES: usize = DOCUMENTS * 8;
#[cfg(test)]
const LIMIT: Duration = Duration::from_secs(240);
const STOPPED: &str = "测试已停止，未生成报告。";
const UNAVAILABLE: &str = "本地索引暂不可用或资料已变更，未生成报告。";

#[derive(Default)]
struct Session {
    cancel: AtomicBool,
    paused: AtomicBool,
    waiting: AtomicBool,
    batches: AtomicUsize,
    folders: AtomicUsize,
    found: AtomicUsize,
    denied: AtomicUsize,
    limited: AtomicBool,
    extracting: AtomicBool,
    phase: AtomicUsize,
    docs: AtomicUsize,
    queries: AtomicUsize,
}
static SESSION: Mutex<Option<Arc<Session>>> = Mutex::new(None);
struct Guard(Arc<Session>);
impl Guard {
    fn reserve() -> Result<Self> {
        let mut active = SESSION.lock().unwrap_or_else(|p| p.into_inner());
        ensure!(active.is_none(), "当前已有一项本地测试");
        let session = Arc::new(Session::default());
        *active = Some(session.clone());
        Ok(Self(session))
    }
    // Serialize completion with cancellation; a cancelled run never exports.
    #[cfg(test)]
    fn finish(self, result: Result<Value>) -> Result<Value> {
        let mut active = SESSION.lock().unwrap_or_else(|p| p.into_inner());
        active.take();
        drop(active);
        ensure!(!self.0.cancel.load(SeqCst), STOPPED);
        result
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        let mut active = SESSION.lock().unwrap_or_else(|p| p.into_inner());
        if active.as_ref().is_some_and(|s| Arc::ptr_eq(s, &self.0)) {
            active.take();
        }
    }
}
pub(super) fn cancel() {
    if let Some(s) = SESSION.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
        s.cancel.store(true, SeqCst);
    }
}
pub(super) fn pause(value: bool) -> bool {
    let slot = SESSION.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(s) = slot.as_ref() {
        if !s.cancel.load(SeqCst) {
            s.paused.store(value, SeqCst);
            return true;
        }
    }
    false
}
pub(super) fn background(
    app: &App,
    folder: &Path,
    publish: &mut dyn FnMut(Value) -> Result<()>,
) -> Result<()> {
    let guard = Guard::reserve()?;
    campaign::run(app, folder, &guard.0, publish)
}
pub(super) fn progress() -> Value {
    match SESSION.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
        Some(s) => {
            json!({"running":true,"paused":s.paused.load(SeqCst),"waiting":s.waiting.load(SeqCst),
                         "batches":s.batches.load(SeqCst),"folders":s.folders.load(SeqCst),"found":s.found.load(SeqCst),
                         "phase":s.phase.load(SeqCst),"extracting":s.extracting.load(SeqCst),"limited":s.limited.load(SeqCst),"docs":s.docs.load(SeqCst),
                         "queries":s.queries.load(SeqCst)})
        }
        None => json!({"running":false,"docs":0,"queries":0}),
    }
}

// Keep the wire type numeric-only. All text, including text computed from
// filenames and literal extracts, stays in private non-serializable types.
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    schema: u64,
    docs: u64,
    chunks: u64,
    queries: u64,
    top1: u64,
    top5: u64,
    p50_us: u64,
    p95_us: u64,
    build_ms: u64,
    elapsed_ms: u64,
}

struct Source {
    id: i64,
    path: PathBuf,
    stamp: (i64, i64),
    count: i64,
}

impl Source {
    fn pin(&self) -> Result<Vec<fs::File>> {
        // Never follow a reparse point in any component or hydrate a cloud file.
        let locks = local_models::pin(&self.path)?;
        ensure!(scanner::local_stat(&self.path)? == self.stamp, UNAVAILABLE);
        Ok(locks)
    }
}

fn reader(catalog: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(catalog, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_millis(300))?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA temp_store=MEMORY; PRAGMA cache_size=-2048;")?;
    Ok(db)
}

fn sandbox() -> Result<Connection> {
    let db = Connection::open_in_memory()?;
    db.execute_batch("PRAGMA temp_store=MEMORY; PRAGMA foreign_keys=ON;")?;
    store::init(&db)?;
    db.execute_batch(
        "INSERT INTO roots(path) VALUES('sample');
                      INSERT INTO active(root) VALUES('sample');",
    )?;
    Ok(db)
}

// Requiring active and current_docs excludes name-only roots, hidden formats,
// over-limit and superseded entries. No wildcard expands user-selected paths.
const SCOPE: &str = " FROM current_docs d
    WHERE d.path>=?1 AND d.path<?2 AND d.err='' AND d.n>0 AND d.root IN active
    AND NOT EXISTS(SELECT 1 FROM entries e JOIN cloud_names z ON z.e=e.id WHERE e.path=d.path)";

fn bounds(folder: &Path) -> Result<(String, String)> {
    ensure!(
        folder.is_absolute() && folder.file_name().is_some(),
        UNAVAILABLE
    );
    let sep = std::path::MAIN_SEPARATOR;
    let raw = folder.to_str().context(UNAVAILABLE)?.trim_end_matches(sep);
    Ok((
        format!("{raw}{sep}"),
        format!("{raw}{}", (sep as u8 + 1) as char),
    ))
}

// The active catalog is a cache, never a prerequisite or a list of eligible files.
// A miss, stale stamp or unavailable cache falls back to read-only sampling.
fn cached(db: &Connection, folder: &Path, path: &Path, stamp: (i64, i64)) -> Option<(i64, i64)> {
    let (lo, hi) = bounds(folder).ok()?;
    let sql = format!("SELECT d.id,d.n {SCOPE} AND d.path=?3 AND d.mt=?4 AND d.sz=?5");
    db.prepare_cached(&sql)
        .ok()?
        .query_row(params![lo, hi, path.to_str()?, stamp.0, stamp.1], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .ok()
}

struct Probe {
    from_index: bool,
    source: Source,
    local_id: i64,
    quote: String,
    excerpts: Vec<String>,
}

fn quote(text: &str) -> Option<String> {
    // Prefer a real phrase with enough nonnumeric characters to exercise search.
    text.split([
        '。', '，', '！', '？', '；', '\n', '\r', '\t', '[', ']', '|',
    ])
    .map(str::trim)
    .map(|s| s.chars().take(22).collect::<String>())
    .filter(|s| !s.ends_with(|c: char| c.is_ascii_digit()) && !store::terms(s, true).is_empty())
    .max_by_key(|s| s.chars().filter(|ch| ch.is_alphabetic()).count())
    .filter(|s| s.chars().filter(|ch| ch.is_alphabetic()).count() >= 6)
}

fn snippets(db: &Connection, folder: &Path, source: &Source) -> Result<Vec<String>> {
    let (lo, hi) = bounds(folder)?;
    // Check scope and current version again in the same statement that reads
    // text. Rows outside this subquery never enter the in-memory test index.
    let sql = format!(
        "SELECT c.body FROM readable c WHERE c.d IN (
        SELECT d.id {SCOPE} AND d.id=?3 AND d.path=?4 AND d.mt=?5 AND d.sz=?6)
        AND c.pos IN (0,?7,?8) ORDER BY c.pos"
    );
    let mut q = db.prepare_cached(&sql)?;
    let mut rows = q.query(params![
        lo,
        hi,
        source.id,
        source.path.to_str(),
        source.stamp.0,
        source.stamp.1,
        source.count / 2,
        source.count - 1
    ])?;
    let mut parts = Vec::new();
    while let Some(row) = rows.next()? {
        let raw = row.get_ref(0)?;
        if matches!(raw, rusqlite::types::ValueRef::Text(t) | rusqlite::types::ValueRef::Blob(t) if t.len()<=65536)
        {
            let decoded = store::decode(raw)?;
            let text = decoded.trim().chars().take(768).collect::<String>();
            if !text.is_empty() {
                parts.push(text);
            }
        }
    }
    Ok(parts)
}

fn read_tagged(
    db: &Connection,
    folder: &Path,
    source: &Source,
    stop: &dyn Fn() -> bool,
    from_index: &mut bool,
) -> Result<Vec<String>> {
    if source.id > 0 {
        let text = snippets(db, folder, source).unwrap_or_default();
        if text.iter().any(|s| quote(s).is_some()) {
            *from_index = true;
            return Ok(text);
        }
    }
    ensure!(
        (1..=folder::RAW_LIMIT).contains(&source.stamp.1),
        UNAVAILABLE
    );
    let parts = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        direct::parts(&source.path, stop)
    }))
    .map_err(|_| anyhow::anyhow!("取样器异常"))??;
    ensure!(
        scanner::local_stat(&source.path)? == source.stamp,
        UNAVAILABLE
    );
    Ok(parts)
}

#[cfg(test)]
fn collect(
    reader: &Connection,
    memory: &mut Connection,
    folder: &Path,
    rules: &scanner::Rules,
    session: &Session,
    stop: &dyn Fn() -> bool,
    report: &mut Report,
) -> Result<Vec<Probe>> {
    let docs = folder::sample(folder, rules, session, stop)?;
    collect_paths(
        reader,
        memory,
        folder,
        rules,
        session,
        stop,
        report,
        docs,
        &|| Ok(()),
        &mut campaign::Reads::default(),
    )
}

#[allow(clippy::too_many_arguments)]
fn collect_paths(
    reader: &Connection,
    memory: &mut Connection,
    folder: &Path,
    rules: &scanner::Rules,
    session: &Session,
    stop: &dyn Fn() -> bool,
    report: &mut Report,
    docs: Vec<PathBuf>,
    admit: &dyn Fn() -> Result<()>,
    reads: &mut campaign::Reads,
) -> Result<Vec<Probe>> {
    session.extracting.store(true, SeqCst);

    let tx = memory.transaction()?;
    let mut probes = Vec::new();
    let mut cache = store::Prepared::default();
    for path in docs {
        ensure!(!stop(), STOPPED);
        admit()?;
        if !rules.accept(folder, &path) {
            reads.filtered += 1;
            continue;
        }
        let Ok(_pin) = local_models::pin(&path) else {
            reads.pin += 1;
            continue;
        };
        let Ok(stamp) = scanner::local_stat(&path) else {
            reads.stat += 1;
            continue;
        };
        if fs::symlink_metadata(&path).map_or(true, |m| scanner::hidden(&m)) {
            reads.filtered += 1;
            continue;
        }
        let (id, count) = cached(reader, folder, &path, stamp).unwrap_or_default();
        let src = Source {
            id,
            path,
            stamp,
            count,
        };
        let mut from_index = false;
        let group = campaign::family(&src.path);
        let parts = match read_tagged(reader, folder, &src, stop, &mut from_index) {
            Ok(p) => p,
            Err(error) => {
                ensure!(!stop(), STOPPED);
                let counts = reads.by_type.entry(group).or_default();
                if stamp.1 > folder::RAW_LIMIT {
                    reads.large += 1;
                    counts.too_large += 1;
                } else {
                    reads.sample += 1;
                    counts.failed(&error);
                }
                continue;
            }
        };
        drop(_pin);
        let Some(quote) = parts
            .iter()
            .rev()
            .filter_map(|text| quote(text))
            .max_by_key(|s| s.chars().count())
        else {
            reads.text += 1;
            reads.by_type.entry(group).or_default().no_quote += 1;
            continue;
        };
        let path = format!("sample/{}.txt", probes.len());
        report.chunks += parts.len() as u64;
        store::put(&mut cache, &tx, "sample", &path, 1, 1, "", |sink| {
            for text in &parts {
                sink(String::new(), text.clone())?;
            }
            Ok(())
        })?;
        let id: i64 = tx.query_row("SELECT id FROM docs WHERE path=?", [&path], |r| r.get(0))?;
        tx.execute(
            "INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
            VALUES('sample',?,'','txt','text',1,1,'','')",
            [path],
        )?;
        probes.push(Probe {
            from_index,
            excerpts: parts,
            source: src,
            local_id: id,
            quote,
        });
        report.docs += 1;
        session.docs.fetch_add(1, SeqCst);
        if probes.len() >= DOCUMENTS {
            break;
        }
    }
    tx.commit()?;
    // A stop during extraction rolls back that batch. Publish its source
    // counts only once all its documents can be included in the checkpoint.
    let indexed = probes.iter().filter(|p| p.from_index).count() as u64;
    for probe in &probes {
        let counts = reads.by_type.entry(campaign::family(&probe.source.path)).or_default();
        if probe.from_index { counts.indexed += 1; } else { counts.direct += 1; }
    }
    reads.indexed += indexed;
    reads.direct += probes.len() as u64 - indexed;
    session.extracting.store(false, SeqCst);
    Ok(probes)
}

fn lookup(db: &Connection, q: &str, stop: &dyn Fn() -> bool) -> Result<Vec<Value>> {
    let mut terms = answers::words(q);
    if terms.is_empty() {
        terms = store::terms(q, true)
    }
    let plan = finding::Plan::new(q, true, None);
    trace::planned(db, q, &terms, names::Filters::default(), stop, true, &plan)
}

#[cfg(test)]
fn locate(
    db: &Connection,
    probes: &[Probe],
    session: &Session,
    stop: &dyn Fn() -> bool,
    report: &mut Report,
) -> Result<()> {
    let mut samples = Vec::new();
    for p in probes {
        ensure!(!stop(), STOPPED);
        let begin = Instant::now();
        let hits = lookup(db, &p.quote, stop)?;
        samples.push(begin.elapsed().as_micros() as u64);
        if let Some(rank) = hits.iter().take(5).position(|h| {
            h["id"] == p.local_id && h["text"].as_str().is_some_and(|s| s.contains(&p.quote))
        }) {
            report.top5 += 1;
            if rank == 0 {
                report.top1 += 1
            }
        }
        report.queries += 1;
        session.queries.store(samples.len(), SeqCst);
    }
    if !samples.is_empty() {
        samples.sort_unstable();
        report.p50_us = samples[(samples.len() - 1) / 2];
        report.p95_us = samples[(samples.len() * 95 - 1) / 100];
    }
    Ok(())
}

#[cfg(test)]
fn interrupt(db: &Connection, app: &App, session: &Arc<Session>, start: Instant, epoch: usize) {
    let scope = app.scope_epoch.clone();
    let cancel = session.clone();
    db.progress_handler(
        4_096,
        Some(move || {
            cancel.cancel.load(SeqCst) || scope.load(SeqCst) != epoch || start.elapsed() >= LIMIT
        }),
    );
}

#[cfg(test)]
fn execute(a: &App, folder: &Path, session: &Arc<Session>) -> Result<Value> {
    let start = Instant::now();
    let epoch = a.scope_epoch.load(SeqCst);
    let stop = || {
        session.cancel.load(SeqCst)
            || a.stop.load(SeqCst)
            || a.scope_epoch.load(SeqCst) != epoch
            || start.elapsed() >= LIMIT
    };
    ensure!(!stop(), STOPPED);
    let _pin = local_models::pin(folder)
        .map_err(|_| anyhow::anyhow!("无法打开该目录。请在本机固定磁盘选择有读取权限的文件夹，避开网络盘、链接和云端占位目录。"))?;
    ensure!(
        folder.file_name().is_some() && folder.is_dir(),
        "请选择具体资料文件夹，不能选择整块磁盘。"
    );
    let rules = scanner::Rules::new(a);
    ensure!(
        rules.accept(folder, folder)
            && !rules.ignore_dir(&folder.file_name().unwrap_or_default().to_string_lossy()),
        "此目录已被排除，或属于系统及程序数据。请选择普通资料文件夹。"
    );
    let db = reader(&a.path)
        .or_else(|_| sandbox())
        .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    interrupt(&db, a, session, start, epoch);
    let mut memory = sandbox().map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    interrupt(&memory, a, session, start, epoch);
    let mut stats = Report {
        schema: 1,
        ..Default::default()
    };
    let reason = || {
        if session.cancel.load(SeqCst) || a.stop.load(SeqCst) {
            STOPPED
        } else if start.elapsed() >= LIMIT {
            "测试已到 4 分钟上限。请改用较小的目录。"
        } else if a.scope_epoch.load(SeqCst) != epoch {
            "检索范围已变更。请在设置保存后重新测试。"
        } else {
            UNAVAILABLE
        }
    };
    let mask = |_: anyhow::Error| anyhow::anyhow!(reason());
    let probes =
        collect(&db, &mut memory, folder, &rules, session, &stop, &mut stats).map_err(mask)?;
    ensure!(!stop(), reason());
    ensure!(!probes.is_empty(), "{}", folder::none(session));
    stats.build_ms = start.elapsed().as_millis() as u64;
    locate(&memory, &probes, session, &stop, &mut stats).map_err(mask)?;
    ensure!(!stop(), reason());
    stats.elapsed_ms = start.elapsed().as_millis() as u64;
    serde_json::to_value(stats).map_err(|_| anyhow::anyhow!(UNAVAILABLE))
}

#[cfg(test)]
pub(super) fn run(a: &App, folder: &Path) -> Result<Value> {
    let guard = Guard::reserve()?;
    #[cfg(windows)]
    ensure!(!crate::check_report::cancelled(), STOPPED);
    let result = execute(a, folder, &guard.0);
    guard.finish(result)
}

#[cfg(test)]
mod tests;
