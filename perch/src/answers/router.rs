//! Recognize an explicit source request before normalizing dates. For a simple
//! numeric field, show an exact cited statement only when its scope is clear.
//! Never synthesize an amount or combine a title with a different paragraph.
use super::*;

fn front<'a>(s: &'a str, options: &[&str]) -> Option<&'a str> {
    options.iter().find_map(|p| s.strip_prefix(p)).map(str::trim)
}
fn back<'a>(s: &'a str, options: &[&str]) -> Option<&'a str> {
    options.iter().find_map(|p| s.strip_suffix(p)).map(str::trim)
}
fn unquote(s: &str) -> Option<&str> {
    [('“', '”'), ('「', '」'), ('『', '』'), ('"', '"'), ('《', '》')]
        .into_iter()
        .find_map(|(l, r)| s.strip_prefix(l)?.strip_suffix(r))
        .map(str::trim)
}
fn polite(q: &str) -> &str {
    let q = q.trim_end_matches(['？', '?', '！', '!', '。', '吧', '呢']).trim();
    front(q, &["麻烦你", "麻烦", "请问", "请"]).unwrap_or(q)
}

fn source(q: &str) -> Option<&str> {
    let q = polite(q);
    let q = front(q, &["能不能帮我", "可以帮我", "帮忙", "帮我", "给我", "我想"]).unwrap_or(q);
    let cleaned = if let Some(t) = front(
        q,
        &[
            "查找原文",
            "查原文",
            "查找原句",
            "查原句",
            "定位原文",
            "搜索原文",
            "找原文",
            "原文检索",
            "原文搜索",
            "找出处",
            "查出处",
        ],
    ) {
        if front(t, &["并", "然后", "再", "后", "并且", "来", "分析", "总结", "告诉我"]).is_some()
        {
            return None;
        }
        let t = t.trim_start_matches(['：', ':', '，', ',']).trim();
        unquote(t).unwrap_or(t)
    } else {
        let t = back(
            q,
            &[
                "这句话出自哪里",
                "这句话的出处",
                "这句话在哪一页",
                "这句话在哪个文件里",
                "出自哪里",
                "出自哪份文件",
                "的出处",
                "的原文",
                "的原句",
                "原文在哪",
                "原文在哪里",
            ],
        )?;
        let lead =
            front(t, &["找一下", "查一下", "搜索", "查找", "定位", "找", "查", "看一下", "看"]);
        let needle = lead.unwrap_or(t);
        // A trailing “原文” without a quoted string or lookup verb can
        // be part of a compound instruction such as “翻译合同的原文”.
        unquote(needle).or(lead)?
    };
    (cleaned.chars().filter(|c| c.is_alphanumeric()).count() >= 2).then_some(cleaned)
}

fn filename(q: &str) -> bool {
    q.rsplit_once('.').is_some_and(|(base, ext)| {
        !base.trim().is_empty()
            && matches!(
                ext.to_ascii_lowercase().as_str(),
                "doc"
                    | "docx"
                    | "docm"
                    | "wps"
                    | "wpt"
                    | "xls"
                    | "xlsx"
                    | "xlsm"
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
    })
}

/// Keep the existing file/fact guards and exclusion clauses intact. Only
/// normalize the frame around the request, never rewrite the actual title.
fn document(q: &str, year: Option<i64>) -> Option<finding::Plan> {
    let q = polite(q);
    let prefix = front(
        q,
        &[
            "可以帮我",
            "能不能帮我",
            "能帮我",
            "能否帮我",
            "帮我",
            "帮忙",
            "给我",
            "我想",
            "想要",
            "能不能",
            "能否",
            "我在",
            "帮",
            "去",
            "能",
        ],
    );
    let request = prefix.unwrap_or(q);
    let explicit = front(
        request,
        &[
            "文件名为",
            "文件名是",
            "文件名：",
            "文件名:",
            "找文件：",
            "查文件：",
            "找文档：",
            "查文档：",
            "查找文件：",
            "搜索文件：",
            "哪个文件写了",
            "哪份文件写了",
            "哪一个附件写了",
            "哪份文档写了",
            "哪个文档包含",
            "哪份文件包含",
            "哪份文档包含",
        ],
    );
    let verb = front(
        request,
        &[
            "查找一下",
            "查一下",
            "查查",
            "查到",
            "搜索一下",
            "调取一下",
            "调一下",
            "翻一下",
            "找一找",
            "查一查",
            "找一下",
            "搜一下",
            "定位一下",
            "搜一搜",
            "查找",
            "翻出",
            "打开",
            "调取",
            "调出",
            "找到",
            "找出",
            "搜索",
            "找找",
            "搜搜",
            "找下",
            "搜下",
            "定位",
            "有没有",
            "找",
            "搜",
            "看",
        ],
    );
    // A short request particle can also be the first character of a real
    // title (能源…) or a calendar word (去年…). Preserve it without a verb.
    let target = explicit.or(verb).unwrap_or(q);
    let tail = back(
        target,
        &[
            "在哪个文件夹里",
            "在哪个文件夹",
            "存在哪个文件里",
            "存在哪个文档里",
            "在哪个文件里",
            "在哪个文档里",
            "在哪份文件里",
            "在哪份文档里",
            "找得到吗",
            "给我看看",
            "帮忙找找",
            "能找到吗",
            "找出来",
            "存哪了",
            "放哪儿了",
            "在哪个文档",
            "搜出来看看",
            "，找一下",
        ],
    );
    let target = tail.unwrap_or(target);
    let target = if tail.is_some() && target.starts_with('有') && target.ends_with('吗') {
        target.trim_start_matches('有').trim_end_matches('吗')
    } else {
        target
    };
    let target = if verb.is_some() {
        front(
            target,
            &[
                "一下关于",
                "一下",
                "关于",
                "有关",
                "那一份",
                "那份",
                "一份",
                "这份",
                "记录了",
                "含有",
                "把",
            ],
        )
        .unwrap_or(target)
    } else {
        target
    };
    let target = target.trim_end_matches(['，', ',', ' ']);
    let target = if verb.is_some() {
        target.strip_suffix("吗").unwrap_or(target).trim_end()
    } else {
        target
    };
    let (name, exclude) = target.split_once(['，', ',']).unwrap_or((target, ""));
    let name = name.trim();
    let name = unquote(name).unwrap_or(name);
    if name.is_empty()
        || [
            "阅读",
            "解读",
            "归纳",
            "整理",
            "分析一下",
            "不要找",
            "不用找",
            "别找",
            "不想找",
            "不要打开",
            "不要搜索",
            "不需要找",
            "不需要打开",
            "解释",
            "翻译",
            "概括",
            "总结",
            "对比",
            "比较",
            "提取",
            "算出",
            "告诉我",
            "几天",
            "几个",
            "金额是",
            "是否",
            "多少",
            "为什么",
            "如何",
            "怎么",
            "哪些",
            "谁",
            "删除",
            "修改",
            "什么时候",
            "什么时间",
            "哪一天",
        ]
        .iter()
        .any(|w| q.contains(w))
    {
        return None;
    }
    if !exclude.is_empty() && front(exclude.trim(), &["排除", "不要", "不含", "不包括"]).is_none()
    {
        return None;
    }
    let explicit_title = filename(name)
        && (verb.is_some()
            || explicit.is_some()
            || tail.is_some()
            || (prefix.is_none() && !name.contains(['，', ',', '：', ':', '？', '?', '/', '\\'])));
    if !explicit_title && explicit.is_none() && tail.is_none() && verb.is_none() {
        return None;
    }
    let location =
        if verb.is_some() { back(name, &["在哪儿", "在哪里", "在哪"]) } else { None };
    let name = location.unwrap_or(name);
    let form = back(
        name,
        &["相关的文档", "相关的文件", "相关资料", "的文档", "的文件", "的资料", "的表格", "的表"],
    );
    let name = form.unwrap_or(name);
    let extra = [
        "决算表",
        "预算书",
        "策划书",
        "任务书",
        "投标书",
        "标书",
        "报价单",
        "合同书",
        "明细",
        "标准",
        "调查结果",
        "补货单",
        "核对单",
        "申请材料",
        "征求意见稿",
        "意见稿",
        "确认书",
        "告知书",
        "账单",
        "函件",
        "时刻表",
        "续签件",
        "一览表",
        "通知书",
        "签收单",
        "盘点表",
        "统计表",
        "工作簿",
        "说明书",
        "工作总结",
        "培训课件",
        "审批稿",
        "批复稿",
        "决算单",
        "分析报告",
        "附件",
    ]
    .iter()
    .any(|n| name.ends_with(n));
    let direct = explicit_title || explicit.is_some() || form.is_some() || extra || tail.is_some();
    let frame = if direct { "找文件，" } else { "找" };
    let excl = if exclude.is_empty() { String::new() } else { format!("，{exclude}") };
    let plan = finding::Plan::new(&format!("{frame}{name}{excl}"), false, year);
    (plan.files && plan.active()).then_some(plan)
}

pub(super) fn route(q: &str, trace: bool, year: Option<i64>) -> (finding::Plan, bool) {
    if trace {
        return (finding::Plan::new(q, true, year), true);
    }
    if let Some(needle) = source(q) {
        return (finding::Plan::new(needle, true, year), true);
    }
    let mut plan = document(q, year).unwrap_or_else(|| finding::Plan::new(q, false, year));
    plan.expand_amount();
    (plan, false)
}

/// A conservative, one-field question. The searchable subject still includes
/// the business year and the entity. Do not collapse a comparison into a fact.
pub(super) struct Field {
    pub query: String,
    units: &'static [&'static str],
    requested: String,
}
impl Field {
    pub fn parse(question: &str) -> Option<Self> {
        if policy::multi(question) {
            return None;
        }
        let q = polite(question);
        let q =
            front(q, &["帮我查一下", "帮我查查", "帮我查", "查一下", "查查", "我想知道", "告诉我"])
                .unwrap_or(q);
        let (head, tail) = q.split_once("多少").or_else(|| q.split_once('几'))?;
        let field = back(head, &["为", "是", "有"]).unwrap_or(head);
        // A total is accepted only when the source itself says 总计.
        let unit_field = field.strip_suffix("总计").unwrap_or(field);
        if field.chars().count() < 4
            || field.chars().count() > 72
            || field.chars().any(|c| !c.is_alphanumeric() && !matches!(c, ' ' | '－' | '-' | '_'))
            || [
                "多少",
                "比较",
                "变化",
                "增加",
                "增长",
                "减少",
                "涨幅",
                "换算",
                "计算",
                "差额",
                "估算",
                "是否",
                "如果",
                "大约",
                "为什么",
                "以及",
                "和",
                "与",
                "或者",
                "最高",
                "最低",
                "最大",
                "最小",
                "最新",
                "哪些",
                "所有",
                "汇总",
                "累计",
                "一共",
                "总共",
                "求和",
                "合计",
                "分析",
                "预计",
            ]
            .iter()
            .any(|s| field.contains(s))
        {
            return None;
        }
        let ends = |s: &[&str]| s.iter().any(|p| unit_field.ends_with(p));
        let units: &'static [&'static str] = if ends(&[
            "预算",
            "经费",
            "金额",
            "投资",
            "保证金",
            "总额",
            "费用",
            "成本",
            "总价",
            "单价",
            "报价",
            "支出",
            "收入",
            "货款",
            "造价",
            "补贴",
            "租金",
            "报销额",
            "发票金额",
        ]) {
            &["亿元", "万元", "元"]
        } else if ends(&["人数", "到场", "参会", "出席", "人员", "人次"]) {
            &["人次", "人", "名"]
        } else if ends(&["工期", "期限", "周期", "时长", "天数"]) {
            &["个工作日", "个自然日", "工作日", "自然日", "天", "个月", "小时", "分钟"]
        } else if ends(&["数量", "台数", "套数", "台次", "次数", "份数", "项数"]) {
            &["台次", "台", "套", "辆", "项", "次", "份", "件", "个"]
        } else if ends(&["比例", "占比", "税率", "完成率", "合格率", "覆盖率"]) {
            &["%", "％"]
        } else {
            return None;
        };
        let requested = if tail == "钱" && units.contains(&"元") { "" } else { tail.trim() };
        if !requested.is_empty() && !units.contains(&requested) {
            return None;
        }
        Some(Self { query: field.into(), units, requested: requested.into() })
    }

    fn value(&self, text: &str) -> Option<String> {
        let text =
            front(text, &["总计为", "合计为", "总计", "合计", "共计", "为", "是", "共", "：", ":"])
                .unwrap_or(text);
        let unit = self.units.iter().find(|u| text.ends_with(**u))?;
        if !self.requested.is_empty() && *unit != self.requested {
            return None;
        }
        let number = text.strip_suffix(unit)?.trim();
        let raw = number.strip_prefix(['-', '−', '+']).unwrap_or(number);
        let (whole, decimal) = raw.split_once('.').unwrap_or((raw, "0"));
        if whole.is_empty() || decimal.is_empty() || !decimal.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let mut groups = whole.split(',');
        let first = groups.next()?;
        if first.is_empty()
            || (whole.contains(',') && first.len() > 3)
            || !first.bytes().all(|b| b.is_ascii_digit())
            || !groups.all(|g| g.len() == 3 && g.bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
        Some(format!("{}{}", number.replace(',', "").replace('−', "-"), unit))
    }
}

pub(super) enum Selection {
    Excerpt { quote: String, hit: usize, start: usize, end: usize },
    Conflict,
    None,
}

pub(super) fn extract(field: &Field, question: &str, hits: &[Value]) -> Selection {
    let key = field.query.replace('的', "");
    // Permit a year in the heading only for a complete, unambiguous
    // subject in this same passage. Never remove an identifier or period.
    let dated = key.split_once('年').and_then(|(year, rest)| {
        let rest = rest.strip_prefix('度').unwrap_or(rest).trim_start();
        (year.len() == 4 && year.bytes().all(|c| c.is_ascii_digit()) &&
            rest.chars().count() >= 4).then_some((year, rest))
    });
    let mut candidate = Selection::None;
    let mut seen = None;
    // The trace pool is deliberately bounded. When it fills, competing
    // copies may be missing; show all collected passages but no single pick.
    let mut uncertain = hits.len() >= 12;
    for (n, hit) in hits.iter().enumerate() {
        if matches!(hit["matchKind"].as_str(), Some("title"|"related")) || hit["adjacent"] == true {
            continue;
        }
        let text = hit["text"].as_str().unwrap_or_default();
        let title = hit["name"].as_str().unwrap_or_default();
        let ocr = hit["loc"].as_str().is_some_and(|v| v.contains("OCR"));
        let provisional = [
            "审批稿", "草稿", "初稿", "草案", "征求意见", "讨论稿", "作废", "废止", "已失效",
            "未批准", "待审批", "旧版", "模板", "样例", "已撤销", "尚未批准", "待确认",
            "估算", "仅供参考", "未获批", "未生效", "暂定", "已被替代", "撤回", "不再执行",
        ].iter().any(|s| title.contains(s) || text.contains(s));
        let mut cursor = hit["offset"].as_u64().unwrap_or(0) as usize;
        let mut clipped = cursor > 0;
        for fragment in text.split_inclusive(['。', '！', '？', '\n', '；', ';']) {
            let partial = clipped;
            clipped = false;
            let start = cursor + fragment.chars().take_while(|c| c.is_whitespace()).count();
            cursor += fragment.chars().count();
            let sentence = fragment.trim_end_matches(['。', '\n', '；', ';']).trim();
            let compact = sentence.replace('的', "");
            let prefix = if compact.starts_with(&key) {
                key.as_str()
            } else if let Some((year, bare)) = dated {
                if !compact.starts_with(bare) || !text.contains(&format!("{year}年"))
                    || !title.contains(year) {
                    continue;
                }
                bare
            } else if let Some((year, rest)) = compact.split_once('年') {
                // Include the year in the verbatim quotation. Distinct years
                // must still compete, never silently choose the newest one.
                let rest = rest.strip_prefix('度').unwrap_or(rest).trim_start();
                if year.trim().len() != 4 || !year.trim().bytes().all(|c| c.is_ascii_digit())
                    || !rest.starts_with(&key) { continue; }
                &compact[..compact.len() - rest.len() + key.len()]
            } else {
                continue;
            };
            // Ignore a standalone heading, but only when it cannot itself
            // be mistaken for a quantity, qualifier or negation.
            let suffix = compact[prefix.len()..].trim();
            if matches!(suffix,""|"初稿"|"审批稿"|"定稿"|"草稿"|"正式稿"|"决算单"|"批复稿") {
                continue;
            }
            if partial || (!fragment.ends_with(['。', '\n', '；', ';']) && text.chars().count() >= 240)
                || ocr || !policy::aligned(question, sentence, hit)
                || sentence.chars().count() > 112
            {
                uncertain = true;
                continue;
            }
            // A draft can warn about differing values, never supply a direct
            // quote. Preserve spaces between digits and in entity identifiers.
            let offset = sentence.char_indices().filter(|(_, c)| *c != '的')
                .nth(prefix.chars().count()).map(|(pos, _)| pos);
            let Some(value) = offset.and_then(|i| field.value(sentence[i..].trim_start())) else {
                uncertain = true;
                continue;
            };
            if let Some(prev) = &seen {
                if prev != &value { return Selection::Conflict; }
            } else {
                seen = Some(value);
            }
            if provisional {
                uncertain = true;
            } else if matches!(candidate, Selection::None) {
                candidate = Selection::Excerpt {
                    quote: format!("{sentence} [{idx}]", idx = n + 1),
                    hit:n, start, end:start + sentence.chars().count(),
                };
            }
        }
    }
    if uncertain { Selection::None } else { candidate }
}

#[cfg(test)]
mod tests;
