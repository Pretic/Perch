//! Exercise the real background worker and filesystem writer with synthetic
//! files. No borrowed index, user profile, network peer or installed model.
use super::*;
use crate::check_report::{self, Visit};
use sha2::{Digest, Sha256};

const SAME: &str = "重复模板仅作核对签发及归档期限。";

fn mixed_files(groups: usize) -> Result<Fixture> {
    let f = Fixture::create()?;
    f.db.execute_batch("DELETE FROM active; DELETE FROM roots;")?;
    for group in 0..groups {
        let dir = f.sub.join(format!("季度{}/归档材料{group}/附件", group % 4));
        fs::create_dir_all(&dir)?;
        for n in 0..25 {
            let body = if n % 5 == 0 {
                SAME.to_owned()
            } else {
                format!("资料核验X{:05}期工程人员交接记录。", group * 25 + n)
            };
            fs::write(dir.join(format!("报告草稿{n}.txt")), body)?;
        }
        // Recognized extension but not a valid Office package. It must not
        // prevent discovery of the next sibling or abort an entire batch.
        fs::write(dir.join("损坏.docx"), b"invalid office package")?;
        for n in 0..40 {
            let ext = ["jpg", "mp4", "exe", "zip", "mp3"][n % 5];
            fs::write(dir.join(format!("忽略{n}.{ext}")), SAME)?;
        }
        fs::write(dir.join("~$锁定.txt"), SAME)?;
    }
    fs::write(f.root.join("授权范围外.txt"), SAME)?;
    Ok(f)
}

fn sole_report(f: &Fixture) -> Result<(String,Value)> {
    let directory = f._dir.0.join("QA-Reports");
    let files = fs::read_dir(&directory)?.collect::<std::io::Result<Vec<_>>>()?;
    assert_eq!(files.len(), 1, "expected exactly one closed checkpoint");
    let file = files[0].path();
    let name = file.file_name().unwrap().to_str().unwrap().to_owned();
    let bytes = fs::read(&file)?;
    let hash = format!("{:x}", Sha256::digest(&bytes));
    assert!(name.starts_with("Perch-QA-v1.0.1-") && name.ends_with(&format!("-{}.json", &hash[..16])));
    let report: Value = serde_json::from_slice(&bytes)?;
    // Recursively reject user content even if encoded using JSON escapes.
    fn closed(v: &Value) -> bool {
        match v {
            Value::Object(o) => o.iter().all(|(key,val)| key.is_ascii() && closed(val)),
            Value::Bool(_) | Value::Null => true,
            Value::Number(n) => n.is_u64(),
            _ => false,
        }
    }
    let mut counts=report.clone();
    for field in ["cpuName"] {
        assert!(counts["detail"].as_object_mut().unwrap().remove(field).unwrap().is_string());
    }
    assert_eq!(counts.as_object_mut().unwrap().remove("perchVersion"), Some(json!(env!("CARGO_PKG_VERSION"))));
    assert!(closed(&counts));
    Ok((name,report))
}

#[test]
fn whole_mixed_tree_is_measured_and_one_cumulative_report_survives() -> Result<()> {
    let _serial = SINGLE.lock().unwrap_or_else(|e| e.into_inner());
    let f = mixed_files(44)?;
    let app = f.app()?;
    let original = f.sub.join("季度0/归档材料0/附件/报告草稿0.txt");
    let result = Visit::new(f.sub.clone())?
        .run_in_profile(&app, Ok(f._dir.0.clone()))?;
    app.shutdown();
    let (file, report) = sole_report(&f)?;
    assert_eq!(result["file"].as_str(), Some(file.as_str()));
    assert_eq!(result["report"], report);
    let m = &report["metrics"];
    eprintln!("full tree {m}");
    assert_eq!(m["complete"],1);
    assert_eq!(report["detail"]["phase"],6);
    assert_eq!(report["detail"]["endReason"],1);
    assert_eq!(report["detail"]["pendingFiles"],0);
    assert_eq!(report["detail"]["pendingPhrases"],0);
    assert!(report["detail"]["runId"].as_u64().unwrap()>0);
    assert!(report["detail"]["checkpoint"].as_u64().unwrap()>1);
    assert_eq!(report["catalog"]["countStatus"],0);
    assert_eq!(m["folders"],93); // Root + four quarters + 44 project and attachment pairs
    assert_eq!(m["found"],1144);
    assert_eq!(report["detail"]["readSample"],44);
    assert_eq!(report["detail"]["skippedRead"],44);
    assert_eq!(m["docs"],1100);
    assert_eq!(m["queries"],1100);
    assert_eq!(m["schema"],3);
    assert_eq!(report["probe"]["located"],m["top5"]);
    assert_eq!(report["probe"]["shortLocated"],report["probe"]["shortTop5"]);
    assert!(m["batches"].as_u64().unwrap() >= 12);
    let strict = m["top5"].as_u64().unwrap();
    let any = m["anyTop5"].as_u64().unwrap();
    assert!(m["ambiguous"].as_u64().unwrap() > 0);
    assert!(0 < strict && strict <= any && any <= 1100);
    assert_eq!(fs::read_to_string(original)?, SAME);
    for table in ["docs", "roots", "entries"] {
        let sql = format!("SELECT COUNT(*) FROM {table}");
        assert_eq!(f.db.query_row(&sql, [], |r|r.get::<_,i64>(0))?, 0);
    }
    Ok(())
}

#[test]
fn background_pause_resume_then_finish_preserves_previous_batches() -> Result<()> {
    let _serial = SINGLE.lock().unwrap_or_else(|e| e.into_inner());
    let f = mixed_files(24)?;
    let app = f.app()?;
    let runtime = app.clone();
    let ticket = Visit::new(f.sub.clone())?;
    let profile = f._dir.0.clone();
    let worker = std::thread::spawn(move || ticket.run_in_profile(&runtime, Ok(profile)));
    let completed = || check_report::progress()["batches"].as_u64().unwrap_or(0);
    let await_saved = |minimum: u64| {
        let deadline = Instant::now() + Duration::from_secs(90);
        while Instant::now() < deadline && !worker.is_finished() {
            if completed() >= minimum && fs::read_dir(f._dir.0.join("QA-Reports")).is_ok_and(|mut items|{
                items.any(|item| item.is_ok_and(|e|e.path().extension().is_some_and(|s|s=="json")))
            }) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    };
    // Avoid assertions while the worker might be paused. Always release the
    // worker and join, including on a failed timing expectation.
    let first = await_saved(1);
    let paused = first && crate::real_check::pause(true);
    std::thread::sleep(Duration::from_millis(100));
    let state = check_report::progress();
    let before = completed();
    std::thread::sleep(Duration::from_millis(150));
    let held = completed() == before;
    let resumed = crate::real_check::pause(false);
    let next = resumed && await_saved(before + 1);
    let stopped = check_report::cancel();
    let outcome = worker.join().expect("background worker panicked");
    app.shutdown();
    assert!(first && paused && resumed && held && next && stopped, "{state}");
    assert_eq!(state["paused"], true);
    assert_eq!(state["running"], true);
    assert_eq!(check_report::progress()["running"],false);
    let (_,report) = sole_report(&f)?;
    if let Ok(public) = outcome {
        assert_eq!(public["report"],report);
    }
    let m = &report["metrics"];
    eprintln!("early finish {m}");
    assert_eq!(m["complete"],0);
    let detail=&report["detail"];
    assert_eq!(detail["endReason"],2);
    if !state["latest"]["report"].is_null(){
        assert_eq!(state["latest"]["report"]["detail"]["runId"],detail["runId"]);
        assert!(state["latest"]["report"]["detail"]["checkpoint"].as_u64()<detail["checkpoint"].as_u64());
    }
    assert_eq!(detail["pendingPhrases"].as_u64().unwrap()+m["queries"].as_u64().unwrap(),m["docs"].as_u64().unwrap());
    assert!(m["batches"].as_u64().unwrap() >= 1);
    assert!((1..600).contains(&m["queries"].as_u64().unwrap()));
    Ok(())
}

#[test]
fn full_catalog_distinguishes_competing_indexed_files_and_unindexed_sources() -> Result<()> {
    let _serial=SINGLE.lock().unwrap_or_else(|e|e.into_inner());
    let f=Fixture::create()?;
    let outside=f.root.join("其他目录");
    let root=f.root.to_str().unwrap();
    const PHRASE:&str="建设项目验收资料归档工作要求";
    // Competitors are catalog rows outside the picker. No backing file is
    // created for them, so this test cannot succeed via live file scans.
    f.db.execute_batch("BEGIN IMMEDIATE")?;
    for j in 0..105 {
        let label=outside.join(format!("附件{j:04}.txt"));
        f.record(root,label.to_str().unwrap(),1,1,&[PHRASE])?;
    }
    f.db.execute_batch("COMMIT")?;
    f.add(&f.sub.join("测试甲.txt"), &[PHRASE])?;
    f.add(&f.sub.join("测试乙.txt"), &["南侧建筑安全检测新流程"])?;
    fs::write(f.sub.join("未收录.txt"),"临时记录请勿提交至测试报告")?;
    let app=f.app()?;
    let original=f.db.total_changes();
    let result=Visit::new(f.sub.clone())?.run_in_profile(&app,Ok(f._dir.0.clone()))?;
    app.shutdown();
    let (_,report)=sole_report(&f)?;
    assert_eq!(result["report"],report);
    assert_eq!(report["metrics"]["queries"],3);
    assert_eq!(report["detail"]["indexed"],2);
    assert_eq!(report["detail"]["direct"],1);
    let c=&report["catalog"];
    eprintln!("Catalog comparison {c}");
    assert_eq!(c["docs"],107);
    assert_eq!(c["countStatus"],1);
    assert_eq!(c["countAttempts"],1);
    assert_eq!(c["indexVersion"],26);
    assert_eq!(c["hanEligible"],2);
    assert_eq!(c["pairHan"]["queries"],1);
    assert_eq!(c["pairAscii"]["queries"],0);
    assert_eq!(c["pairCode"]["queries"],0);
    for lane in ["phrase","short"]{
        assert_eq!(c[lane]["queries"],2);
        assert_eq!(c[lane]["unicodeTrials"],2);
        assert_eq!(c[lane]["outsideUnderLimit"],0);
        assert!(c[lane]["p95Us"].as_u64()<=c[lane]["p99Us"].as_u64());
        assert!(c[lane]["candidateUs"].as_u64()<=c[lane]["queryUs"].as_u64());
        assert_eq!(c[lane]["batchTop5"],2);
        assert_eq!(c[lane]["top1"],1);
        assert_eq!(c[lane]["cutoff"],1);
        assert_eq!(c[lane]["displaced"],1);
        assert_eq!(c[lane]["errors"],0);
    }
    assert_eq!(f.db.total_changes(),original);
    assert_eq!(f.db.query_row("SELECT count(*) FROM rank_preferences",[],|r|r.get::<_,i64>(0))?,0);
    assert_eq!(f.db.query_row("SELECT sum(opens) FROM entries",[],|r|r.get::<_,i64>(0))?,0);
    Ok(())
}

#[test]
fn independent_pair_lanes_do_not_pollute_four_character_counts()->Result<()> {
    let _serial=SINGLE.lock().unwrap_or_else(|e|e.into_inner());
    let f=Fixture::create()?;
    for i in 0..33 {
        let text=format!("建筑检测B7流程编码XY{id:04}期",id=i);
        f.add(&f.sub.join(format!("样本{i}.txt")),&[&text])?;
    }
    let app=f.app()?;
    let result=Visit::new(f.sub.clone())?.run_in_profile(&app,Ok(f._dir.0.clone()))?;
    app.shutdown();
    let (_,report)=sole_report(&f)?;
    assert_eq!(result["report"],report);
    let c=&report["catalog"];
    assert_eq!(c["short"]["queries"],33);
    assert_eq!(report["probe"]["shortQueries"],33);
    for k in ["pairHan","pairAscii","pairCode"]{
        assert_eq!(c[k]["queries"],3);
        assert_eq!(c[k]["timeouts"],0);
        assert_eq!(c[k]["errors"],0);
        assert_eq!(c[k]["scanTrials"],0);
    }
    for k in ["hanEligible","asciiEligible","codeEligible"] { assert_eq!(c[k],33); }
    assert!(!report.to_string().contains("流程编码"));
    Ok(())
}

#[test]
#[ignore = "explicit 10k full-index benchmark"]
fn full_catalog_10k_replay()->Result<()> {
    let _serial=SINGLE.lock().unwrap_or_else(|e|e.into_inner());
    let f=Fixture::create()?;
    let root=f.root.to_str().unwrap();
    let same="本年度预算评审和项目管理工作实施要求";
    f.db.execute_batch("BEGIN IMMEDIATE")?;
    for i in 0..10000 {
        let text=format!("第{i:05}号独立物资采购清单记录");
        let path=f.root.join(format!("其他项目/{i}.txt"));
        f.record(root,path.to_str().unwrap(),1,1,&[if i%50==0 {same}else{&text}])?;
    }
    for i in 0..100 {
        let text=format!("南区评审计划第{i:04}号专项整改台账");
        f.add(&f.sub.join(format!("样本{i}.txt")),&[if i%10==0 {same}else{&text}])?;
    }
    f.db.execute_batch("COMMIT")?;
    let app=f.app()?;
    let result=Visit::new(f.sub.clone())?.run_in_profile(&app,Ok(f._dir.0.clone()))?;
    app.shutdown();
    let c=&result["report"]["catalog"];
    eprintln!("Catalog replay {c}");
    assert_eq!(c["docs"],10100);
    for k in ["phrase","short"] {
        assert_eq!(c[k]["queries"],100);
        assert_eq!(c[k]["errors"],0);
    }
    assert_eq!(c["phrase"]["top1"],90);
    assert_eq!(c["short"]["top1"],90);
    assert_eq!(c["short"]["top5"],90);
    assert_eq!(c["phrase"]["cutoff"],10);
    assert_eq!(f.db.query_row("PRAGMA integrity_check",[],|r|r.get::<_,String>(0))?,"ok");
    Ok(())
}


#[test]
fn cancel_during_read_keeps_previous_source_counts() -> Result<()> {
    let f=Fixture::create()?;
    let paths:Vec<_>=(0..3).map(|i|f.sub.join(format!("样本{i}.txt"))).collect();
    for p in &paths {
        fs::write(p,"南区年度专项整改台账")?;
    }
    let mut db=sandbox()?;
    let mut reads=campaign::Reads{indexed:30,direct:45,..Default::default()};
    let done=std::cell::Cell::new(0);
    let session=Session::default();
    let result=collect_paths(&f.db,&mut db,&f.sub,&f.rules(),&session,&||false,
        &mut Report::default(),paths,&||{
            done.set(done.get()+1);
            ensure!(done.get()<3,STOPPED);
            Ok(())
        },&mut reads);
    assert!(result.is_err());
    assert_eq!(done.get(),3);
    assert_eq!((reads.indexed,reads.direct),(30,45));
    assert_eq!(db.query_row("SELECT count(*) FROM docs",[],|r|r.get::<_,i64>(0))?,0);
    Ok(())
}

#[test]
fn failed_only_folder_produces_a_useful_redacted_report() -> Result<()> {
    let _serial = SINGLE.lock().unwrap_or_else(|e| e.into_inner());
    let f = mixed_files(0)?;
    fs::create_dir_all(&f.sub)?;
    for ext in ["doc","xls","ppt","docx","pdf"] {
        fs::write(f.sub.join(format!("private-case.{ext}")), b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1\0\0")?;
    }
    let app = f.app()?;
    Visit::new(f.sub.clone())?.run_in_profile(&app, Ok(f._dir.0.clone()))?;
    app.shutdown();
    let (_, report) = sole_report(&f)?;
    assert_eq!(report["metrics"]["found"],5);
    assert_eq!(report["metrics"]["docs"],0);
    assert_eq!(report["detail"]["readSample"],5);
    assert_eq!(report["samples"].as_object().unwrap().len(),5);
    assert!(!report.to_string().contains("private-case"));
    Ok(())
}
