use super::*;

// Structural search fixture. Copies have different title strings and share
// body text. Stale entries, different extensions and different roots ensure
// that an inactive member cannot reappear in a copy list.
fn fixture(count: i64) -> Result<Connection> {
    let db = Connection::open_in_memory()?;
    store::init(&db)?;
    db.execute_batch("BEGIN; INSERT INTO roots(path) VALUES('alpha'),('beta');")?;
    db.execute(
        "WITH RECURSIVE ids(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM ids WHERE i<?1)
         INSERT INTO docs(id,root,path,name,ext,kind,mt,sz,n,err)
         SELECT i, CASE WHEN i%5=0 THEN 'beta' ELSE 'alpha' END,
         'project/'||i, CASE WHEN i%7=0 THEN '项目附表' ELSE '项目清单' END||i,
         CASE WHEN i%3=0 THEN 'md' ELSE 'txt' END, 'text',1,1,1,''
         FROM ids",
        [count],
    )?;
    db.execute_batch(
        "INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
         SELECT root,path,name,ext,kind,mt,sz+(id%17=0),'','' FROM docs;
         INSERT INTO c(id,d,pos,loc,body,h)
         SELECT id,id,0,'第 1 行',CASE WHEN (id/4)%1000=0 THEN '汇算任务长江支流'
             ELSE '汇算任务' END,zeroblob(16) FROM docs;
         INSERT INTO ft(rowid,terms) SELECT id,CASE WHEN (id/4)%1000=0 THEN
            '汇 算 任 务 汇算 算任 任务 务长 长 江 支 流 长江 江支 支流'
            ELSE '汇 算 任 务 汇算 算任 任务' END FROM docs;
         INSERT INTO dup_hash(d,h) SELECT id,CAST(printf('%032x',id/4) AS BLOB)
             FROM docs WHERE id%4 IN (0,1);
         COMMIT; PRAGMA query_only=ON;",
    )?;
    Ok(db)
}

#[test]
fn deferred_groups_preserve_title_and_body_order_and_scope() -> Result<()> {
    let db = fixture(1200)?;
    let all = names::Filters::default();
    for filters in [
        all,
        names::Filters {
            root: "beta",
            ..all
        },
        names::Filters {
            kind: "text",
            ext: "md",
            ..all
        },
        names::Filters {
            root: "alpha",
            ext: "txt",
            ..all
        },
    ] {
        for q in ["项目", "项目附表", "汇算任务", "长江支流", "没有命中"] {
            let mut eager = Groups::load(&db, filters, true)?;
            let mut delayed = Groups::for_hits(true);
            let want = keyword(&db, q, filters, &mut eager)?;
            let got = keyword(&db, q, filters, &mut delayed)?;
            assert_eq!(got, want);
            if q == "项目" || q == "汇算任务" {
                assert_eq!(got.len(), N);
            }
            for (id, _) in got {
                let (mut a, mut b) = (json!({}), json!({}));
                eager.attach(&db, id, &mut a)?;
                delayed.attach(&db, id, &mut b)?;
                assert_eq!(a, b);
            }
        }
    }
    Ok(())
}

#[test]
fn title_page_can_span_more_than_one_window_of_copies() -> Result<()> {
    let db = fixture(500)?;
    db.execute_batch(
        "PRAGMA query_only=OFF; DELETE FROM dup_hash;
        INSERT INTO dup_hash(d,h) SELECT id,zeroblob(32) FROM docs WHERE id<=250;
        PRAGMA query_only=ON;",
    )?;
    let filters = names::Filters::default();
    let mut groups = Groups::for_hits(true);
    let got = keyword(&db, "项目", filters, &mut groups)?;
    assert_eq!(got.len(), N);
    assert_eq!(got[0].0, 1);
    assert_eq!(got[1].0, 251);
    let mut obj = json!({});
    groups.attach(&db, 1, &mut obj)?;
    assert_eq!(obj["copyCount"], 250 - 250 / 17 - 1);
    assert_eq!(obj["copies"].as_array().unwrap().len(), 32);
    Ok(())
}

#[test]
#[ignore = "synthetic in-memory keyword hot path, paired alternating order"]
fn compare_group_plans() -> Result<()> {
    let db = fixture(33905)?;
    let f = names::Filters::default();
    for q in ["长江支流", "汇算任务", "项目", "不存在的文本"] {
        let mut times = [vec![], vec![]];
        for round in 0..10 {
            let mut pair = [vec![], vec![]];
            for i in [round % 2, 1 - round % 2] {
                let start = Instant::now();
                let mut group = if i == 0 {
                    Groups::load(&db, f, true)?
                } else {
                    Groups::for_hits(true)
                };
                pair[i] = keyword(&db, q, f, &mut group)?;
                if round > 0 {
                    times[i].push(start.elapsed().as_micros());
                }
            }
            assert_eq!(pair[0], pair[1]);
        }
        for t in &mut times {
            t.sort_unstable();
        }
        println!(
            "33905 docs, {q}, eager vs deferred median us {} -> {}",
            times[0][4], times[1][4]
        );
    }
    Ok(())
}

#[test]
#[ignore = "broad literal walk through all indexed hits, no preview materialization"]
fn compare_exhaustive_plans() -> Result<()> {
    let db = fixture(33905)?;
    let f = names::Filters::default();
    let mut times = [vec![], vec![]];
    for round in 0..6 {
        let mut pair = [vec![], vec![]];
        for i in [round % 2, 1 - round % 2] {
            let start = Instant::now();
            let mut group = if i == 0 {
                Groups::load(&db, f, true)?
            } else {
                Groups::for_hits(true)
            };
            pair[i] = ondemand::exact_grouped(&db, "汇算任务", f, usize::MAX, &mut group)?;
            if round > 0 {
                times[i].push(start.elapsed().as_micros());
            }
        }
        assert_eq!(pair[0], pair[1]);
    }
    for t in &mut times {
        t.sort_unstable();
    }
    println!(
        "33905 docs, exhaustive eager vs deferred median us {} -> {}",
        times[0][2], times[1][2]
    );
    Ok(())
}

#[test]
fn exhaustive_paging_stays_exact_across_bulk_transition() -> Result<()> {
    let db = fixture(1800)?;
    let f = names::Filters::default();
    let mut eager = Groups::load(&db, f, true)?;
    let mut deferred = Groups::for_hits(true);
    let want = ondemand::exact_grouped(&db, "汇算任务", f, usize::MAX, &mut eager)?;
    let got = ondemand::exact_grouped(&db, "汇算任务", f, usize::MAX, &mut deferred)?;
    assert!(got.len() > 1000);
    assert_eq!(got, want);
    assert_eq!(deferred.redundant(), eager.redundant());
    Ok(())
}

#[test]
fn final_sibling_only_if_title_scope_and_anchor_survive() -> Result<()> {
    let db = Connection::open_in_memory()?;
    store::init(&db)?;
    db.execute_batch("INSERT INTO roots(path) VALUES('root');")?;
    for relative in [
        "甲/评价报告副本.txt",
        "乙/评价报告终稿.txt",
        "甲/评价报告终稿.md",
        "甲/其他项目终稿.txt",
        "甲/评价报告终稿.txt",
    ] {
        let path = format!("root/{relative}");
        store::insert(
            &db,
            "root",
            &path,
            1,
            7,
            &[("第九段".into(), "防汛验收 2025 AB".into())],
            "",
        )?;
    }
    db.execute_batch(
        "INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
        SELECT root,path,name,ext,kind,mt,sz,'','' FROM docs;
        INSERT INTO dup_hash SELECT id,zeroblob(32) FROM docs;",
    )?;
    let run = |q: &str, fold: bool| {
        keyword(
            &db,
            q,
            names::Filters::default(),
            &mut Groups::for_hits(fold),
        )
    };
    assert_eq!(run("防汛", true)?, [(5, 5)]);
    assert_eq!(run("AB", true)?, [(5, 5)]);
    assert_eq!(run("副本", true)?, [(1, 0)]);
    assert_eq!(run("2025", true)?, [(1, 1)]);
    assert_eq!(run("防汛", false)?.len(), 5);
    assert!(!names::final_sibling(
        "预算",
        "报告-2025-01-01-初稿.doc",
        "报告-2026-01-01-终稿.doc"
    ));
    assert!(!names::final_sibling(
        "预算",
        "合同v2草稿.doc",
        "合同v3终稿.doc"
    ));
    let mut groups = Groups::for_hits(true);
    groups.resolve(&db, names::Filters::default(), 1)?;
    let mut pair = [(1, 1)];
    choose_representatives(&db, &"字".repeat(parser::OVERLAP + 2), &groups, &mut pair)?;
    assert_eq!(pair, [(1, 1)]);
    db.execute("UPDATE c SET loc='段十' WHERE id=5", [])?;
    assert_eq!(run("防汛", true)?, [(1, 1)]);
    db.execute("UPDATE c SET loc='第九段',h=zeroblob(16) WHERE id=5", [])?;
    assert_eq!(run("防汛", true)?, [(1, 1)]);
    db.execute("UPDATE entries SET sz=123 WHERE id=5", [])?;
    assert_eq!(run("防汛", true)?, [(1, 1)]);
    Ok(())
}

#[test]
fn ordered_projection_is_covering_and_identical_before_folding() -> Result<()> {
    let db = fixture(3500)?;
    let sql = format!("EXPLAIN QUERY PLAN {ORDERED_TITLES}");
    let mut plan = db.prepare(&sql)?;
    let steps = plan
        .query_map(params!["项目", "", "", "", 320, false, 0], |r| {
            r.get::<_, String>(3)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert!(
        steps
            .iter()
            .any(|s| s.contains("COVERING INDEX search_titles")),
        "{steps:?}"
    );
    assert!(
        !steps.iter().any(|s| s.contains("TEMP B-TREE")),
        "{steps:?}"
    );
    for q in ["项目", "MD", "TXT", "3", "58", "项目附表", "无"] {
        for ext in ["", "md", "txt"] {
            for offset in [0, 5, 500] {
                let rows = |sql: &str| -> Result<Vec<(i64, String)>> {
                    let mut st = db.prepare_cached(sql)?;
                    let out = st
                        .query_map(params![q, "", "", ext, 320, true, offset], |r| {
                            Ok((r.get(0)?, r.get(1)?))
                        })?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    Ok(out)
                };
                let control="SELECT id,name FROM current_docs
                  WHERE CASE WHEN ?6 THEN instr(lower(name),lower(?1)) ELSE instr(name,?1) END>0
                  AND (?2='' OR root=?2) AND (?3='' OR kind=?3 OR (?3='fixed' AND kind IN ('pdf','ofd'))) AND (?4='' OR ext=?4)
                  ORDER BY length(name),mt DESC,id LIMIT ?5 OFFSET ?7";
                assert_eq!(rows(ORDERED_TITLES)?, rows(control)?);
            }
        }
    }
    Ok(())
}
