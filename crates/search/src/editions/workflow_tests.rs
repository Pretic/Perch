use super::*;

fn entry(id: usize, folder: &str, name: &str) -> Value {
    json!({"id":id,"name":name,"path":format!("{folder}/{name}"),"source":"文件名","opens":0,"lastOpen":0})
}

fn ids(items: &[Value]) -> Vec<u64> {
    items.iter().map(|v| v["id"].as_u64().unwrap()).collect()
}

#[test]
fn days_are_complete_valid_and_scoped_to_the_year() {
    let make = |i: usize, s: &str| entry(i, "D:/项目甲", &format!("项目评审报告{s}.pdf"));
    let mut input = vec![
        make(1, "（2026年1月1日）"),
        make(2, "-2027-12-12"),
        make(3, "-20260801"),
        make(4, "-2026.6.25"),
        make(5, "(2026_12_05)"),
        make(6, "-2026-2-29"),
        make(7, "-2026-09-31"),
        make(8, "（二部-2026.12.31）"),
        make(9, "-2026年12月1日"),
        make(10, "（2026）"),
        make(11, "20261231"),
        make(12, "-202612"),
        make(13, ""),
    ];
    let original = input.clone();
    for q in ["2026", "2026年12", "2026.6", "项目评审报告20261231"] {
        rerank_versions(q, &mut input);
        assert_eq!(input, original);
    }
    rerank_versions("评审", &mut input);
    assert_eq!(ids(&input), [5, 2, 9, 3, 4, 6, 7, 8, 1, 10, 11, 12, 13]);
    let leap = markers::split("项目评审报告-2000年2月29日").1;
    assert_eq!(leap.date, Some(20000229));
    for token in [
        "1900-02-29",
        "2025-2-29",
        "2026.11.31",
        "2026-02_28",
        "2026年12月0日",
        "2026-13-25",
        "00000000",
    ] {
        assert!(markers::split(&format!("项目评审报告-{token}"))
            .1
            .date
            .is_none());
    }
}

#[test]
fn compound_revision_order_and_unknown_versions() {
    let mut hits = [
        "（第九版）",
        "",
        "（第十一版）",
        "（第3版）",
        "（第七十版）",
        "（第4章）",
        "（第22标段）",
        "（第10版-存档副本）",
        "（第6版-终稿）",
    ]
    .iter()
    .enumerate()
    .map(|(i, s)| entry(i, "d:/招标/标段甲", &format!("安全评价报告{s}.docx")))
    .collect::<Vec<_>>();
    let original = hits.clone();
    for q in [
        "旧",
        "模板",
        "副本",
        "初稿",
        "第十版",
        "版本",
        "历史",
        "定稿",
    ] {
        rerank_versions(q, &mut hits);
        assert_eq!(hits, original);
    }
    rerank_versions("安全", &mut hits);
    assert_eq!(ids(&hits), [8, 4, 1, 2, 0, 5, 6, 3, 7]);
    let mut hits = [
        "（印发稿 V1.8）",
        "（东区 V1.1）",
        "（V2.7-初稿）",
        "（V1.10-印发稿）",
        "【2026.09.1 校核稿】",
        "（印发稿 V1.12） - 副本 (1)",
        "【盖章版 2026-01-31】",
    ]
    .iter()
    .enumerate()
    .map(|(i, s)| entry(i, "d:/工作/工程甲", &format!("现场检查验收表{s}.xlsx")))
    .collect::<Vec<_>>();
    rerank_versions("验收", &mut hits);
    assert_eq!(ids(&hits), [3, 1, 0, 2, 6, 5, 4]);
}

#[test]
fn parallel_workflows_require_same_project_tier_full_name_and_no_usage() {
    let name = "输电线路施工现场安全报告.docx";
    let mut rows = [
        "历史版本",
        "归档2026",
        "初稿",
        "签发稿",
        "样稿",
        "正式版",
        "终稿",
        "报批稿",
        "印发稿",
        "最终稿",
        "备份",
    ]
    .iter()
    .enumerate()
    .map(|(i, f)| entry(i, &format!("D:/基建项目/西北标段/{f}"), name))
    .collect::<Vec<_>>();
    rows[3] = entry(3, "D:/基建项目/西北标段二/签发稿", name);
    rows[5]["opens"] = json!(2);
    rows[6]["lastOpen"] = json!(123);
    rows[7]["matchType"] = json!("body");
    rows[8]["projectMatch"] = json!(true);
    rows[10] = entry(
        10,
        "D:/基建项目/西北标段/备份",
        "输电线路施工现场安全报告.pdf",
    );
    rows.push(entry(
        11,
        "D:/基建项目/西北标段/终稿",
        "输电线路施工现场安全报告2026.docx",
    ));
    rows.push(entry(12, "D:/基建项目/西北标段/终稿/旧版", name));
    let original = rows.clone();
    rerank_versions("历史版本", &mut rows);
    assert_eq!(rows, original);
    rerank_versions(name, &mut rows);
    assert_eq!(ids(&rows), [9, 1, 2, 3, 4, 5, 6, 7, 8, 0, 10, 11, 12]);
    let once = rows.clone();
    rerank_versions(name, &mut rows);
    assert_eq!(rows, once);
    for prefix in ["D:", "D:/Documents", "D:/公共资料", "//host/share/招标项目"] {
        let mut pair = [
            entry(0, &format!("{prefix}/历史版本"), name),
            entry(1, &format!("{prefix}/签发稿"), name),
        ];
        rerank_versions("安全", &mut pair);
        assert_eq!(ids(&pair), [0, 1]);
    }
}

#[test]
fn each_row_enters_one_contest_and_its_metadata_moves_with_it() {
    let mut input = vec![
        entry(0, "D:/招标项目/历史版本", "安全评价报告.docx"),
        entry(1, "D:/招标项目/历史版本", "安全评价报告-正式稿.docx"),
        entry(2, "D:/招标项目/签发稿", "安全评价报告-副本.docx"),
        entry(3, "D:/招标项目/签发稿", "安全评价报告.docx"),
        entry(4, "D:/招标项目/历史版本", "安全评价报告-副本.docx"),
    ];
    for x in &mut input {
        x["matchType"] = json!("both");
        x["choiceBase"] = x["id"].clone();
    }
    let before = input.clone();
    rerank_versions("安全", &mut input);
    assert_eq!(ids(&input), [3, 1, 2, 0, 4]);
    for row in &input {
        assert_eq!(row, &before[row["id"].as_u64().unwrap() as usize]);
    }
    let once = input.clone();
    rerank_versions("安全", &mut input);
    assert_eq!(once, input);
}

// Fixed synthetic expectations, not user click-through or inferred intent.
// Each scenario gets all 24 input permutations, no row loss or cloning.
#[test]
fn workflow_permutation_replay() {
    let mut pass = [0; 5];
    let mut target_first = [0; 5];
    for (k, scenario) in [
        [
            ("", "（第九版）"),
            ("", "（第十版）"),
            ("", "（第八版）"),
            ("", "（第二版）"),
        ],
        [
            ("", "【2026年9月1日】"),
            ("", "（2026-12-31）"),
            ("", "-2026.6.2"),
            ("", "_20260122"),
        ],
        [
            ("", "（V2.6-草稿）"),
            ("", "（印发稿 V1.10）"),
            ("", "（印发稿 V1.3）"),
            ("", "（印发稿 V1.20） - 副本 (1)"),
        ],
        [("历史版本", ""), ("签发稿", ""), ("模板", ""), ("初稿", "")],
        [("", "-草稿"), ("", "-正式稿"), ("", "-备份"), ("", "-初稿")],
    ]
    .iter()
    .enumerate()
    {
        let template: Vec<_> = scenario
            .iter()
            .enumerate()
            .map(|(i, (folder, marker))| {
                let stage = if folder.is_empty() { "正文" } else { folder };
                entry(
                    i,
                    &format!("D:/项目部/变电工程/{stage}"),
                    &format!("变电站验收报告{marker}.docx"),
                )
            })
            .collect();
        for a in 0..4 {
            for b in 0..4 {
                for c in 0..4 {
                    if a == b || b == c || a == c {
                        continue;
                    }
                    let d = 6 - a - b - c;
                    let mut input = [a, b, c, d].map(|i| template[i].clone());
                    target_first[k] += usize::from(a == 1);
                    rerank_versions("变电站验收报告", &mut input);
                    pass[k] += usize::from(input[0]["id"] == 1);
                    let mut all = ids(&input);
                    all.sort_unstable();
                    assert_eq!(all, [0, 1, 2, 3]);
                    let once = input.clone();
                    rerank_versions("变电站验收报告", &mut input);
                    assert_eq!(input, once);
                }
            }
        }
    }
    eprintln!(
        "120 fixed sibling permutations, input {target_first:?}, target after reranking {pass:?}"
    );
    assert_eq!(pass, [24; 5]);
}

#[test]
fn active_project_siblings_keep_their_own_slots() {
    let mut input = [
        entry(0, "d:/工程甲", "输电站审核表.V1.9.xls"),
        entry(1, "d:/工程甲", "输电站审核表.V3.0.xls"),
        entry(2, "d:/工程甲", "输电站审核表.V1.10版.xls"),
        entry(3, "d:/工程甲", "输电站审核表.V4.0版.xls"),
    ];
    input[0]["projectMatch"] = json!(true);
    input[2]["projectMatch"] = json!(true);
    rerank_versions("输电站", &mut input);
    assert_eq!(ids(&input), [2, 3, 0, 1]);
}

#[test]
fn native_cold_hot_paging_and_constraints() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch("CREATE TABLE entries(id INTEGER PRIMARY KEY,root TEXT,path TEXT,name TEXT,ext TEXT,kind TEXT,mt INTEGER,sz INTEGER,pinyin TEXT,initials TEXT,opens INTEGER,last_open INTEGER)")?;
    for project in ["东区工程", "西区工程"] {
        for year in [2025, 2026] {
            for ext in ["doc", "docx"] {
                let name = format!("{project}{year}年度安全评价报告.{ext}");
                for (i, stage) in ["签发稿", "送审稿", "模板", "历史版本"].iter().enumerate()
                {
                    db.execute(
                        "INSERT INTO entries VALUES(NULL,'D:/工作',?1,?2,?3,'word',?4,1,'','',0,0)",
                        params![format!("D:/工作/{project}/{stage}/{name}"), name, ext, i],
                    )?;
                }
            }
        }
    }
    let mut reader = Reader::new(db);
    let mut query = |q: &str, ext: &str, limit, offset, ranking| -> Result<Vec<Value>> {
        let mut response = reader.ranked(
            q,
            Filters {
                ext,
                ..Filters::default()
            },
            limit,
            offset,
            ranking,
            |_, _| Ok(vec![]),
        )?;
        Ok(response["items"]
            .as_array_mut()
            .unwrap()
            .drain(..)
            .collect())
    };
    let all = query("安全评价", "", 40, 0, Ranking::Smart)?;
    assert_eq!(all.len(), 32);
    assert!(all
        .iter()
        .take(8)
        .all(|v| v["path"].as_str().unwrap().contains("/签发稿/")));
    for (offset, expected) in all.iter().enumerate() {
        assert_eq!(
            query("安全评价", "", 1, offset, Ranking::Smart)?[0],
            *expected
        );
    }
    let filtered = query("东区工程", "doc", 32, 0, Ranking::Smart)?;
    assert_eq!(filtered.len(), 8);
    assert!(filtered
        .iter()
        .all(|v| v["ext"] == "doc" && v["name"].as_str().unwrap().starts_with("东区工程")));
    let explicit = query("西区工程2025", "docx", 32, 0, Ranking::Smart)?;
    assert_eq!(explicit.len(), 4);
    assert!(explicit
        .iter()
        .all(|v| v["name"] == "西区工程2025年度安全评价报告.docx"));
    let manual = query("安全评价", "", 40, 0, Ranking::Frequent)?;
    assert!(manual[0]["path"].as_str().unwrap().contains("/历史版本/"));
    Ok(())
}
