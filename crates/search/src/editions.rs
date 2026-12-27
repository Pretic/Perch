//! A filename is a hint, never proof of identical content. Reorder only
//! comparable sibling slots or identical names in parallel workflow folders.
//! No path lookups, database changes or suppression of search results.
use super::*;
use std::collections::BTreeMap;

mod markers;
#[cfg(test)]
mod practice_tests;
mod reorder;
#[cfg(test)]
mod workflow_tests;

// Lower-confidence project hint for explicit final editions only. Do not
// project a date, a version number, a template or a copy onto the query.
pub(super) fn final_variant(word: &str, stem: &str) -> bool {
    if stem.len() > 512 || stem.contains(['/', '\\']) {
        return false;
    }
    let lower = stem.to_ascii_lowercase();
    let (base, metadata) = markers::split(&lower);
    base == word
        && metadata.status == Some(5)
        && metadata.date.is_none()
        && metadata.version.is_none()
}

pub(super) fn low_priority_variant(stem: &str) -> bool {
    if stem.len() > 512 {
        return true;
    }
    let lower = stem.to_ascii_lowercase();
    matches!(markers::split(&lower).1.status, Some(1 | 2))
}

/// Only the last folder label may be an ordinal. Do not turn years,
/// site numbers or arbitrary strings such as “2025初稿” into a workflow.
pub(super) fn workflow_label(s: &str) -> &str {
    let n = s.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=2).contains(&n) || s[..n].bytes().all(|v| v == b'0') {
        return s;
    }
    let tail = s[n..].trim_start_matches(['.', '、', '-', '_', ' ', '．']);
    if tail.len() == s.len() - n || tail.is_empty() {
        s
    } else {
        tail
    }
}

/// Small project folders and indexed prefix seeks share this conservative
/// rule. A partial title may help a report, not a copy, date, site number
/// or arbitrary neighbouring file with a common prefix.
pub(super) fn project_title(word: &str, stem: &str) -> bool {
    if stem.len() > 256 || !stem.starts_with(word) {
        return false;
    }
    let (base, m) = markers::split(stem);
    let Some(rest) = base.strip_prefix(word) else {
        return false;
    };
    matches!(m.status, None | Some(5))
        && m.date.is_none()
        && m.version.is_none()
        && !rest.is_empty()
        && rest.len() <= 60
        && rest.chars().all(|c| ('一'..='鿿').contains(&c))
        && [
            "报告",
            "清单",
            "记录",
            "统计表",
            "方案",
            "计划",
            "纪要",
            "明细表",
            "报告书",
            "说明",
            "汇总表",
            "预算表",
            "台账",
            "申请表",
            "通知",
            "制度",
            "手册",
        ]
        .iter()
        .any(|label| base.ends_with(label))
}

const HEAD: usize = 32;
const TAGS: &[(&str, u8)] = &[
    ("最终定稿", 5),
    ("最终确认版", 5),
    ("盖章扫描件", 5),
    ("审定稿", 5),
    ("终审稿", 5),
    ("已盖章", 5),
    ("签字版", 5),
    ("报送版", 5),
    ("待审稿", 3),
    ("空白模板", 2),
    ("留档稿", 1),
    ("历史备份", 1),
    ("复制件", 1),
    ("最终版本", 5),
    ("正式发布版", 5),
    ("盖章版", 5),
    ("盖章稿", 5),
    ("签章版", 5),
    ("印发版", 5),
    ("印发稿", 5),
    ("修订定稿", 5),
    ("终版", 5),
    ("报审稿", 3),
    ("校核稿", 3),
    ("送审版", 3),
    ("征求意见版", 3),
    ("旧版本", 1),
    ("存档副本", 1),
    ("签发稿", 5),
    ("审批稿", 4),
    ("报批稿", 4),
    ("修改稿", 3),
    ("修订稿", 3),
    ("修订版", 4),
    ("评审稿", 3),
    ("参考模板", 2),
    ("历史存档", 1),
    ("自动备份", 1),
    ("最终版", 5),
    ("最终稿", 5),
    ("终稿版", 5),
    ("正式版", 5),
    ("正式稿", 5),
    ("定稿版", 5),
    ("终稿", 5),
    ("定稿", 5),
    ("发布版", 5),
    ("签发版", 5),
    ("final", 5),
    ("征求意见稿", 3),
    ("送审稿", 3),
    ("讨论稿", 3),
    ("草稿", 3),
    ("初稿", 3),
    ("草案", 3),
    ("draft", 3),
    ("模板", 2),
    ("样稿", 2),
    ("template", 2),
    ("历史版本", 1),
    ("历史版", 1),
    ("历史稿", 1),
    ("旧版", 1),
    ("旧稿", 1),
    ("备份", 1),
    ("副本", 1),
    ("copy", 1),
    ("backup", 1),
];
fn explicit(q: &str) -> bool {
    let q = q.to_ascii_lowercase();
    TAGS.iter().any(|(tag, _)| q.contains(tag))
        || [
            "历史", "版本", "原稿", "旧", "初版", "存档", "归档", "副本", "原版", "早期", "备份",
            "version ", "ver.",
        ]
        .iter()
        .any(|s| q.contains(s))
        || q.contains("v ")
        || q.contains('第') && q.contains('版')
        || q.as_bytes()
            .windows(4)
            .any(|s| s.iter().all(u8::is_ascii_digit))
        || q.as_bytes()
            .windows(2)
            .any(|s| s[0] == b'v' && s[1].is_ascii_digit())
}
pub(super) fn head(query: &Query, offset: usize) -> usize {
    // A fixed prefix independent of the requested page size ensures that
    // paging through 1, 9 or 60 rows returns the exact same sequence.
    if offset < HEAD
        && query.ranking == Ranking::Smart
        // Learned or opened rows are individually protected below.
        && matches!(query.parts.as_slice(), [(false, Part::Word { value, exact: false, .. })]
            if !explicit(value))
    {
        HEAD
    } else {
        0
    }
}
/// Reorder equivalent sibling slots only. Callers bound the input to the
/// shared result prefix, before slicing any user-visible pages.
pub fn rerank_versions(q: &str, items: &mut [Value]) {
    // Partial dates and versions are common while typing. Only guard this
    // rerank; do not change prefix size or affect other ranking stages.
    if items.len() < 2 || explicit(q) || markers::partial_marker(q) {
        return;
    }
    // Keep active project and neutral rows in their own slots. Siblings in the
    // same active project can still be sorted, including same-name folders.
    let mut groups = [reorder::Families::default(), reorder::Families::default()];
    for (i, item) in items.iter().enumerate() {
        let Some(name) = item["name"].as_str() else {
            continue;
        };
        let Some(path) = item["path"].as_str() else {
            continue;
        };
        let Some((parent, leaf)) = path.rsplit_once(['/', '\\']) else {
            continue;
        };
        let Some((base, ext)) = name.rsplit_once('.') else {
            continue;
        };
        let ext = ext.to_ascii_lowercase();
        if !matches!(
            ext.as_str(),
            "doc"
                | "rtf"
                | "dot"
                | "pot"
                | "pps"
                | "xlt"
                | "docx"
                | "docm"
                | "wps"
                | "wpt"
                | "xlsx"
                | "xls"
                | "xlsm"
                | "et"
                | "ett"
                | "ppt"
                | "pptx"
                | "pptm"
                | "dps"
                | "dpt"
                | "pdf"
                | "ofd"
                | "txt"
                | "md"
                | "csv"
                | "tsv"
        ) || !leaf.eq_ignore_ascii_case(name)
            || item["kind"] == "folder"
            || item["opens"].as_i64().unwrap_or(0) > 0
            || item["lastOpen"].as_i64().unwrap_or(0) > 0
        {
            continue;
        }
        let tier = item["matchType"]
            .as_str()
            .or_else(|| item["source"].as_str())
            .unwrap_or("");
        if !matches!(
            tier,
            "name" | "body" | "both" | "文件名" | "全文索引" | "临时全文"
        ) {
            continue;
        }
        groups[usize::from(item["projectMatch"] == true)].push(
            i,
            parent,
            base,
            ext,
            tier,
            base.eq_ignore_ascii_case(q) || name.eq_ignore_ascii_case(q),
        );
    }
    for group in groups {
        group.apply(items);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn split(s: &str) -> (&str, u8, Option<[u16; 3]>) {
        let (root, m) = markers::split(s);
        assert!(m.date.is_none());
        (root, m.status.unwrap_or(4), m.version)
    }
    fn doc(name: &str) -> Value {
        json!({"name":name,"path":format!(r"D:\项目\{name}"),"source":"文件名"})
    }
    #[test]
    fn conservative_sibling_slots() {
        let mut hits = vec![
            doc("安全文化报告-副本.docx"),
            doc("安全文化报告-阶段2.docx"),
            doc("安全文化报告（初稿）.docx"),
            doc("安全文化报告-正式版.docx"),
            doc("安全文化报告-模板.docx"),
            doc("安全文化报告.docx"),
            doc("安全文化报告-终稿 (1).docx"),
            doc("安全文化报告-旧版.docx"),
        ];
        let input = hits.clone();
        for query in ["模板", "初稿", "副本", "旧版", "版本", "v1.5", "draft"] {
            rerank_versions(query, &mut hits);
            assert_eq!(hits, input);
        }
        rerank_versions("安全文化", &mut hits);
        let expected: Vec<_> = [3, 1, 5, 2, 4, 0, 6, 7]
            .iter()
            .map(|&i| input[i].clone())
            .collect();
        assert_eq!(hits, expected);
        rerank_versions("安全文化", &mut hits);
        assert_eq!(hits, expected);
        let mut revision = vec![
            doc("电力预算方案-V1.3.xlsx"),
            doc("电力预算方案_V1.10.xlsx"),
            doc("电力预算方案-v1.8.xlsx"),
        ];
        rerank_versions("电力", &mut revision);
        assert_eq!(revision[0]["name"], "电力预算方案_V1.10.xlsx");
        assert_eq!(revision[2]["name"], "电力预算方案-V1.3.xlsx");
    }
    #[test]
    fn office_workflow_copies_are_preserved_and_only_siblings_move() {
        let mut items = vec![
            doc("副本 - 安全评价报告.doc"),
            doc("安全评价报告（修改稿）.doc"),
            doc("安全评价报告（签发稿）.doc"),
            doc("安全评价报告-参考模板.doc"),
        ];
        let original = items.clone();
        rerank_versions("修改稿", &mut items);
        assert_eq!(items, original);
        rerank_versions("安全", &mut items);
        assert_eq!(items, [2, 1, 3, 0].map(|i| original[i].clone()));
        assert_eq!(split("副本管理制度"), ("副本管理制度", 4, None));
    }
    #[test]
    fn keep_projects_evidence_exact_names_and_usage_separate() {
        let mut hits = vec![
            doc("计划报告2025初稿.docx"),
            doc("计划报告2026终稿.docx"),
            doc("计划报告2025终稿.pdf"),
            doc("计划报告2025.docx"),
            doc("计划报告2025终稿.docx"),
            doc("计划报告2025正式版.docx"),
            doc("计划报告2025正式稿.docx"),
            doc("计划报告2025定稿.docx"),
        ];
        hits[0]["opens"] = json!(1);
        hits[4]["path"] = json!("E:/归档/计划报告2025终稿.docx");
        hits[5]["matchType"] = json!("semantic");
        hits[6]["kind"] = json!("folder");
        hits[7]["matchType"] = json!("body");
        let before = hits.clone();
        rerank_versions("计划", &mut hits);
        assert_eq!(hits, before);
        let mut exact = vec![doc("报销审核表.txt"), doc("报销审核表（定稿）.txt")];
        rerank_versions("报销审核表", &mut exact);
        assert_eq!(exact[0]["name"], "报销审核表.txt");
        for name in [
            "年度预算表（2025）",
            "年度预算表（1）",
            "年度预算报告2025",
            "年度预算报告v1.2000",
            "年度预算报告v1.2.3.4",
            "safetyredraft",
            "试卷卷1",
        ] {
            assert_eq!(split(name), (name, 4, None));
        }
    }
}

#[cfg(test)]
#[test]
fn revisions_preserve_all_pages_and_manual_order() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch("CREATE TABLE entries(id INTEGER PRIMARY KEY,root TEXT,path TEXT,name TEXT,ext TEXT,kind TEXT,mt INTEGER,sz INTEGER,pinyin TEXT,initials TEXT,opens INTEGER,last_open INTEGER)")?;
    for project in 0..200 {
        for (k, tag) in ["正式版", "模板", "初稿", "草稿", "副本"]
            .iter()
            .enumerate()
        {
            let name = format!("检修方案{project:03}-{tag}.docx");
            // Rotate mtimes to make every category first for one fifth of
            // projects. With zero usage, Frequent is the old tie-break order.
            db.execute(
                "INSERT INTO entries VALUES(NULL,'d',?1,?2,'docx','word',?3,1,'','',0,0)",
                params![format!("d/{name}"), name, (project + k) % 5],
            )?;
        }
    }
    let mut r = Reader::new(db);
    let mut query = |s: &str, limit, offset, ranking| -> Result<Vec<Value>> {
        let mut answer = r.ranked(s, Filters::default(), limit, offset, ranking, |_, _| {
            Ok(vec![])
        })?;
        Ok(answer["items"].as_array_mut().unwrap().drain(..).collect())
    };
    let mut legacy = 0;
    let mut smart = 0;
    for i in 0..200 {
        let s = format!("检修方案{i:03}");
        let before = query(&s, 1, 0, Ranking::Frequent)?;
        let after = query(&s, 1, 0, Ranking::Smart)?;
        legacy += usize::from(before[0]["name"].as_str().unwrap().contains("正式版"));
        smart += usize::from(after[0]["name"].as_str().unwrap().contains("正式版"));
    }
    eprintln!(
        "200 synthetic office families · preferred final top1 · mtime {legacy}, smart {smart}"
    );
    assert_eq!((legacy, smart), (40, 200));
    let all = query("检修", 1000, 0, Ranking::Smart)?;
    let mut paged = Vec::new();
    for offset in (0..1000).step_by(37) {
        paged.extend(query("检修", 37, offset, Ranking::Smart)?);
    }
    assert_eq!(all, paged);
    for (offset, row) in all.iter().enumerate().take(35) {
        assert_eq!(query("检修", 1, offset, Ranking::Smart)?[0], *row);
    }
    assert_eq!(all.len(), 1000);
    let explicit = query("初稿", 1, 0, Ranking::Smart)?;
    assert!(explicit[0]["name"].as_str().unwrap().contains("初稿"));
    Ok(())
}

/// Two live paths with an identical file digest may have different names.
/// Only replace a labelled copy/template/draft by its explicit final sibling.
/// Veto ambiguous projects, version changes and user requests for a revision.
pub fn final_sibling(q: &str, current: &str, other: &str) -> bool {
    let (Some((a, ea)), Some((b, eb))) =
        (current.rsplit_once('.'), other.rsplit_once('.'))
    else {
        return false;
    };
    if !ea.eq_ignore_ascii_case(eb) || a.len().max(b.len()) > 512 {
        return false;
    }
    let (a, b) = (a.to_ascii_lowercase(), b.to_ascii_lowercase());
    let (base, m) = markers::split(&a);
    if !matches!(m.status, Some(1..=3)) || base.chars().count() < 2 {
        return false;
    }
    let (candidate, n) = markers::split(&b);
    base == candidate
        && n.status == Some(5)
        && m.version == n.version
        && m.date == n.date
        && !explicit(q)
        && !markers::partial_marker(q)
}

