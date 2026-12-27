use super::*;

fn record(id: u64, parent: u64, attr: u32, name: &str) -> Record {
    Record {
        id,
        parent,
        usn: 88,
        reason: 0x01,
        attr,
        name: name.into(),
    }
}
fn encode(r: &Record) -> Vec<u8> {
    let name: Vec<_> = r.name.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let size = (64 + name.len()).next_multiple_of(8);
    let mut bytes = vec![0; size];
    bytes[..4].copy_from_slice(&(size as u32).to_le_bytes());
    bytes[4] = 2;
    bytes[8..16].copy_from_slice(&r.id.to_le_bytes());
    bytes[16..24].copy_from_slice(&r.parent.to_le_bytes());
    bytes[24..32].copy_from_slice(&r.usn.to_le_bytes());
    bytes[40..44].copy_from_slice(&r.reason.to_le_bytes());
    bytes[52..56].copy_from_slice(&r.attr.to_le_bytes());
    bytes[56..58].copy_from_slice(&(name.len() as u16).to_le_bytes());
    bytes[58] = 64;
    bytes[64..64 + name.len()].copy_from_slice(&name);
    bytes
}
fn baseline() -> Checkpoint {
    Checkpoint {
        journal: 1,
        volume: 2,
        root_id: 3,
        next: 80,
        verified: 400,
        policy: vec![4],
        dirs: HashMap::from([(3, PathBuf::new()), (20, PathBuf::from("资料"))]),
        files: vec![55, 99],
    }
}

#[test]
fn v2_records_with_unicode_padding_and_bad_lengths() -> Result<()> {
    let mut b = encode(&record(u64::MAX - 8, 3, DIR, "资料"));
    b.extend(encode(&record(55, 20, 0, "新报告🪶.wps")));
    let mut items = Vec::new();
    records(&b, |item| {
        items.push(item);
        Ok(())
    })?;
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].id, u64::MAX - 8);
    assert_eq!(items[1].name, "新报告🪶.wps");
    assert_eq!(items[1].parent, 20);
    assert_eq!(items[1].reason, 1);
    assert_eq!(items[1].usn, 88);
    for (offset, value) in [
        (4, 3),
        (4, 4),
        (0, 0),
        (0, 61),
        (56, 3),
        (57, 8),
        (58, 0),
        (58, 65),
    ] {
        let mut bad = b.clone();
        bad[offset] = value;
        assert!(records(&bad, |_| Ok(())).is_err())
    }
    assert!(records(&b[..b.len() - 1], |_| Ok(())).is_err());
    Ok(())
}
#[test]
fn journal_rejects_wrong_volume_policy_and_wrapped_bookmarks() -> Result<()> {
    let cp = baseline();
    let j = Journal {
        journal: 1,
        first: 80,
        next: 91,
    };
    assert!(cp.current(j, 2, 3, &[4], 500));
    assert!(!cp.current(j, 1, 3, &[4], 500));
    assert!(!cp.current(j, 2, 4, &[4], 500));
    assert!(!cp.current(j, 2, 3, &[9], 500));
    assert!(!cp.current(j, 2, 3, &[4], 400 + VERIFY_AFTER));
    for old in [
        Journal { journal: 9, ..j },
        Journal { first: 81, ..j },
        Journal { next: 79, ..j },
    ] {
        assert!(!cp.current(old, 2, 3, &[4], 500));
    }
    let mut bytes = cp.encode()?;
    assert_eq!(Checkpoint::decode(&bytes)?.files, vec![55, 99]);
    bytes[0] ^= 1;
    assert!(Checkpoint::decode(&bytes).is_err());
    let mut invalid = baseline();
    invalid.dirs.insert(11, "../outside".into());
    assert!(Checkpoint::decode(&invalid.encode()?).is_err());
    Ok(())
}
#[test]
fn usn_deltas_reject_cross_root_links_and_directory_moves() -> Result<()> {
    let r = Path::new("root");
    let mut cp = baseline();
    let mut delta = Delta::default();
    delta.change(r, &cp, &record(47, 11, 0, "outside"))?;
    delta.change(r, &cp, &record(55, 20, 0, "预算.et"))?;
    delta.change(r, &cp, &record(77, 20, 0, "新增.wps"))?;
    let mut removed = record(99, 20, 0, "已删除.txt");
    removed.reason = 0x200;
    delta.change(r, &cp, &removed)?;
    let paths = delta.apply(&mut cp);
    assert!(paths.contains(&r.join("资料").join("预算.et")));
    assert_eq!(paths.len(), 3);
    assert_eq!(cp.files, [55, 77]);
    for (id, parent, attr, reason, name) in [
        (55, 45, 0, 1, "外部别名"),
        (99, 45, 0, LINK_CHANGE, "别名"),
        (20, 3, DIR, 0x1000, "目录重命名"),
        (90, 20, DIR, 0x100, "新目录"),
        (20, 3, DIR | REPARSE, 1, "链接"),
        (77, 20, 0, 1, "../outside"),
        (77, 20, 0, 1, r"子目录\文件"),
        (77, 20, 0, 1, "data:stream"),
    ] {
        let mut rec = record(id, parent, attr, name);
        rec.reason = reason;
        assert!(Delta::default().change(r, &cp, &rec).is_err(), "{name}");
    }
    Ok(())
}
#[test]
fn mft_uses_user_walk_and_rejects_second_link_or_missing_identity() -> Result<()> {
    let mut inv = Inventory::default();
    inv.push(record(20, 3, DIR, "资料"))?;
    inv.push(record(55, 20, 0, "报告.wps"))?;
    inv.push(record(61, 42, 0, "卷内无关资料"))?;
    inv.sort()?;
    let pass = Pass {
        enabled: true,
        inventory: Some(inv),
        ..Default::default()
    };
    let mut plan = Plan::baseline(Checkpoint {
        root_id: 3,
        dirs: HashMap::from([(3, PathBuf::new())]),
        ..Default::default()
    });
    let r = Path::new("root");
    plan.observe(&pass, r, &r.join("资料"), true);
    plan.observe(&pass, r, &r.join("资料").join("报告.wps"), false);
    assert_eq!(plan.state.as_ref().unwrap().files, [55]);
    plan.observe(&pass, r, &r.join("资料").join("别名.wps"), false);
    assert!(plan.state.is_none());
    Ok(())
}
#[test]
fn replay_reschedules_unfinished_text_after_crash() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch("CREATE TABLE entries(id INTEGER PRIMARY KEY,root,path,kind,ext,mt,sz);CREATE TABLE cloud_names(e INTEGER PRIMARY KEY);CREATE TABLE docs(id INTEGER PRIMARY KEY,root,path,mt,sz,err);
    CREATE TABLE office_cdata_refresh(d INTEGER PRIMARY KEY,retry_after); INSERT INTO office_cdata_refresh VALUES(2,0),(3,0),(4,0),(5,NULL);
    CREATE TABLE body_limits(ext,max_bytes); CREATE TABLE body_ext(ext);INSERT INTO body_ext VALUES('txt');
    INSERT INTO entries VALUES(1,'folder','folder/old.txt','text','txt',20,3),(2,'folder','folder/new.txt','text','txt',4,5),(3,'folder','folder/placeholder.txt','text','txt',1,1); INSERT INTO cloud_names VALUES(3);
    INSERT INTO body_ext VALUES('xlsx');
    INSERT INTO entries VALUES(4,'folder','folder/local.xlsx','excel','xlsx',1,3),(5,'folder','folder/cloud.xlsx','excel','xlsx',1,3),(6,'folder','folder/off.pptx','ppt','pptx',1,3),(7,'folder','folder/deferred.xlsx','excel','xlsx',1,3);
    INSERT INTO cloud_names VALUES(5);
    INSERT INTO docs VALUES(1,'folder','folder/old.txt',20,3,''),(2,'folder','folder/local.xlsx',1,3,''),(3,'folder','folder/cloud.xlsx',1,3,''),(4,'folder','folder/off.pptx',1,3,''),(5,'folder','folder/deferred.xlsx',1,3,'');")?;
    let mut delta = Delta::default();
    delta.unfinished(&db, "folder", &|| false)?;
    assert_eq!(
        delta.paths,
        HashSet::from([PathBuf::from("folder/new.txt"), PathBuf::from("folder/local.xlsx")])
    );
    Ok(())
}

#[test]
fn cursor_is_advanced_only_for_completed_work() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch("PRAGMA foreign_keys=ON;CREATE TABLE roots(path TEXT PRIMARY KEY);INSERT INTO roots VALUES('test');")?;
    let pass = Pass::begin(&db, true);
    let cursor = || -> Result<Option<i64>> {
        Ok(db
            .query_row("SELECT next FROM ntfs_cursor WHERE root='test'", [], |r| {
                r.get(0)
            })
            .optional()?)
    };
    pass.finish(&db, "test", Plan::baseline(baseline()), true, &|| false);
    assert_eq!(cursor()?, Some(80));
    let step = || Plan {
        state: Some(Checkpoint {
            next: 120,
            ..baseline()
        }),
        paths: Some(HashSet::new()),
        cursor_only: true,
        ..Default::default()
    };
    pass.finish(&db, "test", step(), true, &|| true);
    assert_eq!(cursor()?, Some(80));
    pass.finish(&db, "test", step(), true, &|| false);
    assert_eq!(cursor()?, Some(120));
    pass.finish(&db, "test", step(), false, &|| false);
    assert_eq!(cursor()?, None);
    pass.finish(&db, "test", Plan::baseline(baseline()), true, &|| false);
    db.execute("DELETE FROM roots", [])?;
    assert_eq!(cursor()?, None);
    Ok(())
}

#[test]
fn overfull_journal_remembers_equal_stamp_events_on_both_sides_of_the_limit() {
    let root = Path::new("root");
    let cp = baseline();
    let mut changes = Delta::default();
    for i in 0..8192 {
        changes.observe(root, &cp, record(100 + i, 20, 0, &format!("测试{i}.txt")));
    }
    assert!(changes.walk && changes.paths.is_empty() && changes.added.is_empty());
    assert!(changes.removed.is_empty() && changes.verify_names.is_empty());
    for i in 0..8192 {
        assert!(changes.hints.matches(&root.join("资料").join(format!("测试{i}.txt"))));
    }
}

#[test]
fn directory_move_requires_walk_without_losing_sibling_events() {
    let root = Path::new("root");
    let cp = baseline();
    let mut changes = Delta::default();
    changes.observe(root, &cp, record(55, 3, 0, "a.txt"));
    assert!(!changes.walk);
    let mut moved = record(20, 3, DIR, "renamed");
    moved.reason = 0x2000;
    changes.observe(root, &cp, moved);
    changes.observe(root, &cp, record(99, 3, 0, "b.txt"));
    assert!(changes.walk && changes.paths.is_empty());
    for name in ["a.txt", "b.txt"] {
        assert!(changes.hints.matches(&root.join(name)));
    }
    assert!(!changes.hints.matches(&root.join("renamed")));
}

