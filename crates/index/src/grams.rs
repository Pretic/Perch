//! Index only grams that the literal query builder can emit. The body and
//! the original location remain available for the final substring check.
//! This writer requires the v25 ASCII tokenizer configured by store::init.
use anyhow::Result;
use rusqlite::{params, Statement};

#[inline]
fn allowed(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/' | b'+')
}

fn emit(text: &str, scratch: &mut String) {
    scratch.clear();
    for w in text.as_bytes().windows(3) {
        if allowed(w[0])
            && allowed(w[1])
            && allowed(w[2])
            && w.iter().any(u8::is_ascii_alphanumeric)
        {
            scratch.push(w[0] as char);
            scratch.push(w[1] as char);
            scratch.push(w[2] as char);
            scratch.push(' ');
        }
    }
}

pub fn index_compact(
    insert: &mut Statement<'_>,
    id: i64,
    body: &str,
    scratch: &mut String,
) -> Result<()> {
    emit(body, scratch);
    if !scratch.is_empty() {
        insert.execute(params![id, scratch.as_str()])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{identifier_query, index_identifier};
    use rusqlite::Connection;

    #[test]
    fn every_byte_class_and_boundary_matches_query() {
        let alphabet = [
            '中', '𠀚', 'é', '３', '\0', 'A', 'b', '4', '/', '+', '_', '-', '.', ' ', ':', '\n',
        ];
        let mut s = String::new();
        for a in alphabet {
            for b in alphabet {
                for c in alphabet {
                    let src: String = [a, b, c].into_iter().collect();
                    emit(&src, &mut s);
                    assert_eq!(
                        s.trim(),
                        identifier_query(&src).trim_matches('"'),
                        "{src:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn identical_candidates_across_deletes_and_reinserts() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE VIRTUAL TABLE old USING fts5(grams,content='',contentless_delete=1,detail=none,tokenize='trigram');
            CREATE VIRTUAL TABLE tri USING fts5(grams,content='',contentless_delete=1,detail=none,tokenize='ascii tokenchars ''-_+./''');")?;
        let mut old = db.prepare("INSERT INTO old(rowid,grams) VALUES(?,?)")?;
        let mut add = db.prepare("INSERT INTO tri(rowid,grams) VALUES(?,?)")?;
        let mut scratch = String::new();
        let mut qs = Vec::new();
        let mut seed = 12345678u64;
        for round in 0..3 {
            for i in 1..=520 {
                if round > 0 && i % 3 != 0 {
                    continue;
                }
                let mut s = String::new();
                for _ in 0..60 {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    s.push(
                        [
                            '下', '0', '1', '2', 'A', 'b', '4', '/', '+', '_', '-', '.', ' ', 'a',
                            ':', '\n',
                        ][(seed % 16) as usize],
                    );
                }
                index_identifier(&mut old, i, &s)?;
                index_compact(&mut add, i, &s, &mut scratch)?;
                qs.push(identifier_query(&s));
            }
            for q in qs.iter().filter(|q| !q.is_empty()) {
                let get = |table: &str| -> Result<Vec<i64>> {
                    let mut st = db.prepare_cached(&format!(
                        "SELECT rowid FROM {table} WHERE {table} MATCH ? ORDER BY rowid"
                    ))?;
                    let v = st
                        .query_map([q], |r| r.get(0))?
                        .collect::<rusqlite::Result<_>>()?;
                    Ok(v)
                };
                assert_eq!(get("old")?, get("tri")?, "{q}");
            }
            db.execute_batch(
                "DELETE FROM old WHERE rowid%3=0; DELETE FROM tri WHERE rowid%3=0;
                INSERT INTO tri(tri) VALUES('integrity-check');",
            )?;
        }
        Ok(())
    }
    #[test]
    fn long_codes_use_distinguishing_suffix_without_losing_a_real_hit() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE VIRTUAL TABLE tri USING fts5(grams,content='',contentless_delete=1,detail=none,tokenize='ascii tokenchars ''-_+./'''); BEGIN;")?;
        let prefix = "PLATFORM-2026-X9332/Y779.1635_DEPARTMENT-";
        let mut add = db.prepare("INSERT INTO tri(rowid,grams) VALUES(?,?)")?;
        let mut scratch = String::new();
        for i in 0..10000 {
            index_compact(
                &mut add,
                i + 1,
                &format!("标段 {prefix}{i:06} 复核"),
                &mut scratch,
            )?;
        }
        db.execute_batch("COMMIT; INSERT INTO tri(tri) VALUES('optimize')")?;
        let mut query = db.prepare("SELECT rowid FROM tri WHERE tri MATCH ? ORDER BY rowid")?;
        let mut counts = [0usize; 2];
        let mut elapsed = [0u128; 2];
        for i in 0..100 {
            let value = (i * 7919) % 10000;
            let new = identifier_query(&format!("{prefix}{value:06}").to_lowercase());
            let v = new.split(" AND ").collect::<Vec<_>>();
            assert!((25..=28).contains(&v.len()));
            let old = v[v.len() - 24..].join(" AND ");
            for j in [i % 2, 1 - i % 2] {
                let t = std::time::Instant::now();
                let found = query
                    .query_map([if j == 0 { &old } else { &new }], |r| r.get::<_, usize>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                elapsed[j] += t.elapsed().as_micros();
                counts[j] += found.len();
                assert!(found.binary_search(&(value + 1)).is_ok());
            }
        }
        eprintln!("serials: 100 queries candidates {counts:?} total_us {elapsed:?}");
        assert_eq!(counts[0], 1000000);
        assert!(counts[1] < 10000);
        Ok(())
    }
}

// v26. Every interior pair is already the prefix of a three-byte
// posting. Emit only the otherwise missing last pair of each run.
pub fn index_with_pairs(
    insert: &mut Statement<'_>,
    id: i64,
    body: &str,
    scratch: &mut String,
) -> Result<()> {
    emit(body, scratch);
    for run in body.as_bytes().split(|&b| !allowed(b)) {
        if let [.., a, b] = run {
            if a.is_ascii_alphanumeric() || b.is_ascii_alphanumeric() {
                scratch.push(*a as char);
                scratch.push(*b as char);
                scratch.push(' ');
            }
        }
    }
    if !scratch.is_empty() {
        insert.execute(params![id, scratch.as_str()])?;
    }
    Ok(())
}

// A pair followed by a known run boundary is always a terminal posting,
// even when the query starts inside a longer number ("26年" in "2026年").
// An open right edge is not a boundary. Keep this tied to the writer's
// byte alphabet, including punctuation and UTF-8 lead bytes.
pub fn terminal_pair_query(q: &str) -> Option<String> {
    let w = q.as_bytes().windows(3).find(|w| {
        allowed(w[0]) && allowed(w[1]) && !allowed(w[2])
            && w[..2].iter().any(u8::is_ascii_alphanumeric)
    })?;
    Some(format!("\"{}{}\"", w[0] as char, w[1] as char))
}

// This is only an anchor. The caller must check the entire original literal.
// FTS5 prefix expansion builds the union of *all* postings before returning
// its first row. The v26 writer emits only two or three allowed bytes, and
// the ASCII tokenizer folds A-Z. Enumerating the exact alternatives lets
// SQLite merge in rowid order and stop as soon as the reader has enough
// verified documents. Include the bare pair for run ends and standalone IDs.
pub fn pair_query(q: &str) -> Option<String> {
    let pair = q
        .as_bytes()
        .windows(2)
        .find(|w| allowed(w[0]) && allowed(w[1]) && w.iter().any(u8::is_ascii_alphanumeric))?;
    let (a, b) = (pair[0] as char, pair[1] as char);
    let mut expr = String::with_capacity(384);
    expr.extend(['(', '"', a, b, '"']);
    for &suffix in b"abcdefghijklmnopqrstuvwxyz0123456789_+-./" {
        expr.push_str(" OR \"");
        expr.extend([a, b, suffix as char, '"']);
    }
    expr.push(')');
    Some(expr)
}

#[cfg(test)]
mod pairs54 {
    use super::*;
    use rusqlite::Connection;

    #[test]
    fn streamed_pairs_match_the_whole_prefix_at_every_seek_bound() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE VIRTUAL TABLE tri USING fts5(grams,content='',contentless_delete=1,detail=none,columnsize=1,tokenize='ascii tokenchars ''-_+./''');")?;
        let mut insert = db.prepare("INSERT INTO tri(rowid,grams) VALUES(?,?)")?;
        let mut scratch = String::new();
        // Derive the expected alphabet from the writer, independently of
        // the explicit lowercase suffix list in the query builder.
        for c in (0..=127u8).filter(|&x| allowed(x)) {
            let s = c as char;
            index_with_pairs(
                &mut insert,
                i64::from(c),
                &format!("aB{s} #20{s} 类-A{s}"),
                &mut scratch,
            )?;
        }
        index_with_pairs(
            &mut insert,
            128,
            "AB AB0 AB. AB1 20 202 209 -A -A/",
            &mut scratch,
        )?;
        index_with_pairs(&mut insert, 129, "AB；20；-A", &mut scratch)?;
        let mut st =
            db.prepare("SELECT rowid FROM tri WHERE tri MATCH ? AND rowid>? ORDER BY rowid")?;
        for pair in ["ab", "20", "-A"] {
            let prefix = format!("\"{pair}\"*");
            let union = pair_query(pair).unwrap();
            for after in [0_i64, 47, 80, 126, 128, 129] {
                let mut get = |expr: &str| {
                    st.query_map(params![expr, after], |r| r.get::<_, i64>(0))?
                        .collect::<rusqlite::Result<Vec<_>>>()
                };
                assert_eq!(get(&union)?, get(&prefix)?, "{pair} after {after}");
            }
        }
        Ok(())
    }

    #[test]
    fn prefix_and_terminal_are_exact_before_and_after_replacement() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE VIRTUAL TABLE tri USING fts5(grams,content='',contentless_delete=1,detail=none,columnsize=1,tokenize='ascii tokenchars ''-_+./''');")?;
        let mut st = db.prepare("INSERT INTO tri(rowid,grams) VALUES(?,?)")?;
        let mut search = db.prepare("SELECT rowid FROM tri WHERE tri MATCH ? ORDER BY rowid")?;
        let alphabet = b"abcdefghijklmnopqrstuvwxyz0123456789_+-./";
        let mut buf = String::new();
        let mut rows = vec![];
        for &a in alphabet {
            for &b in alphabet {
                let q = format!("{}{}", a as char, b as char);
                rows.push((
                    q.clone(),
                    format!(
                        "中{}z！x{}：{q}！é{q}☃",
                        q.to_ascii_uppercase(),
                        q.to_ascii_uppercase()
                    ),
                ));
            }
        }
        let mut oracle = vec![String::new(); rows.len()];
        for pass in 0..3 {
            for (i, (_, text)) in rows.iter().enumerate() {
                if pass > 0 && i % 3 != 0 {
                    continue;
                }
                let rowid = (i + 1) as i64;
                if pass > 0 {
                    db.execute("DELETE FROM tri WHERE rowid=?", [rowid])?;
                }
                let input = if pass == 1 { "旧值清除" } else { text };
                index_with_pairs(&mut st, rowid, input, &mut buf)?;
                oracle[i] = input.to_ascii_lowercase();
            }
            for (q, _) in &rows {
                let Some(expr) = pair_query(q) else {
                    assert!(q.bytes().all(|x| !x.is_ascii_alphanumeric()));
                    continue;
                };
                let got = search
                    .query_map([expr], |r| r.get::<_, usize>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                let want = oracle
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.contains(q))
                    .map(|(i, _)| i + 1)
                    .collect::<Vec<_>>();
                assert_eq!(got, want, "{pass}/{q}");
            }
        }
        Ok(())
    }
}
