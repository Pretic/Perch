//! Repeated office forms: learn a small raw Zstd dictionary from spans
//! shared by two different chunks. Every result retains its own hash, FTS
//! terms, location and embedding. A sketch only proposes candidates.
use super::*;
use sha2::{Digest, Sha256};
use std::sync::Arc;

const MAGIC: &[u8] = b"PCT1";
const MAX: usize = 4096;
const SLOTS: usize = 128;
const MIN: usize = 288;

pub fn schema(db: &Connection) -> Result<()> {
    db.execute_batch("
        CREATE TABLE IF NOT EXISTS form_base(id INTEGER PRIMARY KEY, digest BLOB UNIQUE NOT NULL,
             dict BLOB NOT NULL, uses INTEGER NOT NULL CHECK(uses>0));
        CREATE TABLE IF NOT EXISTS form_patch(cid INTEGER PRIMARY KEY, base INTEGER NOT NULL REFERENCES form_base(id), delta BLOB NOT NULL);
        CREATE TRIGGER IF NOT EXISTS form_drop AFTER DELETE ON c WHEN old.body=X'00' BEGIN
            DELETE FROM form_patch WHERE cid=old.id;
        END;
        CREATE TRIGGER IF NOT EXISTS form_release AFTER DELETE ON form_patch BEGIN
            DELETE FROM form_base WHERE id=old.base AND uses=1;
            UPDATE form_base SET uses=uses-1 WHERE id=old.base;
        END;")?;
    // Sentinel X'00' denotes a dictionary patch. The view supplies consumers
    // with a self-contained BLOB assembled directly by SQLite.
    db.execute_batch(
        "CREATE VIEW readable AS SELECT id,d,pos,loc,h,
          CASE
           WHEN body=X'00' THEN (SELECT CAST(X'50435431' || c.h || p.delta || b.dict AS BLOB)
              FROM form_patch p JOIN form_base b ON b.id=p.base WHERE p.cid=c.id)
           WHEN body IS NULL THEN (SELECT payload FROM shared_body WHERE h=c.h)
           ELSE body END AS body FROM c;",
    )?;
    Ok(())
}
pub fn encoded(b: &[u8]) -> bool {
    b.starts_with(MAGIC)
}
pub fn restore(b: &[u8]) -> Option<String> {
    let hash = b.get(4..20)?;
    let size = u16::from_le_bytes(b.get(20..22)?.try_into().ok()?) as usize;
    let base = b.get(22 + size..)?;
    if !(MIN / 2..=MAX).contains(&base.len()) || size > MAX {
        return None;
    }
    let raw = zstd::bulk::Decompressor::with_dictionary(base)
        .ok()?
        .decompress(b.get(22..22 + size)?, MAX)
        .ok()?;
    if &Sha256::digest(&raw)[..16] != hash {
        return None;
    }
    String::from_utf8(raw).ok()
}

// Gear-style rolling fingerprint; choose minima from two independent buckets.
// Changes near the top of a template do not shift all subsequent anchors.
fn sketch(bytes: &[u8]) -> [u64; 2] {
    let mut x = 0u64;
    let mut k = [u64::MAX; 2];
    for (i, &b) in bytes.iter().enumerate() {
        let v = (b as u64 + 71).wrapping_mul(0x9e3779b97f4a7c15);
        x = (x << 1).wrapping_add(v.rotate_left((b % 61) as u32));
        if i >= 32 {
            let t = (x & 0xffff_ffff).wrapping_mul(0xbf58476d1ce4e5b9);
            let bucket = (t >> 63) as usize;
            k[bucket] = k[bucket].min(t);
        }
    }
    k
}

// Store only byte ranges that occur in both documents. No first-file
// dependency, no recursive chains, and no original document path in a base.
fn common(a: &[u8], b: &[u8]) -> Vec<u8> {
    const N: usize = 16;
    let mut dict = Vec::with_capacity(a.len());
    let mut start = 0;
    while start + N <= a.len() {
        let key = &a[start..start + N];
        if let Some(pos) = memchr::memmem::find(b, key) {
            let len = N + a[start + N..]
                .iter()
                .zip(&b[pos + N..])
                .take_while(|(x, y)| x == y)
                .count();
            dict.extend_from_slice(&a[start..start + len]);
            start += len;
        } else {
            start += 8;
        }
    }
    dict
}
#[derive(Default)]
pub struct Pool {
    slots: Vec<Option<(u64, Arc<Seed>)>>,
}
struct Seed {
    doc: i64,
    bytes: Vec<u8>,
    // None denotes a candidate awaiting corroboration by another file.
    seen: Option<usize>,
}
impl Pool {
    pub fn eligible(body: &str, packed: &[u8]) -> bool {
        (MIN..=MAX).contains(&body.len()) && (packed.is_empty() || packed.len() >= 170)
    }
    fn remember(&mut self, keys: [u64; 2], seed: Arc<Seed>) {
        for key in keys {
            if key != u64::MAX {
                self.slots[key as usize % SLOTS] = Some((key, seed.clone()));
            }
        }
    }
    pub fn encode(
        &mut self,
        db: &Connection,
        doc: i64,
        raw: &str,
        stored: usize,
    ) -> Result<Option<(i64, Vec<u8>)>> {
        let bytes = raw.as_bytes();
        let keys = sketch(bytes);
        if self.slots.is_empty() {
            self.slots.resize_with(SLOTS, || None)
        }
        let candidate = keys.iter().find_map(|&k| {
            self.slots[k as usize % SLOTS]
                .as_ref()
                .filter(|(key, v)| *key == k && v.doc != doc)
                .map(|(_, v)| v.clone())
        });
        let Some(seed) = candidate else {
            self.remember(
                keys,
                Arc::new(Seed {
                    doc,
                    bytes: bytes.to_vec(),
                    seen: None,
                }),
            );
            return Ok(None);
        };
        if seed.seen.is_none() && bytes == seed.bytes {
            return Ok(None);
        }
        let mut base = seed.clone();
        if seed.seen.is_none() {
            let spans = common(&seed.bytes, bytes);
            if spans.len() < MIN / 2 || spans.len() * 3 < bytes.len() {
                return Ok(None);
            }
            base = Arc::new(Seed {
                doc,
                bytes: spans,
                seen: Some(0),
            });
        }
        let mut zipped = match zstd::bulk::Compressor::with_dictionary(1, &base.bytes)
            .and_then(|mut z| z.compress(bytes))
        {
            Ok(z) => z,
            Err(_) => return Ok(None),
        };
        let cost = zipped.len() + 36;
        if cost + 64 >= stored || cost * 4 > stored * 3 {
            return Ok(None);
        }
        // Amortize the cost of the base. Pairs of unrelated forms stay inline.
        if base.seen.unwrap_or(0) < 1 {
            let saved = Arc::new(Seed {
                doc,
                bytes: base.bytes.clone(),
                seen: Some(1),
            });
            self.remember(keys, saved);
            return Ok(None);
        }
        let digest = Sha256::digest(&base.bytes);
        let id: Option<i64> = db
            .prepare_cached(
                "INSERT INTO form_base(digest,dict,uses) VALUES(?1,?2,1)
          ON CONFLICT(digest) DO UPDATE SET uses=uses+1 WHERE dict=excluded.dict RETURNING id",
            )?
            .query_row(params![&digest[..16], &base.bytes], |r| r.get(0))
            .optional()?;
        let Some(id) = id else { return Ok(None) };
        let mut patch = (zipped.len() as u16).to_le_bytes().to_vec();
        patch.append(&mut zipped);
        Ok(Some((id, patch)))
    }
}
pub fn attach(db: &Connection, cid: i64, base: i64, delta: Vec<u8>) -> Result<()> {
    db.prepare_cached("INSERT INTO form_patch(cid,base,delta) VALUES(?,?,?)")?
        .execute(params![cid, base, delta])?;
    Ok(())
}

// Explicit maintenance checks unshared forms in bounded transactions.
pub fn compact(db: &mut Connection, stop: &AtomicBool) -> Result<()> {
    let mut pool = Pool::default();
    let mut cursor = 0i64;
    loop {
        ensure!(!stop.load(SeqCst), "整理已取消");
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let before = cursor;
        let batch = {
            let mut st = tx.prepare_cached(
                "SELECT c.id,c.d,c.body FROM c JOIN selected_docs d ON d.id=c.d
               WHERE c.id>?1 AND d.kind IN ('word','excel') AND typeof(c.body) IN ('blob','text')
               AND length(CAST(c.body AS BLOB)) BETWEEN 170 AND 4096 ORDER BY c.id LIMIT 256",
            )?;
            let mut q = st.query([cursor])?;
            let mut batch = Vec::new();
            while let Some(r) = q.next()? {
                cursor = r.get(0)?;
                let body = r.get_ref(2)?;
                let cost = match body {
                    rusqlite::types::ValueRef::Blob(b) | rusqlite::types::ValueRef::Text(b) => {
                        b.len()
                    }
                    _ => continue,
                };
                let txt = crate::decode(body)?;
                if Pool::eligible(&txt, &[]) {
                    batch.push((cursor, r.get::<_, i64>(1)?, txt, cost));
                }
            }
            batch
        };
        if before == cursor {
            return Ok(());
        }
        for (cid, doc, body, cost) in batch {
            ensure!(!stop.load(SeqCst), "整理已取消");
            if let Some((id, delta)) = pool.encode(&tx, doc, &body, cost)? {
                tx.prepare_cached("UPDATE c SET body=X'00' WHERE id=?")?
                    .execute([cid])?;
                attach(&tx, cid, id, delta)?;
            }
        }
        tx.commit()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn patch_verifies_content_and_has_no_dependency_on_source_document() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "PRAGMA foreign_keys=ON;
            CREATE TABLE c(id INTEGER PRIMARY KEY, d INTEGER,pos INTEGER,loc TEXT,body TEXT,h BLOB);
            CREATE TABLE shared_body(h BLOB PRIMARY KEY,payload BLOB);",
        )?;
        schema(&db)?;
        let mut pool = Pool::default();
        let form = (0..80)
            .map(|i| format!("资料编号{:04}已查验。", i * 17))
            .collect::<String>();
        let mut count = 0;
        for i in 1..10 {
            let body = format!("{form}金额{i}万元。");
            if let Some((id, delta)) = pool.encode(&db, i, &body, 520)? {
                count += 1;
                let hash = Sha256::digest(body.as_bytes());
                db.execute(
                    "INSERT INTO c(id,d,body,h) VALUES(?1,?1,X'00',?2)",
                    params![i, &hash[..16]],
                )?;
                attach(&db, i, id, delta)?;
                let mut b: Vec<u8> =
                    db.query_row("SELECT body FROM readable WHERE id=?", [i], |r| r.get(0))?;
                assert_eq!(restore(&b).as_ref(), Some(&body));
                b[8] ^= 1;
                assert!(restore(&b).is_none());
                assert!(restore(&b[..21]).is_none());
                assert!(restore(&b[..b.len() - 1]).is_none());
            }
        }
        assert!(count >= 2);
        db.execute("DELETE FROM c", [])?;
        let left: i64 = db.query_row(
            "SELECT (SELECT count(*) FROM form_base)+(SELECT count(*) FROM form_patch)",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(left, 0);
        Ok(())
    }
}
