use super::*;

struct Temp(PathBuf);
impl Temp {
    fn new() -> Result<Self> {
        let p = std::env::temp_dir().join(format!("perch-sync-{:016x}", getrandom::u64().unwrap()));
        fs::create_dir(&p)?;
        Ok(Self(p))
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn placeholders_hydration_and_real_deletion_preserve_scope_counts() -> Result<()> {
    // Real files on disk, synthetic availability transitions. If the temporary
    // search reads a placeholder, it would find the deliberately unique phrase.
    let dir = Temp::new()?;
    let path = dir.0.join("BaiduSyncdisk");
    let nested = path.join("sub");
    fs::create_dir_all(&nested)?;
    let online = path.join("remote.txt");
    let child = nested.join("history.txt");
    let local = path.join("local.txt");
    fs::write(&online, "仅限远端正文")?;
    fs::write(&local, "本地内容")?;
    fs::write(&child, "历史正文")?;
    let (a, _rx) = App::open_at(dir.0.join("Data"), false)?;
    let mut db = store::connect(&a.path)?;
    db.execute(
        "INSERT INTO roots(path) VALUES(?)",
        [path.to_str().unwrap()],
    )?;
    db.execute("INSERT INTO active SELECT path FROM roots", [])?;
    let mut rules = Rules::new(&a);
    rules.settings.skip_system = false;
    rules.settings.ntfs = false;
    let roots = roots(&db)?;
    let mut queue = Queue::default();
    let scan_once = |db: &mut Connection,
                     q: &mut Queue,
                     dirty: Option<&HashSet<PathBuf>>,
                     unavailable: &[&Path]| {
        scan(
            &a,
            db,
            &roots,
            dirty.is_none(),
            dirty.unwrap_or(&HashSet::new()),
            &Default::default(),
            &rules,
            q,
            a.version.load(SeqCst),
            |p, m| {
                if unavailable.contains(&p) {
                    Ok(Access::NameOnly)
                } else {
                    catalog_access(p, m)
                }
            },
        )
    };
    for _ in 0..2 {
        scan_once(&mut db, &mut queue, None, &[&online])?;
        let state = a.status()?;
        assert_eq!(state["files"], 3);
        assert_eq!(state["folders"], 1);
        assert_eq!(state["roots"][0]["onlineOnly"], 1);
        assert_eq!(state["roots"][0]["pendingText"], 2);
        assert_eq!(queue.docs.len(), 2);
        assert!(!queue.docs.iter().any(|d| Path::new(&d.path) == online));
    }
    let id: i64 = db.query_row("SELECT id FROM entries WHERE name='remote.txt'", [], |r| {
        r.get(0)
    })?;
    assert!(ondemand::preview(&db, &json!({"entry":id}))
        .unwrap_err()
        .to_string()
        .contains("本机"));
    let mut cache = store::Prepared::default();
    for d in &queue.docs {
        store::ingest(&db, &mut cache, &d.root, &d.path, d.mt, d.sz, &|| false)?;
    }
    queue.retire(&a, 2);
    let state = a.status()?;
    assert_eq!(state["roots"][0]["pendingText"], 0);
    assert_eq!(state["roots"][0]["indexed"], 2);
    let query = || -> Result<Value> {
        let mut msg = a.request(json!({"op":"search","mode":"keyword","q":"仅限远端正文"}))?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while msg["finished"] != true {
            ensure!(Instant::now() < deadline, "等待搜索超时");
            thread::sleep(Duration::from_millis(2));
            msg = a.request(json!({"op":"scanResults","scan":msg["scan"]}))?;
        }
        Ok(msg)
    };
    for _ in 0..2 {
        let msg = query()?;
        assert_eq!(msg["planned"], 1, "{msg}");
        assert_eq!(msg["skipped"], 1, "{msg}");
        assert_eq!(msg["reasons"]["onlineOnly"], 1, "{msg}");
        assert_eq!(msg["errors"], 0, "{msg}");
        assert_eq!(msg["total"], 0, "{msg}");
    }
    // Hydration need not update size/mtime. A metadata-only watcher event
    // must make the file available to temporary search and to the text worker.
    let dirty = HashSet::from([online.clone()]);
    scan_once(&mut db, &mut queue, Some(&dirty), &[])?;
    assert_eq!(queue.docs.len(), 1);
    assert_eq!(a.status()?["roots"][0]["pendingText"], 1);
    assert_eq!(
        ondemand::preview(&db, &json!({"entry":id}))?["text"],
        "仅限远端正文"
    );
    let msg = query()?;
    assert_eq!(msg["total"], 1, "{msg}");
    assert_eq!(msg["skipped"], 0, "{msg}");
    fs::remove_file(&local)?;
    fs::remove_file(&child)?;
    scan_once(&mut db, &mut queue, None, &[&nested])?;
    // Sibling deletion is real. Absence below an offline folder is unknown.
    assert_eq!(a.status()?["files"], 2);
    assert_eq!(
        db.query_row("SELECT count(*) FROM cloud_names", [], |r| r
            .get::<_, i64>(0))?,
        2
    );
    scan_once(&mut db, &mut queue, None, &[])?;
    assert_eq!(a.status()?["files"], 1);
    assert_eq!(
        db.query_row("SELECT count(*) FROM cloud_names", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    scan_once(&mut db, &mut queue, None, &[&online])?;
    assert!(queue.docs.is_empty());
    db.execute("DELETE FROM roots", [])?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM cloud_names", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    Ok(())
}

#[test]
fn deferred_iterator_checks_directory_before_opening() -> Result<()> {
    let dir = Temp::new()?;
    let nested = dir.0.join("skip");
    fs::create_dir(&nested)?;
    fs::write(nested.join("hidden"), "not read")?;
    let p = dir.0.join("visible");
    fs::write(&p, "hello")?;
    let mut walk = deferred::Walk::new(&dir.0);
    let mut found = vec![];
    while let Some(item) = walk.next() {
        let entry =
            item.map_err(|e| anyhow::anyhow!("walk error at {}: {:?}", e.depth(), e.io_error()))?;
        if entry.path() == nested {
            assert_eq!(walk.open_dirs(), 1);
            walk.skip_current_dir();
        } else if entry.file_type().is_file() {
            assert_eq!(entry.file_name(), "visible");
            assert_eq!(entry.metadata()?.len(), 5);
            found.push(entry.path().to_path_buf());
        }
    }
    assert_eq!(found, [p]);
    let mut missing = deferred::Walk::new(&dir.0.join("absent"));
    match missing.next().unwrap() {
        Ok(_) => panic!("missing path"),
        Err(e) => {
            assert_eq!(e.depth(), 0);
            assert_eq!(e.path(), Some(dir.0.join("absent").as_path()));
            assert_eq!(e.io_error().unwrap().kind(), std::io::ErrorKind::NotFound);
        }
    }
    Ok(())
}

#[test]
fn own_data_and_monitor_are_never_catalogued() -> Result<()> {
    let dir = Temp::new()?;
    let data = dir.0.join("Perch-Index");
    let mut rules = Rules::build(Settings::default(), &data.join("catalog.sqlite3"), false);
    rules.settings.skip_system = false;
    assert!(rules.blocked_path(&data.join("catalog.sqlite3-wal")));
    assert!(!rules.blocked_path(&dir.0.join("Perch-Index-History")));
    assert!(rules.ignore_dir("Perch-Monitor-Data"));
    assert!(!rules.ignore_dir("Perch-Monitor-Data-x"));
    assert!(rules.blocked_path(&dir.0.join("PeRcH-MonITor-Data").join("nested")));
    assert_eq!(
        rules.blocked_path(&dir.0.join("pERCH-INDEX")),
        cfg!(windows)
    );
    Ok(())
}

#[test]
fn profile_with_preexisting_index_gains_only_sparse_markers() -> Result<()> {
    let db = Connection::open_in_memory()?;
    store::init(&db)?;
    db.execute_batch("DROP TABLE cloud_names; INSERT INTO roots(path) VALUES('demo')")?;
    store::init(&db)?;
    store::init(&db)?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM cloud_names", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    assert_eq!(roots(&db)?, vec![("demo".to_owned(), 0)]);
    Ok(())
}

#[test]
fn unreadable_child_preserves_only_its_own_text_and_names() -> Result<()> {
    let dir = Temp::new()?;
    let root = dir.0.join("资料");
    let hidden = root.join("归档");
    let sibling = root.join("归档_同前缀");
    for p in [&hidden, &sibling] {
        fs::create_dir_all(p)?;
        fs::write(p.join("原稿.txt"), "文档正文")?;
    }
    let (a, _rx) = App::open_at(dir.0.join("Data"), false)?;
    let mut db = store::connect(&a.path)?;
    db.execute(
        "INSERT INTO roots(path) VALUES(?)",
        [root.to_str().unwrap()],
    )?;
    db.execute("INSERT INTO active SELECT path FROM roots", [])?;
    let mut rules = Rules::new(&a);
    rules.settings.skip_system = false;
    rules.settings.ntfs = false;
    let roots = roots(&db)?;
    let scan_once = |db: &mut Connection, denied: bool| -> Result<()> {
        let mut q = Queue::default();
        scan(
            &a,
            db,
            &roots,
            true,
            &HashSet::new(),
            &Default::default(),
            &rules,
            &mut q,
            a.version.load(SeqCst),
            |p, m| {
                if denied && p == hidden {
                    anyhow::bail!("模拟权限不够");
                }
                catalog_access(p, m)
            },
        )?;
        let mut cache = store::Prepared::default();
        for d in &q.docs {
            store::ingest(db, &mut cache, &d.root, &d.path, d.mt, d.sz, &|| false)?;
        }
        Ok(())
    };
    scan_once(&mut db, false)?;
    assert_eq!(a.status()?["indexed"], 2);
    for p in [&hidden, &sibling] {
        fs::remove_file(p.join("原稿.txt"))?;
    }
    scan_once(&mut db, true)?;
    let state = a.status()?;
    assert_eq!(state["files"], 1);
    assert_eq!(state["indexed"], 1);
    assert_ne!(state["error"], "");
    assert_eq!(
        PathBuf::from(db.query_row("SELECT path FROM docs", [], |row| row.get::<_, String>(0))?),
        hidden.join("原稿.txt")
    );
    scan_once(&mut db, false)?;
    let state = a.status()?;
    assert_eq!(state["files"], 0);
    assert_eq!(state["indexed"], 0);
    assert_eq!(state["error"], "");
    Ok(())
}

#[cfg(unix)]
#[test]
fn root_detached_during_scan_does_not_skip_the_next_volume() -> Result<()> {
    // Unix permits renaming an open directory, emulating a disappearing volume.
    let dir = Temp::new()?;
    let first = dir.0.join("first");
    let other = dir.0.join("other");
    let detached = dir.0.join("detached");
    let (a, _rx) = App::open_at(dir.0.join("Data"), false)?;
    let mut db = store::connect(&a.path)?;
    let mut roots = Vec::new();
    for p in [&first, &other] {
        fs::create_dir(p)?;
        db.execute("INSERT INTO roots(path) VALUES(?)", [p.to_str().unwrap()])?;
        roots.push((p.to_str().unwrap().to_owned(), 0));
    }
    db.execute("INSERT INTO active SELECT path FROM roots", [])?;
    let mut rules = Rules::new(&a);
    rules.settings.skip_system = false;
    rules.settings.ntfs = false;
    let mut q = Queue::default();
    let previous = first.join("previous.txt");
    fs::write(&previous, "原文")?;
    let version = a.version.load(SeqCst);
    scan(
        &a,
        &mut db,
        &roots,
        true,
        &HashSet::new(),
        &Default::default(),
        &rules,
        &mut q,
        version,
        catalog_access,
    )?;
    fs::remove_file(&previous)?;
    let file = first.join("current.txt");
    let fresh = other.join("fresh.txt");
    fs::write(&file, "磁盘已移除")?;
    fs::write(&fresh, "第二个目录")?;
    scan(
        &a,
        &mut db,
        &roots,
        true,
        &HashSet::new(),
        &Default::default(),
        &rules,
        &mut q,
        version,
        |p, m| {
            let access = catalog_access(p, m)?;
            if p == file {
                fs::rename(&first, &detached)?;
            }
            Ok(access)
        },
    )?;
    assert!(a
        .status
        .lock()
        .unwrap()
        .offline
        .contains(first.to_str().unwrap()));
    assert_eq!(q.docs.len(), 1);
    assert_eq!(Path::new(&q.docs[0].path), fresh);
    let exists = |p: &Path| -> Result<bool> {
        Ok(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM entries WHERE path=?)",
            [p.to_str().unwrap()],
            |row| row.get(0),
        )?)
    };
    assert!(exists(&previous)?);
    assert!(exists(&fresh)?);
    fs::rename(&detached, &first)?;
    scan(
        &a,
        &mut db,
        &roots,
        true,
        &HashSet::new(),
        &Default::default(),
        &rules,
        &mut q,
        version,
        catalog_access,
    )?;
    assert!(a.status.lock().unwrap().offline.is_empty());
    assert_eq!(q.docs.len(), 2);
    assert_eq!(a.status()?["files"], 2);
    Ok(())
}

#[test]
fn frozen_delta_merges_newer_events_without_walking_overlapping_scopes() -> Result<()> {
    let dir = Temp::new()?;
    let root = dir.0.join("docs");
    let group = root.join("nested");
    let journal_file = group.join("a.txt");
    let newer = root.join("b.txt");
    let (a, _rx) = App::open_at(dir.0.join("Data"), false)?;
    let mut rules = Rules::new(&a);
    rules.settings.skip_system = false;
    let mut plan = ntfs::Plan::default();
    plan.paths = Some(HashSet::from([journal_file.clone()]));
    let events = HashSet::from([group.clone(), newer.clone(), dir.0.join("outside.txt")]);
    let scopes = combined_scopes(&root, &mut plan, &events, &rules).unwrap();
    assert_eq!(scopes.len(), 2);
    assert!(scopes.contains(&group) && scopes.contains(&newer));
    assert!(plan.paths.unwrap().contains(&journal_file));
    Ok(())
}

#[test]
fn interrupted_equal_stamp_text_recheck_recovers_once_after_restart() -> Result<()> {
    let dir = Temp::new()?;
    let root = dir.0.join("docs");
    fs::create_dir(&root)?;
    let file = root.join("same.txt");
    fs::write(&file, "旧的内容")?;
    fs::write(root.join("sibling.txt"), "普通正文")?;
    let stamp = file.metadata()?.modified()?;
    let (a, _rx) = App::open_at(dir.0.join("Data"), false)?;
    let mut db = store::connect(&a.path)?;
    db.execute("INSERT INTO roots(path) VALUES(?)", [root.to_str().unwrap()])?;
    db.execute("INSERT INTO active SELECT path FROM roots", [])?;
    let mut rules = Rules::new(&a);
    rules.settings.skip_system = false;
    rules.settings.ntfs = false;
    let roots = roots(&db)?;
    let run = |db: &mut Connection, q: &mut Queue, all: bool, paths: &HashSet<PathBuf>| {
        scan(&a, db, &roots, all, paths, &Default::default(), &rules, q,
            a.version.load(SeqCst), catalog_access)
    };
    let mut q = Queue::default();
    run(&mut db, &mut q, true, &HashSet::new())?;
    assert_eq!(q.docs.len(), 2);
    let mut cache = store::Prepared::default();
    for d in &q.docs {
        store::ingest(&db, &mut cache, &d.root, &d.path, d.mt, d.sz, &|| false)?;
    }
    q.retire(&a, 2);
    fs::write(&file, "新的内容")?;
    fs::File::options().write(true).open(&file)?.set_modified(stamp)?;
    run(&mut db, &mut q, false, &HashSet::from([file.clone()]))?;
    assert_eq!(q.docs.len(), 1);
    assert!(q.docs[0].reread);
    // A rolled-back publish must not eat the event either.
    let tx = db.transaction()?;
    consume_recheck(&tx, &q.docs[0])?;
    tx.rollback()?;
    drop((db, q));
    let mut db = store::connect(&a.path)?;
    let mut q = Queue::default();
    run(&mut db, &mut q, true, &HashSet::new())?;
    assert_eq!(q.docs.len(), 1);
    let d = &q.docs[0];
    assert!(d.reread && Path::new(&d.path) == file);
    let stage = store::stage(&db, &d.path, d.mt, d.sz, d.reread, &|| false);
    let tx = db.transaction()?;
    consume_recheck(&tx, d)?;
    store::publish(&tx, &mut cache, &d.root, &d.path, d.mt, d.sz, &|| false, stage, false)?;
    tx.commit()?;
    q.retire(&a, 1);
    run(&mut db, &mut q, true, &HashSet::new())?;
    assert!(q.docs.is_empty());
    assert!(!db.prepare("SELECT 1 FROM office_cdata_refresh")?.exists([])?);
    assert!(db.prepare("SELECT 1 FROM readable WHERE body LIKE '%新的内容%'")?.exists([])?);
    assert!(!db.prepare("SELECT 1 FROM readable WHERE body LIKE '%旧的内容%'")?.exists([])?);
    Ok(())
}

