//! Interpret only unambiguous local file requests and single calendar years.
//! A file's modification time is never taken as its business year.
use super::*;
pub(super) mod calendar;
pub(super) mod amounts;

pub(super) struct Plan {
    pub amount: Option<(amounts::Amount, String)>,
    pub files: bool,
    pub question: String,
    pub topic: String,
    pub year: Option<String>,
    pub when: String,
    parts: Vec<String>,
    pub modified: bool,
    avoid: String,
}
fn tidy(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}
fn cut<'a>(s: &'a str, words: &[&str], left: bool) -> &'a str {
    words
        .iter()
        .find_map(|&w| {
            if left {
                s.strip_prefix(w)
            } else {
                s.strip_suffix(w)
            }
        })
        .unwrap_or(s)
        .trim()
}
fn years(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (i, c) in s.char_indices() {
        if !matches!(c, '1' | '2') || i > 0 && s.as_bytes()[i - 1].is_ascii_digit() {
            continue;
        }
        let Some(v) = s.get(i..i + 4) else { continue };
        if !v.bytes().all(|b| b.is_ascii_digit()) || !("1900"..="2199").contains(&v) {
            continue;
        }
        let tail = s[i + 4..].trim_start();
        if tail.starts_with(|c: char| c.is_ascii_digit())
            || [
                "万元", "元", "人", "天", "台", "件", "项", "吨", "%", "个", "辆", "米", "小时",
                "万", "份", "次", "套",
            ]
            .iter()
            .any(|u| tail.starts_with(u))
        {
            continue;
        }
        // Ignore decimal amounts and comma-separated quantities.
        if tail.starts_with(['.', ','])
            && tail.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
            && !tail.contains(['年', '月', '日'])
        {
            continue;
        }
        if !out.iter().any(|y| y == v) {
            out.push(v.to_owned())
        }
    }
    out
}
// Use high-precision vocabulary pairs only as *additional* evidence after
// the subject and business period already agree. Never rewrite a quotation.
fn shared_measure(topic: &str, body: &str) -> bool {
    [
        &["售出", "卖出", "已售", "销量", "销售量"][..],
        &["支出", "花费", "开支", "实付"],
        &["营收", "营业收入", "营业额"],
        &["出席", "参会", "到会", "实到"],
        &["交付日期", "交货时间", "交付时间"],
        &["到期日", "截止日", "截止时间"],
        &["签约额", "合同金额", "合同总价"],
        &["获批", "批复", "核准", "核定"],
    ].iter().any(|group| {
        group.iter().any(|w| topic.contains(w)) && group.iter().any(|w| body.contains(w))
    })
}

impl Plan {
    pub fn new(q: &str, trace: bool, current: Option<i64>) -> Self {
        let mut p = Self {
            amount: None,
            files: false,
            question: q.to_owned(),
            topic: q.to_owned(),
            year: None,
            when: String::new(),
            parts: Vec::new(),
            modified: false,
            avoid: String::new(),
        };
        if trace {
            return p;
        }
        let resolved_clock = calendar::resolve(q, current, math::current_month());
        let q = resolved_clock.as_str();
        if q != p.question {
            p.question = q.to_owned();
            if let Some((start, _)) = q.split_once('年') {
                if let Some(y) = start
                    .get(start.len().saturating_sub(4)..)
                    .filter(|y| y.len() == 4 && y.bytes().all(|c| c.is_ascii_digit()))
                {
                    p.when = format!("按{y}年查找。");
                }
            }
        }
        let clean = q
            .trim_end_matches(['。', '？', '?', '！', '!', '吧', '呢'])
            .trim();
        let clean = cut(clean, &["麻烦你", "麻烦", "请问", "请"], true);
        let (clean, except) = clean
            .split_once(['，', ','])
            .and_then(|(a, b)| {
                let b = b.trim();
                let term = cut(b, &["排除", "不要", "不含", "不包括"], true);
                (term != b && !term.is_empty()).then_some((a.trim(), term))
            })
            .unwrap_or((clean, ""));
        let target = cut(
            clean,
            &[
                "找文件，",
                "查文件，",
                "找文件,",
                "查文件,",
                "定位文件，",
                "搜文件，",
                "找文档，",
                "帮我定位一下",
                "帮我定位",
                "我在找",
                "我需要",
                "我要看",
                "我想打开",
                "想打开",
                "想查找",
                "哪里能找到",
                "能找到",
                "定位一下",
                "定位",
                "帮忙搜一下",
                "帮忙搜",
                "帮忙找一下",
                "帮忙找",
                "帮找",
                "帮查一下",
                "搜下",
                "搜搜",
                "调出",
                "翻出",
                "哪一份是",
                "哪份是",
                "之前存过",
                "之前存的",
                "翻一下",
                "查看",
                "把",
                "帮忙查一下",
                "帮我搜一下",
                "帮我查一查",
                "帮我查查",
                "帮我搜搜",
                "帮忙找一下",
                "帮我查找一下",
                "我想查找",
                "我想找",
                "我想看",
                "帮我找找",
                "查一查",
                "查查",
                "搜一下",
                "帮忙查",
                "帮我查一下",
                "查一下",
                "给我",
                "帮我找一下",
                "帮我查找",
                "帮我找出",
                "帮我找到",
                "帮我找",
                "给我找",
                "找一下",
                "查找一下",
                "查找",
                "找出",
                "找到",
                "找我",
                "找",
                "搜索一下",
                "搜索",
                "列出",
                "打开",
            ],
            true,
        );
        let loc = cut(
            target,
            &[
                "在哪个文件里",
                "是哪个文件",
                "存在哪个文档",
                "请定位文件",
                "请定位文档",
                "帮我定位文件",
                "帮我定位文档",
                "能帮我找到吗",
                "帮忙搜一下",
                "帮我搜一下",
                "帮忙找出来",
                "帮我定位",
                "帮忙定位",
                "请定位",
                "帮我找出来",
                "帮我翻一下",
                "能调出来吗",
                "调出来",
                "搜出来看看",
                "我找不到了",
                "存哪儿了",
                "放哪了",
                "找给我",
                "有吗",
                "保存在哪里",
                "在哪个文档里",
                "在哪份文件里",
                "是哪份",
                "在哪个文档",
                "找出来",
                "找出来给我",
                "存放在哪里",
                "在哪个文件夹",
                "放在哪里",
                "在哪里",
                "在哪儿",
                "在哪",
                "的路径",
                "的位置",
            ],
            false,
        );
        let loc = loc.trim_end_matches(['，', ',', ' ']);
        let noun = cut(
            loc,
            &[
                "这份文档",
                "那份文档",
                "这份资料",
                "这份文件",
                "那份文件",
                "的文件",
                "的文档",
                "的资料",
                "文件",
                "文档",
                "资料",
                "附件",
            ],
            false,
        );
        let asks_fact = [
            "几人",
            "几月",
            "几日",
            "几号",
            "几次",
            "谁",
            "为什么",
            "解读",
            "提取",
            "请引用",
            "分别引用",
            "并引用",
            "给出出处",
            "标明来源",
            "比较",
            "翻译",
            "删除",
            "修改为",
            "金额是",
            "地址是",
            "反馈问题",
            "哪一页",
            "来源于",
            "不要找",
            "不用找",
            "不要打开",
            "不需要找",
            "不想找",
            "概括",
            "列出各",
            "分别列出",
            "到期日",
            "的原因",
            "解答",
            "计算结果",
            "定价是",
            "地址在哪",
            "如何执行",
            "各是多少",
            "多少",
            "几天",
            "几个",
            "何时",
            "哪天",
            "是谁",
            "是什么",
            "如何",
            "怎么",
            "是否",
            "为何",
            "说明一下",
            "分析",
            "列出要求",
            "总结",
            "对比",
            "有哪些要求",
            "在哪一页",
            "的内容",
            "文件里写",
            "文件中写",
            "文档里写",
            "文件中提到",
            "文档中提到",
            "填写的地点",
        ]
        .iter()
        .any(|t| clean.contains(t));
        let document = [
            "记录",
            "公告",
            "终稿",
            "回执",
            "清册",
            "排班表",
            "分配表",
            "报名表",
            "节目单",
            "顺序表",
            "名单",
            "公示",
            "日报",
            "月报",
            "年报",
            "周报",
            "财报",
            "申请单",
            "须知",
            "流程",
            "规范",
            "交接单",
            "对账单",
            "确认单",
            "签收单",
            "验收单",
            "日程表",
            "统计表",
            "纪要",
            "流程图",
            "批复",
            "确认函",
            "安排",
            "底单",
            "证明",
            "公函",
            "材料",
            "对照表",
            "目录",
            "明细表",
            "图纸",
            "操作规程",
            "英文版",
            "中文版",
            "指引",
            "报表",
            "预算表",
            "清单",
            "汇总表",
            "会议纪要",
            "报告",
            "方案",
            "通知",
            "合同",
            "台账",
            "发票",
            "协议",
            "表格",
            "申请表",
            "登记表",
            "凭证",
            "细则",
            "办法",
            "签到表",
            "记录表",
            "结算单",
            "最终版",
            "正式版",
            "草稿",
            "修订版",
            "初稿",
            "制度",
            "手册",
            "日志",
        ]
        .iter()
        .any(|s| noun.ends_with(s))
            || noun.rsplit_once('.').is_some_and(|(_, ext)| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "pdf" | "doc" | "docx" | "txt" | "xlsx" | "xls" | "ppt" | "pptx" | "md" | "ofd"
                )
            });
        let explicit = [
            "找文件，",
            "查文件，",
            "找文件,",
            "查文件,",
            "定位文件，",
            "搜文件，",
            "找文档，",
        ]
        .iter()
        .any(|s| clean.starts_with(s))
            || [
                "在哪个文件里",
                "在哪份文件里",
                "存在哪个文档",
                "是哪个文件",
                "请定位文件",
                "请定位文档",
                "帮我定位文件",
                "帮我定位文档",
            ]
            .iter()
            .any(|s| clean.ends_with(s));
        p.files = !asks_fact
            && (explicit
                || loc != target
                    && (document
                        || noun != loc
                        || target.ends_with("找出来")
                        || target.ends_with("文档里"))
                || target != clean && (noun != loc || document));
        if p.files {
            p.avoid = except.to_ascii_lowercase();
        }
        let mut topic = if p.files { noun } else { clean };
        if p.files {
            topic = cut(
                topic,
                &[
                    "一下我的",
                    "一下",
                    "我的",
                    "我",
                    "一份",
                    "那份",
                    "这份",
                    "把",
                    "记录了",
                    "包含",
                    "规定了",
                    "规定",
                ],
                true,
            )
        }
        let rel = [
            ("上一年度", -1),
            ("上年度", -1),
            ("上年", -1),
            ("去年度", -1),
            ("去年", -1),
            ("前年", -2),
            ("本年度", 0),
            ("今年", 0),
            ("明年", 1),
            ("下年度", 1),
        ];
        let mut resolved = topic.to_owned();
        let mut replacements = Vec::new();
        if let Some(now) = current {
            for (name, offset) in rel {
                if resolved.contains(name) {
                    let value = format!("{}年", now + offset);
                    resolved = resolved.replace(name, &value);
                    replacements.push((name, value));
                }
            }
        }
        let mut year = years(&resolved);
        year.retain(|yr| {
            resolved.match_indices(yr).any(|(i, _)| {
                let start = &resolved[..i];
                let tail = resolved[i + 4..].trim_start();
                tail.starts_with('年')
                    || p.files
                        && !start.trim_end().ends_with(|c: char| {
                            c.is_ascii_alphanumeric() || matches!(c, '-' | '号' | '码' | '第')
                        })
                        && !tail.starts_with(['-', '/'])
            })
        });
        if year.len() == 1 {
            for (name, val) in replacements {
                p.question = p.question.replace(name, &val);
                p.when = format!("按{val}查找。");
            }
            let yr = &year[0];
            resolved = resolved
                .replace(&format!("{yr} 年"), &format!("{yr}年"))
                .replace(&format!("{yr}年度"), " ")
                .replace(&format!("{yr}年"), " ")
                .replace(yr, " ");
            if p.files
                && [
                    "修改过",
                    "修改的",
                    "更新过",
                    "更新的",
                    "编辑过",
                    "编辑的",
                    "改过的",
                ]
                .iter()
                .any(|t| resolved.contains(t))
            {
                p.modified = true;
                for t in [
                    "修改过的",
                    "修改过",
                    "修改的",
                    "更新过的",
                    "更新过",
                    "更新的",
                    "编辑过的",
                    "编辑过",
                    "编辑的",
                    "改过的",
                ] {
                    resolved = resolved.replace(t, " ")
                }
                p.when = format!("按{yr}年的修改时间查找。");
            }
            p.year = Some(yr.clone())
        } else {
            // Preserve both absolute periods for comparisons, without pinning
            // retrieval to just one of the years.
            if year.len() > 1 {
                for (name, val) in replacements {
                    p.question = p.question.replace(name, &val);
                }
            }
            resolved = topic.to_string();
        }
        if p.files || p.year.is_some() {
            let topic = cut(
                resolved.trim(),
                &[
                    "总计是多少",
                    "合计是多少",
                    "总计多少",
                    "合计多少",
                    "一共是多少",
                    "总共是多少",
                    "是多少钱",
                    "是多少",
                    "有多少",
                    "多少",
                    "是几天",
                    "是什么",
                    "在哪里",
                    "是哪天",
                    "是谁",
                    "为多少",
                    "何时",
                    "几天",
                    "多少钱",
                ],
                false,
            );
            let topic = topic.trim_matches('的').trim();
            let topic = if p.files {
                cut(
                    topic,
                    &["那份", "这份", "一份", "那张", "那本", "我的"],
                    true,
                )
            } else {
                topic
            };
            let text = tidy(topic);
            if text.is_empty() {
                p.files = false;
                return p;
            }
            p.topic = if p.files {
                topic.replace('的', "").replace(" ", "")
            } else {
                topic.to_owned()
            };
            p.parts = store::terms(&p.topic, true);
            p.parts
                .retain(|t| !matches!(t.as_str(), "我" | "的" | "了" | "请问"));
        }
        p
    }
    pub fn active(&self) -> bool {
        !self.parts.is_empty() && (self.files || self.year.is_some() || self.amount.is_some())
    }
    pub fn query(&self) -> String {
        if self.active() && !self.modified {
            format!(
                "{} {}",
                self.year.as_deref().unwrap_or_default(),
                self.topic
            )
            .trim()
            .to_owned()
        } else {
            if self.modified {
                self.topic.clone()
            } else {
                self.question.clone()
            }
        }
    }
    pub fn title_key(&self) -> Option<String> {
        if !self.active() {
            return None;
        }
        let key = tidy(&self.topic);
        let start = key.chars().take(2).collect::<String>();
        (start.chars().count() == 2 && self.parts.len() <= 16).then_some(start)
    }
    fn strength(&self, s: &str) -> usize {
        let t = tidy(s);
        let t = if self.files { t.replace('的', "") } else { t };
        if t.contains(&tidy(&self.topic)) {
            return 3;
        }
        let n = self.parts.iter().filter(|w| t.contains(w.as_str())).count();
        if n > 0 && n == self.parts.len() {
            return 2;
        }
        if n >= 2 && n * 2 >= self.parts.len() {
            return 1;
        }
        0
    }
    pub fn title_ok(&self, name: &str) -> bool {
        let title_years = years(name);
        self.strength(name) >= 2
            && (self.modified
                || self
                    .year
                    .as_ref()
                    .is_none_or(|y| title_years.is_empty() || title_years.contains(y)))
    }
    pub fn score(&self, h: &Value) -> Option<usize> {
        if !self.active() {
            return Some(0);
        }
        let normalized_name = calendar::canon(h["name"].as_str()?);
        let normalized_body = calendar::canon(h["text"].as_str()?);
        let name = normalized_name.as_str();
        let body = normalized_body.as_str();
        let mut bonus = match &self.amount {
            Some((intent, subject)) => intent.weight(subject, h)?,
            None => 0,
        };
        if self.files {
            if !self.avoid.is_empty() && name.to_ascii_lowercase().contains(&self.avoid) {
                return None;
            }
            // A different form in the same project is a poor file match.
            for specific in ["审批稿", "批复稿", "初稿", "决算单"] {
                if self.topic.ends_with(specific) && !name.contains(specific)
                    && !body.contains(specific) { return None; }
            }
            if self.topic.ends_with("预算") && !name.contains("预算") && !body.contains("预算")
                && (name.contains("决算") || body.contains("实际支出")) { return None; }
        }
        if let Some(y) = self.year.as_ref().filter(|_| !self.modified) {
            let a = years(name);
            let mut b = years(body);
            b.retain(|v| {
                body.match_indices(v).any(|(at, _)| {
                    let lead = &body[..at];
                    let tail = body[at + 4..].trim_start();
                    if lead.trim_end().ends_with(['号', '码', '第']) {
                        return false;
                    }
                    tail.starts_with('年')
                        || tail.starts_with(['-', '/', '.'])
                            && tail.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
                })
            });
            let directory = self.files
                && h["path"]
                    .as_str()
                    .and_then(|s| Path::new(s).parent())
                    .is_some_and(|parent| {
                        parent
                            .ancestors()
                            .take(4)
                            .filter_map(|p| p.file_name()?.to_str())
                            .any(|s| s.trim_end_matches("年度").trim_end_matches('年') == y)
                    });
            if !a.contains(y) && !b.contains(y) && !directory {
                return None;
            }
            if !a.is_empty() && !a.contains(y) || !b.is_empty() && !b.contains(y) {
                return None;
            }
            // A matching year must not promote a conflicting quarter.
            for marks in [
                ["一季度", "1季度"],
                ["二季度", "2季度"],
                ["三季度", "3季度"],
                ["四季度", "4季度"],
            ] {
                if marks.iter().any(|part| self.topic.contains(part)) {
                    if marks
                        .iter()
                        .any(|part| name.contains(part) || body.contains(part))
                    {
                        bonus += 90;
                    } else if name.contains("季度") || body.contains("季度") {
                        return None;
                    }
                }
            }
            bonus += usize::from(a.contains(y)) * 60 + usize::from(b.contains(y)) * 28;
        }
        // In dated reports, a specific heading shared with the question
        // distinguishes e.g. two branches using the same report template.
        // Never reward calendar digits alone or a general report suffix.
        let heading = name
            .trim_start_matches(|c: char| {
                !('\u{3400}'..='\u{9fff}').contains(&c) || matches!(c, '年' | '度' | '月' | '日')
            })
            .chars()
            .take_while(|c| ('\u{3400}'..='\u{9fff}').contains(c))
            .take(4)
            .collect::<String>();
        let named = heading.chars().count() == 4 && tidy(&self.topic).contains(&heading);
        if named && !self.files && self.year.is_some() {
            bonus += 260;
        }
        let title = self.strength(name);
        let text = self.strength(body);
        if self.files
            && title < 2
            && text == 0
            && self
                .parts
                .iter()
                .filter(|w| {
                    w.chars().count() >= 2 && body.to_ascii_lowercase().contains(w.as_str())
                })
                .count()
                < 2
        {
            return None;
        }
        // The year and a generic word (for example “total”) are not
        // sufficient to transfer a figure from a different subject.
        if !self.files && self.year.is_some() && title == 0 && text == 0 {
            // Long natural questions often carry more paraphrasing than title
            // tokens. Recover an exact subject shared with the title and body,
            // excluding calendar words and generic headings before counting.
            if !named {
                return None;
            }
            let mut remaining = tidy(&self.topic).replace(&heading, " ");
            let mut body = tidy(body);
            for mark in [
                "第一季度",
                "第二季度",
                "第三季度",
                "第四季度",
                "年度",
                "总计",
                "合计",
                "统计期",
                "是多少",
                "一共",
                "今年",
                "去年",
                "实际",
                "多少",
                "时间",
                "最终",
            ] {
                remaining = remaining.replace(mark, " ");
                body = body.replace(mark, " ");
            }
            // An organisation's name alone cannot justify an unrelated
            // value. Require at least one additional subject token.
            if !body.contains(&heading)
                || !shared_measure(&remaining, &body) && !store::terms(&remaining, true).iter().any(|w| {
                    w.chars().count() >= 2
                        && w.chars().all(|c| ('\u{3400}'..='\u{9fff}').contains(&c))
                        && !matches!(
                            w.as_str(),
                            "的文"
                                | "了多"
                                | "去年"
                                | "多少"
                                | "目前"
                                | "季度"
                                | "月报"
                                | "报告"
                                | "查找"
                                | "资料"
                        )
                        && !heading.contains(w)
                        && body.contains(w)
                })
            {
                return None;
            }
            bonus += 40;
        }
        Some(
            bonus
                + if self.files {
                    title * 450 + text * 80
                } else {
                    title * 90 + text * 160
                },
        )
    }
}
#[test]
fn local_intent() {
    for query in [
        "找我去年会议预算文件",
        "帮我找一下去年的会议预算文档",
        "去年会议预算文件在哪？",
        "请查找2025年度会议预算资料",
    ] {
        let p = Plan::new(query, false, Some(2026));
        assert!(p.files);
        assert_eq!(p.query(), "2025 会议预算");
        assert!(p.title_ok("2025年会议预算.xlsx"));
        assert!(p
            .score(&json!({"name":"2026会议预算","text":"会议预算"}))
            .is_none());
        assert!(p
            .score(&json!({"name":"2025会议预算","text":"总计 2026 元"}))
            .is_some());
    }
    for q in [
        "去年预算文件金额是多少？",
        "怎么找去年会议预算文件",
        "2025年合同是多少元",
        "项目预算 2025 元",
        "请问会议预算是多少？",
        "找出甲项目验收期限是几天？",
    ] {
        assert!(!Plan::new(q, false, Some(2026)).files)
    }
    assert_eq!(
        Plan::new("前年会议预算多少？", false, Some(2027))
            .year
            .as_deref(),
        Some("2025")
    );
    assert!(!Plan::new("去年和今年的对比", false, Some(2026)).active());
    assert!(!Plan::new("找我去年会议预算文件", true, Some(2026)).active());
    assert!(!Plan::new("预算为 2025 元", false, Some(2026)).active());
    for request in [
        "合同编号 JS-2025-001 是什么",
        "预算 2025 元",
        "编号 2025 对应的项目",
        "限额 2025.30 元",
    ] {
        assert!(!Plan::new(request, false, Some(2026)).active())
    }
    assert!(Plan::new("找去年修改的设备清单", false, Some(2026)).modified);
    assert!(!Plan::new("查找培训文件里写的上课地点在哪里？", false, Some(2026)).files);
    let p = Plan::new("找去年合同文件", false, Some(2026));
    assert!(p
        .score(&json!({"name":"合同文本.txt","text":"合同编号 2025。签订日期 2026年1月。"}))
        .is_none());
}

#[test]
fn time_alone_does_not_prove_a_fact() {
    let p = Plan::new("2025年材料台账总计多少？", false, Some(2026));
    assert!(p.title_ok("2025年材料台账.txt"));
    assert!(p
        .score(&json!({"name":"2025年会议预算.txt","text":"2025年会议预算总计 28000 元。"}))
        .is_none());
}

#[test]
fn request_and_quarter() {
    let p = Plan::new("请帮我查查去年二季度的培训资料", false, Some(2026));
    assert!(p.files);
    assert!(p
        .score(&json!({"name":"归档.txt","text":"2025年第二季度培训工作。"}))
        .is_some());
    assert!(p
        .score(&json!({"name":"归档.txt","text":"2025年第三季度培训工作。"}))
        .is_none());
}
