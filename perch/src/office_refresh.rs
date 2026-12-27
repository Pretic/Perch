//! Reuse the existing durable refresh queue. Never clear the old index, jobs
//! or vectors here. Stage each new body before replacing a searchable snapshot.
use super::*;
const MARKER: &str = "officeReader54";
const OLD_MARKER: &str = "officeReader49";

fn queue(db: &Connection, root: Option<&str>) -> Result<usize> {
    // A failed/empty Office file and an old XML table with plain line labels
    // can be identified without opening the file. Silent omissions in otherwise
    // valid workbooks require an explicit re-read of the selected root.
    let select = " FROM selected_docs d WHERE d.root IN active AND
        d.ext IN ('doc','dot','rtf','docx','docm','dotx','dotm','wps','wpt',
          'xls','xlt','xlsx','xlsm','xltx','xltm','et','ett',
          'ppt','pps','pot','pptx','pptm','potx','potm','ppsx','ppsm','dps','dpt')";
    let sql = if root.is_some() {
        format!(
            "INSERT INTO office_cdata_refresh(d) SELECT d.id {select} AND d.root=?1
          ON CONFLICT(d) DO UPDATE SET retry_after=0 WHERE retry_after IS NOT -1"
        )
    } else {
        format!(
            "INSERT OR IGNORE INTO office_cdata_refresh(d) SELECT d.id {select}
          AND (d.err!='' OR d.n=0 OR (d.ext IN ('xls','xlt','et','ett') AND EXISTS(
             SELECT 1 FROM c WHERE c.d=d.id AND c.pos=0 AND c.loc GLOB '第 * 行*')))"
        )
    };
    Ok(if let Some(path) = root {
        db.execute(&sql, [path])?
    } else {
        db.execute(&sql, [])?
    })
}

pub(super) fn upgrade(db: &Connection) -> Result<()> {
    if store::pref::<bool>(db, MARKER)? {
        return Ok(());
    }
    let tx = rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
    if !store::pref::<bool>(&tx, MARKER)? {
        if !store::pref::<bool>(&tx, OLD_MARKER)? {
            queue(&tx, None)?;
            store::set(&tx, OLD_MARKER, &true)?;
        } else {
            // Do not make a whole-library re-read a prerequisite for upgrading.
            // Respect exclusions, the current size limits and scheduled retries.
            tx.execute_batch("INSERT INTO office_cdata_refresh(d)
                SELECT id FROM selected_docs WHERE root IN active
                AND ext IN ('doc','dot','xls','xlt','ppt','pps','pot','wps','et','dps')
                AND (n=0 OR err!='') AND instr(err,'加密')=0 AND instr(err,'密码')=0
                ON CONFLICT(d) DO UPDATE SET retry_after=0 WHERE retry_after IS NULL")?;
        }
        store::set(&tx, MARKER, &true)?;
    }
    tx.commit()?;
    Ok(())
}

pub(super) fn request(db: &mut Connection, path: &str) -> Result<usize> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    ensure!(
        !path.is_empty()
            && tx
                .prepare("SELECT 1 FROM active WHERE root=?")?
                .exists([path])?,
        "请先为这个目录启用全文或语义索引。"
    );
    let count = queue(&tx, Some(path))?;
    tx.commit()?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn from51_only_retry_in_scope_legacy_failures_once() -> Result<()> {
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        store::set(&db,OLD_MARKER,&true)?;
        db.execute_batch("INSERT INTO roots(path) VALUES('x'),('y');
          INSERT INTO active VALUES('x');
          DELETE FROM body_ext; INSERT INTO body_ext VALUES('doc'),('xls'),('et'),('dps'),('docx');
          INSERT INTO docs(id,root,path,name,ext,kind,mt,sz,n,err) VALUES
           (1,'x','x/a.doc','a.doc','doc','word',1,20,0,'格式异常'),
           (2,'x','x/b.et','b.et','et','excel',1,20,0,''),
           (3,'x','x/c.dps','c.dps','dps','ppt',1,20,1,''),
           (4,'x','x/d.docx','d.docx','docx','word',1,20,0,'错误'),
           (5,'x','x/e.xls','e.xls','xls','excel',1,20,0,'已加密'),
           (6,'y','y/f.doc','f.doc','doc','word',1,20,0,'格式异常'),
           (7,'x','x/g.ppt','g.ppt','ppt','ppt',1,20,0,'格式异常'),
           (8,'x','x/h.xls','h.xls','xls','excel',1,20,0,'已安排');
           INSERT INTO office_cdata_refresh VALUES(1,NULL),(8,1000000);")?;
        upgrade(&db)?;
        let rows:Vec<(i64,i64)>=db.prepare("SELECT d,retry_after FROM office_cdata_refresh ORDER BY d")?
            .query_map([],|row|Ok((row.get(0)?,row.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        assert_eq!(rows, [(1,0),(2,0),(8,1000000)]);
        db.execute("DELETE FROM office_cdata_refresh",[])?;
        upgrade(&db)?;
        assert!(!db.prepare("SELECT 1 FROM office_cdata_refresh")?.exists([])?);
        Ok(())
    }

    #[test]
    fn repair_respects_user_scope_and_keeps_working_text() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        store::init(&db)?;
        db.execute_batch(
            "INSERT INTO roots(path) VALUES('x'),('y'),('z');
            INSERT INTO active VALUES('x'),('y');
            DELETE FROM body_ext;
            INSERT INTO body_ext VALUES('xlsx'),('xls'),('pdf');
            INSERT OR REPLACE INTO body_limits VALUES('xlsx',52428800);
            INSERT INTO docs(id,root,path,name,ext,kind,mt,sz,n,err) VALUES
             (1,'x','x/alias.xlsx','alias.xlsx','xlsx','excel',1,100,2,''),
             (2,'x','x/empty.xlsx','empty.xlsx','xlsx','excel',1,100,0,'格式异常'),
             (3,'x','x/data.xls','data.xls','xls','excel',1,100,1,''),
             (4,'x','x/report.pdf','report.pdf','pdf','pdf',1,100,0,'no'),
             (5,'y','y/alias.xlsx','alias.xlsx','xlsx','excel',1,100,1,''),
             (6,'z','z/notactive.xlsx','notactive.xlsx','xlsx','excel',1,100,0,'bad'),
             (7,'x','x/skip.docx','skip.docx','docx','word',1,100,0,'bad'),
             (8,'x','x/large.xlsx','large.xlsx','xlsx','excel',1,52428801,0,'large');
            INSERT INTO c(d,pos,loc,body) VALUES(1,0,'Sheet 1','保留正文'),(3,0,'第 2 行','保留行');
        ",
        )?;
        let ids = |db: &Connection| -> Result<Vec<i64>> {
            let mut st = db.prepare("SELECT d FROM office_cdata_refresh ORDER BY d")?;
            let rows = st.query_map([], |r| r.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        };
        upgrade(&db)?;
        assert_eq!(ids(&db)?, vec![2, 3]);
        db.execute("DELETE FROM office_cdata_refresh", [])?;
        upgrade(&db)?;
        assert!(ids(&db)?.is_empty());
        assert!(request(&mut db, "z").is_err());
        assert!(request(&mut db, "x/..").is_err());
        db.execute("INSERT INTO office_cdata_refresh VALUES(2,-1)", [])?;
        assert_eq!(request(&mut db, "x")?, 2);
        assert_eq!(ids(&db)?, vec![1, 2, 3]);
        assert!(db
            .prepare("SELECT 1 FROM office_cdata_refresh WHERE d=2 AND retry_after=-1")?
            .exists([])?);
        assert!(db
            .prepare("SELECT 1 FROM c WHERE d=1 AND body='保留正文'")?
            .exists([])?);
        Ok(())
    }
}
