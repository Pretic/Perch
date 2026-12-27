//! Run cargo test -p perch-desktop --lib --release pairs56 -- --ignored --nocapture
//! to compare snapshots. The digest covers every returned document in order.
use super::*;
use sha2::{Digest, Sha256};

#[test]
#[ignore = "32,768 documents, 524,288 chunks, file-backed v26"]
fn pairs56() -> Result<()> {
    let path = std::env::temp_dir().join(format!(
        "perch-pairs56-{}-{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let db = Connection::open(&path)?;
    store::init(&db)?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA cache_size=-4096; BEGIN; INSERT INTO roots(path) VALUES('a'),('b');")?;
    let mut cache = store::Prepared::default();
    let build = Instant::now();
    let mut rare = HashSet::new();
    let alphabet = b"abcdefghijklmnopqrstuvwxyz0123456789_+-./";
    for k in 1..=32768 {
        let root = if k % 4 == 0 { "b" } else { "a" };
        let file = format!("{root}/区域/归档记录{k:05}.txt");
        // A quarter of the entries repeat another document, identical bytes.
        let key = if k % 4 == 0 { k - 1 } else { k };
        let marker = key % 631 == 2;
        store::put(&mut cache, &db, root, &file, k as i64, 4096, "", |push| {
            for i in 0..16 {
                let c = alphabet[(i * 11 + key) % alphabet.len()] as char;
                let marker = if marker && i == 15 { " ZX qZ- Z8" } else { "" };
                let text = format!("工程{key}记录{i}编号 AB{c}、2026年第20期、2203号、A2{c}、K9、2019年、AB、20、2020、个人AB0、AB1{marker}");
                push(format!("第{i}行"), text)?;
            }
            Ok(())
        })?;
        let id = db
            .prepare_cached("SELECT id FROM docs WHERE path=?")?
            .query_row([&file], |r| r.get::<_, i64>(0))?;
        if marker && id % 37 != 0 {
            rare.insert(id);
        }
        if key % 4 == 3 {
            db.prepare_cached("INSERT INTO dup_hash(d,h) VALUES(?,?)")?
                .execute(params![id, format!("{key:032}").as_bytes()])?;
        }
    }
    // Exercise stale metadata and verify that sparse end-of-file matches
    // remain exhaustive after copy expansion and live-file checks.
    db.execute_batch(
        "INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
       SELECT root,path,name,ext,kind,mt,sz+(id%37=0),'','' FROM docs;
       COMMIT; PRAGMA wal_checkpoint(TRUNCATE); PRAGMA query_only=ON;",
    )?;
    println!(
        "pairs56 build_ms={} db_bytes={}",
        build.elapsed().as_millis(),
        path.metadata()?.len()
    );
    for q in ["zx", "qz", "z8"] {
        let rows = ondemand::exact_ids(&db, q, "", "", usize::MAX)?;
        assert_eq!(rows.iter().map(|x| x.0).collect::<HashSet<_>>(), rare);
        assert!(rows.iter().all(|&(d, c)| c == d * 16));
    }
    for (name, queries) in [
        ("dense", ["20", "ab", "a2", "k9"]),
        ("rare", ["zx", "qz", "z8", "yy"]),
    ] {
        let mut times = Vec::new();
        let mut digest = Sha256::new();
        for round in 0..7 {
            for j in 0..4 {
                let q = queries[(j + round) % 4];
                let tx = db.unchecked_transaction()?;
                let start = Instant::now();
                let rows = keyword_ids(&tx, q, true, 0)?;
                if round > 0 {
                    times.push(start.elapsed().as_micros());
                }
                if name == "dense" {
                    assert_eq!(rows.len(), N);
                } else if q == "yy" {
                    assert!(rows.is_empty());
                } else {
                    assert!(!rows.is_empty() && rows.iter().all(|&(id, _)| rare.contains(&id)));
                }
                digest.update(q.as_bytes());
                for (id, _) in rows {
                    digest.update(id.to_le_bytes());
                }
            }
        }
        times.sort_unstable();
        println!(
            "pairs56 {name} n={} p50_us={} p95_us={} max_us={} sha256={:x}",
            times.len(),
            times[11],
            times[22],
            times[23],
            digest.finalize()
        );
    }
    drop(db);
    fs::remove_file(path)?;
    Ok(())
}
