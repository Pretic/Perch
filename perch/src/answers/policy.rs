//! Match dates, qualifiers and entity labels before quoting a numeric sentence.
use super::*;
use crate::finding::calendar;

fn has(s: &str, words: &[&str]) -> bool {
    words.iter().any(|word| s.contains(word))
}
pub(super) fn multi(q: &str) -> bool {
    has(
        q,
        &[
            "对比",
            "比较",
            "分别",
            "各自",
            "各多少",
            "各是多少",
            "概括",
            "列出",
            "汇总",
            "逐项",
            "逐一",
        ],
    ) || q.matches(['？', '?']).count() >= 2
}

// Only compare a calendar field when the question is unambiguous.
// A source with no date in the current sentence may inherit the document
// heading, but a conflicting date in that sentence is never overridden by it.
fn dates(q: &str, sentence: &str, context: &str) -> bool {
    let canonical = calendar::canon(sentence);
    let want = measurements(q);
    let have = measurements(&canonical);
    let all = measurements(context);
    for unit in ["年", "月", "日"] {
        let matches = |u: &&(String, &'static str)| u.1 == unit;
        let mut fields = want.iter().filter(matches);
        let Some((val, _)) = fields.next() else {
            continue;
        };
        if fields.any(|(v, _)| v != val) {
            continue;
        }
        // "完成周期 3 个月" is a duration, not a month of the year.
        if unit == "月" && !want.iter().any(|(_, u)| *u == "年") && !q.contains(&format!("{val}月"))
        {
            continue;
        }
        let mut local = have.iter().filter(matches).peekable();
        if local.peek().is_some() {
            if local.any(|(v, _)| v != val) {
                return false;
            }
        } else if !all.iter().any(|(v, u)| *u == unit && v == val)
            || all.iter().any(|(v, u)| *u == unit && v != val)
        {
            return false;
        }
    }
    if let Some(period) = calendar::quarter(q) {
        if calendar::quarter(&canonical).or_else(|| calendar::quarter(context)) != Some(period) {
            return false;
        }
    }
    true
}

// These are conservative mismatch checks. They do not purport to prove
// textual entailment. A blocked answer leaves the original citations intact.
pub(super) fn aligned(q: &str, sentence: &str, hit: &Value) -> bool {
    let source = hit["text"].as_str().unwrap_or("");
    let title = hit["name"].as_str().unwrap_or("");
    let context = calendar::canon(&format!("{title}\n{source}"));
    if !dates(q, sentence, &context) {
        return false;
    }
    if !has(q, &["变更前", "初稿", "旧版", "历史版本", "原合同"]) {
        let obsolete = [
            "作废",
            "已失效",
            "已废止",
            "已撤销",
            "已被替代",
            "已经废止",
            "已被正式变更",
            "不再执行",
            "尚未批准",
            "未获批准",
            "未生效",
            "尚未同意",
            "未经批准",
            "尚未得到",
            "待审批",
            "尚未生效",
        ];
        let draft = [
            "初稿",
            "草稿",
            "草案",
            "暂定",
            "讨论稿",
            "征求意见",
            "原合同约定",
            "拟由",
            "拟定",
            "提议",
            "计划",
            "申报",
            "申请延期",
        ];
        if has(
            q,
            &[
                "最新",
                "现行",
                "生效",
                "有效",
                "正式",
                "更正",
                "最终",
                "最后一次",
                "批准",
                "批复",
                "签发",
            ],
        ) {
            if has(sentence, &obsolete)
                || has(sentence, &draft)
                || has(title, &["已废止", "草稿", "讨论稿", "征求意见稿"])
            {
                return false;
            }
            if !has(
                source,
                &[
                    "批准",
                    "已批",
                    "批复",
                    "正式",
                    "生效",
                    "有效",
                    "最新",
                    "现行",
                    "签发",
                    "盖章",
                    "已签",
                    "最终",
                    "更正",
                    "已通过",
                    "定稿",
                    "现执行",
                    "确认",
                    "核准",
                    "签署",
                    "同意",
                    "决议",
                ],
            ) && !has(
                title,
                &[
                    "正式", "生效", "批复", "现行", "签发", "最终", "更正", "定稿",
                ],
            ) {
                return false;
            }
        }
        if has(
            q,
            &[
                "实际",
                "实收",
                "实付",
                "实绩",
                "已完成",
                "完成了",
                "实际签收",
            ],
        ) && !has(q, &["计划与", "计划和", "计划及"])
        {
            if has(
                sentence,
                &[
                    "计划",
                    "预计",
                    "估算",
                    "目标值",
                    "拟定",
                    "草案",
                    "申请",
                    "计划数",
                    "预算数",
                    "预计值",
                    "尚未",
                    "未完成",
                    "待确认",
                ],
            ) && !has(sentence, &["实际", "实收", "实付", "实绩"])
            {
                return false;
            }
        }
    }
    for (a, b) in [
        ("兼职", "全职"),
        ("含税", "不含税"),
        ("税前", "税后"),
        ("已验收", "未验收"),
        ("在职", "离职"),
        ("线上", "线下"),
        ("南区", "北区"),
        ("东区", "西区"),
    ] {
        let test = |w: &str, other: &str| {
            let matches =
                |s: &str, k: &str| s.contains(k) && !(other.contains(k) && s.contains(other));
            matches(q, w) && !q.contains(other)
                && sentence.contains(other)
                && !matches(sentence, w)
        };
        if test(a, b) || test(b, a) {
            return false;
        }
    }
    // Do not transfer a matched amount between obvious labelled entities.
    for key in [
        "库", "站", "仓", "组", "区", "店", "线", "班", "标段", "厂房",
    ] {
        for (i, _) in q.match_indices(key) {
            let Some(prefix) = q[..i].trim_end().chars().next_back() else {
                continue;
            };
            if "东南西北甲乙丙丁红蓝".contains(prefix)
                && !sentence.contains(&format!("{prefix}{key}"))
            {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_filters_keep_signed_amounts_and_comparisons() {
        for (q, s, expected) in [
            ("南城2025年6月补贴-100元", "南城2025-06补贴100元", false),
            ("南城2025年6月补贴100元", "南城2025-06补贴100元", true),
            (
                "2024年与2025年数据分别是多少",
                "南城2024年6月补贴100元",
                true,
            ),
            (
                "2024年与2025年数据分别是多少",
                "南城2023年6月补贴100元",
                false,
            ),
        ] {
            let plan = finding::Plan::new(q, false, Some(2026));
            assert_eq!(
                relevant(&json!({"name":s,"text":s}), &plan, &constraints(&plan)),
                expected,
                "{q} {s}"
            );
        }
    }

    #[test]
    fn replay_time_postings() -> Result<()> {
        let bytes = include_bytes!("../../qa/focus41.json");
        let rows: Vec<Value> = serde_json::from_slice(bytes)?;
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        db.execute("INSERT INTO roots(path) VALUES('mock')", [])?;
        // These are decoded synthetic passages, including OFD, supplied by
        // the offline test. Include every provided format in this test DB.
        db.execute("INSERT OR IGNORE INTO body_ext(ext) VALUES('ofd')", [])?;
        let mut targets = Vec::new();
        let mut count = 0;
        for row in rows {
            for h in row["time"].as_array().into_iter().flatten() {
                let name = h["name"].as_str().unwrap();
                let text = h["text"].as_str().unwrap();
                let path = format!("mock/{count}/{name}");
                store::insert(
                    &db,
                    "mock",
                    &path,
                    9,
                    90,
                    &[("1".into(), text.to_owned())],
                    "",
                )?;
                db.execute(
                    "INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
                    SELECT 'mock',path,name,ext,kind,mt,sz,'','' FROM docs WHERE path=?",
                    params![path],
                )?;
                count += 1;
                if h["target"] == true {
                    targets.push((row["q"].as_str().unwrap().to_owned(), path));
                }
            }
        }
        let mut top1 = 0;
        let mut found = 0;
        let mut other_first = 0;
        for (q, path) in &targets {
            let plan = finding::Plan::new(q, false, Some(2026));
            let lookup = plan.query();
            let mut hits = trace::planned(
                &db,
                &lookup,
                &words(&lookup),
                names::Filters::default(),
                &|| false,
                false,
                &plan,
            )?;
            hits.retain(|h| h["matchKind"] != "title" && relevant(h, &plan, &constraints(&plan)));
            if hits.first().is_some_and(|h| h["path"] == path.as_str()) {
                top1 += 1
            } else if !hits.is_empty() {
                other_first += 1
            }
            if hits.iter().any(|h| h["path"] == path.as_str()) {
                found += 1
            }
        }
        eprintln!("Time subset: {count} excerpts, {} queries, top1 {top1}, any {found}, unrelated first {other_first}",targets.len());
        assert_eq!((count, targets.len()), (200, 100));
        assert!(top1 >= 90 && found >= top1 && other_first == 0);
        Ok(())
    }

    #[test]
    fn replay_intents_and_filters() {
        let bytes = include_bytes!("../../qa/focus41.json");
        let rows: Vec<Value> = serde_json::from_slice(bytes).unwrap();
        let mut routing = [0; 4];
        let mut dating = [0; 4];
        for row in rows {
            let q = row["q"].as_str().unwrap();
            let plan = finding::Plan::new(q, false, Some(2026));
            let target = row["file"].as_bool().unwrap();
            routing[2 * target as usize + plan.files as usize] += 1;
            for h in row["time"].as_array().into_iter().flatten() {
                let target = h["target"].as_bool().unwrap();
                let accepted = relevant(h, &plan, &constraints(&plan));
                dating[2 * target as usize + accepted as usize] += 1;
            }
        }
        eprintln!("TN, FP, FN, TP: file {routing:?} time {dating:?}");
        assert_eq!((routing[1], dating[1]), (0, 0));
        assert!(routing[3] >= 200 && dating[3] >= 90);
    }
}
