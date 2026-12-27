//! Use only recent, successful, non-private opens already learned by the app.
//! No new activity log. The candidate set and all file constraints stay fixed.
use super::*;
use std::collections::HashMap;

const RECENT: i64 = DAY / 48;
const WINDOW: usize = 512;
fn office(ext: &str) -> bool {
    matches!(
        ext,
        "dot"
            | "rtf"
            | "xlt"
            | "pps"
            | "pot"
            | "docm"
            | "xlsm"
            | "pptm"
            | "doc"
            | "docx"
            | "wps"
            | "wpt"
            | "xlsx"
            | "xls"
            | "et"
            | "ett"
            | "ppt"
            | "pptx"
            | "dps"
            | "dpt"
            | "pdf"
            | "ofd"
            | "txt"
            | "md"
            | "csv"
            | "tsv"
    )
}
fn parent(path: &str) -> Option<&str> {
    path.rsplit_once(['\\', '/'])
        .map(|(dir, _)| dir)
        .filter(|d| d.len() > 2 && !d.starts_with(r"\\") && !d.starts_with("//"))
}
fn leaf(p: &str) -> &str {
    p.rsplit(['\\', '/']).next().unwrap_or_default()
}
fn broad(p: &str) -> bool {
    let s = leaf(p).to_ascii_lowercase();
    [
        "desktop",
        "download",
        "downloads",
        "documents",
        "my documents",
        "onedrive",
        "temp",
        "cache",
        "文档",
        "下载",
        "工作",
        "资料",
        "桌面",
        "合同",
        "项目",
        "项目资料",
        "全部项目",
        "历史项目",
        "客户项目",
        "项目管理",
        "项目汇总",
        "项目档案",
        "项目文件",
        "在建项目",
        "各类项目",
        "工程项目",
        "工程管理",
        "项目库",
        "工程资料",
        "合同管理",
        "projects",
        "project",
    ]
    .contains(&s.as_str())
}
fn named(p: &str) -> bool {
    let n = leaf(p).to_ascii_lowercase();
    n.chars().count() >= 4
        && !broad(p)
        && ["项目", "工程", "课题", "标段", "合同", "project"]
            .iter()
            .any(|s| n.contains(s))
}
// Allow parallel work areas under a concrete folder without inferring that
// every sibling under e.g. D:\资料 belongs to one project.
const WORK_AREAS: &[&str] = &[
    "研究报告",
    "研究成果",
    "过程资料",
    "成果报告",
    "成果资料",
    "数据分析",
    "调研资料",
    "验收报告",
    "实施记录",
    "检查记录",
    "汇报材料",
    "专家意见",
    "测算数据",
    "统计数据",
    "现场记录",
    "工作底稿",
    "应答文件",
    "技术文件",
    "商务文件",
    "招标文件",
    "评审材料",
    "支撑材料",
    "会议材料",
    "附件",
    "预算",
    "报告",
    "图纸",
    "校核",
    "报表",
    "应答",
    "评审",
    "技术",
    "商务",
    "技术资料",
    "报价",
    "会议纪要",
    "工作记录",
    "实施方案",
    "验收资料",
    "成果文件",
    "工作报告",
    "现场资料",
    "人员名单",
    "设计文件",
];
fn work_area(p: &str) -> bool {
    WORK_AREAS.contains(&editions::workflow_label(leaf(p)))
}
// These labels can describe a record being consulted, not the active job.
// Match whole components, never a substring such as "备份系统改造工程".
fn archive(dir: &str) -> bool {
    dir.split(['/', '\\']).any(|part| {
        let part = editions::workflow_label(part);
        [
            "归档",
            "存档",
            "历史版本",
            "备份",
            "旧版",
            "模板",
            "历史稿",
            "自动备份",
            "旧稿",
            "历史资料",
            "参考模板",
            "参考资料",
            "archive",
            "backup",
            "templates",
        ]
        .iter()
        .any(|name| part.eq_ignore_ascii_case(name))
    })
}

#[derive(Debug)]
struct Activity {
    root: String,
    include_children: bool,
    strong: bool,
    recent_dirs: Vec<String>,
    interrupted: bool,
}
impl Activity {
    fn includes(&self, dir: &str) -> bool {
        self.root == dir
            || (self.include_children && parent(dir) == Some(&self.root) && work_area(dir))
    }
    fn weight(&self, dir: &str, exact: bool) -> i16 {
        if self.interrupted {
            return if exact && self.here(dir) { 8 } else { 0 };
        }
        if !self.here(dir) {
            return if exact { 10 } else { 3 };
        }
        match (self.strong, exact) {
            (true, true) => 84,
            (false, true) => 34,
            (true, false) => 32,
            (false, false) => 12,
        }
    }
    fn here(&self, dir: &str) -> bool {
        self.recent_dirs.iter().any(|recent| recent == dir)
    }
}
fn common_project(a: &str, b: &str) -> Option<Activity> {
    if archive(a) || archive(b) {
        return None;
    }
    let mut area = Activity {
        root: a.to_owned(),
        include_children: false,
        strong: false,
        recent_dirs: vec![a.to_owned()],
        interrupted: false,
    };
    if a == b {
        if broad(a) {
            return None;
        }
        // Consecutive opens in a known work folder may support its parallel
        // work folders, never arbitrary siblings that could be other sites.
        if work_area(a) {
            if let Some(root) = parent(a).filter(|root| named(root)) {
                area.root = root.to_owned();
                area.include_children = true;
            } else if parent(a).is_none_or(broad) {
                return None;
            }
        }
        return Some(area);
    }
    let root = if parent(a) == Some(b) {
        b
    } else if parent(b) == Some(a) {
        a
    } else if parent(a) == parent(b) {
        parent(a)?
    } else {
        return None;
    };
    if !named(root)
        && !(work_area(a) && work_area(b) && !broad(root) && leaf(root).chars().count() >= 5)
    {
        return None;
    }
    area.root = root.to_owned();
    area.include_children = true;
    area.recent_dirs.push(b.to_owned());
    (area.includes(a) && area.includes(b)).then_some(area)
}
fn active(db: &Connection, now: i64) -> Result<Option<Activity>> {
    let mut st = db.prepare_cached(
        "SELECT r.target,e.path,e.ext,e.last_open,r.last_open
         FROM rank_preferences r LEFT JOIN entries e ON e.id=r.entry
         WHERE r.last_open>=?1 ORDER BY r.last_open DESC LIMIT 8",
    )?;
    let mut rows = st.query([now.saturating_sub(RECENT)])?;
    let mut distinct = Vec::with_capacity(8);
    while let Some(r) = rows.next()? {
        let id = r.get::<_, i64>(0)?;
        let stamp = r.get::<_, i64>(4)?;
        if id <= 0 || stamp > now {
            break;
        }
        if distinct.iter().any(|&(target, _, _)| target == id) {
            continue;
        }
        if !office(text(r, 2)?) || r.get::<_, i64>(3)? != stamp {
            break;
        }
        let Some(dir) = parent(text(r, 1)?) else {
            break;
        };
        distinct.push((id, dir.to_string(), stamp));
    }
    if distinct.len() < 2 || distinct[0].2 <= distinct[1].2 {
        return Ok(None);
    }
    // Ignore a pair at the end of repeated short visits to unrelated
    // projects. We observe only deduplicated opens, not a browsing log.
    // Require three *completed* pairs and a fourth distinct context. Do
    // not infer a transition from missing, stale, or simultaneous rows.
    if distinct.len() == 8
        && now.saturating_sub(distinct[7].2) <= RECENT / 2
        && distinct.windows(2).all(|d| d[0].2 > d[1].2)
        && distinct
            .chunks_exact(2)
            .all(|d| common_project(&d[0].1, &d[1].1).is_some())
        && (0..4).all(|i| {
            (i + 1..4).all(|j| common_project(&distinct[i * 2].1, &distinct[j * 2].1).is_none())
        })
    {
        return Ok(None);
    }
    // Newest first. Treat a *single* detour as noise only after the
    // user has opened another file in the earlier project. XAAA, ABAB,
    // stale sessions and same-tick events must never manufacture a return.
    let mut area = if let Some(mut a) = common_project(&distinct[0].1, &distinct[1].1) {
        a.strong = distinct.len() >= 3
            && a.includes(&distinct[2].1)
            && distinct[0].2 > distinct[1].2
            && distinct[1].2 > distinct[2].2
            && now.saturating_sub(distinct[2].2) <= RECENT / 2;
        a
    } else {
        if distinct.len() < 4
            || now.saturating_sub(distinct[3].2) > RECENT / 3
            || distinct.windows(2).any(|d| d[0].2 <= d[1].2)
        {
            return Ok(None);
        }
        let Some(mut a) = common_project(&distinct[0].1, &distinct[2].1) else {
            return Ok(None);
        };
        if !a.includes(&distinct[3].1) || a.includes(&distinct[1].1) {
            return Ok(None);
        }
        a.interrupted = true;
        a
    };
    // Include the third proven directory for large-project point lookups.
    if area.strong && !area.here(&distinct[2].1) {
        area.recent_dirs.push(distinct[2].1.clone());
    }
    Ok(Some(area))
}
pub(super) struct Context {
    area: Activity,
    votes: HashMap<i64, i16>,
}
impl Context {
    // Discover numbered siblings such as "03. 研究成果" by stepping over a
    // directory at a time in the existing path index. No LIKE, directory
    // traversal or new storage. A dense block of leading numbers is ignored
    // entirely rather than favouring the lexical first few directories.
    fn numbered_areas(
        db: &Connection,
        area: &Activity,
        slash: char,
        q: &Query,
    ) -> Result<Vec<String>> {
        let base = format!("{}{slash}", area.root);
        let mut lo = format!("{base}0");
        let hi = format!("{base}:");
        let mut seek = db.prepare_cached(
            "SELECT path FROM entries WHERE path >= ?1 AND path < ?2 ORDER BY path LIMIT 1",
        )?;
        let mut out = Vec::new();
        for _ in 0..=24 {
            q.check()?;
            let mut rows = seek.query(params![lo, hi])?;
            let Some(row) = rows.next()? else {
                return Ok(out);
            };
            let path = text(row, 0)?;
            let Some(tail) = path.strip_prefix(&base) else {
                return Ok(Vec::new());
            };
            if let Some((child, _)) = tail.split_once(slash) {
                let dir = format!("{base}{child}");
                if work_area(&dir) && !area.here(&dir) {
                    out.push(dir.clone());
                }
                lo = format!("{dir}{}", (slash as u8 + 1) as char);
            } else {
                // Advance past a root-level file or directory entry itself.
                lo = format!("{path}\u{1}");
            }
        }
        Ok(Vec::new())
    }
    // Cover every eligible direct work folder with a bounded binary index
    // seek. A common prefix does not prove a match. Never use a truncated
    // sample of a family, even when all the first rows look plausible.
    fn large_folder(
        db: &Connection,
        area: &Activity,
        word: &str,
        q: &Query,
    ) -> Result<HashMap<i64, i16>> {
        let mut votes = HashMap::new();
        if word.bytes().any(|b| b.is_ascii_alphabetic()) {
            return Ok(votes);
        }
        let mut seek = db.prepare_cached(
            "SELECT id,path FROM entries WHERE path>=? AND path<? ORDER BY path LIMIT 33",
        )?;
        let slash = if area.root.contains('\\') { '\\' } else { '/' };
        let children = if area.include_children && !area.interrupted {
            WORK_AREAS
        } else {
            &[]
        };
        let numbered = if children.is_empty() {
            Vec::new()
        } else {
            Self::numbered_areas(db, area, slash, q)?
        };
        let extra = children
            .iter()
            .map(|name| format!("{}{slash}{name}", area.root))
            .filter(|dir| !area.here(dir));
        let dirs = area
            .recent_dirs
            .iter()
            .cloned()
            .chain((!area.interrupted && !area.here(&area.root)).then(|| area.root.clone()))
            .chain(extra)
            .chain(numbered);
        let allow_finals = !area.interrupted && word.chars().count() >= 4;
        let short = !area.interrupted
            && word.chars().count() <= 3
            && word.chars().all(|c| ('一'..='鿿').contains(&c));
        let mut matches = Vec::with_capacity(32);
        for dir in dirs {
            q.check()?;
            let base = format!("{dir}{slash}");
            let prefix = format!("{base}{word}");
            let mut family = allow_finals || short;
            loop {
                let (lo, hi) = if family {
                    (prefix.clone(), format!("{prefix}{}", char::MAX))
                } else {
                    (format!("{prefix}."), format!("{prefix}/"))
                };
                let mut rows = seek.query(params![lo, hi])?;
                matches.clear();
                let mut count = 0;
                while let Some(row) = rows.next()? {
                    count += 1;
                    if count > 32 {
                        break;
                    }
                    let Some((stem, ext)) = text(row, 1)?
                        .strip_prefix(&base)
                        .and_then(|name| name.rsplit_once('.'))
                    else {
                        continue;
                    };
                    if !office(&ext.to_ascii_lowercase()) {
                        continue;
                    }
                    let exact = stem == word;
                    let final_title =
                        !exact && family && allow_finals && editions::final_variant(word, stem);
                    let prefix_title =
                        !exact && family && short && editions::project_title(word, stem);
                    if !exact && !final_title && !prefix_title {
                        continue;
                    }
                    let weight = area.weight(&dir, exact);
                    if weight > 0 {
                        matches.push((row.get::<_, i64>(0)?, weight));
                    }
                }
                if count <= 32 {
                    votes.extend(matches.drain(..));
                    break;
                }
                // A very busy prefix must not suppress an exact stem. Retry
                // with the dot boundary before giving up on this folder.
                if !family {
                    break;
                }
                family = false;
            }
        }
        Ok(votes)
    }
    /// If two projects alternate under the same term, a repeated, comparable
    /// choice in the *current* project needs to compete before the heap cut.
    /// A first visit, a dominant shortcut or one isolated detour cannot do so.
    fn finish(area: Activity, mut votes: HashMap<i64, i16>, q: &Query) -> Self {
        if area.strong && !area.interrupted && q.preferences.len() >= 2 {
            let best = q
                .preferences
                .iter()
                .filter(|(id, mass)| **id > 0 && mass.is_finite())
                .map(|(_, mass)| *mass)
                .fold(0.0, f64::max);
            if best >= 1.65 {
                for (id, hint) in &mut votes {
                    if let Some(&mass) = q.preferences.get(id) {
                        // At most 24 extra points for an established match.
                        // A weak adjacent partial title is insufficient.
                        if *hint >= 10 && mass >= 1.65 && mass * 1.5 >= best {
                            *hint += 24;
                        }
                    }
                }
            }
        }
        Self { area, votes }
    }
    pub(super) fn prepare(db: &Connection, q: &Query) -> Result<Option<Self>> {
        if editions::head(q, 0) == 0 {
            return Ok(None);
        }
        let Some((word, _)) = q.singleton() else {
            return Ok(None);
        };
        if word.chars().count() < 2
            || word.len() > 160
            || !word.chars().all(char::is_alphabetic)
            || (word.is_ascii() && word.len() < 4)
        {
            return Ok(None);
        }
        let Some(area) = active(db, q.now)? else {
            return Ok(None);
        };
        let slash = if area.root.contains('\\') { '\\' } else { '/' };
        let lo = format!("{}{slash}", area.root);
        let hi = format!("{}{}", area.root, (slash as u8 + 1) as char);
        // Skip directly in the covering index. Decoding 513 paths into Rust
        // and then discarding the derived votes wastes work on large folders.
        let large = db
            .prepare_cached(
                "SELECT 1 FROM entries WHERE path>=? AND path<? ORDER BY path LIMIT 1 OFFSET ?",
            )?
            .exists(params![lo, hi, WINDOW as i64])?;
        if large {
            let votes = Self::large_folder(db, &area, word, q)?;
            return Ok(Some(Self::finish(area, votes, q)));
        }
        let mut st = db.prepare_cached(
            "SELECT id,path FROM entries WHERE path>=? AND path<? ORDER BY path LIMIT ?",
        )?;
        let mut rows = st.query(params![lo, hi, (WINDOW + 1) as i64])?;
        let mut votes = HashMap::new();
        let mut seen = 0;
        while let Some(r) = rows.next()? {
            seen += 1;
            if seen > WINDOW {
                votes = Self::large_folder(db, &area, word, q)?;
                break;
            }
            if seen % 64 == 0 {
                q.check()?;
            }
            let path = text(r, 1)?;
            let Some(dir) = parent(path).filter(|p| area.includes(p)) else {
                continue;
            };
            let Some((stem, ext)) = leaf(path).rsplit_once('.') else {
                continue;
            };
            if !office(&ext.to_ascii_lowercase()) {
                continue;
            }
            let exact = stem.eq_ignore_ascii_case(word);
            if !exact
                && !stem.contains(word)
                && !(word.is_ascii() && stem.to_ascii_lowercase().contains(word))
            {
                continue;
            }
            if !exact && editions::low_priority_variant(stem) {
                continue;
            }
            let v = area.weight(dir, exact);
            if v > 0 {
                votes.insert(r.get(0)?, v);
            }
        }
        Ok(Some(Self::finish(area, votes, q)))
    }
    pub(super) fn boost(&self, id: i64) -> i16 {
        self.votes.get(&id).copied().unwrap_or(0)
    }
    pub(super) fn signal(&self) -> u8 {
        if self.area.interrupted {
            3
        } else if self.area.include_children {
            2
        } else if self.area.strong {
            1
        } else {
            0
        }
    }
    pub(super) fn promote(&self, now: i64, items: &mut [Value], prefs: &Preferences) {
        align(&self.area, now, items, prefs)
    }
}
fn align(dir: &Activity, now: i64, items: &mut [Value], prefs: &Preferences) {
    if items.len() < 2 {
        return;
    }
    let mut groups: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, item) in items.iter().enumerate() {
        if item["source"] != "文件名"
            || !office(item["ext"].as_str().unwrap_or_default())
            || item["kind"] == "folder"
            || item["id"].as_i64().unwrap_or(0) <= 0
        {
            continue;
        }
        // Never dislodge an explicit recent choice. Three separate work
        // documents are needed to challenge history from a prior day.
        let last = item["lastOpen"].as_i64().unwrap_or_default();
        if (item["opens"] != 0 || last != 0)
            && (!dir.strong
                || last <= 0
                || now.saturating_sub(last.saturating_mul(1_000_000_000)) < DAY)
        {
            continue;
        }
        if let Some(name) = item["name"].as_str() {
            groups.entry(name).or_default().push(i);
        }
    }
    let mut moves = Vec::new();
    for group in groups.into_values().filter(|g| g.len() >= 2) {
        if let Some(i) = group.iter().copied().find(|&i| {
            items[i]["path"]
                .as_str()
                .and_then(parent)
                .is_some_and(|p| dir.includes(p))
        }) {
            if i != group[0] {
                // A prior deliberate habit is not displaced by directory
                // context alone. Require repeated choices of this same
                // query in the proposed project before reviving it.
                let weight = |idx: usize| {
                    items[idx]["id"]
                        .as_i64()
                        .and_then(|id| prefs.get(&id))
                        .copied()
                        .unwrap_or_default()
                };
                if weight(group[0]) > 1.0 && weight(i) <= 1.0 {
                    continue;
                }
                let direct = items[i]["path"]
                    .as_str()
                    .and_then(parent)
                    .is_some_and(|p| dir.here(p));
                // An adjacent unit is weaker than a direct project match.
                // Respect a clearly dominant recurring query choice.
                if !direct {
                    if dir.interrupted {
                        continue;
                    }
                    // A person who regularly picks several namesakes for
                    // this query benefits more from nearby project evidence
                    // than someone using the term as a fixed shortcut.
                    let familiar = group.iter().filter(|&&j| weight(j) > 1.0).count();
                    let rest: f64 = group.iter().skip(1).map(|&j| weight(j)).sum();
                    let distributed = familiar >= 3 && weight(group[0]) <= rest;
                    if !distributed && weight(group[0]) > weight(i) {
                        continue;
                    }
                }
                moves.push((group[0], i));
            }
        }
    }
    for (dest, src) in moves {
        items.swap(dest, src);
        items[dest]["projectMatch"] = json!(true);
    }
}
#[cfg(test)]
fn promote(db: &Connection, now: i64, items: &mut [Value]) {
    if let Ok(Some(a)) = active(db, now) {
        align(&a, now, items, &Preferences::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_siblings_require_a_named_project_and_exact_boundaries() {
        let active = common_project("D:/工作/输电项目/应答", "D:/工作/输电项目/预算").unwrap();
        assert!(active.includes("D:/工作/输电项目/附件"));
        assert!(active.includes("D:/工作/输电项目"));
        assert!(!active.includes("D:/工作/输电项目二期/附件"));
        assert!(!active.includes("D:/工作/输电项目/归档/附件"));
        assert!(common_project("D:/工作/项目资料/甲", "D:/工作/项目资料/乙").is_none());
        assert!(common_project("D:/工作/工程甲", "D:/工作/工程乙").is_none());
        assert!(common_project("D:/Documents/a", "D:/Documents/b").is_none());
    }
    #[test]
    fn recent_project_is_transient_and_only_breaks_untouched_ties() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE entries(id INTEGER PRIMARY KEY,path TEXT,ext TEXT,last_open INTEGER);
        CREATE TABLE rank_preferences(target INTEGER,entry INTEGER,last_open INTEGER);
        INSERT INTO entries VALUES(1,'E:/项目甲/校核.docx','docx',200),(2,'E:/项目甲/进度.xlsx','xlsx',100);
        INSERT INTO rank_preferences VALUES(1,1,200),(2,2,100)")?;
        let item = |id: i64, dir: &str, ext: &str| {
            json!({"id":id,"source":"文件名","ext":ext,"opens":0,"lastOpen":0,
            "name":format!("工程投资表.{ext}"),"path":format!("E:/{dir}/工程投资表.{ext}")})
        };
        let rows = vec![
            item(3, "项目乙", "xlsx"),
            item(4, "项目丙", "xlsx"),
            item(5, "项目甲", "xlsx"),
            item(6, "项目乙", "exe"),
            item(7, "项目甲", "exe"),
        ];
        let mut selected = rows.clone();
        promote(&db, 201, &mut selected);
        assert_eq!(selected[0]["id"], 5);
        assert_eq!(selected[0]["projectMatch"], true);
        assert_eq!(selected[3]["id"], 6);
        let mut older = rows.clone();
        promote(&db, RECENT + 101, &mut older);
        assert_eq!(older, rows);
        let mut chosen = rows.clone();
        chosen[0]["opens"] = json!(3);
        promote(&db, 201, &mut chosen);
        assert_eq!(chosen[0]["id"], 3);
        db.execute(
            "UPDATE entries SET path='E:/项目乙/进度.xlsx' WHERE id=2",
            [],
        )?;
        promote(&db, 201, &mut older);
        assert_eq!(older, rows);
        db.execute("DELETE FROM rank_preferences", [])?;
        assert!(active(&db, 201)?.is_none());
        Ok(())
    }
}

#[cfg(test)]
mod scenarios {
    use super::*;
    fn query(
        r: &mut Reader,
        word: &str,
        filters: Filters<'_>,
        offset: usize,
        limit: usize,
        learn: bool,
        measure: bool,
    ) -> Result<Value> {
        r.ranked_with_comparison(
            word,
            filters,
            limit,
            offset,
            Ranking::Smart,
            false,
            learn,
            measure,
            |_, _| Ok(Preferences::default()),
            |_, _| Ok(Vec::new()),
        )
    }
    fn fixture() -> Result<Reader> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE entries(id INTEGER PRIMARY KEY,root TEXT,path TEXT UNIQUE,name TEXT,ext TEXT,kind TEXT,mt INTEGER,sz INTEGER,pinyin TEXT,initials TEXT,opens INTEGER,last_open INTEGER);
            CREATE TABLE rank_preferences(target INTEGER,entry INTEGER,last_open INTEGER);
            CREATE INDEX rank_age ON rank_preferences(last_open);
            CREATE INDEX entry_recent ON entries(last_open DESC, mt DESC, id DESC);")?;
        for i in 1..=144 {
            db.execute("INSERT INTO entries VALUES(?,'D:',?,'安全评价报告.docx','docx','word',?,30,'','',0,0)",
                params![i,format!("D:/资料/项目{i:03}/安全评价报告.docx"),i])?;
        }
        for i in 1..=3 {
            db.execute(
                "INSERT INTO entries VALUES(?,'D:',?,?,'xls','excel',0,30,'','',1,0)",
                params![
                    500 + i,
                    format!("D:/资料/项目001/预算{i}.xls"),
                    format!("预算{i}.xls")
                ],
            )?;
        }
        db.execute_batch("INSERT INTO entries VALUES(201,'D:','D:/资料/项目001/2024安全评价报告.doc','2024安全评价报告.doc','doc','word',1,4,'','',0,0);
            INSERT INTO entries VALUES(202,'D:','D:/资料/项目144/2024安全评价报告.doc','2024安全评价报告.doc','doc','word',2,4,'','',0,0);
            INSERT INTO entries VALUES(301,'D:','D:/资料/项目001/安全评价报告.exe','安全评价报告.exe','exe','other',1,4,'','',0,0);")?;
        Ok(Reader::new(db))
    }
    fn switch(r: &Reader, project: i64, count: i64) -> Result<()> {
        let now = Query::parse("甲")?.now;
        let db = r.connection();
        db.execute("DELETE FROM rank_preferences", [])?;
        for i in 1..=count {
            let t = now - i * 1_000_000_000;
            db.execute(
                "UPDATE entries SET path=?,last_open=? WHERE id=?",
                params![format!("D:/资料/项目{project:03}/预算{i}.xls"), t, 500 + i],
            )?;
            db.execute(
                "INSERT INTO rank_preferences VALUES(?,?,?)",
                params![500 + i, 500 + i, t],
            )?;
        }
        Ok(())
    }
    #[test]
    fn project_before_cutoff_respects_filters_pagination_and_expiry() -> Result<()> {
        let mut r = fixture()?;
        let q = "安全评价报告";
        let plain = Filters::default();
        switch(&r, 1, 1)?;
        let original = query(&mut r, q, plain, 0, 200, true, false)?;
        assert_ne!(original["items"][0]["id"], 1);
        switch(&r, 1, 2)?;
        let raised = query(&mut r, q, plain, 0, 200, true, true)?;
        assert_eq!(raised["items"][0]["id"], 1);
        assert_eq!(raised["items"][0]["choiceWithoutProject"], 32);
        assert_eq!(raised["items"][0]["projectMatch"], true);
        assert_eq!(raised["total"], original["total"]);
        let ids = |rows: &Value| {
            rows["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x["id"].as_i64().unwrap())
                .collect::<Vec<_>>()
        };
        let ordered = ids(&raised);
        let mut pages = Vec::new();
        for offset in (0..ordered.len()).step_by(9) {
            pages.extend(ids(&query(&mut r, q, plain, offset, 9, true, false)?));
        }
        assert_eq!(ordered, pages);
        pages.sort_unstable();
        let mut prior = ids(&original);
        prior.sort_unstable();
        assert_eq!(pages, prior);
        assert_eq!(
            ids(&query(&mut r, q, plain, 0, 200, false, false)?),
            ids(&original)
        );
        for (term, scope) in [
            ("2024安全评价报告", plain),
            ("安全评价报告 项目144", plain),
            (
                "安全评价报告",
                Filters {
                    ext: "doc",
                    ..plain
                },
            ),
            ("\"安全评价报告\"", plain),
            ("安全评价报告 !2024", plain),
        ] {
            let a = query(&mut r, term, scope, 0, 200, false, false)?;
            let b = query(&mut r, term, scope, 0, 200, true, false)?;
            assert!(!ids(&b).is_empty());
            assert_eq!(ids(&a), ids(&b), "{term}");
        }
        switch(&r, 34, 2)?;
        assert_eq!(
            query(&mut r, q, plain, 0, 1, true, false)?["items"][0]["id"],
            34
        );
        r.connection()
            .execute("UPDATE rank_preferences SET last_open=1", [])?;
        assert_eq!(
            ids(&query(&mut r, q, plain, 0, 200, true, false)?),
            ids(&original)
        );
        Ok(())
    }
    #[test]
    fn oversized_project_seeks_exact_stem_without_lexical_bias() -> Result<()> {
        let mut r = fixture()?;
        switch(&r, 1, 2)?;
        r.connection().execute_batch("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<10000)
          INSERT INTO entries SELECT 1000+i,'D:', 'D:/资料/项目001/A'||i||'.txt', 'A'||i||'.txt','txt','text',1,12,'','',0,0 FROM n;")?;
        let show = query(&mut r, "安全评价报告", Filters::default(), 0, 9, true, true)?;
        assert_eq!(show["items"][0]["id"], 1);
        assert_eq!(show["items"][0]["projectMatch"], true);
        let no = query(
            &mut r,
            "安全评价报告",
            Filters::default(),
            0,
            9,
            false,
            false,
        )?;
        assert_eq!(show["total"], no["total"]);
        assert_ne!(no["items"][0]["id"], 1);
        assert_eq!(show["items"][1]["id"], no["items"][0]["id"]);
        Ok(())
    }
    #[test]
    fn stale_incumbent_requires_three_consistent_opens() -> Result<()> {
        let mut r = fixture()?;
        let t = Query::parse("查询")?.now;
        let db = r.connection();
        db.execute(
            "UPDATE entries SET opens=999,last_open=? WHERE id=2",
            [t - 2 * DAY],
        )?;
        let find = |r: &mut Reader| query(r, "安全评价报告", Filters::default(), 0, 1, true, true);
        switch(&r, 1, 2)?;
        assert_eq!(find(&mut r)?["items"][0]["id"], 2);
        switch(&r, 1, 3)?;
        assert_eq!(find(&mut r)?["items"][0]["id"], 1);
        r.connection()
            .execute("UPDATE entries SET last_open=? WHERE id=2", [t])?;
        assert_eq!(find(&mut r)?["items"][0]["id"], 2);
        for broad in ["D:/资料", "D:/Downloads", "D:/Projects"] {
            assert!(common_project(broad, broad).is_none());
        }
        Ok(())
    }
    #[test]
    fn project_rotation_over_144_namesakes() -> Result<()> {
        let mut r = fixture()?;
        for i in 1..=144 {
            switch(&r, i, 2)?;
            let a = query(&mut r, "安全评价报告", Filters::default(), 0, 9, true, true)?;
            assert_eq!(a["items"][0]["id"], i);
        }
        Ok(())
    }

    fn busy_project() -> Result<Reader> {
        let r = fixture()?;
        switch(&r, 1, 2)?;
        r.connection().execute_batch("
          UPDATE entries SET path='D:/资料/项目001/预算/预算1.xls' WHERE id=501;
          UPDATE entries SET path='D:/资料/项目001/应答/预算2.xls' WHERE id=502;
          WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<10000)
          INSERT INTO entries SELECT 1000+i,'D:', 'D:/资料/项目001/A'||i||'.txt','A'||i||'.txt','txt','text',1,12,'','',0,0 FROM n;")?;
        Ok(r)
    }
    #[test]
    fn large_project_namesakes_cover_indirect_areas_and_final_editions() -> Result<()> {
        let mut r = busy_project()?;
        let term = "安全评价报告";
        let mut hits = 0;
        for &folder in WORK_AREAS {
            for tail in ["", "-终稿", "（定稿）", "-正式版"] {
                let name = format!("{term}{tail}.docx");
                r.connection().execute("UPDATE entries SET path=printf('D:/资料/项目%03d/',id)||?1||'/'||?2,name=?2 WHERE id BETWEEN 1 AND 144",params![folder,name])?;
                let plain = query(&mut r, term, Filters::default(), 0, 9, false, false)?;
                let smart = query(&mut r, term, Filters::default(), 0, 9, true, true)?;
                assert_eq!(smart["total"], plain["total"]);
                // A complete .exe stem remains above a partial document name.
                let slot = if tail.is_empty() {
                    0
                } else {
                    assert_eq!(smart["items"][0]["id"], 301);
                    1
                };
                assert_ne!(plain["items"][slot]["id"], 1);
                if smart["items"][slot]["id"] == 1 {
                    hits += 1;
                }
            }
        }
        assert_eq!(hits, WORK_AREAS.len() * 4);
        Ok(())
    }
    #[test]
    fn large_project_rejects_unrelated_versions_and_truncated_prefixes() -> Result<()> {
        let r = busy_project()?;
        let db = r.connection();
        let q = Query::parse("安全评价报告")?;
        for (i, tail) in [
            "-终稿-副本",
            "-初稿",
            "-终稿V3",
            "-2024-05-12-终稿",
            "-甲工程-正式版",
            "/终稿",
            "-模板",
            "（定稿）",
        ]
        .iter()
        .enumerate()
        {
            let name = format!("安全评价报告{tail}.docx");
            db.execute("INSERT INTO entries VALUES(?1,'D:','D:/资料/项目001/成果文件/'||?2,?2,'docx','word',1,12,'','',0,0)",params![12001+i,name])?;
        }
        let ctx = Context::prepare(db, &q)?.unwrap();
        for id in 12001..12008 {
            assert_eq!(ctx.boost(id), 0, "{id}");
        }
        assert!(ctx.boost(12008) > 0);
        db.execute_batch("
          UPDATE entries SET path='D:/资料/项目001/成果文件/安全评价报告.docx' WHERE id=1;
          WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<80)
          INSERT INTO entries SELECT 13000+i,'D:', 'D:/资料/项目001/成果文件/安全评价报告-'||i||'.txt',
           '安全评价报告-'||i||'.txt','txt','text',1,12,'','',0,0 FROM n;")?;
        let ctx = Context::prepare(db, &q)?.unwrap();
        assert!(ctx.boost(1) > 0);
        assert_eq!(ctx.boost(12008), 0);
        assert_eq!(ctx.votes.len(), 1);
        Ok(())
    }
    #[test]
    #[ignore = "manual timing of project hints only, not overall search"]
    fn time_large_project_hints() -> Result<()> {
        let r = busy_project()?;
        let mut times = Vec::with_capacity(400);
        let term = Query::parse("安全评价报告")?;
        for i in 0..420 {
            let start = std::time::Instant::now();
            let ctx = Context::prepare(r.connection(), &term)?.unwrap();
            assert!(ctx.boost(1) > 0);
            if i >= 20 {
                times.push(start.elapsed().as_nanos());
            }
        }
        times.sort_unstable();
        eprintln!(
            "project hint ns (n=400): p50={} p95={}",
            times[199], times[379]
        );
        Ok(())
    }
    #[test]
    fn short_title_precedes_cutoff_and_preserves_all_rows() -> Result<()> {
        // This test is also replayed against the previous source tree.
        let mut r = busy_project()?;
        let mut wins = 0;
        let mut n = 0;
        for dir in ["成果文件", "研究成果", "过程资料", "验收报告", "统计数据"]
        {
            for title in [
                "安全评价报告",
                "安全管理制度",
                "现场检查记录",
                "年度工作方案",
                "培训人员清单",
                "会议纪要",
            ] {
                for suffix in ["", "-终稿", "（审定稿）"] {
                    let name = format!("{title}{suffix}.docx");
                    r.connection().execute("UPDATE entries SET path=printf('D:/资料/项目%03d/',id)||?1||'/'||?2,name=?2 WHERE id BETWEEN 1 AND 144", params![dir,name])?;
                    for count in [2, 3] {
                        let word = title.chars().take(count).collect::<String>();
                        let base = query(&mut r, &word, Filters::default(), 0, 250, false, false)?;
                        let with_project =
                            query(&mut r, &word, Filters::default(), 0, 250, true, true)?;
                        let ids = |v: &Value| {
                            v["items"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .filter(|i| i["name"] == name)
                                .map(|i| i["id"].as_i64().unwrap())
                                .collect::<Vec<_>>()
                        };
                        let mut a = ids(&base);
                        let mut b = ids(&with_project);
                        assert_eq!(a.len(), 144);
                        assert_eq!(base["total"], with_project["total"]);
                        wins += usize::from(b[0] == 1);
                        n += 1;
                        a.sort_unstable();
                        b.sort_unstable();
                        assert_eq!(a, b);
                    }
                }
            }
        }
        eprintln!("SHORT54 namesake group before cutoff: top1={wins}/{n}");
        assert_eq!(wins, n);
        Ok(())
    }

    #[test]
    fn ambiguous_short_prefix_does_not_use_a_partial_subset() -> Result<()> {
        let r = busy_project()?;
        let db = r.connection();
        let q = Query::parse("安全")?;
        for (idx, s) in [
            "-模板",
            "-副本",
            "-初稿",
            "-2024-02-14",
            "3号项目报告",
            "/预算表",
        ]
        .iter()
        .enumerate()
        {
            let filename = format!("安全评价报告{s}.docx");
            db.execute("INSERT INTO entries VALUES(?1,'D:','D:/资料/项目001/成果文件/'||?2,?2,'docx','word',1,12,'','',0,0)",params![12001+idx,filename])?;
        }
        let ctx = Context::prepare(db, &q)?.unwrap();
        assert!(ctx.boost(1) > 0);
        for id in 12001..12007 {
            assert_eq!(ctx.boost(id), 0);
        }
        db.execute_batch("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<100)
            INSERT INTO entries SELECT 13000+i,'D:','D:/资料/项目001/安全'||i||'.txt','安全'||i||'.txt','txt','text',1,12,'','',0,0 FROM n;")?;
        assert_eq!(Context::prepare(db, &q)?.unwrap().boost(1), 0);
        Ok(())
    }

    #[test]
    fn reliable_repeated_query_gets_only_a_bounded_extra_vote() -> Result<()> {
        let r = fixture()?;
        switch(&r, 1, 3)?;
        let mut q = Query::parse("安全评价报告")?;
        let db = r.connection();
        let raw = Context::prepare(db, &q)?.unwrap().boost(1);
        q.preferences.insert(1, 2.6);
        q.preferences.insert(44, 3.3);
        let refreshed = Context::prepare(db, &q)?.unwrap();
        assert_eq!(refreshed.boost(1), raw + 24);
        assert_eq!(refreshed.boost(44), 0);
        for (mine, other) in [(1., 1.1), (2., 22.)] {
            q.preferences.insert(1, mine);
            q.preferences.insert(44, other);
            assert_eq!(Context::prepare(db, &q)?.unwrap().boost(1), raw);
        }
        Ok(())
    }

    #[test]
    fn rapid_pairs_and_same_tick_opens_abstain() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE entries(id INTEGER PRIMARY KEY,path TEXT,ext TEXT,last_open INTEGER);
            CREATE TABLE rank_preferences(target INTEGER,entry INTEGER,last_open INTEGER);",
        )?;
        for i in 0..8 {
            let id = i + 1;
            let stamp = DAY - i * (DAY / 1440);
            db.execute(
                "INSERT INTO entries VALUES(?1,?2,'xls',?3)",
                params![
                    id,
                    format!("E:/资料/客户项目{}/01. 研究成果/{id}.xls", i / 2),
                    stamp
                ],
            )?;
            db.execute(
                "INSERT INTO rank_preferences VALUES(?1,?1,?2)",
                params![id, stamp],
            )?;
        }
        assert!(active(&db, DAY)?.is_none());
        db.execute(
            "UPDATE entries SET path='E:/资料/客户项目0/03、过程资料/3.xls' WHERE id=3",
            [],
        )?;
        assert!(active(&db, DAY)?.unwrap().strong);
        db.execute_batch("UPDATE entries SET last_open=(SELECT last_open FROM entries WHERE id=1) WHERE id=2;
            UPDATE rank_preferences SET last_open=(SELECT last_open FROM entries WHERE id=1) WHERE target=2;")?;
        assert!(active(&db, DAY)?.is_none());
        assert!(common_project("E:/客户项目0/01. 研究成果", "E:/客户项目0/03、过程资料").is_some());
        assert!(common_project("E:/客户项目0/01. 归档", "E:/客户项目0/01. 归档").is_none());
        Ok(())
    }

    #[test]
    fn bounded_numbered_work_areas_seek_real_siblings_only() -> Result<()> {
        let r = busy_project()?;
        let db = r.connection();
        db.execute_batch("UPDATE entries SET path='D:/资料/项目001/03. 研究成果/安全评价报告.docx' WHERE id=1;
            UPDATE entries SET path='D:/资料/项目001/07、统计数据/安全评价报告.docx' WHERE id=2;
            UPDATE entries SET path='D:/资料/项目001/08. 备份/安全评价报告.docx' WHERE id=3;
            UPDATE entries SET path='D:/资料/项目001/2016. 研究成果/安全评价报告.docx' WHERE id=4;
            UPDATE entries SET path='D:/资料/项目001/09. 过程资料/未归类/安全评价报告.docx' WHERE id=5;
            UPDATE entries SET path='D:/资料/项目001/0.doc' WHERE id=6;")?;
        let q = Query::parse("安全")?;
        let votes = Context::prepare(db, &q)?.unwrap();
        assert!(votes.boost(1) > 0 && votes.boost(2) > 0);
        assert_eq!(votes.votes.len(), 2);
        db.execute_batch("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<90)
            INSERT INTO entries SELECT 13000+i,'D:','D:/资料/项目001/9'||i||'.txt','9'||i||'.txt','txt','text',1,12,'','',0,0 FROM n;")?;
        assert!(Context::prepare(db, &q)?.unwrap().votes.is_empty());
        Ok(())
    }

    #[test]
    fn small_folder_does_not_boost_templates_and_backup_copies() -> Result<()> {
        let r = fixture()?;
        switch(&r, 1, 2)?;
        let db = r.connection();
        for (idx, s) in ["-模板", "-副本", "-终稿-复制件(1)", "-空白模板", "-审定稿"]
            .iter()
            .enumerate()
        {
            let name = format!("安全评价报告{s}.docx");
            db.execute("INSERT INTO entries VALUES(?1,'D:','D:/资料/项目001/'||?2,?2,'docx','word',1,12,'','',0,0)",params![12001+idx,name])?;
        }
        let ctx = Context::prepare(db, &Query::parse("安全")?)?.unwrap();
        for id in 12001..12005 {
            assert_eq!(ctx.boost(id), 0);
        }
        assert!(ctx.boost(12005) > 0);
        Ok(())
    }
}
