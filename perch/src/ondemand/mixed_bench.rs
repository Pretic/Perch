// Run cargo test --release -p perch-desktop --lib
// compare_mixed56 -- --ignored --nocapture. No personal data is used.
use super::*;

fn exercise(size: usize, iterations: usize) -> Result<()> {
    let path = std::env::temp_dir().join(format!(
        "perch-mixed-{}-{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let db = Connection::open(&path)?;
    store::init(&db)?;
    db.execute_batch("PRAGMA cache_size=-4096; BEGIN; INSERT INTO roots(path) VALUES('a'),('b');")?;
    let mut cache = store::Prepared::default();
    let qs = [
        "26年报", "AB项目", "202年", "项目AZ", "报告", "29年报", "2026年", "年9月",
    ];
    let mut oracle = vec![vec![]; qs.len()];
    let mut id = 0;
    for n in 1..=size {
        let root = if n % 4 == 0 { "b" } else { "a" };
        let file = format!("{root}/归档/项目{n}.txt");
        store::put(&mut cache, &db, root, &file, n as i64, 4567, "", |push| {
            for j in 0..8 {
                id += 1;
                let mut text = match id % 4 {
                    0 => "安全评价项目 2025年报告 年6月 工程记录 点检清单",
                    1 => "编号 2026 财务报表 CAB 终版归档 A202 录入表",
                    2 => "核对 AZ0、202、预算清单和设备编号 XA26 其他材料",
                    _ => "标段项目 年报 审核记录 年4月 资料核对 2023年",
                }
                .to_owned();
                if n % 101 == 1 && j == 7 {
                    text.push_str(" 2026年报告 CAB项目 L202年 项目AZ0 年9月");
                }
                if n % 59 == 0 && j == 6 {
                    text.push_str(" 26、年报与 AB 分隔 项目 202年初");
                }
                text.push_str(&format!(" 资料序列〔{n}〕页{j}"));
                for (i, q) in qs.iter().enumerate() {
                    if n % 37 != 0
                        && text.contains(q)
                        && oracle[i].last().map(|&(d, _)| d) != Some(n as i64)
                    {
                        oracle[i].push((n as i64, id));
                    }
                }
                push(format!("记录{j}"), text)?;
            }
            Ok(())
        })?;
    }
    db.execute_batch(
        "INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
        SELECT root,path,name,ext,kind,mt,sz+(id%37=0),'','' FROM docs;
        COMMIT; PRAGMA wal_checkpoint(TRUNCATE); PRAGMA query_only=ON;",
    )?;
    let mut times = vec![vec![]; qs.len()];
    for round in 0..=iterations {
        for offset in 0..qs.len() {
            let i = (offset + round) % qs.len();
            let q = qs[i];
            let now = Instant::now();
            let hits = exact_ids(&db, q, "", "", 80)?;
            let us = now.elapsed().as_micros();
            assert_eq!(hits, oracle[i][..oracle[i].len().min(80)], "{q}");
            if round > 0 {
                times[i].push(us);
            }
        }
    }
    for (i, q) in qs.iter().enumerate() {
        let mut t = times[i].clone();
        t.sort_unstable();
        println!(
            "mixed56 n={size} {q} hits={} median_us={} times={t:?}",
            oracle[i].len().min(80),
            t[t.len() / 2]
        );
        for root in ["a", "b"] {
            let want = oracle[i]
                .iter()
                .copied()
                .filter(|(n, _)| (*n % 4 == 0) == (root == "b"))
                .collect::<Vec<_>>();
            assert_eq!(
                exact_ids(&db, q, root, "text", usize::MAX)?,
                want,
                "{root} {q}"
            );
        }
    }
    drop(cache);
    drop(db);
    std::fs::remove_file(path)?;
    Ok(())
}

#[test]
fn mixed56_stamps_and_scopes() -> Result<()> {
    exercise(512, 1)
}

#[test]
#[ignore = "16,384 docs and 131,072 on-disk chunks, verify order against raw text"]
fn compare_mixed56() -> Result<()> {
    exercise(16384, 5)
}
