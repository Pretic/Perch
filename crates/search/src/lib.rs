//! File palette. No document body, model or filesystem is touched by this query.
//! Pinyin is derived exactly once per name change. A bounded heap keeps matching
//! millions of names independent of the number of JSON rows actually shown.
mod blocks;
mod editions;
mod project;
pub use editions::{final_sibling, rerank_versions};
mod intent;
use intent::Program;
pub use intent::Preferences;
use anyhow::{ensure, Result};
pub use blocks::{compact, compact_names, maintain, schema, spells};
use pinyin::ToPinyin;
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::{json, Value};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

/// A separate extension field is a literal constraint, never part of the
/// user's search expression. Entries and docs store the final suffix in
/// lowercase. Leave an empty selector unfiltered for old clients.
pub fn extension_filter(v: &Value) -> Result<&str> {
    let Some(value) = v.get("ext") else {
        return Ok("");
    };
    let ext = value
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("扩展名格式无效"))?;
    ensure!(
        ext.len() <= 20
            && ext.bytes().all(|b| b.is_ascii_lowercase()
                || b.is_ascii_digit()
                || matches!(b, b'+' | b'-' | b'_')),
        "扩展名须为 1 至 20 个小写英文字母、数字、+、- 或 _，不含点号"
    );
    Ok(ext)
}

#[derive(Clone, Copy, Default)]
pub struct Filters<'a> {
    pub root: &'a str,
    pub kind: &'a str,
    pub ext: &'a str,
}
impl<'a> Filters<'a> {
    pub fn parse(v: &'a Value) -> Result<Self> {
        Ok(Self {
            root: v["root"].as_str().unwrap_or(""),
            kind: v["kind"].as_str().unwrap_or(""),
            ext: extension_filter(v)?,
        })
    }
    pub fn empty(self) -> bool {
        self.root.is_empty() && self.kind.is_empty() && self.ext.is_empty()
    }
}

const DAY: i64 = 86_400_000_000_000;
fn stem(s: &str) -> &str {
    match s.rsplit_once('.') {
        Some((base, ext))
            if !base.is_empty()
                && ext.len() <= 10
                && ext.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            base
        }
        _ => s,
    }
}
/// Preserve Latin acronyms and version numbers interleaved with Chinese words.
/// No redundant romanization is stored for non-Chinese basenames.
pub fn reading(name: &str) -> (String, String) {
    let name = stem(name);
    if name.is_ascii() {
        return (String::new(), String::new());
    }
    let mut full = String::with_capacity(name.len());
    let mut initials = String::with_capacity(name.len() / 2);
    let mut prev = '\0';
    let mut it = name.chars().peekable();
    let mut found = false;
    while let Some(c) = it.next() {
        let next = it.peek().copied().unwrap_or('\0');
        if let Some(py) = c.to_pinyin() {
            found = true;
            // Common place names and office vocabulary with ambiguous readings.
            let syllable = match (prev, c, next) {
                (
                    _,
                    '重',
                    '庆' | '新' | '复' | '组' | '建' | '叠' | '构' | '启' | '审' | '做' | '置',
                ) => "chong",
                (_, '重', _) => "zhong",
                (_, '行', '业' | '家' | '情' | '号' | '规' | '距')
                | ('银' | '同' | '排' | '航', '行', _) => "hang",
                (_, '行', _) => "xing",
                (
                    _,
                    '长',
                    '沙' | '春' | '安' | '江' | '期' | '度' | '效' | '城' | '线' | '图' | '文'
                    | '表' | '治' | '兴',
                ) => "chang",
                (
                    '成' | '增' | '部' | '局' | '处' | '组' | '校' | '所' | '队' | '院' | '科',
                    '长',
                    _,
                ) => "zhang",
                (_, '长', _) => "chang",
                ('供', '给', _) => "ji",
                (_, '调', '研' | '查' | '度' | '用' | '动' | '配') => "diao",
                (_, '调', '整' | '试' | '节') => "tiao",
                (_, '会', '计') => "kuai",
                (_, '厦', '门') => "xia",
                (_, '区', _) => "qu",
                _ => py.plain(),
            };
            let mut chars = syllable.chars().map(|x| if x == 'ü' { 'v' } else { x });
            if let Some(first) = chars.next() {
                full.push(first);
                initials.push(first);
                full.extend(chars);
            }
        } else if c.is_ascii_alphanumeric() {
            full.push(c.to_ascii_lowercase());
            initials.push(c.to_ascii_lowercase());
        }
        prev = c;
    }
    if found {
        (full, initials)
    } else {
        (String::new(), String::new())
    }
}

#[derive(Debug)]
enum Part {
    Word {
        value: String,
        exact: bool,
        roman: bool,
    },
    Path(String),
    Extensions(Vec<String>),
    FileSize(std::cmp::Ordering, bool, i64),
    Modified(i64),
}
pub type LaunchHit = (i64, Value, i64, i64);
type Cancel = std::sync::Arc<dyn Fn() -> bool + Send + Sync>;

struct Query {
    cancel: Option<Cancel>,
    latest: i64,
    preferences: Preferences,
    project: Option<project::Context>,
    compare_choices: bool,
    program_intent: bool,
    relaunch: bool,
    long_prefix: bool,
    ranking: Ranking,
    apps: Vec<LaunchHit>,
    duplicate_files: HashSet<i64>,
    parts: Vec<(bool, Part)>,
    positives: i64,
    now: i64,
    need_name: bool,
    need_path: bool,
    fold_name: bool,
    fold_path: bool,
    need_pinyin: bool,
}

fn size(s: &str) -> Option<Part> {
    let (cmp, rest) = if let Some(r) = s.strip_prefix('>') {
        (std::cmp::Ordering::Greater, r)
    } else if let Some(r) = s.strip_prefix('<') {
        (std::cmp::Ordering::Less, r)
    } else {
        (std::cmp::Ordering::Equal, s)
    };
    let inclusive = rest.starts_with('=');
    let rest = rest.strip_prefix('=').unwrap_or(rest);
    let split = rest
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(rest.len());
    let multiple = match &rest[split..] {
        "b" | "" => 1.0,
        "k" | "kb" | "kib" => 1024.0,
        "m" | "mb" | "mib" => 1048576.0,
        "g" | "gb" | "gib" => 1073741824.0,
        _ => return None,
    };
    let n = rest[..split].parse::<f64>().ok()? * multiple;
    if !n.is_finite() || n > i64::MAX as f64 {
        return None;
    }
    Some(Part::FileSize(cmp, inclusive, n.round() as i64))
}

// Characters for which case folding and separator canonicalization are no-ops.
// Conservative, since SQLite instr() is a binary substring comparison.
fn literal_char(c: char) -> bool {
    c.is_ascii_digit() || matches!(c as u32,0x3400..=0x9fff|0x20000..=0x323af)
}
fn literal_case(s: &str) -> bool {
    s.chars().all(literal_char)
}

impl Query {
    fn check(&self) -> Result<()> {
        ensure!(!self.cancel.as_ref().is_some_and(|stop| stop()), "已被新查询替代");
        Ok(())
    }
    fn parse(q: &str) -> Result<Self> {
        ensure!(q.len() <= 8192, "请缩短文件搜索条件。");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as i64;
        let mut words = Vec::new();
        let (mut token, mut quoted, mut literal) = (String::new(), false, false);
        // A leading ! is a valid filename character. Preserve its quote
        // context so "!urgent draft" and !"urgent draft" remain distinct.
        let mut exclude = false;
        for ch in q.chars() {
            if matches!(ch, '"' | '“' | '”') {
                quoted = !quoted;
                literal = true;
            } else if ch.is_whitespace() && !quoted {
                if !token.is_empty() {
                    words.push((std::mem::take(&mut token), literal, exclude));
                }
                literal = false;
            } else {
                if token.is_empty() {
                    exclude = ch == '!' && !quoted;
                }
                token.push(ch);
            }
        }
        if !token.is_empty() {
            words.push((token, literal, exclude));
        }
        ensure!(words.len() <= 80, "搜索词较多，请分次搜索。");
        let mut parts = Vec::new();
        let mut positives = 0;
        let (mut need_name, mut fold_name, mut fold_path) = (false, false, false);
        let (mut need_path, mut need_pinyin) = (false, false);
        for (token, literal, negative) in words {
            let normalized = token.to_lowercase().replace('／', "/").replace('\\', "/");
            let text = if negative {
                &normalized[1..]
            } else {
                &normalized[..]
            };
            if text.is_empty() {
                continue;
            }
            let mut p = None;
            if let Some(ext) = text
                .strip_prefix("ext:")
                .or_else(|| text.strip_prefix("*."))
            {
                let es: Vec<String> = ext
                    .split([',', '，', ';', '；'])
                    .map(|e| e.trim_start_matches('.'))
                    .filter(|e| !e.is_empty() && *e != "*")
                    .map(str::to_owned)
                    .collect();
                if !es.is_empty() {
                    p = Some(Part::Extensions(es))
                } else {
                    continue;
                }
            } else if let Some(s) = text.strip_prefix("size:") {
                p = size(s)
            } else if let Some(s) = text.strip_prefix("dm:") {
                if let Ok(n) = s.strip_suffix('d').unwrap_or(s).parse::<i64>() {
                    if n > 0 {
                        p = Some(Part::Modified(now.saturating_sub(n.saturating_mul(DAY))))
                    }
                }
            } else if text.contains('/') || text.starts_with("path:") {
                need_path = true;
                let value = text.strip_prefix("path:").unwrap_or(text);
                if value.is_empty() {
                    continue;
                }
                fold_path |= value.contains('/') || !literal_case(value);
                p = Some(Part::Path(value.to_owned()));
            }
            let part = p.unwrap_or_else(|| {
                if !negative {
                    positives += 1;
                }
                let roman = !literal
                    && text.is_ascii()
                    && text.bytes().all(|b| b.is_ascii_alphanumeric())
                    && text.bytes().any(|b| b.is_ascii_alphabetic());
                need_name = true;
                fold_name |= !literal_case(text);
                need_pinyin |= roman;
                Part::Word {
                    value: text.to_owned(),
                    exact: literal,
                    roman,
                }
            });
            parts.push((negative, part));
        }
        // A second word can qualify a filename with a project directory.
        need_path |= positives > 1;
        let plain = match parts.as_slice() {
            [(false, Part::Word { value, exact: false, .. })] if !value.contains('.') => {
                value.chars().take(3).count()
            }
            _ => 0,
        };
        Ok(Self {
            cancel: None,
            latest: 0,
            preferences: Preferences::default(),
            project: None,
            compare_choices: false,
            program_intent: plain >= 2,
            relaunch: false,
            long_prefix: plain >= 3,
            ranking: Ranking::Smart,
            apps: Vec::new(),
            duplicate_files: HashSet::new(),
            parts,
            positives,
            now,
            need_name,
            need_path,
            fold_name,
            fold_path: fold_path || positives > 1 && fold_name,
            need_pinyin,
        })
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Why {
    Path,
    Initials,
    Pinyin,
    Name,
    Recent,
    Modified,
    Application,
}
impl Why {
    fn label(self, folder: bool) -> &'static str {
        match self {
            Why::Path => "路径",
            Why::Initials => "首字母",
            Why::Pinyin => "拼音",
            Why::Name if folder => "文件夹",
            Why::Name => "文件名",
            Why::Recent => "最近打开",
            Why::Modified => "最近修改",
            Why::Application => "应用",
        }
    }
}

fn lower<'a>(s: &'a str, tmp: &'a mut String, sep: bool) -> &'a str {
    if !s
        .bytes()
        .any(|c| c.is_ascii_uppercase() || (sep && c == b'\\'))
        && !s.chars().any(|c| {
            !c.is_ascii()
                && !matches!(c as u32, 0x3400..=0x9fff | 0x20000..=0x323af)
                && c.is_uppercase()
        })
    {
        return s;
    }
    tmp.clear();
    for c in s.chars() {
        if sep && c == '\\' {
            tmp.push('/')
        } else if c.is_ascii() {
            tmp.push(c.to_ascii_lowercase())
        } else {
            tmp.extend(c.to_lowercase())
        }
    }
    tmp
}
fn text<'a>(r: &'a Row<'_>, i: usize) -> Result<&'a str> {
    Ok(r.get_ref(i)?.as_str_or_null()?.unwrap_or_default())
}
// The last field only saves the bounded bonus for a paired replay. The
// preceding ID uniquely orders a candidate; it cannot change the order.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Personal {
    term: i16,
    relaunch: i16,
}
type Rank = ([i64; 7], i64, Why, Personal);
#[derive(Default)]
struct Work {
    romanization: (String, String),
    filename: String,
    path: String,
}
#[inline]
fn classify(
    name: &str,
    py: &str,
    ab: &str,
    s: &str,
    roman: bool,
    finder: Option<&memchr::memmem::Finder<'_>>,
) -> (i64, Why) {
    let contains = |hay: &str| match finder {
        Some(f) => f.find(hay.as_bytes()).is_some(),
        None => hay.contains(s),
    };
    if name == s {
        (1250, Why::Name)
    } else if name.starts_with(s) {
        (if stem(name) == s { 1180 } else { 970 }, Why::Name)
    } else if contains(name) {
        (850, Why::Name)
    } else if roman && py == s {
        (925, Why::Pinyin)
    } else if roman && ab == s {
        (915, Why::Initials)
    } else if roman && ab.starts_with(s) {
        (800, Why::Initials)
    } else if roman && py.starts_with(s) {
        (790, Why::Pinyin)
    } else if roman && s.len() > 1 && contains(ab) {
        (725, Why::Initials)
    } else if roman && s.len() > 1 && contains(py) {
        (710, Why::Pinyin)
    } else {
        (0, Why::Path)
    }
}
/// Rank before paging so a frequent match on a later page can become the
/// first item. An exact name or launcher alias has its own evidence tier.
/// A recent successful launch may compete in that tier for bare short
/// prefixes in Smart mode. Ranking never changes query matching.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Ranking {
    #[default]
    Smart,
    Recent,
    Frequent,
    Rare,
    Docs,
    Apps,
}
impl Ranking {
    pub fn key(self) -> &'static str {
        match self {
            Self::Smart => "smart",
            Self::Recent => "recent",
            Self::Frequent => "frequent",
            Self::Rare => "rare",
            Self::Docs => "docs",
            Self::Apps => "apps",
        }
    }
    pub fn parse(key: &str) -> Option<Self> {
        Some(match key {
            "smart" => Self::Smart,
            "recent" => Self::Recent,
            "frequent" => Self::Frequent,
            "rare" => Self::Rare,
            "docs" => Self::Docs,
            "apps" => Self::Apps,
            _ => return None,
        })
    }
}
fn document(kind: &str) -> bool {
    matches!(kind, "word" | "excel" | "ppt" | "pdf" | "ofd" | "text")
}

#[derive(Debug, Copy, Clone)]
struct Usage {
    opens: i64,
    last: i64,
    mt: i64,
    doc: bool,
    program: Program,
}

impl Query {
    fn needs_program_layout(&self) -> bool {
        self.program_intent || self.relaunch
    }
    fn merge_launchers(&mut self, db: &Connection) -> Result<()> {
        if !self.apps.is_empty() {
            // The desktop may be both an indexed folder and an app source.
            // Deduplicate by absolute path inside this snapshot using the
            // existing unique index, without loading every catalog path.
            let mut same =
                db.prepare_cached("SELECT id,last_open,opens FROM entries WHERE path=?")?;
            for (_, item, last, opens) in &mut self.apps {
                let Some(path) = item["path"].as_str() else {
                    continue;
                };
                if !std::path::Path::new(path).is_absolute() {
                    continue;
                }
                if let Some((id, when, count)) = same
                    .query_row([path], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, i64>(2)?,
                        ))
                    })
                    .optional()?
                {
                    self.duplicate_files.insert(id);
                    // An earlier file launch can become a catalog match after
                    // discovery. Preserve the learned choice across that merge.
                    if let (Some(&mass), Some(key)) =
                        (self.preferences.get(&id), item["id"].as_i64())
                    {
                        let selected = self.preferences.entry(key).or_default();
                        *selected = (*selected + mass).min(32.0);
                    }
                    *last = (*last).max(when);
                    *opens = opens.saturating_add(count);
                }
            }
        }
        Ok(())
    }
    #[inline]
    fn rank(&self, strength: i64, why: Why, id: i64, usage: Usage) -> Rank {
        let Usage { opens, last, mt, doc, program } = usage;
        let app = why == Why::Application;
        let empty = self.parts.is_empty();
        let exact = !empty && strength >= 1100;
        let mut quality = i64::from(exact);
        let seen = last > 0;
        let mut learned = Personal::default();
        let mut fresh = intent::usage(self.now, self.latest, last, opens);
        if self.ranking == Ranking::Smart && !empty {
            // Negative heap keys are transient indices, never persisted IDs.
            let entry = app.then(|| &self.apps[(-1 - id) as usize].1);
            if !self.preferences.is_empty() && strength >= 710 {
                let key = entry.and_then(|v| v["id"].as_i64()).unwrap_or(id);
                if let Some(&mass) = self.preferences.get(&key) {
                    learned.term = intent::preference(mass) as i16;
                    fresh += i64::from(learned.term);
                }
            }
            if doc && why == Why::Name {
                if let Some(context) = &self.project {
                    fresh += i64::from(context.boost(id));
                }
            }
            let mut layout = 0;
            if self.program_intent && strength >= 970 {
                if let Some(item) = entry {
                    if item["kind"] == "app" && item.get("launchId").is_some() {
                        layout = if item["path"].as_str().is_some_and(Program::auxiliary_path) {
                            -190
                        } else if exact {
                            152
                        } else if self.long_prefix {
                            24
                        } else {
                            0
                        };
                    }
                } else if why == Why::Name {
                    layout = program.bonus(exact, self.long_prefix, seen);
                }
                fresh += layout;
            }
            // Compete with short exact basenames *before* heap eviction. Only
            // literal prefixes with real use qualify, never pinyin, substrings,
            // aliases for settings/tools or an unlaunched copy of a used exe.
            if self.relaunch && !exact && seen && layout >= 0
                && intent::recent_launch(self.now, last, opens)
            {
                let eligible = match entry {
                    Some(item) => strength == 990 && item["kind"] == "app"
                        && item.get("launchId").is_some()
                        && (self.program_intent || !item["path"].as_str().is_some_and(Program::auxiliary_path)),
                    None => why == Why::Name && strength == 970
                        && matches!(program, Program::InstalledLayout | Program::Unconfirmed),
                };
                if eligible {
                    // Put both registered and portable apps on the same base.
                    // A used exact folder (1250), a full command/alias, and a
                    // deliberate same-term selection retain their own evidence.
                    quality = 1;
                    // Slightly below a literal folder name. The ordinary usage
                    // score bridges this 20-point gap for timely launches.
                    learned.relaunch = (1250 - 20 - strength - layout) as i16;
                    fresh += i64::from(learned.relaunch);
                }
            }
        }
        let preference = match self.ranking {
            Ranking::Docs => i64::from(doc),
            Ranking::Apps => i64::from(app),
            _ => 0,
        };
        // Empty input interleaves recent local material and a few starter
        // utilities only after known usage. An ordinal (not mtime or a
        // launcher score) is used across the two independent candidate sets.
        let normal = if empty && seen {
            fresh
        } else {
            strength + fresh
        };
        let (major, minor) = match self.ranking {
            Ranking::Smart if empty && seen => (last, normal),
            Ranking::Recent => (last, normal),
            Ranking::Frequent => (opens, normal),
            Ranking::Rare => (-opens, normal),
            _ => (normal, last),
        };
        let history = if empty && self.ranking != Ranking::Rare {
            seen as i64
        } else {
            0
        };
        (
            [quality, preference, history, major, minor, last, mt],
            id,
            why,
            learned,
        )
    }
}
fn score(
    r: &Row<'_>,
    q: &Query,
    tmp: &mut Work,
    candidates: &mut Option<Subset>,
    finder: Option<&memchr::memmem::Finder<'_>>,
) -> Result<Option<Rank>> {
    let name = if q.fold_name {
        lower(text(r, 1)?, &mut tmp.filename, false)
    } else if q.need_name {
        text(r, 1)?
    } else {
        ""
    };
    let path = if q.fold_path {
        lower(text(r, 2)?, &mut tmp.path, true)
    } else if q.need_path {
        text(r, 2)?
    } else {
        ""
    };
    let (py, ab) = if q.need_pinyin {
        spells(text(r, 1)?, text(r, 3)?, text(r, 4)?, &mut tmp.romanization)
    } else {
        ("", "")
    };
    let mut why = Why::Name;
    let mut strength = 0i64;
    let mut in_name = 0i64;
    let mut explicit = false;
    for (negative, p) in &q.parts {
        let matches = match p {
            Part::Extensions(es) => {
                let e = text(r, 5)?;
                text(r, 8)? != "folder" && es.iter().any(|x| e.eq_ignore_ascii_case(x))
            }
            Part::FileSize(cmp, inc, n) => {
                let ord = r.get::<_, i64>(6)?.cmp(n);
                (ord == *cmp || *inc && ord.is_eq()) && text(r, 8)? != "folder"
            }
            Part::Modified(n) => r.get::<_, i64>(7)? >= *n,
            Part::Path(s) => {
                if !negative {
                    explicit = true
                }
                path.contains(s)
            }
            Part::Word {
                value,
                exact,
                roman,
            } => {
                let s = value.as_str();
                let (points, how) = classify(name, py, ab, s, *roman, finder);
                let points = if points > 0 {
                    points
                } else if q.positives > 1 && !*exact && !*negative && path.contains(s) {
                    430
                } else {
                    0
                };
                if !negative {
                    strength += points;
                    why = why.min(how);
                    if how != Why::Path {
                        in_name += 1
                    }
                }
                points > 0
            }
        };
        if matches == *negative {
            return Ok(None);
        }
    }
    if q.positives > 0 && in_name == 0 {
        return Ok(None);
    }
    let mt = r.get::<_, i64>(7)?;
    let last = r.get::<_, Option<i64>>(10)?.unwrap_or_default();
    let id = r.get::<_, i64>(0)?;
    if q.parts.is_empty() {
        why = if last > 0 { Why::Recent } else { Why::Modified };
    }
    let opens = r.get::<_, Option<i64>>(9)?.unwrap_or_default().max(0);
    if explicit && q.positives == 0 {
        why = Why::Path
    }
    let usage = Usage {
        last,
        mt,
        opens,
        doc: document(text(r, 8)?),
        program: if Program::executable(name) {
            let dir = text(r, 2)?.rsplit_once(['/', '\\']).map_or("", |(d, _)| d);
            Program::from_parent(name, dir, text(r, 8)? != "folder")
        } else {
            Program::None
        },
    };
    // Record the complete matching file set before merging launchers, ranking,
    // or pagination. A partial set is never allowed to answer a future query.
    if let Some(window) = candidates {
        let folded = if q.fold_name {
            name
        } else {
            lower(name, &mut tmp.path, false)
        };
        if !window.append(id, &usage, folded, py, ab) {
            *candidates = None;
        }
    }
    Ok(Some(q.rank(strength / q.positives.max(1), why, id, usage)))
}

fn latest(db: &Connection, query: &Query) -> Result<i64> {
    // Existing entry_recent index can answer this in a single step.
    let file = db.query_row("SELECT coalesce(max(last_open),0) FROM entries", [], |r| {
        r.get::<_, i64>(0)
    })?;
    Ok(file.max(
        query
            .apps
            .iter()
            .map(|(_, _, last, _)| *last)
            .max()
            .unwrap_or_default(),
    ))
}

#[allow(dead_code)]
pub fn find(
    db: &Connection,
    q: &str,
    root: &str,
    kind: &str,
    limit: usize,
    offset: usize,
) -> Result<Value> {
    let mut query = Query::parse(q)?;
    query.program_intent &= root.is_empty() && kind.is_empty();
    query.latest = latest(db, &query)?;
    find_parsed(
        db,
        &query,
        Filters {
            root,
            kind,
            ext: "",
        },
        limit,
        offset,
        &mut None,
    )
}
fn find_parsed(
    db: &Connection,
    query: &Query,
    filters: Filters<'_>,
    limit: usize,
    offset: usize,
    candidates: &mut Option<Subset>,
) -> Result<Value> {
    query.check()?;
    let Filters {
        root,
        kind,
        ext: suffix,
    } = filters;
    // Preserve fixed SQL column positions but avoid decoding/copying unused
    // values, especially long paths and romanization for ordinary CJK input.
    let ext = query
        .parts
        .iter()
        .any(|(_, p)| matches!(p, Part::Extensions(_)));
    let size = query
        .parts
        .iter()
        .any(|(_, p)| matches!(p, Part::FileSize(..)));
    let field = |needed: bool, s| if needed { s } else { "NULL" };
    let mut sql = format!(
        "SELECT id,{},{},{},{},{},{},mt,{},opens,last_open FROM entries WHERE 1",
        field(query.need_name, "name"),
        if query.need_path {
            "path"
        } else if query.needs_program_layout() || candidates.is_some() {
            "CASE WHEN ext='exe' THEN path END"
        } else {
            "NULL"
        },
        field(query.need_pinyin, "pinyin"),
        field(query.need_pinyin, "initials"),
        field(ext, "ext"),
        field(size, "sz"),
        field(
            ext || size || candidates.is_some() || query.needs_program_layout() || query.ranking == Ranking::Docs,
            "kind"
        )
    );
    let mut args: Vec<&str> = Vec::new();
    if !root.is_empty() {
        sql.push_str(" AND root=?");
        args.push(root)
    }
    if kind == "fixed" {
        sql.push_str(" AND kind IN ('pdf','ofd')");
    } else if !kind.is_empty() {
        sql.push_str(" AND kind=?");
        args.push(kind)
    }
    if !suffix.is_empty() {
        sql.push_str(" AND ext=? AND kind!='folder'");
        args.push(suffix);
    }
    // Narrow Chinese and numeric queries before fetching any row data into
    // Rust. In multi-word searches a token can occur in a parent directory.
    for (neg, part) in &query.parts {
        if let Part::Word {
            value,
            exact,
            roman,
        } = part
        {
            if *neg || *roman {
                continue;
            }
            // Mixed identifiers such as GD-2026-014 and bilingual titles
            // retain a case-invariant run. Narrow by it, then score the
            // original term. Never require literal digits for pinyin hits.
            let anchor = value
                .split(|c| !literal_char(c))
                .max_by_key(|s| s.len())
                .unwrap_or_default();
            if anchor.len() < 3 && anchor.len() != value.len() {
                continue;
            }
            sql.push_str(if query.positives > 1 && !exact {
                " AND instr(path,?)>0"
            } else {
                " AND instr(name,?)>0"
            });
            args.push(anchor);
        }
    }
    // A cheap ASCII filter saves transferring nonmatches across SQLite's
    // boundary. Skip i/k: U+0130 and the Kelvin sign can lower to ASCII
    // letters in the Rust matcher but not in default SQLite lower().
    let word = query.singleton();
    if let Some((s, true)) = word {
        if s.len() >= 2 && !s.contains(['i', 'k']) {
            sql.push_str(
                " AND (pinyin='~' OR instr(initials,?)>0 OR instr(pinyin,?)>0 OR instr(lower(name),?)>0)",
            );
            args.extend([s, s, s]);
        }
    }
    // Keep ranking and JSON materialization in one snapshot during scans.
    let _snapshot = db
        .is_autocommit()
        .then(|| db.unchecked_transaction())
        .transpose()?;
    if matches!(kind, "app" | "setting") {
        return Ranked::new(limit, offset).finish(db, limit, offset, query);
    }
    if query.parts.is_empty() && filters.empty() {
        // The overwhelming majority of files have never been opened. Read
        // only the small used subset plus a page of unseen items via the
        // existing entry_recent index. No extra full catalog index is needed.
        let mut ranked = Ranked::new(limit, offset);
        let total = db
            .query_row("SELECT count(*) FROM entries", [], |r| r.get::<_, usize>(0))?
            .saturating_sub(query.duplicate_files.len());
        ranked.add_used(db, query, 0)?;
        let mut remaining = ranked.max.min(total.saturating_sub(ranked.total));
        let partitions: &[&str] = if query.ranking == Ranking::Docs {
            &[
                " AND kind IN ('word','excel','ppt','pdf','ofd','text')",
                " AND kind NOT IN ('word','excel','ppt','pdf','ofd','text')",
            ]
        } else {
            &[""]
        };
        let mut unseen = 0i64;
        for suffix in partitions {
            if remaining == 0 {
                break;
            }
            let mut st=db.prepare_cached(&format!("SELECT id,kind,mt FROM entries WHERE last_open=0{suffix} ORDER BY mt DESC,id DESC LIMIT ?"))?;
            let mut rows = st.query([remaining.saturating_add(query.duplicate_files.len())])?;
            while let Some(r) = rows.next()? {
                if remaining == 0 {
                    break;
                }
                if query.duplicate_files.contains(&r.get::<_, i64>(0)?) {
                    continue;
                }
                let usage = Usage {
                    opens: 0,
                    last: 0,
                    mt: r.get(2)?,
                    doc: document(text(r, 1)?),
                    program: Program::None,
                };
                ranked.push(query.rank(-(unseen + unseen / 2), Why::Modified, r.get(0)?, usage));
                remaining -= 1;
                unseen += 1;
            }
        }
        ranked.total = total;
        return ranked.finish(db, limit, offset, query);
    }
    let mut st = db.prepare_cached(&sql)?;
    let mut rows = st.query(rusqlite::params_from_iter(args))?;
    let mut ranked = Ranked::page_for(query, limit, offset);
    let mut work = Work::default();
    let finder = word.map(|(s, _)| memchr::memmem::Finder::new(s.as_bytes()));
    while let Some(r) = rows.next()? {
        if let Some(k) = score(r, query, &mut work, candidates, finder.as_ref())? {
            if !query.duplicate_files.contains(&k.1) {
                ranked.push(k);
            }
        }
    }
    ranked.finish(db, limit, offset, query)
}
struct Ranked {
    heap: BinaryHeap<Reverse<Rank>>,
    max: usize,
    total: usize,
}
impl Ranked {
    fn page_for(query: &Query, limit: usize, offset: usize) -> Self {
        Self::new(limit.saturating_add(offset).max(editions::head(query, offset)), 0)
    }
    fn new(limit: usize, offset: usize) -> Self {
        let max = limit.saturating_add(offset);
        Self {
            heap: BinaryHeap::with_capacity(max.min(2048)),
            max,
            total: 0,
        }
    }
    #[inline]
    fn push(&mut self, k: Rank) {
        self.total += 1;
        if self.heap.len() < self.max {
            self.heap.push(Reverse(k))
        } else if let Some(mut bottom) = self.heap.peek_mut() {
            if k > bottom.0 {
                *bottom = Reverse(k)
            }
        }
    }
    fn add_used(&mut self, db: &Connection, query: &Query, after: i64) -> Result<()> {
        let mut hist =
            db.prepare_cached("SELECT id,kind,mt,last_open,opens FROM entries WHERE last_open>?")?;
        let mut used = hist.query([after])?;
        while let Some(r) = used.next()? {
            if query.duplicate_files.contains(&r.get::<_, i64>(0)?) {
                continue;
            }
            let usage = Usage {
                opens: r.get(4)?,
                last: r.get(3)?,
                mt: r.get(2)?,
                doc: document(text(r, 1)?),
                program: Program::None,
            };
            if after > 0 && (usage.opens <= 0 || usage.last > query.now) {
                continue;
            }
            self.push(query.rank(0, Why::Recent, r.get(0)?, usage));
        }
        Ok(())
    }
    fn finish(
        mut self,
        db: &Connection,
        limit: usize,
        offset: usize,
        query: &Query,
    ) -> Result<Value> {
        let mut unused = 0;
        for (n, (strength, _, last, opens)) in query.apps.iter().enumerate() {
            let id = -1 - (n as i64);
            let usage = Usage {
                opens: *opens,
                last: *last,
                mt: 0,
                doc: false,
                program: Program::None,
            };
            let score = if query.parts.is_empty() && *last == 0 {
                let s = -2 - 3 * unused;
                unused += 1;
                s
            } else {
                *strength
            };
            self.push(query.rank(score, Why::Application, id, usage));
        }
        let Self { heap, total, .. } = self;
        let mut get = db.prepare_cached(
            "SELECT name,path,ext,kind,sz,mt,opens,last_open FROM entries WHERE id=?",
        )?;
        let head = editions::head(query, offset);
        let skip = if head == 0 { offset } else { 0 };
        let mut items = Vec::with_capacity(heap.len().saturating_sub(skip));
        let mut pairs = Vec::new();
        for Reverse((mut key, id, how, learned)) in heap.into_sorted_vec().into_iter().skip(skip) {
            let bonus = if how == Why::Name {
                query.project.as_ref().map_or(0, |ctx| ctx.boost(id))
            } else { 0 };
            if query.compare_choices && pairs.len() < 32 {
                key[3] -= i64::from(bonus);
                key[3] -= i64::from(learned.term) + i64::from(learned.relaunch);
                if learned.relaunch > 0 { key[0] = 0; }
                pairs.push((key,id,how,learned));
            }
            // A negative key indexes the vetted launcher candidates for this
            // request. It is never sent back to the shell as a target.
            if how == Why::Application {
                let (_, value, last, opens) = &query.apps[(-1 - id) as usize];
                let mut item = value.clone();
                item["lastOpen"] = json!(last / 1_000_000_000);
                item["opens"] = json!(opens);
                items.push(item);
                continue;
            }
            let mut cursor = get.query(params![id])?;
            if let Some(r) = cursor.next()? {
                let kind = text(r, 3)?;
                if !document(kind) && bonus != 0 && query.compare_choices && items.len()<pairs.len() {
                    pairs[items.len()].0[3] += i64::from(bonus);
                }
                items.push(
                    json!({"id":id,"name":text(r,0)?,"path":text(r,1)?,"ext":text(r,2)?,
                    "kind":kind,"sz":r.get::<_,i64>(4)?,"mt":r.get::<_,i64>(5)?,
                    "opens":r.get::<_,i64>(6)?,"lastOpen":r.get::<_,i64>(7)?/1_000_000_000,
                    "source":how.label(kind=="folder")}),
                );
                if document(kind) && bonus > 0 {
                    items.last_mut().unwrap()["projectMatch"]=json!(true);
                }
            }
        }
        if query.compare_choices && pairs.len() > 1 && pairs.len()==items.len().min(32) {
            // Replay the same shortlist without query and project preferences.
            // No second catalog lookup, no query log. Only file opens are counted.
            for (field, keep_term) in [("choiceBase",false),("choiceWithoutProject",true)] {
                if keep_term && query.project.is_none() { continue; }
                let mut order: Vec<_> = (0..pairs.len()).collect();
                order.sort_unstable_by_key(|&i| {
                    let (mut key,id,how,learned)=pairs[i];
                    if keep_term {
                        key[3] += i64::from(learned.term) + i64::from(learned.relaunch);
                        if learned.relaunch > 0 { key[0] = 1; }
                    }
                    Reverse((key,id,how))
                });
                let mut reference: Vec<_> = order.into_iter().map(|i| {
                    let mut item=items[i].clone();
                    if let Some(row)=item.as_object_mut(){row.remove("projectMatch");}
                    item
                }).collect();
                if head > 0 {
                    if let Some((word,_)) = query.singleton() {
                        rerank_versions(word, &mut reference);
                    }
                }
                for item in &mut items[..pairs.len()] {
                    if item["id"].as_i64().is_some_and(|id|id>0) && item["kind"]!="folder" {
                        if let Some(i)=reference.iter().position(|v| v["id"]==item["id"]) {
                            item[field] = json!(i+1);
                            if keep_term {
                                if let Some(context)=&query.project {item["choiceSignal"]=json!(context.signal());}
                            }
                        }
                    }
                }
            }
        }
        if head > 0 {
            if let Some((word,_)) = query.singleton() {
                let n = head.min(items.len());
                rerank_versions(word, &mut items[..n]);
                if let Some(context)=&query.project {
                    context.promote(query.now,&mut items[..n],&query.preferences);
                }
            }
            items.drain(..offset.min(items.len()));
            items.truncate(limit);
        }
        if query.compare_choices {
            for (i, item) in items.iter_mut().take(32).enumerate() {
                if item.get("choiceBase").is_some() {
                    item["choiceSeen"] = json!(i+1);
                }
            }
        }
        Ok(json!({"items":items,"total":total}))
    }
}

// A compact, short-lived read-through view for unfiltered type-ahead.
// Consecutive sibling entries share a directory prefix. No bodies or result sets. This reader is also
// the unit of invalidation: data_version is only comparable on one handle.
// Re-use is only allowed while a read transaction pins the checked snapshot.
const CACHE_BYTES: usize = 2 * 1024 * 1024;

struct NameRow {
    id: i64,
    mt: i64,
    last: i64,
    opens: i64,
    doc: bool,
    program: Program,
    directory: u32,
    directory_len: u16,
    name: u16,
    full: u16,
    ab: u16,
}
struct Catalog {
    entries: Vec<NameRow>,
    strings: String,
}
impl Catalog {
    fn collect(db: &Connection) -> Result<Option<Self>> {
        let count: usize = db.query_row(
            "SELECT count(*) FROM (SELECT 1 FROM entries LIMIT 16385)",
            [],
            |r| r.get(0),
        )?;
        // Very small catalogs are cheap enough as-is. Avoid a large first scan
        // on oversized catalogs and never keep a partial view.
        if !(128..=16_384).contains(&count) {
            return Ok(None);
        }
        let mut entries = Vec::with_capacity(count);
        let budget = CACHE_BYTES - count * std::mem::size_of::<NameRow>();
        let mut strings = String::with_capacity(budget.min(count * 112));
        let mut tmp = String::new();
        let mut parent = String::new();
        let mut derived = Default::default();
        let mut previous = String::new();
        let mut directory = 0usize;
        let mut directory_len = 0usize;
        let mut stmt = db.prepare_cached(
            "SELECT id,name,mt,pinyin,initials,opens,last_open,path,kind FROM entries",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let raw = text(r, 1)?;
            let Some(prefix) = text(r, 7)?.strip_suffix(raw) else {
                return Ok(None);
            };
            let changed = prefix != previous;
            let dir = if changed {
                lower(prefix, &mut parent, true)
            } else {
                ""
            };
            let name = lower(raw, &mut tmp, false);
            let (full, ab) = spells(raw, text(r, 3)?, text(r, 4)?, &mut derived);
            let len = strings.len() + dir.len() + name.len() + full.len() + ab.len();
            if len > budget
                || name.len().max(full.len()).max(ab.len()).max(dir.len()) > u16::MAX as usize
            {
                return Ok(None);
            }
            if len > strings.capacity() {
                let wanted = budget.min(len.max(strings.capacity() * 2));
                strings.reserve_exact(wanted - strings.len());
            }
            if changed {
                previous.clear();
                previous.push_str(prefix);
                directory = strings.len();
                directory_len = dir.len();
                strings.push_str(dir);
            }
            strings.push_str(name);
            strings.push_str(full);
            strings.push_str(ab);
            entries.push(NameRow {
                id: r.get(0)?,
                mt: r.get(2)?,
                last: r.get::<_, Option<i64>>(6)?.unwrap_or_default(),
                opens: r.get::<_, Option<i64>>(5)?.unwrap_or_default().max(0),
                doc: document(text(r, 8)?),
                program: Program::from_parent(name, prefix, text(r, 8)? != "folder"),
                directory: directory as u32,
                directory_len: directory_len as u16,
                name: name.len() as u16,
                full: full.len() as u16,
                ab: ab.len() as u16,
            });
        }
        Ok(Some(Self { entries, strings }))
    }
    fn matches(&self, q: &Query, limit: usize, offset: usize) -> Result<Ranked> {
        let needles = needles(q);
        let mut ranked = Ranked::page_for(q, limit, offset);
        // A single substring scan is cheaper than one matcher call per
        // field on mostly-negative typeahead. Adjacent concatenated names
        // can produce a spurious cross-field hit. Recheck that whole row,
        // then resume at the next row start, not the end of the false hit.
        let single = q.singleton().is_some();
        let mut cursor = 0;
        let mut hit = None;
        for (i, row) in self.entries.iter().enumerate() {
            if i & 1023 == 0 {
                q.check()?;
            }
            let start = row.directory as usize;
            let end = start + row.directory_len as usize;
            let begin = cursor.max(end);
            let n = begin + row.name as usize;
            let a = n + row.full as usize;
            cursor = a + row.ab as usize;
            if single {
                if hit.is_none_or(|pos| pos < begin) {
                    let Some(pos) = needles[0].find(&self.strings.as_bytes()[begin..]) else {
                        break;
                    };
                    hit = Some(begin + pos);
                }
                if hit.is_some_and(|pos| pos >= cursor) {
                    continue;
                }
            }
            let dir = &self.strings[start..end];
            let name = &self.strings[begin..n];
            let py = &self.strings[n..a];
            let ab = &self.strings[a..cursor];
            let Some((score, why)) = match_row(q, &needles, dir, name, py, ab) else {
                continue;
            };
            if q.duplicate_files.contains(&row.id) {
                continue;
            }
            ranked.push(q.rank(
                score,
                why,
                row.id,
                Usage {
                    last: row.last,
                    mt: row.mt,
                    opens: row.opens,
                    doc: row.doc,
                    program: row.program,
                },
            ));
        }
        Ok(ranked)
    }
}
fn needles(q: &Query) -> Vec<memchr::memmem::Finder<'_>> {
    q.parts
        .iter()
        .map(|(_, part)| {
            let term = match part {
                Part::Word { value, .. } | Part::Path(value) => value.as_str(),
                // Checked once per block dictionary entry, never by string search.
                Part::Extensions(_) => "",
                _ => unreachable!(),
            };
            memchr::memmem::Finder::new(term.as_bytes())
        })
        .collect()
}

// Both memory and disk projections use the same evidence tiers. A term
// spanning a separator is never routed here (the SQL path handles it).
#[inline]
fn match_row(
    q: &Query,
    needles: &[memchr::memmem::Finder<'_>],
    dir: &str,
    name: &str,
    py: &str,
    ab: &str,
) -> Option<(i64, Why)> {
    let (mut total, mut why, mut named, mut explicit) = (0i64, Why::Name, false, false);
    for ((negative, part), needle) in q.parts.iter().zip(needles) {
        let (points, how) = match part {
            Part::Extensions(_) => continue,
            Part::Path(_) => {
                explicit |= !negative;
                let matched =
                    needle.find(dir.as_bytes()).is_some() || needle.find(name.as_bytes()).is_some();
                if matched == *negative {
                    return None;
                }
                continue;
            }
            Part::Word {
                value,
                exact,
                roman,
            } => {
                let (n, how) = classify(name, py, ab, value, *roman, Some(needle));
                if n == 0
                    && q.positives > 1
                    && !exact
                    && !negative
                    && needle.find(dir.as_bytes()).is_some()
                {
                    (430, Why::Path)
                } else {
                    (n, how)
                }
            }
            _ => unreachable!(),
        };
        if (points > 0) == *negative {
            return None;
        }
        if !negative {
            total += points;
            why = why.min(how);
            named |= how != Why::Path;
        }
    }
    if q.positives > 0 && !named {
        return None;
    }
    if q.positives == 0 && explicit {
        why = Why::Path;
    }
    Some((total / q.positives.max(1), why))
}
impl Query {
    fn singleton(&self) -> Option<(&str, bool)> {
        match self.parts.as_slice() {
            [(false, Part::Word { value, roman, .. })] => Some((value, *roman)),
            _ => None,
        }
    }
}

/// Bounded fallback for catalogs too large to keep fully in memory. The
/// parent predicate may service refinements and backspace down to its own
/// length. No extra tables, paths per match, document text or cached ranks.
struct Subset {
    root: String,
    kind: String,
    ext: String,
    token: String,
    roman: bool,
    rows: Catalog,
}
impl Subset {
    fn new(filters: Filters<'_>, token: &str, roman: bool) -> Self {
        Self {
            root: filters.root.into(),
            kind: filters.kind.into(),
            ext: filters.ext.into(),
            token: token.into(),
            roman,
            rows: Catalog {
                entries: Vec::new(),
                strings: String::new(),
            },
        }
    }
    fn covers(&self, filters: Filters<'_>, token: &str, roman: bool) -> bool {
        // A single Latin letter matches only pinyin prefixes. From the second
        // letter onward, internal pinyin substrings are also valid. A digit-only
        // or quoted token can likewise gain new pinyin matches after editing.
        self.root == filters.root
            && self.kind == filters.kind
            && self.ext == filters.ext
            && token.starts_with(&self.token)
            && (!roman || self.roman && (self.token.len() >= 2 || token == self.token))
    }
    fn append(&mut self, id: i64, usage: &Usage, name: &str, full: &str, ab: &str) -> bool {
        if name.len().max(full.len()).max(ab.len()) > u16::MAX as usize {
            return false;
        }
        let rows = &mut self.rows;
        let extra = name.len() + full.len() + ab.len();
        let row_size = std::mem::size_of::<NameRow>();
        let min_chars = rows.strings.len() + extra;
        let target_rows = (CACHE_BYTES.saturating_sub(min_chars)) / row_size;
        if target_rows <= rows.entries.len() {
            return false;
        }
        if rows.entries.len() == rows.entries.capacity() {
            let requested = (rows.entries.len() * 2).max(16).min(target_rows);
            // Limit capacity, not just the visible length. Never keep a
            // partial set if reaching the budget while growing either buffer.
            let cap = (CACHE_BYTES - rows.strings.capacity()) / row_size;
            if cap <= rows.entries.len() {
                return false;
            }
            rows.entries
                .reserve_exact(requested.min(cap) - rows.entries.len());
        }
        let budget = CACHE_BYTES - rows.entries.capacity() * row_size;
        if min_chars > budget {
            return false;
        }
        if min_chars > rows.strings.capacity() {
            let target = min_chars
                .max(1024)
                .max(2 * rows.strings.capacity())
                .min(budget);
            rows.strings.reserve_exact(target - rows.strings.len());
        }
        rows.entries.push(NameRow {
            id,
            mt: usage.mt,
            last: usage.last,
            opens: usage.opens,
            doc: usage.doc,
            program: usage.program,
            directory: 0,
            directory_len: 0,
            name: name.len() as u16,
            full: full.len() as u16,
            ab: ab.len() as u16,
        });
        rows.strings.push_str(name);
        rows.strings.push_str(full);
        rows.strings.push_str(ab);
        true
    }
}

pub struct Reader {
    cancel: Option<Cancel>,
    db: Connection,
    version: Option<(i64, u64)>,
    signatures: Option<blocks::Signatures>,
    subset: Option<Subset>,
    tried: bool,
    compact: Option<Catalog>,
}
impl Reader {
    pub fn new(db: Connection) -> Self {
        Self {
            db,
            cancel: None,
            version: None,
            signatures: None,
            subset: None,
            tried: false,
            compact: None,
        }
    }
    /// A reader is checked out exclusively for one window request. Never
    /// attach the interrupt to the index writer or to another search window.
    pub fn cancellable<T>(
        &mut self,
        stop: impl Fn() -> bool + Send + Sync + 'static,
        read: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let stop: Cancel = std::sync::Arc::new(stop);
        ensure!(self.cancel.is_none(), "不可嵌套检索");
        let sql = stop.clone();
        self.db.progress_handler(2048, Some(move || sql()));
        self.cancel = Some(stop.clone());
        let result = read(self);
        self.cancel = None;
        self.db.progress_handler(0, None::<fn() -> bool>);
        ensure!(!stop(), "已被新查询替代");
        result
    }
    /// Let the desktop host reuse the same read-only handle for indexed
    /// body lookups. Never keep a read transaction open between requests.
    pub fn connection(&self) -> &Connection {
        &self.db
    }
    #[allow(dead_code)]
    pub fn find(
        &mut self,
        q: &str,
        root: &str,
        kind: &str,
        limit: usize,
        offset: usize,
    ) -> Result<Value> {
        self.ranked(
            q,
            Filters {
                root,
                kind,
                ext: "",
            },
            limit,
            offset,
            Ranking::Smart,
            |_, _| Ok(vec![]),
        )
    }
    /// Home in the quick window contains actual Perch opens only. Do not
    /// replace a cleared item with a recently modified file or starter app.
    /// Query only entry_recent and the bounded app history in one snapshot.
    pub fn recent(
        &self,
        limit: usize,
        offset: usize,
        _ranking: Ranking,
        apps: impl FnOnce(&Connection) -> Result<Vec<LaunchHit>>,
    ) -> Result<Value> {
        // The popup is chronological even under Docs, Apps and Rare.
        self.history(limit, offset, Ranking::Recent, false, apps)
    }

    /// Main window recommendations are based on a real Perch open during
    /// the last 90 days. An empty profile stays empty. Scope/type browsing
    /// uses the ordinary search path and is never limited by home history.
    pub fn recommended(
        &self,
        limit: usize,
        offset: usize,
        ranking: Ranking,
        apps: impl FnOnce(&Connection) -> Result<Vec<LaunchHit>>,
    ) -> Result<Value> {
        self.history(limit, offset, ranking, true, apps)
    }

    fn history(
        &self,
        limit: usize,
        offset: usize,
        ranking: Ranking,
        recommendations: bool,
        apps: impl FnOnce(&Connection) -> Result<Vec<LaunchHit>>,
    ) -> Result<Value> {
        let db = &self.db;
        let _snapshot = db.unchecked_transaction()?;
        let mut query = Query::parse("")?;
        query.cancel = self.cancel.clone();
        query.check()?;
        query.ranking = ranking;
        query.apps = apps(db)?;
        query.merge_launchers(db)?;
        let after = if recommendations { query.now.saturating_sub(90 * DAY) } else { 0 };
        query.apps.retain(|(_, _, last, opens)| {
            *last > after && (!recommendations || (*last <= query.now && *opens > 0))
        });
        query.latest = latest(db, &query)?;
        let mut ranked = Ranked::new(limit, offset);
        ranked.add_used(db, &query, after)?;
        ranked.finish(db, limit, offset, &query)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ranked(
        &mut self,
        q: &str,
        filters: Filters<'_>,
        limit: usize,
        offset: usize,
        ranking: Ranking,
        extra: impl FnOnce(&Connection, &str) -> Result<Vec<LaunchHit>>,
    ) -> Result<Value> {
        self.ranked_with_preferences(
            q, filters, limit, offset, ranking, true, |_, _| Ok(Preferences::new()), extra,
        )
    }
    /// Resolve history in the same snapshot as the catalog. Re-evaluate it
    /// even on a prefix-cache hit. Only the host owns the query digest.
    #[allow(clippy::too_many_arguments)]
    pub fn ranked_with_preferences(
        &mut self,
        q: &str,
        filters: Filters<'_>,
        limit: usize,
        offset: usize,
        ranking: Ranking,
        allow_apps: bool,
        preferences: impl FnOnce(&Connection, &str) -> Result<Preferences>,
        extra: impl FnOnce(&Connection, &str) -> Result<Vec<LaunchHit>>,
    ) -> Result<Value> {
        self.ranked_with_context(q,filters,limit,offset,ranking,allow_apps,false,preferences,extra)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ranked_with_context(
        &mut self,
        q: &str,
        filters: Filters<'_>,
        limit: usize,
        offset: usize,
        ranking: Ranking,
        allow_apps: bool,
        session: bool,
        preferences: impl FnOnce(&Connection, &str) -> Result<Preferences>,
        extra: impl FnOnce(&Connection, &str) -> Result<Vec<LaunchHit>>,
    ) -> Result<Value> {
        self.ranked_with_comparison(q, filters, limit, offset, ranking, allow_apps, session, false, preferences, extra)
    }

    /// Optional local comparison of the first 32 candidates. Both rankings
    /// use the same snapshot, app list, usage history and lexical relevance.
    #[allow(clippy::too_many_arguments)]
    pub fn ranked_with_comparison(
        &mut self,
        q: &str,
        filters: Filters<'_>,
        limit: usize,
        offset: usize,
        ranking: Ranking,
        allow_apps: bool,
        session: bool,
        compare: bool,
        preferences: impl FnOnce(&Connection, &str) -> Result<Preferences>,
        extra: impl FnOnce(&Connection, &str) -> Result<Vec<LaunchHit>>,
    ) -> Result<Value> {
        let mut query = Query::parse(q)?;
        query.cancel = self.cancel.clone();
        query.check()?;
        let db = &self.db;
        let _snapshot = db.unchecked_transaction()?;
        query.ranking = ranking;
        query.program_intent &= filters.empty() && allow_apps;
        if ranking == Ranking::Smart && filters.empty() && !q.trim().is_empty() {
            query.preferences = preferences(db, q.trim()).unwrap_or_default();
            if session {
                query.project = project::Context::prepare(db, &query).ok().flatten();
                query.check()?;
            }
            query.compare_choices = session && compare && offset == 0;
        }
        // A slash in a fraction or a speed unit is also a path separator.
        // Keep file path semantics and allow only a computed value alongside.
        let division = q.contains(['/', '／'])
            && q.len() <= 180
            && q.bytes().any(|b| b.is_ascii_digit())
            && !q.contains([':', '\\', '!']);
        if filters.root.is_empty()
            && filters.ext.is_empty()
            && matches!(filters.kind, "" | "app" | "setting")
            && query.parts.iter().all(|(neg, part)| {
                !neg && (matches!(part, Part::Word { .. })
                    || division && matches!(part, Part::Path(_)))
            })
        {
            query.apps = extra(db, q.trim())?;
            if division {
                query.apps.retain(|(_, x, _, _)| x["toolId"] == "value");
            }
            query.merge_launchers(db)?;
        }
        query.latest = latest(db, &query)?;
        query.relaunch = session && ranking == Ranking::Smart && filters.empty() && allow_apps
            && query.latest > query.now.saturating_sub(intent::RELAUNCH_WINDOW)
            && matches!(query.parts.as_slice(),
                [(false, Part::Word { value, exact: false, .. })]
                    if intent::launch_prefix(value));

        let complete = filters.empty()
            && (1..=8).contains(&query.parts.len())
            && query.parts.iter().all(|(_, p)| match p {
                Part::Word { .. } => true,
                Part::Path(s) => !s.contains('/'),
                _ => false,
            });
        let word = query.singleton().filter(|_| {
            !matches!(filters.kind, "app" | "setting")
                && filters.root.len() + filters.kind.len() < 8192
        });
        // The compressed dictionary already contains the extension, parent and
        // kind. Use it for file-type filters and directory-only searches as well.
        // Explicit paths spanning a separator and file sizes still require SQL.
        let scoped = word.is_none()
            && !(query.parts.is_empty() && filters.empty())
            && !matches!(filters.kind, "app" | "setting")
            && query.parts.len() <= 8
            && query.parts.iter().all(|(_, part)| match part {
                Part::Extensions(_) | Part::Word { .. } => true,
                Part::Path(value) => !value.contains('/'),
                _ => false,
            });
        if scoped && !complete {
            if let Ok(Some(ranked)) = blocks::find(db, &query, filters, limit, offset, &mut None) {
                return ranked.finish(db, limit, offset, &query);
            }
        }
        query.check()?;
        if complete || word.is_some() {
            let version = (
                db.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))?,
                db.total_changes(),
            );
            let reuse = self.version == Some(version);
            if !reuse {
                self.version = Some(version);
                self.signatures = None;
                self.tried = false;
                self.subset = None;
                self.compact = None;
            } else if let (Some(set), Some((token, roman))) = (&self.subset, word) {
                if set.covers(filters, token, roman) {
                    return set
                        .rows
                        .matches(&query, limit, offset)?
                        .finish(db, limit, offset, &query);
                }
            }
            if complete && reuse && !self.tried {
                self.tried = true;
                self.subset = None;
                self.compact = Catalog::collect(db)?;
            }
            if complete {
                if let Some(c) = &self.compact {
                    return c
                        .matches(&query, limit, offset)?
                        .finish(db, limit, offset, &query);
                }
            }
            if complete && self.compact.is_none() && scoped {
                if let Ok(Some(ranked)) =
                    blocks::find(db, &query, filters, limit, offset, &mut None)
                {
                    return ranked.finish(db, limit, offset, &query);
                }
            }
            query.check()?;
            if let (None, Some((token, roman))) = (&self.compact, word) {
                self.subset = None;
                let mut candidate = Some(Subset::new(filters, token, roman));
                let packed = {
                    match blocks::find_with_signatures(
                        db,
                        &query,
                        filters,
                        limit,
                        offset,
                        &mut candidate,
                        (token.len() >= 5 && token.bytes().any(|b| b.is_ascii_digit()))
                            .then_some(&mut self.signatures),
                    ) {
                        Ok(r) => r,
                        Err(_) => {
                            // Never publish a partial result or refinement.
                            candidate = Some(Subset::new(filters, token, roman));
                            None
                        }
                    }
                };
                let page = match packed {
                    Some(ranked) => ranked.finish(db, limit, offset, &query)?,
                    None => find_parsed(db, &query, filters, limit, offset, &mut candidate)?,
                };
                if let Some(set) = candidate.as_mut() {
                    set.rows.entries.shrink_to_fit();
                    set.rows.strings.shrink_to_fit();
                }
                self.subset = candidate;
                return Ok(page);
            }
        }
        find_parsed(db, &query, filters, limit, offset, &mut None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancelled_reader_releases_hook_and_preserves_other_errors() -> Result<()> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let mut reader = Reader::new(Connection::open_in_memory()?);
        let visits = std::sync::Arc::new(AtomicUsize::new(0));
        let flag = visits.clone();
        let count = |reader: &mut Reader| -> Result<i64> {
            Ok(reader.connection().query_row(
                "WITH RECURSIVE t(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM t WHERE i<9999) SELECT max(i) FROM t",
                [],
                |row| row.get(0),
            )?)
        };
        let err = reader
            .cancellable(
                move || flag.fetch_add(1, Ordering::SeqCst) >= 2,
                count,
            )
            .unwrap_err();
        assert!(err.to_string().contains("已被新查询替代"));
        let after = visits.load(Ordering::SeqCst);
        assert!((3..=5).contains(&after));
        assert_eq!(count(&mut reader)?, 9999);
        assert_eq!(visits.load(Ordering::SeqCst), after);
        let err = reader
            .cancellable(|| false, |_| -> Result<()> { anyhow::bail!("reader error") })
            .unwrap_err();
        assert_eq!(err.to_string(), "reader error");
        assert_eq!(reader.cancellable(|| false, count)?, 9999);
        Ok(())
    }
    #[test]
    fn hot_catalog_matches_sql_for_pinyin_and_directories() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE entries(id INTEGER PRIMARY KEY,root TEXT,path TEXT,name TEXT,ext TEXT,kind TEXT,mt INTEGER,sz INTEGER,pinyin TEXT,initials TEXT,opens INTEGER,last_open INTEGER)")?;
        for i in 0..320 {
            let name = format!(
                "{} {i:03}.docx",
                [
                    "专家核查",
                    "ABc项目",
                    "重庆评审",
                    "测试",
                    "Übung",
                    "项目计划"
                ][i % 6]
            );
            let (py, ab) = reading(&name);
            let path = format!("D:\\年度资料\\第{}组\\{name}", i / 40);
            db.execute(
                "INSERT INTO entries VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
                params![i, "D:", path, name, "docx", "word", i, i, py, ab, i, 0],
            )?;
        }
        let mut reader = Reader::new(db);
        for term in [
            "项目",
            "项目",
            "重",
            "项目 第1组",
            "计划 !012",
            "path:第1组",
            "path:计划",
            "path:年度资料 !项目",
            "zjhc",
            "cqps",
            "\"zjhc\"",
            "chongqing",
            "ABC",
            "üb",
            "path:第1组 计划",
            "!项目",
            "*.docx",
            "path:第2组/",
            "第2组 项目 !计划",
        ] {
            for offset in [0, 5, 17] {
                let expected = find(&reader.db, term, "", "", 9, offset)?;
                assert_eq!(
                    reader.find(term, "", "", 9, offset)?,
                    expected,
                    "{term} at {offset}"
                );
            }
        }
        assert!(reader.compact.is_some());
        drop(reader.compact.take());
        reader
            .db
            .execute("UPDATE entries SET pinyin=zeroblob(16000)||'a'", [])?;
        assert!(Catalog::collect(&reader.db)?.is_none());
        Ok(())
    }
}

#[cfg(test)]
mod ranking_tests {
    use super::*;

    fn fixture() -> Result<Reader> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE entries(id INTEGER PRIMARY KEY,root TEXT,path TEXT UNIQUE,name TEXT,ext TEXT,kind TEXT,mt INTEGER,sz INTEGER,pinyin TEXT,initials TEXT,opens INTEGER,last_open INTEGER);
            CREATE INDEX prev ON entries(last_open DESC,mt DESC,id DESC)")?;
        let now = Query::parse("")?.now;
        for (id, name, kind, n, ago, mt) in [
            (1, "test report.docx", "word", 2, 3, 100),
            (2, "test album.zip", "archive", 300, 2, 300),
            (3, "test result.png", "image", 0, 0, 600),
            (4, "test cache", "folder", 1, 1, 400),
            (5, "test old.pdf", "pdf", 0, 0, 500),
        ] {
            let name_path = format!("D:/root/{name}");
            db.execute(
                "INSERT INTO entries VALUES(?,'D:/root',?,?,?, ?,?,1,'','',?,?)",
                params![
                    id,
                    name_path,
                    name,
                    name.rsplit_once('.')
                        .map(|(_, suffix)| suffix)
                        .unwrap_or(""),
                    kind,
                    mt,
                    n,
                    if n == 0 { 0 } else { now - ago * DAY }
                ],
            )?;
        }
        Ok(Reader::new(db))
    }

    #[test]
    fn quoted_leading_bang_is_a_filename_not_an_exclusion() -> Result<()> {
        let mut reader = fixture()?;
        reader.db.execute("INSERT INTO entries VALUES(6,'D:/root','D:/root/!test report.docx','!test report.docx','docx','word',1,1,'','',0,0)",[])?;
        for (q, total) in [
            ("\"!test report\"", 1),
            ("“!test report”", 1),
            ("\"!\"", 1),
            ("ext:docx \"!test report\"", 1),
            ("test !\"test report\"", 4),
            ("test !\"!test report\"", 5),
            ("!test", 0),
        ] {
            let result = reader.find(q, "", "", 20, 0)?;
            assert_eq!(result["total"], total, "{q}");
            assert_eq!(result, find(&reader.db, q, "", "", 20, 0)?, "{q}");
        }
        Ok(())
    }

    #[test]
    fn bounded_refinement_rechecks_romanization_and_edits() -> Result<()> {
        let mut reader = fixture()?;
        reader.db.execute("INSERT INTO entries VALUES(6,'D:/root','D:/root/测试','测试','','folder',1,1,'ceshi','cs',0,0)",[])?;
        reader.db.execute("INSERT INTO entries VALUES(7,'D:/root','D:/root/KEY-2026服务','KEY-2026服务','','folder',1,1,'key2026fuwu','key2026fw',0,0)",[])?;
        for q in [
            "s",
            "sh",
            "SHI",
            "0",
            "26fw",
            "\"cs\"",
            "cs",
            "c",
            "cs",
            "ceshi",
            "key-2026",
            "key-2026服务",
            "测试",
            "测",
            "!abc",
            "ext:docx",
            "path:root",
        ] {
            let actual = reader.find(q, "", "", 20, 0)?;
            let expected = find(&reader.db, q, "", "", 20, 0)?;
            assert_eq!(actual, expected, "{q}");
            if matches!(q, "sh" | "SHI" | "cs" | "key-2026服务" | "26fw") {
                assert!(actual["total"].as_u64().unwrap() > 0, "{q}");
            }
        }
        assert_eq!(reader.find("测试", "", "", 20, 0)?["total"], 1);
        reader.db.execute("DELETE FROM entries WHERE id=6", [])?;
        assert_eq!(reader.find("测试", "", "", 20, 0)?["total"], 0);
        let mut set = Subset::new(Filters::default(), "ab", true);
        let usage = Usage {
            mt: 0,
            last: 0,
            opens: 0,
            doc: false,
            program: Program::None,
        };
        let long = "ab".repeat(4000);
        for i in 0..400 {
            if !set.append(i, &usage, &long, "", "") {
                assert!(
                    set.rows.entries.capacity() * std::mem::size_of::<NameRow>()
                        + set.rows.strings.capacity()
                        <= CACHE_BYTES
                );
                return Ok(());
            }
        }
        panic!("subset budget exceeded")
    }

    #[test]
    fn rank_before_paging_and_keep_exact_name() -> Result<()> {
        let mut reader = fixture()?;
        let all = |_: &Connection, _: &str| {
            Ok(vec![(
                990,
                json!({"id":-789,"name":"test terminal","launchId":"x","path":"tool:terminal","kind":"app"}),
                0,
                0,
            )])
        };
        for (mode, want) in [
            (Ranking::Smart, 4),
            (Ranking::Frequent, 2),
            (Ranking::Recent, 4),
            (Ranking::Rare, 3),
            (Ranking::Docs, 1),
            (Ranking::Apps, -789),
        ] {
            for term in ["", "test"] {
                let page = reader.ranked(term, Filters::default(), 12, 0, mode, all)?;
                assert_eq!(page["total"], 6);
                // Both the tool and the image are unopened. A typed
                // prefix gives the tool higher strength, while the empty
                // palette interleaves files and starter tools.
                let first = if mode == Ranking::Rare && !term.is_empty() {
                    -789
                } else {
                    want
                };
                assert_eq!(page["items"][0]["id"], first, "{term} / {mode:?}: {page}");
                for offset in [0, 2, 4] {
                    let part = reader.ranked(term, Filters::default(), 2, offset, mode, all)?;
                    assert_eq!(
                        part["items"].as_array().unwrap()[..],
                        page["items"].as_array().unwrap()[offset..offset + 2]
                    );
                }
            }
            reader.db.execute("INSERT INTO entries VALUES(6,'D:/root','D:/root/test','test','','folder',1,1,'','',0,0)",[])?;
            let exact = reader.ranked("test", Filters::default(), 1, 0, mode, all)?;
            assert_eq!(exact["items"][0]["id"], 6, "{mode:?}");
            reader.db.execute("DELETE FROM entries WHERE id=6", [])?;
        }
        Ok(())
    }
    #[test]
    fn scope_excludes_global_apps() -> Result<()> {
        let mut reader = fixture()?;
        for (q, root, kind) in [
            ("test", "D:/root", ""),
            ("test", "", "word"),
            ("test !zip", "", ""),
            ("test dm:7d", "", ""),
            ("path:folder", "", ""),
            ("ext:pdf", "", ""),
        ] {
            let reply = reader.ranked(
                q,
                Filters {
                    root,
                    kind,
                    ext: "",
                },
                10,
                0,
                Ranking::Apps,
                |_, _| panic!("global lookup leaked outside scope"),
            )?;
            assert!(reply["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["launchId"].is_null()));
        }
        Ok(())
    }
    #[test]
    fn duplicate_path_combines_usage_and_stable_total() -> Result<()> {
        let mut reader = fixture()?;
        let path = if cfg!(windows) {
            "C:/tools/test.exe"
        } else {
            "/tools/test.exe"
        };
        reader.db.execute("INSERT INTO entries VALUES(6,'root',?,'test.exe','exe','other',700,1,'','',3,3000000000)",[path])?;
        let both = |_: &Connection, _: &str| {
            Ok(vec![(
                1250,
                json!({"id":-55,"launchId":"same","name":"test app","path":path}),
                4_000_000_000,
                2,
            )])
        };
        for q in ["test", ""] {
            let data = reader.ranked(q, Filters::default(), 20, 0, Ranking::Apps, both)?;
            assert_eq!(data["total"], 6);
            assert_eq!(data["items"].as_array().unwrap().len(), 6);
            assert_eq!(data["items"][0]["opens"], 5);
            assert_eq!(data["items"][0]["lastOpen"], 4);
            assert!(data["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|v| v["id"] != 6));
        }
        Ok(())
    }
}

/// Create the file catalog next to the host-owned roots table.
pub fn init_entries(db: &Connection) -> Result<()> {
    db.execute_batch("
 CREATE TABLE entries(id INTEGER PRIMARY KEY AUTOINCREMENT,root TEXT NOT NULL REFERENCES roots(path) ON DELETE CASCADE,path TEXT UNIQUE NOT NULL,name TEXT NOT NULL,ext TEXT NOT NULL,kind TEXT NOT NULL,mt INTEGER NOT NULL,sz INTEGER NOT NULL,pinyin TEXT NOT NULL,initials TEXT NOT NULL,opens INTEGER NOT NULL DEFAULT 0,last_open INTEGER NOT NULL DEFAULT 0);
 CREATE INDEX entry_root_kind ON entries(root,kind);
 CREATE INDEX entry_recent ON entries(last_open DESC,mt DESC,id DESC);
    ")?;
    Ok(())
}
