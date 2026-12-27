//! A covering, block-compressed projection for large file palettes.
//! The base table + tombstones are authoritative. Do not trace a filesystem
//! or build a projection on the interactive thread. One WAL snapshot covers
//! packed, invalidated and never-packed ranges, including launcher ranking.
mod families;
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
const WIDTH: i64 = 512;
const THRESHOLD: i64 = 16384;
const BATCH: usize = 8;
const MAX_BYTES: usize = 4 * 1024 * 1024;

pub fn schema(db: &Connection) -> Result<()> {
    // INSERT also covers a future insertion into a gap between packed IDs.
    // The common AUTOINCREMENT append only needs one max(rowid) seek.
    db.execute_batch("
        CREATE TABLE IF NOT EXISTS palette_v1(k INTEGER PRIMARY KEY,b BLOB);
        CREATE INDEX IF NOT EXISTS palette_dirty ON palette_v1(k) WHERE b IS NULL;
        CREATE INDEX IF NOT EXISTS palette_upgrade ON palette_v1(k) WHERE substr(b,1,4)=x'28b52ffd';
        CREATE TRIGGER IF NOT EXISTS palette_add AFTER INSERT ON entries
        WHEN (new.id >> 9) <= (SELECT max(k) FROM palette_v1)
        BEGIN
          INSERT INTO palette_v1(k) VALUES(new.id >> 9)
            ON CONFLICT(k) DO UPDATE SET b=NULL WHERE b IS NOT NULL;
        END;
        CREATE TRIGGER IF NOT EXISTS palette_change AFTER UPDATE OF id,name,pinyin,initials,root,ext,kind,mt,opens,last_open ON entries
        WHEN (old.id >> 9) <= (SELECT max(k) FROM palette_v1) OR new.id<>old.id
        BEGIN
          UPDATE palette_v1 SET b=NULL WHERE k=old.id >> 9 AND b IS NOT NULL;
          INSERT INTO palette_v1(k) SELECT new.id >> 9 WHERE new.id<>old.id AND (new.id >> 9)<=(SELECT max(k) FROM palette_v1)
            ON CONFLICT(k) DO UPDATE SET b=NULL WHERE b IS NOT NULL;
        END;
        CREATE TRIGGER IF NOT EXISTS palette_move AFTER UPDATE OF path ON entries
        WHEN old.path<>new.path
        BEGIN UPDATE palette_v1 SET b=NULL WHERE k=new.id >> 9 AND b IS NOT NULL; END;
        CREATE TRIGGER IF NOT EXISTS palette_remove AFTER DELETE ON entries
        BEGIN UPDATE palette_v1 SET b=NULL WHERE k=old.id >> 9 AND b IS NOT NULL; END;
    ")?;
    Ok(())
}

// New large catalogs derive romanization from the source spelling once per
// compressed block. Other SQL paths can still reconstruct it at any time.
// U+007E is outside the alphanumeric pinyin alphabet used by reading().
pub fn compact_names(db: &Connection) -> Result<bool> {
    Ok(db
        .prepare_cached("SELECT coalesce(max(id),0) FROM entries")?
        .query_row([], |r| r.get::<_, i64>(0))?
        >= THRESHOLD)
}
pub fn spells<'a>(
    name: &str,
    py: &'a str,
    ab: &'a str,
    buf: &'a mut (String, String),
) -> (&'a str, &'a str) {
    if py == "~" && ab.is_empty() {
        *buf = reading(name);
        (&buf.0, &buf.1)
    } else {
        (py, ab)
    }
}
const COLUMNS:&str="SELECT id,name,mt,pinyin,initials,opens,last_open,kind,root,ext,path FROM entries WHERE id BETWEEN ?1 AND ?2 ORDER BY id";
fn bounds(k: i64) -> [i64; 2] {
    [k * WIDTH, k * WIDTH + (WIDTH - 1)]
}
fn last(db: &Connection) -> Result<i64> {
    Ok(db
        .prepare_cached("SELECT coalesce(max(k),-1) FROM palette_v1")?
        .query_row([], |r| r.get(0))?)
}

// A 4-byte gram is a necessary condition only. One-bit signatures can
// collide; that costs a normal decode and never yields a match by itself.
// The header CRC protects *negative* hints even when no frame is opened.
const MAGIC: &[u8; 4] = b"PNB2";
const MASK_BYTES: usize = 1024;
const HEADER: usize = 12 + MASK_BYTES;
const REC: usize = 34;
fn grams(bytes: &[u8]) -> impl Iterator<Item = usize> + '_ {
    bytes.windows(4).map(|g| {
        let v = u32::from_le_bytes(g.try_into().unwrap());
        (v.wrapping_mul(0x9e37_79b1) >> 19) as usize
    })
}

fn pack(db: &Connection, k: i64, z: &mut zstd::bulk::Compressor<'_>) -> Result<Vec<u8>> {
    let mut st = db.prepare_cached(COLUMNS)?;
    let mut rows = st.query(bounds(k))?;
    let mut names = Vec::with_capacity(16384);
    let mut readings = Vec::with_capacity(16384);
    let mut dict = Vec::new();
    let mut index = std::collections::HashMap::new();
    let mut label = String::new();
    let mut meta = Vec::with_capacity(WIDTH as usize * REC);
    let mut tmp = String::new();
    let mut parent = String::new();
    let mut previous = String::new();
    let mut cached = String::new();
    let mut buf = Default::default();
    let mut last_mt = 0i64;
    let mut families = families::Encoder::default();
    let mut bits = [0u8; MASK_BYTES];
    while let Some(r) = rows.next()? {
        let raw = text(r, 1)?;
        let (py, ab) = spells(raw, text(r, 3)?, text(r, 4)?, &mut buf);
        let Some(prefix) = text(r, 10)?.strip_suffix(raw) else {
            return Ok(Vec::new()); // inconsistent source rows stay on SQL
        };
        if prefix != previous {
            previous.clear();
            previous.push_str(prefix);
            cached.clear();
            cached.push_str(lower(prefix, &mut parent, true));
        }
        label.clear();
        for value in [text(r, 7)?, text(r, 8)?, text(r, 9)?, &cached] {
            if value.contains('\0') {
                return Ok(Vec::new());
            }
            label.push_str(value);
            label.push('\0');
        }
        let key = if let Some(&known) = index.get(label.as_str()) {
            known
        } else {
            if dict.len() + label.len() > MAX_BYTES / 4 {
                return Ok(Vec::new());
            }
            dict.extend_from_slice(label.as_bytes());
            let next = index.len() as u16;
            index.insert(label.clone(), next);
            next
        };
        let id = r.get::<_, i64>(0)? - bounds(k)[0];
        let mt = r.get::<_, i64>(2)?;
        meta.extend_from_slice(&(id as u16).to_le_bytes());
        meta.extend_from_slice(&mt.wrapping_sub(last_mt).to_le_bytes());
        last_mt = mt;
        for f in [6, 5] {
            meta.extend_from_slice(&r.get::<_, i64>(f)?.to_le_bytes());
        }
        meta.extend_from_slice(&key.to_le_bytes());
        let name = lower(raw, &mut tmp, false);
        for s in [name, py, ab] {
            if s.len() > u16::MAX as usize || s.contains('\0') {
                return Ok(Vec::new());
            }
            meta.extend_from_slice(&(s.len() as u16).to_le_bytes());
            for i in grams(s.as_bytes()) {
                bits[i >> 3] |= 1 << (i & 7);
            }
        }
        families.add([name, py, ab]);
        names.extend_from_slice(name.as_bytes());
        names.push(0);
        readings.extend_from_slice(py.as_bytes());
        readings.push(0);
        readings.extend_from_slice(ab.as_bytes());
        readings.push(0);
        if 6 + dict.len() + names.len() + readings.len() + meta.len() > MAX_BYTES {
            return Ok(Vec::new());
        }
    }
    if meta.is_empty() {
        return Ok(Vec::new());
    }
    // The first frame contains only normalized names and rank metadata.
    // Never inflate pinyin for a CJK, literal or numeric-only search.
    let mut raw = Vec::with_capacity(6 + dict.len() + names.len() + meta.len());
    raw.extend_from_slice(&((meta.len() / REC) as u16).to_le_bytes());
    raw.extend_from_slice(&(dict.len() as u32).to_le_bytes());
    raw.extend_from_slice(&dict);
    raw.extend_from_slice(&names);
    raw.extend_from_slice(&meta);
    let a = z.compress(&raw)?;
    let b = z.compress(&readings)?;
    let (tag, a, b) = match families.finish(&mut raw, dict.len(), &mut meta, z)? {
        Some((frame, digits)) if frame.len() + digits.len() < a.len() + b.len() => {
            (families::TAG, frame, digits)
        }
        _ => (MAGIC, a, b),
    };
    let mut out = Vec::with_capacity(HEADER + a.len() + b.len());
    out.extend_from_slice(tag);
    out.extend_from_slice(&(a.len() as u32).to_le_bytes());
    out.extend_from_slice(&bits);
    out.extend_from_slice(&crc32fast::hash(&out).to_le_bytes());
    out.extend_from_slice(&a);
    out.extend_from_slice(&b);
    Ok(out)
}
/// Process at most 4096 records. A WAL snapshot upgrade conflicting with
/// another writer is discarded so the next batch sees any intervening edits.
pub fn maintain(db: &mut Connection) -> Result<bool> {
    let tx = db.transaction()?;
    let end = last(&tx)?;
    if end < 0 && !compact_names(&tx)? {
        return Ok(false);
    }
    // Older writable catalogs reuse their authoritative entries. Upgrade
    // the optional cache lazily, without a startup rebuild or a new scan.
    if !tx
        .prepare_cached(
            "SELECT 1 FROM sqlite_schema WHERE type='index' AND name='palette_upgrade'",
        )?
        .exists([])?
    {
        schema(&tx)?;
    }
    let mut keys = tx
        .prepare_cached("SELECT k FROM palette_v1 INDEXED BY palette_dirty WHERE b IS NULL
            UNION ALL SELECT k FROM palette_v1 INDEXED BY palette_upgrade WHERE substr(b,1,4)=x'28b52ffd'
            LIMIT 8")?
        .query_map([], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut high = end;
    let mut next = tx.prepare_cached("SELECT id FROM entries WHERE id>? ORDER BY id LIMIT 1")?;
    while keys.len() < BATCH {
        let Some(id) = next
            .query_row([bounds(high)[1]], |r| r.get::<_, i64>(0))
            .optional()?
        else {
            break;
        };
        high = id >> 9;
        keys.push(high);
    }
    drop(next);
    if keys.is_empty() {
        tx.commit()?;
        return Ok(false);
    }
    let mut z = zstd::bulk::Compressor::new(1)?;
    z.include_checksum(true)?;
    let mut packed = vec![];
    for &k in &keys {
        packed.push((k, pack(&tx, k, &mut z)?));
    }
    for (k, b) in packed {
        tx.prepare_cached(
            "INSERT INTO palette_v1(k,b) VALUES(?,?) ON CONFLICT(k) DO UPDATE SET b=excluded.b",
        )?
        .execute(params![k, b])?;
    }
    tx.commit()?;
    Ok(keys.len() == BATCH)
}

/// Explicitly requested compact operation only. Legacy rows may have custom
/// readings, which must not be dropped if they differ from today's derivation.
pub fn compact(db: &mut Connection, stop: &AtomicBool) -> Result<()> {
    if !compact_names(db)? {
        return Ok(());
    }
    let mut cursor = 0;
    while !stop.load(Ordering::Relaxed) {
        let tx = db.transaction()?;
        let mut ids = vec![];
        let mut st=tx.prepare_cached("SELECT id,name,pinyin,initials FROM entries WHERE id>? AND pinyin NOT IN ('','~') ORDER BY id LIMIT 4096")?;
        let mut rows = st.query([cursor])?;
        let mut count = 0;
        while let Some(r) = rows.next()? {
            cursor = r.get::<_, i64>(0)?;
            let (py, ab) = reading(text(r, 1)?);
            if py == text(r, 2)? && ab == text(r, 3)? {
                ids.push(cursor);
            }
            count += 1;
        }
        drop(rows);
        drop(st);
        for id in ids {
            tx.prepare_cached("UPDATE entries SET pinyin='~',initials='' WHERE id=?")?
                .execute([id])?;
        }
        tx.commit()?;
        if count < 4096 {
            break;
        }
    }
    while !stop.load(Ordering::Relaxed) && maintain(db)? {}
    Ok(())
}

// Reuse bounded scratch storage across the entire query. Validate all
// offsets before slicing. An invalid frame causes the caller to restart
// from entries, without publishing this query's partial refinement.
struct Scratch<'a> {
    z: zstd::bulk::Decompressor<'static>,
    names: Vec<u8>,
    roman: Vec<u8>,
    needles: Vec<memchr::memmem::Finder<'a>>,
    mask: Vec<usize>,
    scores: families::Scores,
    extensions: Vec<(bool, &'a [String])>,
}
impl<'a> Scratch<'a> {
    fn new(query: &'a Query) -> Result<Self> {
        Ok(Self {
            z: zstd::bulk::Decompressor::new()?,
            names: Vec::with_capacity(MAX_BYTES),
            roman: Vec::with_capacity(if query.need_pinyin { MAX_BYTES } else { 0 }),
            needles: needles(query),
            scores: families::Scores::default(),
            extensions: query
                .parts
                .iter()
                .filter_map(|(neg, part)| {
                    if let Part::Extensions(es) = part {
                        Some((*neg, es.as_slice()))
                    } else {
                        None
                    }
                })
                .collect(),
            // Only require grams from positive words which MUST occur
            // in a spelling. Unquoted compound terms may match a parent.
            mask: query
                .parts
                .iter()
                .filter_map(|(neg, p)| match p {
                    Part::Word { value, exact, .. } if !neg && (*exact || query.positives == 1) => {
                        Some(value)
                    }
                    _ => None,
                })
                .flat_map(|s| grams(s.as_bytes()))
                .take(32)
                .collect(),
        })
    }
    fn apply(
        &mut self,
        base: i64,
        b: &[u8],
        query: &Query,
        filters: Filters<'_>,
        ranked: &mut Ranked,
        candidates: &mut Option<Subset>,
    ) -> Result<()> {
        ensure!(b.len() >= HEADER, "名称块头无效");
        // Verify the layout tag and slot signature before interpreting
        // either codec. Payloads have independent Zstd checksums.
        let crc = u32::from_le_bytes(b[HEADER - 4..HEADER].try_into().unwrap());
        ensure!(crc32fast::hash(&b[..HEADER - 4]) == crc, "名称块校验失败");
        if self
            .mask
            .iter()
            .any(|&i| b[8 + (i >> 3)] & (1 << (i & 7)) == 0)
        {
            return Ok(());
        }
        let size = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
        ensure!(size <= b.len() - HEADER, "截断的名称块");
        let (plain, pronunciation) = b[HEADER..].split_at(size);
        self.z.decompress_to_buffer(plain, &mut self.names)?;
        let data = &self.names;
        ensure!(data.len() >= 6, "截断的名称块");
        let n = u16::from_le_bytes([data[0], data[1]]) as usize;
        let d = u32::from_le_bytes(data[2..6].try_into().unwrap()) as usize;
        ensure!(
            n <= WIDTH as usize && d <= MAX_BYTES && data.len() >= 6 + d + n * REC,
            "无效的名称块"
        );
        let (dictionary, x) = data[6..].split_at(d);
        let (text, meta) = x.split_at(x.len() - n * REC);
        // The directory dictionary is small and checked just once per block.
        let mut eligible = [None; WIDTH as usize];
        let mut dict = std::str::from_utf8(dictionary)?.split_terminator('\0');
        let mut any = false;
        let mut labels = 0;
        for state in &mut eligible {
            let Some(kind) = dict.next() else { break };
            labels += 1;
            let root = dict
                .next()
                .ok_or_else(|| anyhow::anyhow!("文件夹字段缺失"))?;
            let ext = dict.next().ok_or_else(|| anyhow::anyhow!("类型字段缺失"))?;
            let dir = dict.next().ok_or_else(|| anyhow::anyhow!("目录字段缺失"))?;
            if (filters.root.is_empty() || root == filters.root)
                && (filters.kind.is_empty()
                    || kind == filters.kind
                    || (filters.kind == "fixed" && matches!(kind, "pdf" | "ofd")))
                && (filters.ext.is_empty() || kind != "folder" && filters.ext == ext)
                && self.extensions.iter().all(|(neg, es)| {
                    (kind != "folder" && es.iter().any(|s| ext.eq_ignore_ascii_case(s))) != *neg
                })
            {
                *state = Some((document(kind), dir, kind != "folder" && ext == "exe"));
                any = true;
            }
        }
        if !any {
            return Ok(());
        }
        let eligible = &eligible[..labels];
        // A pure type filter needs neither names nor pinyin. Both encodings
        // store the same metadata. Numbered runs use relative ID gaps.
        if self.extensions.len() == query.parts.len() {
            let numbered = b.starts_with(families::TAG);
            let mut mt = 0i64;
            for (i, record) in meta.chunks_exact(REC).enumerate() {
                let long = |a| i64::from_le_bytes(record[a..a + 8].try_into().unwrap());
                let short = |a: usize| u16::from_le_bytes([record[a], record[a + 1]]) as usize;
                mt = mt.wrapping_add(long(2));
                let Some((doc, _, _)) = eligible.get(short(26)).copied().flatten() else {
                    continue;
                };
                let offset = short(0) + if numbered { i } else { 0 };
                ensure!(offset < WIDTH as usize, "名称块编号无效");
                let id = base + offset as i64;
                if query.duplicate_files.contains(&id) {
                    continue;
                }
                let last = long(10);
                let usage = Usage {
                    mt,
                    last,
                    opens: long(18).max(0),
                    doc,
                    program: Program::None,
                };
                let why = if !query.parts.is_empty() {
                    Why::Name
                } else if last > 0 {
                    Why::Recent
                } else {
                    Why::Modified
                };
                ranked.push(query.rank(0, why, id, usage));
            }
            return Ok(());
        }
        let mut families = if b.starts_with(families::TAG) {
            let need_digits = candidates.is_some()
                || (query.needs_program_layout() && eligible.iter().flatten().any(|v| v.2))
                || query.parts.iter().any(|(_, p)| match p {
                    Part::Word { value, .. } | Part::Path(value) => {
                        value.bytes().any(|c| c.is_ascii_digit())
                    }
                    Part::Extensions(_) => false,
                    _ => true,
                });
            // A compound query can take positive words from the parent path.
            // Use the regular decoder whenever any eligible directory can
            // supply one of these terms or an explicit path was requested.
            if !need_digits
                && query
                    .parts
                    .iter()
                    .zip(&self.needles)
                    .all(|((neg, part), needle)| match part {
                        Part::Path(_) => false,
                        Part::Word { exact, .. } if !neg && !exact && query.positives > 1 => {
                            eligible
                                .iter()
                                .flatten()
                                .all(|v| needle.find(v.1.as_bytes()).is_none())
                        }
                        _ => true,
                    })
            {
                let scores = self.scores.resolve(text, meta, query, &self.needles)?;
                let mut mt = 0i64;
                for (ordinal, record) in meta.chunks_exact(REC).enumerate() {
                    let read = |at| i64::from_le_bytes(record[at..at + 8].try_into().unwrap());
                    let short =
                        |at: usize| u16::from_le_bytes([record[at], record[at + 1]]) as usize;
                    mt = mt.wrapping_add(read(2));
                    let Some((points, why)) = *scores
                        .get(short(28))
                        .ok_or_else(|| anyhow::anyhow!("模板编号无效"))?
                    else {
                        continue;
                    };
                    let Some((doc, _, _)) = eligible.get(short(26)).copied().flatten() else {
                        continue;
                    };
                    let offset = ordinal + short(0);
                    ensure!(offset < WIDTH as usize, "名称块编号无效");
                    let id = base + offset as i64;
                    if !query.duplicate_files.contains(&id) {
                        let usage = Usage {
                            mt,
                            last: read(10),
                            opens: read(18).max(0),
                            doc,
                            program: Program::None,
                        };
                        ranked.push(query.rank(points, why, id, usage));
                    }
                }
                return Ok(());
            }
            let values = if need_digits {
                if self.roman.capacity() < 65536 {
                    self.roman.reserve_exact(65536);
                }
                self.z
                    .decompress_to_buffer(pronunciation, &mut self.roman)?;
                Some(self.roman.as_slice())
            } else {
                None
            };
            Some(families::Decoder::parse(
                text,
                meta,
                values,
                query,
                &self.needles,
            )?)
        } else {
            if query.need_pinyin {
                self.z
                    .decompress_to_buffer(pronunciation, &mut self.roman)?;
            }
            None
        };
        let single = query.singleton();
        let mut hits = self.needles[0].find_iter(text);
        let mut syllables = self.needles[0].find_iter(&self.roman);
        let mut hit = usize::MAX;
        let mut spoken = usize::MAX;
        if families.is_none() && single.is_some() {
            hit = hits.next().unwrap_or(usize::MAX);
            if query.need_pinyin {
                spoken = syllables.next().unwrap_or(usize::MAX);
            }
        }
        let mut cursor = 0;
        let mut roman_cursor = 0;
        let mut mt = 0i64;
        for (ordinal, record) in meta.chunks_exact(REC).enumerate() {
            let read = |at| i64::from_le_bytes(record[at..at + 8].try_into().unwrap());
            let short = |at: usize| u16::from_le_bytes([record[at], record[at + 1]]) as usize;
            mt = mt.wrapping_add(read(2));
            if families
                .as_ref()
                .is_some_and(|decoder| decoder.misses(short(28)))
            {
                continue;
            }
            let label = eligible.get(short(26)).copied().flatten();
            let (points, why, [name, py, ab], offset) = if let Some(decoder) = &mut families {
                let Some((points, why, fields)) = decoder.row(
                    short(28),
                    label.map(|x| x.1),
                    query,
                    &self.needles,
                    candidates.is_some() || (query.needs_program_layout() && label.is_some_and(|v| v.2)),
                )?
                else {
                    continue;
                };
                (points, why, fields, ordinal + short(0))
            } else {
                let start = cursor;
                cursor += short(28) + 1;
                let p = roman_cursor;
                let a = p + short(30) + 1;
                roman_cursor = a + short(32) + 1;
                if single.is_some() {
                    while hit < start {
                        hit = hits.next().unwrap_or(usize::MAX);
                    }
                    while spoken < p {
                        spoken = syllables.next().unwrap_or(usize::MAX);
                    }
                    if hit == usize::MAX && spoken == usize::MAX {
                        return Ok(());
                    }
                    if hit >= cursor && spoken >= roman_cursor {
                        continue;
                    }
                }
                let Some((_, dir, _)) = label else {
                    continue;
                };
                ensure!(cursor <= text.len(), "名称块偏移无效");
                let name = std::str::from_utf8(&text[start..cursor - 1])?;
                let (py, ab) = if query.need_pinyin {
                    ensure!(roman_cursor <= self.roman.len(), "拼音块偏移无效");
                    (
                        std::str::from_utf8(&self.roman[p..a - 1])?,
                        std::str::from_utf8(&self.roman[a..roman_cursor - 1])?,
                    )
                } else {
                    ("", "")
                };
                let (points, why) = if hit > start && hit < cursor {
                    (850, Why::Name)
                } else if let Some((token, roman)) = single {
                    let pair = classify(name, py, ab, token, roman, Some(&self.needles[0]));
                    if pair.0 == 0 {
                        continue;
                    }
                    pair
                } else {
                    let Some(pair) = match_row(query, &self.needles, dir, name, py, ab) else {
                        continue;
                    };
                    pair
                };
                (points, why, [name, py, ab], short(0))
            };
            let Some((doc, dir, exe)) = label else {
                continue;
            };
            ensure!(offset < WIDTH as usize, "名称块编号无效");
            let id = base + offset as i64;
            let usage = Usage {
                mt,
                last: read(10),
                opens: read(18).max(0),
                doc,
                program: Program::from_parent(name, dir, exe),
            };
            if let Some(window) = candidates {
                if !window.append(id, &usage, name, py, ab) {
                    *candidates = None;
                }
            }
            if !query.duplicate_files.contains(&id) {
                ranked.push(query.rank(points, why, id, usage));
            }
        }
        Ok(())
    }
}
/// Used for bounded filename and directory searches. Any absent or
/// damaged projection falls back to the authoritative SQL scan. Fresh
/// mutations are scored from entries inside this same read transaction.
pub(super) fn find(
    db: &Connection,
    query: &Query,
    filters: Filters<'_>,
    limit: usize,
    offset: usize,
    candidates: &mut Option<Subset>,
) -> Result<Option<Ranked>> {
    find_with_signatures(db, query, filters, limit, offset, candidates, None)
}

// A versioned copy of validated negative hints, never a cache of results.
// Dirty, unknown and unfilled slots have every bit set. Indexed seeks are
// economical only for selective queries. Dense matches take the normal path.
pub(super) struct Signatures(Vec<[u8; MASK_BYTES]>);
impl Signatures {
    fn pick(&self, mask: &[usize], end: i64) -> Option<Vec<i64>> {
        if mask.is_empty() || end != self.0.len() as i64 - 1 {
            return None;
        }
        let mut keys = Vec::with_capacity(32);
        for (k, bits) in self.0.iter().enumerate() {
            if mask.iter().all(|&i| bits[i >> 3] & (1 << (i & 7)) != 0) {
                if keys.len() == 32 {
                    return None;
                }
                keys.push(k as i64);
            }
        }
        Some(keys)
    }
}
pub(super) fn find_with_signatures(
    db: &Connection,
    query: &Query,
    filters: Filters<'_>,
    limit: usize,
    offset: usize,
    candidates: &mut Option<Subset>,
    cache: Option<&mut Option<Signatures>>,
) -> Result<Option<Ranked>> {
    if query.parts.iter().any(|(_, p)| match p {
        Part::Word { value, .. } | Part::Path(value) => value.contains('\0'),
        Part::Extensions(_) => false,
        _ => true,
    }) {
        return Ok(None);
    }
    let end = last(db)?;
    if end < 0 {
        return Ok(None);
    }
    let mut ranked = Ranked::page_for(query, limit, offset);
    let mut scratch = Scratch::new(query)?;
    let finder = query
        .singleton()
        .map(|(s, _)| memchr::memmem::Finder::new(s.as_bytes()));
    let mut work = Work::default();
    let mut st=db.prepare_cached("SELECT id,name,path,pinyin,initials,ext,NULL,mt,kind,opens,last_open FROM entries WHERE id BETWEEN ?1 AND ?2 AND (?3='' OR root=?3) AND (?4='' OR kind=?4 OR (?4='fixed' AND kind IN ('pdf','ofd'))) AND (?5='' OR (kind!='folder' AND ext=?5))")?;
    let mut live =
        |range: [i64; 2], ranked: &mut Ranked, candidates: &mut Option<Subset>| -> Result<()> {
            let mut rows = st.query(params![
                range[0],
                range[1],
                filters.root,
                filters.kind,
                filters.ext
            ])?;
            while let Some(r) = rows.next()? {
                if let Some(k) = score(r, query, &mut work, candidates, finder.as_ref())? {
                    if !query.duplicate_files.contains(&k.1) {
                        ranked.push(k);
                    }
                }
            }
            Ok(())
        };
    // Newer IDs often win ties. Visiting their blocks first reduces heap
    // replacements on broad searches. All blocks are ranked before paging.
    let newest_first = scratch.mask.is_empty() && query.parts.len() == 1 && !query.parts[0].0;
    let keys = cache
        .as_deref()
        .and_then(Option::as_ref)
        .and_then(|s| s.pick(&scratch.mask, end));
    // Publish only after every block and the live tail have succeeded.
    // A sparse row ID must never drive an unbounded allocation.
    let mut building = if cache.as_deref().is_some_and(Option::is_none)
        && !scratch.mask.is_empty()
        && end < (CACHE_BYTES / MASK_BYTES) as i64
    {
        Some(Signatures(vec![[0xff; MASK_BYTES]; end as usize + 1]))
    } else {
        None
    };
    let mut packed = db.prepare_cached(if keys.is_some() {
        "SELECT k,b FROM palette_v1 WHERE k IN (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) ORDER BY k"
    } else if newest_first {
        "SELECT k,b FROM palette_v1 ORDER BY k DESC"
    } else {
        "SELECT k,b FROM palette_v1 ORDER BY k"
    })?;
    let mut blocks = if let Some(mut ids) = keys {
        ids.resize(32, -1);
        packed.query(rusqlite::params_from_iter(ids))?
    } else {
        packed.query([])?
    };
    while let Some(r) = blocks.next()? {
        // Most work here happens outside the SQLite VM.
        query.check()?;
        let key: i64 = r.get(0)?;
        ensure!(key >= 0 && key <= end, "名称块编号无效");
        let range = bounds(key);
        if let Some(b) = r
            .get_ref(1)?
            .as_blob_or_null()?
            .filter(|b| b.starts_with(MAGIC) || b.starts_with(families::TAG))
        {
            scratch.apply(range[0], b, query, filters, &mut ranked, candidates)?;
            if let Some(signatures) = building.as_mut() {
                signatures.0[key as usize].copy_from_slice(&b[8..HEADER - 4]);
            }
            // Restoring every serial to populate an optional refinement cache
            // is wasteful for very broad searches. After a substantial sample,
            // discard the ENTIRE speculative cache if projected usage exceeds
            // four budgets. A skewed estimate can only force a future rescan,
            // never trim this search, affect rank or publish a partial cache.
            if b.starts_with(families::TAG) && ranked.total >= 2048 {
                if let Some(set) = candidates {
                    let rows = &set.rows;
                    let bytes =
                        rows.strings.len() + rows.entries.len() * std::mem::size_of::<NameRow>();
                    let covered = if newest_first {
                        bounds(end)[1].saturating_sub(range[0])
                    } else {
                        range[1]
                    };
                    if (bytes as i128) * (bounds(end)[1] as i128)
                        > (4 * CACHE_BYTES) as i128 * i128::from(covered.max(1))
                    {
                        *candidates = None;
                    }
                }
            }
        } else {
            live(range, &mut ranked, candidates)?;
        }
    }
    let hi = bounds(end)[1];
    if hi < i64::MAX {
        live([hi + 1, i64::MAX], &mut ranked, candidates)?;
    }
    if let (Some(slot), Some(ready)) = (cache, building) {
        *slot = Some(ready);
    }
    Ok(Some(ranked))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(db: &Connection) -> Result<()> {
        for key in [
            "测试",
            "A",
            "b",
            "cs",
            "ceshi",
            "ce",
            "xlsx",
            "b.b",
            "b2",
            "新",
            "old",
            "ext:XLSX",
            "ext:xlsx,mp4",
            "!*.xlsx",
            "path:docs",
            "测试 *.xlsx",
            "ext:mp3 !*.pdf",
            "a ext:xlsx",
        ] {
            let mut q = Query::parse(key)?;
            q.latest = latest(db, &q)?;
            for (kind, root, ext) in [
                ("", "", ""),
                ("excel", "", ""),
                ("", "docs", "xlsx"),
                ("", "tmp", ""),
                ("folder", "", "xlsx"),
            ] {
                let f = Filters { kind, root, ext };
                let expected = find_parsed(db, &q, f, 20, 0, &mut None)?;
                let actual = find(db, &q, f, 20, 0, &mut None)?
                    .unwrap()
                    .finish(db, 20, 0, &q)?;
                assert_eq!(expected, actual, "{key} / {kind} / {root} / {ext}");
            }
        }
        Ok(())
    }

    #[test]
    fn projection_handles_gaps_deletions_and_dirty_usage() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE roots(path TEXT PRIMARY KEY);")?;
        crate::init_entries(&db)?;
        schema(&db)?;
        db.execute_batch(
            "INSERT INTO roots(path) VALUES('docs'),('tmp');
            INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials) VALUES
            (17000,'docs','docs/测试-A.xlsx','测试-A.xlsx','xlsx','excel',1,1,'~',''),
            (17001,'docs','docs/测试-b.xlsx','测试-b.xlsx','xlsx','excel',1,1,'~',''),
            (18400,'tmp','tmp/测试-A.xlsx','测试-A.xlsx','xlsx','folder',1,1,'~',''),
            (18401,'tmp','tmp/测试-B2.xlsx','测试-B2.xlsx','xlsx','excel',1,1,'~','');",
        )?;
        maintain(&mut db)?;
        check(&db)?;
        db.execute_batch(
            "UPDATE entries SET opens=10,last_open=999 WHERE id=17001;
           DELETE FROM entries WHERE id=18401;
           INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials) VALUES
            (17500,'docs','docs/测试-A2.xlsx','测试-A2.xlsx','xlsx','excel',1,1,'~',''),
            (20500,'tmp','tmp/新-A.xlsx','新-A.xlsx','xlsx','excel',1,1,'old','old');",
        )?;
        assert_eq!(
            db.query_row("SELECT count(*) FROM palette_v1 WHERE b IS NULL", [], |r| r
                .get::<_, i64>(0))?,
            3
        );
        check(&db)?;
        compact(&mut db, &AtomicBool::new(false))?;
        check(&db)?;
        db.execute_batch("UPDATE palette_v1 SET b=zeroblob(7) WHERE k=(20500 >> 9)")?;
        let expected = super::super::find(&db, "cs", "", "", 20, 0)?;
        assert_eq!(expected, Reader::new(db).find("cs", "", "", 20, 0)?);
        Ok(())
    }
    #[test]
    fn numbered_families_match_sql_for_terms_directories_filters_and_moves() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE roots(path TEXT PRIMARY KEY);INSERT INTO roots VALUES('docs');",
        )?;
        crate::init_entries(&db)?;
        schema(&db)?;
        {
            let tx = db.transaction()?;
            let stems = [
                "安全审计",
                "技术评审",
                "ABC资料",
                "KTest",
                "Key",
                "重庆",
                "aaa",
                "aabc",
            ];
            for i in 0..730i64 {
                let title = stems[i as usize % stems.len()];
                let ext = if i % 2 == 0 { "xlsx" } else { "md" };
                let kind = if i % 2 == 0 { "excel" } else { "text" };
                let name = format!("{title}-A{i:06}.{ext}");
                // Repeated templates switch parents within the same block.
                let section = if i / 80 % 2 == 0 { "待办" } else { "归档" };
                let path = format!("docs/{section}/第{}组/{name}", i / 80);
                let mt = if i % 3 == 0 {
                    i64::MIN + i
                } else {
                    i64::MAX - i
                };
                tx.prepare_cached("INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials,opens,last_open) VALUES(?,'docs',?,?,?,?,?,1,'~','',?,?)")?.execute(params![i+16900,path,name,ext,kind,mt,i%70,i%9])?;
            }
            tx.commit()?;
        }
        // Legacy caches are optional, contain no authoritative data, and
        // must be refreshed during maintenance even on a writable old DB.
        db.execute_batch(
            "DROP INDEX palette_upgrade; DROP TRIGGER palette_move;
                         INSERT INTO palette_v1 VALUES(33,X'28B52FFD');",
        )?;
        while maintain(&mut db)? {}
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM palette_v1 WHERE substr(b,1,4)=?",
                [families::TAG.as_slice()],
                |r| r.get::<_, usize>(0)
            )?,
            2
        );
        for term in [
            "a",
            "Aa",
            "aaa",
            "bc",
            "专家",
            "安",
            "技术",
            "评审",
            "技术 审",
            "技术 归档",
            "path:待办",
            "!path:归档",
            "技术 !path:待办",
            "技术 第1组",
            "第1组 技术",
            "path:第1组 资料",
            "技术 !评审",
            "cq",
            "Chongqing",
            "key",
            "KTest",
            "zj",
            "xyz4591",
            "A000083",
            "000080",
            "技术-A000001",
            "jShu",
            "jsps",
            "jishu 第2组",
            "path:第1组",
            "ext:XLSX,docx",
            "!*.xlsx",
            "技术 ext:xlsx",
            "第1组 技术 !*.pdf",
            "jsps ext:xlsx",
            "资料 ext:xlsx !ext:pdf",
            "技术 归档 ext:md",
            "技术 !归档 ext:md",
            "技术 评审 ext:md",
            "技术 !评审 ext:md",
            "技术 !安全 ext:md",
            "技术 \"评审\"",
            "path:待办 技术 ext:md",
            "jsps ext:md",
            "jsps !ext:xlsx",
            "A000083 ext:md",
            "不存在的拼音 !ext:md",
            "ext:xlsx !第1组",
            "",
            "\"jsps\"",
        ] {
            let mut q = Query::parse(term)?;
            q.latest = latest(&db, &q)?;
            for f in [
                Filters::default(),
                Filters {
                    kind: "excel",
                    ..Default::default()
                },
            ] {
                if term.is_empty() && f.empty() {
                    continue;
                }
                for mode in [
                    Ranking::Recent,
                    Ranking::Rare,
                    Ranking::Smart,
                    Ranking::Docs,
                    Ranking::Frequent,
                    Ranking::Apps,
                ] {
                    q.ranking = mode;
                    let expected = find_parsed(&db, &q, f, 5, 3, &mut None)?;
                    let actual = find(&db, &q, f, 5, 3, &mut None)?
                        .unwrap()
                        .finish(&db, 5, 3, &q)?;
                    assert_eq!(expected, actual, "{term} {mode:?}");
                }
            }
        }
        db.execute(
            "UPDATE entries SET path='docs/已转移/' || name WHERE id=16900",
            [],
        )?;
        assert!(
            db.query_row("SELECT b IS NULL FROM palette_v1 WHERE k=33", [], |r| r
                .get::<_, bool>(0))?
        );
        let q = Query::parse("已转移 审计")?;
        for i in 0..2 {
            if i == 1 {
                maintain(&mut db)?;
            }
            let actual = find(&db, &q, Filters::default(), 2, 0, &mut None)?
                .unwrap()
                .finish(&db, 2, 0, &q)?;
            assert_eq!(actual["total"], 1);
        }
        Ok(())
    }

    #[test]
    fn broad_search_discards_only_refinement_cache_even_for_sparse_ids() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE roots(path TEXT PRIMARY KEY);INSERT INTO roots VALUES('docs');",
        )?;
        crate::init_entries(&db)?;
        schema(&db)?;
        db.execute_batch(
            "WITH RECURSIVE numbers(i) AS (SELECT 0 UNION ALL
            SELECT i+1 FROM numbers WHERE i<3071)
            INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials)
            SELECT 1048576+i,'docs',printf('docs/a技术数据%010d.md',i*17749),printf('a技术数据%010d.md',i*17749),
            'md','text',i,1,'~','' FROM numbers;
            INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials)
            VALUES(7,'docs','docs/a.md','a.md','md','text',1,1,'~','');",
        )?;
        while maintain(&mut db)? {}
        let q = Query::parse("a")?;
        let f = Filters::default();
        let mut candidate = Some(Subset::new(f, "a", true));
        let ranked = find(&db, &q, f, 9, 0, &mut candidate)?.unwrap();
        assert!(candidate.is_none());
        assert_eq!(ranked.total, 3073);
        assert_eq!(
            ranked.finish(&db, 9, 0, &q)?,
            find_parsed(&db, &q, f, 9, 0, &mut None)?
        );
        Ok(())
    }

    #[test]
    fn corrupt_negative_hint_falls_back_without_poisoning_refinement() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE roots(path TEXT PRIMARY KEY);INSERT INTO roots VALUES('docs');",
        )?;
        crate::init_entries(&db)?;
        schema(&db)?;
        db.execute("INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials) VALUES(17000,'docs','docs/测试-A.xlsx','测试-A.xlsx','xlsx','excel',1,1,'~','')",[])?;
        maintain(&mut db)?;
        let mut bytes: Vec<u8> = db.query_row("SELECT b FROM palette_v1", [], |r| r.get(0))?;
        assert!(bytes.starts_with(MAGIC));
        bytes[8..HEADER - 4].fill(0);
        db.execute("UPDATE palette_v1 SET b=?", [bytes])?;
        let mut reader = Reader::new(db);
        for term in ["测试", "测试-a", "cesh", "ceshia"] {
            assert_eq!(reader.find(term, "", "", 5, 0)?["total"], 1);
        }
        Ok(())
    }
    #[test]
    fn numbered_cache_keeps_digits_for_refinement_and_falls_back_after_damage() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE roots(path TEXT PRIMARY KEY);INSERT INTO roots VALUES('docs');",
        )?;
        crate::init_entries(&db)?;
        schema(&db)?;
        for i in 0..250i64 {
            let name = format!("专家评审{i:03}.txt");
            let py = format!("zhuanjia{i:03}ping{}", i % 7);
            let ab = format!("zjps{i:03}");
            db.execute("INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials) VALUES(?,'docs',?,?,'txt','text',?,1,?,?)",params![16900+i*2,format!("docs/{name}"),name,i,py,ab])?;
        }
        db.execute_batch(
            "INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials) VALUES
            (16901,'docs','docs/111111.txt','111111.txt','txt','text',1,1,'',''),
            (16903,'docs','docs/1111.txt','1111.txt','txt','text',2,1,'1','1');",
        )?;
        maintain(&mut db)?;
        let mut data: Vec<u8> = db.query_row("SELECT b FROM palette_v1", [], |r| r.get(0))?;
        assert!(data.starts_with(families::TAG));
        let mut reader = Reader::new(db);
        for q in [
            "专家",
            "专家评审0",
            "专家评审053",
            "zjps",
            "zjps174",
            "ping2",
            "zhuanjia042",
            "042ping0",
            "123",
            "0",
            "专家 !123",
            "专家 123",
        ] {
            let actual = reader.find(q, "", "", 7, 0)?;
            assert_eq!(
                actual,
                super::super::find(&reader.db, q, "", "", 7, 0)?,
                "{q}"
            );
        }
        assert_eq!(reader.find("11111", "", "", 7, 0)?["total"], 1);
        assert_eq!(reader.find("1111", "", "", 7, 0)?["total"], 2);
        // A bad checksum in the digit lane must restart from entries.
        *data.last_mut().unwrap() ^= 1;
        reader.db.execute("UPDATE palette_v1 SET b=?", [data])?;
        assert_eq!(reader.find("专家评审143", "", "", 7, 0)?["total"], 1);
        Ok(())
    }
    #[test]
    fn numbered_seeks_follow_writes_from_both_connections() -> Result<()> {
        let file = std::env::temp_dir().join(format!(
            "perch-mask-{}-{:?}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        std::fs::File::create_new(&file)?;
        let mut db = Connection::open(&file)?;
        db.execute_batch(
            "CREATE TABLE roots(path TEXT PRIMARY KEY);INSERT INTO roots VALUES('docs');",
        )?;
        crate::init_entries(&db)?;
        schema(&db)?;
        db.execute_batch("WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM seq WHERE n<20500)
        INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
        SELECT 'docs',printf('docs/N%06d.md',n),printf('N%06d.md',n),'md','text',n,1,'','' FROM seq;")?;
        while maintain(&mut db)? {}
        let mut r = Reader::new(Connection::open(&file)?);
        let check = |r: &mut Reader, q: &str, want: i64| -> Result<()> {
            let got = r.find(q, "", "", 7, 0)?;
            assert_eq!(got["total"], want, "{q}");
            assert_eq!(got, super::super::find(&r.db, q, "", "", 7, 0)?);
            Ok(())
        };
        check(&mut r, "N001024", 1)?;
        let sig = r.signatures.as_ref().expect("mask cache");
        assert!(sig
            .pick(&grams(b"n001024").collect::<Vec<_>>(), 40)
            .unwrap()
            .contains(&2));
        assert!(sig.pick(&[], 40).is_none());
        assert!(sig.pick(&[0], 40000000).is_none());
        assert!(Signatures(vec![[255; MASK_BYTES]; 33])
            .pick(&[0], 32)
            .is_none());
        check(&mut r, "B919191", 0)?;
        db.execute_batch(
            "UPDATE entries SET name='B919191.md',path='docs/B919191.md' WHERE id=2;
        DELETE FROM entries WHERE id=1024;
        INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials)
        VALUES(50000,'docs','docs/C123456.md','C123456.md','md','text',1,1,'','');",
        )?;
        check(&mut r, "B919191", 1)?;
        check(&mut r, "C123456", 1)?;
        check(&mut r, "N001024", 0)?;
        r.db.execute_batch(
            "UPDATE entries SET name='D010101.md',path='docs/D010101.md' WHERE id=3456;",
        )?;
        check(&mut r, "D010101", 1)?;
        while maintain(&mut db)? {}
        check(&mut r, "D010101", 1)?;
        check(&mut r, "B919191", 1)?;
        check(&mut r, "C123456", 1)?;
        drop(r);
        drop(db);
        std::fs::remove_file(&file)?;
        Ok(())
    }
}
