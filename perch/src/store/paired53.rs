//! End-to-end storage comparison on independent synthetic chunks. No user data.
use super::*;
use std::time::Instant;

fn text(i: usize) -> String {
    let mut x = i as u64 + 139;
    let terms:Vec<_>="评审 基建 文档 站点 计划 合同 总结 支付 归档 材料 日期 运营 报告 本月 审核 数据 信息 区域 项目 负责人 人员 清单 抽检 成果 维修 备品 台账 费用 考核 项目部 质量 档案 复核 排班 办公 调度 目标 任务 进度 阶段 行动 指标 培训 试点 技术 服务 情况 过程 说明 报表 设备".split_whitespace().collect();
    let mut s = format!("接口编号 PD-{i:06}/X.05+V_4，");
    for k in 0..[25, 39, 72, 140][i % 4] {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        s.push_str(terms[x as usize % terms.len()]);
        if k % 11 == 10 {
            s.push_str(&format!("{}件。", x % 40000));
        } else if k % 4 == 3 {
            s.push('，');
        }
    }
    s
}

fn trial(modern: bool, items: &[String]) -> Result<(usize, usize)> {
    let mut db = Connection::open_in_memory()?;
    db.execute_batch("PRAGMA foreign_keys=ON;")?;
    init(&db)?;
    if !modern {
        db.execute_batch("DROP TRIGGER remove_tri; DROP TABLE tri;
            CREATE VIRTUAL TABLE tri USING fts5(grams,content='',contentless_delete=1,detail=none,tokenize='trigram');
            CREATE TRIGGER remove_tri BEFORE DELETE ON c BEGIN DELETE FROM tri WHERE rowid=old.id; END;
            PRAGMA user_version=24;")?;
        init(&db)?;
    }
    db.execute_batch("INSERT INTO roots(path,sem) VALUES('r',2);")?;
    let timer = Instant::now();
    for (b, batch) in items.chunks(256).enumerate() {
        let tx = db.transaction()?;
        let mut cache = Prepared::default();
        for (i, doc) in batch.chunks(16).enumerate() {
            put_sized(
                &mut cache,
                &tx,
                "r",
                &format!("r/组{}.txt", b * 16 + i),
                1,
                10000,
                "",
                Some(doc.len()),
                |emit| {
                    for (pos, s) in doc.iter().enumerate() {
                        emit(format!("段{pos}"), s.clone())?;
                    }
                    Ok(())
                },
            )?;
        }
        tx.commit()?;
    }
    db.execute_batch(
        "INSERT INTO ft(ft) VALUES('optimize'); INSERT INTO tri(tri) VALUES('optimize');",
    )?;
    let ms = timer.elapsed().as_millis();
    let bytes: usize = db.query_row(
        "SELECT sum(pgsize) FROM dbstat WHERE aggregate=1",
        [],
        |r| r.get(0),
    )?;
    let mut by_id = db.prepare("SELECT pos,loc,body FROM readable WHERE id=?")?;
    let mut packed = 0;
    let mut check = BodyCheck::default();
    let timer = Instant::now();
    for j in 0..items.len() {
        let i = (j * 7907) % items.len();
        let mut rows = by_id.query([i + 1])?;
        let row = rows.next()?.unwrap();
        let v = row.get_ref(2)?;
        assert_eq!(row.get::<_, usize>(0)?, i % 16);
        assert_eq!(row.get::<_, String>(1)?, format!("段{}", i % 16));
        if v.as_blob().is_ok_and(perch_index::packing::encoded) {
            packed += 1;
        }
        assert_eq!(decode(v)?, items[i]);
        assert!(check.matches(v, &items[i])?);
    }
    let verify = timer.elapsed().as_millis();
    let mut ids = db.prepare("SELECT rowid FROM tri WHERE tri MATCH ? ORDER BY rowid")?;
    for i in (0..items.len()).step_by(17) {
        let mut hit = false;
        for r in ids.query_map([identifier_query(&format!("PD-{i:06}/X.05+V_4"))], |r| {
            r.get::<_, usize>(0)
        })? {
            hit |= r? == i + 1;
        }
        assert!(hit);
    }
    eprintln!("modern={modern} rows={} dictionary={packed} dbstat={bytes} build_ms={ms} decode_and_compare_ms={verify}",items.len());
    Ok((bytes, packed))
}

#[test]
#[ignore = "explicit paired storage replay, no user data"]
fn paired_storage_53() -> Result<()> {
    let items: Vec<_> = (0..16384).map(text).collect();
    let reverse = std::env::var_os("REVERSE").is_some();
    let mut a = trial(reverse, &items)?;
    let mut b = trial(!reverse, &items)?;
    if reverse {
        std::mem::swap(&mut a, &mut b);
    }
    assert_eq!(a.1, 0);
    assert!(b.1 > 0 && b.0 < a.0);
    Ok(())
}
