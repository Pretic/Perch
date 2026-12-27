//! cargo run --locked --release -p namescheck --bin stress -- NEW_FILE 524288 5
//! Reuse the fixture for a second build by specifying 0 instead of the row count.
//! No documents, original paths or models are read. Never pass a personal database.
use anyhow::{ensure, Result};
use perch_search::{self as names, Filters, Ranking, Reader};
use rusqlite::{params, Connection, OpenFlags};
use std::{path::Path, time::Instant};
const TAG: i64 = 0x53545253;
fn seed(p: &Path, n: i64) -> Result<()> {
    let t = Instant::now();
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(p)?;
    let mut c = Connection::open(p)?;
    c.pragma_update(None, "application_id", TAG)?;
    c.execute_batch(
        "CREATE TABLE roots(path TEXT PRIMARY KEY); INSERT INTO roots VALUES ('D:'),('E:')",
    )?;
    names::init_entries(&c)?;
    names::schema(&c)?;
    let tx = c.transaction()?;
    let mut st=tx.prepare("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials,opens,last_open) VALUES (?,?,?,?,?,?,?,'~','',?,?)")?;
    let words = [
        "安全检查",
        "年度计划",
        "管理工作",
        "项目报告",
        "施工方案",
        "电梯查评",
        "升降设备",
        "项目会议",
        "验收报告",
        "会议纪要",
        "客户交流",
        "现场视频",
        "操作演示",
        "电力行业",
        "版本归档",
        "作业日报",
    ];
    let kinds = [
        ("word", "docx"),
        ("text", "txt"),
        ("excel", "xlsx"),
        ("other", "mp3"),
        ("other", "mp4"),
        ("pdf", "pdf"),
        ("other", "jpg"),
        ("ppt", "pptx"),
    ];
    for i in 0..n {
        let root = if i < n / 2 { "E:" } else { "D:" };
        let (mut kind, mut ext) = kinds[((i / 7 + i / 512) % 8) as usize];
        let base = if (i / 512) % 2 == 0 {
            format!("{}-{:07}", words[i as usize % 16], i)
        } else {
            format!(
                "{}-{}-{:06x}",
                words[i as usize % 16],
                words[(i / 16) as usize % 16],
                i * 71 % 0x1000000
            )
        };
        let name = if i == 87 {
            kind = "other";
            ext = "exe";
            "Telegram.exe".to_string()
        } else if i == 234 {
            kind = "word";
            ext = "docx";
            "Telegram.docx".to_string()
        } else {
            format!("{base}.{ext}")
        };
        let path = format!(r"{}\办公资料\{}组\{}", root, i / 48, name);
        let used = i % 997 == 0;
        let stamp = 1_790_000_000_000_000_000i64 + (i * 17 % 900000) * 1_000_000_000;
        st.execute(params![
            root,
            path,
            name,
            ext,
            kind,
            stamp,
            1024 + i,
            if used { 1 + i % 20 } else { 0 },
            if used { stamp } else { 0 }
        ])?;
    }
    drop(st);
    tx.commit()?;
    let written = t.elapsed().as_secs_f64();
    while names::maintain(&mut c)? {}
    println!(
        "seed {n} {:.3} s, pack {:.3} s",
        written,
        t.elapsed().as_secs_f64() - written
    );
    Ok(())
}
fn main() -> Result<()> {
    let a: Vec<_> = std::env::args().collect();
    ensure!(
        a.len() == 4,
        "Specify database, count (0 to reuse), and repeats"
    );
    let p = Path::new(&a[1]);
    let n: i64 = a[2].parse()?;
    let reps: usize = a[3].parse()?;
    if n > 0 {
        seed(p, n)?;
    }
    let c = Connection::open_with_flags(p, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    ensure!(
        c.query_row("PRAGMA application_id", [], |r| r.get::<_, i64>(0))? == TAG,
        "Wrong test database"
    );
    let mut reader = Reader::new(c);
    for (q, ext) in [
        ("管理", ""),
        ("报告", ""),
        ("telegram", ""),
        ("tel", ""),
        ("电", ""),
        ("sgfa", ""),
        ("bg", ""),
        ("0001", ""),
        ("项目 报告", ""),
        ("不存在", ""),
        ("会议", "mp3"),
        ("", "mp4"),
        ("*.mp4", ""),
        ("ext:mp3,mp4", ""),
        ("报告 ext:pdf", ""),
        ("管理 !草稿", ""),
        ("path:办公资料", ""),
    ] {
        let mut times = vec![];
        let mut fingerprint = None;
        for _ in 0..reps {
            let t = Instant::now();
            let r = reader.ranked(
                q,
                Filters {
                    root: "",
                    kind: "",
                    ext,
                },
                36,
                0,
                Ranking::Smart,
                |_, _| Ok(vec![]),
            )?;
            times.push(t.elapsed().as_secs_f64() * 1000.);
            let ids: Vec<_> = r["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x["id"].as_i64().unwrap())
                .collect();
            let pair = (r["total"].as_u64().unwrap(), ids);
            if let Some(ref prev) = fingerprint {
                assert_eq!(prev, &pair)
            } else {
                fingerprint = Some(pair)
            }
        }
        if let Some((count, ids)) = fingerprint {
            times.sort_by(f64::total_cmp);
            println!(
                "{}\t{}\t{}\t{:.3}\t{:.3}\t{:?}",
                q,
                ext,
                count,
                times[reps / 2],
                times[(reps * 95).div_ceil(100) - 1],
                ids
            );
        }
    }
    Ok(())
}
