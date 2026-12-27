use super::*;

#[test]
fn literal_file_and_amount_are_distinct() {
    for (q, target) in [
        ("请帮我查原文：“去年工程款为80万元”", "去年工程款为80万元"),
        ("“预算总额 15 万元”出自哪份文件？", "预算总额 15 万元"),
        ("帮我查一下“付款条件”的原文", "付款条件"),
        ("找出处：第二季度项目进展", "第二季度项目进展"),
    ] {
        let (plan, trace) = route(q, false, Some(2026));
        assert!(trace && !plan.files);
        assert_eq!(plan.query(), target);
        assert_eq!(route(q, true, Some(2026)).0.query(), q);
    }
    for (q, target) in [
        ("请帮我搜一搜关于专家会议预算的文档", "专家会议预算"),
        ("能不能帮我找一下去年的会议预算文件", "会议预算"),
        ("专家评审预算v2.xlsx", "专家评审预算v2.xlsx"),
        ("去年的专家预算在哪个文档", "专家预算"),
        ("能源项目采购清单在哪份文件里", "能源项目采购清单"),
        ("找文件：南区安全评估", "南区安全评估"),
        ("有没有年度审计预算书？", "年度审计预算书"),
        ("我想找一下安全培训相关的文件", "安全培训"),
    ] {
        let (plan, trace) = route(q, false, Some(2026));
        assert!(!trace && plan.files, "{q}");
        assert_eq!(plan.topic, target, "{q}");
    }
    for q in [
        "预算文件里写的金额是多少？",
        "翻译合同的原文",
        "查原文并总结甲项目的预算",
        "对比甲项目和乙项目的预算",
        "请引用原文分析为什么不能付款",
        "帮我看看这个合同的金额和税率分别是多少？",
        "我想知道甲项目达标了吗",
        "不要打开旧文件",
        "解释合同金额.xlsx",
    ] {
        let (plan, trace) = route(q, false, Some(2026));
        assert!(!plan.files && !trace, "{q}");
    }
}

#[test]
fn quoted_measurements_are_verbatim_and_cited() {
    for (q, text) in [
        ("请问专家会议的预算是多少？", "专家会议预算总计 28,000 元"),
        ("2026年甲项目合同金额是多少万元", "2026年甲项目的合同金额：12.35 万元"),
        ("会议签到人数是多少", "会议签到人数为 52 人"),
        ("专家会议预算总计多少元？", "2026 年专家会议预算总计 28000 元"),
        ("设备验收工期是几天", "设备验收工期为15天"),
        ("验收合格率是多少", "验收合格率为99.5％"),
    ] {
        let hits = [json!({"text":"不相关段落。"}), json!({"text":format!("正文。{text}。")})];
        let field = Field::parse(q).unwrap_or_else(|| panic!("{q}"));
        let Selection::Excerpt { quote, .. } = extract(&field, q, &hits) else { panic!("{q}: {text}") };
        assert_eq!(quote, format!("{text} [2]"))
    }
}
#[test]
fn no_silent_value_selection_or_unit_conversion() {
    let q = "甲项目合同金额是多少元？";
    let field = Field::parse(q).unwrap();
    let row = json!({"text":"甲项目合同金额为5元。"});
    let both = [row.clone(), json!({"text":"甲项目合同金额为50元。"})];
    assert!(matches!(extract(&field, q, &both), Selection::Conflict));
    for h in [
        json!({"text":"乙项目合同金额为5元。"}),
        json!({"text":"甲项目合同金额为5万元。"}),
        json!({"text":"甲项目合同金额为5元，另外有20元。"}),
        json!({"text":"甲项目合同金额为2 5元。"}),
        json!({"text":"甲项目合同金额为5元。","offset":2}),
        json!({"text":"甲项目合同金额为5元。","matchKind":"title"}),
        json!({"text":"甲项目合同金额为5元。","loc":"OCR 第1页"}),
        json!({"text":"甲项目合同金额为5元。","name":"草稿.pdf"}),
        json!({"text":"甲项目合同金额不超过5元。"}),
        json!({"text":"甲项目合同金额为5元。该合同已经作废。"}),
        json!({"text":"甲项目合同金额[2]为5元。"}),
        json!({"text":"甲项目合同金额为5元至8元。"}),
        json!({"text":"甲项目合同金额为5元？"}),
    ] {
        assert!(matches!(extract(&field, q, std::slice::from_ref(&h)), Selection::None), "{h}")
    }
    for q in [
        "两个项目的预算分别是多少？",
        "甲项目预算比去年增加多少",
        "今年一共是多少元",
        "请计算两个项目的合计预算是多少",
        "甲项目预算是多少，为什么？",
        "甲项目的预算和实际支出是多少？",
    ] {
        assert!(Field::parse(q).is_none(), "{q}")
    }
}

#[test]
fn replay_office_routing() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("../../../qa/focus41.json")).unwrap();
    let mut before = [0usize; 4];
    let mut after = [0usize; 4];
    for row in &cases {
        let q = row["q"].as_str().unwrap();
        let y = Some(2026);
        let baseline = finding::Plan::new(q, false, y);
        let (routed, _) = route(q, false, y);
        let should = row["file"].as_bool().unwrap();
        before[2 * should as usize + baseline.files as usize] += 1;
        after[2 * should as usize + routed.files as usize] += 1;
        assert!(!should || !baseline.files || routed.files, "lost positive case {q}");
    }
    eprintln!("file route TN FP FN TP, before {before:?}, after {after:?}");
    assert_eq!(cases.len(), 2000);
    assert_eq!(after[1], 0);
    assert!(after[3] >= before[3] && after[3] >= 225);
}

fn exercise_local_index(
    check: impl FnOnce(&App, &mut Connection, &str, &dyn Fn(&Connection, &str, &str) -> Result<()>) -> Result<()>,
) -> Result<()> {
    struct Temporary(PathBuf);
    impl Drop for Temporary {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let area =
        Temporary(std::env::temp_dir().join(format!("route46-{:x}", getrandom::u64().unwrap())));
    fs::create_dir(&area.0)?;
    let catalog = area.0.join("index");
    let (app, _) = App::open_at(catalog.clone(), false)?;
    let db = store::connect(&catalog.join("catalog.sqlite3"))?;
    store::init(&db)?;
    let folder = area.0.join("work");
    fs::create_dir(&folder)?;
    let root = folder.to_str().unwrap();
    db.execute("INSERT INTO roots(path) VALUES(?)", [root])?;
    db.execute("INSERT INTO active(root) VALUES(?)", [root])?;
    let put = |db: &Connection, name: &str, text: &str| -> Result<()> {
        let p = folder.join(name);
        fs::write(&p, text)?;
        let (mt, sz) = scanner::local_stat(&p)?;
        store::insert(
            db,
            root,
            p.to_str().unwrap(),
            mt,
            sz,
            &[("第 1 行".to_string(), text.to_string())],
            "",
        )?;
        db.execute("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials) SELECT root,path,name,ext,kind,mt,sz,'','' FROM docs WHERE path=?",params![p.to_str()])?;
        Ok(())
    };

    let mut db = db;
    check(&app, &mut db, root, &put)
}

#[test]
fn local_documents_end_to_end_without_a_model() -> Result<()> {
    exercise_local_index(|app, db, root, put| {
        let ask =
            |db: &mut Connection, q: &str| run(app, db, &json!({"q":q,"root":root}));
        put(db, "专家会议预算v2.txt", "专家会议预算为 23,800 元。")?;
        let r = ask(db, "专家会议预算是多少？")?;
        assert_eq!(r["qaMode"], "extract", "{r}");
        assert_eq!(r["answer"], "专家会议预算为 23,800 元 [1]");
        let r = ask(db, "帮我查原文：专家会议预算")?;
        assert_eq!(r["qaMode"], "source");
        assert_eq!(r["qaState"], "skipped");
        assert_eq!(r["items"][0]["matchKind"], "exact");
        let r = ask(db, "专家会议预算v2.txt")?;
        assert_eq!(r["qaMode"], "file");
        assert_eq!(r["items"][0]["name"], "专家会议预算v2.txt", "{r}");
        put(db, "专家会议预算v3.txt", "专家会议预算为 20,000 元。")?;
        let r = ask(db, "专家会议预算是多少？")?;
        assert_eq!(r["qaMode"], "conflict", "{r}");
        assert_eq!(r["answer"], "");
        assert_eq!(r["items"].as_array().unwrap().len(), 2);
        // Five copies of the same new figure must not hide the conflicting sixth.
        for i in 0..4 {
            put(db, &format!("专家会议预算副本{i}.txt"), "专家会议预算为 20,000 元。")?;
        }
        let r = ask(db, "专家会议预算是多少？")?;
        assert_eq!(r["qaMode"], "conflict", "{r}");
        assert_eq!(r["answer"], "");
        assert_eq!(r["items"].as_array().unwrap().len(), 6);
        let pad = "相关说明。".repeat(38);
        put(db, "合同.txt", &format!("{pad}采购合同金额为5元。{pad}采购合同金额为55元。{pad}"))?;
        let r = ask(db, "采购合同金额是多少元？")?;
        assert_eq!(r["qaMode"], "conflict", "{r}");
        Ok(())
    })
}

#[test]
fn decision_blind_retrieval() -> Result<()> {
    exercise_local_index(|app, db, root, put| {
        db.execute("INSERT OR IGNORE INTO body_ext(ext) VALUES('ofd')", [])?;
        let rows: Vec<Value> = serde_json::from_str(include_str!("../../../qa/focus41.json")).unwrap();
        let mut cases=Vec::new();
        let mut serial=0;
        for row in rows {
            for h in row["time"].as_array().into_iter().flatten() {
                serial+=1;
                let name=format!("{}_{}",serial,h["name"].as_str().unwrap());
                put(db,&name,h["text"].as_str().unwrap())?;
                if h["target"]==true { cases.push((row["q"].as_str().unwrap().to_owned(),name)) }
            }
        }
        let (mut top1,mut any,mut wrong,mut empty,mut extracted)=(0,0,0,0,0);
        assert_eq!(cases.len(),100);
        for (q,name) in cases {
            let r=run_at(app,db,&json!({"q":q,"semantic":false,"root":root}),Some(2026))?;
            let hits=r["items"].as_array().unwrap();
            let matches=|v:&Value| v["name"]==name && v["matchKind"]!="title";
            if hits.is_empty(){empty+=1}
            else if matches(&hits[0]) {top1+=1} else {wrong+=1;}
            if hits.iter().any(matches){any+=1;}
            if r["qaMode"]=="extract" {extracted+=1;}
        }
        eprintln!("NO-MODEL indexed={} cases=100 top1={top1} any={any} wrongFirst={wrong} noResults={empty} extracted={extracted}",serial);
        assert_eq!((serial, top1, any, wrong, empty), (200, 100, 100, 0, 0));
        Ok(())
    })
}

#[test]
fn decision_budget_example() -> Result<()> {
    exercise_local_index(|app, db, root, put| {
        for (name,txt) in [
           ("2024年专家会议预算审批稿.txt","2024年专家会议预算审批稿。专家会议预算为18,000元。"),
           ("2025年专家会议预算初稿.txt","2025年专家会议预算初稿。专家会议预算为21,000元。"),
           ("2025年专家会议预算审批稿.txt","2025年专家会议预算审批稿。专家会议预算为23,800元。"),
           ("2025年专家会议决算单.txt","2025年专家会议决算单。专家会议实际支出为22,980元。"),
           ("2026年专家会议预算审批稿.txt","2026年专家会议预算审批稿。专家会议预算为28,000元。"),
        ] {put(db,name,txt)?;}
        let ask = |db: &mut Connection, q: &str| {
            run_at(app, db, &json!({"q":q,"root":root}), Some(2026))
        };
        for q in ["找我去年会议预算文件","找我去年专家会议预算文件","找去年专家会议预算审批稿"] {
            let r = ask(db,q)?;
            assert_eq!(r["qaMode"], "file");
            assert_eq!(r["items"][0]["name"], "2025年专家会议预算审批稿.txt");
            assert!(r["items"].as_array().unwrap().iter().all(|h| h["name"].as_str().unwrap().contains("2025年专家会议预算")));
        }
        for q in ["去年专家会议最后批了多少钱？", "去年专家会议批复金额是多少？", "去年专家会议最终批准了多少元？"] {
            let r = ask(db,q)?;
            assert_eq!(r["items"][0]["name"], "2025年专家会议预算审批稿.txt", "{q}: {r}");
            assert_eq!(r["answer"], "");
            assert!(r["note"].as_str().unwrap().contains("核对正式批复"));
        }
        let r = ask(db,"2025年专家会议预算是多少？")?;
        assert_eq!(r["qaMode"], "conflict");
        assert_eq!(r["answer"], "");
        let r = ask(db,"去年专家会议实际支出是多少？")?;
        assert_eq!(r["answer"], "专家会议实际支出为22,980元 [1]");
        let r = ask(db,"去年的专家会议预算和实际支出相差多少？")?;
        assert_eq!(r["qaMode"], "multi");
        assert_eq!(r["answer"], "");
        let r = ask(db,"去年专家会议花了多少钱？")?;
        assert_eq!(r["items"][0]["name"], "2025年专家会议决算单.txt");
        assert_eq!(r["answer"], "");
        let r = ask(db,"查原文：专家会议预算为")?;
        assert_eq!(r["qaMode"], "source");
        assert_eq!(r["items"][0]["matchKind"], "exact");
        Ok(())
    })
}

#[test]
fn paired_supported_conflicting_and_unsigned_sources() {
    for i in 1..=2048 {
        let year = 2010 + (i % 16);
        let key = format!("项目{i}合同金额");
        let q = format!("{year}年{key}是多少元");
        let field = Field::parse(&q).unwrap();
        let body = format!("📋{year}年项目{i}。  {key}为{i}元。");
        let row = json!({"text":body, "offset":18, "name":format!("{year}年合同.txt")});
        let Selection::Excerpt {quote, start, end, ..} = extract(&field,&q,std::slice::from_ref(&row)) else {
            panic!("expected exact excerpt for {q}");
        };
        assert_eq!(quote,format!("{key}为{i}元 [1]"));
        let actual = body.chars().skip(start-18).take(end-start).collect::<String>();
        assert_eq!(actual,format!("{key}为{i}元"));
        let next = json!({"text":format!("{year}年{key}为{}元。", i+1), "name":"合同初稿.pdf"});
        assert!(matches!(extract(&field,&q,&[row.clone(),next]),Selection::Conflict));
        for bad in [
            json!({"text":body, "name":format!("{year}年待审批.pdf")}),
            json!({"text":body, "loc":"OCR 第1页", "name":format!("{year}年合同.pdf")}),
            json!({"text":format!("{}年。{key}为{i}元。",year-1)}),
            json!({"text":format!("{year}年。{key}为{i}万元。"), "name":format!("{year}年合同.pdf")}),
            json!({"text":format!("{year}年。{key}为{i} 5元。"), "name":format!("{year}年合同.pdf")}),
        ] {
            assert!(matches!(extract(&field,&q,&[bad]),Selection::None));
        }
    }
}
