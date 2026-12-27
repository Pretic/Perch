//! Read detailed dbstat only when asked. Idle work is bounded, never
//! rewrites the whole database, never touches source documents.
use super::*;
#[derive(Default)]
pub(super) struct State {
    last: Mutex<String>,
    recent: Mutex<(Option<Instant>, Option<Instant>)>,
    inspect: Mutex<()>,
}
impl State {
    pub fn touch(&self) {
        self.recent.lock().unwrap().0 = Some(Instant::now())
    }
    pub fn last(&self) -> String {
        self.last.lock().unwrap().clone()
    }
}
fn stats(db: &Connection) -> Result<(i64, i64, i64, i64)> {
    Ok(db.query_row("SELECT page_size,page_count,freelist_count,auto_vacuum FROM pragma_page_size,pragma_page_count,pragma_freelist_count,pragma_auto_vacuum",[],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?)
}
/// Page totals, including B-tree overhead. These subdivide groups 1, 2, 3;
/// never add them a second time when calculating the overall footprint.
#[derive(Default, serde::Serialize)]
struct Breakdown {
    chunks: i64,
    shared: i64,
    templates: i64,
    metadata: i64,
    terms: i64,
    identifiers: i64,
    vectors: i64,
    briefs: i64,
    queue: i64,
}
fn usage(db: &Connection) -> Result<([i64; 6], Breakdown)> {
    let mut groups = [0i64; 6];
    let mut b = Breakdown::default();
    // One aggregate dbstat traversal. Resolve secondary indexes to their
    // owning table, but separate the chunk payload B-tree from its indexes.
    let mut scan = db.prepare(
        "SELECT coalesce(s.tbl_name,d.name), d.pgsize, d.name
         FROM dbstat d LEFT JOIN sqlite_schema s ON s.name=d.name WHERE d.aggregate=TRUE",
    )?;
    let mut rows = scan.query([])?;
    while let Some(row) = rows.next()? {
        let t = row.get_ref(0)?.as_str()?;
        let bytes = row.get::<_, i64>(1)?;
        let (group, field) = match t {
            "entries" | "roots" | "active" | "launch_usage" => (0, None),
            x if x.starts_with("ntfs_") => (0, None),
            "c" if row.get_ref(2)?.as_str()? == "c" => (1, Some(&mut b.chunks)),
            "shared_body" => (1, Some(&mut b.shared)),
            "form_base" | "form_patch" | "sqlite_autoindex_form_base_1" => {
                (1, Some(&mut b.templates))
            }
            "c" | "docs" | "dup_hash" => (1, Some(&mut b.metadata)),
            x if x.starts_with("ft_") => (2, Some(&mut b.terms)),
            x if x.starts_with("tri_") => (2, Some(&mut b.identifiers)),
            "vec" => (3, Some(&mut b.vectors)),
            "brief" => (3, Some(&mut b.briefs)),
            "jobs" | "fast_queue" => (3, Some(&mut b.queue)),
            x if x.starts_with("ocr_") => (4, None),
            _ => (5, None),
        };
        groups[group] += bytes;
        if let Some(field) = field {
            *field += bytes;
        }
    }
    Ok((groups, b))
}
pub(super) fn inspect(a: &App, db: &Connection) -> Result<Value> {
    let _guard = a
        .care
        .inspect
        .try_lock()
        .map_err(|_| anyhow::anyhow!("正在分析索引，请稍候"))?;
    let tx = db.unchecked_transaction()?;
    let (page, count, free, mode) = stats(&tx)?;
    let (mut groups, breakdown) = usage(&tx)?;
    let schema: i64 = tx.pragma_query_value(None,"user_version",|r|r.get(0))?;
    let extra = ((count - free) * page - groups.iter().sum::<i64>()).max(0);
    groups[5] += extra;
    let dup = duplicates::summary(&tx)?;
    tx.commit()?;
    let mut path = a.path.as_os_str().to_owned();
    path.push("-wal");
    let wal = fs::metadata(path).map_or(0, |f| f.len());
    Ok(
        json!({"schema":schema,"groups":groups,"breakdown":breakdown,"total":page*count,"free":free*page,"incremental":mode==2,"wal":wal,"duplicates":dup}),
    )
}
fn step(db: &Connection, min_free: i64) -> Result<i64> {
    let (page, count, free, mode) = stats(db)?;
    if mode != 2 || free * page < min_free || free * 20 < count {
        return Ok(0);
    }
    // Execute to completion: incremental_vacuum can return one row per page.
    let mut stmt = db.prepare("PRAGMA incremental_vacuum(256)")?;
    let mut rows = stmt.query([])?;
    while rows.next()?.is_some() {}
    let now = stats(db)?.1;
    Ok((count - now).max(0) * page)
}
pub(super) fn idle(a: &App, db: &Connection) {
    if a.blocked() || a.yield_index() || !a.settings.lock().unwrap().auto_care {
        return;
    }
    {
        let mut tm = a.care.recent.lock().unwrap();
        if tm.0.get_or_insert_with(Instant::now).elapsed() < Duration::from_secs(60)
            || tm.1.is_some_and(|t| t.elapsed() < Duration::from_secs(300))
        {
            return;
        }
        if scanner::on_battery() || a.recognition.status()["active"] == true {
            return;
        }
        tm.1 = Some(Instant::now());
    }
    let Ok(_guard) = a.config_lock.try_lock() else {
        return;
    };
    if db.busy_timeout(Duration::from_millis(70)).is_err() {
        return;
    }
    let reclaimed = step(db, 8 * 1024 * 1024).unwrap_or(0);
    let _ = db.execute_batch(
        "PRAGMA wal_checkpoint(PASSIVE); PRAGMA analysis_limit=180; PRAGMA optimize;",
    );
    let _ = db.busy_timeout(Duration::from_secs(15));
    if reclaimed > 0 {
        *a.care.last.lock().unwrap() = format!("上次自动整理回收了 {} KiB", reclaimed / 1024)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detail_reconciles_with_existing_groups_and_physical_pages() -> Result<()> {
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        db.execute("INSERT INTO roots(path,sem) VALUES('docs',1)", [])?;
        let chunks = (0..80)
            .map(|n| (n.to_string(), format!("预算书编号 AX-{n:05} 竣工验收")))
            .collect::<Vec<_>>();
        store::insert(&db, "docs", "docs/A.txt", 1, 1024, &chunks, "")?;
        let (groups, b) = usage(&db)?;
        assert_eq!(groups[1], b.chunks + b.shared + b.templates + b.metadata);
        assert_eq!(groups[2], b.terms + b.identifiers);
        assert_eq!(groups[3], b.vectors + b.briefs + b.queue);
        let bytes = |clause: &str| -> rusqlite::Result<i64> {
            db.query_row(
                &format!("SELECT sum(pgsize) FROM dbstat WHERE {clause}"),
                [],
                |r| r.get(0),
            )
        };
        assert_eq!(b.chunks, bytes("name='c'")?);
        assert_eq!(b.shared, bytes("name='shared_body'")?);
        assert_eq!(b.terms, bytes("name GLOB 'ft_*'")?);
        assert_eq!(b.identifiers, bytes("name GLOB 'tri_*'")?);
        assert_eq!(b.vectors, bytes("name='vec'")?);
        assert_eq!(b.briefs, bytes("name IN ('brief','bh')")?);
        assert_eq!(b.queue, bytes("name IN ('jobs','fast_queue')")?);
        assert_eq!(groups.iter().sum::<i64>(), bytes("1")?);
        Ok(())
    }
    #[test]
    fn bounded_cleaning_preserves_live_rows() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("PRAGMA auto_vacuum=INCREMENTAL; CREATE TABLE test(v BLOB); INSERT INTO test VALUES(zeroblob(4000000)),('live');DELETE FROM test WHERE typeof(v)='blob';")?;
        let pre = stats(&db)?;
        assert!(pre.2 > 256);
        assert_eq!(step(&db, 100_000_000)?, 0);
        assert!(step(&db, 1)? > 0);
        assert!(pre.2 - stats(&db)?.2 <= 256);
        assert_eq!(
            db.query_row("SELECT v FROM test", [], |r| r.get::<_, String>(0))?,
            "live"
        );
        assert_eq!(
            db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
            "ok"
        );
        Ok(())
    }
}
