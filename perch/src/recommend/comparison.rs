//! Optional paired comparison after a successful local file open. Keep
//! counters only, never a sequence of impressions, timestamps, paths or terms.
use super::*;
const KEY: &str = "choiceStats47";

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
struct Counts {
    opens: u64,
    top1: u64,
    top5: u64,
    baseline_top1: u64,
    baseline_top5: u64,
    up: u64,
    down: u64,
    gained: u64,
    lost: u64,
    // Counters pre-dating project isolation remain valid but are not
    // retroactively counted toward the project-only denominator.
    project_opens: u64,
    project_up: u64,
    project_down: u64,
    project_top1: u64,
    without_project_top1: u64,
    project_top5: u64,
    without_project_top5: u64,
    project_gained: u64,
    project_lost: u64,
}
// Old builds deserialize KEY strictly. Keep the optional diagnostic buckets
// separate so both forward and backward reads preserve historical totals.
const GROUPS: &str = "choiceSignals51";
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
struct Bucket {
    opens: u64,
    up: u64,
    down: u64,
    first: u64,
    before_first: u64,
    five: u64,
    before_five: u64,
}
type Groups = [Bucket; 4];

pub(crate) fn get(db: &Connection) -> Result<Value> {
    let mut result = serde_json::to_value(store::pref::<Counts>(db, KEY)?)?;
    let groups = store::pref::<Groups>(db, GROUPS).unwrap_or_default();
    if groups.iter().any(|g| g.opens > 0) {
        let [same, confirmed, work, returned] = groups;
        result["scenes"] =
            json!({"same":same,"confirmed":confirmed,"work":work,"returned":returned});
    }
    Ok(result)
}
pub(super) fn clear(db: &Connection) -> Result<()> {
    db.execute("DELETE FROM prefs WHERE k IN (?,?)", [KEY, GROUPS])?;
    Ok(())
}
pub(super) fn opened(db: &Connection, request: &Value) -> Result<()> {
    let rank = |field: &str| request[field].as_u64().filter(|v| (1..=32).contains(v));
    let (Some(seen), Some(base)) = (rank("choiceSeen"), rank("choiceBase")) else {
        return Ok(());
    };
    let mut c: Counts = store::pref(db, KEY)?;
    let add = |n: &mut u64, v: u64| *n = n.saturating_add(v);
    add(&mut c.opens, 1);
    add(&mut c.top1, u64::from(seen == 1));
    add(&mut c.top5, u64::from(seen <= 5));
    add(&mut c.baseline_top1, u64::from(base == 1));
    add(&mut c.baseline_top5, u64::from(base <= 5));
    add(&mut c.up, u64::from(seen < base));
    add(&mut c.down, u64::from(seen > base));
    add(&mut c.gained, base.saturating_sub(seen));
    add(&mut c.lost, seen.saturating_sub(base));
    if let Some(without) = rank("choiceWithoutProject") {
        // Classify the query state, not just positive matches. A person
        // who picked an unrelated file must also contribute to the denominator.
        if let Some(i) = request["choiceSignal"].as_u64().filter(|&v| v < 4) {
            let mut groups = store::pref::<Groups>(db, GROUPS).unwrap_or_default();
            let b = &mut groups[i as usize];
            add(&mut b.opens, 1);
            add(&mut b.up, u64::from(seen < without));
            add(&mut b.down, u64::from(seen > without));
            add(&mut b.first, u64::from(seen == 1));
            add(&mut b.before_first, u64::from(without == 1));
            add(&mut b.five, u64::from(seen <= 5));
            add(&mut b.before_five, u64::from(without <= 5));
            store::set(db, GROUPS, &groups)?;
        }
        add(&mut c.project_opens, 1);
        add(&mut c.project_up, u64::from(seen < without));
        add(&mut c.project_down, u64::from(seen > without));
        add(&mut c.project_top1, u64::from(seen == 1));
        add(&mut c.without_project_top1, u64::from(without == 1));
        add(&mut c.project_top5, u64::from(seen <= 5));
        add(&mut c.without_project_top5, u64::from(without <= 5));
        add(&mut c.project_gained, without.saturating_sub(seen));
        add(&mut c.project_lost, seen.saturating_sub(without));
    }
    store::set(db, KEY, &c)
}

#[test]
fn prior_totals_are_kept_and_project_measurements_use_new_opens_only() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch("CREATE TABLE prefs(k TEXT PRIMARY KEY, v TEXT)")?;
    store::set(
        &db,
        KEY,
        &json!({"opens":5,"top1":1,"top5":3,"baselineTop1":0,"baselineTop5":2,
         "up":3,"down":1,"gained":6,"lost":1}),
    )?;
    opened(
        &db,
        &json!({"choiceBase":23,"choiceSeen":1,"choiceWithoutProject":9,
         "rankQuery":"机密查询","expectedPath":"不可外发"}),
    )?;
    opened(
        &db,
        &json!({"choiceBase":7,"choiceSeen":5,"choiceWithoutProject":1}),
    )?;
    opened(
        &db,
        &json!({"choiceBase":3,"choiceSeen":3,"choiceWithoutProject":99}),
    )?;
    let c = get(&db)?;
    assert_eq!(c["opens"], 8);
    assert_eq!(c["top1"], 2);
    assert_eq!(c["projectOpens"], 2);
    assert_eq!(c["projectUp"], 1);
    assert_eq!(c["projectDown"], 1);
    assert_eq!(c["projectGained"], 8);
    assert_eq!(c["projectLost"], 4);
    assert_eq!(c["projectTop5"], 2);
    assert_eq!(c["withoutProjectTop5"], 1);
    assert!(c.as_object().unwrap().values().all(Value::is_u64));
    clear(&db)?;
    assert_eq!(get(&db)?["projectOpens"], 0);
    Ok(())
}

#[test]
fn scene_metrics_are_fixed_aggregates_and_erase_with_choices() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch("CREATE TABLE prefs(k TEXT PRIMARY KEY, v TEXT)")?;
    for i in 0..4 {
        for (seen, without) in [(1, 11), (8, 1), (2, 2)] {
            opened(
                &db,
                &json!({"choiceBase":9,"choiceSeen":seen,"choiceWithoutProject":without,
              "choiceSignal":i,"rankQuery":"private","expectedPath":"never-persist","stamp":123456789}),
            )?;
        }
    }
    for invalid in [json!(4), json!(-1), json!("0"), json!(null)] {
        opened(
            &db,
            &json!({"choiceBase":9,"choiceSeen":2,"choiceWithoutProject":1,"choiceSignal":invalid}),
        )?;
    }
    let stats = get(&db)?;
    assert_eq!(stats["projectOpens"], 16);
    for name in ["same", "confirmed", "work", "returned"] {
        assert_eq!(
            stats["scenes"][name],
            json!({"opens":3,"up":1,"down":1,"first":1,"beforeFirst":1,"five":2,"beforeFive":2})
        );
    }
    let contents: String =
        db.query_row("SELECT group_concat(v) FROM prefs", [], |row| row.get(0))?;
    assert!(
        !contents.contains("private")
            && !contents.contains("never-persist")
            && !contents.contains("123456789")
    );
    clear(&db)?;
    assert!(get(&db)?.get("scenes").is_none());
    assert_eq!(get(&db)?["opens"], 0);
    Ok(())
}
