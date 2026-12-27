use super::*;

// All tests use a synthetic catalog, no run touches a real user's profile.
// Only this test group uses the process-wide session slot.
static SINGLE: Mutex<()> = Mutex::new(());
struct Directory(PathBuf);
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn temp() -> Result<Directory> {
    let p = std::env::temp_dir().join(format!("pc-check-{:016x}", getrandom::u64().unwrap()));
    fs::create_dir(&p)?;
    Ok(Directory(p))
}
struct Fixture {
    db: Connection,
    root: PathBuf,
    sub: PathBuf,
    catalog: PathBuf,
    _dir: Directory,
}
impl Fixture {
    fn create() -> Result<Self> {
        let tmp = temp()?;
        let root = tmp.0.join("本机私有样本");
        let sub = root.join("同名_%");
        fs::create_dir_all(&sub)?;
        let index = tmp.0.join("index");
        fs::create_dir(&index)?;
        let catalog = index.join("catalog.sqlite3");
        let db = store::create_new(&catalog)?;
        store::init(&db)?;
        // On Windows the synthetic temporary folder can be under AppData.
        store::set(&db, "settings", &Self::settings())?;
        db.execute("INSERT INTO roots(path) VALUES(?1)", [root.to_str()])?;
        db.execute("INSERT INTO active(root) VALUES(?1)", [root.to_str()])?;
        Ok(Self {
            db,
            root,
            sub,
            catalog,
            _dir: tmp,
        })
    }
    fn insert(&self, p: &Path, parts: &[&str]) -> Result<()> {
        let key = p.to_str().unwrap();
        let root = self.root.to_str().unwrap();
        let (mt, sz) = scanner::local_stat(p)?;
        self.record(root, key, mt, sz, parts)
    }
    fn record(&self, root: &str, key: &str, mt: i64, sz: i64, parts: &[&str]) -> Result<()> {
        let parts = parts
            .iter()
            .map(|s| ("第1页".into(), s.to_string()))
            .collect::<Vec<_>>();
        store::insert(&self.db, root, key, mt, sz, &parts, "")?;
        self.db.execute(
            "INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
                         VALUES(?,?,'只在本地出现.txt','txt','text',?,?,'','')",
            params![root, key, mt, sz],
        )?;
        Ok(())
    }
    fn add(&self, p: &Path, parts: &[&str]) -> Result<()> {
        fs::create_dir_all(p.parent().unwrap())?;
        fs::write(p, "测试文件，索引内容与此不同。")?;
        self.insert(p, parts)
    }
    fn settings() -> Settings {
        Settings {
            skip_system: false,
            ..Default::default()
        }
    }
    fn rules(&self) -> scanner::Rules {
        scanner::Rules::build(Self::settings(), &self.catalog, false)
    }
    fn app(&self) -> Result<Arc<App>> {
        Ok(App::open_at(self.catalog.parent().unwrap().to_owned(), false)?.0)
    }
}
fn wire_keys(v: &Value) {
    let mut got = v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    got.sort_unstable();
    let mut expected = vec![
        "schema",
        "docs",
        "chunks",
        "queries",
        "top1",
        "top5",
        "p50Us",
        "p95Us",
        "buildMs",
        "elapsedMs",
    ];
    expected.sort_unstable();
    assert_eq!(got, expected);
    assert!(v.as_object().unwrap().values().all(Value::is_u64));
    assert!(!v.to_string().contains("私有样本"));
    assert!(!v.to_string().contains("只在本地出现"));
}

#[test]
fn scope_readonly_and_wire_numeric_only() -> Result<()> {
    let _serial = SINGLE.lock().unwrap_or_else(|e| e.into_inner());
    let f = Fixture::create()?;
    f.add(
        &f.sub.join("子目录/有效.txt"),
        &["这是只在本地出现的甲项目拟定计划。"],
    )?;
    f.add(
        &f.root.join("同名_%外部/外部.txt"),
        &["部分目录前缀相同但未授权。"],
    )?;
    f.add(
        &f.root.join("同名xy/外部.txt"),
        &["不能对选定路径直接使用通配符。"],
    )?;
    f.add(&f.sub.join("云.txt"), &["云端占位资料不应被访问。"])?;
    f.db.execute("INSERT INTO cloud_names(e) VALUES(last_insert_rowid())", [])?;
    // Bare synthetic catalog flags are not authoritative for the real filesystem.
    fs::remove_file(f.sub.join("云.txt"))?;
    f.add(
        &f.sub.join(".排除/档案.txt"),
        &["隐藏子目录的资料不能参与测试。"],
    )?;
    f.add(&f.sub.join("变更.txt"), &["该索引已滞后于原文件。"])?;
    fs::write(f.sub.join("变更.txt"), b"more")?;
    f.add(&f.sub.join("损坏.txt"), &["正文尚未完成提取。"])?;
    f.db.execute(
        "UPDATE docs SET err='bad' WHERE path=?1",
        [f.sub.join("损坏.txt").to_str()],
    )?;
    fs::write(f.sub.join("损坏.txt"),[0u8; 10])?;
    let escaped = f.sub.join("../other/不可见.txt");
    f.add(&escaped, &["非法相对路径必须排除。"])?;
    let app = f.app()?;
    let check = reader(&f.catalog)?;
    assert!(check.execute("DELETE FROM entries", []).is_err());
    let version = || {
        f.db.pragma_query_value(None, "data_version", |row| row.get::<_, i64>(0))
    };
    let before = version()?;
    for _ in 0..3 {
        let result = run(&app, &f.sub)?;
        wire_keys(&result);
        crate::check_report::sanitized(&result, &Value::Null, &Value::Null, 16)?;
        for k in ["docs", "chunks", "queries", "top1", "top5"] {
            assert_eq!(result[k], 1, "{k}")
        }
        assert_eq!(progress()["running"], false);
    }
    assert_eq!(before, version()?);
    let err = run(&app, &f.sub.join("不存在的敏感目录")).unwrap_err();
    assert!(!format!("{err:#}").contains("敏感目录"));
    f.db.execute("DELETE FROM active", [])?;
    assert_eq!(run(&app, &f.sub)?["docs"], 1);
    app.shutdown();
    Ok(())
}

#[cfg(unix)]
#[test]
fn symlink_and_symlink_ancestor_are_rejected() -> Result<()> {
    use std::os::unix::fs::symlink;
    let f = Fixture::create()?;
    let outside = f.root.join("other.txt");
    fs::write(&outside, "外部的资料")?;
    let (mt, sz) = stat(&outside)?;
    symlink(&outside, f.sub.join("link.txt"))?;
    symlink(&f.root, f.sub.join("link-dir"))?;
    for leaf in ["link.txt", "link-dir/other.txt"] {
        f.record(
            f.root.to_str().unwrap(),
            f.sub.join(leaf).to_str().unwrap(),
            mt,
            sz,
            &["未授权的个人资料。"],
        )?;
    }
    let app = f.app()?;
    let err = execute(&app, &f.sub, &Arc::default()).unwrap_err();
    assert!(err.to_string().contains("没有找到可用文档"));
    assert!(execute(&app, &f.sub.join("link-dir"), &Arc::default()).is_err());
    app.shutdown();
    Ok(())
}

#[test]
fn exclusive_and_cancel_safe() -> Result<()> {
    let _serial = SINGLE.lock().unwrap_or_else(|e| e.into_inner());
    for _ in 0..1000 {
        let g = Guard::reserve()?;
        assert!(Guard::reserve().is_err());
        assert_eq!(progress()["running"], true);
        cancel();
        assert_eq!(g.finish(Ok(json!({}))).unwrap_err().to_string(), STOPPED);
        assert_eq!(progress()["running"], false);
        drop(Guard::reserve()?);
    }
    Ok(())
}

#[test]
fn a_running_query_stops_on_cancel_scope_change_or_timeout() -> Result<()> {
    let f = Fixture::create()?;
    let app = f.app()?;
    let query = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<100000)
                 SELECT MAX(i) FROM n";
    for db in [reader(&f.catalog)?, sandbox()?] {
        let session = Arc::new(Session::default());
        let epoch = app.scope_epoch.load(SeqCst);
        let count = || db.query_row(query, [], |r| r.get::<_, i64>(0));
        let interrupted = || {
            assert_eq!(
                count().unwrap_err().sqlite_error_code(),
                Some(rusqlite::ErrorCode::OperationInterrupted)
            );
        };
        interrupt(&db, &app, &session, Instant::now(), epoch);
        assert_eq!(count()?, 100000);
        session.cancel.store(true, SeqCst);
        interrupted();
        session.cancel.store(false, SeqCst);
        app.scope_epoch.fetch_add(1, SeqCst);
        interrupted();
        let epoch = app.scope_epoch.load(SeqCst);
        interrupt(&db, &app, &session, Instant::now() - LIMIT, epoch);
        interrupted();
        interrupt(&db, &app, &session, Instant::now(), epoch);
        assert_eq!(count()?, 100000);
    }
    app.shutdown();
    Ok(())
}

#[test]
fn bounded_real_index_stress() -> Result<()> {
    let f = Fixture::create()?;
    let tx = f.db.unchecked_transaction()?;
    for i in 0..1024 {
        let sample = format!("北区测试器件编号X{i:05}案卷的验收资料。");
        f.add(
            &f.sub.join(format!("record-{i:05}.txt")),
            &[
                "汇总资料目录",
                "不作为抽样对象的第二段",
                &sample,
                "不作为抽样对象的第四段",
                "资料已归档",
            ],
        )?;
    }
    tx.commit()?;
    let app = f.app()?;
    let r = execute(&app, &f.sub, &Arc::default())?;
    wire_keys(&r);
    crate::check_report::sanitized(&r, &Value::Null, &Value::Null, 16)?;
    assert_eq!(r["docs"], 96);
    assert_eq!(r["chunks"], 288);
    assert_eq!(r["queries"], 96);
    assert_eq!(r["top1"], 96);
    assert_eq!(r["top5"], 96);
    assert!(r["p95Us"].as_u64() >= r["p50Us"].as_u64());
    let app_session = Arc::new(Session::default());
    app_session.cancel.store(true, SeqCst);
    assert_eq!(
        execute(&app, &f.sub, &app_session)
            .unwrap_err()
            .to_string(),
        STOPPED
    );
    app.shutdown();
    Ok(())
}

#[test]
fn visit_cancel_commit_and_no_destination() -> Result<()> {
    use crate::check_report::{self as report, Visit};
    let _serial = SINGLE.lock().unwrap_or_else(|e| e.into_inner());
    let f = Fixture::create()?;
    let profile = f._dir.0.clone();
    let path = profile.join("QA-Reports");
    let trap = "内部会议预算合成测试标记";
    f.add(&f.sub.join("工程财务私有文件.txt"), &[trap])?;
    let app = f.app()?;
    for _ in 0..100 {
        let ticket = Visit::new(f.sub.clone())?;
        assert!(Visit::new(f.sub.clone()).is_err());
        assert!(report::cancel());
        assert!(ticket.run_in_profile(&app, Ok(profile.clone())).is_err());
        assert!(!path.exists());
    }
    let volatile = Visit::new(f.sub.clone())?
        .run_in_profile(&app, Err(anyhow::anyhow!("simulated blocked profile")))?;
    assert_eq!(volatile["file"], Value::Null);
    assert_eq!(volatile["report"]["metrics"]["top1"],1);
    assert!(!path.exists());
    for _ in 0..4 {
        let result = Visit::new(f.sub.clone())?.run_in_profile(&app, Ok(profile.clone()))?;
        let written = fs::read_to_string(path.join(result["file"].as_str().unwrap()))?;
        let wire = serde_json::from_str::<Value>(&written)?;
        assert_eq!(wire, result["report"]);
        assert_eq!(report::progress()["latest"],result);
        assert!(!report::cancel());
        for s in [trap,"工程财务私有文件","本机私有样本","同名_","simulated"] {
            assert!(!written.contains(s) && !result.to_string().contains(s));
        }
    }
    assert_eq!(fs::read_dir(&path)?.count(),4);
    app.shutdown();
    Ok(())
}

#[test]
fn mixed_parent_without_an_index() -> Result<()> {
    let _serial = SINGLE.lock().unwrap_or_else(|e|e.into_inner());
    let f = Fixture::create()?;
    f.db.execute_batch("DELETE FROM active; DELETE FROM roots;")?;
    let app = f.app()?;
    let empty=execute(&app,&f.sub,&Arc::default()).unwrap_err();
    assert!(empty.to_string().contains("已检查 1 个文件夹"));
    let child = f.sub.join("项目/财务/会议纪要/附录/汇总");
    fs::create_dir_all(&child)?;
    let target = child.join("真实目录合成用例.TXT");
    let body = "东区现场复核设备合计为4532台。";
    fs::write(&target, body)?;
    for item in ["~$锁.txt","图片.jpg","坏文件.docx","安装.exe","短.txt","空文件.txt"] {
        fs::write(f.sub.join(item), if item=="短.txt" { "短" } else if item=="空文件.txt" { "" } else { body })?;
    }
    let outside=f.root.join("外部文档.txt");
    fs::write(&outside,body)?;
    for dir in ["node_modules",".secret","target"] {
        fs::create_dir(f.sub.join(dir))?;
        fs::write(f.sub.join(dir).join("保密文件.txt"),body)?;
    }
    let large = fs::File::create(f.sub.join("太大.txt"))?;
    large.set_len((folder::RAW_LIMIT+1) as u64)?;
    drop(large);
    #[cfg(unix)] {
        std::os::unix::fs::symlink(&outside,child.join("外部链接.txt"))?;
        std::os::unix::fs::symlink(&f.root,child.join("循环"))?;
    }
    let before:i64=f.db.pragma_query_value(None, "data_version", |r|r.get(0))?;
    for _ in 0..2 {
        let result=crate::check_report::Visit::new(f.sub.clone())?
            .run_in_profile(&app,Ok(f._dir.0.clone()))?;
        let m=&result["report"]["metrics"];
        assert_eq!(m["docs"],1);
        assert_eq!(m["top1"],1);
        assert_eq!(m["schema"],3);
        let report=fs::read_to_string(f._dir.0.join("QA-Reports").join(result["file"].as_str().unwrap()))?;
        assert_eq!(serde_json::from_str::<Value>(&report)?,result["report"]);
        for x in ["4532台","汇总","真实目录","项目","文件","东区","同名_"] {
            assert!(!report.contains(x));
        }
    }
    assert_eq!(before,f.db.pragma_query_value(None,"data_version", |r|r.get::<_,i64>(0))?);
    assert_eq!(fs::read_to_string(&target)?,body);
    assert_eq!(f.db.query_row("SELECT COUNT(*) FROM docs",[],|r|r.get::<_,i64>(0))?,0);
    fs::remove_file(target)?;
    let err=execute(&app,&f.sub,&Arc::default()).unwrap_err();
    assert!(err.to_string().contains("没有可回查的文字"));
    app.shutdown();
    Ok(())
}

#[test]
fn unindexed_ten_thousand_mixed_files() -> Result<()> {
    let f=Fixture::create()?;
    f.db.execute_batch("DELETE FROM active; DELETE FROM roots;")?;
    let app=f.app()?;
    for i in 0..160 {
        let dir=f.sub.join(format!("卷{:02}/材料{i}/附件",i%12));
        fs::create_dir_all(&dir)?;
        for n in 0..64 {
            let ext=match n { 0..=3=>"txt",4..=7=>"md",8..=15=>"mp4",16..=31=>"png",32..=47=>"zip",_=>"bin" };
            fs::write(dir.join(format!("模拟{n}.{ext}")),format!("卷宗编号X{i:03}第{n:02}批的项目验收资料。"))?;
        }
    }
    let mut seen=HashSet::new();
    for n in 0..3 {
        let session=Arc::<Session>::default();
        let started=Instant::now();
        let stats=execute(&app,&f.sub,&session)?;
        eprintln!("mixed round {n} wall {:?} folders {} candidates {} stats {stats}",
            started.elapsed(),session.folders.load(SeqCst),session.found.load(SeqCst));
        assert_eq!(session.found.load(SeqCst),1280);
        assert_eq!(session.folders.load(SeqCst),333);
        assert_eq!(stats["queries"],96);
        assert_eq!(stats["docs"],96);
        assert_eq!(stats["top1"],96);
        let paths=folder::sample(&f.sub,&f.rules(),&Session::default(),&||false)?;
        assert_eq!(paths.len(),CANDIDATES);
        if n==0 { seen.extend(paths.iter().cloned()); }
        assert!(paths.iter().all(|p|seen.contains(p)));
        assert!(paths.iter().take(96).map(|p|p.parent()).collect::<HashSet<_>>().len()>40);
    }
    let count=std::cell::Cell::new(0);
    assert!(folder::sample(&f.sub,&f.rules(),&Session::default(),&|| {
        count.set(count.get()+1); count.get()>200
    }).is_err());
    assert_eq!(count.get(),201);
    app.shutdown();
    Ok(())
}

#[test]
fn mixed_office_report_for_ui() -> Result<()> {
    let _serial = SINGLE.lock().unwrap_or_else(|e|e.into_inner());
    let f = Fixture::create()?;
    f.db.execute_batch("DELETE FROM active; DELETE FROM roots;")?;
    let app = f.app()?;
    let dir = f.sub.join("季度办公/第 二 层/材料");
    fs::create_dir_all(&dir)?;
    fn archive(path: PathBuf, items: &[(&str,&str)]) -> Result<()> {
        use std::io::Write;
        let mut z=zip::ZipWriter::new(fs::File::create(&path)?);
        for (name,content) in items {
            z.start_file(*name,zip::write::SimpleFileOptions::default())?;
            z.write_all(content.as_bytes())?;
        }
        drop(z.finish()?);
        assert!(!direct::parts(&path,&||false)?.is_empty(),"{path:?}");
        Ok(())
    }
    archive(dir.join("会议.docx"),&[
        ("word/document.xml","<document><body><p><r><t>会议记录签发及整改跟踪流程</t></r></p></body></document>")
    ])?;
    archive(dir.join("明细.xlsx"),&[
        ("xl/workbook.xml","<workbook/>"),
        ("xl/sharedStrings.xml","<sst><si><t>财务核对预算拨付详细清单</t></si></sst>"),
        ("xl/worksheets/sheet1.xml","<worksheet><sheetData><row r='1'><c r='A1' t='s'><v>0</v></c></row></sheetData></worksheet>")
    ])?;
    archive(dir.join("宣讲.pptx"), &[
        ("ppt/presentation.xml","<presentation/>"),
        ("ppt/slides/slide1.xml","<sld><p><r><t>企业内部培训与管理工作安排</t></r></p></sld>")
    ])?;
    archive(dir.join("发票.ofd"), &[
        ("OFD.xml","<OFD><DocBody><DocRoot>Doc/Document.xml</DocRoot></DocBody></OFD>"),
        ("Doc/Document.xml","<Document><Pages><Page ID='2' BaseLoc='P2.xml'/></Pages></Document>"),
        ("Doc/P2.xml","<Page><Content><Layer><TextObject Boundary='1 1 120 6'><TextCode>电子发票购买方信息核验</TextCode></TextObject></Layer></Content></Page>"),
    ])?;
    fs::write(f.sub.join("随手记.md"), "查阅当月个人记录及名录")?;
    fs::write(dir.join("普通文本.txt"), "设备维护保养及复核项目")?;
    fs::write(dir.join("跳过.mp3"), "其他文件没有参与正文回查")?;
    {
        let result=crate::check_report::Visit::new(f.sub.clone())?
            .run_in_profile(&app,Ok(f._dir.0.clone()))?;
        let m=&result["report"]["metrics"];
        assert_eq!(m["docs"],6);
        assert_eq!(m["queries"],6);
        assert_eq!(m["top1"],6);
        let bytes=fs::read_to_string(f._dir.0.join("QA-Reports").join(result["file"].as_str().unwrap()))?;
        assert_eq!(serde_json::from_str::<Value>(&bytes)?,result["report"]);
        if std::env::var_os("PERCH_SYNTHETIC_UI").is_some() {
            eprintln!("FIXTURE46 {}",json!({"result":result,"written":bytes}));
        }
    }
    app.shutdown();
    Ok(())
}

mod campaign_tests;
