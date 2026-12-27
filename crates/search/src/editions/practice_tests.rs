//! Synthetic office tasks. The desired document is specified independently of
//! its location in the input. These are regression checks, not usage telemetry.
use super::*;

fn hit(id: usize, folder: &str, name: &str) -> Value {
    json!({"id":id, "name":name, "path":format!(r"D:\工作\扩建工程\{folder}\{name}"), "source":"文件名"})
}

#[test]
fn office_variants_fixed_permutations() {
    // Each set includes the expected first document and all its competitors.
    let tasks = [
        [
            ("评审", "安全评价报告-最终版.docx"),
            ("评审", "安全评价报告-初稿.docx"),
            ("评审", "安全评价报告-送审稿.docx"),
            ("评审", "安全评价报告-模板.docx"),
        ],
        [
            ("实施", "【盖章版】现场验收记录.pdf"),
            ("实施", "【草稿】现场验收记录.pdf"),
            ("实施", "现场验收记录-副本.pdf"),
            ("实施", "【模板】现场验收记录.pdf"),
        ],
        [
            ("应答", "[V1.10]技术应答文件.wps"),
            ("应答", "[V1.9]技术应答文件.wps"),
            ("应答", "[V1.2]技术应答文件.wps"),
            ("应答", "[V1.11]技术应答文件 - 副本.wps"),
        ],
        [
            ("统计", "20261231_生产统计报表.xls"),
            ("统计", "2026.5.3-生产统计报表.xls"),
            ("统计", "（2026年12月2日）生产统计报表.xls"),
            ("统计", "生产统计报表-20261230.xls"),
        ],
        [
            ("最终版", "技术培训材料.ppt"),
            ("校核稿", "技术培训材料.ppt"),
            ("历史版本", "技术培训材料.ppt"),
            ("初稿", "技术培训材料.ppt"),
        ],
        [
            ("分析", "【最终版】安全分析报告-V2.1.doc"),
            ("分析", "安全分析报告-V2.0-终版.doc"),
            ("分析", "【最终版】安全分析报告-V2.2 (1).doc"),
            ("分析", "安全分析报告-V3.0-草稿.doc"),
        ],
        [
            ("投标", "工作计划方案_最终版.pdf"),
            ("投标", "工作计划方案_最终版 (1).pdf"),
            ("投标", "工作计划方案_最终版 - 副本.pdf"),
            ("投标", "副本 - 工作计划方案_最终版.pdf"),
        ],
        [
            ("专家", "预算审核意见-第十版.et"),
            ("专家", "预算审核意见-第九版.et"),
            ("专家", "预算审核意见-第2版.et"),
            ("专家", "预算审核意见-第三版.et"),
        ],
    ];
    let mut correct = [0; 8];
    for (n, family) in tasks.iter().enumerate() {
        for a in 0..4 {
            for b in 0..4 {
                for c in 0..4 {
                    if a == b || a == c || b == c {
                        continue;
                    }
                    let mut items =
                        [a, b, c, 6 - a - b - c].map(|i| hit(i, family[i].0, family[i].1));
                    let q = [
                        "安全评价",
                        "现场验收",
                        "技术应答",
                        "生产统计",
                        "技术培训",
                        "安全分析",
                        "工作计划",
                        "预算审核",
                    ][n];
                    rerank_versions(q, &mut items);
                    correct[n] += usize::from(items[0]["id"] == 0);
                    let mut ids = items.each_ref().map(|v| v["id"].as_u64().unwrap());
                    ids.sort_unstable();
                    assert_eq!(ids, [0, 1, 2, 3]);
                    let once = items.clone();
                    rerank_versions(q, &mut items);
                    assert_eq!(items, once);
                }
            }
        }
    }
    eprintln!(
        "8 synthetic tasks, 24 orders each, preferred top 1 per task {correct:?}, total {}",
        correct.iter().sum::<usize>()
    );
    assert_eq!(correct, [24; 8]);
}

#[test]
fn partial_lookup_respects_typed_month_day_or_version() {
    for (query, low, high) in [
        ("第十", "第十一版", "第十二版"),
        ("安全评价报告V1.1", "V1.11", "V1.12"),
        ("1.1", "V1.11", "V1.12"),
        ("12月", "2026年12月1日", "2026年12月8日"),
        ("15日", "2026年2月15日", "2026年5月15日"),
        ("5-1", "2026-5-11", "2026-5-12"),
        ("05_1", "2026_05_13", "2026_05_14"),
    ] {
        let mut items = [low, high].map(|s| hit(0, "现场", &format!("安全评价报告{s}.xlsx")));
        assert!(items
            .iter()
            .all(|v| v["name"].as_str().unwrap().contains(query)));
        let before = items.clone();
        rerank_versions(query, &mut items);
        assert_eq!(items, before, "{query}");
        rerank_versions("安全", &mut items);
        assert_eq!(items, [before[1].clone(), before[0].clone()]);
    }
}

#[test]
fn same_stem_never_erases_project_scope_or_user_evidence() {
    let dated = "【2026年12月15日】现场安全报告.pdf";
    for other in [
        "【2026年2月29日】",
        "20260431-",
        "20260228",
        "【2026-2-2 东区】",
        "2026年",
        "202601-",
        "20260103-0001-",
        "【2025年12月14日】",
        "【项目甲】",
        "【试点】",
        "【第一标段】",
        "【01】",
    ] {
        let mut rows = [
            hit(0, "报告", &format!("{other}现场安全报告.pdf")),
            hit(1, "报告", dated),
        ];
        let before = rows.clone();
        rerank_versions("安全", &mut rows);
        assert_eq!(rows, before, "{other}");
    }
    let base = hit(0, "报告", "【初稿】现场安全报告.pdf");
    let target = hit(1, "报告", "现场安全报告-最终版.pdf");
    let mut items = [base.clone(), target.clone()];
    rerank_versions("现场安全报告", &mut items);
    assert_eq!(items, [target.clone(), base.clone()]);
    for (k, v) in [
        ("opens", json!(1)),
        ("lastOpen", json!(1711234567)),
        ("projectMatch", json!(true)),
        ("kind", json!("folder")),
        ("matchType", json!("semantic")),
        ("matchType", json!("body")),
        (
            "path",
            json!(r"D:\工作\其他工程\报告\【初稿】现场安全报告.pdf"),
        ),
        (
            "path",
            json!(r"D:\工作\扩建工程\报告\附件\【初稿】现场安全报告.pdf"),
        ),
    ] {
        let mut rows = [base.clone(), target.clone()];
        rows[0][k] = v;
        let before = rows.clone();
        rerank_versions("现场安全报告", &mut rows);
        assert_eq!(rows, before, "{k}");
    }
    let identical = "项目会议纪要.docx";
    let mut rows = [
        hit(0, "第一标段初稿", identical),
        hit(1, "第二标段最终版", identical),
    ];
    let before = rows.clone();
    rerank_versions("会议", &mut rows);
    assert_eq!(rows, before);
}

#[test]
fn marker_families_native_pages_have_no_gaps_or_duplicates() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch("CREATE TABLE entries(id INTEGER PRIMARY KEY,root TEXT,path TEXT,name TEXT,ext TEXT,kind TEXT,mt INTEGER,sz INTEGER,pinyin TEXT,initials TEXT,opens INTEGER,last_open INTEGER)")?;
    for i in 0..40 {
        for (j, tag) in ["模板", "初稿", "最终版", "送审稿"].iter().enumerate() {
            let name = format!("【{tag}】施工预算明细.docx");
            db.execute(
                "INSERT INTO entries VALUES(NULL,'d',?1,?2,'docx','word',?3,1,'','',0,0)",
                params![format!("d/项目{i}/{name}"), name, i * 10 + j],
            )?;
        }
    }
    let mut reader = Reader::new(db);
    let mut query = |s: &str, limit, offset| -> Result<Vec<Value>> {
        let mut response = reader.ranked(
            s,
            Filters::default(),
            limit,
            offset,
            Ranking::Smart,
            |_, _| Ok(Vec::new()),
        )?;
        Ok(std::mem::take(response["items"].as_array_mut().unwrap()))
    };
    let all = query("施工预算", 160, 0)?;
    assert_eq!(all.len(), 160);
    assert_eq!(
        all.iter()
            .map(|item| item["id"].as_i64().unwrap())
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        160
    );
    for step in [1, 9, 31, 32, 33, 60] {
        let mut paged = Vec::new();
        for off in (0..160).step_by(step) {
            paged.extend(query("施工预算", step, off)?);
        }
        assert_eq!(paged, all);
    }
    let drafts = query("初稿", 160, 0)?;
    assert_eq!(drafts.len(), 40);
    assert!(drafts
        .iter()
        .all(|v| v["name"].as_str().unwrap().contains("初稿")));
    Ok(())
}

#[test]
fn ordered_workflow_and_copy_variants_are_conservative() {
    for label in [
        "审定稿",
        "最终确认版",
        "盖章扫描件",
        "终审稿",
        "已盖章",
        "签字版",
    ] {
        let final_name = format!("安全评价报告-{label}.docx");
        for copy in ["-副本（2）", "-复制件(1)", "-副本(12)"] {
            let mut rows = [
                hit(0, "工作", &format!("安全评价报告-{label}{copy}.docx")),
                hit(1, "工作", "安全评价报告-待审稿.docx"),
                hit(2, "工作", &final_name),
            ];
            let before = rows.clone();
            rerank_versions("安全", &mut rows);
            assert_eq!(rows, [2, 1, 0].map(|i| before[i].clone()));
            rerank_versions("安全", &mut rows);
            assert_eq!(rows, [2, 1, 0].map(|i| before[i].clone()));
        }
    }
    let rows = ["04. 旧稿", "01. 审定稿", "02、模板", "03. 待审稿"];
    let mut named = rows.map(|d| hit(0, d, "现场评审意见.doc"));
    let before = named.clone();
    rerank_versions("旧稿", &mut named);
    assert_eq!(named, before);
    rerank_versions("现场", &mut named);
    assert_eq!(named, [1, 3, 2, 0].map(|i| before[i].clone()));
    for protected in [
        "2025.终稿",
        "B区.终稿",
        "第1标段.终稿",
        "2026终稿",
        "00.终稿",
    ] {
        assert_eq!(workflow_label(protected), protected);
    }
    for text in [
        "附件清单（1）",
        "隐患清单(1)",
        "报告副本(2025)",
        "mycopy(2)",
    ] {
        assert_eq!(markers::split(text).0, text);
    }
}
