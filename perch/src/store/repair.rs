//! Repair only a missing derived summary. Never infer a missing source chunk.
//! Re-check the live job under the writer lock since the user may have just
//! changed the mode or removed the directory.
use super::*;

pub(super) fn missing(db: &mut Connection, id: i64, mode: i64) -> Result<Option<String>> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let row = tx
        .query_row(
            "SELECT d.id,d.path,d.n,c.pos FROM jobs j JOIN c ON j.id=c.id
        JOIN docs d ON d.id=c.d JOIN roots r ON r.path=d.root WHERE j.id=? AND r.sem=?",
            params![id, mode],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, usize>(2)?,
                    r.get::<_, usize>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((doc, path, n, pos)) = row else {
        return Ok(None);
    };
    ensure!(
        mode == 2 && pos == 0 && n > 0,
        "语义输入缺失，请重建对应目录的正文索引"
    );
    if let Some(existing) = tx
        .query_row("SELECT body FROM brief WHERE id=?", [id], |r| {
            decode(r.get_ref(0)?)
        })
        .optional()?
    {
        return Ok(Some(existing));
    }
    let mut summary = String::with_capacity(320);
    summary.extend(
        Path::new(&path)
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .chars()
            .take(32),
    );
    summary.push(' ');
    let mut previous = None;
    // Sample at most four indexed rows, exactly as put_sized does. Validate
    // each body against the stored chunk digest before deriving new text.
    for j in [0, n / 3, n.saturating_mul(2) / 3, n - 1] {
        if previous == Some(j) {
            continue;
        }
        previous = Some(j);
        let (text, h) = tx
            .query_row(
                "SELECT body,h FROM readable WHERE d=? AND pos=?",
                params![doc, j],
                |r| Ok((decode(r.get_ref(0)?)?, r.get::<_, Vec<u8>>(1)?)),
            )
            .context("无法恢复语义摘要，请重建对应目录的正文索引")?;
        ensure!(
            h == &Sha256::digest(text.as_bytes())[..16],
            "正文校验失败，请重建对应目录的正文索引"
        );
        if j == 0 {
            summary.extend(
                text.split_whitespace()
                    .flat_map(str::chars)
                    .take(if n == 1 { 72 } else { 32 }),
            );
        } else {
            append_sample(&mut summary, &text);
        }
    }
    let digest = Sha256::digest(summary.as_bytes());
    tx.execute(
        "INSERT INTO brief(id,h,body) VALUES(?,?,?)",
        params![id, &digest[..16], summary],
    )?;
    tx.commit()?;
    Ok(Some(summary))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restore_original_summary_without_reopening_files() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        init(&db)?;
        db.execute_batch("PRAGMA foreign_keys=ON; INSERT INTO roots(path,sem) VALUES('r',2);")?;
        for n in 1..=19 {
            let mut cache = Prepared::default();
            put_sized(
                &mut cache,
                &db,
                "r",
                "r/稿件 预算2026.doc",
                2,
                192,
                "",
                Some(n),
                |emit| {
                    for i in 0..n {
                        emit(
                            format!("页{i}"),
                            format!("{i} 设备 复核 𠀚 概算\\资料分布\t 07-6 编号，").repeat(5),
                        )?;
                    }
                    Ok(())
                },
            )?;
            let (id, old, hash) = db.query_row("SELECT id,body,h FROM brief", [], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    decode(r.get_ref(1)?)?,
                    r.get::<_, Vec<u8>>(2)?,
                ))
            })?;
            db.execute("DELETE FROM brief", [])?;
            let (batch, _) = next_batch_budget(&mut db, 1)?;
            assert_eq!(batch, [(id, 2, old)]);
            assert_eq!(
                db.query_row("SELECT h FROM brief WHERE id=?", [id], |r| r
                    .get::<_, Vec<u8>>(0))?,
                hash
            );
            assert!(missing(&mut db, id, 1)?.is_none());
        }
        db.execute_batch("DELETE FROM brief; UPDATE c SET h=zeroblob(16) WHERE pos=0")?;
        assert!(next_batch_budget(&mut db, 1).is_err());
        assert_eq!(
            db.query_row("SELECT count(*) FROM brief", [], |r| r.get::<_, i64>(0))?,
            0
        );
        Ok(())
    }
}
