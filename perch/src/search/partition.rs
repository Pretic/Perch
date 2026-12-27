//! Adaptive, exact search over the existing vec rowids. The map lives for
//! one SQLite read transaction. No side index, rowid stability assumption
//! or mirrored vector bytes survive a change of model, permissions or scope.
use super::*;

const FLAT: &str = "SELECT d,id,q FROM vec";
const SMALL: i64 = 4096;
const MAX_DOCUMENTS: usize = 16 * 1024 * 1024; // <= 2 MiB; gaps count too.
const MAX_SEEKS: usize = 16_384;

// The sparse list and dense mask are mutually exclusive. Estimated work is
// a planning hint only. Both plans use the very same current_docs predicate.
enum Selection {
    Sparse(Vec<i64>),
    Dense { base: i64, bits: Vec<u64> },
    Sql,
}
impl Selection {
    fn include(&mut self, id: i64, broad: bool) {
        if let Self::Sparse(ids) = self {
            ids.push(id);
            if !broad && ids.len() <= MAX_SEEKS {
                return;
            }
            let mut dense = Self::Dense {
                base: ids[0],
                bits: Vec::new(),
            };
            for &doc in ids.iter() {
                dense.include(doc, true);
            }
            *self = dense;
        } else if let Self::Dense { base, bits } = self {
            let offset = id.wrapping_sub(*base) as usize;
            if offset >= MAX_DOCUMENTS {
                *self = Self::Sql;
                return;
            }
            if offset / 64 >= bits.len() {
                bits.resize(offset / 64 + 1, 0);
            }
            bits[offset / 64] |= 1u64 << (offset % 64);
        }
    }

    fn load(db: &Connection, f: names::Filters<'_>, total: i64) -> Result<Self> {
        let sql = if f.root.is_empty() {
            "SELECT d.id,d.n FROM current_docs d
             WHERE (?2='' OR d.kind=?2 OR (?2='fixed' AND d.kind IN ('pdf','ofd'))) AND (?3='' OR d.ext=?3) ORDER BY d.id"
        } else {
            "SELECT d.id,d.n FROM current_docs d
             WHERE d.root=?1 AND (?2='' OR d.kind=?2 OR (?2='fixed' AND d.kind IN ('pdf','ofd'))) AND (?3='' OR d.ext=?3) ORDER BY d.id"
        };
        let mut st = db.prepare_cached(sql)?;
        let mut rows = st.query([f.root, f.kind, f.ext])?;
        let mut value = Self::Sparse(Vec::new());
        let mut cost = 0i64;
        while let Some(r) = rows.next()? {
            cost = cost.saturating_add(r.get::<_, Option<i64>>(1)?.unwrap_or(1).max(1));
            value.include(r.get(0)?, cost > total / 5);
            if matches!(value, Self::Sql) {
                break;
            }
        }
        Ok(value)
    }
}

fn ranked(db: &Connection, g: &Groups, top: vectors::Top) -> Result<Hits> {
    let mut hits = Vec::new();
    for (key, chunk, _) in top.finish() {
        let id = if g.empty() {
            key
        } else {
            db.prepare_cached("SELECT d FROM c WHERE id=?")?
                .query_row([chunk], |r| r.get(0))?
        };
        hits.push((id, chunk));
    }
    Ok(hits)
}

// For broad searches without a filter, reading every path and stat to test
// visibility can dominate the vector scan. Overfetch slightly and validate
// winners in the same snapshot. If fewer than N valid hits remain, either
// all candidates were exhausted or we must repeat with the exact mask.
// Group keys are formed only from current, in-scope documents.
fn unfiltered(db: &Connection, v: &[f32], g: &Groups) -> Result<Option<Hits>> {
    const WINDOW: usize = N + N / 4;
    let mut top = vectors::Top::new(v, WINDOW)?;
    let mut st = db.prepare_cached(FLAT)?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        top.push_lazy(r.get_ref(2)?.as_blob()?, || -> rusqlite::Result<_> {
            Ok((g.key(r.get(0)?), r.get(1)?))
        })?;
    }
    let mut valid =
        db.prepare_cached("SELECT d.id FROM c JOIN current_docs d ON d.id=c.d WHERE c.id=?")?;
    let mut hits = Vec::with_capacity(N);
    let ranked = top.finish();
    let exhausted = ranked.len() < WINDOW;
    for (key, chunk, _) in ranked {
        if let Some(doc) = valid
            .query_row([chunk], |r| r.get::<_, i64>(0))
            .optional()?
        {
            if g.key(doc) != key {
                return Ok(None);
            }
            hits.push((doc, chunk));
            if hits.len() == N {
                return Ok(Some(hits));
            }
        }
    }
    Ok(exhausted.then_some(hits))
}

pub(super) fn nearest(
    db: &Connection,
    v: &[f32],
    f: names::Filters<'_>,
    g: &Groups,
) -> Result<Hits> {
    let total = db.query_row("SELECT coalesce(sum(nv),0) FROM roots", [], |r| {
        r.get::<_, i64>(0)
    })?;
    let route = if total < SMALL || vector_source(db, f)? == VEC_SEEK {
        Selection::Sql
    } else {
        if f.empty() {
            if let Some(result) = unfiltered(db, v, g)? {
                return Ok(result);
            }
        }
        Selection::load(db, f, total)?
    };
    let mut top = vectors::Top::new(v, N)?;
    match route {
        Selection::Sparse(ids) => {
            let mut st = db.prepare_cached(
                "SELECT v.id,v.q FROM c CROSS JOIN vec v ON v.id=c.id AND v.d=c.d WHERE c.d=?",
            )?;
            for id in ids {
                let key = g.key(id);
                let mut rows = st.query([id])?;
                while let Some(r) = rows.next()? {
                    top.push_lazy(r.get_ref(1)?.as_blob()?, || r.get(0).map(|cid| (key, cid)))?;
                }
            }
        }
        Selection::Dense { base, bits } => {
            let mut st = db.prepare_cached(FLAT)?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let id: i64 = r.get(0)?;
                let offset = id.wrapping_sub(base) as usize;
                if bits
                    .get(offset / 64)
                    .is_some_and(|x| x & (1u64 << (offset % 64)) != 0)
                {
                    top.push_lazy(r.get_ref(2)?.as_blob()?, || {
                        r.get(1).map(|cid| (g.key(id), cid))
                    })?;
                }
            }
        }
        Selection::Sql => {
            let mut st = db.prepare_cached(vector_source(db, f)?)?;
            let mut rows = st.query([f.root, f.kind, f.ext])?;
            while let Some(r) = rows.next()? {
                top.push_lazy(r.get_ref(2)?.as_blob()?, || -> rusqlite::Result<_> {
                    Ok((g.key(r.get(0)?), r.get(1)?))
                })?;
            }
        }
    }
    ranked(db, g, top)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sparse_high_rowids_fall_back_without_spanning_the_gap() {
        let mut s = Selection::Sparse(vec![1]);
        s.include(i64::MAX - 7, true);
        assert!(matches!(s, Selection::Sql));
    }
}
