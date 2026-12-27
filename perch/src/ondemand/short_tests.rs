use super::*;

// Fixture common to both sides of the performance comparison. Real postings
// built from the stored text, not handcrafted guesses about tokenizer output.
fn short_fixture(docs: usize, chunks: usize) -> Result<Connection> {
    let db = Connection::open_in_memory()?;
    store::init(&db)?;
    db.execute_batch("BEGIN; INSERT INTO roots(path) VALUES('a'),('b');")?;
    let mut prepared = store::Prepared::default();
    for n in 1..=docs {
        let root = if n % 5 == 0 { "b" } else { "a" };
        let ext = if n % 3 == 0 { "md" } else { "txt" };
        let path = format!("{root}/归档材料/二〇二六年/项目{n}.{ext}");
        store::put(&mut prepared, &db, root, &path, 2, 1, "", |push| {
            for i in 0..chunks {
                let suffix = if n % 179 == 2 && i == chunks - 1 {
                    "项目AZ-分项、年9月、2026年、X:ZYx、单价µAB、见 Q P"
                } else {
                    "项目方案 AZ 单价 年8月 2026 年度支出 X:DTx Qp"
                };
                push(format!("第 {i} 行"), format!("记录{n}-{i} 一般项目进展{suffix}"))?;
            }
            Ok(())
        })?;
    }
    db.execute_batch(
        "INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
         SELECT root,path,name,ext,kind,mt,sz+(id%19=0),'','' FROM docs;
         COMMIT; PRAGMA query_only=ON;",
    )?;
    Ok(db)
}

#[test]
#[ignore = "compare on a fixed, 65536-chunk, in-memory catalog"]
fn profile_short_literals() -> Result<()> {
    let db = short_fixture(4096, 16)?;
    for q in ["项目AZ", "年9月", "2026年", "X:ZY", " q p", "µab", "项目", "预算"] {
        let count = match q {
            "项目" => 80,
            "预算" => 0,
            _ => (1..=4096).filter(|i| i % 179 == 2 && i % 19 != 0).count(),
        };
        let mut times = vec![];
        for round in 0..6 {
            let start = Instant::now();
            let pairs = exact_ids(&db, q, "", "", 80)?;
            if round > 0 { times.push(start.elapsed().as_micros()); }
            assert_eq!(pairs.len(), count, "{q}");
            for (d, c) in pairs {
                assert!(d % 19 != 0);
                if q != "项目" {
                    assert_eq!(d % 179, 2);
                    assert_eq!(c, d * 16);
                }
            }
        }
        times.sort_unstable();
        println!("65536 chunks, {q:?}, median {} us", times[2]);
    }
    Ok(())
}

// Compare against literal containment, independent of tokenization, postings,
// rank limits or compression. Include queries that begin or end *inside* a
// token and tokens adjacent to other scripts/combining marks.
#[test]
fn all_short_windows_match_the_literal_oracle() -> Result<()> {
    let db = Connection::open_in_memory()?;
    store::init(&db)?;
    db.execute_batch("BEGIN; INSERT INTO roots(path) VALUES('a');")?;
    let mut samples = vec![
        "甲X:ZYx年9月2026年度".to_owned(),
        "µaB；A9½:𠀚aA𠀚Ⅹ23".to_owned(),
        "oneTwoA,ZZ•B9◯１ab“cab”. Äβ🙂“.A.Z".to_owned(),
        "ABCDEFGH甲 ７１２３。20:9/DOC. WX".to_owned(),
        format!("前{}zZ。aB", "A".repeat(83)),
        "📁_ma2.x（a9）z ．6甲7乙A\u{301}AZ・12".to_owned(),
    ];
    let seeds: Vec<_> = "aZ9dp6aGg2年12・αβ㎡。\u{301}B！ 员９𠀚μ:¿％🧭\nZ/@Ｘ中".chars().collect();
    let mut state = 0x20160804_u32;
    for _ in 0..14 {
        let mut text = String::new();
        for _ in 0..43 {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            text.push(seeds[((state >> 10) as usize) % seeds.len()]);
        }
        samples.push(text);
    }
    let mut queries = std::collections::BTreeSet::new();
    for (i, text) in samples.iter().enumerate() {
        let path = format!("a/{i}.txt");
        store::insert(&db, "a", &path, 1, 1, &[("loc".into(), text.to_owned())], "")?;
        let chars = text.chars().collect::<Vec<_>>();
        for n in 1..=6 {
            for span in chars.windows(n) {
                queries.insert(span.iter().collect::<String>().to_ascii_lowercase());
            }
        }
    }
    db.execute_batch("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
        SELECT root,path,name,ext,kind,mt,sz,'','' FROM docs;
        COMMIT; PRAGMA query_only=ON;")?;
    let folded: Vec<_> = samples.iter().map(|t| t.to_ascii_lowercase()).collect();
    assert!(queries.len() >= 2500);
    for q in &queries {
        let want: Vec<_> = folded.iter().enumerate()
            .filter(|(_, t)| t.contains(q))
            .map(|(i, _)| (i as i64 + 1, i as i64 + 1))
            .collect();
        assert_eq!(exact_ids(&db, q, "", "", usize::MAX)?, want, "{q:?}");
        assert_eq!(needs_literal_scan(&db, q), postings(&db, q)?.1.is_empty());
    }
    println!("{} distinct UTF-8 short windows", queries.len());
    Ok(())
}

#[test]
fn compact_scan_and_filtered_join_share_scope_and_preview_positions() -> Result<()> {
    let db = short_fixture(190, 10)?;
    db.execute_batch(
        "PRAGMA query_only=OFF;
         DELETE FROM body_ext WHERE ext='md';
         UPDATE c SET body=x'1A' WHERE d%19=0 OR d%3=0;
         PRAGMA query_only=ON;"
    )?;
    let tx = db.unchecked_transaction()?;
    let n = 190_i64;
    for q in ["年9月", "项目", "µab", "ab", "一般项目进展", "x:zy"] {
        let scope = names::Filters::default();
        let a = exact_ids(&tx, q, "", "", usize::MAX)?;
        let b = exact_ids(&tx, q, "", "text", usize::MAX)?;
        assert_eq!(a, b, "{q}");
        let common = matches!(q, "项目" | "一般项目进展");
        let want = (1..=n).filter(|i| i%3 != 0 && i%19 != 0 && (common || i%179==2))
            .map(|i| (i, 10*i - if common {9} else {0})).collect::<Vec<_>>();
        assert_eq!(a, want, "{q}");
        for filters in [scope, names::Filters { kind:"text", ..scope }] {
            let job = Job {
                id: 7, query: q.to_owned(), start: Instant::now(),
                stop: Arc::new(AtomicBool::new(false)), indexed_only: true,
                idle: None, state: Mutex::new(Progress::default()),
            };
            persisted(&tx, q, filters, &mut Literal::new(q), Some(&job),
                      usize::MAX, &mut duplicates::Groups::for_hits(true))?;
            let hits = job.state.lock().unwrap().hits.read(0, usize::MAX)?;
            assert_eq!(hits.len(), want.len());
            for (v, &(doc, _)) in hits.iter().zip(&want) {
                let row = if common {0} else {9};
                let root = if doc % 5 == 0 { "b" } else { "a" };
                assert_eq!(v["id"], doc);
                assert_eq!(v["pos"], row);
                assert_eq!(v["loc"], format!("第 {row} 行"));
                assert_eq!(v["count"], 10);
                assert_eq!(v["name"], format!("项目{doc}.txt"));
                assert_eq!(v["path"], format!("{root}/归档材料/二〇二六年/项目{doc}.txt"));
                assert_eq!(v["ext"], "txt");
                assert!(v["text"].as_str().unwrap().to_ascii_lowercase().contains(q));
            }
        }
    }
    Ok(())
}

#[test]
fn mixed_case_probe_handles_dense_letters_and_arbitrary_utf8_offsets() {
    for q in ["p", "4g", "az", "a后", "P2ΩY", "A💬Z", "【ZZ:📁】", " ", "％ＡZ"] {
        let folded = q.to_ascii_lowercase();
        let mut needle = Literal::new(&folded);
        for n in 0..8 {
            for sep in ["", "λ", "1AZ2", "💬"] {
                let base = format!("{}{}", "ZPAGY".repeat(n), sep);
                for text in [base.clone(), format!("{base}{}", q.to_ascii_uppercase()), format!("{base}{q}"), format!("{q}{base}")] {
                    assert_eq!(needle.contains(&text), text.to_ascii_lowercase().contains(&folded),
                               "{text:?} {folded:?}");
                }
            }
        }
    }
}

#[test]
fn single_chunk_handoff_keeps_boundary_hit_and_unbounded_tail() -> Result<()> {
    let db = short_fixture(400, 1)?;
    // Every matching project posting starts a new run. IDs 127,128,129
    // occur precisely across the handoff, including a stale neighbor.
    let want = (1_i64..=400).filter(|i| i % 19 != 0).map(|i| (i, i)).collect::<Vec<_>>();
    for query in ["项目", "µ", "年9月", "进"] {
        let got = exact_ids(&db, query, "", "", usize::MAX)?;
        assert_eq!(got, exact_ids(&db, query, "", "text", usize::MAX)?);
        if matches!(query, "项目" | "进") {
            assert_eq!(got, want);
        }
    }
    Ok(())
}

// Dense CJK headings, a shorter identifier posting list (still >128), a
// mid-token literal with no safe posting, a narrow filter and a dense hit.
// Assert the *whole* result, including the exact chunk ID and stale rows.
#[test]
#[ignore = "paired density and short-table benchmark on 32768 rows"]
fn profile_mixed_catalog() -> Result<()> {
    let db = Connection::open_in_memory()?;
    store::init(&db)?;
    db.execute_batch("BEGIN; INSERT INTO roots(path) VALUES('a'),('b');")?;
    let mut prepared = store::Prepared::default();
    for n in 1..=8192 {
        let root = if n % 5 == 0 { "b" } else { "a" };
        let path = format!("{root}/归档/项目{n}.txt");
        store::put(&mut prepared, &db, root, &path, 2, 1, "", |push| {
            for i in 0..4 {
                let text = if n%131==1 && i==3 {
                    "本年预算表A1673采购 质检zT 年份2025年 金额871元"
                } else if n%9==1 && i==1 {
                    "本年预算表 A1673专项 本年度 金额871.3元"
                } else {
                    "本年预算表A1000专项 本年度 金额525.3元"
                };
                push(format!("第{i}行"),format!("事项{n}-{i} {text}"))?;
            }
            Ok(())
        })?;
    }
    db.execute_batch("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
        SELECT root,path,name,ext,kind,mt,sz+(id%23=0),'','' FROM docs;
        COMMIT; PRAGMA query_only=ON;")?;
    for (q,root) in [("表A167",""), ("871元",""), ("871元","b"), ("zt",""),
                     ("本年",""), ("2025年",""), ("5元",""), ("5元","b")] {
        let want = (1..=8192_i64)
            .filter(|n|n%23!=0 && (root.is_empty()||n%5==0))
            .filter(|n|q=="本年" || (q!="5元" && n%131==1))
            .map(|n|(n,n*4-if q=="本年" {3}else{0})).collect::<Vec<_>>();
        let mut times = vec![];
        for round in 0..8 {
            let start = Instant::now();
            let pairs = exact_ids(&db, q, root, "", usize::MAX)?;
            if round>0 { times.push(start.elapsed().as_micros()); }
            assert_eq!(pairs,want);
        }
        times.sort_unstable();
        println!("32768 chunks, {q:?}/{root}, median {} us",times[3]);
    }
    Ok(())
}

#[test]
fn mixed_frequency_probe_is_not_a_result_limit() -> Result<()> {
    let db = Connection::open_in_memory()?;
    store::init(&db)?;
    db.execute_batch("BEGIN; INSERT INTO roots(path) VALUES('a'),('b');
        INSERT INTO sqlite_sequence(name,seq) VALUES ('c',90000000);")?;
    let mut prepared = store::Prepared::default();
    for i in 1..=900 {
        let root = if i%5==0 {"b"} else {"a"};
        let text = if i%3==0 {"表A167x 2026年定稿"} else {"表 2026 年度"};
        store::put(&mut prepared,&db,root,&format!("{root}/{i}.txt"),2,1,"",|push|{
            push("row".to_owned(),format!("{text} 第{i}项"))?;
            Ok(())
        })?;
    }
    db.execute_batch("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
        SELECT root,path,name,ext,kind,mt,sz+(id%17=0),'','' FROM docs;
        COMMIT; PRAGMA query_only=ON;")?;
    // Both indexes can satisfy the prefilter for these two strings. The
    // rarer side changes; the IDs have a large hole left by old deletions.
    for (q,kind) in [("表a167","tri"), ("2026年定稿","ft")] {
        assert_eq!(postings(&db,q)?.0,kind);
        for root in ["","a","b"] {
            let want = (1..=900_i64)
                .filter(|d|d%3==0 && d%17!=0 && (root.is_empty() || (d%5==0)==(root=="b")))
                .map(|d|(d,90000000+d)).collect::<Vec<_>>();
            assert_eq!(exact_ids(&db,q,root,"",usize::MAX)?,want);
            assert_eq!(exact_ids(&db,q,root,"",19)?,want[..19]);
        }
    }
    Ok(())
}

#[test]
fn raw_miss_filter_preserves_lossy_unicode_search() -> Result<()> {
    let mut reader=Reader::default();
    for raw in [b"\xe4\xff\xb8\x80A\xfe".as_slice(), b"\xe4\xb8\x80\xe6\x96AB", b"a\xffBc",
                b"\xf0\x90\x80\x80ABC", b"\xe4\xef\xbf\xbd\xb8", b"\x80AC\x00\x81"] {
        let want=String::from_utf8_lossy(raw);
        for q in ["一", "一�", "ab", "�", "�a", "a�b", "�bc", "𐀀a", "ac\0", "���"] {
            let mut needle=Literal::new(q);
            let result=reader.matching(rusqlite::types::ValueRef::Text(raw),&mut needle)?;
            assert_eq!(result.as_deref(),want.to_ascii_lowercase().contains(q).then_some(&*want));
        }
    }
    Ok(())
}

#[test]
#[ignore = "compressed workload"]
fn profile_packed_rows() -> Result<()> {
    let db = Connection::open_in_memory()?;
    store::init(&db)?;
    db.execute_batch("BEGIN; INSERT INTO roots(path) VALUES('a'),('b');")?;
    let mut prepared = store::Prepared::default();
    for n in 1..=2048 {
        let root = if n % 57 == 0 { "b" } else { "a" };
        let path = format!("{root}/归档/项目{n}.txt");
        store::put(&mut prepared, &db, root, &path, 2, 1, "", |push| {
            for i in 0..16 {
                let mut text = "本年预算表A1000专项 本年度 金额525.3元 风险隐患排查与控制 工程验收 2023年 书面材料 经费标准为 三千元".repeat(11);
                if n%43==1 && i==14 { text.push_str("本年预算表A1673采购 质检zT 年份2025年 金额871元"); }
                else if n%5==1 && i==2 { text.push_str("本年预算表 A1673专项 本年度 金额871.3元"); }
                push(format!("第{i}行"),format!("事项{n}-{i} {text}"))?;
            }
            Ok(())
        })?;
    }
    db.execute_batch("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
        SELECT root,path,name,ext,kind,mt,sz+(id%23=0),'','' FROM docs;
        COMMIT; PRAGMA query_only=ON;")?;
    for (q,root) in [("表A167",""), ("871元",""), ("871元","b"), ("zt",""), ("zt","b"),
                     ("本年",""), ("本年","b"), ("2025年",""), ("5元",""), ("5元","b")] {
        let want = (1..=2048_i64)
            .filter(|n|n%23!=0 && (root.is_empty()||n%57==0))
            .filter(|n|q=="本年" || (q!="5元" && n%43==1))
            .map(|n|(n,n*16-if q=="本年" {15}else{1})).collect::<Vec<_>>();
        let mut times = vec![];
        for round in 0..6 {
            let start = Instant::now();
            let pairs = exact_ids(&db, q, root, "", usize::MAX)?;
            if round>0 { times.push(start.elapsed().as_micros()); }
            assert_eq!(pairs,want);
        }
        times.sort_unstable();
        println!("packed chunks, {q:?}/{root}, median {} us",times[2]);
    }
    Ok(())
}

#[test]
fn small_root_preserves_chunk_order_scope_limits_and_fallback() -> Result<()> {
    let db = short_fixture(620, 5)?;
    db.execute_batch(
        "PRAGMA query_only=OFF;
         INSERT INTO roots(path) VALUES('narrow');
         UPDATE docs SET root='narrow' WHERE id%17=0;
         UPDATE entries SET root='narrow' WHERE path IN (SELECT path FROM docs WHERE root='narrow');
         UPDATE c SET body=x'1A' WHERE d%17!=0 OR d%19=0;
         PRAGMA query_only=ON;",
    )?;
    let tx = db.unchecked_transaction()?;
    for q in ["项目", "程", "单", "p", "年", "方案", "om"] {
        let (table, expr) = postings(&tx, q)?;
        let miss = matches!(q, "程" | "om");
        assert_eq!(prefer_root_chunks(&tx, "narrow", table, &expr)?, !miss);
        assert!(!prefer_root_chunks(&tx, "b", table, &expr)? || expr.is_empty());
        assert!(!prefer_root_chunks(&tx, "a", table, &expr)?);
        for ext in ["", "md", "txt"] {
            let filter = names::Filters { root: "narrow", kind: "text", ext };
            let want = (1..=620_i64)
                .filter(|d| !miss && d % 17 == 0 && d % 19 != 0)
                .filter(|d| ext.is_empty() || (d % 3 == 0) == (ext == "md"))
                .map(|d| (d, d * 5 - 4)).collect::<Vec<_>>();
            for limit in [0, 1, 7, usize::MAX] {
                let got = exact_grouped(&tx, q, filter, limit, &mut duplicates::Groups::default())?;
                assert_eq!(got, want[..limit.min(want.len())], "{q:?} {ext}");
            }
        }
    }
    Ok(())
}

#[test]
fn packed_utf8_validation_preserves_malformed_offsets_and_misses() -> Result<()> {
    use rusqlite::types::ValueRef;
    let mut reader = Reader::default();
    for size in [0, 14, 63, 64, 65, 127, 128, 129, 4095, 8128] {
        let base = format!("{}项目Ａ𠀚e\u{301}🙂A2", "x".repeat(size));
        let packed = zstd::bulk::compress(base.as_bytes(), 1)?;
        for q in ["项目", "a2", "未命中"] {
            let got = reader.matching(ValueRef::Blob(&packed), &mut Literal::new(q))?;
            assert_eq!(got.as_deref(), base.to_ascii_lowercase().contains(q).then_some(base.as_str()));
        }
        let mut bad = base.into_bytes();
        bad[size] = 0xff;
        let packed = zstd::bulk::compress(&bad, 1)?;
        for q in ["a2", "未命中"] {
            let err = reader.matching(ValueRef::Blob(&packed), &mut Literal::new(q)).unwrap_err();
            assert_eq!(err.downcast_ref::<std::str::Utf8Error>().unwrap().valid_up_to(), size);
        }
    }
    Ok(())
}

#[test]
fn folder_plan_reports_only_damage_on_the_original_posting_list() -> Result<()> {
    let db = short_fixture(230, 1)?;
    db.execute_batch(
        "PRAGMA query_only=OFF;
         INSERT INTO roots(path) VALUES('narrow');
         UPDATE docs SET root='narrow' WHERE id IN (2,3);
         UPDATE entries SET root='narrow' WHERE path IN (SELECT path FROM docs WHERE root='narrow');
         UPDATE c SET body=x'1A' WHERE d=2;
         PRAGMA query_only=ON;",
    )?;
    let tx = db.unchecked_transaction()?;
    let (table, expr) = postings(&tx, "方案")?;
    assert!(prefer_root_chunks(&tx, "narrow", table, &expr)?);
    assert_eq!(exact_ids(&tx, "方案", "narrow", "", 10)?, vec![(3, 3)]);
    assert!(exact_ids(&tx, "项目", "narrow", "", 10).is_err());
    Ok(())
}

#[test]
fn complete_code_beyond_first_window_keeps_all_pages_and_scope() -> Result<()> {
    let db = Connection::open_in_memory()?;
    store::init(&db)?;
    db.execute_batch("BEGIN; INSERT INTO roots(path) VALUES('a'),('b');")?;
    let mut prepared = store::Prepared::default();
    let q = "98731";
    for id in 1..=1204 {
        let root = if id == 1202 { "b" } else { "a" };
        let ext = if id == 1203 { "md" } else { "txt" };
        store::put(
            &mut prepared,
            &db,
            root,
            &format!("{root}/收文{id}.{ext}"),
            1,
            1,
            "",
            |push| {
                push("首页".into(), format!("历史编号 {q}0 ，属于第 {id} 批"))?;
                if id >= 1201 {
                    push("本次".into(), format!("当前编号 {q} ，文件标志 {id}"))?;
                }
                Ok(())
            },
        )?;
    }
    db.execute_batch(
        "INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
         SELECT root,path,name,ext,kind,mt,sz+(id=1201),'','' FROM docs; COMMIT; PRAGMA query_only=ON;"
    )?;
    let tx = db.unchecked_transaction()?;
    let scope = names::Filters {
        root: "a",
        kind: "text",
        ext: "txt",
    };
    for squash in [false, true] {
        let pool = ranked_hits(&tx, q, scope, 80, &mut duplicates::Groups::for_hits(squash))?;
        assert_eq!(pool.len(), 80);
        assert_eq!(pool[0].1 .0, 1204);
        assert!(pool[0].0.strength.whole);
        let job = Job {
            id: 7,
            query: q.to_owned(),
            start: Instant::now(),
            stop: Arc::new(AtomicBool::new(false)),
            indexed_only: true,
            idle: None,
            state: Mutex::new(Progress::default()),
        };
        persisted(
            &tx,
            q,
            scope,
            &mut Literal::new(q),
            Some(&job),
            usize::MAX,
            &mut duplicates::Groups::for_hits(squash),
        )?;
        let mut state = job.state.lock().unwrap();
        let h = &mut state.hits;
        let first = h.read(0, 36)?;
        assert_eq!(first[0]["id"], 1204);
        assert_eq!(first[0]["pos"], 1);
        assert_eq!(first[0]["loc"], "本次");
        let mut all = vec![];
        for offset in (0..h.len()).step_by(36) {
            for item in h.read(offset, 36)? {
                all.push(item["id"].as_i64().unwrap());
            }
        }
        all.sort_unstable();
        assert_eq!(all, (1..=1200).chain([1204]).collect::<Vec<_>>());
        assert_eq!(h.read(0, 36)?, first);
    }
    Ok(())
}

#[test]
fn selected_hit_is_frozen_after_first_poll() {
    let mut progress = Progress::default();
    progress.push_indexed("合同", json!({"text":"前言里提到合同","id":1}));
    progress.publish_head();
    for i in 2..=2000 {
        progress.push_indexed("合同", json!({"text":"合同：","id":i}));
    }
    progress.publish_head();
    assert_eq!(progress.hits.len(), 2000);
    assert_eq!(progress.hits.read(0, 1).unwrap()[0]["id"], 1);
}
