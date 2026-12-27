//! One short-lived full-text query per window. The worker never writes to the catalog.
//! A snapshot of each result is kept only while the user views or pages this query.
use super::*;
pub(crate) mod continuation;
mod pages;
mod mixed;
mod worker;
use continuation::Bridge;
use std::panic::{catch_unwind, AssertUnwindSafe};
#[derive(Default)]
pub struct Scans {
    next: Arc<AtomicUsize>,
    live: Mutex<Option<Arc<Job>>>,
    worker: Arc<worker::Worker>,
}
#[derive(Default)]
struct Progress {
    // Only the still-unpublished prefix participates. Once the UI can
    // select a result, a later match must never move it.
    head: Vec<(competition::Evidence,Value)>,
    head_bytes: usize,
    hits: pages::Hits,
    planned: usize,
    done: usize,
    errors: usize,
    reasons: Reasons,
    finished: Option<u128>,
    note: String,
}
#[derive(Clone, Copy)]
enum Reason {
    Empty,
    NeedsOcr,
    Locked,
    ExpansionLimit,
    Format,
    Unavailable,
    OnlineOnly,
    Other,
}
impl Reason {
    fn from_message(text: &str) -> Self {
        if text.contains("尚未完整同步到本机") {
            Self::OnlineOnly
        } else if text.contains("需要 OCR") || text.contains("未识别到文字") {
            Self::NeedsOcr
        } else if text.contains("没有可提取") || text.contains("文件为空") {
            Self::Empty
        } else if text.contains("需要密码") || text.contains("已加密") {
            Self::Locked
        } else if text.contains(parser::EXPANSION_LIMIT) {
            Self::ExpansionLimit
        } else if ["格式", "版本不兼容", "编码", "二进制", "损坏", "不支持"]
            .iter()
            .any(|s| text.contains(s))
        {
            Self::Format
        } else {
            Self::Other
        }
    }
}
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Reasons {
    empty: usize,
    needs_ocr: usize,
    locked: usize,
    expansion_limit: usize,
    format: usize,
    unavailable: usize,
    online_only: usize,
    other: usize,
}
impl Reasons {
    fn record(&mut self, reason: Reason) {
        match reason {
            Reason::Empty => self.empty += 1,
            Reason::NeedsOcr => self.needs_ocr += 1,
            Reason::Locked => self.locked += 1,
            Reason::ExpansionLimit => self.expansion_limit += 1,
            Reason::Format => self.format += 1,
            Reason::OnlineOnly => self.online_only += 1,
            Reason::Unavailable => self.unavailable += 1,
            Reason::Other => self.other += 1,
        }
    }
    fn skipped(&self) -> usize {
        self.empty + self.needs_ocr + self.locked + self.online_only + self.expansion_limit
    }
    fn summary(&self) -> String {
        let parts = [
            ("无正文", self.empty),
            ("建议 OCR", self.needs_ocr),
            ("需要密码", self.locked),
            (parser::EXPANSION_LIMIT, self.expansion_limit),
            ("格式或编码", self.format),
            ("尚未同步到本机", self.online_only),
            ("暂不可访问", self.unavailable),
            ("其他读取失败", self.other),
        ];
        parts
            .into_iter()
            .filter(|(_, n)| *n > 0)
            .map(|(s, n)| format!("{s} {n} 份"))
            .collect::<Vec<_>>()
            .join(" · ")
    }
}
/// Only the query-only connection that observed complete coverage may
/// reuse it. A WAL commit, reader replacement, change of scope or filter
/// invalidates it. Never cache a list of files or a prior search result.
#[derive(PartialEq, Eq)]
pub(super) struct Coverage {
    version: i64,
    scope: scope::BodyTypes,
    root: String,
    kind: String,
    ext: String,
}

struct Interrupt<'a>(&'a Connection);
impl<'a> Interrupt<'a> {
    fn install(db: &'a Connection, stop: Arc<AtomicBool>) -> Self {
        db.progress_handler(8192, Some(move || stop.load(SeqCst)));
        Self(db)
    }
}
impl Drop for Interrupt<'_> {
    fn drop(&mut self) {
        self.0.progress_handler(0, None::<fn() -> bool>);
    }
}
// A new request invalidates only the previous query in the same window.
// Don't keep a SQLite connection or the search window alive via this token.
#[derive(Default)]
pub(super) struct Ticket {
    next: Arc<AtomicUsize>,
    id: usize,
}
impl Ticket {
    pub fn check(&self) -> Result<()> {
        ensure!(self.next.load(SeqCst) == self.id, "已被新查询替代");
        Ok(())
    }
    pub fn watch<'a>(&self, db: &'a Connection) -> impl Drop + 'a {
        let next = self.next.clone();
        let id = self.id;
        db.progress_handler(8192, Some(move || next.load(SeqCst) != id));
        Interrupt(db)
    }
}

struct Job {
    id: usize,
    query: String,
    start: Instant,
    stop: Arc<AtomicBool>,
    indexed_only: bool,
    idle: Option<(Mutex<()>, std::sync::Condvar)>,
    state: Mutex<Progress>,
}
pub fn page(v: &Value) -> (usize, usize) {
    (
        v["limit"].as_u64().unwrap_or(60).clamp(1, 200) as usize,
        v["offset"].as_u64().unwrap_or(0) as usize,
    )
}
// Reuse the search prefilter across chunks. UTF-8 literal search and ASCII
// case folding have exactly the same matches as the previous String path.
// Neither the matcher nor decompression scratch space survives this query.
struct Literal<'a> {
    finder: memchr::memmem::Finder<'a>,
    folded: Option<Vec<u8>>,
    letter: Option<usize>,
    lossy: bool,
}
impl<'a> Literal<'a> {
    fn new(q: &'a str) -> Self {
        Self {
            lossy: q.contains(char::REPLACEMENT_CHARACTER),
            finder: memchr::memmem::Finder::new(q.as_bytes()),
            folded: q.bytes().any(|b| b.is_ascii_lowercase()).then(Vec::new),
            letter: (q.len() <= 32)
                .then(|| q.as_bytes().iter().rposition(u8::is_ascii_lowercase))
                .flatten(),
        }
    }
    fn contains(&mut self, text: &str) -> bool {
        self.contains_bytes(text.as_bytes())
    }
    // A valid UTF-8 needle cannot start inside another scalar. Lossy
    // repair only inserts U+FFFD, so only a needle containing that scalar
    // needs to see repaired bytes before testing for a miss.
    fn contains_plain(&mut self, bytes: &[u8]) -> bool {
        if self.lossy {
            return self.contains(&String::from_utf8_lossy(bytes));
        }
        self.contains_bytes(bytes)
    }
    fn contains_bytes(&mut self, t: &[u8]) -> bool {
        // Most mixed short queries have just one or two letters in a page
        // of CJK text. Check their possible positions before lowercasing an
        // entire page. If the letter is common, fall back after four probes.
        if let Some(at) = self.letter {
            let q = self.finder.needle();
            if t.len() < q.len() {
                return false;
            }
            let b = q[at];
            let mut from = 0;
            for _ in 0..4 {
                let Some(delta) = memchr::memchr2(
                    b,
                    b.to_ascii_uppercase(),
                    &t[from + at..t.len() - q.len() + at + 1],
                ) else {
                    return false;
                };
                let i = from + delta;
                if t[i..i + q.len()].eq_ignore_ascii_case(q) {
                    return true;
                }
                from = i + 1;
            }
        }
        let bytes = if let Some(folded) = &mut self.folded {
            folded.clear();
            folded.extend_from_slice(t);
            folded.make_ascii_lowercase();
            folded.as_slice()
        } else {
            t
        };
        self.finder.find(bytes).is_some()
    }
}

#[derive(Default)]
struct Reader {
    zstd: Option<zstd::bulk::Decompressor<'static>>,
    scratch: Vec<u8>,
    // Repeated table rows and headers may share a compressed representation.
    // Compare the complete BLOB before skipping. Hash collisions only evict
    // another entry. Storage is capped at 32 * 2 KiB, populated on demand.
    misses: [Vec<u8>; 32],
}
impl Reader {
    fn matching(
        &mut self,
        value: rusqlite::types::ValueRef<'_>,
        needle: &mut Literal<'_>,
    ) -> Result<Option<String>> {
        use rusqlite::types::ValueRef;
        match value {
            ValueRef::Text(t) => {
                Ok(needle.contains_plain(t).then(|| String::from_utf8_lossy(t).into_owned()))
            }
            ValueRef::Blob(b) if templates::encoded(b) => {
                let s = templates::restore(b).context("无法还原模板正文")?;
                Ok(needle.contains(&s).then_some(s))
            }
            ValueRef::Blob(b) => {
                let memo = if (8..=2048).contains(&b.len()) {
                    let slot = (b.len() ^ b[b.len() / 2] as usize ^ b[b.len() - 3] as usize) & 31;
                    let prev = &mut self.misses[slot];
                    if b == prev.as_slice() {
                        return Ok(None);
                    }
                    Some(prev)
                } else {
                    None
                };
                if self.scratch.is_empty() {
                    self.scratch.resize(65536, 0);
                }
                let n = if perch_index::packing::encoded(b) {
                    perch_index::packing::restore_into(b,&mut self.scratch)
                        .context("无法还原压缩正文")?
                } else {
                    if self.zstd.is_none() {
                        self.zstd = Some(zstd::bulk::Decompressor::new()?);
                    }
                    self.zstd.as_mut().unwrap().decompress_to_buffer(b, &mut self.scratch[..])?
                };
                // Compressed Chinese pages can spend longer in scalar validation
                // than in decompression. Keep strict validation on every page,
                // including misses. The rare error path preserves the original
                // diagnostics, with the failing byte offset.
                let raw = &self.scratch[..n];
                let text = simdutf8::basic::from_utf8(raw).or_else(|_| std::str::from_utf8(raw))?;
                if needle.contains(text) {
                    return Ok(Some(text.to_owned()));
                }
                if let Some(prev) = memo {
                    prev.clear();
                    prev.reserve_exact(b.len());
                    prev.extend_from_slice(b);
                }
                Ok(None)
            }
            _ => bail!("正文索引内容无效"),
        }
    }
}
// Optional OR predicates prevented SQLite from using entry_root_kind for a
// single directory. Cache at most eight statement shapes, always bind values.
fn pending_query(filters: names::Filters<'_>) -> (String, Vec<&str>) {
    let mut sql = String::from(
        "SELECT e.id,e.path,e.ext,e.mt,e.sz,CASE WHEN d.mt=e.mt AND d.sz=e.sz THEN d.err END,
                e.id IN cloud_names
           FROM entries e LEFT JOIN docs d ON d.path=e.path WHERE ",
    );
    let mut args = Vec::with_capacity(3);
    let kind = if filters.kind == "fixed" {
        sql.push_str("e.kind IN ('pdf','ofd') AND ");
        ""
    } else {
        filters.kind
    };
    for (clause, value) in [
        ("e.root=? AND ", filters.root),
        ("e.kind=? AND ", kind),
        ("e.ext=? AND ", filters.ext),
    ] {
        if !value.is_empty() {
            sql.push_str(clause);
            args.push(value);
        }
    }
    sql.push_str(
        "e.ext IN body_ext
         AND (e.sz<=50*1048576 OR NOT EXISTS(
            SELECT 1 FROM body_limits b WHERE b.ext=e.ext AND e.sz>b.max_bytes))
         AND e.kind!='folder' AND e.kind!='archive' AND e.kind!='image' AND e.kind!='other'
         AND (d.id IS NULL OR e.mt!=d.mt OR e.sz!=d.sz OR d.n=0)",
    );
    (sql, args)
}

impl Progress {
    fn push_indexed(&mut self, q: &str, item: Value) {
        if self.hits.len() != 0 {
            self.hits.push(item);
            return;
        }
        let body = item["text"].as_str().unwrap_or("");
        let name = item["name"].as_str();
        let evidence = competition::Evidence::new(q, body, name);
        self.head_bytes += body.len()
            + item["path"].as_str().map_or(0, str::len)
            + item["copies"].as_array().map_or(0, |copies| {
                copies
                    .iter()
                    .map(|c| c["path"].as_str().map_or(0, str::len))
                    .sum::<usize>()
            });
        self.head.push((evidence, item));
        if self.head.len() >= competition::WINDOW || self.head_bytes >= 2 * 1024 * 1024 {
            self.publish_head();
        }
    }
    fn publish_head(&mut self) {
        if !self.head.is_empty() {
            competition::order(&mut self.head);
            for (_, item) in std::mem::take(&mut self.head) {
                self.hits.push(item);
            }
        }
    }
}

impl Job {
    fn cancel(&self) {
        self.stop.store(true, SeqCst);
        if let Some((gate, wake)) = &self.idle {
            let _lock = gate.lock().unwrap();
            wake.notify_one();
        }
    }
    // Only auto-typed searches wait before opening non-indexed files.
    // This runs after indexed hits were published and the reader released.
    // Cancellation wakes the scan immediately, without polling or another worker.
    fn wait_before_files(&self) {
        if let Some((gate, wake)) = &self.idle {
            if let Some(left) = Duration::from_millis(400).checked_sub(self.start.elapsed()) {
                let _wait = wake
                    .wait_timeout_while(gate.lock().unwrap(), left, |_| !self.stopped())
                    .unwrap();
            }
        }
    }
    fn stopped(&self) -> bool {
        self.stop.load(SeqCst)
    }
    fn view(&self, v: &Value) -> Result<Value> {
        let (limit, offset) = page(v);
        let mut s = self.state.lock().map_err(|_| anyhow::anyhow!("全文查询状态异常，请重新搜索"))?;
        s.publish_head();
        s.hits.publish(&self.query);
        let mut result = json!({"scan":self.id,"ms":s.finished.unwrap_or_else(||self.start.elapsed().as_millis()),"total":s.hits.len(),"done":s.done,"planned":s.planned,"finished":s.finished.is_some(),"note":s.note,"errors":s.errors,"skipped":s.reasons.skipped(),"reasons":s.reasons});
        result["items"] = Value::Array(s.hits.read(offset, limit)?);
        Ok(result)
    }
    fn run(
        &self,
        path: &Path,
        readers: &search::Readers,
        q: &str,
        filters: names::Filters<'_>,
        scope: scope::BodyTypes,
        squash_duplicates: bool,
    ) -> Result<()> {
        if self.stopped() {
            return Ok(());
        }
        let mut needle = Literal::new(q);
        let mut bridge = Bridge::new(q);
        let (pending, online_only) = search::with_reader(path, readers, |reader| {
            let db = reader.names.connection();
            let _interrupt = Interrupt::install(db, self.stop.clone());
            let tx = db.unchecked_transaction()?;
            self.state.lock().unwrap().note = "正在查询已收录的正文".into();
            // A user may have millions of name-only entries. Publish indexed
            // hits first. The exact same snapshot is used for temporary work.
            {
                let mut group = duplicates::Groups::for_hits(squash_duplicates);
                persisted(&tx, q, filters, &mut needle, Some(self), usize::MAX, &mut group)?;
            }
            if self.indexed_only || self.stopped() {
                return Ok((Vec::new(), 0));
            }
            let key = Coverage {
                version: tx.pragma_query_value(None, "data_version", |r| r.get(0))?,
                scope,
                root: filters.root.to_owned(),
                kind: filters.kind.to_owned(),
                ext: filters.ext.to_owned(),
            };
            if let Some((old, online)) = &reader.covered {
                if old == &key {
                    return Ok((Vec::new(), *online));
                }
            }
            self.state.lock().unwrap().note = "正在检查未收录正文的文件".into();
            let (sql, args) = pending_query(filters);
            let mut st = tx.prepare_cached(&sql)?;
            let mut rows = st.query(rusqlite::params_from_iter(args))?;
            let mut pending = Vec::new();
            let mut online_only = 0usize;
            while let Some(r) = rows.next()? {
                if self.stopped() {
                    return Ok((Vec::new(), 0));
                }
                let ext = r.get_ref(2)?.as_str()?;
                if parser::supported(ext) && scope.includes(ext) {
                    // No path allocation or per-file I/O for known placeholders.
                    if r.get::<_, bool>(6)? {
                        online_only += 1;
                        continue;
                    }
                    let size: i64 = r.get(4)?;
                    let known = if size == 0 {
                        Some(Reason::Empty)
                    } else {
                        r.get_ref(5)?.as_str().ok().map(Reason::from_message)
                    };
                    pending.push((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(3)?,
                        size,
                        known,
                    ));
                }
            }
            if pending.is_empty() && !self.stopped() {
                reader.covered = Some((key, online_only));
            }
            Ok((pending, online_only))
        })?;
        if self.stopped() {
            return Ok(());
        }
        if !pending.is_empty() {
            self.wait_before_files();
            if self.stopped() {
                return Ok(());
            }
        }
        // Sort the already-owned candidates after releasing the read snapshot.
        // Avoid a second temporary SQL sort containing all paths.
        let mut pending = pending;
        pending.sort_unstable_by_key(|e| (std::cmp::Reverse(e.2), e.0));
        {
            let mut state = self.state.lock().unwrap();
            state.reasons.online_only = online_only;
            state.planned = pending.len() + online_only;
            state.done = online_only;
            state.note.clear();
        }
        for (id, path, mt, size, known) in pending {
            if self.stopped() {
                break;
            }
            let p = Path::new(&path);
            // Reuse deterministic exclusions only while both the indexed
            // and current file versions agree, including while paused.
            if let Some(
                reason @ (Reason::Empty
                | Reason::Locked
                | Reason::NeedsOcr
                | Reason::ExpansionLimit),
            ) = known
            {
                if scanner::local_stat(p).ok() == Some((mt, size)) {
                    let mut s = self.state.lock().unwrap();
                    s.reasons.record(reason);
                    s.done += 1;
                    continue;
                }
            }
            let mut hit = None;
            let mut previous = None::<(String, String)>;
            let mut pos = 0usize;
            let result = catch_unwind(AssertUnwindSafe(|| {
                ensure!(
                    scanner::local_stat(p)? == (mt, size),
                    "文件已更改，等待刷新"
                );
                parser::stream(p, &mut |loc, text| {
                    ensure!(!self.stopped(), "取消");
                    let mut matched = None;
                    if let (Some(b), Some((place, mut left))) = (&bridge, previous.take()) {
                        if place == loc && b.verify(&mut left, &text, &mut needle) {
                            matched = Some((pos - 1, left));
                        }
                    }
                    if matched.is_none() && needle.contains(&text) {
                        matched = Some((pos, text));
                    } else if matched.is_none() {
                        if let Some(b) = &mut bridge {
                            if b.probe.contains(&text)
                                && Bridge::eligible(&store::ext(p), &loc, &text)
                            {
                                previous = Some((loc.clone(), text));
                            }
                        }
                    }
                    if let Some((start, text)) = matched {
                        hit = Some(
                            json!({"id":-id,"name":p.file_name().unwrap_or_default().to_string_lossy(),"path":path,"ext":store::ext(p),"count":pos+2,"pos":start,"loc":loc,"text":text,"source":"临时全文"}),
                        );
                        bail!("已找到")
                    }
                    pos += 1;
                    Ok(())
                })
            }));
            if self.stopped() {
                break;
            }
            let mut s = self.state.lock().unwrap();
            if let Some(item) = hit {
                s.hits.push(item)
            } else {
                let reason = match result {
                    Ok(Ok(())) => None,
                    Ok(Err(e)) => Some(
                        if e.downcast_ref::<std::io::Error>().is_some_and(|x| {
                            matches!(
                                x.kind(),
                                std::io::ErrorKind::NotFound
                                    | std::io::ErrorKind::PermissionDenied
                                    | std::io::ErrorKind::WouldBlock
                            )
                        }) {
                            Reason::Unavailable
                        } else {
                            Reason::from_message(&format!("{e:#}"))
                        },
                    ),
                    Err(_) => Some(Reason::Other),
                };
                if let Some(reason) = reason {
                    s.reasons.record(reason);
                    if matches!(reason, Reason::Format | Reason::Unavailable | Reason::Other) {
                        s.errors += 1;
                    }
                }
            }
            s.done += 1;
        }
        Ok(())
    }
}

/// Hybrid ranking uses exactly the same literal verification as full-text
/// search. Keep only the first verified chunk ID of each matching file.
#[cfg(test)]
pub(crate) fn exact_ids(
    db: &Connection,
    q: &str,
    root: &str,
    kind: &str,
    limit: usize,
) -> Result<Vec<(i64, i64)>> {
    exact_grouped(
        db,
        q,
        names::Filters {
            root,
            kind,
            ext: "",
        },
        limit,
        &mut duplicates::Groups::default(),
    )
}
#[cfg(test)]
pub(crate) fn exact_grouped(
    db: &Connection,
    q: &str,
    filters: names::Filters<'_>,
    limit: usize,
    group: &mut duplicates::Groups,
) -> Result<Vec<(i64, i64)>> {
    let q = q.to_ascii_lowercase();
    let mut needle = Literal::new(&q);
    persisted(db, &q, filters, &mut needle, None, limit, group)
}

// Match the writer's token boundaries. In particular 年AB and “AB are
// guaranteed to start a new token, but µAB, AAB and query edges are not.
fn cjk(c: char) -> bool {
    matches!(c as u32, 0x3400..=0x9fff | 0x20000..=0x323af | 0x3040..=0x30ff | 0xf900..=0xfaff)
}

fn cjk_terms(q: &str) -> String {
    store::terms(q, true)
        .into_iter()
        .filter(|w| w.chars().all(cjk))
        .map(|w| format!("\"{w}\""))
        .collect::<Vec<_>>()
        .join(" AND ")
}

// Choose one additional ASCII token guaranteed by the literal. Exact
// tokens are cheap, even with a single digit e.g. 年9月. For an unfinished
// suffix after an explicit separator (e.g. :ZY) use an FTS5 prefix. Never
// require AB to be a token at the start of a query: CABINET must match.
// Only quote ASCII alphanumerics. Tokens longer than the writer's 80-byte
// cap, adjacent non-CJK Unicode letters and unbounded starts stay literal.
fn word_anchor(q: &str) -> Option<String> {
    let mut prev = None;
    let mut best = None::<&str>;
    for (i, ch) in q.char_indices() {
        if !cjk(ch) && ch.is_alphanumeric() {
            continue;
        }
        if let Some(start) = prev {
            let word: &str = &q[start..i];
            if (1..=80).contains(&word.len())
                && word.bytes().all(|b| b.is_ascii_alphanumeric())
                && best.is_none_or(|w| word.len() > w.len())
            {
                best = Some(word);
            }
        }
        prev = Some(i + ch.len_utf8());
    }
    if let Some(word) = best {
        return Some(format!("\"{word}\""));
    }
    let suffix = &q[prev?..];
    // Prefer the existing trigram plan on longer suffixes. Prefix expansion
    // of one character can visit almost the whole dictionary.
    (suffix.len() == 2 && suffix.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then(|| format!("\"{suffix}\"*"))
}

#[cfg(any(test, windows))]
pub(super) fn needs_literal_scan(db: &Connection, q: &str) -> bool {
    q.chars().count() <= parser::OVERLAP + 1
        && cjk_terms(q).is_empty()
        && store::identifier_query(q).is_empty()
        && word_anchor(q).is_none()
        && !(perch_index::pair_query(q).is_some() && store::has_pairs(db).unwrap_or(false))
}

fn postings(db: &Connection, q: &str) -> Result<(&'static str, String)> {
    let mut expr = cjk_terms(q);
    // A common label such as 任务编号 can match every page. Prefer a selective
    // identifier for mixed queries when its index is complete. A bounded probe
    // avoids substituting a common year for a more discriminating CJK phrase.
    // Both paths still verify the full original literal in document order.
    let mixed = !expr.is_empty() && q.bytes().any(|b| b.is_ascii_alphanumeric());
    let ascii = if expr.is_empty() || mixed {
        store::identifier_query(q)
    } else {
        String::new()
    };
    // Sample only a bounded prefix. More than 128 identifier postings
    // can still be far more selective than a single common character.
    // Prefer the identifier only if its first 129 hits cover at least
    // twice the rowid range. A poor estimate changes cost, never recall.
    let ascii_end = if mixed && !ascii.is_empty() {
        db.prepare_cached("SELECT rowid FROM tri WHERE tri MATCH ? ORDER BY rowid LIMIT 1 OFFSET 128")?
            .query_row([&ascii], |r| r.get::<_, i64>(0)).optional()?
    } else {
        None
    };
    if !ascii.is_empty() && ascii_end.is_none() {
        return Ok(("tri", ascii));
    }
    if expr.is_empty() || (mixed && q.chars().count() <= 12) {
        if let Some(word) = word_anchor(q) {
            if !expr.is_empty() {
                expr.push_str(" AND ");
            }
            expr.push_str(&word);
        }
    }
    if let Some(end) = ascii_end.filter(|_| q.chars().count() <= 12) {
        if let Some(other) = db.prepare_cached(
            "SELECT rowid FROM ft WHERE ft MATCH ? ORDER BY rowid LIMIT 1 OFFSET 128"
        )?.query_row([&expr], |r| r.get::<_, i64>(0)).optional()? {
            if end > other {
                let start: i64 = db.prepare_cached("SELECT id FROM c ORDER BY id LIMIT 1")?
                    .query_row([], |r| r.get(0)).optional()?.unwrap_or(0);
                if end.saturating_sub(other) >= other.saturating_sub(start) {
                    return Ok(("tri", ascii));
                }
            }
        }
    }
    if expr.is_empty() {
        if let Some(pair) = perch_index::pair_query(q) {
            if store::has_pairs(db)? {
                return Ok(("tri", pair));
            }
        }
    }
    Ok(("ft", expr))
}

// A small folder can have fewer *total* chunks than a common term has
// matches across the library. Use the existing docs(root) + c(d,pos)
// indexes in that case. Probe limits only guide the plan. No sampling
// limit appears in the eventual search or in the result ordering.
fn prefer_root_chunks(
    db: &Connection,
    root: &str,
    table: &'static str,
    expr: &str,
) -> Result<bool> {
    if root.is_empty() || table != "ft" || expr.ends_with('*') {
        return Ok(false);
    }
    // Avoid probing a folder for rare literals with a cheap posting list.
    if !expr.is_empty() && !db.prepare_cached(
        "SELECT 1 FROM ft WHERE ft MATCH ? LIMIT 1 OFFSET 128"
    )?.exists([expr])? {
        return Ok(false);
    }
    // Bound empty/error documents too. Count real chunk IDs using the
    // covering index so an outdated docs.n cannot inflate the working set.
    if db.prepare_cached("SELECT 1 FROM docs WHERE root=? LIMIT 1 OFFSET 512")?
        .exists([root])?
    {
        return Ok(false);
    }
    let chunks: i64 = db.prepare_cached(
        "SELECT count(*) FROM (SELECT x.id FROM docs src
           CROSS JOIN c x ON x.d=src.id WHERE src.root=? LIMIT 2049)"
    )?.query_row([root], |r| r.get(0))?;
    if chunks > 2048 {
        return Ok(false);
    }
    if expr.is_empty() || chunks == 0 {
        return Ok(true);
    }
    // Scanning a folder can involve decompression of non-postings. Require
    // enough avoided joins to justify this. Never expand a prefix twice.
    Ok(db.prepare_cached(
        "SELECT 1 FROM ft WHERE ft MATCH ? LIMIT 1 OFFSET ?"
    )?.exists(params![expr, 6 * chunks])?)
}

fn persisted(
    db: &Connection,
    q: &str,
    filters: names::Filters<'_>,
    needle: &mut Literal<'_>,
    job: Option<&Job>,
    limit: usize,
    group: &mut duplicates::Groups,
) -> Result<Vec<(i64, i64)>> {
    let result = walk(db, q, filters, needle, job, limit, group, None);
    if let Some(job) = job {
        job.state.lock().unwrap().publish_head();
    }
    result
}

pub(super) fn ranked_hits(
    db: &Connection,
    q: &str,
    filters: names::Filters<'_>,
    limit: usize,
    group: &mut duplicates::Groups,
) -> Result<Vec<(competition::Evidence, (i64, i64))>> {
    let mut pool = Vec::new();
    let mut needle = Literal::new(q);
    walk(
        db,
        q,
        filters,
        &mut needle,
        None,
        limit,
        group,
        Some(&mut pool),
    )?;
    competition::order(&mut pool);
    pool.truncate(limit);
    Ok(pool)
}

#[allow(clippy::too_many_arguments)]
fn walk(
    db: &Connection,
    q: &str,
    filters: names::Filters<'_>,
    needle: &mut Literal<'_>,
    job: Option<&Job>,
    limit: usize,
    group: &mut duplicates::Groups,
    mut ranked: Option<&mut Vec<(competition::Evidence, (i64, i64))>>,
) -> Result<Vec<(i64, i64)>> {
    let mut pairs = Vec::new();
    if limit == 0 {
        return Ok(pairs);
    }
    let mut bridge = Bridge::new(q);
    let prefix = bridge.as_ref().map_or(q, |b| b.prefix);
    let short = bridge.is_none() && q.chars().count() <= 12;
    let mixed::Plan { table, expr, intersect } = mixed::plan(db, prefix, short)?;
    let alternate = match &bridge {
        Some(b) => b.selective_window(db, q, table, &expr)?,
        None => None,
    };
    let by_root = short && prefer_root_chunks(db, filters.root, table, &expr)?;
    let intersect = intersect.filter(|_| !by_root);
    let original_ft = (by_root && !expr.is_empty()).then(|| expr.clone());
    let from_hint;
    let (from, filter, cursor, expr) = if let Some((table, terms)) = alternate {
        // The alternate window is wholly in either chunk. Include its
        // predecessor as a possible start and restore document order.
        // The same read snapshot bounds this UNION to 2 * 128 rows.
        from_hint = format!(
            "(SELECT rowid AS id FROM {table} WHERE {table} MATCH ?1
              UNION SELECT p.id FROM {table}
              CROSS JOIN c x ON x.id={table}.rowid
              CROSS JOIN c p ON p.d=x.d AND p.pos=x.pos-1 AND p.loc=x.loc
              WHERE {table} MATCH ?1) hits CROSS JOIN readable c ON c.id=hits.id"
        );
        (from_hint.as_str(), "1", "hits.id", terms)
    } else if by_root {
        // Sorting integer IDs via IN restores the same order as the global
        // cursor even for interleaved imports. Keep the normal stamp, scope,
        // type, deduplication, and literal checks, and never sort payloads.
        (
            "readable c",
            "?1='' AND c.id IN (SELECT x.id FROM docs src
              CROSS JOIN c x ON x.d=src.id WHERE src.root=?2)",
            "c.id",
            String::new(),
        )
    } else if intersect.is_some() {
        (mixed::JOIN, "1", "hits.id", expr)
    } else if table == "tri" {
        (
            "tri JOIN readable c ON c.id=tri.rowid",
            "tri MATCH ?1",
            "tri.rowid",
            expr,
        )
    } else if expr.is_empty() {
        ("readable c", "?1=''", "c.id", expr)
    } else {
        (
            "ft JOIN readable c ON c.id=ft.rowid",
            "ft MATCH ?1",
            "ft.rowid",
            expr,
        )
    };
    // A search displays just the first match per file. Long reports often
    // repeat the same heading on every page. Seek past the rest once a
    // match is verified, keeping FTS and ordinary scans in rowid order.
    // store::put inserts all chunks for a document in position order in
    // one transaction. The seek bound is checked before skipping any IDs.
    // Prefix and pair cursors would reopen a whole range of postings
    // on every restart. Keep them streaming across long documents.
    let seekable = !by_root && intersect.is_none() && !expr.ends_with('*') && !expr.contains(" OR ");

    // A weak short posting can cover hundreds of chunks in one report.
    // Validate the live document once per run on the same read snapshot.
    // The cursor still walks every chunk in exactly the original order.
    // No proof is kept after the operation or reused for another document.
    let compact =
        short && filters.root.is_empty() && filters.kind.is_empty() && filters.ext.is_empty();
    let joined_sql = || {
        format!(
            "SELECT c.d,c.pos,c.body,c.loc,{cursor},d.n,d.name,d.path,d.ext
         FROM {from} JOIN selected_docs d ON d.id=c.d
         JOIN entries e ON e.path=d.path AND e.mt=d.mt AND e.sz=d.sz
         WHERE {filter} AND (?2='' OR d.root=?2)
         AND (?3='' OR d.kind=?3 OR (?3='fixed' AND d.kind IN ('pdf','ofd')))
         AND (?4='' OR d.ext=?4) AND {cursor}>?5 ORDER BY {cursor}"
        )
    };
    let sql = if compact {
        let bound = if intersect.is_some() { "?5" } else { "?2" };
        format!(
            "SELECT c.d,c.pos,c.body,c.loc,{cursor}
                 FROM {from} WHERE {filter} AND {cursor}>{bound} ORDER BY {cursor}"
        )
    } else {
        joined_sql()
    };
    let mut current = compact
        .then(|| db.prepare_cached("SELECT n FROM current_docs WHERE id=?"))
        .transpose()?;
    let mut details = (compact && job.is_some())
        .then(|| db.prepare_cached("SELECT name,path,ext FROM docs WHERE id=?"))
        .transpose()?;
    let mut checked = None;
    let mut count: Option<i64> = None;
    let (mut seen, mut runs, mut prev) = (0, 0, None);
    let mut inline_misses = 0;
    let mut last_match = None;
    let mut st = db.prepare_cached(&sql)?;
    let mut last = db.prepare_cached("SELECT id FROM c WHERE d=? AND pos=?")?;
    let mut after = 0_i64;
    let mut matched = HashSet::new();
    let mut reader = Reader::default();
    // Exact token postings can nominate a document beyond thousands of
    // accidental substring matches or a better page within the same file.
    // No signal is taken on trust: check scope, stamp, bytes and both edges
    // before the normal substring walk. A bounded hint is never a filter.
    if (job.is_some() || ranked.is_some())
        && (3..=64).contains(&q.len())
        && q.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        let mut exact = db.prepare_cached(
            "SELECT c.d,c.pos,c.body,c.loc,c.id,d.n,d.name,d.path,d.ext
             FROM (SELECT rowid AS cid FROM ft WHERE ft MATCH ?1 ORDER BY rowid LIMIT 256) hint
             CROSS JOIN readable c ON c.id=hint.cid
             CROSS JOIN selected_docs d ON d.id=c.d
             CROSS JOIN entries e ON e.path=d.path AND e.mt=d.mt AND e.sz=d.sz
             WHERE (?2='' OR d.root=?2)
             AND (?3='' OR d.kind=?3 OR (?3='fixed' AND d.kind IN ('pdf','ofd')))
             AND (?4='' OR d.ext=?4) ORDER BY hint.cid",
        )?;
        let mut tokens = exact.query(params![
            format!("\"{q}\""),
            filters.root,
            filters.kind,
            filters.ext
        ])?;
        while let Some(row) = tokens.next()? {
            if job.is_some_and(Job::stopped) {
                return Ok(pairs);
            }
            let id: i64 = row.get(0)?;
            if matched.contains(&group.key(id)) {
                continue;
            }
            let Some(text) = reader.matching(row.get_ref(2)?, needle)? else {
                continue;
            };
            if !competition::title_whole(q, &text)
                || !matched.insert(group.resolve(db, filters, id)?)
            {
                continue;
            }
            if let Some(pool) = ranked.as_mut() {
                pool.push((
                    competition::Evidence::new(q, &text, None),
                    (id, row.get(4)?),
                ));
            } else if let Some(job) = job {
                let mut item = json!({"id":id,"pos":row.get::<_,i64>(1)?,"loc":row.get::<_,String>(3)?,
                    "count":row.get::<_,i64>(5)?,"name":row.get::<_,String>(6)?,
                    "path":row.get::<_,String>(7)?,"ext":row.get::<_,String>(8)?,
                    "text":text,"source":"全文索引"});
                group.attach(db, id, &mut item)?;
                job.state.lock().unwrap().push_indexed(q, item);
            }
            if matched.len() >= 80 {
                break;
            }
        }
    }
    loop {
        let mut rows = if let Some(tri) = &intersect {
            st.query(params![expr, filters.root, filters.kind, filters.ext, after, tri])?
        } else if current.is_some() {
            st.query(params![expr, after])?
        } else {
            st.query(params![
                expr,
                filters.root,
                filters.kind,
                filters.ext,
                after
            ])?
        };
        let mut seek = None;
        let mut switch = false;
        while let Some(r) = rows.next()? {
            if job.is_some_and(Job::stopped) {
                return Ok(pairs);
            }
            let id: i64 = r.get(0)?;
            // Sparse hits (e.g. one short note per file) gain little from
            // adjacent reuse. Revert once to a set join if the first 128
            // rows span at least 96 runs, unless the inline byte check
            // already prunes many of them. Always replay this row in the
            // new plan so even a boundary match is retained.
            if current.is_some() && seen < 128 {
                seen += 1;
                if prev.replace(id) != Some(id) {
                    runs += 1;
                }
                if seen == 128 && runs >= 96 && inline_misses < 32 {
                    seek = Some(r.get::<_, i64>(4)? - 1);
                    switch = true;
                    break;
                }
            }
            // Consecutive rows often repeat an already accepted heading.
            if last_match == Some(id) {
                continue;
            }
            // In a short query, an inline table cell already returned by
            // SQLite may disqualify itself with just a byte comparison.
            // Skip per-document lookups on those definite misses. Never
            // emit a match or decode a blob before scope and stamp checks.
            let plain = if current.is_some() {
                if let rusqlite::types::ValueRef::Text(t) = r.get_ref(2)? {
                    if !needle.contains_plain(t) {
                        if seen < 128 {
                            inline_misses += 1;
                        }
                        continue;
                    }
                    Some(t)
                } else {
                    None
                }
            } else {
                None
            };
            // Ranked retrieval is bounded. Loading a map of *all* duplicate
            // documents here could be far costlier than 640 point probes.
            if ranked.is_none() {
                group.promote_if_broad(db, filters, &mut matched)?;
            }
            let key = group.key(id);
            if matched.contains(&key) {
                continue;
            }
            if let Some(st) = current.as_mut() {
                if checked != Some(id) {
                    count = st.query_row([id], |r| r.get(0)).optional()?;
                    checked = Some(id);
                }
                if count.is_none() {
                    continue;
                }
            }
            let candidate = match (plain, &mut bridge) {
                (Some(t), _) => Some(String::from_utf8_lossy(t).into_owned()),
                (_, Some(b)) => reader.matching(r.get_ref(2)?, &mut b.probe)?,
                (_, None) => match reader.matching(r.get_ref(2)?, needle) {
                    Ok(hit) => hit,
                    Err(error) => {
                        // A folder scan can visit rows the original posting
                        // list would never touch. Report corrupt payloads on
                        // the same candidates as the global plan, not more.
                        if let Some(terms) = &original_ft {
                            let chunk: i64 = r.get(4)?;
                            if !db
                                .prepare_cached("SELECT 1 FROM ft WHERE ft MATCH ? AND rowid=?")?
                                .exists(params![terms, chunk])?
                            {
                                continue;
                            }
                        }
                        return Err(error);
                    }
                },
            };
            let Some(mut text) = candidate else {
                continue;
            };
            let pos: i64 = r.get(1)?;
            let n = match count {
                Some(n) => n,
                None => r.get(5)?,
            };
            if let Some(b) = &bridge {
                if !needle.contains(&text) {
                    let loc: String = r.get(3)?;
                    if n - pos <= 1
                        || !Bridge::eligible(&r.get::<_, String>(8)?, &loc, &text)
                        || !b.indexed(db, id, pos, &loc, &mut text, needle)?
                    {
                        continue;
                    }
                }
            }
            // Defer the hash lookup until the complete literal is verified.
            // Candidates with only a token overlap never trigger a group read.
            if !matched.insert(group.resolve(db, filters, id)?) {
                continue;
            }
            last_match = Some(id);
            let chunk_id: i64 = r.get(4)?;
            if let Some(job) = job {
                let (name, path, ext): (String, String, String) = match details.as_mut() {
                    Some(st) => {
                        st.query_row([id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                    }
                    None => (r.get(6)?, r.get(7)?, r.get(8)?),
                };
                let mut item = json!({"id":id,"pos":pos,"loc":r.get::<_,String>(3)?,"count":n,
                    "name":name,"path":path,"ext":ext,"text":text,"source":"全文索引"});
                group.attach(db, id, &mut item)?;
                job.state.lock().unwrap().push_indexed(q, item);
            } else if let Some(pool) = ranked.as_mut() {
                let ev = competition::Evidence::new(q, &text, None);
                pool.push((ev, (id, chunk_id)));
                if pool.len() >= competition::WINDOW {
                    return Ok(pairs);
                }
            } else {
                pairs.push((id, chunk_id));
                if pairs.len() >= limit {
                    return Ok(pairs);
                }
            }
            if seekable && n - pos > if expr.is_empty() { 8 } else { 80 } {
                let end = chunk_id + n - 1 - pos;
                if last
                    .query_row(params![id, n - 1], |x| x.get::<_, i64>(0))
                    .optional()?
                    == Some(end)
                {
                    seek = Some(end);
                    break;
                }
            }
        }
        if switch {
            drop(rows);
            st = db.prepare_cached(&joined_sql())?;
            current = None;
            details = None;
            count = None;
        }
        if let Some(next) = seek {
            after = next
        } else {
            break;
        }
    }
    Ok(pairs)
}
impl Scans {
    pub fn clear(&self) {
        self.reserve();
    }
    // Invalidate queued requests when the user types a new query or hides
    // the view. The two UI workers can otherwise start the old query last.
    pub fn reserve(&self) -> usize {
        let mut live = self.live.lock().unwrap();
        let token = self.next.fetch_add(1, SeqCst).wrapping_add(1);
        let old = live.take();
        drop(live);
        if let Some(job) = old {
            job.cancel()
        }
        token
    }
    pub fn ticket(&self, id: usize) -> Ticket {
        Ticket {
            next: self.next.clone(),
            id,
        }
    }
    pub fn valid(&self, token: usize) -> bool {
        self.next.load(SeqCst) == token
    }
    pub fn start(
        &self,
        a: &App,
        v: &Value,
        token: usize,
        filters: names::Filters<'_>,
    ) -> Result<Value> {
        let q = string(v, "q")?.trim().to_ascii_lowercase();
        ensure!(
            !q.is_empty() && q.chars().count() <= 512,
            "请输入 1 到 512 个字符"
        );
        let root = filters.root.to_owned();
        let kind = filters.kind.to_owned();
        let ext = filters.ext.to_owned();
        let (scope, squash_duplicates) = {
            let settings = a.settings.lock().unwrap();
            (settings.body_types, settings.squash_duplicates)
        };
        let path = a.path.clone();
        let readers = a.names_reader.clone();
        let job = Arc::new(Job {
            id: token,
            query: q.clone(),
            start: Instant::now(),
            stop: Arc::new(AtomicBool::new(false)),
            indexed_only: v["indexedOnly"].as_bool() == Some(true),
            idle: (v["typing"] == true && v["indexedOnly"] != true).then(Default::default),
            state: Mutex::new(Progress::default()),
        });
        let work = job.clone();
        let lane = a.foreground.clone();
        {
            let mut live = self.live.lock().unwrap();
            ensure!(self.valid(token), "查询已结束");
            self.worker.submit(move || {
                let res = catch_unwind(AssertUnwindSafe(|| {
                    if work.stopped() {
                        return Ok(());
                    }
                    let _reader = lane.enter(80);
                    work.run(
                        &path,
                        &readers,
                        &q,
                        names::Filters {
                            root: &root,
                            kind: &kind,
                            ext: &ext,
                        },
                        scope,
                        squash_duplicates,
                    )
                }));
                let mut s = work.state.lock().unwrap_or_else(|e| e.into_inner());
                s.note = match res {
                    _ if work.stopped() => "已取消，保留当前结果".into(),
                    Ok(Ok(())) if work.indexed_only => "仅查索引，未临时读取其他文件。".into(),
                    Ok(Ok(())) => s.reasons.summary(),
                    Ok(Err(e)) => format!("全文查询中断。{e:#}"),
                    Err(_) => "全文查询出现异常".into(),
                };
                s.finished = Some(work.start.elapsed().as_millis());
            })?;
            *live = Some(job.clone());
        }
        job.view(v)
    }
    pub fn get(&self, v: &Value, stop: bool) -> Result<Value> {
        let id = v["scan"].as_u64().unwrap_or(0) as usize;
        let job = self.live.lock().unwrap().clone();
        if let Some(job) = job.filter(|j| j.id == id) {
            if stop {
                job.cancel()
            }
            return job.view(v);
        }
        Ok(
            json!({"scan":id,"finished":true,"done":0,"planned":0,"errors":0,"ms":0,"total":0,"items":[],"note":"查询已结束"}),
        )
    }
}

pub fn preview(db: &Connection, v: &Value) -> Result<Value> {
    let id = v["entry"].as_i64().context("缺少文件编号")?;
    let pos = v["pos"].as_u64().unwrap_or(0).min(i64::MAX as u64) as usize;
    let (path, doc, stored): (String, Option<i64>, i64) = db
        .query_row(
            "SELECT e.path,d.id,e.sz FROM entries e LEFT JOIN docs d
             ON d.path=e.path AND d.mt=e.mt AND d.sz=e.sz AND d.n>0 WHERE e.id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .context("资料已更新，请重新搜索")?;
    if let Some(expected) = v["expectedPath"].as_str() {
        ensure!(path == expected, "文件位置已更新，请重新搜索");
    }
    let p = Path::new(&path);
    store::require_local_entry(db, id)?;
    // A stale cache must also stay blocked if the source file has just shrunk.
    scope::check_size(db, p, stored.max(scanner::local_stat(p)?.1))?;
    if let Some(doc) = doc {
        return db
            .query_row(
                "SELECT c.loc,c.body,d.n FROM readable c JOIN docs d ON d.id=c.d WHERE d.id=? AND c.pos=?",
                params![doc, pos],
                |r| Ok(json!({
                    "pos": pos,
                    "loc": r.get::<_,String>(0)?,
                    "text": store::decode(r.get_ref(1)?)?,
                    "count": r.get::<_, usize>(2)?,
                    "countExact": true
                })),
            )
            .context("已到文末");
    }
    let mut seen = 0usize;
    let mut hit = None;
    let res = catch_unwind(AssertUnwindSafe(|| {
        parser::stream(Path::new(&path), &mut |loc, text| {
            if seen == pos {
                hit = Some(json!({"loc":loc,"text":text,"pos":pos}))
            }
            seen += 1;
            ensure!(seen <= pos + 1, "已读到下一段");
            Ok(())
        })
    }))
    .map_err(|_| anyhow::anyhow!("此文件不能预览"))?;
    if seen <= pos + 1 {
        res?
    }
    let mut item = hit.context("已到文末")?;
    // Streaming reads stop after one lookahead chunk. Only reaching EOF
    // establishes the denominator shown in the two preview controls.
    item["count"] = json!(seen);
    item["countExact"] = json!(seen == pos + 1);
    Ok(item)
}

#[cfg(test)]
mod literal_tests {
    use super::*;
    use rusqlite::types::ValueRef;

    #[test]
    fn directory_coverage_uses_existing_index_and_keeps_placeholders() -> Result<()> {
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        db.execute_batch(
            "INSERT INTO roots(path) VALUES('a''b'),('other');
            INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials)
            VALUES(1,'a''b','p1','a.txt','txt','text',1,1,'',''),
                  (2,'other','p2','b.txt','txt','text',1,1,'',''),
                  (3,'a''b','p3','folder.txt','txt','folder',1,1,'',''),
                  (4,'a''b','p4','c.md','md','text',1,1,'','');
            INSERT INTO cloud_names(e) VALUES(1);",
        )?;
        for mask in 0..8 {
            let (sql, args) = pending_query(names::Filters {
                root: if mask & 1 != 0 { "a'b" } else { "" },
                kind: if mask & 2 != 0 { "text" } else { "" },
                ext: if mask & 4 != 0 { "txt" } else { "" },
            });
            let params = || rusqlite::params_from_iter(args.iter());
            if mask & 1 != 0 {
                let plan = db
                    .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?
                    .query_map(params(), |r| r.get::<_, String>(3))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                assert!(plan.iter().any(|line| line.contains("entry_root_kind")));
            }
            let mut ids = db
                .prepare_cached(&sql)?
                .query_map(params(), |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(6)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            ids.sort();
            let mut want = vec![(1, true)];
            if mask & 1 == 0 {
                want.push((2, false));
            }
            if mask & 4 == 0 {
                want.push((4, false));
            }
            assert_eq!(ids, want);
        }
        Ok(())
    }

    #[test]
    fn cancelling_long_sql_does_not_cancel_the_next_user_of_the_reader() -> Result<()> {
        let db = Connection::open_in_memory()?;
        let stop = Arc::new(AtomicBool::new(false));
        let sql = "WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<50000) SELECT max(i) FROM n";
        {
            let _guard = Interrupt::install(&db, stop.clone());
            stop.store(true, SeqCst);
            let err = db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_err();
            assert_eq!(
                err.sqlite_error_code(),
                Some(rusqlite::ErrorCode::OperationInterrupted)
            );
        }
        assert_eq!(db.query_row(sql, [], |r| r.get::<_, i64>(0))?, 50000);
        Ok(())
    }

    #[test]
    fn ranking_interrupt_is_local_to_each_window_and_connection_use() -> Result<()> {
        let db = Connection::open_in_memory()?;
        let window = Scans::default();
        let ticket = window.ticket(window.reserve());
        let sql = "WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<50000) SELECT max(i) FROM n";
        {
            let _guard = ticket.watch(&db);
            Scans::default().reserve();
            ticket.check()?;
            assert_eq!(db.query_row(sql, [], |r| r.get::<_, i64>(0))?, 50000);
            window.reserve();
            assert!(ticket.check().is_err());
            let err = db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_err();
            assert_eq!(
                err.sqlite_error_code(),
                Some(rusqlite::ErrorCode::OperationInterrupted)
            );
        }
        assert_eq!(db.query_row(sql, [], |r| r.get::<_, i64>(0))?, 50000);
        Ok(())
    }

    #[test]
    fn dictionary_frames_share_only_the_query_local_miss_cache() -> Result<()> {
        let mut reader=Reader::default();
        let mut needle=Literal::new("项目验收-ax_81");
        let base="评审计划、材料提交与复核，现场培训，设备采购申请表。工作记录、项目部月度进度归档，技术资料第六组和审核人员确认支付日期。";
        let mut encoder=perch_index::packing::Encoder::default();
        let absent=encoder.compress(base)?;
        let text=format!("{base} 项目验收-AX_81");
        let hit=encoder.compress(&text)?;
        assert!(perch_index::packing::encoded(&hit));
        for _ in 0..4 {
            assert!(reader.matching(ValueRef::Blob(&absent),&mut needle)?.is_none());
            assert_eq!(reader.matching(ValueRef::Blob(&hit),&mut needle)?,Some(text.clone()));
        }
        let plain=zstd::bulk::compress(text.as_bytes(),1)?;
        assert_eq!(reader.matching(ValueRef::Blob(&plain),&mut needle)?,Some(text));
        let mut broken=hit;
        *broken.last_mut().unwrap()^=1;
        assert!(reader.matching(ValueRef::Blob(&broken),&mut needle).is_err());
        Ok(())
    }

    #[test]
    fn folded_or_raw_matches_original_without_false_positives() -> Result<()> {
        let mut needle = Literal::new("数据-x9y");
        let mut reader = Reader::default();
        let misses = "数据-X9-YY 报告".repeat(64);
        let hit = format!("{misses} 数据-X9Y2026");
        let blob = zstd::bulk::compress(misses.as_bytes(), 1)?;
        let other = zstd::bulk::compress(hit.as_bytes(), 1)?;
        for _ in 0..4 {
            assert!(reader
                .matching(ValueRef::Blob(&blob), &mut needle)?
                .is_none());
            assert_eq!(
                reader
                    .matching(ValueRef::Blob(&other), &mut needle)?
                    .as_ref(),
                Some(&hit)
            );
            assert_eq!(
                reader
                    .matching(ValueRef::Text(hit.as_bytes()), &mut needle)?
                    .as_ref(),
                Some(&hit)
            );
        }
        assert!(reader
            .matching(ValueRef::Blob(b"not a frame"), &mut needle)
            .is_err());
        let mut bare = Literal::new("测试");
        assert!(bare.folded.is_none());
        assert!(bare.contains("工作区测试样本"));
        assert!(!bare.contains("测量 试验"));
        Ok(())
    }

    #[test]
    fn first_verified_chunk_not_first_gram_overlap_and_stale_rows_excluded() -> Result<()> {
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        db.execute("INSERT INTO roots(path) VALUES('demo')", [])?;
        let decoy = ("标题".into(), "测试和试题".repeat(30));
        let literal = ("正文".into(), "测试题 Pg-AbCdE727".repeat(30));
        for (i, rows) in [
            vec![decoy.clone()],
            vec![decoy.clone(), literal.clone(), literal.clone()],
            vec![literal.clone(); 96],
            vec![literal.clone()],
        ]
        .into_iter()
        .enumerate()
        {
            let path = format!("demo/资料{i}.txt");
            store::insert(&db, "demo", &path, 1, 2026, &rows, "")?;
            db.execute("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials) VALUES('demo',?1,?1,'txt','text',1,2026,'','')",[&path])?;
        }
        let positions = |q: &str| -> Result<Vec<(i64, i64)>> {
            exact_ids(&db, q, "demo", "text", 80)?
                .into_iter()
                .map(|(doc, id)| {
                    Ok((
                        doc,
                        db.query_row("SELECT pos FROM c WHERE id=?", [id], |r| r.get(0))?,
                    ))
                })
                .collect()
        };
        let expected = vec![(2, 1), (3, 0), (4, 0)];
        assert_eq!(positions("测试题")?, expected);
        assert_eq!(positions("cDe72")?, expected);
        assert_eq!(positions("测试题 Pg-AB")?, expected);
        assert_eq!(exact_ids(&db, "测试题", "", "", 1)?.len(), 1);
        assert!(exact_ids(&db, "测试题", "other", "", 80)?.is_empty());
        assert!(exact_ids(&db, "测试题", "", "word", 80)?.is_empty());
        db.execute("UPDATE entries SET mt=2 WHERE path='demo/资料1.txt'", [])?;
        assert_eq!(positions("测试题")?, vec![(3, 0), (4, 0)]);
        db.execute("DELETE FROM body_ext WHERE ext='txt'", [])?;
        assert!(positions("测试题")?.is_empty());
        Ok(())
    }
    #[test]
    fn expanded_document_limit_is_a_deterministic_skip() {
        let mut reasons = Reasons::default();
        reasons.record(Reason::from_message(&format!(
            "读取中止。{}。",
            parser::EXPANSION_LIMIT
        )));
        assert_eq!(reasons.skipped(), 1);
        assert_eq!(reasons.expansion_limit, 1);
        assert!(reasons.summary().contains(parser::EXPANSION_LIMIT));
    }
    #[test]
    fn short_word_acceleration_keeps_internal_and_midword_hits() -> Result<()> {
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        db.execute("INSERT INTO roots(path) VALUES('test')", [])?;
        let samples = [
            "开始 AB 12 末尾",
            "CABINET   A 2   début µAB ",
            "b 1,A:B w<qZ>期 ,9 8 7 6",
            "a AB CD EF 12 34 56 2026",
            "𠀚 AZ:AB/A. B😀 AB 尾",
            " aB,b AB     	Y 2 3?!",
        ];
        for (i, text) in samples.iter().enumerate() {
            let path = format!("test/{i}.txt");
            store::insert(&db, "test", &path, 1, 1, &[("loc".into(), text.to_string())], "")?;
        }
        db.execute_batch("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
            SELECT root,path,name,ext,kind,mt,sz,'','' FROM docs;")?;
        assert_eq!(postings(&db, " ab ")?, ("ft", "\"ab\"".into()));
        for q in ["AB", "AB ", " AB", "aµB ", "éAB ", "1 2 ", " 12 ", "测试", "2026"] {
            assert_eq!(needs_literal_scan(&db, q), postings(&db, q)?.1.is_empty(), "{q:?}");
        }
        for text in samples {
            let chars = text.chars().collect::<Vec<_>>();
            for window in chars.windows(4) {
                let q = window.iter().collect::<String>();
                let want = samples.iter().enumerate()
                    .filter(|(_, s)| s.to_ascii_lowercase().contains(&q.to_ascii_lowercase()))
                    .map(|(i, _)| i as i64 + 1)
                    .collect::<Vec<_>>();
                let got = exact_ids(&db, &q, "", "", 80)?.into_iter()
                    .map(|(id, _)| id).collect::<Vec<_>>();
                assert_eq!(got, want, "{q:?}");
                assert_eq!(needs_literal_scan(&db, &q), postings(&db, &q)?.1.is_empty());
            }
        }
        Ok(())
    }

    #[test]
    fn identifier_index_preserves_literal_hits() -> Result<()> {
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        db.execute("INSERT INTO roots(path) VALUES('test')", [])?;
        let mut chunks = vec![("A".to_owned(), "常规项目GD-2026-022".to_owned()); 300];
        chunks[0].1 = "合同#xY_B-2026-113/A+951.40".into();
        let file = "test/chunks.txt";
        store::insert(&db, "test", file, 1, 1, &chunks, "")?;
        db.execute("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials) VALUES('test',?1,?1,'txt','text',1,1,'','')",[file])?;
        for query in [
            "y_B-2",
            "026-113",
            "3/a+95",
            "951.40",
            "11",
            "/",
            "合同#xy_B",
            "合同#xy_B-2026-113",
            "常规项目GD-2026",
        ] {
            assert_eq!(exact_ids(&db, query, "", "", 5)?.len(), 1, "{query}");
        }
        assert!(exact_ids(&db, "026-118", "", "", 5)?.is_empty());
        db.execute("DELETE FROM docs", [])?;
        assert_eq!(
            db.query_row("SELECT count(*) FROM tri", [], |r| r.get::<_, i64>(0))?,
            0
        );
        Ok(())
    }
}

#[cfg(test)]
mod short_tests;

#[cfg(test)]
mod mixed_bench;
