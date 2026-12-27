//! Re-run the exact same module against the previous checkout. All paths and
//! queries are synthetic. Predictions are made BEFORE the intended selection.
//! Top1 here measures controlled assumptions, not end-user relevance.
use super::*;
const MIN: i64 = DAY / 1440;
const N: i64 = 48;
const CASES: [&str; 19] = [
    "same",
    "adjacent",
    "interrupted",
    "one_new",
    "return",
    "fresh_choice",
    "two_projects",
    "archive",
    "coincidence",
    "expired",
    "mixed",
    "hidden",
    "mislead",
    "repeat_one",
    "same_folder_only",
    "habit_guard",
    "habit_single",
    "real_switch",
    "expiring_gap",
];

fn prepare(case: &str, title: &str) -> Result<names::Reader> {
    let db = Connection::open_in_memory()?;
    db.execute_batch("PRAGMA foreign_keys=ON")?;
    store::init(&db)?;
    db.execute_batch("INSERT INTO roots(path) VALUES('D:');")?;
    for i in 1..=N {
        let dir = base(i, case);
        let name = format!("{title}.docx");
        let path = format!("{dir}/{name}");
        db.execute(
            "INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials)
                    VALUES(?,'D:',?,?,'docx','word',?,1,'','')",
            params![i, path, name, i],
        )?;
    }
    Ok(names::Reader::new(db))
}
fn base(i: i64, case: &str) -> String {
    let suffix = match case {
        "adjacent" => "/研究报告",
        "archive" => "/归档",
        "same_folder_only" => "/商务文件",
        _ => "",
    };
    format!("D:/客户项目/桥梁工程{i:02}{suffix}")
}
fn inject(db: &Connection, q: &str, id: i64, t: i64) -> Result<()> {
    db.execute(
        "UPDATE entries SET opens=opens+1,last_open=? WHERE id=?",
        params![t, id],
    )?;
    let tx = db.unchecked_transaction()?;
    record_at(&tx, q, id, None, t, true)?;
    tx.commit()?;
    Ok(())
}
fn search(r: &mut names::Reader, q: &str, enabled: bool, session: bool) -> Result<Vec<i64>> {
    let ranked = r.ranked_with_comparison(
        q,
        names::Filters::default(),
        N as usize,
        0,
        names::Ranking::Smart,
        false,
        session,
        session,
        |db, word| {
            if enabled {
                lookup_at(db, word, now(), true)
            } else {
                Ok(names::Preferences::default())
            }
        },
        |_, _| Ok(vec![]),
    )?;
    let rows = ranked["items"].as_array().unwrap();
    assert_eq!(ranked["total"], N);
    let mut keys: Vec<_> = rows.iter().map(|v| v["id"].as_i64().unwrap()).collect();
    let order = keys.clone();
    keys.sort_unstable();
    assert_eq!(keys, (1..=N).collect::<Vec<_>>());
    Ok(order)
}
#[test]
#[ignore = "controlled project replay, run in the current and baseline source trees"]
fn scene_replay_51() -> Result<()> {
    for case in CASES {
        let (mut n, mut top, mut five, mut changed, mut reciprocal) = (0, 0, 0, 0, 0.);
        for (k, q) in [
            "安全评价报告",
            "会议纪要",
            "成本测算",
            "培训方案",
            "供应商清单",
            "设计规范",
        ]
        .into_iter()
        .enumerate()
        {
            let mut r = prepare(case, q)?;
            for active in 1..=N {
                let prev = 1 + (active + 11 + k as i64 * 2) % N;
                let other = 1 + (active + 4) % N;
                let t = now();
                let db = r.connection();
                db.execute_batch("DELETE FROM rank_preferences; DELETE FROM entries WHERE id>48; UPDATE entries SET opens=0,last_open=0;")?;
                let habit = matches!(
                    case,
                    "return" | "fresh_choice" | "mislead" | "habit_guard" | "habit_single"
                );
                if habit {
                    for j in (4..=15).rev() {
                        inject(db, q, prev, t - j * DAY)?;
                        if (6..=8).contains(&j)
                            && case != "habit_guard"
                            && (case != "habit_single" || j == 6)
                        {
                            inject(db, q, active, t - j * DAY + MIN)?;
                        }
                    }
                    inject(
                        db,
                        q,
                        prev,
                        t - if case == "fresh_choice" {
                            19 * MIN
                        } else {
                            2 * DAY
                        },
                    )?;
                }
                let sequence = match case {
                    "interrupted" | "expiring_gap" => vec![active, active, prev, active],
                    "real_switch" => vec![prev, prev, prev, active, active],
                    "one_new" => vec![active, active, active, prev],
                    "two_projects" => vec![active, prev],
                    "mixed" => vec![active, prev, active, prev],
                    "repeat_one" => vec![active],
                    "same_folder_only" | "adjacent" => vec![active, active],
                    _ => vec![active, active, active],
                };
                for (idx, &project) in sequence.iter().enumerate() {
                    let mut dir = base(project, case);
                    if case == "adjacent" {
                        dir = dir.replace("研究报告", "统计数据");
                    }
                    if case == "coincidence" {
                        dir = format!("D:/客户项目/桥梁工程{project:02}号");
                    }
                    let name = format!("材料{idx}.xlsx");
                    let id = 100 + idx as i64;
                    db.execute(
                        "INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials)
                    VALUES(?,'D:',?,?,'xlsx','excel',1,1,'','')",
                        params![id, format!("{dir}/{name}"), name],
                    )?;
                    let time = t - (sequence.len() - idx) as i64 * MIN;
                    inject(
                        db,
                        "材料",
                        id,
                        time - if case == "expired" {
                            40 * MIN
                        } else if case == "expiring_gap" && idx == 0 {
                            14 * MIN
                        } else {
                            0
                        },
                    )?;
                    if case == "repeat_one" {
                        for j in 1..=6 {
                            inject(db, "材料", id, time + j * MIN / 10)?;
                        }
                    }
                }
                let target = match case {
                    "fresh_choice" | "mislead" | "habit_guard" | "habit_single" => prev,
                    "two_projects" | "one_new" | "mixed" => other,
                    _ => active,
                };
                let zero = search(&mut r, q, case != "hidden", false)?;
                let order = search(&mut r, q, case != "hidden", case != "hidden")?;
                let pos = 1 + order.iter().position(|id| *id == target).unwrap();
                if std::env::var_os("PERCH_COMPARE_BASELINE").is_none() {
                    match case {
                        "same" | "interrupted" | "adjacent" | "real_switch" | "return"
                        | "same_folder_only" | "fresh_choice" | "habit_guard" | "habit_single" => {
                            assert_eq!(pos, 1, "{case}")
                        }
                        "archive" | "hidden" | "one_new" | "two_projects" | "repeat_one"
                        | "mixed" | "coincidence" | "expired" | "expiring_gap" => {
                            assert_eq!(order, zero, "{case}")
                        }
                        // Same history as 'return', opposite intent. No inference
                        // can satisfy both. Keep this worst case visible.
                        "mislead" => assert!(pos <= 5),
                        _ => unreachable!(),
                    }
                }
                n += 1;
                top += usize::from(pos == 1);
                five += usize::from(pos <= 5);
                changed += usize::from(zero != order);
                reciprocal += 1. / pos as f64;
            }
        }
        eprintln!(
            "SCENE51 {case} n={n} first={top} five={five} changed={changed} mrr={:.5}",
            reciprocal / n as f64
        );
    }
    Ok(())
}

#[test]
#[ignore = "weeks of paired, sequentially learned decisions; can run on the previous version too"]
fn working_days_51() -> Result<()> {
    // Different from the controlled cases above: never clear a user's profile
    // during the run. Learn the chosen document only AFTER scoring. Keep names,
    // timestamps and the next choice independent of the model's predictions.
    const JOBS: i64 = 12;
    let topics = ["现场纪要", "培训计划", "进度简报", "会议预算"];
    for (label, match_pct) in [("often", 80), ("partial", 50), ("independent", 0)] {
        let (mut n, mut first, mut five, mut reciprocal, mut redirects, mut cold) =
            (0, 0, 0, 0., 0, 0);
        // A disjoint set of seeds checks the rule on fresh histories.
        let seeds = if std::env::var_os("PERCH_EXTRA_HISTORIES").is_some() {
            101..=130u64
        } else {
            1..=6u64
        };
        let (mut gained, mut lost, mut cold_lost) = (0, 0, 0);
        for seed in seeds {
            let mut state = seed * 1009 + 109;
            let mut pick = |max: u64| {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                ((state >> 32) % max) as i64
            };
            let db = Connection::open_in_memory()?;
            db.execute_batch("PRAGMA foreign_keys=ON")?;
            store::init(&db)?;
            db.execute_batch("INSERT INTO roots(path) VALUES('D:');")?;
            for i in 0..JOBS {
                for j in 0..8i64 {
                    let (dir, word) = if j < 4 {
                        ("研究报告", topics[j as usize].to_owned())
                    } else {
                        ("统计数据", format!("现场资料{j}"))
                    };
                    let path = format!("D:/客户项目/建设工程{i:02}/{dir}/{word}.txt");
                    db.execute(
                        "INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials)
                        VALUES(?,'D:',?,?,'txt','text',?,1,'','')",
                        params![1 + i * 8 + j, path, format!("{word}.txt"), pick(10000)],
                    )?;
                }
            }
            let mut r = names::Reader::new(db);
            let mut active = pick(JOBS as u64);
            for day in 0..120 {
                let db = r.connection();
                let step = if day % 5 == 0 { DAY * 3 } else { DAY };
                db.execute("UPDATE rank_preferences SET last_open=last_open-?", [step])?;
                db.execute(
                    "UPDATE entries SET last_open=last_open-? WHERE last_open>0",
                    [step],
                )?;
                if pick(100) < 43 {
                    active = pick(JOBS as u64);
                }
                let second = (active + 1 + pick(11)) % JOBS;
                let begin = now() - 10 * MIN;
                let tasks = match pick(5) {
                    0 => vec![active, active, second, active],
                    1 => vec![active, active, second],
                    2 => vec![active, active],
                    _ => vec![active, active, active],
                };
                for (idx, job) in tasks.into_iter().enumerate() {
                    inject(
                        db,
                        "现场资料",
                        5 + job * 8 + idx as i64,
                        begin + idx as i64 * MIN,
                    )?;
                }
                let j = pick(4);
                let q = topics[j as usize];
                let use_project = pick(100) < match_pct;
                let habit = if pick(100) < 70 {
                    (j + seed as i64) % JOBS
                } else {
                    pick(12)
                };
                let desired = 1 + j + 8 * if use_project { active } else { habit };
                let place = |reader: &mut names::Reader, session: bool| -> Result<usize> {
                    let out = reader.ranked_with_comparison(
                        q,
                        names::Filters::default(),
                        JOBS as usize,
                        0,
                        names::Ranking::Smart,
                        false,
                        session,
                        false,
                        |db, word| lookup_at(db, word, now(), true),
                        |_, _| Ok(Vec::new()),
                    )?;
                    let arr = out["items"].as_array().unwrap();
                    assert_eq!(arr.len(), JOBS as usize);
                    Ok(1 + arr.iter().position(|row| row["id"] == desired).unwrap())
                };
                let base = place(&mut r, false)?;
                let rank = place(&mut r, true)?;
                gained += usize::from(rank == 1 && base != 1);
                lost += usize::from(rank != 1 && base == 1);
                if rank != 1 && base == 1 && lookup_at(r.connection(), q, now(), true)?.is_empty() {
                    cold_lost += 1;
                }
                cold += usize::from(base == 1);
                redirects += usize::from(base != rank);
                first += usize::from(rank == 1);
                five += usize::from(rank <= 5);
                reciprocal += 1. / rank as f64;
                n += 1;
                inject(r.connection(), q, desired, now())?;
            }
        }
        eprintln!("WORK51 {label} n={n} termOnly={cold} gained={gained} lost={lost} coldLost={cold_lost} first={first} five={five} changed={redirects} mrr={:.5}",reciprocal/n as f64);
    }
    Ok(())
}
