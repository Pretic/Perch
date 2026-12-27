use super::*;
#[test]
fn changes_reuse_only_valid_vectors() -> Result<()> {
    let mut db = Connection::open_in_memory()?;
    store::init(&db)?;
    db.execute("INSERT INTO roots(path,sem) VALUES('docs',1)", [])?;
    let mut v = vec![
        ("甲".into(), "专家工作组名单".into()),
        ("乙".into(), "技术响应文件".into()),
    ];
    store::insert(&db, "docs", "docs/sample.txt", 1, 101, &v, "")?;
    let batch = store::next_batch(&mut db)?;
    let m = Model::default();
    store::write_batch(&mut db, &batch, vec![vec![0.1; 1024]; 2], &m)?;
    v[1].1 = "新的安全检查计划".into();
    store::insert(&db, "docs", "docs/sample.txt", 2, 102, &v, "")?;
    let changed = store::next_batch(&mut db)?;
    assert_eq!(changed.len(), 1);
    assert!(changed[0].2.contains("检查计划"));
    let nv = || -> rusqlite::Result<i64> { db.query_row("SELECT nv FROM roots", [], |r| r.get(0)) };
    assert_eq!(nv()?, 1);
    store::semantic(&mut db, "docs", 2)?;
    store::write_batch(&mut db, &changed, vec![vec![0.1; 1024]], &m)?;
    let fresh = store::next_batch(&mut db)?;
    assert_eq!(fresh.len(), 1);
    assert_eq!(fresh[0].1, 2);
    assert!(fresh[0].2.contains("sample"));
    store::write_batch(&mut db, &fresh, vec![vec![0.1; 1024]], &m)?;
    assert_eq!(
        db.query_row("SELECT nv FROM roots", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM ft WHERE ft MATCH '技术'", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    Ok(())
}
#[test]
fn same_chunk_only_one_inference() -> Result<()> {
    let mut db = Connection::open_in_memory()?;
    store::init(&db)?;
    db.execute("INSERT INTO roots(path,sem) VALUES('docs',1)", [])?;
    let v = vec![("甲".into(), "完全相同的文字".into()); 6];
    for i in 0..2 {
        store::insert(&db, "docs", &format!("docs/{i}.txt"), 1, 1, &v, "")?;
    }
    let batch = store::next_batch(&mut db)?;
    assert_eq!(batch.len(), 1);
    store::write_batch(&mut db, &batch, vec![vec![0.1; 1024]], &Model::default())?;
    assert_eq!(
        db.query_row("SELECT nv FROM roots", [], |r| r.get::<_, i64>(0))?,
        12
    );
    assert!(store::next_batch(&mut db)?.is_empty());
    db.execute("DELETE FROM docs WHERE path='docs/0.txt'", [])?;
    assert_eq!(
        db.query_row("SELECT nv FROM roots", [], |r| r.get::<_, i64>(0))?,
        6
    );
    Ok(())
}
#[test]
fn fast_documents_can_jump_a_long_queue() -> Result<()> {
    let mut db = Connection::open_in_memory()?;
    store::init(&db)?;
    db.execute_batch("INSERT INTO roots(path,sem) VALUES('long',1),('fast',0);")?;
    let v = vec![("甲".into(), "电梯作业人员".into()); 50];
    store::insert(&db, "long", "long/book.txt", 1, 1, &v, "")?;
    store::insert(&db, "fast", "fast/doc.txt", 1, 1, &v, "")?;
    store::semantic(&mut db, "fast", 2)?;
    let batch = store::next_batch(&mut db)?;
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].1, 2);
    store::write_batch(&mut db, &batch, vec![vec![0.2; 1024]], &Model::default())?;
    assert_eq!(store::next_batch(&mut db)?[0].1, 1);
    store::semantic(&mut db, "fast", 1)?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM jobs", [], |r| r.get::<_, i64>(0))?,
        100
    );
    Ok(())
}

#[test]
fn closing_palette_rejects_queued_search_without_affecting_main() {
    let main = ondemand::Scans::default();
    let quick = ondemand::Scans::default();
    let long = main.reserve();
    let earlier = quick.reserve();
    let newer = quick.reserve();
    assert!(quick.valid(newer));
    assert!(!quick.valid(earlier));
    quick.clear();
    assert!(!quick.valid(newer));
    assert!(main.valid(long));
}

// On the non-Windows adapter an open checks the same catalog, expected path
// and file existence as the desktop host, without starting an external app.
#[cfg(not(windows))]
mod resume_roundtrip {
    use super::*;

    struct Directory(PathBuf);
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    struct Running(Arc<App>);
    impl Drop for Running {
        fn drop(&mut self) {
            self.0.shutdown();
        }
    }

    fn with_result(test: impl FnOnce(&App, &Path, Value) -> Result<()>) -> Result<()> {
        let id = getrandom::u64().map_err(|_| anyhow::anyhow!("test directory id"))?;
        let dir = std::env::temp_dir().join(format!("perch-resume-{id:016x}"));
        fs::create_dir(&dir)?;
        let root = Directory(dir);
        let docs = root.0.join("资料");
        fs::create_dir(&docs)?;
        let path = docs.join("评审.txt");
        fs::write(&path, "评审资料")?;
        let running = Running(App::start(root.0.join("index"))?);
        let app = &running.0;
        app.request(json!({"op":"add","path":docs}))?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let result = loop {
            let result =
                app.request(json!({"op":"search","q":"评审","mode":"file","_popup":true}))?;
            if result["total"] == 1 {
                break result;
            }
            ensure!(Instant::now() < deadline, "file was not indexed");
            thread::sleep(Duration::from_millis(20));
        };
        // Keep the original entry even when the test removes its file.
        app.request(json!({"op":"pause","enabled":true}))?;
        assert_eq!(result["items"][0]["path"], json!(path));
        let request = json!({
            "op":"open", "entry":true, "doc":result["items"][0]["id"],
            "_popup":true, "expectedPath":path,
            "resume":{"q":"评审", "mode":"file", "total":result["total"],
                "items":result["items"], "chosen":0, "offset":0, "scrollTop":0,
                "opened":[path]}
        });
        test(app, &path, request)
    }

    fn open_ticket(app: &App, mut request: Value) -> Value {
        request["_remember"] = json!(app.resume.reserve());
        request
    }

    #[test]
    fn failed_opens_never_publish_a_page() -> Result<()> {
        with_result(|app, path, request| {
            let mut wrong = open_ticket(app, request.clone());
            wrong["expectedPath"] = json!(path.with_file_name("另一份.txt"));
            assert!(app.request(wrong).is_err());
            assert_eq!(app.resume.restore(), None);

            let mut missing = open_ticket(app, request.clone());
            missing["doc"] = json!(i64::MAX);
            assert!(app.request(missing).is_err());
            assert_eq!(app.resume.restore(), None);

            fs::remove_file(path)?;
            assert!(app.request(open_ticket(app, request)).is_err());
            assert_eq!(app.resume.restore(), None);
            let db = store::connect(&app.path)?;
            assert_eq!(
                db.query_row("SELECT opens FROM entries", [], |r| r.get::<_, i64>(0))?,
                0
            );
            Ok(())
        })
    }

    #[test]
    fn only_live_popup_tickets_survive_open() -> Result<()> {
        with_result(|app, _, request| {
            let mut main = request.clone();
            main["_popup"] = json!(false);
            app.request(main)?;
            assert_eq!(app.resume.restore(), None);

            let page = request["resume"].clone();
            app.request(open_ticket(app, request.clone()))?;
            assert_eq!(app.resume.restore(), Some(page.clone()));
            let late = open_ticket(app, request.clone());
            app.resume.clear();
            app.request(late)?;
            assert_eq!(app.resume.restore(), None);

            app.request(open_ticket(app, request.clone()))?;
            assert_eq!(app.resume.restore(), Some(page.clone()));
            let old_scope = open_ticket(app, request.clone());
            let mut settings = app.request(json!({"op":"status"}))?["settings"].clone();
            settings["bodyTypes"] = json!(["pdf"]);
            app.request(json!({"op":"settings","settings":settings}))?;
            assert_eq!(app.resume.restore(), None);
            app.request(old_scope)?;
            assert_eq!(app.resume.restore(), None);

            // Name searches still work for types omitted from the body scope.
            app.request(open_ticket(app, request.clone()))?;
            assert_eq!(app.resume.restore(), Some(page));
            settings["resumeMinutes"] = json!(0);
            app.request(json!({"op":"settings","settings":settings}))?;
            assert_eq!(app.resume.restore(), None);
            app.request(open_ticket(app, request))?;
            assert_eq!(app.resume.restore(), None);
            Ok(())
        })
    }
}

#[test]
fn query_memo_is_bounded_and_never_survives_history_change() {
    let mut cache = crate::QueryMemo::default();
    for i in 0..8 {
        cache.remember([i; 32], &[i as f32; 1024]);
    }
    assert_eq!(cache.find(0, &[0; 32]).unwrap(), vec![0.0; 1024]);
    cache.remember([9; 32], &[9.0; 1024]);
    assert!(cache.find(0, &[1; 32]).is_none());
    assert!(cache.find(0, &[0; 32]).is_some());
    assert!(cache.find(1, &[9; 32]).is_none());
    assert!(cache.values.is_empty());
}
