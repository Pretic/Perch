//! Local, immutable document snapshots only. Filename scans never open files.
//! A digest is attached to the current docs.id and is removed by its cascade.
//! Hash only size collisions, never compare filenames or extracted text as proof.
use super::*;
use sha2::{Digest, Sha256};
use std::io::Read;

pub(crate) fn schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        "
        CREATE INDEX IF NOT EXISTS dup_by_size ON docs(sz) WHERE n>0 AND sz>0;
        CREATE TABLE IF NOT EXISTS dup_hash(
            d INTEGER PRIMARY KEY REFERENCES docs(id) ON DELETE CASCADE,
            h BLOB NOT NULL CHECK(length(h)=32)
        );
        CREATE INDEX IF NOT EXISTS dup_by_hash ON dup_hash(h);
    ",
    )?;
    Ok(())
}
pub(crate) fn summary(db: &Connection) -> Result<Value> {
    Ok(db.query_row(
        "SELECT count(*),coalesce(sum(n-1),0),coalesce(sum((n-1)*sz),0)
         FROM (SELECT count(*) n,d.sz FROM dup_hash u JOIN docs d ON d.id=u.d
         GROUP BY u.h HAVING count(*)>1)",
        [],
        |r| Ok(json!({"groups":r.get::<_,i64>(0)?,"copies":r.get::<_,i64>(1)?,"bytes":r.get::<_,i64>(2)?})),
    )?)
}

type Hash = [u8; 32];
fn digest(p: &Path, mt: i64, sz: i64, cancel: &dyn Fn() -> bool) -> Option<Hash> {
    #[cfg(windows)]
    if !launcher::local_disk(p) {
        return None;
    }
    // Even idle duplicate probing must respect recall-on-open markers.
    if scanner::local_stat(p).ok() != Some((mt, sz)) {
        return None;
    }
    let mut f = fs::File::open(p).ok()?;
    let mut buf = vec![0u8; sz.min(128 * 1024) as usize];
    let mut h = Sha256::new();
    let mut left = sz;
    while left > 0 {
        if cancel() {
            return None;
        }
        let len = buf.len().min(left as usize);
        f.read_exact(&mut buf[..len]).ok()?;
        h.update(&buf[..len]);
        left -= len as i64;
    }
    if cancel() || scanner::local_stat(p).ok() != Some((mt, sz)) {
        return None;
    }
    Some(h.finalize().into())
}

fn remember(db: &Connection, id: i64, hash: &Hash) -> Result<()> {
    db.prepare_cached(
        "INSERT OR IGNORE INTO dup_hash(d,h) SELECT id,? FROM docs WHERE id=? AND n>0",
    )?
    .execute(params![hash.as_slice(), id])?;
    Ok(())
}

// The hash is over the original embedding input. Existing catalogues may
// store that same input as TEXT or as a different zstd frame.
fn same_brief(db: &Connection, source: i64, target: i64) -> Result<bool> {
    let mut st = db.prepare_cached(
        "SELECT a.body,b.body FROM c src JOIN brief a ON a.id=src.id
         JOIN c dst ON dst.d=?2 AND dst.pos=0 JOIN brief b ON b.id=dst.id AND b.h=a.h
         WHERE src.d=?1 AND src.pos=0",
    )?;
    let mut rows = st.query(params![source, target])?;
    let Some(row) = rows.next()? else {
        return Ok(false);
    };
    let (a, b) = (row.get_ref(0)?, row.get_ref(1)?);
    if a == b {
        return Ok(true);
    }
    Ok(matches!((store::decode(a), store::decode(b)), (Ok(x), Ok(y)) if x == y))
}

const CLEAN_QUICK: &str = "DELETE FROM jobs WHERE id=(SELECT id FROM c WHERE d=? AND pos=0)";
const CLEAN_FULL: &str = "DELETE FROM jobs WHERE id IN
    (SELECT c.id FROM c JOIN vec v ON v.id=c.id WHERE c.d=?)";

#[derive(Default)]
pub(crate) struct Probe {
    hash: Option<Hash>,
    pub source: Option<i64>,
}
impl Probe {
    // Recheck under the publisher's write transaction. A metadata-only
    // refresh may preserve a docs.id but invalidate the staged fingerprint.
    // The exact count lets put_sized sample the stream without reloading
    // three already decoded rows just to construct the quick summary.
    pub(crate) fn replay_len(&self, db: &Connection, source: i64) -> Result<usize> {
        let Some(hash) = self.hash else {
            anyhow::bail!("读取失败，重复文件信息已失效")
        };
        let n = db.prepare_cached(
            "SELECT d.n FROM docs d JOIN dup_hash u ON u.d=d.id
             WHERE d.id=?1 AND u.h=?2 AND d.err='' AND d.n>0
             AND NOT EXISTS (SELECT 1 FROM office_cdata_refresh f WHERE f.d=d.id)
             AND NOT EXISTS (SELECT 1 FROM entries e JOIN ocr_runs o ON o.e=e.id WHERE e.path=d.path)",
        )?.query_row(params![source, hash.as_slice()], |r| r.get::<_,usize>(0)).optional()?;
        n.ok_or_else(|| anyhow::anyhow!("读取失败，重复文件已更新，请重新检查"))
    }
    pub(crate) fn record(&self, db: &Connection, path: &str) -> Result<()> {
        if let Some(hash) = self.hash {
            let id = db
                .prepare_cached("SELECT id FROM docs WHERE path=?")?
                .query_row([path], |r| r.get(0))?;
            remember(db, id, &hash)?;
            if let Some(source) = self.source {
                // Same model, same policy and identical embedding inputs only.
                // Fast mode includes the filename, so never copy its vector
                // across renamed documents on the basis of file bytes alone.
                let mode: i64 = db
                    .prepare_cached(
                        "SELECT r.sem FROM docs d JOIN roots r ON r.path=d.root WHERE d.id=?",
                    )?
                    .query_row([id], |r| r.get(0))?;
                if mode == 0 {
                    return Ok(());
                }
                // Quick mode has precisely one possible destination. Always
                // use (d,pos) to find it, including for job cleanup. Scanning
                // all its chunks here can take longer than the vector copy.
                let added = if mode == 2 {
                    if !same_brief(db, source, id)? {
                        return Ok(());
                    }
                    db.prepare_cached(
                        "INSERT OR IGNORE INTO vec(id,d,q)
                         SELECT dst.id,dst.d,v.q FROM c dst JOIN jobs j ON j.id=dst.id
                         JOIN c src ON src.d=?1 AND src.pos=0 AND src.h=dst.h
                         JOIN vec v ON v.id=src.id AND v.d=src.d
                         JOIN docs origin ON origin.id=src.d JOIN roots r ON r.path=origin.root
                         WHERE dst.d=?2 AND dst.pos=0 AND r.sem=2",
                    )?
                    .execute(params![source, id])?
                } else {
                    db.prepare_cached(
                        "INSERT OR IGNORE INTO vec(id,d,q)
                         SELECT dst.id,dst.d,v.q FROM c dst JOIN jobs j ON j.id=dst.id
                         JOIN c src ON src.d=?1 AND src.pos=dst.pos AND src.h=dst.h
                         JOIN vec v ON v.id=src.id AND v.d=src.d
                         JOIN docs origin ON origin.id=src.d JOIN roots r ON r.path=origin.root
                         WHERE dst.d=?2 AND r.sem=?3",
                    )?
                    .execute(params![source, id, mode])?
                };
                if added > 0 {
                    let cleanup = if mode == 2 { CLEAN_QUICK } else { CLEAN_FULL };
                    db.prepare_cached(cleanup)?.execute([id])?;
                }
            }
        }
        Ok(())
    }
}
pub(crate) fn probe(
    db: &Connection,
    path: &str,
    mt: i64,
    sz: i64,
    cancel: &dyn Fn() -> bool,
) -> Result<Probe> {
    if sz <= 0 || cancel() {
        return Ok(Probe::default());
    }
    let previous = db
        .prepare_cached(
            "SELECT d.id,d.path,d.mt,u.h IS NOT NULL FROM selected_docs d
         LEFT JOIN dup_hash u ON u.d=d.id
         WHERE d.n>0 AND d.sz>0 AND d.sz=? AND d.path<>?
         AND NOT EXISTS(SELECT 1 FROM entries e WHERE e.path=d.path AND e.id IN cloud_names)
         ORDER BY d.id DESC LIMIT 1",
        )?
        .query_row(params![sz, path], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, bool>(3)?,
            ))
        })
        .optional()?;
    let Some((id, other, stamp, known)) = previous else {
        return Ok(Probe::default());
    };
    let p = Path::new(path);
    let Some(hash) = digest(p, mt, sz, cancel) else {
        return Ok(Probe::default());
    };
    if !known {
        if let Some(old) = digest(Path::new(&other), stamp, sz, cancel) {
            remember(db, id, &old)?;
        }
    }
    // Different decoders and different OCR passes can produce different text.
    // Only reuse ordinary extraction from the same format. OCR is independent.
    let source = db
        .prepare_cached(
            "SELECT d.id FROM dup_hash u JOIN docs d ON d.id=u.d
         WHERE u.h=? AND d.sz=? AND d.ext=? AND d.path<>? AND d.err=''
         AND NOT EXISTS (SELECT 1 FROM office_cdata_refresh f WHERE f.d=d.id)
         AND NOT EXISTS (SELECT 1 FROM entries e JOIN ocr_runs o ON o.e=e.id WHERE e.path=d.path)
         LIMIT 1",
        )?
        .query_row(params![hash.as_slice(), sz, store::ext(p), path], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(Probe {
        hash: Some(hash),
        source,
    })
}

/// Stream existing locations and text through the regular insert pipeline.
/// FTS and preview IDs stay independent, so either copy may be removed first.
pub(crate) fn replay(
    db: &Connection,
    id: i64,
    cancel: &dyn Fn() -> bool,
    sink: &mut dyn FnMut(String, String) -> Result<()>,
) -> Result<()> {
    use rusqlite::types::ValueRef;
    let mut st = db.prepare_cached("SELECT pos,loc,body FROM readable WHERE d=? ORDER BY pos")?;
    let mut it = st.query([id])?;
    let mut decoder = None;
    let mut pos = 0usize;
    while let Some(row) = it.next()? {
        ensure!(!cancel(), "已暂停");
        ensure!(row.get::<_, usize>(0)? == pos, "读取失败，副本位置不完整");
        let payload = row.get_ref(2)?;
        let body = match payload {
            // Keep one bounded decoder for this document. This avoids
            // repeatedly constructing a Zstd context for long documents.
            ValueRef::Blob(b) if !templates::encoded(b) && !perch_index::packing::encoded(b) => {
                if decoder.is_none() {
                    decoder = Some(
                        zstd::bulk::Decompressor::new()
                            .map_err(|_| rusqlite::Error::InvalidQuery)?,
                    );
                }
                let capacity = zstd::zstd_safe::get_frame_content_size(b)
                    .ok()
                    .flatten()
                    .unwrap_or(65536)
                    .min(65536) as usize;
                let raw = decoder
                    .as_mut()
                    .unwrap()
                    .decompress(b, capacity)
                    .map_err(|_| rusqlite::Error::InvalidQuery)?;
                String::from_utf8(raw).map_err(|_| rusqlite::Error::InvalidQuery)?
            }
            _ => store::decode(payload)?,
        };
        sink(row.get(1)?, body)?;
        pos += 1;
    }
    Ok(())
}

// LIMIT 48 caps hits but not work: most documents can have unique sizes
// or an existing hash. Stop after one short primary-key range in either case.
// Count actual rows, not id differences, so large deleted gaps are cheap.
const IDLE_ROWS: i64 = 4096;

/// Retry deferred fingerprints in small idle slices without holding the writer
/// lock during disk I/O. Walk at most one pass per scanner connection.
pub(crate) fn backfill(a: &App, db: &mut Connection) -> Result<()> {
    backfill_slice(db, &|| a.blocked() || a.yield_index())
}

fn backfill_slice(db: &mut Connection, stop: &dyn Fn() -> bool) -> Result<()> {
    if stop() {
        return Ok(());
    }
    db.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS dup_cursor(id INTEGER PRIMARY KEY,prev INTEGER NOT NULL)",
    )?;
    let prev: i64 = db.query_row(
        "SELECT coalesce((SELECT prev FROM temp.dup_cursor WHERE id=1),0)",
        [],
        |r| r.get(0),
    )?;
    let high: i64 = db
        .prepare_cached("SELECT coalesce(max(id),?1) FROM (SELECT id FROM docs WHERE id>?1 ORDER BY id LIMIT ?2)")?
        .query_row(params![prev, IDLE_ROWS], |r| r.get(0))?;
    if high == prev || stop() {
        return Ok(());
    }
    let batch = {
        let mut st = db.prepare_cached(
            "SELECT d.id,d.path,d.mt,d.sz FROM selected_docs d
        WHERE d.id>?1 AND d.id<=?2 AND d.n>0 AND d.sz>0
        AND NOT EXISTS(SELECT 1 FROM dup_hash u WHERE u.d=d.id)
        AND NOT EXISTS(SELECT 1 FROM entries e WHERE e.path=d.path AND e.id IN cloud_names)
        AND EXISTS(SELECT 1 FROM docs t WHERE t.n>0 AND t.sz>0 AND t.sz=d.sz AND t.id<>d.id)
        ORDER BY d.id LIMIT 48",
        )?;
        let rows = st.query_map(params![prev, high], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let start = Instant::now();
    let mut cursor = prev;
    let mut hashes = Vec::new();
    let sparse = batch.len() < 48;
    let final_hit = batch.last().map(|row| row.0);
    for (id, p, mt, sz) in batch {
        if stop() || start.elapsed() >= Duration::from_millis(100) {
            break;
        }
        if let Some(h) = digest(Path::new(&p), mt, sz, stop) {
            hashes.push((id, h));
        }
        if stop() {
            break;
        }
        cursor = id;
    }
    if sparse && final_hit.is_none_or(|id| cursor == id) {
        cursor = high;
    }
    if !hashes.is_empty() {
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for (id, h) in hashes {
            remember(&tx, id, &h)?;
        }
        tx.commit()?;
    }
    if cursor != prev {
        db.execute(
            "INSERT OR REPLACE INTO temp.dup_cursor VALUES(1,?)",
            [cursor],
        )?;
    }
    Ok(())
}

/// A per-query map of only duplicate IDs. Scope selection happens before
/// merging and before applying the result limit. No file access on search.
#[derive(Default)]
pub(crate) struct Groups {
    on_demand: bool,
    keys: HashMap<i64, i64>,
    members: HashMap<i64, Vec<i64>>,
}
impl Groups {
    // Keyword retrieval checks at most one group per accepted result. Resolve
    // these *inside* the existing read transaction, including live siblings
    // whose own title didn't match. Never keep a cache across snapshots.
    // Dense vector ranking needs keys for every candidate and stays eager.
    pub(crate) fn for_hits(enabled: bool) -> Self {
        Self { on_demand: enabled, ..Default::default() }
    }
    pub(crate) fn title_window(&self, limit: usize) -> usize {
        // One spare page handles ordinary duplicate density without a second
        // scan. The caller continues if this still yields too few groups.
        if self.on_demand { 2 * limit } else { limit + self.redundant() }
    }
    // Full-text result paging can consume every document. Once a search
    // proves broad, amortize the remaining lookups with the original bulk
    // plan. Remap prior keys within the same snapshot in case SQLite chose
    // a different representative for a group in the aggregate query.
    pub(crate) fn promote_if_broad(
        &mut self,
        db: &Connection,
        filters: names::Filters<'_>,
        matched: &mut HashSet<i64>,
    ) -> Result<()> {
        if self.on_demand && matched.len() >= 256 {
            let all = Self::load(db, filters, true)?;
            *matched = matched.iter().map(|&id| all.key(id)).collect();
            *self = all;
        }
        Ok(())
    }
    pub(crate) fn resolve(
        &mut self,
        db: &Connection,
        filters: names::Filters<'_>,
        id: i64,
    ) -> Result<i64> {
        if !self.on_demand || self.keys.contains_key(&id) {
            return Ok(self.key(id));
        }
        // dup_by_hash lists equal hashes in ascending rowid order. A
        // missing hash or an unpaired hash need not touch any other group.
        let mut st = db.prepare_cached(
            "SELECT u.d FROM dup_hash u
             CROSS JOIN selected_docs d ON d.id=u.d
             CROSS JOIN entries e ON e.path=d.path AND e.mt=d.mt AND e.sz=d.sz
             WHERE u.h=(SELECT h FROM dup_hash WHERE d=?1)
               AND (?2='' OR d.root=?2) AND (?3='' OR d.kind=?3 OR (?3='fixed' AND d.kind IN ('pdf','ofd')))
               AND (?4='' OR d.ext=?4) ORDER BY u.d",
        )?;
        let mut rows = st.query(params![id, filters.root, filters.kind, filters.ext])?;
        let Some(first) = rows.next()? else { return Ok(id) };
        let head: i64 = first.get(0)?;
        let Some(second) = rows.next()? else { return Ok(id) };
        let mut ids = vec![head, second.get(0)?];
        while let Some(row) = rows.next()? {
            ids.push(row.get(0)?);
        }
        for &member in &ids {
            self.keys.insert(member, head);
        }
        self.members.insert(head, ids);
        Ok(head)
    }

    pub(crate) fn load(
        db: &Connection,
        filters: names::Filters<'_>,
        enabled: bool,
    ) -> Result<Self> {
        if !enabled {
            return Ok(Self::default());
        }
        // With a small selected root, avoid grouping the whole collection.
        // Two bounded index-only probes decide which plan to use. Neither
        // probe limits results or carries data over to another transaction.
        let narrow = !filters.root.is_empty() && db.prepare_cached(
            "SELECT CASE WHEN EXISTS(SELECT 1 FROM docs WHERE root=? LIMIT 1 OFFSET 512) THEN 0
             ELSE EXISTS(SELECT 1 FROM dup_hash LIMIT 1 OFFSET 2048) END"
        )?.query_row([filters.root], |r| r.get::<_, bool>(0))?;
        Self::load_groups(db, filters, narrow)
    }

    fn load_groups(db: &Connection, filters: names::Filters<'_>, narrow: bool) -> Result<Self> {
        let mut result = Self::default();
        let sql = if narrow {
            // Count siblings globally (including out-of-scope siblings) just
            // as the aggregate plan does. Only live in-scope rows are emitted.
            "SELECT d.id,(SELECT min(t.d) FROM dup_hash t WHERE t.h=u.h)
             FROM selected_docs d
             CROSS JOIN dup_hash u ON u.d=d.id
             CROSS JOIN entries e ON e.path=d.path AND e.mt=d.mt AND e.sz=d.sz
             WHERE d.root=?1 AND (?2='' OR d.kind=?2 OR (?2='fixed' AND d.kind IN ('pdf','ofd')))
               AND (?3='' OR d.ext=?3)
               AND EXISTS(SELECT 1 FROM dup_hash t WHERE t.h=u.h LIMIT 1 OFFSET 1)
             ORDER BY d.id"
        } else {
            "SELECT u.d,g.leader FROM
             (SELECT h,min(d) leader FROM dup_hash GROUP BY h HAVING count(*)>1) g
             CROSS JOIN dup_hash u ON u.h=g.h
             JOIN selected_docs d ON d.id=u.d
             JOIN entries e ON e.path=d.path AND e.mt=d.mt AND e.sz=d.sz
             WHERE (?1='' OR d.root=?1) AND (?2='' OR d.kind=?2 OR (?2='fixed' AND d.kind IN ('pdf','ofd'))) AND (?3='' OR d.ext=?3)"
        };
        let mut stmt = db.prepare_cached(sql)?;
        let mut leaders = HashMap::<i64, i64>::new();
        let mut rows = stmt.query([filters.root, filters.kind, filters.ext])?;
        while let Some(row) = rows.next()? {
            let id = row.get(0)?;
            let head = row.get(1)?;
            // A group key must refer to a live document inside this search,
            // even when the unfiltered leader belongs to a different root.
            let leader = *leaders.entry(head).or_insert(id);
            result.keys.insert(id, leader);
            result.members.entry(leader).or_default().push(id);
        }
        Ok(result)
    }
    pub(crate) fn key(&self, id: i64) -> i64 {
        self.keys.get(&id).copied().unwrap_or(id)
    }
    pub(crate) fn siblings(&self, id: i64) -> &[i64] {
        self.members.get(&self.key(id)).map_or(&[], Vec::as_slice)
    }
    pub(crate) fn redundant(&self) -> usize {
        self.keys.len() - self.members.len()
    }
    pub(crate) fn empty(&self) -> bool {
        self.keys.is_empty()
    }
    pub(crate) fn attach(&self, db: &Connection, id: i64, item: &mut Value) -> Result<()> {
        let Some(ids) = self.members.get(&self.key(id)) else {
            return Ok(());
        };
        if ids.len() < 2 {
            return Ok(());
        }
        let mut st = db.prepare_cached("SELECT path,name FROM docs WHERE id=?")?;
        let mut copies = Vec::new();
        for &other in ids.iter().filter(|&&other| other != id).take(32) {
            copies.push(st.query_row([other], |r| {
                Ok(json!({"id":other,"path":r.get::<_,String>(0)?,"name":r.get::<_,String>(1)?}))
            })?);
        }
        item["copyCount"] = json!(ids.len() - 1);
        item["copies"] = Value::Array(copies);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Work(PathBuf);
    impl Drop for Work {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    impl Work {
        fn start(mode: i64) -> Result<(Self, Connection)> {
            let nonce = getrandom::u64().map_err(|_| anyhow::anyhow!("temporary folder"))?;
            let dir = std::env::temp_dir().join(format!("perch-duplicates-{nonce:016x}"));
            fs::create_dir(&dir)?;
            let work = Self(dir);
            let db = Connection::open_in_memory()?;
            store::init(&db)?;
            for root in ["A", "B"] {
                fs::create_dir(work.0.join(root))?;
                db.execute(
                    "INSERT INTO roots(path,sem) VALUES(?,?)",
                    params![root, mode],
                )?;
                db.execute("INSERT INTO active VALUES(?)", [root])?;
            }
            Ok((work, db))
        }
        fn add(&self, db: &Connection, root: &str, name: &str, body: &str) -> Result<()> {
            let path = self.0.join(root).join(name);
            fs::write(&path, body)?;
            let (mt, sz) = stat(&path)?;
            let path = path.to_str().unwrap();
            db.execute("INSERT OR REPLACE INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials) VALUES(?,?,?,'txt','text',?,?,'','')",params![root,path,name,mt,sz])?;
            store::ingest(
                db,
                &mut store::Prepared::default(),
                root,
                path,
                mt,
                sz,
                &|| false,
            )
        }
    }
    fn count(db: &Connection, table: &str) -> Result<i64> {
        Ok(db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))?)
    }
    #[test]
    fn byte_identity_before_limits_and_paths_stay_independent() -> Result<()> {
        let (w, db) = Work::start(0)?;
        let first = "采购合同 2026
"
        .repeat(85);
        let different = first.replace("2026", "2027");
        w.add(&db, "A", "原件.txt", &first)?;
        assert_eq!(count(&db, "dup_hash")?, 0);
        w.add(&db, "B", "合同.txt", &first)?;
        w.add(&db, "B", "修订.txt", &different)?;
        assert_eq!(
            summary(&db)?,
            json!({"groups":1,"copies":1,"bytes":first.len()})
        );
        let mut g = Groups::load(
            &db,
            names::Filters {
                kind: "text",
                ..Default::default()
            },
            true,
        )?;
        let hits = ondemand::exact_grouped(
            &db,
            "合同",
            names::Filters {
                kind: "text",
                ..Default::default()
            },
            2,
            &mut g,
        )?;
        assert_eq!(hits.len(), 2);
        let mut evidence = json!({});
        g.attach(&db, hits[0].0, &mut evidence)?;
        assert_eq!(evidence["copyCount"], 1);
        assert_eq!(evidence["copies"][0]["name"], "合同.txt");
        let mut only_b = Groups::load(
            &db,
            names::Filters {
                root: "B",
                ..Default::default()
            },
            true,
        )?;
        assert_eq!(only_b.redundant(), 0);
        assert_eq!(
            ondemand::exact_grouped(
                &db,
                "合同",
                names::Filters {
                    root: "B",
                    ..Default::default()
                },
                3,
                &mut only_b
            )?
            .len(),
            2
        );
        let mut disabled = Groups::load(&db, names::Filters::default(), false)?;
        assert_eq!(
            ondemand::exact_grouped(&db, "合同", names::Filters::default(), 3, &mut disabled)?.len(),
            3
        );
        db.execute("DELETE FROM roots WHERE path='A'", [])?;
        assert_eq!(summary(&db)?["copies"], 0);
        assert_eq!(
            ondemand::exact_grouped(&db, "2026", names::Filters::default(), 5, &mut disabled)?.len(),
            1
        );
        assert_eq!(fs::read_to_string(w.0.join("A/原件.txt"))?, first);
        w.add(&db, "B", "合同.txt", "替换文件")?;
        assert_eq!(
            ondemand::exact_grouped(&db, "2026", names::Filters::default(), 5, &mut disabled)?.len(),
            0
        );
        store::clear_text(&db)?;
        assert_eq!(count(&db, "dup_hash")?, 0);
        Ok(())
    }
    #[test]
    fn fast_mode_reuses_a_plain_summary_only_for_identical_input() -> Result<()> {
        let (w, mut db) = Work::start(2)?;
        let body = "可复用内容".repeat(35);
        w.add(&db, "A", "one.txt", &body)?;
        let batch = store::next_batch(&mut db)?;
        store::write_batch(&mut db, &batch, vec![vec![0.1; 1024]], &Model::default())?;
        db.execute("UPDATE brief SET body=?", [&batch[0].2])?;
        w.add(&db, "B", "one.txt", &body)?;
        assert_eq!(count(&db, "brief WHERE typeof(body)='blob'")?, 1);
        assert_eq!(count(&db, "vec")?, 2);
        assert_eq!(count(&db, "jobs")?, 0);
        // Even matching hash columns cannot override unequal text.
        db.execute(
            "UPDATE brief SET body='不同内容' WHERE typeof(body)='text'",
            [],
        )?;
        assert!(!same_brief(&db, 1, 2)?);
        Ok(())
    }
    #[test]
    fn replay_revalidates_snapshot_and_all_chunk_boundaries() -> Result<()> {
        let (work, db) = Work::start(2)?;
        let body = "采购合同2026施工资料 第一步骤。\n".repeat(1800);
        work.add(&db, "A", "one.txt", &body)?;
        work.add(&db, "B", "one.txt", &body)?;
        let n = count(&db, "c WHERE d=1")?;
        assert!(n > 3);
        assert_eq!(n, count(&db, "c WHERE d=2")?);
        assert!(same_brief(&db, 1, 2)?);
        let path = work.0.join("A/one.txt");
        let (mt, sz) = stat(&path)?;
        let p = probe(&db, path.to_str().unwrap(), mt, sz, &|| false)?;
        let source = p.source.unwrap();
        assert_eq!(source, 2);
        assert_eq!(p.replay_len(&db, source)?, n as usize);
        let mut expected = db.prepare("SELECT loc,body FROM readable WHERE d=1 ORDER BY pos")?;
        let mut rows = expected.query([])?;
        replay(&db, source, &|| false, &mut |loc, text| {
            let r = rows.next()?.unwrap();
            assert_eq!(loc, r.get::<_, String>(0)?);
            assert_eq!(text, store::decode(r.get_ref(1)?)?);
            Ok(())
        })?;
        assert!(rows.next()?.is_none());
        assert!(replay(&db, source, &|| true, &mut |_, _| panic!()).is_err());
        db.execute("INSERT INTO office_cdata_refresh(d) VALUES(?)", [source])?;
        assert!(p.replay_len(&db, source).is_err());
        db.execute("DELETE FROM office_cdata_refresh", [])?;
        db.execute("UPDATE dup_hash SET h=zeroblob(32) WHERE d=?", [source])?;
        assert!(p.replay_len(&db, source).is_err());
        db.execute(
            "UPDATE c SET pos=pos+100 WHERE d=? AND pos=?",
            params![source, n - 1],
        )?;
        assert!(replay(&db, source, &|| false, &mut |_, _| Ok(())).is_err());
        Ok(())
    }

    #[test]
    fn scoped_plan_matches_full_grouping_with_16384_documents() -> Result<()> {
        let (_work, db) = Work::start(0)?;
        db.execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<16384)
             INSERT INTO docs(id,root,path,name,ext,kind,mt,sz,n,err)
             SELECT i,CASE WHEN i%64=0 THEN 'B' ELSE 'A' END,i||'.txt',i||'.txt','txt','text',1,500,1,'' FROM n;
             INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
             SELECT root,path,name,ext,kind,mt+(id%320=0),sz,'','' FROM docs;
             INSERT INTO dup_hash(d,h) SELECT id,cast(printf('%032d',
                CASE WHEN id%448=0 THEN id+20000 ELSE (id-1)/192 END) AS blob)
             FROM docs;",
        )?;
        let scoped = names::Filters {
            root: "B",
            ..Default::default()
        };
        let mut times = [Vec::new(), Vec::new()];
        for round in 0..5 {
            let mut compared = Vec::new();
            for step in 0..2 {
                let lane = (step + round) % 2;
                let start = std::time::Instant::now();
                let g = if lane == 1 {
                    Groups::load(&db, scoped, true)?
                } else {
                    Groups::load_groups(&db, scoped, false)?
                };
                times[lane].push(start.elapsed().as_micros());
                assert!(g.redundant() > 0);
                assert!(g
                    .keys
                    .keys()
                    .all(|id| id % 64 == 0 && id % 320 != 0 && id % 448 != 0));
                compared.push(g);
            }
            assert_eq!(compared[0].keys, compared[1].keys);
            assert_eq!(compared[0].members, compared[1].members);
        }
        for t in &mut times {
            t.sort_unstable();
        }
        eprintln!(
            "16384 docs, scoped 256, median of 5 (us) bulk={} auto={}",
            times[0][2], times[1][2]
        );
        for (ext, kind) in [("txt", "text"), ("", "fixed"), ("doc", ""), ("", "word")] {
            let f = names::Filters {
                root: "B",
                ext,
                kind,
                ..Default::default()
            };
            let old = Groups::load_groups(&db, f, false)?;
            let new = Groups::load(&db, f, true)?;
            assert_eq!(old.keys, new.keys);
            assert_eq!(old.members, new.members);
        }
        Ok(())
    }

    #[test]
    fn long_document_copy_checks_8192_chunks_and_one_quick_job() -> Result<()> {
        let (_work, db) = Work::start(2)?;
        const N: usize = 8192;
        let body = "验收通知书 ABC-2026；第一、二、三项。".repeat(32);
        let blob = zstd::bulk::compress(body.as_bytes(), 3)?;
        db.execute_batch(
            "INSERT INTO docs(id,root,path,name,ext,kind,mt,sz,n,err)
             VALUES(1,'A','A/one.txt','one.txt','txt','text',1,10000,8192,''),
                   (2,'B','B/one.txt','one.txt','txt','text',1,10000,8192,'');",
        )?;
        db.execute(
            "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM n WHERE i+1<?)
             INSERT INTO c(d,pos,loc,body,h) SELECT 1,i,cast(i AS text),?,zeroblob(16) FROM n",
            params![N, blob],
        )?;
        db.execute_batch(
            "INSERT INTO c(d,pos,loc,body,h) SELECT 2,pos,loc,body,h FROM c WHERE d=1 ORDER BY pos;
             INSERT INTO brief(id,h,body) SELECT id,h,body FROM c WHERE pos=0;
             INSERT INTO vec(id,d,q) VALUES(1,1,zeroblob(1024));
             INSERT INTO jobs VALUES(8193);
             INSERT INTO fast_queue VALUES(8193);",
        )?;
        let probe = Probe {
            hash: Some([17; 32]),
            source: Some(1),
        };
        probe.record(&db, "B/one.txt")?;
        assert_eq!(count(&db, "vec")?, 2);
        assert_eq!(count(&db, "jobs")?, 0);
        assert_eq!(count(&db, "fast_queue")?, 0);
        let clean_steps = |sql| -> Result<i32> {
            db.execute("INSERT INTO jobs VALUES(8193)", [])?;
            db.execute("INSERT INTO fast_queue VALUES(8193)", [])?;
            let mut st = db.prepare(sql)?;
            assert_eq!(st.execute([2])?, 1);
            assert_eq!(count(&db, "fast_queue")?, 0);
            Ok(st.get_status(rusqlite::StatementStatus::VmStep))
        };
        let full = clean_steps(CLEAN_FULL)?;
        let quick = clean_steps(CLEAN_QUICK)?;
        eprintln!("8192 chunks, quick job cleanup (SQLite VM steps) bulk={full} direct={quick}");
        assert!(quick < full);
        let mut pos = 0usize;
        replay(&db, 2, &|| false, &mut |loc, text| {
            assert_eq!(pos.to_string(), loc);
            assert_eq!(text, body);
            pos += 1;
            Ok(())
        })?;
        assert_eq!(pos, N);
        db.execute("UPDATE c SET body=X'1234' WHERE id=8193", [])?;
        let err = replay(&db, 2, &|| false, &mut |_, _| panic!()).unwrap_err();
        assert!(err.downcast_ref::<rusqlite::Error>().is_some());
        Ok(())
    }

    #[test]
    fn partial_full_embeddings_leave_only_missing_positions_queued() -> Result<()> {
        let (work, db) = Work::start(1)?;
        let body = "施工许可 第三章 消防设施要求。\n".repeat(1200);
        work.add(&db, "A", "one.txt", &body)?;
        let n = count(&db, "c WHERE d=1")?;
        assert!(n > 5);
        db.execute_batch(
            "INSERT INTO vec(id,d,q) SELECT id,d,printf('v%d',pos) FROM c WHERE d=1 AND pos%2=0;
             DELETE FROM jobs WHERE id IN (SELECT id FROM vec);",
        )?;
        work.add(&db, "B", "two.txt", &body)?;
        assert_eq!(count(&db, "vec WHERE d=2")?, (n + 1) / 2);
        assert_eq!(
            count(
                &db,
                "c JOIN vec USING(id) WHERE c.d=2 AND q=printf('v%d',pos)"
            )?,
            (n + 1) / 2
        );
        assert_eq!(
            count(&db, "c JOIN jobs USING(id) WHERE c.d=2 AND pos%2=1")?,
            n / 2
        );
        assert_eq!(count(&db, "jobs")?, 2 * (n / 2));
        Ok(())
    }

    #[test]
    fn vector_reuse_respects_input_and_policy() -> Result<()> {
        for mode in [1, 2] {
            let (w, mut db) = Work::start(mode)?;
            let body = "可复用内容".repeat(35);
            w.add(&db, "A", "one.txt", &body)?;
            let batch = store::next_batch(&mut db)?;
            assert_eq!(batch.len(), 1);
            store::write_batch(&mut db, &batch, vec![vec![0.12; 1024]], &Model::default())?;
            w.add(&db, "B", "one.txt", &body)?;
            assert_eq!(count(&db, "vec")?, 2);
            assert_eq!(count(&db, "jobs")?, 0);
            w.add(&db, "B", "two.txt", &body)?;
            assert_eq!(count(&db, "jobs")?, if mode == 1 { 0 } else { 1 });
            assert_eq!(count(&db, "vec")?, if mode == 1 { 3 } else { 2 });
            assert_eq!(summary(&db)?["copies"], 2);
        }
        Ok(())
    }

    #[test]
    fn bounded_backfill_crosses_empty_ranges_without_missing_later_duplicates() -> Result<()> {
        let (work, mut db) = Work::start(0)?;
        db.execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<?)
             INSERT INTO docs(id,root,path,name,ext,kind,mt,sz,n,err)
             SELECT 1000000+i,'A',i||'.txt',i||'.txt','txt','text',1,10000+i,1,'' FROM n",
            [IDLE_ROWS],
        )?;
        db.execute("UPDATE sqlite_sequence SET seq=2000000 WHERE name='docs'", [])?;
        work.add(&db, "A", "原件.txt", "采购合同 第一版")?;
        work.add(&db, "B", "副本.txt", "采购合同 第一版")?;
        db.execute("DELETE FROM dup_hash", [])?;
        let cursor = |db: &Connection| {
            db.query_row("SELECT prev FROM temp.dup_cursor WHERE id=1", [], |r| r.get::<_, i64>(0))
        };
        backfill_slice(&mut db, &|| false)?;
        assert_eq!(cursor(&db)?, 1000000 + IDLE_ROWS);
        assert_eq!(count(&db, "dup_hash")?, 0);
        backfill_slice(&mut db, &|| true)?;
        assert_eq!(cursor(&db)?, 1000000 + IDLE_ROWS);
        backfill_slice(&mut db, &|| false)?;
        assert_eq!(cursor(&db)?, 2000002);
        assert_eq!(summary(&db)?["copies"], 1);
        Ok(())
    }

    #[test]
    fn idle_backfill_and_hybrid_title_winner() -> Result<()> {
        let (w, mut db) = Work::start(0)?;
        w.add(&db, "A", "原件.txt", "采购合同 第一版")?;
        w.add(&db, "B", "采购.txt", "采购合同 第一版")?;
        db.execute("DELETE FROM dup_hash", [])?;
        let app = App::start(w.0.join("independent-app"))?;
        struct Shutdown(Arc<App>);
        impl Drop for Shutdown {
            fn drop(&mut self) {
                self.0.shutdown();
            }
        }
        let worker = Shutdown(app);
        backfill(&worker.0, &mut db)?;
        backfill(&worker.0, &mut db)?;
        assert_eq!(summary(&db)?["copies"], 1);
        let q = json!({"q":"采购","mode":"hybrid"});
        let result = search::run(&worker.0, &mut db, &q)?;
        assert_eq!(result["items"].as_array().unwrap().len(), 1);
        let displayed = &result["items"][0];
        assert_eq!(displayed["name"], "采购.txt");
        assert_eq!(displayed["matchType"], "both");
        assert_eq!(displayed["copies"][0]["name"], "原件.txt");
        let settings = Settings {
            squash_duplicates: false,
            ..Settings::default()
        };
        store::set(&db, "settings", &settings)?;
        let expanded = search::run(&worker.0, &mut db, &q)?;
        assert_eq!(expanded["items"].as_array().unwrap().len(), 2);
        assert!(expanded["items"][0]["copies"].is_null());
        Ok(())
    }
}
