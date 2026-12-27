//! A bounded page of unresolved OCR and extraction failures, read on demand.
use super::*;

// Keep the same size policy for the status badge and the inspection list.
const OCR: &str = "FROM ocr_runs o JOIN entries e ON e.id=o.e
    WHERE o.err!='' AND (e.sz<=50*1048576 OR NOT EXISTS(
        SELECT 1 FROM body_limits b WHERE b.ext=e.ext AND e.sz>b.max_bytes))";
const DOCS: &str = "FROM selected_docs WHERE err!=''";
const PAGE_SIZE: i64 = 10;

pub(super) fn ocr_count(db: &Connection) -> Result<i64> {
    Ok(db.query_row(&format!("SELECT count(*) {OCR}"), [], |r| r.get(0))?)
}

pub(super) fn page(db: &mut Connection, req: &Value) -> Result<Value> {
    // One WAL snapshot, so clearing failed OCR runs or adding documents
    // concurrently cannot split a page across different database versions.
    let tx = db.transaction()?;
    let ocr = ocr_count(&tx)?;
    let all: i64 = tx.query_row(&format!("SELECT count(*) {DOCS}"), [], |r| r.get(0))?;
    // Only static predicates reach SQLite, with the same scope as the badge.
    let (where_doc, include_ocr) = match req["group"].as_str().unwrap_or("") {
        "legacy" => (" AND ext IN ('doc','xls','ppt','dot','xlt','pot','pps','rtf')",false),
        "office" => (" AND ext IN ('wps','et','dps','wpt','ett','dpt','docx','docm','dotx','dotm','xlsx','xlsm','xltx','xltm','pptx','pptm','ppsx','ppsm','potx','potm')",false),
        "fixed" => (" AND ext IN ('pdf','ofd')",false),
        "encrypted" => (" AND (err LIKE '%已加密%' OR err LIKE '%需要密码%')",false),
        "scan" => (" AND (err LIKE '%扫描件%' OR err LIKE '%没有可提取的文字%')",false),
        "ocr" => (" AND 0",true),
        "" => ("",true),
        _ => bail!("无法识别待检查分组"),
    };
    let all_count=all+ocr;
    let ocr=if include_ocr {ocr} else {0};
    let docs=if where_doc.is_empty() {all} else {
        tx.query_row(&format!("SELECT count(*) {DOCS}{where_doc}"), [], |r| r.get(0))?
    };
    let total = docs + ocr;
    let pages = ((total + PAGE_SIZE - 1) / PAGE_SIZE).max(1);
    let page = req["page"].as_i64().unwrap_or(1).clamp(1, pages);
    let start = (page - 1) * PAGE_SIZE;
    let mut items = Vec::new();

    // Use the two sparse failure indexes directly, in stable ID order.
    // A page at the source boundary may include a few rows from each.
    for (query, offset, count) in [
        (
            format!("SELECT e.path,'OCR · '||o.err {OCR} ORDER BY o.e"),
            start,
            ocr,
        ),
        (
            format!("SELECT path,err {DOCS}{where_doc} ORDER BY id"),
            (start - ocr).max(0),
            docs,
        ),
    ] {
        let limit = PAGE_SIZE - items.len() as i64;
        if limit == 0 || offset >= count {
            continue;
        }
        let mut st = tx.prepare(&format!("{query} LIMIT ? OFFSET ?"))?;
        let mut rows = st.query(params![limit, offset])?;
        while let Some(row) = rows.next()? {
            items.push(json!({"path":row.get::<_,String>(0)?,"error":row.get::<_,String>(1)?}));
        }
    }
    tx.commit()?;
    Ok(json!({"items":items,"allCount":all_count,"total":total,"page":page,"pages":pages,"start":start}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_list_is_reachable_and_shrinking_pages_are_clamped() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        store::init(&db)?;
        db.execute_batch(
            "
            INSERT INTO roots(path) VALUES('r');
            WITH RECURSIVE seq(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM seq WHERE x<708)
            INSERT INTO docs(id,root,path,name,kind,ext,sz,n,err)
            SELECT x,'r','file'||x,'test','pdf','pdf',1,0,'failed' FROM seq;
            INSERT INTO entries(id,root,path,name,kind,ext,mt,sz,pinyin,initials) VALUES
                 (1,'r','photo','photo','image','png',1,1,'',''),
                 (2,'r','scan','scan','image','png',1,1,'',''),
                 (3,'r','big','big','image','png',1,800000000,'','');
            INSERT OR REPLACE INTO body_limits VALUES('png',52428800);
            INSERT INTO ocr_runs(e,stamp,err) VALUES(1,'a','read'),(2,'b','read'),(3,'c','size');
            UPDATE docs SET err='' WHERE id=100;
            UPDATE docs SET ext='unselected' WHERE id=200;
        ",
        )?;
        let mut files = vec![];
        for n in 1..=71 {
            let data = page(&mut db, &json!({"page":n}))?;
            assert_eq!(data["total"], 708);
            assert_eq!(data["pages"], 71);
            assert_eq!(data["page"], n);
            let rows = data["items"].as_array().unwrap();
            assert_eq!(rows.len(), if n == 71 { 8 } else { 10 });
            files.extend(rows.iter().map(|r| r["path"].as_str().unwrap().to_owned()));
        }
        let mut expected = vec!["photo".to_owned(), "scan".to_owned()];
        expected.extend(
            (1..=708)
                .filter(|&n| n != 100 && n != 200)
                .map(|n| format!("file{n}")),
        );
        assert_eq!(files, expected);
        db.execute("UPDATE docs SET ext='xls', err='文件已加密' WHERE id BETWEEN 1 AND 13", [])?;
        for (filter,total) in [("legacy",13),("encrypted",13),("office",0),("ocr",2),("fixed",693)] {
            let result=page(&mut db,&json!({"page":2,"group":filter}))?;
            assert_eq!(result["total"],total);
            assert_eq!(result["allCount"],708);
        }
        assert!(page(&mut db,&json!({"group":"bogus"})).is_err());
        db.execute("DELETE FROM docs", [])?;
        let data = page(&mut db, &json!({"page":i64::MAX}))?;
        assert_eq!(data["page"], 1);
        assert_eq!(data["items"][0]["error"], "OCR · read");
        db.execute("DELETE FROM ocr_runs", [])?;
        let empty = page(&mut db, &json!({"page":-10}))?;
        assert_eq!(empty["items"], json!([]));
        assert_eq!(empty["total"], 0);
        Ok(())
    }
}
