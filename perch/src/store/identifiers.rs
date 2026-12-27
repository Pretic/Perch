//! v26 adds only terminal pairs. Never mix different posting streams.
//! A fresh index or "clear text" uses v26 immediately. Manual compaction may
//! rebuild just this derived table from the local catalog, in one transaction.
use super::*;

pub(super) fn compact_format(db: &Connection) -> Result<bool> {
    Ok(version(db)? == SCHEMA_VERSION)
}

pub(super) fn version(db: &Connection) -> Result<i64> {
    let version: i64 = db
        .prepare_cached("PRAGMA user_version")?
        .query_row([], |r| r.get(0))?;
    ensure!(
        matches!(version, SPAN_VERSION | COMPACT_VERSION | SCHEMA_VERSION),
        "未知的编号索引格式"
    );
    Ok(version)
}

pub(super) fn verify(db: &Connection, version: i64) -> Result<()> {
    let sql: String = db.query_row(
        "SELECT sql FROM sqlite_schema WHERE type='table' AND name='tri'",
        [],
        |r| r.get(0),
    )?;
    let expected = if version >= COMPACT_VERSION {
        "tokenize='ascii tokenchars ''-_+./'''"
    } else {
        "tokenize='trigram'"
    };
    ensure!(
        sql.contains(expected) && (sql.contains("columnsize=1") == (version == SCHEMA_VERSION)),
        "编号索引格式与资料库版本不匹配，已停止写入"
    );
    Ok(())
}

// Only after a confirmed clear or as part of an atomic rebuild.
pub(super) fn replace_empty(tx: &Connection) -> Result<()> {
    ensure!(!tx.is_autocommit(), "编号索引需要写事务");
    tx.execute_batch("DROP TRIGGER remove_tri;
        DROP TABLE tri;
        CREATE INDEX IF NOT EXISTS search_titles ON docs(length(name),mt DESC,id,name);
        CREATE VIRTUAL TABLE tri USING fts5(grams,content='',contentless_delete=1,detail=none,columnsize=1,tokenize='ascii tokenchars ''-_+./''');
        CREATE TRIGGER remove_tri BEFORE DELETE ON c BEGIN DELETE FROM tri WHERE rowid=old.id; END;")?;
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    verify(tx, SCHEMA_VERSION)
}

pub(super) fn repack(db: &mut Connection, mut stopped: impl FnMut() -> bool) -> Result<()> {
    if compact_format(db)? {
        return Ok(());
    }
    ensure!(!stopped(), "整理已取消");
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if compact_format(&tx)? {
        return Ok(());
    }
    verify(&tx, version(&tx)?)?;
    replace_empty(&tx)?;
    {
        let mut inserter = tx.prepare("INSERT INTO tri(rowid,grams) VALUES(?,?)")?;
        let mut source = tx.prepare("SELECT id,body,h FROM readable ORDER BY id")?;
        let mut rows = source.query([])?;
        let mut scratch = String::new();
        while let Some(row) = rows.next()? {
            ensure!(!stopped(), "整理已取消");
            let text = decode(row.get_ref(1)?)?;
            ensure!(
                row.get_ref(2)?.as_blob()? == &Sha256::digest(text.as_bytes())[..16],
                "正文与原校验值不一致，已停止更新编号索引"
            );
            perch_index::index_with_pairs(&mut inserter, row.get(0)?, &text, &mut scratch)?;
        }
    }
    ensure!(!stopped(), "整理已取消");
    tx.execute_batch("INSERT INTO tri(tri) VALUES('integrity-check')")?;
    ensure!(!stopped(), "整理已取消");
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn old_db() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("PRAGMA foreign_keys=ON;")?;
        init(&db)?;
        db.execute_batch("DROP TRIGGER remove_tri; DROP TABLE tri;
            CREATE VIRTUAL TABLE tri USING fts5(grams,content='',contentless_delete=1,detail=none,tokenize='trigram');
            CREATE TRIGGER remove_tri BEFORE DELETE ON c BEGIN DELETE FROM tri WHERE rowid=old.id; END;
            PRAGMA user_version=24; INSERT INTO roots(path,sem) VALUES('r',1);")?;
        init(&db)?;
        for i in 0..5 {
            put(
                &mut Prepared::default(),
                &db,
                "r",
                &format!("r/{i}.doc"),
                1,
                200,
                "",
                |emit| {
                    emit("页 1".into(), format!("文本 ABC-10/02 1234+_9 支线 {i}"))?;
                    emit(
                        "页 2".into(),
                        "中文重复段共同存储，第二页编码 ABC-10/03 文件编号 1234+_9".repeat(12),
                    )
                },
            )?;
        }
        db.execute_batch("INSERT INTO vec SELECT id,d,zeroblob(256) FROM c; DELETE FROM jobs;")?;
        Ok(db)
    }

    fn hits(db: &Connection) -> Result<Vec<i64>> {
        let mut stmt =
            db.prepare_cached("SELECT rowid FROM tri WHERE tri MATCH ? ORDER BY rowid")?;
        let result = stmt
            .query_map([identifier_query("AbC-10/03 1234+_9")], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        Ok(result)
    }

    #[test]
    fn repack_preserves_vectors_hits_triggers_and_locations() -> Result<()> {
        let mut db = old_db()?;
        let before = hits(&db)?;
        assert_eq!(before, [2, 4, 6, 8, 10]);
        let mut n = 0;
        assert!(repack(&mut db, || {
            n += 1;
            n == 5
        })
        .is_err());
        assert_eq!(n, 5);
        assert!(!compact_format(&db)?);
        assert_eq!(hits(&db)?, before);
        repack(&mut db, || false)?;
        init(&db)?;
        assert!(compact_format(&db)?);
        assert_eq!(hits(&db)?, before);
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM vec JOIN c USING(id) WHERE c.loc='页 2'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            5
        );
        repack(&mut db, || panic!("already compact"))?;
        db.execute("DELETE FROM docs WHERE id=1", [])?;
        assert_eq!(hits(&db)?, before[1..]);
        Ok(())
    }

    #[test]
    fn decodable_but_changed_source_aborts_repack() -> Result<()> {
        let mut db = old_db()?;
        let before = hits(&db)?;
        db.execute("UPDATE c SET body='修改后 ABC-10/99' WHERE id=5", [])?;
        let err = repack(&mut db, || false).unwrap_err();
        assert!(err.to_string().contains("校验值"));
        assert!(!compact_format(&db)?);
        assert_eq!(hits(&db)?, before);
        Ok(())
    }

    #[test]
    fn damaged_source_rolls_back_and_confirmed_reset_switches_format() -> Result<()> {
        let mut db = old_db()?;
        let before = hits(&db)?;
        db.execute_batch("UPDATE c SET body=x'010203' WHERE id=5;")?;
        assert!(repack(&mut db, || false).is_err());
        assert!(!compact_format(&db)?);
        assert_eq!(hits(&db)?, before);
        let tx = db.transaction()?;
        clear_text(&tx)?;
        tx.commit()?;
        assert!(compact_format(&db)?);
        assert!(hits(&db)?.is_empty());
        init(&db)?;
        db.pragma_update(None, "user_version", SPAN_VERSION)?;
        assert!(init(&db).is_err());
        Ok(())
    }
}
