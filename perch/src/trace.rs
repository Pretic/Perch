//! Passage lookup for the desktop only. File-level vectors locate candidates,
//! never quotations. All offsets in a returned citation refer to one stored
//! chunk, in Unicode scalar values. Labels, paths and snapshots stay local.
use super::*;

const MAX_TEXT: usize = 240;
const PER_TERM: usize = 128;

// Do not let "5" resolve to "15", "5.2", "-5", or "1,005".
fn boundary(text: &str, start: usize, end: usize) -> bool {
    let mut before = text[..start].chars().rev();
    let mut after = text[end..].chars();
    let a = before.next();
    let b = after.next();
    let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    let continued = |c, next| digit(c) || matches!(c, Some('.' | ',')) && digit(next);
    !(text.as_bytes()[start].is_ascii_digit()
        && (continued(a, before.next()) || matches!(a, Some('-' | '−' | '+')))
        || text.as_bytes()[end - 1].is_ascii_digit() && continued(b, after.next()))
}

fn positions<'a>(text: &'a str, word: &'a str) -> impl Iterator<Item = usize> + 'a {
    text.match_indices(word)
        .filter(move |(i, m)| !m.is_empty() && boundary(text, *i, *i + m.len()))
        .map(|(i, _)| i)
}

fn han(c: char) -> bool {
    matches!(c as u32, 0x3400..=0x9fff | 0x20000..=0x323af | 0xf900..=0xfaff)
}

// Windows OCR sometimes places spaces between every pair of Han characters.
// Keep offsets into the unmodified text and never join separated numbers.
fn joined_han(s: &str) -> (String, Vec<usize>) {
    let mut out = String::with_capacity(s.len());
    let mut map = Vec::new();
    let mut previous = false;
    let mut spaces = None;
    for (i,c) in s.chars().enumerate() {
        if c.is_whitespace() {
            spaces.get_or_insert(i);
            continue;
        }
        if let Some(first) = spaces.take() {
            if !previous || !han(c) {
                map.push(first);
                out.push(' ');
            }
        }
        map.push(i);
        out.push(c);
        previous = han(c);
    }
    (out,map)
}

fn spaced(text: &str, needle: &str) -> Option<(usize,usize)> {
    if !needle.chars().any(han) ||
        !(text.chars().any(char::is_whitespace) || needle.chars().any(char::is_whitespace)) {
        return None;
    }
    let (q,_) = joined_han(needle);
    let (body,map) = joined_han(text);
    let byte = positions(&body,&q).next()?;
    let i = body[..byte].chars().count();
    let start = map[i];
    let end = map[i + q.chars().count() - 1] + 1;
    (end - start <= MAX_TEXT).then_some((start,end - start))
}

// Determine a compact matching window instead of clipping around the first
// common word in a title. Bound the cost on very repetitive material.
fn anchor(text: &str, needle: &str, terms: &[String]) -> Option<(usize, usize, bool)> {
    let lower = text.to_ascii_lowercase();
    if let Some(i) = positions(&lower, needle).next() {
        return Some((lower[..i].chars().count(), terms.len(), true));
    }
    if let Some((start,_)) = spaced(&lower, needle) {
        return Some((start, terms.len() + 1, false));
    }
    let mut offsets = Vec::new();
    for (k, w) in terms.iter().enumerate() {
        for i in positions(&lower, w).take(48) {
            offsets.push((i, k));
        }
    }
    offsets.sort_unstable();
    let mut counts = vec![0; terms.len()];
    let mut left = 0;
    let mut unique = 0;
    let mut best = (0, usize::MAX, 0);
    for &(at, k) in &offsets {
        counts[k] += 1;
        unique += usize::from(counts[k] == 1);
        while at - offsets[left].0 > 184 || counts[offsets[left].1] > 1 {
            counts[offsets[left].1] -= 1;
            unique -= usize::from(counts[offsets[left].1] == 0);
            left += 1;
        }
        let first = offsets[left].0;
        let span = at - first;
        if unique > best.0 || unique == best.0 && span < best.1 {
            best = (unique, span, first);
        }
    }
    // A long quote sharing only one ubiquitous word isn't a useful source.
    if best.0 == 0 || (terms.len() >= 5 && best.0 < 2) {
        return None;
    }
    Some((lower[..best.2].chars().count(), best.0, false))
}

// Quick embeddings sample the title and up to four distinct parts. Inspect
// those real chunks in the SAME read snapshot. A title alone proves no page.
pub(super) fn focus_summary(
    db: &Connection,
    item: &mut Value,
    needle: &str,
    terms: &[String],
) -> Result<()> {
    let id = item["id"].as_i64().context("没有文档编号")?;
    let n = item["count"].as_i64().unwrap_or(0);
    let mut st = db.prepare_cached(
        "SELECT pos,loc,body FROM readable WHERE d=?1 AND pos IN (0,?2,?3,?4) ORDER BY pos",
    )?;
    let mut rows = st.query(params![id, n / 3, n * 2 / 3, n - 1])?;
    let mut best = (false, 0);
    while let Some(row) = rows.next()? {
        let text = store::decode(row.get_ref(2)?)?;
        if let Some((_, count, exact)) = anchor(&text, needle, terms) {
            if (exact, count) > best {
                best = (exact, count);
                item["pos"] = json!(row.get::<_, i64>(0)?);
                item["loc"] = json!(row.get::<_, String>(1)?);
                item["text"] = json!(text);
            }
        }
    }
    item["summaryOnly"] = json!(best == (false, 0));
    if best == (false, 0) {
        item["loc"] = json!("");
        item["text"] = json!("");
        item["pos"] = json!(-1);
        item["source"] = json!("语义相关 · 文件摘要，未定位原文");
    } else {
        item["source"] = json!("语义相关 · 已定位片段");
    }
    Ok(())
}

// A snapshot is an opaque local consistency check, NOT a grant. SQLite
// allocates fresh doc/chunk IDs even when replacing the same path.
struct Piece {
    id: i64,
    name: String,
    path: String,
    kind: String,
    ext: String,
    count: i64,
    pos: i64,
    loc: String,
    body: String,
    snapshot: String,
}

const PIECE: &str = "SELECT d.id,d.name,d.path,d.kind,d.ext,d.n,c.pos,c.loc,c.body,
        c.id||':'||d.mt||':'||d.sz||':'||hex(c.h)
    FROM readable c JOIN current_docs d ON d.id=c.d
    WHERE d.err='' AND NOT EXISTS (SELECT 1 FROM entries e JOIN cloud_names z ON z.e=e.id WHERE e.path=d.path)";

fn piece(r: &rusqlite::Row<'_>) -> rusqlite::Result<Piece> {
    Ok(Piece {
        id: r.get(0)?, name: r.get(1)?, path: r.get(2)?, kind: r.get(3)?, ext: r.get(4)?,
        count: r.get(5)?, pos: r.get(6)?, loc: r.get(7)?, body: store::decode(r.get_ref(8)?)?,
        snapshot: r.get(9)?,
    })
}

impl Piece {
    fn cite(&self, at: usize, width: usize, kind: &str) -> Value {
        let length = self.body.chars().count();
        let before = (MAX_TEXT.saturating_sub(width) / 2).min(64);
        let start = at.saturating_sub(before).min(length.saturating_sub(MAX_TEXT));
        let text = self.body.chars().skip(start).take(MAX_TEXT).collect::<String>();
        let mut hit = json!({
            "id":self.id,"path":self.path,"name":self.name,"kind":self.kind,"ext":self.ext,
            "count":self.count,"pos":self.pos,"loc":self.loc,"snapshot":self.snapshot,
            "offset":start,"end":start + text.chars().count(),"text":text,
            "matchKind":kind,"related":kind=="related",
        });
        if kind == "exact" && width > 0 && at + width <= length {
            hit["focusOffset"] = json!(at);
            hit["focusEnd"] = json!(at + width);
        }
        hit
    }

    fn hits(&self, needle: &str, terms: &[String], trace: bool) -> Vec<(usize, Value)> {
        let Some((at, n, exact)) = anchor(&self.body, needle, terms) else {
            return vec![];
        };
        let width = needle.chars().count();
        let count = self.name.to_ascii_lowercase().matches(needle).count().min(1);
        if exact {
            let mut hits = vec![(1000 + count, self.cite(at, width, "exact"))];
            if trace {
                // Distinct occurrences a full excerpt apart can describe different
                // values even within the same paragraph.
                let low = self.body.to_ascii_lowercase();
                // The excerpt includes up to 64 characters *before* the
                // anchor. Compare with its actual end so no occurrence in
                // the gap before at+240 is silently skipped. Reserve room
                // for a following value and unit on a clipped right edge.
                let len = low.chars().count();
                let mut end = hits[0].1["end"].as_u64().unwrap() as usize;
                let mut cursor = 0;
                let mut pos = 0;
                for next in positions(&low, needle) {
                    if end >= len || hits.len() == 4 { break }
                    pos += low[cursor..next].chars().count();
                    cursor = next;
                    if pos <= at || pos + width + 20 <= end { continue }
                    let cite = self.cite(pos, width, "exact");
                    let new_end = cite["end"].as_u64().unwrap() as usize;
                    if new_end > end {
                        end = new_end;
                        hits.push((999, cite));
                    }
                }
            }
            hits
        } else if n > terms.len() {
            // Display and highlight the original spacing, not a normalized
            // string. Offsets use Unicode scalars throughout.
            let Some((start, width)) = spaced(&self.body.to_ascii_lowercase(), needle) else {
                return vec![];
            };
            let mut hit = self.cite(start, width, "similar");
            hit["focusOffset"] = json!(start);
            hit["focusEnd"] = json!(start + width);
            vec![(900 + count, hit)]
        } else {
            vec![(n * 8 + count, self.cite(at, 184, "similar"))]
        }
    }
}

pub(super) fn validate(db: &Connection, id: i64, pos: i64, path: &str, snapshot: &str) -> Result<()> {
    let mut st = db.prepare_cached(
        "SELECT d.mt,d.sz FROM current_docs d JOIN c ON c.d=d.id
         WHERE d.id=? AND c.pos=? AND d.path=? AND d.err=''
           AND (c.id||':'||d.mt||':'||d.sz||':'||hex(c.h))=?
           AND NOT EXISTS (SELECT 1 FROM entries e JOIN cloud_names z ON z.e=e.id WHERE e.path=d.path)",
    )?;
    let expected: (i64, i64) = st.query_row(params![id,pos,path,snapshot], |r| {
        Ok((r.get(0)?, r.get(1)?))
    }).context("原文索引已变化，请重新查找")?;
    ensure!(scanner::local_stat(Path::new(path))? == expected, "文件已更新，请等待索引刷新");
    Ok(())
}

pub(super) fn current(db: &Connection, hit: &Value) -> bool {
    validate(
        db,
        hit["id"].as_i64().unwrap_or(-1),
        hit["pos"].as_i64().unwrap_or(-1),
        hit["path"].as_str().unwrap_or_default(),
        hit["snapshot"].as_str().unwrap_or_default(),
    ).is_ok()
}

// When a phrase straddles two stored chunks (e.g. adjacent PDF pages) show
// both actual source locations separately. Never invent a contiguous quote.
fn seam(left: &str, right: &str, needle: &str) -> bool {
    if needle.chars().count() < 4 {
        return false;
    }
    let a = left.trim_end().to_ascii_lowercase();
    let b = right.trim_start().to_ascii_lowercase();
    needle.char_indices().skip(1).any(|(i, _)| {
        let x = needle[..i].trim_end();
        let y = needle[i..].trim_start();
        !x.is_empty() && !y.is_empty() && a.ends_with(x) && b.starts_with(y)
            && boundary(&a, a.len() - x.len(), a.len())
            && boundary(&b, 0, y.len())
    })
}

#[cfg(test)]
pub(super) fn lexical(
    db: &Connection,
    q: &str,
    terms: &[String],
    filters: names::Filters<'_>,
    stop: &dyn Fn() -> bool,
    trace: bool,
) -> Result<Vec<Value>> {
    planned(db,q,terms,filters,stop,trace,&finding::Plan::new(q,true,None))
}

pub(super) fn planned(
    db: &Connection, q: &str, terms: &[String], filters: names::Filters<'_>,
    stop: &dyn Fn() -> bool, trace: bool, plan: &finding::Plan,
) -> Result<Vec<Value>> {
    if terms.is_empty() {
        return Ok(Vec::new());
    }
    let started = Instant::now();
    let needle = q.to_ascii_lowercase();
    let mut candidates = HashMap::<i64, usize>::new();
    let mut st = db.prepare_cached(
        "SELECT ft.rowid FROM ft JOIN c ON c.id=ft.rowid JOIN current_docs d ON d.id=c.d
         WHERE ft MATCH ?1 AND (?2='' OR d.root=?2) AND (?3='' OR d.kind=?3 OR (?3='fixed' AND d.kind IN ('pdf','ofd')))
           AND (?4='' OR d.ext=?4) AND d.err='' ORDER BY ft.rowid DESC LIMIT ?5",
    )?;
    let keys = terms.iter().map(|w| format!("\"{w}\"")).collect::<Vec<_>>();
    // A conjunctive probe retains rare exact quotations even when each
    // individual term's newest 128 hits are unrelated.
    let all = keys.join(" AND ");
    let probes = (keys.len() > 1).then_some(&all).into_iter().chain(keys.iter());
    for key in probes {
        ensure!(!stop(), "已取消查找");
        let rows = st.query_map(
            params![key, filters.root, filters.kind, filters.ext, PER_TERM],
            |r| r.get::<_, i64>(0),
        )?.collect::<rusqlite::Result<Vec<i64>>>()?;
        let weight = if key == &all && keys.len() > 1 { 512 } else { 5 + 32 / (1 + rows.len()) };
        for id in rows {
            *candidates.entry(id).or_default() += weight;
        }
        if started.elapsed() > Duration::from_secs(2) {
            break;
        }
    }
    // This additional posting intersection is limited to explicit trace
    // searches. It recovers inter-character whitespace in OCR source text
    // without issuing one high-frequency scan for every single character.
    if trace && started.elapsed() < Duration::from_secs(2) {
        let mut chars = q.chars().filter(|&c| han(c)).take(20).collect::<Vec<_>>();
        chars.sort_unstable();
        chars.dedup();
        if chars.len() >= 4 {
            ensure!(!stop(), "已取消查原文");
            let expr = chars.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(" AND ");
            if expr != all {
                let rows = st.query_map(params![expr,filters.root,filters.kind,filters.ext,32],
                    |r| r.get::<_,i64>(0))?;
                for id in rows {
                    *candidates.entry(id?).or_default() += 96;
                }
            }
        }
    }
    let mut pool = candidates.into_iter().collect::<Vec<_>>();
    pool.sort_unstable_by_key(|&(id, score)| std::cmp::Reverse((score,id)));
    let mut meta = db.prepare_cached(&format!("{PIECE} AND c.id=?"))?;
    let mut neighbor = db.prepare_cached(&format!("{PIECE} AND c.d=? AND c.pos=?"))?;
    let mut ranked = Vec::new();
    for (rank, (cid, _)) in pool.into_iter().take(80).enumerate() {
        ensure!(!stop(), "已取消查找");
        let Some(p) = meta.query_row([cid], piece).optional()? else { continue };
        let hits = p.hits(&needle, terms, trace);
        if trace && rank < 20 && !hits.iter().any(|(_, v)| v["matchKind"] == "exact") {
            for pos in [p.pos - 1, p.pos + 1] {
                if pos < 0 || pos >= p.count { continue }
                if let Some(other) = neighbor.query_row(params![p.id,pos], piece).optional()? {
                    let (a,b) = if pos < p.pos { (&other,&p) } else { (&p,&other) };
                    if seam(&a.body, &b.body, &needle) {
                        let mut l = a.cite(a.body.chars().count(), MAX_TEXT, "similar");
                        let mut r = b.cite(0, MAX_TEXT, "similar");
                        l["adjacent"] = json!(true);
                        r["adjacent"] = json!(true);
                        ranked.push((800, l));
                        ranked.push((800, r));
                    }
                }
            }
        }
        ranked.extend(hits);
    }
    let mut year_stmt = db.prepare_cached("SELECT strftime('%Y',mt / 1000000000, 'unixepoch','localtime') FROM docs WHERE id=?")?;
    let mut modified_ok=|id:i64|->Result<bool>{
        if !plan.modified{return Ok(true)}
        let y:Option<String>=year_stmt.query_row([id],|row|row.get(0))?;
        Ok(y.is_some() && y==plan.year)
    };
    if let Some(prefix) = plan.title_key() {
        // Never cross the full-text boundary or show cloud placeholders.
        // Read the first real passage only for matching local titles.
        let mut query = db.prepare_cached(
            "SELECT d.id,d.name FROM docs d WHERE instr(lower(d.name),?1)>0 AND d.err='' AND d.n>0
              AND (?2='' OR d.root=?2) AND (?3='' OR d.kind=?3 OR (?3='fixed' AND d.kind IN ('pdf','ofd')))
              AND (?4='' OR d.ext=?4) ORDER BY d.id DESC")?;
        let mut rows = query.query(params![prefix,filters.root,filters.kind,filters.ext])?;
        let mut titles=0;
        while let Some(row)=rows.next()? {
            ensure!(!stop(), "已取消查找");
            if !plan.title_ok(&row.get::<_,String>(1)?) {continue}
            let id=row.get::<_,i64>(0)?;
            if !modified_ok(id)?{continue}
            if let Some(doc)=neighbor.query_row(params![id,0],piece).optional()? {
                let preview=doc.cite(0,MAX_TEXT,"title");
                if plan.score(&preview).is_some(){
                    ranked.push((1,preview));
                    titles+=1;
                    if titles==32 {break}
                }
            }
        }
    }
    if plan.modified{
        let mut filtered=Vec::new();
        for r in ranked {
            if modified_ok(r.1["id"].as_i64().context("缺少文件编号")?)? {filtered.push(r)}
        }
        ranked=filtered;
    }
    if plan.active(){
        ranked.retain_mut(|(score,hit)|{
            if let Some(extra)=plan.score(hit) {
                *score=extra + (*score).min(70);
                true
            } else {false}
        });
    }
    ranked.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    let mut seen = HashSet::new();
    let mut docs = HashMap::new();
    let mut hits = Vec::new();
    let (per_doc, limit) = if trace { (4, 12) } else if plan.files { (1, 8) } else { (2, 5) };
    for (_, hit) in ranked {
        let id = hit["id"].as_i64().unwrap();
        let pos = hit["pos"].as_i64().unwrap();
        let offset = if trace {hit["offset"].as_u64().unwrap()} else {0};
        let n = docs.entry(id).or_insert(0);
        if *n >= per_doc || !seen.insert((id, pos, offset)) {
            continue;
        }
        *n += 1;
        hits.push(hit);
        if hits.len() == limit {
            break;
        }
    }
    Ok(hits)
}

// Re-read the winning chunk in the current scope. A document can be removed
// or replaced between vector selection and this point. Never trust display
// fields (or the file-level vector's nominal row) as evidence.
pub(super) fn semantic(
    db: &Connection, row: &Value, q: &str, terms: &[String],
    filters: names::Filters<'_>, trace: bool,
) -> Result<Option<Value>> {
    if row["summaryOnly"] == true { return Ok(None) }
    let doc = row["id"].as_i64().context("无文档编号")?;
    let pos = row["pos"].as_i64().context("无片段编号")?;
    let mut st = db.prepare_cached(&format!(
        "{PIECE} AND c.d=?1 AND c.pos=?2 AND (?3='' OR d.root=?3)
         AND (?4='' OR d.kind=?4 OR (?4='fixed' AND d.kind IN ('pdf','ofd'))) AND (?5='' OR d.ext=?5)"
    ))?;
    let Some(p) = st.query_row(params![doc,pos,filters.root,filters.kind,filters.ext], piece).optional()?
        else { return Ok(None) };
    if row["path"] != p.path || row["text"] != p.body || row["loc"] != p.loc {
        return Ok(None);
    }
    if let Some((_, hit)) = p.hits(&q.to_ascii_lowercase(), terms, false).into_iter().next() {
        return Ok(Some(hit));
    }
    // A deep vector without lexical evidence remains a related passage
    // for inspection only. Never treat an embedding as a literal match.
    Ok((trace && row["summaryOnly"].is_null()).then(|| p.cite(0, MAX_TEXT, "related")))
}

fn reorder(hits: &mut [Value], ids: &[usize], vectors: &[Vec<f32>]) -> Result<()> {
    ensure!(vectors.len() == ids.len() + 1 && !vectors[0].is_empty(), "重排结果数量不符");
    let q = &vectors[0];
    let mut pairs = Vec::with_capacity(ids.len());
    for (rank, (&idx, v)) in ids.iter().zip(&vectors[1..]).enumerate() {
        ensure!(q.len() == v.len(), "重排向量长度不符");
        // Engine::embed returns unit vectors. Preserve some lexical order
        // and keep verbatim matches outside this operation altogether.
        let score = q.iter().zip(v).map(|(a,b)| *a * *b).sum::<f32>() - 0.018 * rank as f32;
        ensure!(score.is_finite(), "重排向量无效");
        pairs.push((score, hits[idx].clone()));
    }
    pairs.sort_by(|a,b| b.0.total_cmp(&a.0));
    for (idx, (_,mut hit)) in ids.iter().zip(pairs) {
        hit["reranked"] = json!(true);
        hits[*idx] = hit;
    }
    Ok(())
}

// This path is explicitly opted into, and works on lexical candidates even
// before the first persistent vector exists. No writes or indexing side effects.
pub(super) fn rerank(
    app: &App, db: &Connection, q: &str, hits: &mut [Value], stop: &dyn Fn() -> bool,
) -> Result<usize> {
    let ids = hits.iter().enumerate()
        .filter(|(_,h)| h["matchKind"] != "exact" && h["adjacent"] != true)
        .map(|(i,_)| i).take(6).collect::<Vec<_>>();
    if ids.len() < 2 { return Ok(0) }
    let model: Model = store::pref(db, "model")?;
    ensure!(!model.path.is_empty(), "请先导入本地语义模型");
    let mut input = vec![search::embedding_query(q)];
    input.extend(ids.iter().map(|&i| hits[i]["text"].as_str().unwrap_or_default().to_owned()));
    ensure!(!stop(), "已取消查原文");
    let ticket = ondemand::Ticket::default();
    let mut vectors = app.embed(&model, &input[..1], Some(&ticket))?;
    for batch in input[1..].chunks(3) {
        ensure!(!stop(), "已取消查原文");
        vectors.extend(app.embed(&model, batch, Some(&ticket))?);
    }
    ensure!(!stop() && store::pref::<Model>(db,"model")?.hash == model.hash, "模型配置有变化");
    reorder(hits, &ids, &vectors)?;
    Ok(ids.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn insert(db: &Connection, name: &str, text: &[&str]) -> Result<i64> {
        db.execute("INSERT OR IGNORE INTO roots(path,sem) VALUES('r',2)", [])?;
        let path = format!("r/{name}");
        let pieces = text.iter().enumerate()
            .map(|(i,s)| (format!("第 {} 页", i+1), s.to_string()))
            .collect::<Vec<_>>();
        store::insert(db,"r",&path,9,90,&pieces,"")?;
        db.execute("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
          VALUES('r',?,?,'pdf','pdf',9,90,'','')",params![path,name])?;
        Ok(db.query_row("SELECT id FROM docs WHERE path=?",[path],|r| r.get(0))?)
    }

    #[test]
    fn summary_must_reattach_or_decline() -> Result<()> {
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        let id = insert(&db, "验收.pdf", &["封面","目录","简介","附件","末页才有归档期限"])?;
        let mut item = json!({"id":id,"count":5,"pos":0,"text":"封面","loc":"第 1 页"});
        for (q,pos) in [("归档期限",4),("验收",-1)] {
            focus_summary(&db,&mut item,q,&answers::words(q))?;
            assert_eq!(item["pos"],pos);
            assert_eq!(item["summaryOnly"],pos==-1);
            assert_eq!(item["text"],if pos == 4 { "末页才有归档期限" } else { "" });
        }
        Ok(())
    }

    #[test]
    fn distinct_copies_positions_boundaries_and_source_offsets() -> Result<()> {
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        let q = "交付文档";
        let paragraph = format!("交付文档{}交付文档", "📚".repeat(370));
        for name in ["甲.pdf","乙.pdf"] {
            insert(&db,name,&[&paragraph,"归档期","限说明"])?;
        }
        let lookup = |q: &str| lexical(&db,q,&answers::words(q),names::Filters::default(),&|| false,true);
        let hits = lookup(q)?;
        assert_eq!(hits.len(),4);
        for h in &hits {
            let from = h["offset"].as_u64().unwrap() as usize;
            let to = h["end"].as_u64().unwrap() as usize;
            assert_eq!(h["text"], paragraph.chars().skip(from).take(to-from).collect::<String>());
            assert_eq!(h["matchKind"],"exact");
        }
        let split = lookup("归档期限说明")?;
        assert_eq!(split.iter().filter(|h| h["adjacent"] == true).count(),4);
        db.execute("INSERT INTO cloud_names SELECT id FROM entries WHERE name='甲.pdf'",[])?;
        let other = lookup(q)?;
        assert_eq!(other.len(),2);
        assert!(other.iter().all(|h| h["name"] == "乙.pdf"));
        db.execute("UPDATE entries SET sz=12",[])?;
        assert!(lookup(q)?.is_empty());
        Ok(())
    }

    #[test]
    fn ocr_spaces_preserve_actual_source_text() -> Result<()> {
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        let src = "验 收 清 单 原 件 归 档";
        insert(&db,"报告.pdf",&[src])?;
        let q = "验收清单原件归档";
        let hits = lexical(&db,q,&answers::words(q),names::Filters::default(),&|| false,true)?;
        assert_eq!(hits.len(),1);
        assert_eq!(hits[0]["text"],src);
        assert_eq!(hits[0]["focusOffset"], 0);
        assert_eq!(hits[0]["focusEnd"], src.chars().count());
        assert_eq!(hits[0]["matchKind"],"similar");
        assert_eq!(spaced("📚归 档期限", "归档期限"),Some((1,5)));
        assert_eq!(spaced("需 1 5 日", "需 15 日"),None);
        Ok(())
    }

    #[test]
    fn snapshot_rejects_changed_file_before_next_scan() -> Result<()> {
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) { let _ = fs::remove_file(&self.0); }
        }
        let file = std::env::temp_dir().join(format!("perch-test-{}.txt", getrandom::u64().unwrap()));
        fs::File::create_new(&file)?;
        let temp = Scratch(file);
        let text = "合同需在15个工作日内归档";
        fs::write(&temp.0, text)?;
        let path = temp.0.to_str().context("invalid test path")?;
        let (mt,sz) = scanner::local_stat(&temp.0)?;
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        db.execute("INSERT INTO roots(path) VALUES('r')",[])?;
        db.execute("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
            VALUES('r',?,'doc.txt','txt','text',?,?,'','')",params![path,mt,sz])?;
        store::insert(&db,"r",path,mt,sz,&[("行 1".into(),text.into())],"")?;
        let hits = lexical(&db,"归档",&answers::words("归档"),
            names::Filters::default(),&|| false,true)?;
        assert_eq!(hits.len(),1);
        assert!(current(&db,&hits[0]));
        fs::write(&temp.0,"新版本")?;
        assert!(!current(&db,&hits[0]));
        Ok(())
    }

    #[test]
    fn unicode_focus_intervals_across_repeated_fields() {
        let needle = "本次交付期限";
        let terms = answers::words(needle);
        for i in 0..2048 {
            let pad = "试📘字".repeat(80 + (i % 24));
            let left = "🔍".repeat(i % 220);
            let body = format!("{left}{needle}为{i}天。{pad}{needle}为{}天。{pad}",i+1);
            let piece = Piece {
                id:1,name:"确认单".into(),path:String::new(),kind:"text".into(),
                ext:"txt".into(),count:1,pos:0,loc:"第1行".into(),body,snapshot:String::new(),
            };
            let hits = piece.hits(needle, &terms, true);
            assert_eq!(hits.len(), 2);
            let mut previous = None;
            for (_, h) in hits {
                let from = h["focusOffset"].as_u64().unwrap() as usize;
                let to = h["focusEnd"].as_u64().unwrap() as usize;
                assert!(from >= h["offset"].as_u64().unwrap() as usize);
                assert!(to <= h["end"].as_u64().unwrap() as usize);
                assert!(previous.is_none_or(|p| p < from));
                previous = Some(to);
                assert_eq!(piece.body.chars().skip(from).take(to-from).collect::<String>(),needle);
            }
        }
    }

    #[test]
    fn numbers_have_boundaries() {
        for wrong in ["15","-5","5.0","0.5","1,005","5,000"] {
            assert!(positions(wrong,"5").next().is_none(),"{wrong}");
        }
        assert_eq!(positions("验收5日","5").next(),Some(6));
    }

    #[test]
    fn rerank_leaves_exact_alone_and_rejects_bad_shapes() -> Result<()> {
        let mut hits = [json!({"id":1}), json!({"id":2}), json!({"id":3})];
        let vectors = [vec![1.,0.], vec![0.,1.], vec![1.,0.]];
        assert!(reorder(&mut hits,&[1,2],&vectors[..2]).is_err());
        reorder(&mut hits,&[1,2],&vectors)?;
        assert_eq!(hits[0]["id"],1);
        assert_eq!(hits[1]["id"],3);
        assert_eq!(hits[2]["id"],2);
        Ok(())
    }
}
