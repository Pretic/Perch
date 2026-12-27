use super::*;

fn profile() -> Result<Connection> {
    let db = Connection::open_in_memory()?;
    db.execute_batch("PRAGMA foreign_keys=ON")?;
    store::init(&db)?;
    db.execute_batch(
        "INSERT INTO roots(path) VALUES('docs');
         INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials)
           SELECT column1,'docs','docs/'||column1,'sample','txt','text',1,1,'','' FROM (VALUES(1),(2),(3));
         INSERT INTO launch_usage VALUES('stable-id',1,1);",
    )?;
    Ok(db)
}
fn counts(db: &Connection) -> Result<(usize, usize, usize)> {
    Ok(db.query_row(
        "SELECT (SELECT count(*) FROM rank_preferences),
        (SELECT count(*) FROM rank_memory), (SELECT count(*) FROM rank_prefix)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?)
}

#[test]
fn prefix_needs_confidence_and_exact_queries_have_priority() -> Result<()> {
    let mut db = profile()?;
    let tx = db.transaction()?;
    let q = "年度项目报告";
    record_at(&tx, q, 1, None, DAY, true)?;
    for i in 1..=50 {
        record_at(&tx, q, 1, None, DAY + i * 1_000_000_000, true)?;
    }
    assert_eq!(lookup_at(&tx, q, DAY, true)?[&1], 1.);
    assert!(lookup_at(&tx, "年度项目", DAY, true)?.is_empty());
    record_at(&tx, q, 1, None, DAY + BURST, true)?;
    let weak = lookup_at(&tx, "年度项目", DAY + BURST, true)?;
    assert!(weak[&1] > 0. && weak[&1] <= 0.55);
    assert!(lookup_at(&tx, "年度项目报告终稿", DAY + BURST, true)?.is_empty());
    assert!(lookup_at(&tx, "年", DAY + BURST, true)?.is_empty());
    for t in [DAY, DAY + BURST] {
        record_at(&tx, "年度项目审核", 2, None, t, true)?;
    }
    assert!(lookup_at(&tx, "年度项目", DAY + BURST, true)?.is_empty());
    record_at(&tx, "年度项目", 3, None, DAY + 2 * BURST, true)?;
    assert_eq!(
        lookup_at(&tx, "年度项目", DAY + 2 * BURST, true)?,
        HashMap::from([(3, 1.)])
    );
    assert!(lookup_at(&tx, "年度项目", DAY + 2 * BURST + TTL, true)?.is_empty());
    for t in [DAY, DAY + BURST] {
        record_at(&tx, "telegr", -1, Some("stable-id"), t, true)?;
    }
    assert!(lookup_at(&tx, "TELE", DAY + BURST, true)?.contains_key(&-1));
    assert!(lookup_at(&tx, "tel", DAY + BURST, true)?.is_empty());
    tx.execute("DELETE FROM launch_usage", [])?;
    assert!(lookup_at(&tx, "tele", DAY + BURST, true)?.is_empty());
    tx.execute("DELETE FROM roots", [])?;
    assert_eq!(counts(&tx)?, (0, 0, 0));
    Ok(())
}

#[test]
fn contextual_ambiguity_can_back_off_and_changed_habits_win() -> Result<()> {
    let mut db = profile()?;
    let tx = db.transaction()?;
    let q = "评审项目";
    for i in 1..=30 {
        record_at(&tx, q, 1, None, i * DAY, true)?;
    }
    record_at(&tx, q, 2, None, 31 * DAY, true)?;
    let once = lookup_at(&tx, q, 31 * DAY, true)?;
    assert!(once[&1] > once[&2]);
    record_at(&tx, q, 2, None, 32 * DAY, true)?;
    let detour = lookup_at(&tx, q, 32 * DAY, true)?;
    assert!(detour[&1] > detour[&2]);
    record_at(&tx, q, 2, None, 33 * DAY, true)?;
    let switch = lookup_at(&tx, q, 33 * DAY, true)?;
    assert!(switch[&1] < switch[&2]);
    let stale = lookup_at(&tx, q, 48 * DAY, true)?;
    assert!(stale[&1] > stale[&2]);
    for i in 33..=40 {
        record_at(&tx, q, 3, None, i * DAY, false)?;
    }
    let day = lookup_at(&tx, q, 40 * DAY, true)?;
    let night = lookup_at(&tx, q, 40 * DAY, false)?;
    assert!(day[&1] > day[&3]);
    assert!(night[&1] < night[&3]);
    Ok(())
}

#[test]
fn legacy_profile_growth_cap_and_cascades() -> Result<()> {
    let mut db = profile()?;
    db.execute_batch("DROP TABLE rank_prefix;DROP TABLE rank_memory;")?;
    let s = salt(&db, true)?.unwrap();
    let key = digest(&s, "工程", false);
    db.execute(
        "INSERT INTO rank_preferences VALUES(?,1,1,NULL,2,?)",
        params![&key[..], DAY],
    )?;
    store::init(&db)?;
    assert_eq!(lookup_at(&db, "工程", DAY, true)?[&1], 2.);
    let tx = db.transaction()?;
    for i in 0..(LIMIT + 8) {
        record_at(
            &tx,
            &format!("工程项目编号{i:04}"),
            1,
            None,
            DAY + 1 + i as i64,
            true,
        )?;
    }
    assert_eq!(counts(&tx)?, (LIMIT, LIMIT, 3 * LIMIT));
    assert!(!tx.prepare("PRAGMA foreign_key_check")?.exists([])?);
    record_at(&tx, "新建资料文件", 3, None, 2 * DAY + TTL, true)?;
    assert_eq!(counts(&tx)?, (1, 1, 3));
    tx.execute("DELETE FROM entries WHERE id=3", [])?;
    assert_eq!(counts(&tx)?, (0, 0, 0));
    Ok(())
}

#[test]
fn partial_training_failure_keeps_only_successful_open() -> Result<()> {
    let mut db = profile()?;
    let tx = db.transaction()?;
    tx.execute("UPDATE entries SET opens=1 WHERE id=1", [])?;
    tx.execute_batch(
        "CREATE TRIGGER simulate_failure BEFORE INSERT ON rank_prefix
        BEGIN SELECT RAISE(ABORT,'test interruption'); END;",
    )?;
    assert!(record(&tx, "机组检修报告", 1, None, DAY).is_err());
    tx.commit()?;
    assert_eq!(counts(&db)?, (0, 0, 0));
    assert!(!db.prepare("SELECT 1 FROM rank_salt")?.exists([])?);
    assert_eq!(
        db.query_row("SELECT opens FROM entries WHERE id=1", [], |r| r
            .get::<_, i64>(0))?,
        1
    );
    Ok(())
}

#[test]
fn reference_lookup_survives_once_only_in_the_active_slot() -> Result<()> {
    let mut db = profile()?;
    let tx = db.transaction()?;
    let q = "会议预算";
    for d in 1..=30 { record_at(&tx, q, 1, None, d*DAY, true)?; }
    for d in 31..=35 { record_at(&tx, q, 2, None, d*DAY, true)?; }
    record_at(&tx, q, 1, None, 36*DAY, true)?;
    let active = lookup_at(&tx, q, 36*DAY, true)?;
    assert!(active[&2] > active[&1]);
    for (t, work) in [(36, false), (44, true)] {
        let other = lookup_at(&tx, q, t*DAY, work)?;
        assert!(other[&1] > other[&2]);
    }
    record_at(&tx, q, 1, None, 37*DAY, true)?;
    let switched = lookup_at(&tx, q, 37*DAY, true)?;
    assert!(switched[&1] > switched[&2]);
    Ok(())
}

#[test]
fn unstable_query_requires_an_extra_confirmed_open() -> Result<()> {
    let mut db = profile()?;
    let tx = db.transaction()?;
    let q = "安全评价报告";
    let t=DAY*10;
    for (step,id) in [1,2,3,1,2,3,2,3,1,1].into_iter().enumerate() {
        record_at(&tx,q,id,None,t+step as i64*BURST,true)?;
    }
    let uncertain=lookup_at(&tx,q,t+10*BURST,true)?;
    assert!(uncertain[&1]<=4.);
    assert!(uncertain[&2]>1.4);
    record_at(&tx,q,1,None,t+10*BURST,true)?;
    let stable=lookup_at(&tx,q,t+11*BURST,true)?;
    assert!(stable[&1]>4.);
    assert!(stable[&2]<=1.4);
    let before=lookup_at(&tx,q,t+11*BURST,true)?;
    record_at(&tx,q,1,None,t-DAY,true)?;
    assert_eq!(lookup_at(&tx,q,t+11*BURST,true)?,before);
    assert!(lookup_at(&tx,q,t-DAY,true)?.is_empty());
    assert!(lookup_at(&tx,"安全评价",t-DAY,true)?.is_empty());
    Ok(())
}
