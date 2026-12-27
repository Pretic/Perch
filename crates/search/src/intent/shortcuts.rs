//! Exercise rank-before-paging on the SQL, refinement and packed readers.
use super::*;
use crate::{Filters, LaunchHit, Query, Ranking, Reader};
use anyhow::Result;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;

fn profile(count: usize) -> Result<Reader> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE roots(path TEXT PRIMARY KEY);
        INSERT INTO roots(path) VALUES('E:/');",
    )?;
    crate::init_entries(&db)?;
    crate::schema(&db)?;
    let now = Query::parse("")?.now;
    // Older row id, older mtime and a duplicate from a different path.
    db.execute("INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials,opens,last_open)
        VALUES(1,'E:/','E:/Tools/Telegram Portable-x64.5.1/Telegram.exe','Telegram.exe','exe','other',1,1,'','',1,?1),
              (2,'E:/','E:/Backup/Telegram.exe','Telegram.exe','exe','other',2,1,'','',0,0),
              (3,'E:/','E:/Tools/Te.doc','Te.doc','doc','word',3,1,'','',0,0),
              (4,'E:/','E:/Tools/T','T','','folder',4,1,'','',0,0),
              (5,'E:/','E:/Tools/Te','Te','','folder',5,1,'','',0,0),
              (6,'E:/','E:/Tools/Tele','Tele','','folder',6,1,'','',0,0),
              (7,'E:/','E:/Tools/Terminal.exe','Terminal.exe','exe','other',7,1,'','',0,0),
              (8,'E:/','E:/Tools/zh-Hans','zh-Hans','','folder',2443449600000000000,1,'','',0,0)",
              [now - DAY/2])?;
    db.execute("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<?1)
        INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
        SELECT 'E:/','E:/bundle/' || i || '/' || n.nm,n.nm,n.ex,'other',i+30,1,'',''
        FROM (SELECT i,CASE i % 3 WHEN 0 THEN 'T.smali' WHEN 1 THEN 'te.pak' ELSE 'tel.smali' END AS nm,
               CASE i % 3 WHEN 1 THEN 'pak' ELSE 'smali' END AS ex FROM n) n", [count])?;
    Ok(Reader::new(db))
}

fn lookup(r: &mut Reader, q: &str, memory: bool, limit: usize, offset: usize) -> Result<Value> {
    r.ranked_with_context(
        q,
        Filters::default(),
        limit,
        offset,
        Ranking::Smart,
        true,
        memory,
        |_, _| Ok(Preferences::default()),
        |_, _| Ok(vec![]),
    )
}

#[test]
fn prefixes_advance_before_cutoff_and_preserve_all_pages() -> Result<()> {
    let mut r = profile(600)?;
    for packed in [false, true] {
        if packed {
            crate::compact(&mut r.db, &AtomicBool::new(false))?;
            r = Reader::new(r.db);
        }
        for q in ["t", "TE", "tel", "tele", "tel", "te", "t"] {
            let first = lookup(&mut r, q, true, 1, 0)?;
            assert_eq!(first["items"][0]["id"], 1, "{q} {packed}");
            let plain = lookup(&mut r, q, false, 1000, 0)?;
            assert_ne!(plain["items"][0]["id"], 1);
            let mut order: Vec<_> = plain["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v["id"].as_i64().unwrap())
                .collect();
            assert_eq!(first["total"], order.len());
            order.retain(|&id| id != 1);
            order.insert(0, 1);
            let mut whole = vec![];
            for start in (0..order.len()).step_by(37) {
                let page = lookup(&mut r, q, true, 37, start)?;
                whole.extend(
                    page["items"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| v["id"].as_i64().unwrap()),
                );
            }
            assert_eq!(order, whole, "{q}, packed={packed}");
        }
    }
    r.db.execute("UPDATE entries SET last_open=0, opens=0 WHERE id=1", [])?;
    assert_eq!(lookup(&mut r, "te", true, 1, 0)?["items"][0]["id"], 5);
    Ok(())
}

#[test]
fn explicit_scope_alias_target_and_comparison_are_respected() -> Result<()> {
    let mut r = profile(9)?;
    for q in [
        "\"t\"",
        "t !backup",
        "t ext:doc",
        "Te.doc",
        "te dm:50000d",
        "path:tools te",
        "e",
        "el",
        "t.smali",
    ] {
        assert_eq!(
            lookup(&mut r, q, true, 20, 0)?,
            lookup(&mut r, q, false, 20, 0)?,
            "{q}"
        );
    }
    for f in [
        Filters {
            kind: "other",
            ..Default::default()
        },
        Filters {
            ext: "doc",
            ..Default::default()
        },
        Filters {
            root: "E:/",
            ..Default::default()
        },
    ] {
        let reply = r.ranked_with_context(
            "te",
            f,
            9,
            0,
            Ranking::Smart,
            true,
            true,
            |_, _| panic!("filtered preference"),
            |_, _| panic!("filtered launcher"),
        )?;
        assert_ne!(reply["items"][0]["id"], 1);
    }
    let mode = Ranking::Smart;
    for (apps, memory) in [(false, true), (true, false)] {
        let x = r.ranked_with_context(
            "t",
            Filters::default(),
            1,
            0,
            mode,
            apps,
            memory,
            |_, _| Ok(Preferences::default()),
            |_, _| Ok(vec![]),
        )?;
        assert_eq!(x["items"][0]["id"], 4);
    }
    let votes = r.ranked_with_context(
        "te",
        Filters::default(),
        1,
        0,
        mode,
        true,
        true,
        |_, _| Ok(Preferences::from([(5, 6.)])),
        |_, _| Ok(vec![]),
    )?;
    assert_eq!(votes["items"][0]["id"], 5);
    let before = lookup(&mut r, "te", false, 25, 0)?;
    let after = r.ranked_with_comparison(
        "te",
        Filters::default(),
        25,
        0,
        mode,
        true,
        true,
        true,
        |_, _| Ok(Preferences::default()),
        |_, _| Ok(vec![]),
    )?;
    let old = before["items"]
        .as_array()
        .unwrap()
        .iter()
        .position(|i| i["id"] == 1)
        .unwrap()
        + 1;
    assert_eq!(after["items"][0]["choiceSeen"], 1);
    assert_eq!(after["items"][0]["choiceBase"], old);
    Ok(())
}

#[test]
fn launch_eligibility_rejects_stale_helpers_nonprefix_and_timestamp_skew() -> Result<()> {
    let now = Query::parse("")?.now;
    for (age, opens, ok) in [
        (-1, 10, false),
        (0, 0, false),
        (1, 1, true),
        (3, 1, false),
        (6, 2, true),
        (8, 2, false),
        (29, 5, true),
        (31, 100, false),
    ] {
        assert_eq!(recent_launch(now, now - age * DAY, opens), ok);
    }
    for q in ["t", "te", "tele", "编", "编辑"] {
        assert!(launch_prefix(q));
    }
    for q in ["", "编号1", "t2", "web-", "22", "文档名", "S.V"] {
        assert!(!launch_prefix(q));
    }
    let mut r = profile(10)?;
    let stamp = now - DAY / 2;
    for (path, name) in [
        ("E:/tmp/Telegram.exe", "Telegram.exe"),
        ("E:/Tools/TelegramSetup.exe", "TelegramSetup.exe"),
        ("E:/Tools/Telegram.pdf.exe", "Telegram.pdf.exe"),
        ("E:/Tools/BetaTelegram.exe", "BetaTelegram.exe"),
    ] {
        r.db.execute(
            "UPDATE entries SET path=?,name=?,last_open=?,opens=100 WHERE id=1",
            params![path, name, stamp],
        )?;
        assert_eq!(lookup(&mut r, "t", true, 1, 0)?["items"][0]["id"], 4);
    }
    Ok(())
}

#[test]
fn registered_apps_and_portable_copies_share_one_path_only() -> Result<()> {
    let mut r = profile(9)?;
    let now = Query::parse("")?.now;
    let candidate = |path: &str, kind: &str, score: i64, opened: bool| -> LaunchHit {
        (
            score,
            json!({"kind":kind,"id":-151,"launchId":"known","path":path,"name":"Tempo"}),
            if opened { now } else { 0 },
            if opened { 5 } else { 0 },
        )
    };
    let mut top = |row: LaunchHit| {
        r.ranked_with_context(
            "te",
            Filters::default(),
            10,
            0,
            Ranking::Smart,
            true,
            true,
            |_, _| Ok(Preferences::new()),
            |_, _| Ok(vec![row]),
        )
    };
    for (path, kind, score, opened, expected) in [
        ("app:tempo", "app", 990, true, -151),
        ("app:tempo", "app", 990, false, 1),
        ("app:tempo", "app", 860, true, 1),
        ("ms-settings:tempo", "setting", 990, true, 1),
        ("C:/Temp/Tempo.exe", "app", 990, true, 1),
        ("app:te", "app", 1280, false, -151),
    ] {
        let reply = top(candidate(path, kind, score, opened))?;
        assert_eq!(
            reply["items"][0]["id"], expected,
            "{path} {kind} {score} {opened}"
        );
    }
    let path = if cfg!(windows) {
        "E:/Tools/Tempo.exe"
    } else {
        "/Tools/Tempo.exe"
    };
    r.db.execute(
        "UPDATE entries SET path=?1,name='Tempo.exe' WHERE id=1",
        [path],
    )?;
    let before = lookup(&mut r, "te", true, 10, 0)?;
    let merged = r.ranked_with_context(
        "te",
        Filters::default(),
        10,
        0,
        Ranking::Smart,
        true,
        true,
        |_, _| Ok(Preferences::new()),
        |_, _| Ok(vec![candidate(path, "app", 990, false)]),
    )?;
    assert_eq!(merged["items"][0]["id"], -151);
    assert_eq!(merged["items"][0]["opens"], 1);
    assert_eq!(before["total"], merged["total"]);
    Ok(())
}

#[test]
fn main_home_ignores_unopened_future_mtime_and_expired_opens() -> Result<()> {
    let r = profile(2000)?;
    let home = || {
        r.recommended(20, 0, Ranking::Smart, |_| {
            Ok(vec![(400, json!({"id":-567}), 0, 0)])
        })
    };
    assert_eq!(home()?["total"], 1);
    assert_eq!(home()?["items"][0]["id"], 1);
    r.db.execute(
        "UPDATE entries SET last_open=? WHERE id=1",
        [Query::parse("")?.now - 91 * DAY],
    )?;
    assert_eq!(home()?["total"], 0);
    assert_eq!(r.recent(5, 0, Ranking::Smart, |_| Ok(vec![]))?["total"], 1);
    Ok(())
}

#[test]
#[ignore = "566,721 synthetic entries. Run the optimized search test binary with --ignored."]
fn large_prefix_replay_55() -> Result<()> {
    let mut r = profile(566_721 - 8)?;
    crate::compact(&mut r.db, &AtomicBool::new(false))?;
    let start = std::time::Instant::now();
    let mut rounds = 0;
    let mut traces = Vec::new();
    for _ in 0..8 {
        for q in ["t", "te", "tel", "tele", "tel", "te", "t"] {
            let t = std::time::Instant::now();
            let page = lookup(&mut r, q, true, 36, 0)?;
            traces.push(t.elapsed().as_micros());
            assert_eq!(page["items"][0]["id"], 1);
            let baseline = lookup(&mut r, q, false, 36, 0)?;
            assert_eq!(page["total"], baseline["total"]);
            assert_ne!(baseline["items"][0]["id"], 1);
            if q.len() == 1 {
                assert!(page["total"].as_u64().unwrap() >= 566_720);
            }
            rounds += 1;
        }
        let home = r.recommended(60, 0, Ranking::Smart, |_| Ok(vec![]))?;
        assert_eq!(home["total"], 1);
    }
    traces.sort_unstable();
    eprintln!(
        "566721 rows, {} paired searches, p50={} us p95={} us, elapsed={:?}",
        rounds,
        traces[27],
        traces[53],
        start.elapsed()
    );
    Ok(())
}
