//! Paired, file-backed synthetic catalog. Copy this module unchanged into
//! the previous release for an A/B check. Does not read any real documents.
use super::*;
#[test]
#[ignore = "66,500 docs, 14,000 duplicate groups, 21,000 extra copies"]
fn catalog54_paired() -> Result<()> {
    let path = std::env::temp_dir().join(format!(
        "perch-lab54-{}-{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let db = Connection::open(&path)?;
    store::init(&db)?;
    db.execute_batch("PRAGMA foreign_keys=ON;PRAGMA cache_size=-4096; BEGIN; INSERT INTO roots(path) VALUES('r');")?;
    let mut cache = store::Prepared::default();
    let start = Instant::now();
    let mut rare = vec![];
    for k in 0..45500 {
        let copies = if k < 7000 {
            3
        } else if k < 14000 {
            2
        } else {
            1
        };
        for c in 0..copies {
            let suffix = if copies == 1 {
                ""
            } else {
                ["副本", "终稿", "草稿"][c]
            };
            let file = format!("r/区域{:02}/项目{k:05}/安全评价报告{suffix}.txt", k % 25);
            let marker = if k % 1061 == 0 {
                [
                    "INqZside", "mZQ", "Vz", "qZ", "zz", "Yk-7", "☀XH", "xK/", "N+", "府州",
                ][k / 1061 % 10]
            } else {
                ""
            };
            store::put(
                &mut cache,
                &db,
                "r",
                &file,
                100000 + k as i64,
                4096,
                "",
                |push| {
                    for i in 0..4 {
                        let text=format!("第{k:05}份建设项目验收记录，编号T{k:05}-{i}，季度安全检查计划，年度风险评估和消防管理办法，台账岗位名册，测试用中文材料。{}","施工单位及负责人，现场勘查评估。".repeat(4));
                        push(
                            format!("段{i}"),
                            if i == 3 {
                                format!("{text}{marker}")
                            } else {
                                text
                            },
                        )?;
                    }
                    Ok(())
                },
            )?;
            let id = db
                .prepare_cached("SELECT id FROM docs WHERE path=?")?
                .query_row([&file], |r| r.get::<_, i64>(0))?;
            if copies > 1 {
                db.prepare_cached("INSERT INTO dup_hash(d,h) VALUES(?,?)")?
                    .execute(params![id, format!("{k:032}").as_bytes()])?;
            }
            if !marker.is_empty() {
                rare.push((marker.to_ascii_lowercase(), id));
            }
        }
    }
    db.execute_batch("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials) SELECT root,path,name,ext,kind,mt,sz,'','' FROM docs;COMMIT;PRAGMA wal_checkpoint(TRUNCATE);PRAGMA query_only=ON;")?;
    let ms = start.elapsed().as_millis();
    let info = duplicates::summary(&db)?;
    assert_eq!(info["groups"], 14000);
    assert_eq!(info["copies"], 21000);
    let sizes:(i64,i64,i64)=db.query_row("SELECT sum(pgsize),sum(pgsize) FILTER(WHERE name GLOB 'tri*'),sum(pgsize) FILTER(WHERE name='search_titles') FROM dbstat WHERE aggregate=1",[],|r| Ok((r.get(0)?,r.get(1)?,r.get::<_,Option<i64>>(2)?.unwrap_or_default())))?;
    println!("catalog54 docs=66500 chunks=266000 duplicates={info} build_ms={ms} bytes={sizes:?}");
    let mut canonical = 0;
    for (name, qs) in [
        (
            "pairs",
            &["qz", "zq", "vz", "zz", "yk", "xh", "xk", "n+", "yf", "w9"][..],
        ),
        (
            "cn",
            &[
                "安全", "评价", "项目", "记录", "报告", "季度", "建设", "计划", "年度", "风险",
            ][..],
        ),
        (
            "rare",
            &[
                "府州",
                "原文",
                "归档",
                "申请",
                "防灾",
                "复核",
                "召回",
                "管理局",
                "支出",
                "采购",
            ][..],
        ),
        (
            "control",
            &[
                "T24590", "T10990", "T44100", "T06990", "T45623", "T37982", "T04125", "T00555",
                "T34001", "T31121",
            ][..],
        ),
    ] {
        let mut us = vec![];
        let mut counts = 0;
        let mut digest = 0u64;
        for round in 0..3 {
            for &q in qs {
                let tx = db.unchecked_transaction()?;
                let start = Instant::now();
                let result = keyword_ids(&tx, q, true, 0)?;
                us.push(start.elapsed().as_micros());
                counts += result.len();
                if name == "pairs" || q == "府州" {
                    let want = rare
                        .iter()
                        .filter(|(m, _)| m.contains(q))
                        .map(|(_, id)| *id)
                        .collect::<HashSet<_>>();
                    let mut seen = HashSet::new();
                    for &(id, _) in &result {
                        assert!(want.contains(&id), "{q} {id}");
                        let file: String =
                            tx.query_row("SELECT path FROM docs WHERE id=?", [id], |r| r.get(0))?;
                        assert!(seen.insert(file.split('/').nth(2).unwrap().to_string()));
                        if round == 0 && file.contains("终稿") {
                            canonical += 1;
                        }
                    }
                    let mut expected = HashSet::new();
                    for id in want {
                        let file: String =
                            tx.query_row("SELECT path FROM docs WHERE id=?", [id], |r| r.get(0))?;
                        expected.insert(file.split('/').nth(2).unwrap().to_string());
                    }
                    assert_eq!(expected, seen, "{q}");
                }
                if name == "cn" {
                    assert_eq!(result.len(), 80);
                }
                if name == "control" {
                    assert_eq!(result.len(), 1);
                }
                for (id, _) in result {
                    let file: String =
                        tx.query_row("SELECT path FROM docs WHERE id=?", [id], |r| r.get(0))?;
                    for b in file.split('/').nth(2).unwrap().bytes() {
                        digest = digest.wrapping_mul(31).wrapping_add(b as u64);
                    }
                }
            }
        }
        us.sort_unstable();
        println!("catalog54 {name} n={} hits={counts} groups={digest:x} median_us={} p95_us={} max_us={}",us.len(),us[14],us[28],us[29]);
    }
    println!("catalog54 final_copy={canonical}");
    if std::env::var_os("PERCH_BASELINE").is_none() {
        assert_eq!(canonical, 14);
    }
    drop(db);
    std::fs::remove_file(path)?;
    Ok(())
}
