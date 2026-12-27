//! Short literal queries with independent CJK and identifier constraints.
//! Intersect row IDs before loading compressed bodies. Never cap the final
//! stream or infer adjacency from the postings. Only the literal proves a hit.
use super::*;

// LIMIT -1 retains the inner order in bundled SQLite, allowing streaming
// merge rather than two temporary B-trees. It does not truncate results.
pub(super) const JOIN: &str = "(SELECT rowid AS id FROM ft WHERE ft MATCH ?1 AND rowid>?5
    INTERSECT SELECT rowid AS id FROM tri WHERE tri MATCH ?6 AND rowid>?5 ORDER BY 1 LIMIT -1)
    hits CROSS JOIN readable c ON c.id=hits.id";

// A bounded density probe protects rare words: scanning all postings for
// 年 to test one rare identifier can take longer than verifying its rows.
fn reach(db: &Connection, index: &str, expr: &str) -> Result<Option<i64>> {
    Ok(db
        .prepare_cached(&format!(
            "SELECT rowid FROM {index} WHERE {index} MATCH ? ORDER BY rowid LIMIT 1 OFFSET 128"
        ))?
        .query_row([expr], |r| r.get(0))
        .optional()?)
}

pub(super) struct Plan {
    pub table: &'static str,
    pub expr: String,
    pub intersect: Option<String>,
}

impl Plan {
    fn single(table: &'static str, expr: String) -> Self {
        Self {
            table,
            expr,
            intersect: None,
        }
    }
}

// Mixed queries with no useful identifier, legacy two-byte runs and long
// cross-chunk queries retain the original literal plan.
pub(super) fn plan(db: &Connection, q: &str, short: bool) -> Result<Plan> {
    let fallback = || postings(db, q).map(|(t, e)| Plan::single(t, e));
    if !short || !q.bytes().any(|b| b.is_ascii_alphanumeric()) || !q.chars().any(cjk) {
        return fallback();
    }
    let mut ft = cjk_terms(q);
    if ft.is_empty() {
        return fallback();
    }
    let mut tri = store::identifier_query(q);
    if store::has_pairs(db)? {
        if let Some(end) = perch_index::terminal_pair_query(q) {
            if !tri.is_empty() {
                tri.push_str(" AND ");
            }
            tri.push_str(&end);
        } else if tri.is_empty() {
            if let Some(pair) = perch_index::pair_query(q) {
                tri = pair;
            }
        }
    }
    if tri.is_empty() {
        return fallback();
    }
    if let Some(word) = word_anchor(q).filter(|s| !s.ends_with('*')) {
        ft.push_str(" AND ");
        ft.push_str(&word);
    }
    let Some(f) = reach(db, "ft", &ft)? else {
        return Ok(Plan::single("ft", ft));
    };
    let Some(t) = reach(db, "tri", &tri)? else {
        return Ok(Plan::single("tri", tri));
    };
    let start: i64 = db
        .prepare_cached("SELECT id FROM c ORDER BY id LIMIT 1")?
        .query_row([], |r| r.get(0))
        .optional()?
        .unwrap_or(0);
    let (f, t) = ((f - start).max(1), (t - start).max(1));
    // Do not drive a huge second stream on extreme imbalances. This
    // threshold affects cost only. Both independent anchors are necessary.
    if f / t >= 32 {
        return Ok(Plan::single("ft", ft));
    }
    if t / f >= 32 {
        return Ok(Plan::single("tri", tri));
    }
    Ok(Plan {
        table: "ft",
        expr: ft,
        intersect: Some(tri),
    })
}

#[test]
fn merge_plan_has_no_materialized_posting_lists() -> Result<()> {
    let db = Connection::open_in_memory()?;
    store::init(&db)?;
    for suffix in [
        "WHERE hits.id>?5 ORDER BY hits.id",
        "JOIN selected_docs d ON d.id=c.d JOIN entries e ON e.path=d.path AND e.mt=d.mt AND e.sz=d.sz WHERE (?2='' OR d.root=?2) AND (?3='' OR d.kind=?3) AND (?4='' OR d.ext=?4) AND hits.id>?5 ORDER BY hits.id",
    ] {
        let desc = db.prepare(&format!("EXPLAIN QUERY PLAN SELECT c.d,c.pos,c.body,c.loc,hits.id FROM {JOIN} {suffix}"))?
            .query_map(params!["年","","","",0,"ab"], |r| r.get::<_,String>(3))?
            .collect::<rusqlite::Result<Vec<_>>>()?.join(" / ");
        eprintln!("{desc}");
        assert!(desc.contains("MERGE (INTERSECT)") && !desc.contains("TEMP B-TREE") && !desc.contains("MATERIALIZE"));
    }
    Ok(())
}

// Exercise the alternative statement after the 128-row handoff. The legacy
// stores have no pair atoms, so requiring a terminal pair there loses hits.
#[test]
fn ordered_mixed_hits_cross_the_handoff_and_keep_legacy_rows() -> Result<()> {
    for version in [24, 25, 26] {
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        if version != 26 {
            let tokenizer = if version == 24 {
                "trigram"
            } else {
                "ascii tokenchars ''-_+./''"
            };
            db.execute_batch(&format!("DROP TRIGGER remove_tri; DROP TABLE tri;
              CREATE VIRTUAL TABLE tri USING fts5(grams,content='',contentless_delete=1,detail=none,tokenize='{tokenizer}');
              CREATE TRIGGER remove_tri BEFORE DELETE ON c BEGIN DELETE FROM tri WHERE rowid=old.id; END;
              PRAGMA user_version={version};"))?;
            store::init(&db)?;
        }
        db.execute_batch("BEGIN; INSERT INTO roots(path) VALUES('a');")?;
        let mut cache = store::Prepared::default();
        for i in 1..=460 {
            let file = format!("a/项目{i}.txt");
            store::put(&mut cache, &db, "a", &file, 8, 8, "", |push| {
                let s = if i % 17 == 0 {
                    "2026、年报；AAB分离项目 AZ"
                } else {
                    "2026年报；AAB项目AZ_2"
                };
                push("第1行".into(), s.into())
            })?;
        }
        db.execute_batch(
            "INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
           SELECT root,path,name,ext,kind,mt,sz+(id%29=0),'','' FROM docs;
           COMMIT; PRAGMA query_only=ON;",
        )?;
        let expected: Vec<_> = (1_i64..=460)
            .filter(|j| j % 29 != 0 && j % 17 != 0)
            .map(|j| (j, j))
            .collect();
        for q in ["26年报", "aB项目", "2026年", "项目Az"] {
            if version == 26 {
                assert!(plan(&db, q, true)?.intersect.is_some(), "{q}");
            }
            assert_eq!(
                exact_ids(&db, q, "", "", usize::MAX)?,
                expected,
                "v{version} {q}"
            );
            assert_eq!(
                exact_ids(&db, q, "a", "text", usize::MAX)?,
                expected,
                "v{version} {q}"
            );
            assert_eq!(
                exact_ids(&db, q, "", "", 80)?,
                expected[..80],
                "v{version} {q}"
            );
        }
    }
    Ok(())
}
