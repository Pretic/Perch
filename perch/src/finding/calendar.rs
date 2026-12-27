//! Normalize calendar tokens for matching only. Never change stored text, source offsets
//! or the amounts and signed identifiers checked at answer time.
fn has(s: &str, words: &[&str]) -> bool {
    words.iter().any(|w| s.contains(w))
}
fn ends(s: &str, words: &[&str]) -> bool {
    words.iter().any(|w| s.ends_with(w))
}
fn number_len(s: &str) -> usize {
    s.bytes().take_while(|x| x.is_ascii_digit()).count()
}
fn legal_end(s: &str) -> bool {
    if s.starts_with(['-', '/', '.']) && s.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
        return false;
    }
    !s.starts_with(|c: char| {
        c.is_ascii_alphanumeric()
            || matches!(
                c,
                '%' | '‰'
                    | '％'
                    | '万'
                    | '元'
                    | '吨'
                    | '亿'
                    | '米'
                    | '人'
                    | '件'
                    | '台'
                    | '千'
                    | '个'
                    | '天'
            )
    })
}
fn legal_start(s: &str) -> bool {
    let t = s.trim_end_matches([' ', '：', ':', '#', '_']);
    !s.ends_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '−' | '/' | '.'))
        && !ends(
            t,
            &[
                "单号", "编号", "编码", "图号", "型号", "票号", "序号", "代码", "订单", "金额",
                "批次", "档号", "条码", "文号", "标号", "第",
            ],
        )
}
// Convert only bounded, calendar-valid dates. Do not reinterpret amounts or
// the numeric pieces of part numbers. Preserve the sign of numeric quantities.
fn read_date(t: &str) -> Option<(usize, String)> {
    if number_len(t) != 4 {
        return None;
    }
    let y = t[..4].parse::<u32>().ok()?;
    if !(1900..=2199).contains(&y) {
        return None;
    }
    let sep = *t.as_bytes().get(4)?;
    if !matches!(sep, b'/' | b'.' | b'-') {
        return None;
    }
    let n = number_len(&t[5..]);
    if !(1..=2).contains(&n) {
        return None;
    }
    let month = t[5..5 + n].parse::<u32>().ok()?;
    if !(1..=12).contains(&month) {
        return None;
    }
    let mut len = 5 + n;
    let mut out = format!("{y}年{month}月");
    if t.as_bytes().get(len) == Some(&sep)
        && t.as_bytes().get(len + 1).is_some_and(u8::is_ascii_digit)
    {
        let start = len + 1;
        let day_len = number_len(&t[start..]);
        if !(1..=2).contains(&day_len) {
            return None;
        }
        len = start + day_len;
        let d = t[start..len].parse::<u32>().ok()?;
        let max = match month {
            2 if y % 400 == 0 || (y % 4 == 0 && y % 100 != 0) => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        if d == 0 || d > max {
            return None;
        }
        out.push_str(&format!("{d}日"));
    } else if sep == b'.' && n != 2 {
        return None;
    } // avoid decimal values
    if !legal_end(&t[len..]) {
        return None;
    }
    Some((len, out))
}
pub(crate) fn canon(s: &str) -> String {
    let mut i = 0;
    let mut out = String::new();
    while i < s.len() {
        let rest = &s[i..];
        let lead = &s[..i];
        if matches!(rest.as_bytes()[0], b'1' | b'2' | b'q' | b'Q') && legal_start(lead) {
            if let Some((n, date)) = read_date(rest) {
                out.push_str(&date);
                i += n;
                continue;
            }
            if matches!(rest.as_bytes()[0], b'Q' | b'q')
                && (lead.ends_with('年') || has(lead, &["季度", "季报", "统计期", "季度报表"]))
            {
                if let Some(&n @ b'1'..=b'4') = rest.as_bytes().get(1) {
                    if legal_end(&rest[2..]) {
                        out.push_str(
                            ["第一季度", "第二季度", "第三季度", "第四季度"][(n - b'1') as usize],
                        );
                        i += 2;
                        continue;
                    }
                }
            }
        }
        // "2025年06月" and "2025年6月" must compare equally.
        if rest.starts_with('0')
            && !lead.ends_with(|c: char| c.is_ascii_digit())
            && rest
                .as_bytes()
                .get(1)
                .is_some_and(|n| matches!(n, b'1'..=b'9'))
            && rest[2..].starts_with(['月', '日'])
        {
            i += 1;
            continue;
        }
        let ch = rest.chars().next().unwrap();
        i += ch.len_utf8();
        out.push(ch);
    }
    out
}

// A question can supply its own reference month. Ignore that clause during retrieval,
// since e.g. "now is January, last month ..." refers to December of the prior year.
fn anchor(s: &str) -> Option<(i64, i64)> {
    let s = [
        "已知本月是",
        "本月是",
        "现在是",
        "今天是",
        "当前是",
        "本月为",
    ]
    .into_iter()
    .find_map(|p| s.strip_prefix(p))?;
    let (y, m) = s.split_once('年')?;
    let y = y.trim().parse::<i64>().ok()?;
    let m = m.trim().strip_suffix('月')?.trim().parse::<i64>().ok()?;
    ((1900..=2199).contains(&y) && (1..=12).contains(&m)).then_some((y, m))
}
pub(crate) fn resolve(q: &str, year: Option<i64>, month: Option<i64>) -> String {
    let clean = canon(q);
    let mut q = clean.as_str();
    let mut date = year.zip(month);
    if let Some((head, tail)) = q.split_once(['，', ',', '。']) {
        if let Some(a) = anchor(head.trim()) {
            if !tail.trim().is_empty() {
                date = Some(a);
                q = tail.trim();
            }
        }
    }
    let Some((y, m)) = date else {
        return q.to_owned();
    };
    let mut out = q.to_owned();
    // Replace relative months only in the absence of another reference year.
    if !q.contains('年') && !has(q, &["上月度", "上个月度", "本月底前后"]) {
        for (what, offset) in [
            ("上个月", -1),
            ("上月", -1),
            ("本月", 0),
            ("这个月", 0),
            ("下个月", 1),
            ("下月", 1),
        ] {
            let n = m - 1 + offset;
            out = out.replace(
                what,
                &format!("{}年{}月", y + n.div_euclid(12), n.rem_euclid(12) + 1),
            );
        }
        for (what, offset) in [
            ("上个季度", -1),
            ("上季度", -1),
            ("本季度", 0),
            ("下季度", 1),
            ("下个季度", 1),
        ] {
            let n = (m - 1) / 3 + offset;
            let quarter =
                ["第一季度", "第二季度", "第三季度", "第四季度"][n.rem_euclid(4) as usize];
            out = out.replace(what, &format!("{}年{quarter}", y + n.div_euclid(4)));
        }
    }
    if year != Some(y) || q != clean {
        for (what, offset) in [
            ("上一年度", -1),
            ("上年度", -1),
            ("去年", -1),
            ("前年", -2),
            ("今年", 0),
            ("本年度", 0),
            ("明年", 1),
        ] {
            out = out.replace(what, &format!("{}年", y + offset));
        }
    }
    out
}

pub(crate) fn quarter(s: &str) -> Option<usize> {
    [
        ["一季度", "1季度"],
        ["二季度", "2季度"],
        ["三季度", "3季度"],
        ["四季度", "4季度"],
    ]
    .iter()
    .position(|xs| has(s, xs))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn relative_boundaries_and_anchored_clock() {
        let resolve = |q| super::resolve(q, Some(2027), Some(1));
        assert_eq!(resolve("上个月采购额是多少"), "2026年12月采购额是多少");
        assert_eq!(resolve("上季度的结算单"), "2026年第四季度的结算单");
        assert_eq!(
            resolve("已知本月是2026年4月。上个月南线检修多少台？"),
            "2026年3月南线检修多少台？"
        );
        assert_eq!(
            resolve("今天是2026年3月。去年费用是多少？"),
            "2025年费用是多少？"
        );
    }
    #[test]
    fn calendar_values_only() {
        assert_eq!(
            canon("2024-02-29，2025/6，2025年Q2"),
            "2024年2月29日，2025年6月，2025年第二季度"
        );
        for s in [
            "编号 2025-02",
            "JS-2026-03",
            "2025-02-29",
            "2026/13",
            "2026.05万元",
            "0000-10-02",
            "-2024.01",
            "2025.1",
            "2025-1-4-99",
        ] {
            assert_eq!(canon(s), s);
        }
    }
}
