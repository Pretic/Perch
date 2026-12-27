//! Optional diagnostic bin only. No normal host, bridge, CLI request reader,
//! launcher, automatic discovery, real profile or externally supplied path.
use super::*;
use std::{
    io::Write,
    time::{SystemTime, UNIX_EPOCH},
};
mod machine;
const BUILD: u64 = 38;
const STEMS: [(&str, &str, &str); 10] = [
    ("专家评审", "zhuanjiapingshen", "zjps"),
    ("年度报告", "niandubaogao", "ndbg"),
    ("技术方案", "jishufangan", "jsfa"),
    ("试点应用", "shidianyingyong", "sdyy"),
    ("项目收尾", "xiangmushouwei", "xmsw"),
    ("抽检记录", "choujianjilu", "cjjl"),
    ("安全分析", "anquanfenxi", "aqfx"),
    ("预算审批", "yusuanshenpi", "yssp"),
    ("质量控制", "zhiliangkongzhi", "zlkz"),
    ("验收凭据", "yanshoupingju", "yspj"),
];
struct Session(Arc<App>);
impl Drop for Session {
    fn drop(&mut self) {
        self.0.shutdown();
    }
}
fn open(base: &Path) -> Result<Connection> {
    fs::create_dir(base)?;
    let db = store::create_new(&base.join("catalog.sqlite3"))?;
    store::init(&db)?;
    let config = Settings {
        launcher: false,
        auto_follow: false,
        auto_care: false,
        ntfs: false,
        skip_build: false,
        skip_system: false,
        ocr: false,
        battery: false,
        windows_recent: false,
        show_recent: false,
        squash_duplicates: false,
        ..Default::default()
    };
    store::set(&db, "settings", &config)?;
    store::set(&db, "system-filter-v1", &true)?;
    Ok(db)
}
fn scan(app: &App, mode: &str, term: &str, limit: i64) -> Result<Value> {
    app.request(json!({"op":"search","mode":mode,"q":term,"limit":limit,"persistent":true,"literalOnly":true}))
}
fn stats(mut samples: Vec<u64>) -> Value {
    samples.sort_unstable();
    if samples.is_empty() {
        return json!({"n":0});
    }
    let n = samples.len();
    json!({"n":n,"p50_us":samples[(n-1)/2],"p95_us":samples[(n*95-1)/100],"max_us":samples[n-1]})
}
fn valid(db: &Connection) -> Result<bool> {
    let result: String = db.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    Ok(result == "ok" && !db.prepare("PRAGMA foreign_key_check")?.exists([])?)
}
// Insert metadata only. The names are synthetic and the root has no worker.
fn bench(root: &Path, n: usize) -> Result<Value> {
    let base = root.join("bench");
    let dir = root.join("catalogue");
    fs::create_dir(&dir)?;
    let folder = dir.to_str().context("temp")?;
    let t = Instant::now();
    let mut db = open(&base)?;
    db.execute("INSERT INTO roots(path) VALUES(?)", [folder])?;
    for start in (0..n).step_by(25000) {
        let tx = db.transaction()?;
        {
            let mut insert=tx.prepare("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials) VALUES(?,?,?,?,?,?,?,?,?)")?;
            for i in start..(start + 25000).min(n) {
                let (title, py, abbr) = STEMS[i % 10];
                let (ext, kind) = [("docx", "word"), ("pdf", "pdf"), ("xlsx", "excel")][i % 3];
                let name = format!("{title}-A{i:06}.{ext}");
                let path = dir.join((i / 250).to_string()).join(&name);
                insert.execute(params![
                    folder,
                    path.to_str().context("temp")?,
                    name,
                    ext,
                    kind,
                    1765865000000000000i64 + i as i64,
                    10,
                    format!("{py}a{i:06}"),
                    format!("{abbr}a{i:06}")
                ])?;
            }
        }
        tx.commit()?;
        if (start + 25000) % 250000 == 0 {
            println!("    已生成 {} 条模拟文件名", (start + 25000).min(n));
        }
    }
    // App::open_at deliberately starts no worker for the synthetic catalog.
    // Complete the same projection as the normal idle maintenance before timing it.
    let seed = t.elapsed().as_millis();
    println!("    正在构建检索加速索引");
    for _ in 0..=(n / 512 + 2) {
        if !names::maintain(&mut db)? {
            break;
        }
    }
    let packed: usize = db.query_row(
        "SELECT count(*) FROM palette_v1 WHERE length(b)>0",
        [],
        |r| r.get(0),
    )?;
    ensure!(packed == n / 512 + 1, "incomplete projection");
    let build = t.elapsed().as_millis();
    println!("    正在验证常用词、拼音和精确编号");
    let integrity = valid(&db)?;
    drop(db);
    let (app, _rx) = App::open_at(base, false)?;
    let guard = Session(app);
    let app = &guard.0;
    let mut common = Vec::new();
    let mut unique = Vec::new();
    let mut wrong = 0;
    let mut mixed = 0;
    let mut sample: HashMap<String, Value> = HashMap::new();
    let mut first = 0;
    let before = machine::snapshot();
    for run in 0..10 {
        for (k, (term, expected)) in [
            ("专家", n / 10),
            ("技术 方案", n / 10),
            ("zjps", n / 10),
            ("验收 凭据", n / 10),
            ("预算", n / 10),
            ("不存在的测试条目", 0),
        ]
        .iter()
        .enumerate()
        {
            let begin = Instant::now();
            let row = scan(app, "file", term, 36)?;
            let us = begin.elapsed().as_micros() as u64;
            if run == 0 && k == 0 {
                first = us;
            } else {
                common.push(us);
            }
            let items = row["items"].as_array().context("page")?;
            if row["total"].as_u64() != Some(*expected as u64) || items.len() != 36.min(*expected) {
                wrong += 1;
            }
            let keys = Value::Array(items.iter().map(|v| v["name"].clone()).collect());
            if let Some(prev) = sample.insert(term.to_string(), keys.clone()) {
                if prev != keys {
                    mixed += 1;
                }
            }
        }
        for j in 0..32 {
            let i = (run * 32 + j) * 1543 % n;
            let q = format!("A{i:06}");
            let begin = Instant::now();
            let row = scan(app, "file", &q, 36)?;
            unique.push(begin.elapsed().as_micros() as u64);
            if row["total"] != 1
                || !row["items"][0]["name"]
                    .as_str()
                    .is_some_and(|s| s.contains(&q))
            {
                wrong += 1;
            }
        }
    }
    let after = machine::snapshot();
    Ok(
        json!({"rows":n,"packed_blocks":packed,"seed_ms":seed,"build_ms":build,"first_us":first,"common":stats(common),"id":stats(unique),
 "wrong":wrong,"order_changed":mixed,"integrity":integrity,"before":before,"after":after,"ok":wrong==0&&mixed==0&&integrity}),
    )
}
fn wait_for(app: &App, n: usize, timeout: u64) -> Result<bool> {
    let until = Instant::now() + Duration::from_secs(timeout);
    loop {
        let st = app.status()?;
        if st["files"] == n && st["indexed"] == n && st["phase"] == "就绪" {
            return Ok(true);
        }
        if Instant::now() >= until {
            return Ok(false);
        }
        thread::sleep(Duration::from_millis(120));
    }
}
fn doc(p: &Path, i: usize, v: usize) -> Result<()> {
    let mut f = fs::File::create(p)?;
    write!(
        f,
        "工单编号{i:06}。项目质量检查和现场安全。 版本 keyv{v}doc{i:06}end"
    )?;
    f.set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000 + i as u64))?;
    Ok(())
}
fn word(a: &App, i: usize, v: usize) -> Result<usize> {
    let value = scan(a, "keyword", &format!("keyv{v}doc{i:06}end"), 3)?;
    Ok(value["items"].as_array().context("items")?.len())
}
fn recovery(root: &Path, n: usize) -> Result<Value> {
    let folder = root.join("docs");
    fs::create_dir(&folder)?;
    let path = |i: usize| folder.join(format!("检索样本N{i:06}.txt"));
    let base = root.join("docs-index");
    let db = open(&base)?;
    let raw = folder.to_str().context("root")?;
    db.execute("INSERT INTO roots(path) VALUES(?)", [raw])?;
    db.execute("INSERT INTO active(root) VALUES(?)", [raw])?;
    for i in 0..n {
        doc(&path(i), i, 0)?;
    }
    drop(db);
    let t = Instant::now();
    let guard = Session(App::start_at(base.clone(), false)?);
    let app = &guard.0;
    let initial = wait_for(app, n, 120)?;
    let ms = t.elapsed().as_millis();
    if !initial {
        return Ok(json!({"ok":false,"initial":false,"files":n,"build_ms":ms}));
    }
    let updates = n / 2;
    let t = Instant::now();
    for i in 0..updates {
        doc(&path(i), i, 1)?;
    }
    doc(&path(n), n, 3)?;
    let ready = wait_for(app, n + 1, 90)?;
    let elapsed = t.elapsed().as_millis();
    let (mut found, mut stale, mut unchanged) = (0, 0, 0);
    for i in 0..n {
        if i < updates {
            found += usize::from(word(app, i, 1)? == 1);
            stale += usize::from(word(app, i, 0)? > 0);
        } else {
            unchanged += usize::from(word(app, i, 0)? == 1);
        }
    }
    let db = store::connect(&base.join("catalog.sqlite3"))?;
    db.execute_batch("BEGIN IMMEDIATE")?;
    let t = Instant::now();
    let before = machine::snapshot();
    fs::rename(path(n), folder.join("更名样本.txt"))?;
    fs::remove_file(path(n - 1))?;
    doc(&path(n + 1), n + 1, 4)?;
    // Keep a real lock long enough to exercise the busy timeout.
    let mut samples = vec![];
    for _ in 0..48 {
        let start = Instant::now();
        let _ = scan(app, "file", "N000001", 4)?;
        samples.push(start.elapsed().as_micros() as u64);
        thread::sleep(Duration::from_millis(350));
    }
    let lock_ms = t.elapsed().as_millis();
    let after = machine::snapshot();
    db.execute_batch("ROLLBACK")?;
    let t = Instant::now();
    let mut recovered = false;
    while t.elapsed() < Duration::from_secs(95) {
        if word(app, n + 1, 4)? == 1
            && word(app, n - 1, 0)? == 0
            && scan(app, "file", "更名样本", 8)?["total"] == 1
            && scan(app, "file", &format!("N{n:06}"), 8)?["total"] == 0
        {
            recovered = true;
            break;
        }
        thread::sleep(Duration::from_millis(300));
    }
    let resume = t.elapsed().as_millis();
    drop(guard);
    let integrity = valid(&db)?;
    drop(db);
    let reopened = Session(App::start_at(base, false)?);
    let restart = wait_for(&reopened.0, n + 1, 90)?
        && word(&reopened.0, n + 1, 4)? == 1
        && word(&reopened.0, 1, 1)? == 1;
    Ok(
        json!({"ok":ready&&found==updates&&stale==0&&unchanged==n-updates&&integrity&&recovered&&restart,
 "files":n,"build_ms":ms,"initial":initial,"edits":updates,"found":found,"obsolete":stale,
 "kept":unchanged,"update_ms":elapsed,"watcher_ready":ready,"lock_ms":lock_ms,"lock_start":before,"lock_end":after,
 "read_while_locked":stats(samples),"recovery":recovered,"resume_ms":resume,"integrity":integrity,"restart":restart}),
    )
}

// Deliberately reject all textual values, including errors and paths.
fn numeric(v: &Value) -> bool {
    match v {
        Value::Number(_) | Value::Bool(_) => true,
        Value::Object(map) => map.iter().all(|(k, v)| {
            k.len() <= 40
                && k.bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
                && numeric(v)
        }),
        Value::Array(a) => a.iter().all(numeric),
        _ => false,
    }
}
struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn checkpoint(out: &mut fs::File, v: &Value) -> Result<()> {
    use std::io::{Seek, SeekFrom};
    ensure!(numeric(v), "unapproved data");
    let txt = serde_json::to_vec_pretty(v)?;
    out.seek(SeekFrom::Start(0))?;
    out.write_all(&txt)?;
    out.set_len(txt.len() as u64)?;
    out.sync_all()?;
    Ok(())
}
fn task(f: impl FnOnce() -> Result<Value>) -> Value {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(Ok(v)) if numeric(&v) => v,
        Ok(Err(e)) => {
            #[cfg(not(windows))]
            eprintln!("test exception {e:#}");
            json!({"ok":false,"error":true,"os_code":e.downcast_ref::<std::io::Error>().and_then(|x|x.raw_os_error()).unwrap_or(0)})
        }
        _ => json!({"ok":false,"interrupted":true}),
    }
}
fn soak(root: &Path, report: &mut Value, out: &mut fs::File, seconds: u64) -> Result<()> {
    let base = root.join("docs-index");
    let guard = Session(App::start_at(base, false)?);
    let app = &guard.0;
    let p = root.join("docs").join("长期校验.txt");
    let start = Instant::now();
    let mut ticks = 0usize;
    let mut failures = 0;
    let mut max_us = 0u64;
    let mut samples = Vec::new();
    let mut ok_writes = 0;
    let mut expected = None;
    let mut last = Instant::now();
    while start.elapsed().as_secs() < seconds {
        let t = Instant::now();
        let row = scan(app, "file", "N000001", 4)?;
        if row["total"] != 1 {
            failures += 1;
        }
        max_us = max_us.max(t.elapsed().as_micros() as u64);
        if ticks % 15 == 0 {
            if let Some(old) = expected {
                if word(app, 500_000, old)? == 1 {
                    ok_writes += 1;
                } else {
                    failures += 1;
                }
            }
            doc(&p, 500_000, ticks)?;
            expected = Some(ticks);
        }
        if ticks == 0 || last.elapsed().as_secs() >= 60 {
            let elapsed = start.elapsed().as_secs();
            let mut sample = machine::snapshot();
            sample["seconds"] = json!(elapsed);
            samples.push(sample);
            report["soak"] = json!({"samples":samples,"lookups":ticks+1,"max_us":max_us,"failures":failures,"verified_edits":ok_writes});
            checkpoint(out, report)?;
            if samples.len() % 10 == 1 {
                println!("    已运行 {} 分钟，错误 {} 次", elapsed / 60, failures);
            }
            last = Instant::now();
        }
        ticks += 1;
        thread::sleep(Duration::from_secs(4));
    }
    if let Some(old) = expected {
        if word(app, 500_000, old)? == 1 {
            ok_writes += 1;
        } else {
            failures += 1;
        }
    }
    report["soak"] = json!({"ok":failures==0,"samples":samples,"lookups":ticks,"max_us":max_us,"failures":failures,"verified_edits":ok_writes,"seconds":start.elapsed().as_secs()});
    Ok(())
}
fn session(out: &mut fs::File, soak_sec: u64) -> Result<bool> {
    let total = Instant::now();
    let mut r = json!({"build":BUILD,"schema":1,"windows":cfg!(windows),"finished":false,"long_run_seconds":soak_sec,
   "logical_threads":thread::available_parallelism().map(|n|n.get()).unwrap_or(0)});
    checkpoint(out, &r)?;
    let mut rnd = [0u8; 12];
    getrandom::fill(&mut rnd).map_err(|_| anyhow::anyhow!("rng"))?;
    let dir = std::env::temp_dir().join(format!(
        "pct-{}",
        rnd.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ));
    ensure!(dir.is_absolute(), "temp");
    fs::create_dir(&dir)?;
    let work = Scratch(dir);
    let root = &work.0;
    ensure!(bootstrap::valid_root(root), "unavailable");
    let space = machine::space(root).unwrap_or(false);
    r["space_ok"] = json!(space);
    let mut ok = space;
    #[cfg(windows)]
    {
        println!("[1/4] 检查正常退出、超时和误关保护（仅使用模拟窗口）");
        r["exit"] = task(|| machine::close_test(root));
        ok &= r["exit"]["ok"] == true;
        checkpoint(out, &r)?;
        println!("[2/4] 检查临时目录的文件系统和 USN 能力");
        r["volume"] = task(|| ntfs::probe38::run(root));
        ok &= r["volume"]["ok"] == true;
        checkpoint(out, &r)?;
    }
    if space {
        println!("[3/4] 正在构建 100 万条合成索引并核对检索结果");
        r["search"] = task(|| bench(root, 1_000_000));
        ok &= r["search"]["ok"] == true;
        checkpoint(out, &r)?;
        println!("[4/4] 正在验证正文、批量覆盖、写入受阻和重启恢复，包含约 17 秒等待");
        r["recovery"] = task(|| recovery(root, 1024));
        ok &= r["recovery"]["ok"] == true;
        checkpoint(out, &r)?;
        if soak_sec > 0 && r["recovery"]["ok"] == true {
            println!("正在持续测试，每分钟保存进度，提前停止可保留最近的报告。");
            if soak(root, &mut r, out, soak_sec).is_err() {
                r["soak"]["ok"] = json!(false);
            }
            ok &= r["soak"]["ok"] == true;
        }
    } else {
        println!("临时磁盘空间不足或不可用，已跳过大数据测试。");
    }
    for _ in 0..6 {
        if fs::remove_dir_all(root).is_ok() || !root.exists() {
            break;
        }
        thread::sleep(Duration::from_millis(200));
    }
    r["cleanup"] = json!(!root.exists());
    ok &= !root.exists();
    r["ok"] = json!(ok);
    r["finished"] = json!(true);
    r["elapsed_ms"] = json!(total.elapsed().as_millis());
    checkpoint(out, &r)?;
    Ok(ok)
}
pub fn entry() -> i32 {
    #[cfg(windows)]
    std::panic::set_hook(Box::new(|_| {}));
    let exe = std::env::current_exe().unwrap_or_default();
    let long = std::env::args_os().nth(1).is_some_and(|s| s == "--soak")
        || exe
            .file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("Perch-8h.exe"));
    #[allow(unused_mut)]
    let mut duration = if long { 28800 } else { 0 };
    #[cfg(not(windows))]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == "--short-check")
    {
        duration = 75;
    }
    println!("Perch · 离线实机测试    v1.0.1\n仅使用临时样本，无需退出现有 Perch。请等到本窗口提示完成。");
    if long {
        println!("已选择 8 小时持续运行模式。");
    }
    let id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let name = format!("Perch-Test-{id}.json");
    let dest = exe.parent().map(|p| p.join(&name));
    let paths = [
        dest,
        std::env::current_dir().ok().map(|p| p.join(&name)),
        Some(std::env::temp_dir().join(&name)),
    ];
    let Some((path, mut output)) = paths
        .into_iter()
        .flatten()
        .find_map(|p| fs::File::create_new(&p).ok().map(|f| (p, f)))
    else {
        machine::finish("无法写入报告，请把工具移到可写的本地目录再运行。");
        return 2;
    };
    println!("报告将保存在 {}", path.display());
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        session(&mut output, duration)
    }));
    drop(output);
    let (msg, code) = match result {
        Ok(Ok(true)) => ("已完成，未发现失败项。不可用的系统功能会标为跳过。", 0),
        Ok(Ok(false)) => ("已完成，部分检查未通过，请保留报告。", 1),
        _ => ("测试中断，请保留已生成的记录。", 2),
    };
    machine::finish(&format!(
        "{msg}\n\n只需发回下面的 JSON 文件\n{}",
        path.display()
    ));
    code
}
