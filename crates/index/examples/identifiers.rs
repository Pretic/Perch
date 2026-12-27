//! Synthetic identifier benchmark. No production files are opened.
use anyhow::Result;
use perch_index::{identifier_query, index_identifier};
use rusqlite::Connection;
use std::{collections::BTreeSet, env, time::Instant};
const NEW: &str = r#"CREATE VIRTUAL TABLE tri USING fts5(grams,content='',contentless_delete=1,detail=none,tokenize="ascii tokenchars '-_+./'");"#;
const OLD:&str="CREATE VIRTUAL TABLE tri USING fts5(grams,content='',contentless_delete=1,detail=none,tokenize='trigram');";
const DOCS: usize = 2400;
const CHUNKS: usize = 24;
const TERMS: [&str; 12] = [
    "车辆安全",
    "安全评价",
    "承载力",
    "锅炉",
    "配电房",
    "办公",
    "线路改造",
    "现场查评",
    "测量记录",
    "抽检结果",
    "物资采购",
    "风险等级",
];
fn body(i: usize, k: usize) -> String {
    let mut seed = (i * 97143 + k * 6971 + 1333) as u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    let t = TERMS[next() % 12];
    let v = TERMS[next() % 12];
    let a = next() % 1100;
    let b = next() % 579;
    let c = next() % 10032;
    if k % 13 == 0 {
        return format!("{t}年度工作计划，留存项目资料并完成台账复核。");
    }
    if i % 4 == 1 {
        return format!(
            "单位{a}\t{t}\tPD-{i:05}/{k:03}\t2025-{:02}-{:02}\t{b}.{c:04}\t{v}",
            k % 12 + 1,
            k % 27 + 1
        );
    }
    let mut s = format!(
        "第{a}组{t}计划，指令号 PD-{i:05}/{k:03}。第{b}项检查中，协调{v}项目，统计总量为{c}万元。"
    );
    let n = match i % 4 {
        0 => 4,
        2 => 7,
        _ => 1,
    };
    for _ in 0..n {
        let w = [
            "本月完成作业",
            "临时查阅",
            "补充材料",
            "未调整",
            "复查确认",
            "归档转交",
            "项目经理审核",
            "增加核验点",
        ][next() % 8];
        let x = TERMS[next() % 12];
        s.push_str(&format!(
            "{w}，覆盖{x}第{}项，涉及班组{}个，记录表序号为{}。",
            next() % 11000,
            next() % 42,
            next() % 9207
        ));
    }
    s
}
fn build(rows: &[&str], new: bool) -> Result<(Connection, u128, i64)> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(if new { NEW } else { OLD })?;
    let timer = Instant::now();
    {
        let mut st = db.prepare("INSERT INTO tri(rowid,grams) VALUES(?,?)")?;
        let mut buf = String::new();
        for (i, s) in rows.iter().enumerate() {
            if i % 960 == 0 {
                db.execute_batch("BEGIN")?
            }
            if new {
                perch_index::index_compact(&mut st, (i + 1) as i64, s, &mut buf)?
            } else {
                index_identifier(&mut st, (i + 1) as i64, s)?
            }
            if i % 960 == 959 || i + 1 == rows.len() {
                db.execute_batch("COMMIT")?
            }
        }
    }
    db.execute_batch("INSERT INTO tri(tri)VALUES('optimize')")?;
    let ms = timer.elapsed().as_micros();
    let bytes = db.query_row(
        "select sum(pgsize) from dbstat where aggregate=1 and name glob 'tri_*'",
        [],
        |r| r.get(0),
    )?;
    db.execute_batch("CREATE VIRTUAL TABLE vocab USING fts5vocab(tri,'row')")?;
    Ok((db, ms, bytes))
}
fn hit(db: &Connection, expr: &str) -> Result<Vec<i64>> {
    let mut st = db.prepare_cached("select rowid from tri where tri match ? order by rowid")?;
    let hits = st
        .query_map([expr], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    Ok(hits)
}
fn audit(a: &Connection, b: &Connection, inputs: &[&str]) -> Result<()> {
    let mut qs = BTreeSet::new();
    for db in [a, b] {
        let mut vocab = db.prepare("SELECT term FROM vocab")?;
        for t in vocab.query_map([], |r| r.get::<_, String>(0))? {
            let x = identifier_query(&t?);
            if !x.is_empty() {
                qs.insert(x);
            }
        }
    }
    let singles = qs.len();
    for s in inputs.iter().step_by(13) {
        let x = identifier_query(s);
        if !x.is_empty() {
            qs.insert(x);
        }
    }
    let mut times = [vec![], vec![]];
    let mut matches = 0;
    for (i, q) in qs.iter().enumerate() {
        let mut results = [vec![], vec![]];
        for j in [i % 2, 1 - i % 2] {
            let s = Instant::now();
            results[j] = hit([a, b][j], q)?;
            times[j].push(s.elapsed().as_nanos() as u64);
        }
        assert_eq!(results[0], results[1], "{q}");
        matches += results[0].len();
    }
    println!(
        "audit singles {singles} distinct {} matchedRows {matches} p50_p95_ns {:?}",
        qs.len(),
        times.map(|mut t| {
            t.sort_unstable();
            [t[t.len() / 2], t[(t.len() * 95).div_ceil(100) - 1]]
        })
    );
    Ok(())
}
mod scale {
    use super::*;
    use std::io::Write;
    const N: usize = 1_725_720;
    fn generate(s: &str, i: usize) -> String {
        if let Some(p) = s.find("PD-") {
            let mut text = s.to_string();
            text.replace_range(p + 3..p + 8, &format!("{:05}", i / 24));
            text
        } else {
            s.to_string()
        }
    }
    fn make(input: &[&str], new: bool, paired: bool) -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(if new || paired { NEW } else { OLD })?;
        let timer = Instant::now();
        {
            let mut st = db.prepare("INSERT INTO tri(rowid,grams)VALUES(?,?)")?;
            let mut buf = String::new();
            for i in 0..N {
                let s = generate(input[i % input.len()], i);
                if i % 960 == 0 {
                    db.execute_batch("BEGIN")?
                }
                if new && paired {
                    perch_index::index_with_pairs(&mut st, (i + 1) as i64, &s, &mut buf)?
                } else if new || paired {
                    perch_index::index_compact(&mut st, (i + 1) as i64, &s, &mut buf)?
                } else {
                    index_identifier(&mut st, (i + 1) as i64, &s)?
                }
                if i % 960 == 959 || i + 1 == N {
                    db.execute_batch("COMMIT")?
                }
            }
        }
        let ingest = timer.elapsed().as_millis();
        let size = || {
            db.query_row(
                "select sum(pgsize) from dbstat where aggregate=1 and name glob 'tri_*'",
                [],
                |r| r.get::<_, i64>(0),
            )
        };
        let pre = size()?;
        db.execute_batch("INSERT INTO tri(tri) VALUES('optimize')")?;
        let total = timer.elapsed().as_millis();
        println!(
        "inner {new} rows {N} ingest_ms {ingest} with_merge_ms {total} before_B {pre} after_B {}",
        size()?
    );
        std::io::stdout().flush()?;
        db.execute_batch("INSERT INTO tri(tri) VALUES('integrity-check')")?;
        Ok(db)
    }
    pub(super) fn run(rows: &[&str]) -> Result<()> {
        let rev = env::var_os("REVERSE").is_some();
        let paired = env::args().nth(1).as_deref() == Some("scale54");
        let mut x = make(rows, rev, paired)?;
        let mut y = make(rows, !rev, paired)?;
        if rev {
            std::mem::swap(&mut x, &mut y);
        }
        for group in 0..3 {
            let mut stamps = [vec![], vec![]];
            let mut found = 0;
            let count = [240, 96, 12][group];
            for i in 0..count {
                let id = (i * 7907 + 1725) % (N / 24);
                let q = match group {
                    0 => format!("PD-{id:05}/{:03}", i % 11 + 1),
                    1 => format!("{id:05}"),
                    _ => format!("{:03}", i * 71 + 102),
                };
                let expression = identifier_query(&q);
                let mut r = [vec![], vec![]];
                for j in [i % 2, 1 - i % 2] {
                    let t = Instant::now();
                    r[j] = hit([&x, &y][j], &expression)?;
                    stamps[j].push(t.elapsed().as_micros() as usize);
                }
                assert_eq!(r[0], r[1], "{q}");
                found += r[0].len();
            }
            println!(
                "group {group} queries {count} candidates {found} p50_p95_us {:?}",
                stamps.map(|mut v| {
                    v.sort_unstable();
                    [v[(v.len() - 1) / 2], v[(v.len() * 95).div_ceil(100) - 1]]
                })
            );
        }
        if paired {
            let checks = ["pd", "d-", "-0", "2/", "/0", "01", "64", "35", "4.", "yz"];
            let mut answers = vec![Vec::new(); checks.len()];
            for i in 0..N {
                let line = generate(rows[i % rows.len()], i).to_ascii_lowercase();
                for (ids, q) in answers.iter_mut().zip(checks) {
                    if line.contains(q) {
                        ids.push((i + 1) as i64);
                    }
                }
            }
            for (expected, q) in answers.into_iter().zip(checks) {
                let found = hit(&y, &perch_index::pair_query(q).unwrap())?;
                anyhow::ensure!(found == expected, "pair {q} differs from exhaustive scan");
                println!("pair {q} exact rows {}", found.len());
            }
        }
        println!("PASS");
        Ok(())
    }
}
fn main() -> Result<()> {
    let items: Vec<_> = (0..DOCS)
        .flat_map(|i| (0..CHUNKS).map(move |j| body(i, j)))
        .collect();
    let rows = items.iter().map(String::as_str).collect::<Vec<_>>();
    assert_eq!(rows.len(), 57600);
    if matches!(env::args().nth(1).as_deref(), Some("scale" | "scale54")) {
        return scale::run(&rows);
    }
    if env::args().nth(1).as_deref() == Some("deleted") {
        let (before, _, _) = build(&rows, false)?;
        let (after, _, _) = build(&rows, true)?;
        for db in [&before, &after] {
            db.execute_batch(
                "DELETE FROM tri WHERE rowid%10=0;INSERT INTO tri(tri) VALUES('integrity-check');",
            )?;
        }
        audit(&before, &after, &rows)?;
        for i in 0..24 {
            let start = Instant::now();
            let old = after.total_changes();
            after.execute_batch("INSERT INTO tri(tri,rank) VALUES('merge',32)")?;
            let delta = after.total_changes() - old;
            println!(
                "step {i} delta {delta} elapsed_us {}",
                start.elapsed().as_micros()
            );
            if delta < 2 {
                break;
            }
        }
        after.execute_batch("INSERT INTO tri(tri) VALUES('integrity-check')")?;
        audit(&before, &after, &rows)?;
        return Ok(());
    }
    for i in 0..6 {
        let mut x = build(&rows, i % 2 == 1)?;
        let mut y = build(&rows, i % 2 == 0)?;
        if i % 2 == 1 {
            std::mem::swap(&mut x, &mut y)
        }
        println!("build_us bytes {} {} {} {}", x.1, y.1, x.2, y.2);
        if i == 0 || i == 5 {
            audit(&x.0, &y.0, &rows)?;
            for db in [&x.0, &y.0] {
                db.execute_batch("DELETE FROM tri WHERE rowid%10=0;INSERT INTO tri(tri) VALUES('integrity-check');")?;
            }
            audit(&x.0, &y.0, &rows)?;
        }
    }
    let mut extra = vec![];
    for j in 0..1200 {
        extra.push(format!("A_B-{j:04}/.X4+Z#x-.-p___Y 2026.12.{:02} §前缀--2a...Q　AB/12 0/0+... ZxX YzQ 中文𠀚。",j%28+1))
    }
    for x in [
        "中文  C++ MS-A",
        "…_",
        "a---bc ___ --+ ..1",
        "A_B-C",
        "A..+B/xxx",
        "WPS.eT",
        "a b 123  456",
        "-.X",
        "a__",
        "_Q_",
        "AB..B/1\nCDE",
        "A+B\t123",
        "ab中456",
        "跨页/ID-0123.4/YY",
    ] {
        extra.push(x.to_string())
    }
    let edge = extra.iter().map(String::as_str).collect::<Vec<_>>();
    let x = build(&edge, false)?;
    let y = build(&edge, true)?;
    audit(&x.0, &y.0, &edge)?;
    println!("PASS");
    Ok(())
}
