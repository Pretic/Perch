use super::*;
use duplicates::Groups;
// All search modes share one idle, query-only connection. Simultaneous
// requests get independent snapshots and never wait for another query.
// No result set or read transaction is cached. The scanner expires this
// slot after 30 seconds of inactivity, without adding a background timer.
pub(super) struct Session {
    pub names: names::Reader,
    // Scope proof plus the number of deferred online-only documents.
    pub covered: Option<(ondemand::Coverage, usize)>,
}
pub(super) type Readers = Arc<Mutex<Option<(Instant, Session)>>>;
pub(super) fn with_reader<T>(
    path: &Path,
    pool: &Readers,
    read: impl FnOnce(&mut Session) -> Result<T>,
) -> Result<T> {
    let cached = pool.lock().unwrap().take();
    let mut reader = if let Some((_, old)) = cached {
        old
    } else {
        let db = store::connect(path)?;
        db.execute_batch("PRAGMA query_only=ON; PRAGMA cache_size=-4096")?;
        db.set_prepared_statement_cache_capacity(20);
        Session {
            names: names::Reader::new(db),
            covered: None,
        }
    };
    let result = read(&mut reader)?;
    if reader.names.connection().is_autocommit() {
        let previous = pool.lock().unwrap().replace((Instant::now(), reader));
        drop(previous);
    }
    Ok(result)
}

type Hits = Vec<(i64, i64)>;
const N: usize = 80;
struct Active<'a>(&'a App);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.searching.fetch_sub(1, SeqCst);
    }
}
const ORDERED_TITLES: &str = "SELECT hit.id,hit.name FROM docs hit
     CROSS JOIN current_docs d ON d.id=hit.id
     WHERE CASE WHEN ?6 THEN instr(lower(hit.name),lower(?1)) ELSE instr(hit.name,?1) END>0
       AND (?2='' OR d.root=?2) AND (?3='' OR d.kind=?3 OR (?3='fixed' AND d.kind IN ('pdf','ofd')))
       AND (?4='' OR d.ext=?4)
     ORDER BY length(hit.name),hit.mt DESC,hit.id LIMIT ?5 OFFSET ?7";

// Change only the representative of a verified, in-scope group. Never
// replace a title match by a body-only result, or lose a preview anchor.
// A bounded scan affects presentation only. It never limits retrieval.
fn choose_representatives(
    db: &Connection,
    q: &str,
    group: &Groups,
    hits: &mut [(i64, i64)],
) -> Result<()> {
    // A long literal can depend on the following chunk as well.
    if group.empty() || q.chars().count() > parser::OVERLAP + 1 {
        return Ok(());
    }
    let mut get = db.prepare_cached("SELECT path,name FROM docs WHERE id=?")?;
    let mut position = db.prepare_cached(
        "SELECT other.id FROM c JOIN c other ON other.d=? AND other.pos=c.pos
            AND other.h=c.h AND other.loc IS c.loc WHERE c.id=?",
    )?;
    for pair in hits {
        let (id, cid) = *pair;
        let siblings = group.siblings(id);
        if siblings.len() < 2 {
            continue;
        }
        let fetch = |r: &rusqlite::Row<'_>| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?));
        let (path, name) = get.query_row([id], fetch)?;
        let parent = path.rsplit_once(['/', '\\']).map(|x| x.0);
        if parent.is_none() {
            continue;
        }
        let title = name.to_ascii_lowercase().contains(q);
        for &alt in siblings.iter().filter(|&&x| x != id).take(32) {
            let (candidate, other) = get.query_row([alt], fetch)?;
            if candidate.rsplit_once(['/', '\\']).map(|x| x.0) != parent
                || !names::final_sibling(q, &name, &other)
                || (title
                    && (!other.to_ascii_lowercase().contains(q)
                        || competition::title_whole(q, &name)
                            != competition::title_whole(q, &other)))
            {
                continue;
            }
            let mapped = if cid == 0 {
                0
            } else if let Some(actual) = position
                .query_row(params![alt, cid], |r| r.get(0))
                .optional()?
            {
                actual
            } else {
                continue;
            };
            *pair = (alt, mapped);
            break;
        }
    }
    Ok(())
}

fn keyword(
    db: &Connection,
    q: &str,
    filters: names::Filters<'_>,
    group: &mut Groups,
) -> Result<Hits> {
    let folded = q.to_ascii_lowercase();
    let mut complete = HashSet::new();
    let mut hits = Vec::new();
    let mut strong = 0;
    let mut keys = HashMap::new();
    // Bundled SQLite lower() only folds ASCII letters. Chinese, numeric and
    // punctuation-only needles need no temporary lowercase copy of each title.
    let fold = q.bytes().any(|b| b.is_ascii_alphabetic());
    // Scan a narrow, ordered projection. Prove a row is current only after
    // a title match. Keep scope and copy resolution ahead of the final cap.
    let mut st = db.prepare_cached(if store::has_pairs(db)? && filters.root.is_empty() {
        ORDERED_TITLES
    } else {
        "SELECT id,name FROM current_docs
         WHERE CASE WHEN ?6 THEN instr(lower(name),lower(?1)) ELSE instr(name,?1) END > 0
           AND (?2='' OR root=?2) AND (?3='' OR kind=?3 OR (?3='fixed' AND kind IN ('pdf','ofd'))) AND (?4='' OR ext=?4)
         ORDER BY length(name),mt DESC,id LIMIT ?5 OFFSET ?7"
    })?;
    // Keep the normal top-k sort bounded. If duplicate titles fill that
    // window, continue from the exact same stable ordering and snapshot.
    // The fallback has no cap on the number of copies of one file.
    let cap = group.title_window(N);
    for (offset, limit) in [(0, cap as i64), (cap, -1)] {
        let mut rows = st.query(params![
            q,
            filters.root,
            filters.kind,
            filters.ext,
            limit,
            fold,
            offset
        ])?;
        let mut seen = 0;
        while let Some(row) = rows.next()? {
            seen += 1;
            let id = row.get(0)?;
            let whole = competition::title_whole(&folded, row.get_ref(1)?.as_str()?);
            if !whole && hits.len() >= N {
                continue;
            }
            let key = group.resolve(db, filters, id)?;
            if let Some(&i) = keys.get(&key) {
                // A later sibling may be the copy with the complete code.
                if whole && complete.insert(key) {
                    hits[i] = (id, 0);
                    strong += 1;
                }
            } else if hits.len() < N || whole {
                keys.insert(key, hits.len());
                hits.push((id, 0));
                if whole {
                    complete.insert(key);
                    strong += 1;
                }
            }
            if strong == N {
                break;
            }
        }
        if strong == N || seen < cap {
            break;
        }
    }
    // The exact lane only promotes verified phrases. A title matching copy
    // keeps its own ID and preview. Only map a verified hit to the same chunk.
    // The duplicate map may have promoted to bulk mode within the same snapshot.
    let good: HashSet<_> = hits
        .iter()
        .filter(|(id, _)| complete.contains(&group.key(*id)))
        .map(|&(id, _)| id)
        .collect();
    let body = ondemand::ranked_hits(db, &folded, filters, N, group)?;
    keys = hits
        .iter()
        .enumerate()
        .map(|(i, &(id, _))| (group.key(id), i))
        .collect();
    let mut parts = HashSet::new();
    let titles = hits.len();
    let one_chunk = folded.chars().count() <= parser::OVERLAP + 1;
    for (ev, (doc, chunk)) in body {
        if !ev.strength.whole {
            parts.insert(group.key(doc));
        }
        if let Some(&i) = keys.get(&group.key(doc)) {
            let item = &mut hits[i];
            if item.0 == doc {
                item.1 = chunk;
            } else if one_chunk {
                let mut st = db.prepare_cached(
                    "SELECT other.id FROM c JOIN c other ON other.d=? AND other.pos=c.pos
                    AND other.h=c.h AND other.loc IS c.loc WHERE c.id=?",
                )?;
                if let Some(actual) = st
                    .query_row(params![item.0, chunk], |r| r.get(0))
                    .optional()?
                {
                    item.1 = actual;
                }
            }
        } else {
            keys.insert(group.key(doc), hits.len());
            hits.push((doc, chunk));
        }
    }
    if competition::structured(&folded) {
        // A whole body identifier outranks an accidental title substring.
        // Otherwise retain the established title-first policy.
        let mut tiers = HashMap::new();
        for (i, &(id, c)) in hits.iter().enumerate() {
            let weak = parts.contains(&group.key(id)) || c == 0;
            tiers.insert(
                id,
                if good.contains(&id) {
                    0
                } else if !weak {
                    1
                } else if i < titles {
                    2
                } else {
                    3
                },
            );
        }
        hits.sort_by_key(|(id, _)| tiers[id]);
    }
    if titles > N {
        hits.truncate(N + hits.len() - titles);
    }
    choose_representatives(db, &folded, group, &mut hits)?;
    Ok(hits)
}

// Catalog probes are at most 22 scalars, below the overlap boundary.
// Report only plan shape. No query, token or file ID is recorded.
#[cfg(any(test, windows))]
pub(super) fn needs_literal_scan(db: &Connection, q: &str) -> bool {
    ondemand::needs_literal_scan(db, q)
}

// Used by local QA under a caller-owned read snapshot. Mirror the unfiltered
// desktop keyword lane (rank score 1.12 / (32 + index), strictly decreasing).
// Only IDs and group matches leave this function. No snippet materialization,
// foreground search signals, usage writes or model runtime.
#[cfg(test)]
pub(super) fn keyword_ids(
    db: &Connection,
    q: &str,
    squash: bool,
    source: i64,
) -> Result<Vec<(i64, bool)>> {
    keyword_ids_timed(db, q, squash, source, &mut 0)
}

#[cfg(any(test, windows))]
pub(super) fn keyword_ids_timed(
    db: &Connection,
    q: &str,
    squash: bool,
    source: i64,
    candidate_us: &mut u64,
) -> Result<Vec<(i64, bool)>> {
    let filters = names::Filters::default();
    let mut group = Groups::for_hits(squash);
    let mut get = db.prepare_cached("SELECT name,path FROM current_docs WHERE id=?")?;
    let needle = q.to_ascii_lowercase();
    let mut items = Vec::new();
    let before = Instant::now();
    let candidates = keyword(db, q, filters, &mut group)?;
    *candidate_us = before.elapsed().as_micros() as u64;
    for (id, c) in candidates.into_iter().take(N) {
        let (name, path): (String, String) = get.query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let (kind, _) = literal_tier(&name, &needle, c);
        items.push(json!({"id":id, "name":name, "path":path, "matchType":kind}));
    }
    names::rerank_versions(q, &mut items);
    let target = group.key(source);
    items
        .into_iter()
        .map(|v| {
            let id = v["id"].as_i64().context("缺少文档编号")?;
            Ok((id, group.key(id) == target))
        })
        .collect()
}

fn literal_tier(name: &str, needle: &str, chunk: i64) -> (&'static str, &'static str) {
    if chunk == 0 {
        ("name", "文件名命中")
    } else if name.to_ascii_lowercase().contains(needle) {
        ("both", "文件名和正文命中")
    } else {
        ("body", "正文命中")
    }
}

const VEC_SCAN: &str = "SELECT v.d,v.id,v.q FROM vec v JOIN current_docs d ON d.id=v.d
    WHERE (?1='' OR d.root=?1) AND (?2='' OR d.kind=?2 OR (?2='fixed' AND d.kind IN ('pdf','ofd'))) AND (?3='' OR d.ext=?3)";
const VEC_SEEK: &str = "SELECT v.d,v.id,v.q FROM current_docs d CROSS JOIN c ON c.d=d.id
    CROSS JOIN vec v ON v.id=c.id AND v.d=d.id
    WHERE d.root=?1 AND (?2='' OR d.kind=?2 OR (?2='fixed' AND d.kind IN ('pdf','ofd'))) AND (?3='' OR d.ext=?3)";

// For a small folder we can walk docs(root) -> c(d,pos) -> vec(rowid).
// Limit the cost estimate even for a large, only partially embedded folder.
// Counts decide the plan only, never which rows are included in the result.
fn vector_source(db: &Connection, f: names::Filters<'_>) -> Result<&'static str> {
    if !f.root.is_empty() {
        let (total, selected): (i64, i64) = db.query_row(
            "SELECT coalesce(sum(nv),0), coalesce(sum(nv) FILTER (WHERE path=?1),0) FROM roots",
            [f.root],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if total >= 4096 && selected <= total / 5 {
            let (count, chunks): (i64, i64) = db.query_row(
                "SELECT count(*),coalesce(sum(n),0) FROM
                    (SELECT n FROM docs WHERE root=?1 LIMIT 4097)",
                [f.root],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if count <= 4096 && chunks <= total / 5 {
                return Ok(VEC_SEEK);
            }
        }
    }
    Ok(VEC_SCAN)
}

mod partition;
use partition::nearest;

pub(super) fn embedding_query(q: &str) -> String {
    format!("Instruct: Given a search query, retrieve relevant passages from office documents that answer the query\nQuery: {q}")
}

pub fn run(app: &App, db: &Connection, v: &Value) -> Result<Value> {
    run_live(app, db, v, ondemand::Ticket::default())
}

pub fn run_live(app: &App, db: &Connection, v: &Value, ticket: ondemand::Ticket) -> Result<Value> {
    ticket.check()?;
    let _watch = ticket.watch(db);
    let start = Instant::now();
    let q = string(v, "q")?.trim();
    ensure!(
        !q.is_empty() && q.chars().count() <= 512,
        "请输入 1 到 512 个字符"
    );
    let mode = string(v, "mode")?;
    let filters = names::Filters::parse(v)?;
    app.searching.fetch_add(1, SeqCst);
    let _active = Active(app);
    let mut note = String::new();
    let mut query = None;
    // A short lookup (e.g. 测试) is ambiguous. Do not load the model or
    // turn a conceptual neighbour into evidence of a literal match.
    let short = mode == "hybrid" && q.chars().count() <= 3;
    let strict = mode == "hybrid" && v["literalOnly"].as_bool() == Some(true);
    if short && !strict {
        note = "短词仅匹配原词。想找近义内容，可切换到「语义」。".into();
    }
    if mode != "keyword" && !strict && !short {
        let source = if filters.kind.is_empty() && filters.ext.is_empty() {
            vector_source(db, filters)?
        } else if filters.root.is_empty() {
            // Check document metadata before touching the vector table. An
            // extension absent from the library should not start the model.
            "SELECT 1 FROM current_docs d CROSS JOIN c ON c.d=d.id
            CROSS JOIN vec v ON v.id=c.id AND v.d=d.id
            WHERE (?2='' OR d.kind=?2 OR (?2='fixed' AND d.kind IN ('pdf','ofd'))) AND (?3='' OR d.ext=?3)"
        } else {
            VEC_SEEK
        };
        let ok: bool = db.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM roots WHERE nv>0 AND (?1='' OR path=?1)) AND EXISTS({source})"),
            [filters.root,filters.kind,filters.ext],
            |r| r.get(0),
        )?;
        if ok {
            let model: Model = store::pref(db, "model")?;
            let prompt = embedding_query(q);
            match app.embed(&model, &[prompt], Some(&ticket)) {
                Ok(mut v) => query = Some((v.remove(0), model.hash)),
                Err(e) => note = format!("语义检索未完成。{e:#}"),
            }
        } else {
            note = "所选范围暂无语义索引".into();
        }
        if query.is_none() && mode == "hybrid" {
            note.push_str("，当前仅显示关键词结果。")
        }
    }
    ticket.check()?;
    let pending = app
        .pending_settings
        .load(SeqCst)
        .then(|| app.settings.lock().unwrap().squash_duplicates);
    ranked(db, q, filters, mode, query, pending, note, start)
}

#[cfg(not(windows))]
pub(crate) fn indexed_text(db: &mut Connection, q: &str) -> Result<Value> {
    ranked(
        db,
        q,
        names::Filters::default(),
        "keyword",
        None,
        None,
        String::new(),
        Instant::now(),
    )
}

// Both the read-only CLI and the desktop use the same evidence tiers and
// duplicate handling. A CLI keyword search never constructs a model runtime.
fn ranked(
    db: &Connection,
    q: &str,
    filters: names::Filters<'_>,
    mode: &str,
    query: Option<(Vec<f32>, String)>,
    pending: Option<bool>,
    mut note: String,
    start: Instant,
) -> Result<Value> {
    let tx = db.unchecked_transaction()?;
    let squash = match pending {
        Some(squash) => squash,
        None => store::pref::<Settings>(&tx, "settings")?.squash_duplicates,
    };
    let mut group = if query.is_some() || mode == "semantic" {
        Groups::load(&tx, filters, squash)?
    } else {
        Groups::for_hits(squash)
    };
    let kw = if mode == "semantic" {
        vec![]
    } else {
        keyword(&tx, q, filters, &mut group)?
    };
    let sem = if let Some((v, h)) = query {
        ensure!(
            store::pref::<Model>(&tx, "model")?.hash == h,
            "模型刚刚更换，请重新检索"
        );
        let partial:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM jobs) OR EXISTS(SELECT 1 FROM roots WHERE sem=0 AND (?1='' OR path=?1))",[filters.root],|r|r.get(0))?;
        if partial {
            note = "部分资料尚未启用语义检索或仍在建立索引。".into()
        }
        nearest(&tx, &v, filters, &group)?
    } else {
        vec![]
    };
    // Fuse ranks within evidence tiers. Retain the literal position even
    // if the document's representative vector refers to a different chunk.
    let mut ranks: HashMap<i64, (f64, i64, bool)> = HashMap::new();
    let mut literal_ids = HashMap::new();
    for (i, &(d, c)) in kw.iter().enumerate() {
        literal_ids.insert(group.key(d), d);
        ranks.insert(d, (1.12 / (32. + i as f64), c, true));
    }
    let mut extras = 0;
    let limit = if mode == "semantic" {
        N
    } else {
        8.min(N.saturating_sub(kw.len()))
    };
    for (i, &(d, c)) in sem.iter().enumerate() {
        let s = 1. / (32. + i as f64);
        let id = literal_ids.get(&group.key(d)).copied().unwrap_or(d);
        if let Some(row) = ranks.get_mut(&id) {
            row.0 += s;
        } else if extras < limit {
            ranks.insert(d, (s, c, false));
            extras += 1;
        }
    }
    let mut res: Vec<_> = ranks.into_iter().collect();
    res.sort_unstable_by(|a, b| {
        b.1 .2
            .cmp(&a.1 .2)
            .then_with(|| b.1 .0.total_cmp(&a.1 .0))
            .then(a.0.cmp(&b.0))
    });
    if mode == "hybrid" && extras > 0 {
        if !note.is_empty() {
            note.push(' ');
        }
        if kw.is_empty() {
            note.push_str("未找到原词，以下仅为语义相关结果。可切换到「语义」查看更多。");
        } else {
            note.push_str(&format!(
                "原词命中 {} 项，另有 {} 项仅语义相关。",
                kw.len(),
                extras
            ));
        }
    }
    let mut st=tx.prepare_cached("SELECT d.name,d.path,d.ext,d.n,coalesce(c.pos,0),coalesce(c.loc,'仅文件名'),CASE WHEN ?3=0 AND r.sem=2 THEN '' ELSE coalesce(c.body,d.err) END,r.sem FROM current_docs d JOIN roots r ON r.path=d.root LEFT JOIN readable c ON d.id=c.d AND c.pos=coalesce((SELECT pos FROM c WHERE id=?2),0) WHERE d.id=?1")?;
    let mut items = Vec::new();
    let needle = q.to_ascii_lowercase();
    let terms = answers::words(q);
    for (id, (_, c, literal)) in res.into_iter().take(N) {
        let (mut item, summary) = st.query_row(params![id,c,literal], |r|{
            let name=r.get::<_,String>(0)?;
            let (evidence,label) = if literal {
                literal_tier(&name, &needle, c)
            } else if r.get::<_,i64>(7)? == 2 {
                ("semantic","语义相关 · 文件摘要")
            } else {
                ("semantic","语义相关 · 片段")
            };
            Ok((json!({"id":id,"name":name,"path":r.get::<_,String>(1)?,"ext":r.get::<_,String>(2)?,"count":r.get::<_,i64>(3)?,"pos":r.get::<_,i64>(4)?,"loc":r.get::<_,String>(5)?,"text":store::decode(r.get_ref(6)?)?,"source":label,"matchType":evidence}), !literal && r.get::<_,i64>(7)? == 2))
        })?;
        if literal && c != 0 {
            ondemand::continuation::evidence(&tx, &mut item, &needle)?;
        }
        if summary {
            trace::focus_summary(&tx, &mut item, &needle, &terms)?;
        }
        group.attach(&tx, id, &mut item)?;
        items.push(item);
    }
    names::rerank_versions(q, &mut items);
    Ok(json!({"items":items,"ms":start.elapsed().as_millis(),"note":note}))
}

#[cfg(test)]
mod tests {
    use super::*;
    mod keyword_tests {
        include!("search/keyword_tests.rs");
    }
    mod partition_tests {
        include!("search/partition_tests.rs");
    }
    #[test]
    fn overlapping_search_readers_are_independent_and_only_one_stays_idle() -> Result<()> {
        let pool = Readers::default();
        let path = Path::new(":memory:");
        with_reader(path, &pool, |outer| {
            let db = outer.names.connection();
            let tx = db.unchecked_transaction()?;
            assert!(tx.execute("CREATE TABLE writes(id INTEGER)", []).is_err());
            assert!(pool.try_lock().unwrap().is_none());
            with_reader(path, &pool, |inner| {
                assert!(inner.names.connection().is_autocommit());
                assert!(inner
                    .names
                    .connection()
                    .pragma_query_value(None, "query_only", |r| r.get::<_, bool>(0))?);
                Ok(())
            })?;
            assert!(!db.is_autocommit());
            tx.commit()?;
            Ok(())
        })?;
        let idle = pool.lock().unwrap().take().unwrap().1;
        assert!(idle.names.connection().is_autocommit());
        assert!(pool.lock().unwrap().is_none());
        Ok(())
    }
    fn corpus(n: usize) -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        db.execute_batch("INSERT INTO roots(path,sem) VALUES('large',1),('small',1);")?;
        db.execute(
            "WITH RECURSIVE ids(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM ids WHERE i<?1)
            INSERT INTO docs(root,path,name,ext,kind,mt,sz,n)
            SELECT CASE WHEN i>?1*99/100 THEN 'small' ELSE 'large' END,
            'file'||i,i,CASE WHEN i%2=0 THEN 'txt' ELSE 'md' END,'text',1,1,5 FROM ids",
            [n],
        )?;
        db.execute_batch("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
             SELECT root,path,name,ext,kind,mt,sz,'','' FROM docs;
             INSERT INTO c(d,pos) SELECT docs.id,x.column1 FROM docs CROSS JOIN (VALUES(0),(1),(2),(3),(4)) x;
             INSERT INTO vec(id,d,q) SELECT id,d,randomblob(256) FROM c;
             UPDATE entries SET sz=2 WHERE id%13=0;")?;
        Ok(db)
    }
    fn rows(db: &Connection, sql: &str, f: names::Filters<'_>) -> Result<Hits> {
        let mut st = db.prepare(sql)?;
        let result = st
            .query_map([f.root, f.kind, f.ext], |r| {
                let _ = r.get_ref(2)?.as_blob().unwrap();
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(result)
    }
    #[test]
    fn title_search_preserves_order_filters_and_mixed_ascii_case() -> Result<()> {
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        // ID 3 has a stale size. The three current titles have distinct lengths.
        db.execute_batch(
            "INSERT INTO roots(path) VALUES('a'),('b');
             INSERT INTO docs(id,root,path,name,ext,kind,mt,sz,n) VALUES
             (1,'a','a/1','ABC测试42.md','md','text',1,1,0),
             (2,'a','a/2','测试42.txt','txt','text',1,1,0),
             (3,'a','a/3','测试42.md','md','text',1,1,0),
             (4,'b','b/4','aBc测试42.txt','txt','text',1,1,0);
             INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
             SELECT root,path,name,ext,kind,mt,sz+(id=3),'','' FROM docs;",
        )?;
        let all = names::Filters::default();
        let mut groups = Groups::default();
        for q in ["测试", "42", "测试42."] {
            assert_eq!(keyword(&db, q, all, &mut groups)?, [(2, 0), (1, 0), (4, 0)]);
        }
        for q in ["abc测试", "ABC测试", "AbC"] {
            assert_eq!(keyword(&db, q, all, &mut groups)?, [(1, 0), (4, 0)]);
        }
        let only_txt = names::Filters {
            root: "a",
            ext: "txt",
            ..all
        };
        assert_eq!(keyword(&db, "测试", only_txt, &mut groups)?, [(2, 0)]);
        assert!(keyword(&db, "abc测试", only_txt, &mut groups)?.is_empty());
        Ok(())
    }
    #[test]
    fn revision_probe_matches_desktop_for_titles_body_and_folding() -> Result<()> {
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        db.execute("INSERT INTO roots(path) VALUES('demo')", [])?;
        for name in [
            "防汛工作计划-初稿.txt",
            "防汛工作计划-正式版.txt",
            "防汛工作计划-副本.txt",
            "防汛工作计划-草稿.txt",
        ] {
            let path = format!("demo/{name}");
            let rows = vec![(
                "正文".to_string(),
                "防汛工作计划分解目标 节点安排 测试题".repeat(8),
            )];
            store::insert(&db, "demo", &path, 1, 2026, &rows, "")?;
        }
        db.execute_batch(
            "INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
            SELECT root,path,name,ext,kind,mt,sz,'','' FROM docs;
            INSERT INTO dup_hash(d,h) SELECT id,zeroblob(32) FROM docs WHERE id IN (1,3);
            PRAGMA query_only=ON;",
        )?;
        for q in [
            "防汛工作",
            "工作计划-",
            "节点安排",
            "初稿",
            "草稿",
            "无命中",
        ] {
            for squash in [false, true] {
                let rows = ranked(
                    &db,
                    q,
                    names::Filters::default(),
                    "keyword",
                    None,
                    Some(squash),
                    String::new(),
                    Instant::now(),
                )?;
                let tx = db.unchecked_transaction()?;
                let probe = keyword_ids(&tx, q, squash, 3)?;
                let ids = rows["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v["id"].as_i64().unwrap())
                    .collect::<Vec<_>>();
                assert_eq!(
                    ids,
                    probe.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
                    "{q}"
                );
                for &(id, same) in &probe {
                    assert_eq!(same, id == 3 || (squash && id == 1));
                }
                if matches!(q, "防汛工作" | "工作计划-" | "节点安排") {
                    assert_eq!(probe.len(), if squash { 3 } else { 4 });
                    assert_eq!(probe[0].0, 2, "{q}");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn folder_plan_keeps_identical_eligible_vectors() -> Result<()> {
        let db = corpus(1200)?;
        db.execute("DELETE FROM vec WHERE id%7=0", [])?;
        for (kind, ext) in [("", ""), ("text", "txt"), ("text", "md"), ("pdf", "")] {
            let f = names::Filters {
                root: "small",
                kind,
                ext,
            };
            assert_eq!(vector_source(&db, f)?, VEC_SEEK);
            let mut a = rows(&db, VEC_SCAN, f)?;
            let mut b = rows(&db, VEC_SEEK, f)?;
            a.sort_unstable();
            b.sort_unstable();
            assert_eq!(a, b);
            assert!(a.iter().all(|&(d, c)| d % 13 != 0 && c % 7 != 0));
            assert_eq!(a.is_empty(), kind == "pdf");
            assert_eq!(
                vector_source(&db, names::Filters { root: "large", ..f })?,
                VEC_SCAN
            );
            assert_eq!(
                vector_source(&db, names::Filters { root: "", ..f })?,
                VEC_SCAN
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "SQLite folder candidate benchmark, no inference"]
    fn vector_folder_cost() -> Result<()> {
        let db = corpus(20000)?;
        let f = names::Filters {
            root: "small",
            ..Default::default()
        };
        assert_eq!(vector_source(&db, f)?, VEC_SEEK);
        let mut times = [vec![], vec![]];
        for round in 0..12 {
            for i in [round % 2, 1 - round % 2] {
                let start = Instant::now();
                let sql = if i == 0 {
                    VEC_SCAN
                } else {
                    vector_source(&db, f)?
                };
                let ok: bool = db.query_row(
                    &format!("SELECT EXISTS({sql})"),
                    [f.root, f.kind, f.ext],
                    |r| r.get(0),
                )?;
                assert!(ok);
                let sql = if i == 0 {
                    VEC_SCAN
                } else {
                    vector_source(&db, f)?
                };
                let v = rows(&db, sql, f)?;
                assert_eq!(v.len(), (200 - (20000 / 13 - 19800 / 13)) * 5);
                if round > 0 {
                    times[i].push(start.elapsed().as_micros());
                }
            }
        }
        for t in &mut times {
            t.sort_unstable();
        }
        println!(
            "100k rows, 1% folder, eligibility + candidate read median (us): {} -> {}",
            times[0][5], times[1][5]
        );
        Ok(())
    }
    #[test]
    fn extension_applies_before_vector_top_k_and_duplicate_groups() -> Result<()> {
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        db.execute("INSERT INTO roots(path) VALUES('test')", [])?;
        // Without filtering before the top-k heap, these early documents
        // fill every slot and the only Markdown result drops out.
        let vector = [0.12; 256];
        let packed = vectors::pack(&vector)?;
        for i in 0..=N {
            let ext = if i == N { "md" } else { "txt" };
            let path = format!("test/{i}.{ext}");
            store::insert(
                &db,
                "test",
                &path,
                1,
                1,
                &[("loc".to_owned(), "相同".to_owned())],
                "",
            )?;
            db.execute("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials) VALUES('test',?1,?1,?2,'text',1,1,'','')",params![path,ext])?;
        }
        db.execute("INSERT INTO vec(id,d,q) SELECT id,d,? FROM c", [&packed])?;
        db.execute(
            "INSERT INTO dup_hash(d,h) SELECT id,zeroblob(32) FROM docs",
            [],
        )?;
        let only_md = names::Filters {
            ext: "md",
            ..Default::default()
        };
        for grouped in [false, true] {
            let groups = Groups::load(&db, only_md, grouped)?;
            assert_eq!(groups.redundant(), 0);
            let hits = nearest(&db, &vector, only_md, &groups)?;
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].0, N as i64 + 1);
            let mut item = json!({});
            groups.attach(&db, hits[0].0, &mut item)?;
            assert!(item.get("copies").is_none());
        }
        Ok(())
    }
}

#[cfg(test)]
mod contest52;

#[cfg(test)]
mod bench54;

#[cfg(test)]
mod bench56;
