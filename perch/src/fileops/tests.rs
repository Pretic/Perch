//! Sandboxed path and proposal tests. No native file/clipboard calls.
use super::*;

struct Sandbox {
    app: Arc<App>,
    db: Connection,
    root: PathBuf,
    base: PathBuf,
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        self.app.shutdown();
        // Only our isolated, randomly named test directory.
        let _ = fs::remove_dir_all(&self.base);
    }
}
impl Sandbox {
    fn new() -> Result<Self> {
        let id = getrandom::u64().map_err(|_| anyhow::anyhow!("test id"))?;
        let base = std::env::temp_dir().join(format!("perch-fileops-{id:016x}"));
        fs::create_dir(&base)?;
        let root = base.join("测试资料");
        fs::create_dir(&root)?;
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        db.execute("INSERT INTO roots(path)VALUES(?)", [text(&root)?])?;
        let app = App::start(base.join("db"))?;
        Ok(Self {
            app,
            db,
            root,
            base,
        })
    }
    fn item(&self, relative: &str, folder: bool) -> Result<Selection> {
        let path = self.root.join(relative);
        if folder {
            fs::create_dir(&path)?
        } else {
            fs::write(&path, "样例")?
        }
        let ext = if folder {
            String::new()
        } else {
            store::ext(&path)
        };
        let kind = if folder { "folder" } else { store::kind(&ext) };
        let name = path.file_name().unwrap().to_str().unwrap();
        let (py, initials) = names::reading(name);
        let (mt, size) = stat(&path)?;
        self.db.execute(
            "INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
            VALUES(?,?,?,?,?,?,?,?,?)",
            params![
                text(&self.root)?,
                text(&path)?,
                name,
                ext,
                kind,
                mt,
                if folder { 0 } else { size },
                py,
                initials
            ],
        )?;
        Ok(Selection {
            id: self.db.last_insert_rowid(),
            entry: true,
            path,
        })
    }
    fn request(&self, s: &Selection, action: &str, mut params: Value) -> Result<Value> {
        params["action"] = json!(action);
        params["doc"] = json!(s.id);
        params["entry"] = json!(s.entry);
        params["expectedPath"] = json!(s.path);
        request(&self.app, &self.db, &params)
    }
}

#[test]
fn browse_one_level_by_id_and_filter_before_paging() -> Result<()> {
    let s = Sandbox::new()?;
    let p = s.item("项目%_", true)?;
    let nested = s.item("项目%_/子目录", true)?;
    let leaf = s.item("项目%_/子目录/内层.txt", false)?;
    s.item("项目%_/.hidden", false)?;
    s.item("项目%_/node_modules", true)?;
    s.item("项目%_2", true)?;
    s.item("项目%_2/另一个.txt", false)?;
    let note = s.item("项目%_/测试文档.TXT", false)?;
    s.db.execute(
        "UPDATE entries SET opens=5,last_open=3000000000 WHERE id=?",
        [note.id],
    )?;
    for i in 0..40 {
        s.item(&format!("项目%_/demo{i:02}.md"), false)?;
    }
    let first = s.request(&p, "browse", json!({"limit":999}))?;
    assert_eq!(first["total"], 42);
    assert_eq!(first["items"].as_array().unwrap().len(), 36);
    assert_eq!(first["items"][0]["id"], nested.id);
    assert_eq!(first["more"], true);
    let last = s.request(&p, "browse", json!({"offset":36}))?;
    assert_eq!(last["items"].as_array().unwrap().len(), 6);
    assert_eq!(last["more"], false);
    let inner = s.request(&nested, "browse", json!({}))?;
    assert_eq!(inner["total"], 1);
    assert_eq!(inner["items"][0]["id"], leaf.id);
    for q in ["测试", "ceSHI", "cswd", "测试 txt", ""] {
        let view = s.request(&p, "browse", json!({"q":q,"ext":"txt","limit":1}))?;
        assert_eq!(view["total"], 1);
        assert_eq!(view["items"][0]["id"], note.id);
        assert_eq!(view["items"][0]["lastOpen"], 3);
        assert_eq!(view["items"][0]["opens"], 5);
    }
    assert!(s.request(&p, "browse", json!({"ext":"../"})).is_err());
    assert!(s.request(&leaf, "browse", json!({})).is_err());
    Ok(())
}
#[test]
fn reject_stale_forged_excluded_and_indirect_paths() -> Result<()> {
    let s = Sandbox::new()?;
    let outer = s.item("部门", true)?;
    let note = s.item("部门/报告.txt", false)?;
    let forged = Selection {
        id: outer.id,
        ..note.clone()
    };
    let rules = scanner::Rules::new(&s.app);
    assert!(forged.current(&s.db, &rules).is_err());
    let escaped = s.base.join("无权.txt");
    fs::write(&escaped, "外部")?;
    s.db.execute(
        "UPDATE entries SET path=? WHERE id=?",
        params![text(&escaped)?, note.id],
    )?;
    assert!(Selection {
        path: escaped,
        ..note.clone()
    }
    .current(&s.db, &rules)
    .is_err());
    s.db.execute(
        "UPDATE entries SET path=? WHERE id=?",
        params![text(&note.path)?, note.id],
    )?;
    s.db.execute("INSERT INTO docs(id,path,root,name,ext,kind,mt,sz) SELECT 104,path,root,name,ext,kind,mt,sz FROM entries WHERE id=?",[note.id])?;
    let doc = Selection {
        entry: false,
        id: 104,
        ..note.clone()
    };
    assert_eq!(doc.current(&s.db, &rules)?, note.current(&s.db, &rules)?);
    fs::write(&note.path, "文件已更新")?;
    assert!(doc.current(&s.db, &rules).is_err());
    let blocked = s.item("node_modules", true)?;
    assert!(blocked.current(&s.db, &rules).is_err());
    assert!(inspect(&outer.path.join("../部门")).is_err());
    let changed = s.root.join("真实部门");
    fs::rename(&outer.path, &changed)?;
    std::os::unix::fs::symlink(&changed, &outer.path)?;
    assert!(outer.current(&s.db, &rules).is_err());
    assert!(inspect(&note.path).is_err());
    Ok(())
}

#[test]
fn file_actions_require_a_live_unique_confirmation() -> Result<()> {
    let s = Sandbox::new()?;
    let note = s.item("报告.txt", false)?;
    let target = s.item("收件箱", true)?;
    let second = s.item("第二份.docx", false)?;
    let selection = |x: &Selection| json!({"doc":x.id,"entry":true,"expectedPath":x.path});
    let trash_list = json!({"action":"trash","targets":[selection(&note),selection(&second)]});
    let proposal = request(&s.app, &s.db, &trash_list)?;
    assert_eq!(proposal["count"], 2);
    assert!(proposal["detail"].as_str().unwrap().contains("第二份.docx"));
    let token = proposal["ticket"].as_str().unwrap();
    assert!(release(token, true).is_err());
    let batch = release(token, false)?;
    assert!(release(token, false).is_err());
    fs::write(&second.path, "changed")?;
    assert!(batch
        .recheck(&s.app, &s.db, &scanner::Rules::new(&s.app))
        .is_err());
    assert_eq!(fs::read_to_string(&note.path)?, "样例");
    let trash = s.request(&note, "trash", json!({}))?;
    assert_eq!(trash["confirmLabel"], "移到回收站");
    assert!(trash["detail"].as_str().unwrap().contains("报告.txt"));
    let mut job = release(trash["ticket"].as_str().unwrap(), false)?;
    assert!(release(&job.token, false).is_err());
    let rules = scanner::Rules::new(&s.app);
    job.recheck(&s.app, &s.db, &rules)?;
    job.created -= Duration::from_secs(91);
    assert!(job.recheck(&s.app, &s.db, &rules).is_err());
    let proposal = s.request(&note, "move", json!({"destination":target.path}))?;
    let cancel = json!({"action":"cancel","ticket":proposal["ticket"]});
    assert_eq!(request(&s.app, &s.db, &cancel)?, true);
    assert!(request(&s.app, &s.db, &cancel).is_err());
    assert!(request(&s.app, &s.db, &json!({"action":"commit","ticket":"fake"})).is_err());
    assert!(s
        .request(&note, "move", json!({"destination":s.root}))
        .is_err());
    assert!(s
        .request(&note, "move", json!({"destination":s.base.join("db")}))
        .is_err());
    assert!(s
        .request(
            &note,
            "move",
            json!({"destination":target.path.join("missing")})
        )
        .is_err());
    assert_eq!(fs::read_to_string(&note.path)?, "样例");
    assert!(!target.path.join("报告.txt").exists());
    Ok(())
}
#[test]
fn paste_rechecks_both_endpoints_and_rejects_conflicts() -> Result<()> {
    let s = Sandbox::new()?;
    let note = s.item("报告.txt", false)?;
    let target = s.item("收件箱", true)?;
    let rules = scanner::Rules::new(&s.app);
    let plan = || {
        propose(
            &s.app,
            &s.db,
            Some(target.clone()),
            target.current(&s.db, &rules)?,
            Action::Paste,
            None,
            Some(&note.path),
        )
    };
    let job = plan()?;
    assert!(job.selected.is_some());
    fs::write(target.path.join("旁项"), "其他")?;
    job.recheck(&s.app, &s.db, &rules)?;
    fs::rename(&target.path, s.root.join("旧箱"))?;
    fs::create_dir(&target.path)?;
    assert!(job.recheck(&s.app, &s.db, &rules).is_err());
    let job = plan()?;
    fs::write(target.path.join("报告.txt"), "不可覆盖")?;
    assert!(job.recheck(&s.app, &s.db, &rules).is_err());
    assert!(plan().is_err());
    let sub = s.item("收件箱/子级", true)?;
    assert!(target_for(
        &target.current(&s.db, &rules)?,
        &sub.current(&s.db, &rules)?
    )
    .is_err());
    s.db.execute("INSERT INTO roots(path)VALUES(?)", [text(&sub.path)?])?;
    assert!(protected(&s.app, &s.db, &target.current(&s.db, &rules)?).is_err());
    assert_eq!(
        fs::read_to_string(target.path.join("报告.txt"))?,
        "不可覆盖"
    );
    Ok(())
}

#[test]
fn clipboard_payload_is_a_unicode_file_not_plain_text() -> Result<()> {
    let name = r"E:\文档\报告🪶.txt";
    let payload = file_drop(&[PathBuf::from(name)])?;
    assert_eq!(&payload[..10], &[20, 0, 0, 0, 0, 0, 0, 0, 1, 0]);
    assert_eq!(&payload[payload.len() - 2..], &[0, 0]);
    assert_eq!(String::from_utf16(&payload[10..payload.len() - 2])?, name);
    assert!(file_drop(&[PathBuf::from("a\0b")]).is_err());
    Ok(())
}

#[test]
fn multi_selection_rejects_duplicates_and_ancestors_and_preserves_unicode() -> Result<()> {
    let a = PathBuf::from("C:/资料");
    let b = a.join("项目1");
    let c = PathBuf::from("C:/其余 🪶.xls");
    assert!(distinct(&[a.clone(), b.clone()]).is_err());
    assert!(distinct(&[c.clone(), c.clone()]).is_err());
    distinct(&[b.clone(), c.clone()])?;
    let d = file_drop(&[b.clone(), c.clone()])?;
    assert_eq!(
        String::from_utf16(&d[10..])?,
        format!("{}\0{}\0\0", b.display(), c.display())
    );
    assert!(file_drop(&[]).is_err());
    assert!(file_drop(&vec![a; BATCH_LIMIT + 1]).is_err());
    Ok(())
}

#[test]
fn unindexed_native_destination_and_same_name_collision_are_checked() -> Result<()> {
    let s = Sandbox::new()?;
    let outside = s.base.join("未收录");
    fs::create_dir(&outside)?;
    let a = s.item("提案.pdf", false)?;
    s.item("第二目录", true)?;
    let b = s.item("第二目录/提案.pdf", false)?;
    let plan = |x: &Selection| {
        propose(
            &s.app,
            &s.db,
            None,
            Snapshot::read(&outside)?,
            Action::Paste,
            None,
            Some(&x.path),
        )
    };
    let j = plan(&a)?;
    assert!(j.selected.is_none());
    j.recheck(&s.app, &s.db, &scanner::Rules::new(&s.app))?;
    assert!(Batch::new(&s.app, false, vec![j, plan(&b)?], None).is_err());
    assert!(!outside.join("提案.pdf").exists());
    Ok(())
}

#[test]
fn shell_actual_folder_must_match_the_confirmed_name() -> Result<()> {
    let s = Sandbox::new()?;
    let expected = s.root.join("评审记录");
    let collision = s.root.join("评审记录 (2)");
    // Both directories exist, so a check of is_dir() alone would pass.
    fs::create_dir(&expected)?;
    fs::create_dir(&collision)?;
    fs::write(expected.join("原有.txt"), "保留既有文件")?;
    fs::write(collision.join("副本.txt"), "另存的文件")?;
    let mut transfer = transfer::Transfer::default();
    transfer.record(&expected, true, None);
    transfer.record(&expected, true, Some(expected.join("原有.txt")));
    assert!(transfer.verify().is_err());
    transfer.record(&expected, true, Some(collision.clone()));
    assert!(transfer
        .verify()
        .unwrap_err()
        .to_string()
        .contains("评审记录 (2)"));
    let mut exact = transfer::Transfer::default();
    exact.record(&expected, true, Some(expected.clone()));
    exact.verify()?;
    exact.record(&expected, false, Some(expected.join("子文件")));
    assert!(exact.verify().is_err());
    assert_eq!(
        fs::read_to_string(expected.join("原有.txt"))?,
        "保留既有文件"
    );
    assert_eq!(
        fs::read_to_string(collision.join("副本.txt"))?,
        "另存的文件"
    );
    Ok(())
}

#[test]
fn conversion_rejects_replaced_inputs_even_with_matching_size_and_time() -> Result<()> {
    let s = Sandbox::new()?;
    let p = s.root.join("季度汇总.xlsx");
    let saved = s.root.join("原件.xlsx");
    fs::write(&p, "A001")?;
    let mtime = p.metadata()?.modified()?;
    let queued = ConversionInput::capture(&p)?;
    queued.verify()?;
    fs::rename(&p, &saved)?;
    assert!(queued.verify().is_err());
    fs::write(&p, "B002")?;
    fs::File::open(&p)?.set_modified(mtime)?;
    assert_eq!(p.metadata()?.modified()?, mtime);
    assert!(queued.verify().is_err());
    let changed = ConversionInput::capture(&p)?;
    changed.verify()?;
    fs::write(&p, "B002-新版")?;
    assert!(changed.verify().is_err());
    let link = s.root.join("别名.xlsx");
    std::os::unix::fs::symlink(&saved, &link)?;
    assert!(ConversionInput::capture(&link).is_err());
    assert_eq!(fs::read_to_string(saved)?, "A001");
    assert_eq!(fs::read_to_string(p)?, "B002-新版");
    Ok(())
}
