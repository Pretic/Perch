//! Same fixture and labels on each version. The source is never passed to
//! keyword() or used to create a user preference or a hidden folder filter.
use super::*;

#[test]
#[ignore = "19,200 live documents with distinct and ambiguous targets"]
fn contest52_paired() -> Result<()> {
    let db = Connection::open_in_memory()?;
    store::init(&db)?;
    db.execute_batch("BEGIN; INSERT INTO roots(path) VALUES('r');")?;
    let mut pending = store::Prepared::default();
    let mut tasks = vec![];
    // Each intent gets an equal set of opportunities in each position band.
    for t in 0..120 {
        let intent = t % 4;
        let a = ["支出", "节能", "审查", "消防", "变电", "线路"][t / 4 % 6];
        let b = ["计划", "预算", "范围", "目标", "职责"][t / 24];
        let q = match intent {
            0 => format!("{}", 62183 + t * 13),
            1 => format!("{a}{b}"),
            2 => format!("{a}编制{b}"),
            _ => format!("{a}验收{b}"),
        };
        let at = [0, 3, 17, 62, 82, 158][(7 * (t / 4) + 3) % 6];
        let mut target = 0;
        for k in 0..160 {
            let path = format!("r/资料库/区域{}/记录{t}-{k}.txt", k % 7);
            let text = match intent {
                0 if k == at => format!("指定台账流水号为{q}，见验证报告。"),
                0 if k % 2 == 0 => format!("历史流水号为{q}{k:03}，核查结论见表格。"),
                0 => format!("待查明细编号{k:03}{q}，见汇总附件。"),
                1 if k == at => format!("{q}：\n批准清单共分为三类。"),
                1 => format!("第{k}批次验收参见{q}栏目，执行情况按月抄送。"),
                2 if k == at => format!("财务部门负责组织{q}专项调查，明细见本年度第三季度附件。"),
                2 if k % 8 == 7 => {
                    format!("对于调整事项依据{q}执行抽核，具体问题请退回起草人处理。批次{k}。")
                }
                2 => format!("受理流水{k:04}号依据{q}组织落实，具体事项请查阅附件及表格。"),
                _ => format!("部门依据{q}开展检查，结果于下周抄送责任单位。"),
            };
            store::put(&mut pending, &db, "r", &path, 1, 1, "", |push| {
                push("第1行".into(), text)
            })?;
            if k == at {
                target = db.query_row("SELECT id FROM docs WHERE path=?", [path], |r| {
                    r.get::<_, i64>(0)
                })?;
            }
        }
        tasks.push((q, target, intent, at));
    }
    db.execute_batch(
        "INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
      SELECT root,path,name,ext,kind,mt,sz,'','' FROM docs;COMMIT;PRAGMA query_only=ON;",
    )?;
    let before = db.total_changes();
    let mut counts = [[0; 6]; 4];
    let mut latency = vec![];
    for (q, target, intent, at) in tasks {
        let mut same = None;
        for round in 0..3 {
            let start = Instant::now();
            let tx = db.unchecked_transaction()?;
            let result = keyword_ids(&tx, &q, false, target)?;
            latency.push(start.elapsed().as_micros());
            assert_eq!(result.len(), N, "{q}");
            assert_eq!(result.iter().map(|r| r.0).collect::<HashSet<_>>().len(), N);
            let rank = result
                .iter()
                .position(|(id, _)| *id == target)
                .map_or(N + 1, |i| i + 1);
            if round == 0 {
                let r = &mut counts[intent];
                r[0] += 1;
                r[1] += usize::from(rank == 1);
                r[2] += usize::from(rank <= 5);
                r[3] += usize::from(rank <= N);
                r[4] += usize::from(at >= N && rank <= 5);
                r[5] += usize::from(at < 5 && rank > 5);
                if intent == 3 {
                    assert_eq!(rank, (at + 1).min(N + 1));
                }
                if std::env::var_os("PERCH_BASELINE").is_none() && intent < 3 {
                    assert!(rank <= 5, "{q} {at} -> {rank}");
                }
                same = Some(result);
            } else {
                assert_eq!(Some(&result), same.as_ref());
            }
        }
    }
    latency.sort_unstable();
    println!(
        "contest52 counts {counts:?} median_us {} p95_us {}",
        latency[180], latency[342]
    );
    assert_eq!(before, db.total_changes());
    Ok(())
}
