// Compare complete ranked (doc,chunk) pairs against the exhaustive reference implementation.
// This module is only built in test binaries.
use super::*;
use names::Filters;
fn reference(
    db: &Connection,
    v: &[f32],
    filters: names::Filters<'_>,
    group: &Groups,
) -> Result<Hits> {
    let mut top = vectors::Top::new(v, N)?;
    let all = filters.empty()
        && !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM docs d WHERE ext NOT IN body_ext OR EXISTS(SELECT 1 FROM body_limits b WHERE b.ext=d.ext AND d.sz>b.max_bytes) OR NOT EXISTS(SELECT 1 FROM entries e WHERE e.path=d.path AND e.mt=d.mt AND e.sz=d.sz))",
            [],
            |r| r.get::<_, bool>(0),
        )?;
    let sql = if all {
        "SELECT d,id,q FROM vec"
    } else {
        vector_source(db, filters)?
    };
    let mut st = db.prepare(sql)?;
    let mut rows = if all {
        st.query([])?
    } else {
        st.query([filters.root, filters.kind, filters.ext])?
    };
    while let Some(r) = rows.next()? {
        top.push(group.key(r.get(0)?), r.get(1)?, r.get_ref(2)?.as_blob()?);
    }
    let mut hits = Vec::new();
    for (key, c, _) in top.finish() {
        // Top K uses a group key. The actual winning document owns the chunk.
        let id = if group.empty() {
            key
        } else {
            db.prepare_cached("SELECT d FROM c WHERE id=?")?
                .query_row([c], |r| r.get(0))?
        };
        hits.push((id, c));
    }
    Ok(hits)
}
fn queries() -> [Filters<'static>; 7] {
    let f = Filters::default();
    [
        f,
        Filters { root: "small", ..f },
        Filters { kind: "excel", ..f },
        Filters { ext: "md", ..f },
        Filters {
            root: "large",
            kind: "text",
            ext: "txt",
        },
        Filters { ext: "pdf", ..f },
        Filters {
            root: "large",
            kind: "excel",
            ext: "et",
        },
    ]
}
fn add_sparse(db: &Connection) -> Result<()> {
    db.execute_batch(
        "UPDATE docs SET kind='excel',ext='et' WHERE id%50=0;
            UPDATE entries SET kind='excel',ext='et' WHERE id%50=0;",
    )?;
    Ok(())
}
#[test]
fn exact_across_partitions_and_tombstones() -> Result<()> {
    let db = corpus(2400)?;
    add_sparse(&db)?;
    db.execute_batch(
        "INSERT INTO dup_hash(d,h) SELECT id,zeroblob(32) FROM docs WHERE id%83=0;
           DELETE FROM vec WHERE id%19=0;
           DELETE FROM entries WHERE id%29=0;
           UPDATE docs SET sz=600000000 WHERE id%150=0;
           UPDATE entries SET sz=600000000 WHERE id%150=0;",
    )?;
    let v = [0.1; 256];
    for grouped in [false, true] {
        for f in queries() {
            let groups = Groups::load(&db, f, grouped)?;
            assert_eq!(
                reference(&db, &v, f, &groups)?,
                nearest(&db, &v, f, &groups)?
            );
        }
    }
    // Fill the provisional top with entirely hidden vectors, including ties.
    db.execute("UPDATE vec SET q=? WHERE d<=300", [vectors::pack(&v)?])?;
    db.execute("DELETE FROM entries WHERE id<=300", [])?;
    let f = Filters::default();
    let g = Groups::load(&db, f, true)?;
    let a = reference(&db, &v, f, &g)?;
    assert_eq!(a.len(), N);
    assert_eq!(nearest(&db, &v, f, &g)?, a);
    Ok(())
}
#[test]
#[ignore = "partition benchmark, no model or external files"]
fn partition_cost() -> Result<()> {
    let n = std::env::var("PERCH_BENCH_DOCS")
        .ok()
        .and_then(|x| x.parse().ok())
        .unwrap_or(20000usize);
    let db = corpus(n)?;
    add_sparse(&db)?;
    let v = [0.14; 256];
    let mut cached = None;
    for (j, name) in [
        "all-visible",
        "all-partial",
        "root1",
        "type2",
        "ext50",
        "root-kind-ext",
        "absent",
    ]
    .iter()
    .enumerate()
    {
        if j == 0 {
            db.execute_batch("UPDATE entries SET sz=1;")?;
        }
        if j == 1 {
            db.execute_batch("UPDATE entries SET sz=2 WHERE id%13=0;")?;
        }
        let f = queries()[j.saturating_sub(1)];
        let group = Groups::load(&db, f, false)?;
        let mut times = [vec![], vec![]];
        for i in 0..8 {
            for flag in [i % 2, 1 - i % 2] {
                let t = Instant::now();
                let hits = if flag == 0 {
                    reference(&db, &v, f, &group)?
                } else {
                    nearest(&db, &v, f, &group)?
                };
                if i > 0 {
                    times[flag].push(t.elapsed().as_micros());
                }
                if let Some(prev) = cached.take() {
                    assert_eq!(prev, hits);
                } else {
                    cached = Some(hits);
                }
            }
        }
        for t in &mut times {
            t.sort_unstable();
        }
        println!(
            "partition vectors={} mode={} median_us_baseline={} median_us_partitioned={} identical=true",
            n * 5,
            name,
            times[0][3],
            times[1][3]
        );
    }
    Ok(())
}
#[test]
fn slot_budget_fairness_order_and_duplicates() -> Result<()> {
    let mut db = Connection::open_in_memory()?;
    store::init(&db)?;
    db.execute("INSERT INTO roots(path,sem) VALUES('s',1)", [])?;
    let mut rows = vec![];
    for text in [
        "行A",
        "行A",
        "行B",
        "行C",
        "行D",
        "行E",
        &"大".repeat(400),
        "行F",
    ] {
        rows.push(("p".to_owned(), text.to_owned()));
    }
    store::insert(&db, "s", "s/test.txt", 1, 1, &rows, "")?;
    for want in [4, 1, 1, 1] {
        let batch = store::next_batch(&mut db)?;
        assert_eq!(batch.len(), want);
        if want == 4 {
            assert_eq!(
                batch.iter().map(|x| x.2.as_str()).collect::<Vec<_>>(),
                ["行A", "行B", "行C", "行D"]
            );
        }
        let vectors = vec![vec![0.2; 1024]; batch.len()];
        store::write_batch(&mut db, &batch, vectors, &Model::default())?;
    }
    assert!(store::next_batch(&mut db)?.is_empty());
    assert_eq!(
        db.query_row("SELECT count(*) FROM vec", [], |r| r.get::<_, usize>(0))?,
        8
    );
    // A repeated paragraph discovered *after* the initial commit must
    // reuse the eligible vector under the writer lock, without inference.
    store::insert(&db, "s", "s/later.txt", 1, 1, &rows[..1], "")?;
    assert!(store::next_batch(&mut db)?.is_empty());
    assert_eq!(
        db.query_row("SELECT count(*) FROM vec", [], |r| r.get::<_, usize>(0))?,
        9
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM jobs", [], |r| r.get::<_, usize>(0))?,
        0
    );
    Ok(())
}

// A/B at the SQLite boundary with the same pages, SIMD kernel and Top K.
// Deliberately excludes model loading, inference and result rendering.
#[test]
#[ignore = "vector scan microbenchmark on a disposable in-memory database"]
fn lazy_sqlite_keys_cost() -> Result<()> {
    let db = corpus(20000)?;
    db.execute_batch(
        "UPDATE entries SET sz=1;
        INSERT INTO dup_hash(d,h) SELECT id,zeroblob(32) FROM docs WHERE id%17=0;",
    )?;
    let v = [0.14; 256];
    for grouped in [false, true] {
        let g = Groups::load(&db, Filters::default(), grouped)?;
        let mut expected = None;
        let mut samples = [Vec::new(), Vec::new()];
        let mut lookups = [0usize; 2];
        for turn in 0..16 {
            for side in [turn % 2, 1 - turn % 2] {
                let mut count = 0;
                let mut top = vectors::Top::new(&v, N)?;
                let mut st = db.prepare_cached("SELECT d,id,q FROM vec")?;
                let start = Instant::now();
                let mut rows = st.query([])?;
                while let Some(r) = rows.next()? {
                    let packed = r.get_ref(2)?.as_blob()?;
                    if side == 0 {
                        count += 1;
                        top.push(g.key(r.get(0)?), r.get(1)?, packed);
                    } else {
                        top.push_lazy(packed, || -> rusqlite::Result<_> {
                            count += 1;
                            Ok((g.key(r.get(0)?), r.get(1)?))
                        })?;
                    }
                }
                let hits = top.finish();
                let elapsed = start.elapsed().as_micros();
                if turn > 0 {
                    samples[side].push(elapsed);
                }
                lookups[side] = count;
                if let Some(ref previous) = expected {
                    assert_eq!(previous, &hits);
                } else {
                    expected = Some(hits);
                }
            }
        }
        for s in &mut samples {
            s.sort_unstable()
        }
        assert!(lookups[1] < lookups[0]);
        println!(
            "{}",
            json!({"grouped":grouped,"vectors":100000,"lookups":lookups,
            "median_us":[samples[0][7],samples[1][7]],"samples_us":samples})
        );
    }
    Ok(())
}
