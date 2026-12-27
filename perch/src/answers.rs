//! Local evidence search. Quote only a complete, verifiable source sentence.
use super::*;
mod policy;
mod router;
#[derive(Default)]
pub(super) struct State {
    generation: AtomicUsize,
    gate: Mutex<()>,
}
impl State {
    pub fn cancel(&self) {
        self.generation.fetch_add(1, SeqCst);
    }
}
pub(super) fn words(q: &str) -> Vec<String> {
    let mut terms = store::terms(q, true);
    terms.retain(|w| {
        ![
            "什么", "哪些", "多少", "是谁", "如何", "请问", "是否", "怎么", "的", "了", "和", "是",
            "在", "有", "我", "对", "下列", "要求", "有关", "可以", "the", "are", "and", "is",
            "what",
        ]
        .contains(&w.as_str())
    });
    if terms.len() > 16 {
        terms = (0..16)
            .map(|i| terms[i * (terms.len() - 1) / 15].clone())
            .collect()
    }
    terms
}
#[cfg(test)]
fn evidence(
    db: &Connection,
    q: &str,
    filters: names::Filters<'_>,
    stop: &dyn Fn() -> bool,
) -> Result<Vec<Value>> {
    trace::lexical(db, q, &words(q), filters, stop, false)
}

// Arabic numbers, signs and common office units are compared as whole tokens.
// Unknown units are left to the reader. This cannot validate a conclusion.
fn measurements(s: &str) -> Vec<(String, &'static str)> {
    const UNITS: &[&str] = &[
        "个工作日",
        "个自然日",
        "工作日",
        "自然日",
        "个百分点",
        "万元",
        "亿元",
        "小时",
        "分钟",
        "个月",
        "人次",
        "台次",
        "千瓦时",
        "千瓦",
        "平方公里",
        "平方米",
        "公里",
        "元",
        "年",
        "月",
        "日",
        "天",
        "时",
        "分",
        "秒",
        "人",
        "部",
        "台",
        "套",
        "辆",
        "项",
        "件",
        "份",
        "次",
        "吨",
        "米",
        "%",
        "毫米",
        "厘米",
        "公斤",
        "千克",
        "千米",
        "公顷",
        "毫秒",
        "张",
        "箱",
        "盒",
        "瓶",
        "批",
        "笔",
        "座",
        "处",
        "名",
        "本",
        "页",
        "条",
        "单",
        "个",
        "组",
    ];
    let s = s.replace('％', "%").replace('−', "-");
    let mut out = Vec::new();
    let mut rest = s.as_str();
    while let Some(i) = rest.find(|c: char| c.is_ascii_digit()) {
        let negative = rest[..i].ends_with('-');
        rest = &rest[i..];
        let mut len = rest.bytes().take_while(u8::is_ascii_digit).count();
        while rest.as_bytes().get(len) == Some(&b',')
            && rest[len + 1..]
                .bytes()
                .take_while(u8::is_ascii_digit)
                .count()
                == 3
        {
            len += 4;
        }
        if rest.as_bytes().get(len) == Some(&b'.')
            && rest.as_bytes().get(len + 1).is_some_and(u8::is_ascii_digit)
        {
            len += 1 + rest[len + 1..]
                .bytes()
                .take_while(u8::is_ascii_digit)
                .count();
        }
        let mut value = rest[..len].replace(',', "");
        if negative {
            value.insert(0, '-');
        }
        rest = &rest[len..];
        let unit = UNITS
            .iter()
            .copied()
            .find(|u| rest.trim_start().starts_with(*u))
            .unwrap_or("");
        out.push((value, unit));
    }
    out
}

fn constraints(plan: &finding::Plan) -> Vec<(String, &'static str)> {
    let mut quantities = measurements(&plan.question);
    if let Some(y) = plan.year.as_ref().filter(|_| plan.active()) {
        quantities.retain(|(v, u)| v != y || !matches!(*u, "年" | ""));
    }
    quantities
}

fn relevant(hit: &Value, plan: &finding::Plan, quantities: &[(String, &'static str)]) -> bool {
    if !quantities.is_empty() {
        let body = finding::calendar::canon(hit["text"].as_str().unwrap_or_default());
        let mut present = measurements(&body);
        // An explicit filename may contain a version, case number, or invoice
        // ID absent from the document body. This only permits file location.
        if plan.files {
            present.extend(measurements(hit["name"].as_str().unwrap_or_default()));
        }
        // A question comparing years can draw on one passage per year.
        // Non-calendar constraints (including signed amounts) remain mandatory.
        let compare_years = policy::multi(&plan.question)
            && quantities.iter().filter(|(_, u)| *u == "年").count() >= 2;
        if !quantities.iter().all(|(v, unit)| {
            if compare_years && *unit == "年" {
                return present.iter().any(|(w, u)| {
                    *u == "年" && quantities.iter().any(|(year, ty)| *ty == "年" && w == year)
                });
            }
            present
                .iter()
                .any(|(w, u)| v == w && (unit.is_empty() || u == unit))
        }) {
            return false;
        }
    }
    plan.score(hit).is_some()
}

pub(super) fn run(a: &App, db: &mut Connection, v: &Value) -> Result<Value> {
    run_at(a,db,v,math::current_year())
}

fn run_at(a: &App, db: &mut Connection, v: &Value, year: Option<i64>) -> Result<Value> {
    let _gate = a.answers.gate.try_lock().map_err(|_| anyhow::anyhow!("上一次查找仍在处理中"))?;
    let token = a.answers.generation.load(SeqCst);
    let stop = || a.stop.load(SeqCst) || a.answers.generation.load(SeqCst) != token;
    let q = string(v, "q")?.trim();
    ensure!(
        !q.is_empty() && q.chars().count() <= 240,
        "请输入 1 至 240 个字符"
    );
    let filters = names::Filters::parse(v)?;
    let tx = db.transaction()?;
    let manual_trace = v["trace"] == true;
    let (plan, tracing) = router::route(q, manual_trace, year);
    let field = if tracing || plan.files || plan.amount.is_some() {
        None
    } else {
        router::Field::parse(&plan.question)
    };
    let lookup = match &field {
        Some(f) if !plan.active() => f.query.clone(),
        _ => plan.query(),
    };
    let mut terms = words(&lookup);
    if tracing && terms.is_empty() {
        terms = store::terms(&lookup, true);
    }
    // Simple measurement questions need corroboration across documents and
    // repeated occurrences. Use the existing bounded trace pool before
    // choosing a verbatim answer.
    let check_field = field.is_some() || plan.amount.is_some();
    let mut hits = trace::planned(&tx, &lookup, &terms, filters, &stop, tracing || check_field, &plan)?;
    tx.commit()?;
    let mut note = String::new();
    if v["semantic"] == true && !plan.files && !stop() {
        let sem = search::run(
            a,
            db,
            &json!({"mode":"semantic","q":&plan.question,"root":filters.root,"kind":filters.kind,"ext":filters.ext}),
        );
        match sem {
            Ok(res) => {
                note = res["note"].as_str().unwrap_or_default().to_owned();
                if let Some(rows) = res["items"].as_array() {
                    let tx = db.transaction()?;
                    for r in rows.iter().take(10) {
                        ensure!(!stop(), "已取消查找");
                        if hits.len() >= (if tracing || check_field { 12 } else { 5 }) {
                            break;
                        }
                        if hits
                            .iter()
                            .any(|h| h["id"] == r["id"] && h["pos"] == r["pos"])
                        {
                            continue;
                        }
                        if let Some(hit) =
                            trace::semantic(&tx, r, &lookup, &terms, filters, tracing)?
                        {
                            hits.push(hit);
                        }
                    }
                    tx.commit()?;
                    // Semantic recall must not demote a verified literal.
                    hits.sort_by_key(|h| h["matchKind"] != "exact");
                }
            }
            Err(e) => note = e.to_string(),
        }
    }
    ensure!(!stop(), "已取消查找");
    // Explicit quantities in a question constrain the answer evidence.
    // "查原文" can still show adjacent variants for manual comparison.
    let quantities = constraints(&plan);
    hits.retain(|hit| (tracing || relevant(hit, &plan, &quantities)) && trace::current(db, hit));
    if tracing && v["semantic"] == true && !hits.is_empty() {
        match trace::rerank(a, db, &lookup, &mut hits, &stop) {
            Ok(0) => (),
            Ok(n) => note = format!("{note} 已用本地模型对 {n} 条相似片段临时排序，不写入索引。"),
            Err(e) => note = format!("{note} 已保留原顺序。{e}"),
        }
    }
    if hits
        .iter()
        .any(|h| h["loc"].as_str().is_some_and(|s| s.contains("OCR")))
    {
        note.push_str(" 含 OCR 识别结果，请对照原页核实数字和符号。");
    }
    let mut answer = String::new();
    let mut state = "skipped";
    let selection = field.as_ref()
        .map(|f| router::extract(f, &plan.question, &hits))
        .unwrap_or(router::Selection::None);
    let mut mode = if manual_trace {
        "trace"
    } else if tracing {
        "source"
    } else if plan.files {
        "file"
    } else if policy::multi(&plan.question) {
        "multi"
    } else {
        "single"
    };
    if plan.files {
        note.push_str(if hits.is_empty() {
            " 未在已收录正文的文档中找到匹配文件。可到速搜按文件名查找。"
        } else {
            " 已按文件查找。"
        });
    } else if hits.is_empty() {
        state = "insufficient";
        note.push_str(" 没有找到足够的原文。请确认目录已建立全文索引，或换用文档中的关键词。")
    } else if tracing && !manual_trace {
        note.push_str(" 已按原文查找。");
    } else if let Some((intent, _)) = plan.amount {
        if intent == finding::amounts::Amount::Compare {
            mode = "multi";
        }
        note.push_str(intent.note());
    } else if let router::Selection::Excerpt { quote, hit, start, end } = selection {
        hits[hit]["focusOffset"] = json!(start);
        hits[hit]["focusEnd"] = json!(end);
        mode = "extract";
        state = "quoted";
        answer = quote;
        note.push_str(" 已摘录本次命中中的原句，请核对适用范围。");
    } else if matches!(selection, router::Selection::Conflict) {
        mode = "conflict";
        state = "ambiguous";
        note.push_str(" 找到不同的数值或单位，请对照下方原文，或指定项目、年份和版本。");
    }
    ensure!(!stop(), "已取消查找");
    // Source versions must remain stable across semantic reranking.
    ensure!(
        hits.iter().all(|hit| trace::current(db, hit)),
        "引用的资料已变化，请重新查找"
    );
    Ok(
        json!({"items":hits,"note":format!("{}{}",plan.when,note.trim()),"answer":answer,"files":plan.files,"qaMode":mode,"qaState":state}),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn anchored_evidence_respects_scope() -> Result<()> {
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        for r in ["work", "private"] {
            let path = format!("{r}/p.txt");
            db.execute("INSERT INTO roots(path) VALUES(?)", [r])?;
            let part = (
                "第 3 行".into(),
                "本年度专家评审会议的预算总计 28000 元。".into(),
            );
            store::insert(&db, r, &path, 9, 90, &[part], "")?;
            db.execute("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials) VALUES(?,?,'p.txt','txt','text',9,90,'','')",params![r,path])?;
        }
        let scope = names::Filters {
            root: "work",
            kind: "text",
            ext: "txt",
        };
        let hit = evidence(&db, "专家评审的预算是多少？", scope, &|| false)?;
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0]["path"], "work/p.txt");
        assert!(evidence(&db, "射电望远镜安装", scope, &|| false)?.is_empty());
        assert!(evidence(
            &db,
            "专家评审",
            names::Filters {
                kind: "excel",
                ..scope
            },
            &|| false
        )?
        .is_empty());
        assert!(evidence(
            &db,
            "专家评审",
            names::Filters { ext: "md", ..scope },
            &|| false
        )?
        .is_empty());
        assert!(evidence(&db, "专家评审", scope, &|| true).is_err());
        Ok(())
    }
}
