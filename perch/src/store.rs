use super::*;
use sha2::{Digest, Sha256};
/// A status poll, query or restarted scanner must never recreate a missing
/// catalogue. Only initialisation and isolated test fixtures can create one.
pub fn connect(path: &Path) -> Result<Connection> {
    use rusqlite::OpenFlags;
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .context("无法重新打开索引，请检查索引位置、磁盘连接和访问权限")?;
    db.busy_timeout(Duration::from_secs(15))?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL; PRAGMA cache_size=-8192; PRAGMA temp_store=FILE; PRAGMA journal_size_limit=4194304;")?;
    db.set_prepared_statement_cache_capacity(48);
    Ok(db)
}

#[cfg(any(not(windows), test, feature = "field-qa"))]
pub(crate) fn create_new(path: &Path) -> Result<Connection> {
    fs::File::create_new(path)?;
    connect(path)
}

pub(crate) const APPLICATION_ID: i64 = 0x50455243; // PERC
pub(crate) const SCHEMA_VERSION: i64 = 26;
pub(crate) const COMPACT_VERSION: i64 = 25;
pub(super) fn has_pairs(db: &Connection) -> Result<bool> {
    identifiers::compact_format(db)
}
pub(crate) const SPAN_VERSION: i64 = 24;
mod identifiers;
mod repair;
#[cfg(test)]
mod paired53;

// Older parsers could omit CDATA runs while still reporting a successful parse.
// The old index cannot tell us which files used CDATA. Mark only formats
// routed through spreadsheet/slides (including OOXML with WPS extensions).
// Table existence is the migration marker, including after the queue drains.
const OFFICE_REFRESH: &str = "CREATE TABLE office_cdata_refresh(
    d INTEGER PRIMARY KEY REFERENCES docs(id) ON DELETE CASCADE,
    retry_after INTEGER DEFAULT 0
);";

fn mark_old_office_text(db: &Connection) -> Result<()> {
    const PRESENT: &str = "SELECT 1 FROM sqlite_schema WHERE type='table' AND name='office_cdata_refresh'";
    if db.prepare(PRESENT)?.exists([])? {
        return Ok(());
    }
    // Two launchers may observe the same old catalog. Check again with the
    // writer lock, and never expose an incomplete queue after interruption.
    let tx = rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
    if !tx.prepare(PRESENT)?.exists([])? {
        tx.execute_batch(OFFICE_REFRESH)?;
        tx.execute_batch(
            "INSERT INTO office_cdata_refresh(d)
             SELECT id FROM docs WHERE ext IN
               ('xlsx','xlsm','xltx','xltm','pptx','pptm','potx','potm','ppsx','ppsm','et','dps','wps')
             AND (n>0 OR err='文档没有可提取的文字')",
        )?;
    }
    tx.commit()?;
    Ok(())
}

// Sparse metadata only. Older profiles need no document reindex. Removing
// an entry also removes its marker, including when a root is detached.
const AUX_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS cloud_names(
    e INTEGER PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS failed_docs ON docs(id,ext,sz) WHERE err!='';
CREATE TABLE IF NOT EXISTS launch_usage(
    id TEXT PRIMARY KEY, opens INTEGER NOT NULL, last_open INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS rank_salt(
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    salt BLOB NOT NULL CHECK(length(salt)=32)
);
CREATE TABLE IF NOT EXISTS rank_preferences(
    digest BLOB NOT NULL CHECK(length(digest)=32),
    target INTEGER NOT NULL,
    entry INTEGER REFERENCES entries(id) ON DELETE CASCADE,
    launch TEXT REFERENCES launch_usage(id) ON DELETE CASCADE,
    mass REAL NOT NULL CHECK(mass>0 AND mass<=32),
    last_open INTEGER NOT NULL,
    PRIMARY KEY(digest,target),
    CHECK((entry IS NOT NULL AND entry=target AND target>0 AND launch IS NULL)
       OR (entry IS NULL AND target<0 AND launch IS NOT NULL))
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS rank_entry ON rank_preferences(entry);
CREATE INDEX IF NOT EXISTS rank_launch ON rank_preferences(launch);
CREATE INDEX IF NOT EXISTS rank_age ON rank_preferences(last_open);
CREATE TABLE IF NOT EXISTS rank_memory(
    digest BLOB NOT NULL,
    target INTEGER NOT NULL,
    daytime REAL NOT NULL CHECK(daytime BETWEEN 0 AND 32),
    evening REAL NOT NULL CHECK(evening BETWEEN 0 AND 32),
    consecutive INTEGER NOT NULL CHECK(consecutive BETWEEN 1 AND 8),
    PRIMARY KEY(digest,target),
    FOREIGN KEY(digest,target) REFERENCES rank_preferences(digest,target) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS rank_prefix(
    prefix BLOB NOT NULL CHECK(length(prefix)=32),
    digest BLOB NOT NULL,
    target INTEGER NOT NULL,
    PRIMARY KEY(prefix,digest,target),
    FOREIGN KEY(digest,target) REFERENCES rank_memory(digest,target) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS rank_prefix_owner ON rank_prefix(digest,target);";

pub(super) fn require_local_entry(db: &Connection, id: i64) -> Result<()> {
    ensure!(
        !db.prepare_cached("SELECT 1 FROM cloud_names WHERE e=?")?.exists([id])?,
        "文件尚未完整同步到本机，请先下载再更新索引"
    );
    Ok(())
}

pub fn init(db: &Connection) -> Result<()> {
    // Check identity before changing journal mode or creating anything.
    let app: i64 = db.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if app == APPLICATION_ID && matches!(version, SPAN_VERSION | COMPACT_VERSION | SCHEMA_VERSION) {
        let ready: bool = db.query_row(
            "SELECT count(*)=11 FROM sqlite_schema WHERE
             (type='table' AND name IN ('prefs','roots','entries','docs','c','vec','ft','tri'))
             OR (type='view' AND name IN ('selected_docs','current_docs','readable'))",
            [],
            |row| row.get(0),
        )?;
        ensure!(ready, "Perch 资料库结构不完整，未修改索引");
        identifiers::verify(db, version)?;
        db.execute_batch("PRAGMA journal_mode=WAL;")?;
        db.execute_batch(AUX_SCHEMA)?;
        mark_old_office_text(db)?;
        return Ok(());
    }
    let empty = app == 0
        && version == 0
        && !db.prepare("SELECT 1 FROM sqlite_schema LIMIT 1")?.exists([])?;
    ensure!(
        empty,
        "该数据库无法用于当前 Perch，请选择空的数据目录。原文件未修改。"
    );

    db.execute_batch("PRAGMA auto_vacuum=INCREMENTAL; PRAGMA journal_mode=WAL;")?;
    let tx = db.unchecked_transaction()?;
    names::init_entries(&tx)?;
    tx.execute_batch("
 CREATE TABLE prefs(k TEXT PRIMARY KEY,v TEXT NOT NULL);
 CREATE TABLE roots(path TEXT PRIMARY KEY, sem INTEGER NOT NULL DEFAULT 0, nv INTEGER NOT NULL DEFAULT 0);
 CREATE TABLE active(root TEXT PRIMARY KEY REFERENCES roots(path) ON DELETE CASCADE);
 CREATE TABLE docs(id INTEGER PRIMARY KEY AUTOINCREMENT, root TEXT NOT NULL REFERENCES roots(path) ON DELETE CASCADE, path TEXT UNIQUE NOT NULL, name TEXT NOT NULL, ext TEXT NOT NULL, kind TEXT NOT NULL, mt INTEGER,sz INTEGER,n INTEGER,err TEXT);
 CREATE INDEX dr ON docs(root);
 CREATE TABLE body_ext(ext TEXT PRIMARY KEY) WITHOUT ROWID;
 CREATE TABLE body_limits(ext TEXT PRIMARY KEY,max_bytes INTEGER NOT NULL) WITHOUT ROWID;
 CREATE VIEW selected_docs AS SELECT * FROM docs WHERE ext IN body_ext
    AND (docs.sz<=52428800 OR NOT EXISTS(SELECT 1 FROM body_limits b WHERE b.ext=docs.ext AND docs.sz>b.max_bytes));
 CREATE VIEW current_docs AS SELECT d.* FROM selected_docs d
    JOIN entries e ON d.path=e.path AND d.mt=e.mt AND d.sz=e.sz;
 CREATE TABLE c(id INTEGER PRIMARY KEY AUTOINCREMENT, d INTEGER NOT NULL REFERENCES docs ON DELETE CASCADE,pos INTEGER, loc TEXT, body TEXT, h BLOB, UNIQUE(d,pos));
 CREATE INDEX ch ON c(h);
 CREATE TABLE shared_body(h BLOB PRIMARY KEY, payload NOT NULL, uses INTEGER NOT NULL CHECK(uses>=0)) WITHOUT ROWID;
 CREATE TRIGGER shared_gc AFTER DELETE ON c WHEN old.body IS NULL BEGIN
 UPDATE shared_body SET uses=uses-1 WHERE h=old.h;
 DELETE FROM shared_body WHERE h=old.h AND uses=0;
 END;
 CREATE VIRTUAL TABLE ft USING fts5(terms,content='',contentless_delete=1,detail=none,tokenize='ascii');
 CREATE INDEX IF NOT EXISTS search_titles ON docs(length(name),mt DESC,id,name);
        CREATE VIRTUAL TABLE tri USING fts5(grams,content='',contentless_delete=1,detail=none,columnsize=1,tokenize='ascii tokenchars ''-_+./''');
 CREATE TRIGGER remove_tri BEFORE DELETE ON c BEGIN DELETE FROM tri WHERE rowid=old.id; END;
 CREATE TABLE vec(id INTEGER PRIMARY KEY REFERENCES c(id) ON DELETE CASCADE,d INTEGER NOT NULL,q BLOB NOT NULL);
 CREATE TABLE brief(id INTEGER PRIMARY KEY REFERENCES c ON DELETE CASCADE,h BLOB,body TEXT); CREATE INDEX bh ON brief(h); CREATE TABLE jobs(id INTEGER PRIMARY KEY REFERENCES c(id) ON DELETE CASCADE);
 CREATE TABLE fast_queue(id INTEGER PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE);
 CREATE TRIGGER remove_ft BEFORE DELETE ON c BEGIN DELETE FROM ft WHERE rowid=old.id; END;
 CREATE TRIGGER plus AFTER INSERT ON vec BEGIN UPDATE roots SET nv=nv+1 WHERE path=(SELECT root FROM docs WHERE id=new.d); END;
 CREATE TRIGGER minus BEFORE DELETE ON docs BEGIN UPDATE roots SET nv=nv-(SELECT count(*) FROM c JOIN vec USING(id) WHERE c.d=old.id) WHERE path=old.root AND sem!=0; END;
 ")?;
    tx.execute_batch(AUX_SCHEMA)?;
    tx.execute_batch(OFFICE_REFRESH)?;
    recognition::schema(&tx)?;
    duplicates::schema(&tx)?;
    names::schema(&tx)?;
    templates::schema(&tx)?;
    Settings::default().apply_scope(&tx)?;
    tx.pragma_update(None, "application_id", APPLICATION_ID)?;
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    tx.commit()?;
    Ok(())
}

pub fn pref<T: serde::de::DeserializeOwned + Default>(db: &Connection, k: &str) -> Result<T> {
    let value: Option<String> = db
        .query_row("SELECT v FROM prefs WHERE k=?", [k], |r| r.get(0))
        .optional()?;
    Ok(match value {
        Some(s) => serde_json::from_str(&s)?,
        None => T::default(),
    })
}
pub fn set(db: &Connection, k: &str, v: &impl Serialize) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO prefs VALUES(?,?)",
        params![k, serde_json::to_string(v)?],
    )?;
    Ok(())
}
pub fn kind(ext: &str) -> &'static str {
    match ext {
        "doc" | "dot" | "docx" | "docm" | "dotm" | "dotx" | "wps" | "wpt" | "rtf" => "word",
        "xls" | "xlt" | "xlsx" | "xlsm" | "xltm" | "xltx" | "et" | "ett" => "excel",
        "ppt" | "pot" | "pps" | "pptx" | "pptm" | "dps" | "dpt" | "potx" | "potm" | "ppsx" | "ppsm" => "ppt",
        "pdf" => "pdf",
        "ofd" => "ofd",
        "png" | "jpg" | "jpeg" | "svg" | "gif" | "tiff" | "bmp" | "webp" | "heic" | "avif"
        | "ico" | "tif" => "image",
        "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "bz2" | "tgz" | "zst" => "archive",
        e if parser::supported(e) => "text",
        _ => "other",
    }
}
#[cfg(windows)]
pub fn openable(e: &str) -> bool {
    parser::supported(e) || matches!(e, "doc" | "xls" | "ppt" | "wps" | "et" | "dps" | "rtf")
}
pub fn ext(p: &Path) -> String {
    p.extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}
pub use perch_index::{terms,index_identifier,identifier_query,decode,postings};

// The first copy stays inline. On the second identical chunk, move its body
// to shared storage, retaining independent document, position, FTS and vector
// records. Verify bytes (also across old codec versions) before sharing.
fn share(
    db: &Connection,
    find: &mut rusqlite::Statement<'_>,
    h: &[u8],
    body: &str,
    packed: &[u8],
) -> Result<bool> {
    // A second 64 byte payload already outweighs the new row in shared_body.
    // For tiny cells SQLite's inline text is still cheaper.
    if body.len() < 64 {
        return Ok(false);
    }
    let duplicate = find
        .query_row([h], |row| {
            let payload = row.get_ref(2)?;
            let equal = match payload {
                rusqlite::types::ValueRef::Text(v) => v == body.as_bytes(),
                rusqlite::types::ValueRef::Blob(v) if !packed.is_empty() && v == packed => true,
                // A damaged copy is not evidence of equality. Keep the new
                // text inline rather than aborting the entire write group.
                other => decode(other).is_ok_and(|s| s == body),
            };
            Ok((row.get::<_, i64>(0)?, row.get::<_, bool>(1)?, equal))
        })
        .optional()?;
    match duplicate {
        Some((_, true, true)) => {
            ensure!(
                db.prepare_cached("UPDATE shared_body SET uses=uses+1 WHERE h=?")?
                    .execute([h])?
                    == 1,
                "共享片段丢失"
            );
            Ok(true)
        }
        Some((cid, false, true)) => {
            let promoted=db.prepare_cached("INSERT OR IGNORE INTO shared_body(h,payload,uses) SELECT h,body,2 FROM c WHERE id=?")?.execute([cid])?;
            if promoted == 1 {
                db.prepare_cached("UPDATE c SET body=NULL WHERE id=?")?
                    .execute([cid])?;
                Ok(true)
            } else {
                Ok(false)
            }
        }
        _ => Ok(false),
    }
}
// Reuse work within a bounded write group, especially repeated workbook
// rows and templates. No cache survives the transaction.
#[derive(Default)]
pub struct Prepared {
    memo: HashMap<[u8; 16], (String, Vec<u8>, String)>,
    bytes: usize,
    pub(crate) forms: templates::Pool,
    zip: Option<zstd::bulk::Compressor<'static>>,
    short: perch_index::packing::Encoder,
    compact: bool,
}
impl Prepared {
    fn compress(&mut self, body: &str) -> Result<Vec<u8>> {
        if self.compact {
            return Ok(self.short.compress(body)?);
        }
        if !(128..=65536).contains(&body.len()) {
            return Ok(vec![]);
        }
        if self.zip.is_none() {
            self.zip = Some(zstd::bulk::Compressor::new(1)?);
        }
        Ok(self.zip.as_mut().unwrap().compress(body.as_bytes())?)
    }

    fn prepare(&mut self, h: [u8; 16], body: String) -> Result<()> {
        if !self.memo.get(&h).is_some_and(|r| r.0 == body) {
            let packed = self.compress(&body)?;
            let terms = postings(&body);
            let size = body.len() + packed.len() + terms.len();
            if self.bytes + size > 1_048_576 || self.memo.len() >= 384 {
                self.memo.clear();
                self.bytes = 0;
            }
            self.bytes += size;
            self.memo.insert(h, (body, packed, terms));
        }
        Ok(())
    }
}
pub(crate) fn put(
    cache: &mut Prepared,
    db: &Connection,
    root: &str,
    path: &str,
    mt: i64,
    sz: i64,
    err: &str,
    produce: impl FnOnce(&mut dyn FnMut(String, String) -> Result<()>) -> Result<()>,
) -> Result<()> {
    put_sized(cache, db, root, path, mt, sz, err, None, produce)
}

fn append_sample(summary: &mut String, text: &str) {
    summary.push(' ');
    summary.extend(text.split_whitespace().flat_map(str::chars).take(14));
}

// Staging knows the exact number of chunks before publishing, even on spill.
// Read the sample directly from staged text or validated duplicate replay.
// OCR may still arrive without a final chunk count.
fn put_sized(
    cache: &mut Prepared,
    db: &Connection,
    root: &str,
    path: &str,
    mt: i64,
    sz: i64,
    err: &str,
    expected: Option<usize>,
    produce: impl FnOnce(&mut dyn FnMut(String, String) -> Result<()>) -> Result<()>,
) -> Result<()> {
    let p = Path::new(path);
    let name = p.file_name().unwrap_or_default().to_string_lossy();
    let e = ext(p);
    let sem: i64 = db
        .prepare_cached("SELECT sem FROM roots WHERE path=?")?
        .query_row([root], |r| r.get(0))?;
    // Preserve matching vectors when a revised file is atomically replaced.
    let mut prior = std::collections::HashMap::<Vec<u8>, Vec<u8>>::new();
    if sem != 0 {
        let table = if sem == 1 { "c" } else { "brief" };
        let mut reuse=db.prepare_cached(&format!("SELECT t.h,v.q FROM docs d JOIN c ON c.d=d.id JOIN {table} t ON t.id=c.id JOIN vec v ON v.id=c.id WHERE d.path=? LIMIT 16384"))?;
        let mut rs = reuse.query([path])?;
        while let Some(row) = rs.next()? {
            prior.insert(row.get(0)?, row.get(1)?);
        }
    }
    db.prepare_cached("DELETE FROM docs WHERE path=?")?
        .execute([path])?;
    db.prepare_cached(
        "INSERT INTO docs(root,path,name,ext,kind,mt,sz,n,err) VALUES(?,?,?,?,?,?,?,?,?)",
    )?
    .execute(params![root, path, name, e, kind(&e), mt, sz, 0, err])?;
    let id = db.last_insert_rowid();
    let mut st = db.prepare_cached("INSERT INTO c(d,pos,loc,body,h) VALUES(?,?,?,?,?)")?;
    let mut f = db.prepare_cached("INSERT INTO ft(rowid,terms) VALUES(?,?)")?;
    let id_version = identifiers::version(db)?;
    let compact_ids = id_version >= COMPACT_VERSION;
    if compact_ids != cache.compact {
        cache.memo.clear();
        cache.bytes = 0;
        cache.compact = compact_ids;
    }
    let mut grams = String::new();
    let mut tri = db.prepare_cached("INSERT INTO tri(rowid,grams) VALUES(?,?)")?;

    let mut find = db.prepare_cached(
        "SELECT id,body IS NULL,coalesce(body,(SELECT payload FROM shared_body WHERE h=?1))
         FROM c WHERE h=?1 AND body IS NOT X'00' LIMIT 1",
    )?;
    let use_forms = matches!(kind(&e), "word" | "excel");
    let mut first = 0;
    let mut summary = String::with_capacity(320);
    summary.extend(
        p.file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .chars()
            .take(32),
    );
    let mut short_head = 0;
    let mut n = 0usize;
    let enqueue = |cid: i64, h: &[u8]| -> Result<()> {
        if let Some(q) = prior.get(h) {
            db.prepare_cached("INSERT INTO vec(id,d,q) VALUES(?,?,?)")?
                .execute(params![cid, id, q])?;
        } else {
            db.prepare_cached("INSERT INTO jobs VALUES(?)")?
                .execute([cid])?;
            if sem == 2 {
                db.prepare_cached("INSERT INTO fast_queue VALUES(?)")?
                    .execute([cid])?;
            }
        }
        Ok(())
    };
    produce(&mut |loc, body| {
        let h = Sha256::digest(body.as_bytes());
        let key: [u8; 16] = h[..16].try_into().unwrap();
        cache.prepare(key, body)?;
        let (body, packed, terms) = &cache.memo[&key];
        let shared = share(db, &mut find, &key, body, packed)?;
        let patch = if !shared && use_forms && templates::Pool::eligible(body, packed) {
            let stored = if packed.is_empty() {
                body.len()
            } else {
                packed.len().min(body.len())
            };
            cache.forms.encode(db, id, body, stored)?
        } else {
            None
        };
        if let Some((base, delta)) = patch {
            st.execute(params![id, n, loc, &[0u8][..], &key[..]])?;
            templates::attach(db, db.last_insert_rowid(), base, delta)?;
        } else if shared {
            st.execute(params![id, n, loc, rusqlite::types::Null, &key[..]])?;
        } else if packed.is_empty() || packed.len() >= body.len() {
            st.execute(params![id, n, loc, body, &key[..]])?;
        } else {
            st.execute(params![id, n, loc, packed, &key[..]])?;
        }
        let cid = db.last_insert_rowid();
        f.execute(params![cid, terms])?;
        if id_version == SCHEMA_VERSION {
            perch_index::index_with_pairs(&mut tri, cid, body, &mut grams)?;
        } else if compact_ids {
            perch_index::index_compact(&mut tri, cid, body, &mut grams)?;
        } else {
            index_identifier(&mut tri, cid, body)?;
        }
        if n == 0 {
            first = cid;
            summary.push(' ');
            let mut chars = body.split_whitespace().flat_map(str::chars);
            summary.extend(chars.by_ref().take(32));
            short_head = summary.len();
            if expected.unwrap_or(1) == 1 {
                summary.extend(chars.take(40));
            }
        } else if expected.is_some_and(|len| n == len / 3 || n == len * 2 / 3 || n + 1 == len) {
            append_sample(&mut summary, body);
        }
        if sem == 1 {
            enqueue(cid, &h[..16])?
        }
        n += 1;
        Ok(())
    })?;
    ensure!(expected.is_none_or(|len| len == n), "正文片段数量发生变化");
    if n > 0 {
        db.prepare_cached("UPDATE docs SET n=? WHERE id=?")?
            .execute(params![n, id])?;
        if expected.is_none() && n > 1 {
            summary.truncate(short_head);
            let mut sample = db.prepare_cached("SELECT body FROM readable WHERE d=? AND pos=?")?;
            let mut last = 0;
            for j in [n / 3, n * 2 / 3, n - 1] {
                if j != last {
                    let body = sample.query_row(params![id, j], |r| decode(r.get_ref(0)?))?;
                    append_sample(&mut summary, &body);
                    last = j;
                }
            }
        }
        let h = Sha256::digest(summary.as_bytes());
        // The summary has an independent text hash. next_batch already accepts
        // both plain UTF-8 text and a zstd frame through decode().
        let packed = cache.compress(&summary)?;
        let mut brief = db.prepare_cached("INSERT INTO brief VALUES(?,?,?)")?;
        if !packed.is_empty() && packed.len() < summary.len() {
            brief.execute(params![first, &h[..16], packed])?;
        } else {
            brief.execute(params![first, &h[..16], summary])?;
        }
        if sem == 2 {
            enqueue(first, &h[..16])?
        }
    }
    Ok(())
}
#[cfg(test)]
pub fn insert(
    db: &Connection,
    root: &str,
    path: &str,
    mt: i64,
    sz: i64,
    pieces: &[(String, String)],
    err: &str,
) -> Result<()> {
    put(
        &mut Prepared::default(),
        db,
        root,
        path,
        mt,
        sz,
        err,
        |sink| {
            for (loc, t) in pieces {
                sink(loc.clone(), t.clone())?
            }
            Ok(())
        },
    )
}
// Extract outside the WAL writer lock. Keep small documents in memory and
// append excess data to the same delete-on-close scratch file as XLSX.
#[derive(Default)]
pub(super) struct Stage {
    probe: duplicates::Probe,
    parts: Vec<(String, String)>,
    spill: Option<std::io::BufWriter<fs::File>>,
    count: usize,
    pub bytes: usize,
}

// An unreadable old payload disqualifies the metadata-only shortcut. The
// caller already has fresh text to publish. SQLite and cancellation errors
// are handled separately and still abort the write.
#[derive(Default)]
struct BodyCheck {
    decoder: Option<zstd::bulk::Decompressor<'static>>,
    scratch: Vec<u8>,
}
impl BodyCheck {
    fn matches(&mut self, old: rusqlite::types::ValueRef<'_>, text: &str) -> Result<bool> {
        use rusqlite::types::ValueRef;
        match old {
            ValueRef::Text(t) => Ok(t == text.as_bytes()),
            ValueRef::Blob(b) if templates::encoded(b) => {
                Ok(templates::restore(b).is_some_and(|s|s==text))
            }
            ValueRef::Blob(b) if text.len() <= 65536 => {
                if self.scratch.len() < text.len() {
                    self.scratch.resize(text.len(), 0);
                }
                let out = &mut self.scratch[..text.len()];
                let n = if perch_index::packing::encoded(b) {
                    perch_index::packing::restore_into(b, out)
                } else {
                    if self.decoder.is_none() {
                        self.decoder = Some(zstd::bulk::Decompressor::new()?);
                    }
                    self.decoder.as_mut().unwrap().decompress_to_buffer(b, &mut *out).ok()
                };
                Ok(n == Some(text.len()) && out == text.as_bytes())
            }
            _ => Ok(false),
        }
    }
}
impl Stage {
    // A save, sync or unzip may update mtime without changing extracted text.
    // Compare each original byte and location under the writer transaction;
    // never infer content equality from an mtime, size or truncated digest.
    // Replayed files and scratch-backed very large files use the ordinary path.
    fn refresh_if_identical(
        &self,
        db: &Connection,
        root: &str,
        path: &str,
        mt: i64,
        sz: i64,
        cancel: &dyn Fn() -> bool,
    ) -> Result<bool> {
        if self.spill.is_some() || self.parts.is_empty() || self.probe.source.is_some() {
            return Ok(false);
        }
        let id: Option<i64> = db
            .prepare_cached("SELECT id FROM docs WHERE path=? AND root=? AND err='' AND n=?")?
            .query_row(params![path, root, self.parts.len()], |r| r.get(0))
            .optional()?;
        let Some(id) = id else { return Ok(false) };
        {
            let mut stmt =
                db.prepare_cached("SELECT pos,loc,body FROM readable WHERE d=? ORDER BY pos")?;
            let mut rows = stmt.query([id])?;
            let mut check = BodyCheck::default();
            for (i, (loc, text)) in self.parts.iter().enumerate() {
                ensure!(!cancel(), "已暂停");
                let Some(row) = rows.next()? else {
                    return Ok(false);
                };
                if row.get_ref(0)?.as_i64().ok() != Some(i as i64)
                    || row.get_ref(1)?.as_str().ok() != Some(loc.as_str())
                    || !check.matches(row.get_ref(2)?, text)?
                {
                    return Ok(false);
                }
            }
            if rows.next()?.is_some() {
                return Ok(false);
            }
        }
        // OCR checkpoints are invalidated by entries.mt/sz triggers. Raw file
        // bytes, unlike their text, may have changed. Drop any stale file hash;
        // Probe::record will attach a new one only if it has actually been read.
        db.prepare_cached("DELETE FROM dup_hash WHERE d=?")?
            .execute([id])?;
        db.prepare_cached("UPDATE docs SET mt=?,sz=? WHERE id=?")?
            .execute(params![mt, sz, id])?;
        // The ordinary replacement path removes this marker by FK cascade.
        // Equal text keeps its document ID, so acknowledge it explicitly.
        db.prepare_cached("DELETE FROM office_cdata_refresh WHERE d=?")?
            .execute([id])?;
        Ok(true)
    }
    fn append(&mut self, loc: String, text: String) -> Result<()> {
        use std::io::Write;
        self.bytes += loc.len() + text.len() + 64;
        if self.bytes <= 1_048_576 {
            self.parts.push((loc, text));
        } else {
            if self.spill.is_none() {
                self.spill = Some(std::io::BufWriter::with_capacity(
                    128 * 1024,
                    parser::scratch()?,
                ));
            }
            let file = self.spill.as_mut().unwrap();
            for raw in [loc, text] {
                file.write_all(&u32::try_from(raw.len())?.to_le_bytes())?;
                file.write_all(raw.as_bytes())?;
            }
            self.count += 1;
        }
        Ok(())
    }
    fn emit(
        &mut self,
        cancel: &dyn Fn() -> bool,
        sink: &mut dyn FnMut(String, String) -> Result<()>,
    ) -> Result<()> {
        use std::io::{Read, Seek};
        for (loc, text) in self.parts.drain(..) {
            ensure!(!cancel(), "已暂停");
            sink(loc, text)?;
        }
        if let Some(spill) = self.spill.take() {
            let mut file = spill.into_inner()?;
            file.rewind()?;
            let mut reader = std::io::BufReader::with_capacity(128 * 1024, file);
            let mut read = || -> Result<String> {
                let mut len = [0; 4];
                reader.read_exact(&mut len)?;
                let size = u32::from_le_bytes(len) as usize;
                ensure!(size <= 1_048_576, "临时文本片段过长");
                let mut raw = vec![0; size];
                reader.read_exact(&mut raw)?;
                Ok(String::from_utf8(raw)?)
            };
            for _ in 0..self.count {
                ensure!(!cancel(), "已暂停");
                sink(read()?, read()?)?;
            }
        }
        Ok(())
    }
}
pub(super) fn stage(
    db: &Connection,
    path: &str,
    mt: i64,
    sz: i64,
    reread: bool,
    cancel: &dyn Fn() -> bool,
) -> Result<Stage> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let p = Path::new(path);
        // A file may have grown while waiting in the extraction queue.
        ensure!(scanner::local_stat(p)? == (mt, sz), "文件已更改，等待刷新");
        scope::check_size(db, p, sz)?;
        // A direct write notification with an unchanged stamp can also
        // describe an entire set of synced copies. Never borrow the old text
        // of a peer whose bytes were updated in the same burst.
        let probe = if reread {
            duplicates::Probe::default()
        } else {
            duplicates::probe(db, path, mt, sz, cancel)?
        };
        let mut out = Stage {
            probe,
            ..Default::default()
        };
        if out.probe.source.is_none() {
            parser::stream(Path::new(path), &mut |loc, text| {
                ensure!(!cancel(), "已暂停");
                out.append(loc, text)
            })?;
        }
        Ok(out)
    }))
    .unwrap_or_else(|_| Err(anyhow::anyhow!("读取失败，解析器异常")))
}
#[cfg(test)]
pub fn ingest(
    tx: &Connection,
    cache: &mut Prepared,
    root: &str,
    path: &str,
    mt: i64,
    sz: i64,
    cancel: &dyn Fn() -> bool,
) -> Result<()> {
    publish(
        tx,
        cache,
        root,
        path,
        mt,
        sz,
        cancel,
        stage(tx, path, mt, sz, false, cancel),
        false,
    )
}
pub(super) fn publish(
    tx: &Connection,
    cache: &mut Prepared,
    root: &str,
    path: &str,
    mt: i64,
    sz: i64,
    cancel: &dyn Fn() -> bool,
    staged: Result<Stage>,
    grouped: bool,
) -> Result<()> {
    let p = Path::new(path);
    if cancel()
        || scanner::local_stat(p).ok() != Some((mt, sz))
        || !tx
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM active WHERE root=?1) AND ?2 IN body_ext AND NOT EXISTS(SELECT 1 FROM body_limits WHERE ext=?2 AND max_bytes<?3)")?
            .query_row(params![root, ext(p), sz], |r| r.get::<_, bool>(0))?
    {
        return Ok(());
    }
    // FTS5 flushes pending postings on SAVEPOINT. Successful stages can
    // share one segment inside the scanner's rollback-on-drop transaction.
    // Known parse errors still need their individual error record.
    let isolated = !grouped || staged.is_err();
    if isolated {
        tx.execute_batch("SAVEPOINT document")?;
    } else {
        ensure!(!tx.is_autocommit(), "缺少批量写入事务");
    }
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut staged = staged?;
        ensure!(!cancel(), "已暂停");
        if staged.refresh_if_identical(tx, root, path, mt, sz, cancel)? {
            return staged.probe.record(tx, path);
        }
        let expected = Some(if let Some(source) = staged.probe.source {
            staged.probe.replay_len(tx, source)?
        } else {
            staged.parts.len() + staged.count
        });
        put_sized(cache, tx, root, path, mt, sz, "", expected, |sink| {
            if let Some(source) = staged.probe.source {
                return duplicates::replay(tx, source, cancel, sink);
            }
            staged.emit(cancel, sink)
        })?;
        staged.probe.record(tx, path)
    }))
    .unwrap_or_else(|_| Err(anyhow::anyhow!("读取失败，解析器异常")));
    if !isolated {
        ensure!(!cancel() && scanner::local_stat(p).ok() == Some((mt, sz)), "索引任务或源文件已改变");
        return res;
    }
    if cancel() || scanner::local_stat(p).ok() != Some((mt, sz)) {
        tx.execute_batch("ROLLBACK TO document; RELEASE document")?;
        return Ok(());
    }
    if let Err(e) = res {
        if e.downcast_ref::<rusqlite::Error>().is_some() {
            return Err(e);
        }
        tx.execute_batch("ROLLBACK TO document")?;
        // Only a refresh of an unchanged, previously searchable snapshot may
        // retain its old text on failure. Do not replay this partial text as a
        // duplicate. A real modification still takes the normal error path.
        // Back off after transient I/O failures without opening the file on
        // every restart. Permanent format errors wait for a changed file.
        let transient = e.chain().any(|cause| cause.is::<std::io::Error>());
        let retained = tx.prepare_cached(
            "UPDATE office_cdata_refresh SET retry_after=CASE WHEN ? THEN unixepoch()+300 END WHERE d=(
             SELECT id FROM docs WHERE root=? AND path=? AND mt=? AND sz=? AND n>0 AND err='')",
        )?.execute(params![transient, root, path, mt, sz])?;
        if retained == 0 {
            let msg = format!("{e:#}").chars().take(240).collect::<String>();
            put(cache, tx, root, path, mt, sz, &msg, |_| Ok(()))?;
        }
    }
    tx.execute_batch("RELEASE document")?;
    Ok(())
}
#[cfg(test)]
pub fn semantic(db: &mut Connection, path: &str, mode: i64) -> Result<()> {
    policy(db, path, mode, true)
}
pub fn policy(db: &mut Connection, path: &str, mode: i64, full: bool) -> Result<()> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let old: i64 = tx
        .query_row("SELECT sem FROM roots WHERE path=?", [path], |row| {
            row.get(0)
        })
        .context("未找到文件夹")?;
    if !full {
        tx.execute("DELETE FROM active WHERE root=?", [path])?;
        tx.execute("DELETE FROM docs WHERE root=?", [path])?;
        tx.execute("UPDATE roots SET sem=0,nv=0 WHERE path=?", [path])?;
        tx.commit()?;
        return Ok(());
    }
    tx.execute("INSERT OR IGNORE INTO active VALUES(?)", [path])?;
    if old == mode {
        tx.commit()?;
        return Ok(());
    }
    tx.execute(
        "UPDATE roots SET sem=?,nv=0 WHERE path=?",
        params![mode, path],
    )?;
    if old != 0 {
        let cond = if old == 2 { " AND c.pos=0" } else { "" };
        for table in ["jobs", "vec"] {
            tx.execute(&format!("DELETE FROM {table} WHERE id IN (SELECT c.id FROM docs JOIN c ON c.d=docs.id WHERE root=?{cond})"),[path])?;
        }
    }
    if mode == 1 {
        tx.execute(
            "INSERT OR IGNORE INTO jobs SELECT c.id FROM selected_docs d JOIN c ON c.d=d.id WHERE root=?",
            [path],
        )?;
    } else if mode == 2 {
        tx.execute("INSERT OR IGNORE INTO jobs SELECT c.id FROM selected_docs d JOIN c ON c.d=d.id AND c.pos=0 WHERE root=?",[path])?;
        tx.execute("INSERT OR IGNORE INTO fast_queue SELECT c.id FROM selected_docs d JOIN c ON c.d=d.id AND c.pos=0 WHERE root=?",[path])?;
    }
    tx.commit()?;
    Ok(())
}
type Batch = Vec<(i64, i64, String)>;
#[cfg(test)]
pub fn next_batch(db: &mut Connection) -> Result<Batch> {
    Ok(next_batch_budget(db, model::EMBED_SLOTS)?.0)
}
pub fn next_batch_budget(db: &mut Connection, limit: usize) -> Result<(Batch, usize)> {
    let limit = limit.min(model::EMBED_SLOTS);
    if limit == 0 {
        return Ok((Vec::new(), 0));
    }
    let mut reused = 0;
    let mut batch = Vec::new();
    let queue = if db.query_row("SELECT EXISTS(SELECT 1 FROM fast_queue)", [], |row| {
        row.get::<_, bool>(0)
    })? {
        "fast_queue"
    } else {
        "jobs"
    };
    // Fetch only identifiers up front. Decode on demand after the vector reuse
    // check so a busy foreground never pays to inflate eight pending rows.
    let mut st=db.prepare_cached(&format!("SELECT j.id,r.sem FROM {queue} j CROSS JOIN c ON c.id=j.id JOIN docs d ON d.id=c.d JOIN roots r ON r.path=d.root ORDER BY j.id LIMIT 8"))?;
    let list = st
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(st);
    let mut bytes = 0;
    for (id, mode) in list {
        let src = if mode == 1 { "c" } else { "brief" };
        let sql=format!("SELECT v.id FROM {src} t JOIN vec v ON v.id=t.id JOIN docs d ON d.id=v.d JOIN roots r ON r.path=d.root WHERE t.h=(SELECT h FROM {src} WHERE id=?) AND r.sem=? LIMIT 1");
        let source: Option<i64> = db
            .prepare_cached(&sql)?
            .query_row(params![id, mode], |r| r.get(0))
            .optional()?;
        if let Some(source) = source {
            // Loading a different model clears vec. Fetch the actual payload
            // under the writer lock and recheck both hashes / inference modes
            // in case the source changed after the speculative lookup.
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            tx.prepare_cached(&format!(
                "INSERT OR IGNORE INTO vec(id,d,q)
                 SELECT c.id,c.d,v.q FROM c JOIN jobs j ON j.id=c.id
                 JOIN docs d ON d.id=c.d JOIN roots r ON r.path=d.root
                 JOIN {src} target ON target.id=c.id
                 JOIN {src} original ON original.id=?1 AND original.h=target.h
                 JOIN vec v ON v.id=original.id JOIN docs dv ON dv.id=v.d
                 JOIN roots rv ON rv.path=dv.root
                 WHERE c.id=?2 AND r.sem=?3 AND rv.sem=?3"
            ))?.execute(params![source,id,mode])?;
            reused += tx.execute(
                "DELETE FROM jobs WHERE id=? AND EXISTS(SELECT 1 FROM vec WHERE id=jobs.id)",
                [id],
            )?;
            tx.commit()?;
        } else {
            let sql = if mode == 1 {
                "SELECT b.body FROM readable b JOIN jobs j ON j.id=b.id WHERE b.id=?"
            } else {
                "SELECT b.body FROM brief b JOIN jobs j ON j.id=b.id WHERE b.id=?"
            };
            let found = db.prepare_cached(sql)?.query_row([id], |r| decode(r.get_ref(0)?)).optional()?;
            let body = match found {
                Some(text) => text,
                None => match repair::missing(db,id,mode)? {
                    Some(text) => text,
                    None => continue,
                },
            };
            if batch.iter().any(|(_, m, s)| m == &mode && s == &body) {
                continue;
            }
            // Hand the scanner exactly one inference quantum. It checks
            // foreground demand before taking another batch.
            if !model::fits_batch(batch.len(), bytes, body.len()) {
                break;
            }
            bytes += body.len();
            batch.push((id, mode, body));
            if batch.len() == limit {
                break;
            }
        }
    }
    Ok((batch, reused))
}
#[cfg(test)]
pub fn write_batch(
    db: &mut Connection,
    batch: &[(i64, i64, String)],
    vs: Vec<Vec<f32>>,
    model: &Model,
) -> Result<()> {
    write_batch_count(db, batch, vs, model).map(|_| ())
}
pub fn write_batch_count(
    db: &mut Connection,
    batch: &[(i64, i64, String)],
    vs: Vec<Vec<f32>>,
    model: &Model,
) -> Result<usize> {
    let mut committed = 0;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if pref::<Model>(&tx, "model")?.hash != model.hash {
        return Ok(0);
    }
    ensure!(batch.len() == vs.len(), "向量和批次长度不一致");
    for ((id, mode, _), v) in batch.iter().zip(vs) {
        let q = vectors::pack(&v)?;
        let src = if *mode == 1 { "c" } else { "brief" };
        tx.prepare_cached(&format!("INSERT OR IGNORE INTO vec(id,d,q) SELECT c.id,c.d,?1 FROM {src} t JOIN c ON c.id=t.id JOIN jobs j ON j.id=t.id JOIN docs d ON d.id=c.d JOIN roots r ON r.path=d.root WHERE t.h=(SELECT h FROM {src} WHERE id=?2) AND r.sem=?3"))?.execute(params![q,id,mode])?;
        committed += tx.prepare_cached(&format!("DELETE FROM jobs WHERE id IN (SELECT id FROM {src} WHERE h=(SELECT h FROM {src} WHERE id=?)) AND EXISTS(SELECT 1 FROM vec WHERE id=jobs.id)"))?.execute([id])?;
    }
    tx.commit()?;
    Ok(committed)
}

/// Compact the catalog in bounded batches. Keep chunk ids, postings and all
/// embedding inputs intact. Interrupted compaction can be repeated at any time.
pub fn compact(db: &mut Connection, stop: &AtomicBool) -> Result<()> {
    let mut cursor = 0i64;
    let mut zip = zstd::bulk::Compressor::new(1)?;
    loop {
        ensure!(!stop.load(SeqCst), "整理已取消");
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let batch = {
            let mut st=tx.prepare_cached("SELECT id,body FROM c WHERE id>? AND typeof(body)='text' AND length(CAST(body AS BLOB)) BETWEEN 128 AND 65536 ORDER BY id LIMIT 256")?;
            let rows = st.query_map([cursor], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if batch.is_empty() {
            break;
        }
        for (id, body) in batch {
            ensure!(!stop.load(SeqCst), "整理已取消");
            cursor = id;
            let packed = zip.compress(body.as_bytes())?;
            if packed.len() < body.len() {
                tx.prepare_cached("UPDATE c SET body=? WHERE id=?")?
                    .execute(params![packed, id])?;
            }
        }
        tx.commit()?;
    }
    // Recheck unshared payloads on explicit compaction.
    // One representative per group. Move only byte-identical records.
    let mut h0 = Vec::<u8>::new();
    loop {
        ensure!(!stop.load(SeqCst), "整理已取消");
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let keys = {
            let mut st=tx.prepare("SELECT h FROM c WHERE h>? GROUP BY h HAVING count(*)>1 AND count(body)>0 LIMIT 128")?;
            let keys = st
                .query_map([&h0], |r| r.get::<_, Vec<u8>>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            keys
        };
        if keys.is_empty() {
            break;
        }
        for h in keys {
            ensure!(!stop.load(SeqCst), "整理已取消");
            let new=tx.prepare_cached("INSERT OR IGNORE INTO shared_body(h,payload,uses) SELECT h,body,0 FROM c WHERE h=? AND body IS NOT X'00' AND (typeof(body)='blob' OR length(CAST(body AS BLOB))>=64) LIMIT 1")?.execute([&h])?;
            let n=tx.prepare_cached("UPDATE c SET body=NULL WHERE h=?1 AND body=(SELECT payload FROM shared_body WHERE h=?1)")?.execute([&h])?;
            if n > 0 {
                tx.execute(
                    "UPDATE shared_body SET uses=uses+? WHERE h=?",
                    params![n, h],
                )?;
            } else if new == 1 {
                tx.execute("DELETE FROM shared_body WHERE h=?", [&h])?;
            }
            h0 = h;
        }
        tx.commit()?;
    }
    templates::compact(db,stop)?;
    names::compact(db,stop)?;
    identifiers::repack(db, || stop.load(SeqCst))?;
    finish_compaction(db, || stop.load(SeqCst))
}

fn finish_compaction(db: &Connection, stopped: impl Fn() -> bool) -> Result<()> {
    // Each SQLite operation completes atomically. On shutdown, do not start
    // another long merge or a full rewrite after the current operation ends.
    for sql in [
        "PRAGMA wal_checkpoint(TRUNCATE)",
        "INSERT INTO ft(ft) VALUES('optimize')",
        "INSERT INTO tri(tri) VALUES('optimize')",
        "VACUUM",
        "PRAGMA wal_checkpoint(TRUNCATE)",
    ] {
        ensure!(!stopped(), "整理已取消");
        db.execute_batch(sql)?;
    }
    Ok(())
}

/// A complete, confirmed cache reset can clear the entire posting list at once.
/// Schema, derived data and trigger changes commit together or roll back together.
pub fn clear_text(tx: &Connection) -> Result<()> {
    tx.execute_batch(
        "DROP TRIGGER remove_ft; DROP TRIGGER remove_tri;
        INSERT INTO ft(ft) VALUES('delete-all'); INSERT INTO tri(tri) VALUES('delete-all');
        UPDATE roots SET sem=0,nv=0;
        DELETE FROM fast_queue; DELETE FROM jobs; DELETE FROM vec; DELETE FROM brief;
        DELETE FROM c; DELETE FROM shared_body; DELETE FROM docs; DELETE FROM active; DELETE FROM ocr_runs;
        CREATE TRIGGER remove_tri BEFORE DELETE ON c BEGIN DELETE FROM tri WHERE rowid=old.id; END;
        CREATE TRIGGER remove_ft BEFORE DELETE ON c BEGIN DELETE FROM ft WHERE rowid=old.id; END;",
    )?;
    if !identifiers::compact_format(tx)? {
        identifiers::replace_empty(tx)?;
    }
    Ok(())
}

#[cfg(test)]
mod index_tests {
    use super::*;
    #[test]
    fn office_refresh_seed_once_preserves_policy_and_identical_chunks() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("PRAGMA foreign_keys=ON")?;
        init(&db)?;
        db.execute_batch(
            "INSERT INTO roots(path) VALUES('r');
                 INSERT INTO active VALUES('r');
                 DELETE FROM body_ext;
                 INSERT INTO body_ext VALUES('xlsx');
                 DROP TABLE office_cdata_refresh;",
        )?;
        let parts = vec![("表".into(), "已建正文".into())];
        for name in ["a.xlsx", "b.pptx", "c.docx", "d.ofd", "e.txt", "f.xlsm"] {
            insert(&db, "r", &format!("r/{name}"), 10, 20, &parts, "")?;
        }
        insert(&db, "r", "r/g.pptm", 10, 20, &[], "文档没有可提取的文字")?;
        insert(
            &db,
            "r",
            "r/h.pptm",
            10,
            20,
            &[],
            "Office 文件已加密，需要密码",
        )?;
        init(&db)?;
        let queued = || -> Result<Vec<String>> {
            let mut stmt = db.prepare(
                "SELECT name FROM docs JOIN office_cdata_refresh f ON docs.id=f.d ORDER BY name",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        };
        assert_eq!(queued()?, ["a.xlsx", "b.pptx", "f.xlsm", "g.pptm"]);
        assert_eq!(
            db.query_row("SELECT count(*) FROM selected_docs", [], |r| r
                .get::<_, i64>(0))?,
            1
        );
        let stage = Stage {
            parts,
            ..Default::default()
        };
        assert!(stage.refresh_if_identical(&db, "r", "r/a.xlsx", 10, 20, &|| false)?);
        db.execute("DELETE FROM docs WHERE name='b.pptx'", [])?;
        init(&db)?;
        assert_eq!(queued()?, ["f.xlsm", "g.pptm"]);
        db.execute("DELETE FROM roots", [])?;
        assert!(queued()?.is_empty());
        Ok(())
    }

    #[test]
    fn office_refresh_keeps_old_text_on_interruption_and_blocks_stale_replay() -> Result<()> {
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let folder =
            std::env::temp_dir().join(format!("perch-office-{:016x}", getrandom::u64().unwrap()));
        fs::create_dir(&folder)?;
        let _guard = Cleanup(folder.clone());
        let root = folder.to_str().unwrap();
        let file = folder.join("pending.xlsx");
        let path = file.to_str().unwrap();
        let copy = folder.join("copy.xlsx");
        fs::write(&file, "测试副本")?;
        fs::copy(&file, &copy)?;
        let (mt, sz) = scanner::local_stat(&file)?;
        let db = Connection::open_in_memory()?;
        db.execute_batch("PRAGMA foreign_keys=ON")?;
        init(&db)?;
        db.execute("INSERT INTO roots(path) VALUES(?)", [root])?;
        db.execute("INSERT INTO active VALUES(?)", [root])?;
        db.execute("INSERT OR IGNORE INTO body_ext VALUES('xlsx')", [])?;
        insert(
            &db,
            root,
            path,
            mt,
            sz,
            &[("表".into(), "旧结果".into())],
            "",
        )?;
        db.execute(
            "INSERT INTO office_cdata_refresh(d) SELECT id FROM docs",
            [],
        )?;
        let can_replay = || -> Result<bool> {
            let (copy_mt, copy_sz) = scanner::local_stat(&copy)?;
            Ok(
                duplicates::probe(&db, copy.to_str().unwrap(), copy_mt, copy_sz, &|| false)?
                    .source
                    .is_some(),
            )
        };
        let write = |cancel: bool, staged: Result<Stage>| {
            publish(
                &db,
                &mut Prepared::default(),
                root,
                path,
                mt,
                sz,
                &|| cancel,
                staged,
                false,
            )
        };
        let body = || -> Result<String> {
            Ok(db.query_row("SELECT body FROM readable", [], |r| decode(r.get_ref(0)?))?)
        };
        assert!(!can_replay()?);
        write(true, Err(anyhow::anyhow!("暂停")))?;
        assert_eq!(body()?, "旧结果");
        assert!(db
            .prepare("SELECT 1 FROM office_cdata_refresh WHERE retry_after=0")?
            .exists([])?);
        write(
            false,
            Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied).into()),
        )?;
        assert!(db
            .prepare("SELECT 1 FROM office_cdata_refresh WHERE retry_after>unixepoch()")?
            .exists([])?);
        assert_eq!(body()?, "旧结果");
        write(false, Err(anyhow::anyhow!("格式不正确")))?;
        assert!(db
            .prepare("SELECT 1 FROM office_cdata_refresh WHERE retry_after IS NULL")?
            .exists([])?);
        assert_eq!(body()?, "旧结果");
        assert!(!can_replay()?);
        write(
            false,
            Ok(Stage {
                parts: vec![("表".into(), "新结果".into())],
                ..Default::default()
            }),
        )?;
        assert_eq!(body()?, "新结果");
        assert!(!db
            .prepare("SELECT 1 FROM office_cdata_refresh")?
            .exists([])?);
        assert!(can_replay()?);
        Ok(())
    }

    #[test]
    fn new_catalog_has_perch_identity_and_reopen_does_not_rebuild() -> Result<()> {
        let db = Connection::open_in_memory()?;
        init(&db)?;
        assert_eq!(
            db.pragma_query_value(None, "application_id", |row| row.get::<_, i64>(0))?,
            APPLICATION_ID
        );
        assert_eq!(
            db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?,
            SCHEMA_VERSION
        );
        assert_eq!(
            db.pragma_query_value(None, "auto_vacuum", |row| row.get::<_, i64>(0))?,
            2
        );
        set(&db, "paused", &true)?;
        db.execute("INSERT INTO roots(path) VALUES('manual')", [])?;
        let writes = db.total_changes();
        init(&db)?;
        assert_eq!(db.total_changes(), writes);
        assert!(pref::<bool>(&db, "paused")?);
        assert_eq!(
            db.query_row("SELECT count(*) FROM active", [], |row| row
                .get::<_, i64>(0))?,
            0
        );
        Ok(())
    }

    #[test]
    fn rejects_foreign_or_incomplete_catalog_before_touching_disk() -> Result<()> {
        let path = std::env::temp_dir().join(format!(
            "perch-db-{:016x}.sqlite3",
            getrandom::u64().unwrap()
        ));
        for (app, version) in [
            (0, 0),
            (0, SCHEMA_VERSION - 1),
            (0, SCHEMA_VERSION),
            (APPLICATION_ID, SCHEMA_VERSION - 1),
            (APPLICATION_ID, SCHEMA_VERSION + 1),
            (APPLICATION_ID, SCHEMA_VERSION),
        ] {
            {
                let db = Connection::open(&path)?;
                db.execute_batch("CREATE TABLE note(t); INSERT INTO note VALUES('unchanged');")?;
                db.pragma_update(None, "application_id", app)?;
                db.pragma_update(None, "user_version", version)?;
            }
            let before = fs::read(&path)?;
            let db = connect(&path)?;
            assert!(init(&db).is_err());
            drop(db);
            assert_eq!(fs::read(&path)?, before);
            fs::remove_file(&path)?;
        }
        Ok(())
    }

    #[test]
    fn postings_match_reference_tokens() {
        let long = format!("资产台账a{}附录", "BC3".repeat(70));
        for sample in [
            "中文文档检索。测试 测量 test001 A-123",
            "aA2-XY_333.50_MW 2026验证",
            "○㐀𠀚日誌。カタカナ 123① 资料总表",
            "A三A B四A 2025年5月a",
            "🦜 Перевод. 资产审核 aA2\n\t",
            &long,
        ] {
            let old: HashSet<_> = terms(sample, false).into_iter().collect();
            let new: HashSet<_> = postings(sample)
                .split(' ')
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            assert_eq!(old, new, "{sample}");
        }
    }

    #[test]
    fn streamed_and_staged_briefs_preserve_original_sampling_and_hash() -> Result<()> {
        let db = Connection::open_in_memory()?;
        init(&db)?;
        db.execute("INSERT INTO roots(path,sem) VALUES('docs',2)", [])?;
        let mut cache = Prepared::default();
        for n in 1usize..=13 {
            let parts: Vec<_> = (0..n)
                .map(|i| format!("{i}\t项目 值　{}\n", "甲 乙𠀚 A".repeat(40)))
                .collect();
            let mut want = String::from("报告");
            let mut positions = vec![0, n / 3, n * 2 / 3, n - 1];
            positions.dedup();
            for i in positions {
                let limit = if n == 1 {
                    72
                } else if i == 0 {
                    32
                } else {
                    14
                };
                want.push(' ');
                want.extend(parts[i].chars().filter(|c| !c.is_whitespace()).take(limit));
            }
            for expected in [None, Some(n)] {
                put_sized(
                    &mut cache,
                    &db,
                    "docs",
                    "docs/报告.txt",
                    1,
                    42,
                    "",
                    expected,
                    |sink| {
                        for (i, body) in parts.iter().enumerate() {
                            sink(i.to_string(), body.clone())?;
                        }
                        Ok(())
                    },
                )?;
                let (pos, hash, text) = db.query_row(
                    "SELECT c.pos,b.h,b.body FROM brief b JOIN c ON c.id=b.id",
                    [],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, Vec<u8>>(1)?,
                            decode(r.get_ref(2)?)?,
                        ))
                    },
                )?;
                assert_eq!(pos, 0);
                assert_eq!(text, want);
                assert_eq!(hash, &Sha256::digest(want.as_bytes())[..16]);
            }
        }
        Ok(())
    }

    #[test]
    fn metadata_comparison_reuses_scratch_and_rejects_bad_payloads() -> Result<()> {
        use rusqlite::types::ValueRef::{Blob, Null, Text};
        let mut check = BodyCheck::default();
        assert!(check.matches(Text(b"plain"), "plain")?);
        assert!(check.decoder.is_none());
        let text = "文件标题".repeat(200);
        let packed = zstd::bulk::compress(text.as_bytes(), 1)?;
        assert!(check.matches(Blob(&packed), &text)?);
        let ptr = check.scratch.as_ptr();
        assert!(!check.matches(Blob(&packed), "文件")?);
        assert!(!check.matches(Blob(&packed[..4]), &text)?);
        assert!(!check.matches(Text(&[0xff]), "�")?);
        assert!(!check.matches(Null, &text)?);
        let short = zstd::bulk::compress(b"short", 1)?;
        assert!(check.matches(Blob(&short), "short")?);
        assert_eq!(ptr, check.scratch.as_ptr());
        Ok(())
    }

    #[test]
    fn damaged_shared_payload_falls_back_to_fresh_text() -> Result<()> {
        let db = Connection::open_in_memory()?;
        init(&db)?;
        db.execute("INSERT INTO roots(path) VALUES('docs')", [])?;
        let mut stage = Stage::default();
        stage.append("1".into(), "项目编号 GD-123".repeat(24))?;
        for file in ["docs/a.txt", "docs/b.txt"] {
            insert(&db, "docs", file, 1, 10, &stage.parts, "")?;
        }
        assert_eq!(db.execute("UPDATE shared_body SET payload=x'0001'", [])?, 1);
        let refresh =
            |cancel| stage.refresh_if_identical(&db, "docs", "docs/a.txt", 2, 10, &|| cancel);
        assert!(refresh(true).is_err());
        assert!(!refresh(false)?);
        insert(&db, "docs", "docs/a.txt", 2, 10, &stage.parts, "")?;
        assert!(refresh(false)?);
        assert_eq!(
            db.query_row("SELECT uses FROM shared_body", [], |r| r.get::<_, i64>(0))?,
            1
        );
        Ok(())
    }

    #[test]
    fn compaction_can_stop_between_merges_and_resume() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        init(&db)?;
        db.execute("INSERT INTO roots(path) VALUES('docs')", [])?;
        insert(
            &db,
            "docs",
            "docs/a.txt",
            1,
            10,
            &[("1".into(), "项目编号 GD-123".into())],
            "",
        )?;
        let checks = std::cell::Cell::new(0);
        let outcome = finish_compaction(&db, || {
            checks.set(checks.get() + 1);
            checks.get() == 3
        });
        assert_eq!(outcome.unwrap_err().to_string(), "整理已取消");
        assert_eq!(checks.get(), 3);
        compact(&mut db, &AtomicBool::new(false))?;
        for sql in [
            "SELECT count(*) FROM ft WHERE ft MATCH '项目'",
            "SELECT count(*) FROM tri WHERE tri MATCH '123'",
        ] {
            assert_eq!(db.query_row(sql, [], |r| r.get::<_, i64>(0))?, 1);
        }
        Ok(())
    }

    #[test]
    fn metadata_refresh_checks_position_and_content_and_rejects_stale_hashes() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        init(&db)?;
        db.execute("INSERT INTO roots(path,sem) VALUES('docs',2)", [])?;
        let text = "技术评审".repeat(30);
        let short = "签字".repeat(14); // 84 bytes, shared between two documents
        let items = vec![
            ("第1行".into(), text.clone()),
            ("第2行".into(), short.clone()),
        ];
        for path in ["docs/甲.txt", "docs/乙.txt"] {
            insert(&db, "docs", path, 1, 123, &items, "")?;
        }
        let count = |db: &Connection, sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0));
        assert_eq!(
            count(&db, "SELECT count(*) FROM shared_body WHERE uses=2")?,
            2
        );
        assert_eq!(
            count(&db, "SELECT count(*) FROM brief WHERE typeof(body)='blob'")?,
            2
        );
        let batch = next_batch(&mut db)?;
        assert_eq!(batch.len(), 2);
        assert_eq!(
            batch[0].2,
            format!("甲 {} {}", "技术评审".repeat(8), "签字".repeat(7))
        );
        write_batch(&mut db, &batch, vec![vec![0.3; 1024]; 2], &Model::default())?;
        db.execute("INSERT INTO dup_hash SELECT id,zeroblob(32) FROM docs", [])?;
        let mut staged = Stage::default();
        for (loc, text) in items {
            staged.append(loc, text)?;
        }
        assert!(staged.refresh_if_identical(&db, "docs", "docs/甲.txt", 2, 125, &|| false)?);
        assert_eq!(
            count(&db, "SELECT count(*) FROM docs WHERE mt=2 AND sz=125")?,
            1
        );
        assert_eq!(count(&db, "SELECT count(*) FROM vec")?, 2);
        assert_eq!(count(&db, "SELECT count(*) FROM dup_hash")?, 1);
        staged.parts[1].0 = "第二行".into();
        assert!(!staged.refresh_if_identical(&db, "docs", "docs/甲.txt", 3, 125, &|| false)?);
        staged.parts[1] = ("第2行".into(), "签名".repeat(14));
        assert!(!staged.refresh_if_identical(&db, "docs", "docs/甲.txt", 3, 125, &|| false)?);
        assert_eq!(count(&db, "SELECT count(*) FROM docs WHERE mt=3")?, 0);
        db.execute("DELETE FROM docs WHERE path='docs/乙.txt'", [])?;
        assert_eq!(
            count(&db, "SELECT count(*) FROM shared_body WHERE uses=1")?,
            2
        );
        Ok(())
    }
    #[test]
    fn reset_clears_both_indexes_and_rolls_back_together() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        init(&db)?;
        db.execute("INSERT INTO roots(path) VALUES('docs')", [])?;
        let create = |db: &Connection| {
            insert(
                db,
                "docs",
                "docs/a.txt",
                1,
                10,
                &[("1".into(), "项目编号 GD-123".into())],
                "",
            )
        };
        let check = |db: &Connection, n: i64| -> Result<()> {
            for q in [
                "SELECT count(*) FROM ft WHERE ft MATCH '项目'",
                "SELECT count(*) FROM tri WHERE tri MATCH '123'",
            ] {
                assert_eq!(db.query_row(q, [], |r| r.get::<_, i64>(0))?, n);
            }
            Ok(())
        };
        create(&db)?;
        let tx = db.transaction()?;
        clear_text(&tx)?;
        check(&tx, 0)?;
        tx.rollback()?;
        check(&db, 1)?;
        let tx = db.transaction()?;
        clear_text(&tx)?;
        tx.commit()?;
        check(&db, 0)?;
        create(&db)?;
        check(&db, 1)?;
        db.execute("DELETE FROM docs", [])?;
        check(&db, 0)?;
        Ok(())
    }
}
