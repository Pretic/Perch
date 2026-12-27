//! Conservative filename metadata. Nothing here looks at the file or at
//! modification times (which often reflect a download or a bulk copy).
use super::TAGS;

type Version = [u16; 3];

#[derive(Default, Clone, Copy)]
pub(super) struct Markers {
    pub status: Option<u8>,
    pub version: Option<Version>,
    // YYYYMMDD. Only dated siblings in the same year may compete.
    pub date: Option<u32>,
}

fn sep(c: char) -> bool {
    matches!(c, '-' | '_' | '—' | '·' | '–' | '.') || c.is_whitespace()
}
fn boundary(prefix: &str) -> bool {
    prefix.is_empty()
        || prefix.ends_with(|c: char| {
            sep(c) || ('一'..='鿿').contains(&c) || matches!(c, ')' | '）' | ']' | '】')
        })
}

fn number(s: &str) -> Option<u16> {
    if s.is_empty() || s.len() > 3 || !s.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn ordinal(s: &str) -> Option<u16> {
    fn digit(s: &str) -> Option<u16> {
        match s {
            "一" => Some(1),
            "二" => Some(2),
            "三" => Some(3),
            "四" => Some(4),
            "五" => Some(5),
            "六" => Some(6),
            "七" => Some(7),
            "八" => Some(8),
            "九" => Some(9),
            _ => None,
        }
    }
    if let Some((tens, units)) = s.split_once('十') {
        let t = if tens.is_empty() { 1 } else { digit(tens)? };
        let u = if units.is_empty() { 0 } else { digit(units)? };
        return Some(10 * t + u);
    }
    digit(s).or_else(|| number(s)).filter(|&n| n > 0)
}

fn revision(s: &str) -> Option<(&str, Version)> {
    if let Some((prefix, n)) = s.strip_suffix('版').and_then(|s| s.rsplit_once('第')) {
        return Some((prefix, [ordinal(n)?, 0, 0]));
    }
    let s = s.strip_suffix('版').unwrap_or(s);
    let i = s.rfind('v')?;
    let (prefix, token) = s.split_at(i);
    if !boundary(prefix) {
        return None;
    }
    let mut v = [0; 3];
    let token = token
        .strip_prefix("version ")
        .or_else(|| token.strip_prefix("ver."))
        .unwrap_or(&token[1..]);
    for (i, part) in token.trim_start().split('.').enumerate() {
        *v.get_mut(i)? = number(part)?;
    }
    Some((prefix, v))
}

fn day(s: &str) -> Option<u32> {
    let year = s.get(..4)?;
    if !year.as_bytes().iter().all(u8::is_ascii_digit) {
        return None;
    }
    let y = year.parse::<u32>().ok()?;
    if !(1900..=2099).contains(&y) {
        return None;
    }
    let rest = &s[4..];
    let (m, d) = match rest.chars().next()? {
        '年' => rest
            .strip_prefix('年')?
            .strip_suffix('日')?
            .split_once('月')?,
        sep @ ('-' | '.' | '_') => rest[1..].split_once(sep)?,
        '0'..='9' if rest.len() == 4 => (rest.get(..2)?, rest.get(2..)?),
        _ => return None,
    };
    if m.len() > 2 || d.len() > 2 {
        return None;
    }
    let (m, d) = (u32::from(number(m)?), u32::from(number(d)?));
    let max = match m {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return None,
    };
    (1..=max).contains(&d).then_some(y * 10000 + m * 100 + d)
}

// An isolated, complete calendar day. No inference from a year, YYYYMM,
// arbitrary digits attached to a project name, or a file modification time.
fn suffix_day(s: &str) -> Option<(&str, u32)> {
    for (i, c) in s.char_indices().rev().take(11).skip(7) {
        if !matches!(c, '1' | '2') {
            continue;
        }
        let (prefix, token) = s.split_at(i);
        if !boundary(prefix)
            || token.bytes().all(|x| x.is_ascii_digit())
                && !prefix.is_empty()
                && !prefix.ends_with(sep)
        {
            continue;
        }
        if let Some(n) = day(token) {
            return Some((prefix, n));
        }
    }
    None
}

impl Markers {
    fn status(&mut self, c: u8) {
        // "最终版 - 副本" remains a copy even when the original was a final.
        self.status = Some(self.status.unwrap_or(c).min(c));
    }
    fn peel<'a>(&mut self, s: &'a str) -> Option<&'a str> {
        if s.ends_with(|c: char| c.is_ascii_digit() || c == '日') && self.date.is_none() {
            if let Some((prefix, d)) = suffix_day(s) {
                self.date = Some(d);
                return Some(prefix);
            }
        }
        if self.version.is_none() && s.ends_with(|c: char| c.is_ascii_digit() || c == '版') {
            if let Some((prefix, v)) = revision(s) {
                self.version = Some(v);
                return Some(prefix);
            }
        }
        // “最终版” must not become “最” + “终版”. The choice must be
        // independent of TAGS declaration order.
        let (word, c) = TAGS
            .iter()
            .filter(|(t, _)| s.ends_with(t))
            .max_by_key(|(t, _)| t.len())?;
        let prefix = &s[..s.len() - word.len()];
        if word.is_ascii() && !boundary(prefix) {
            return None;
        }
        self.status(*c);
        Some(prefix)
    }
}

fn bracket(s: &str) -> Option<(&str, &str)> {
    let right = s.chars().next_back()?;
    let left = match right {
        ')' => '(',
        '）' => '（',
        ']' => '[',
        '】' => '【',
        _ => return None,
    };
    let (prefix, inner) = s.rsplit_once(left)?;
    Some((prefix, inner.strip_suffix(right)?.trim()))
}

// Require a complete parse of the bracket. An arbitrary project name or
// geographic qualifier inside it must remain part of the comparison key.
fn group(s: &str, markers: &mut Markers) -> bool {
    if s.is_empty() {
        return false;
    }
    let mut trial = *markers;
    let mut rest = s;
    for _ in 0..3 {
        let Some(prefix) = trial.peel(rest) else {
            return false;
        };
        rest = prefix.trim_end_matches(sep);
        if rest.is_empty() {
            *markers = trial;
            return true;
        }
    }
    false
}

// Protect day/month fragments and unprefixed revision numbers such as
// 1.10 in addition to fully specified dates and versions handled by explicit().
pub(super) fn partial_marker(q: &str) -> bool {
    if q.as_bytes().windows(3).any(|w| {
        w[0].is_ascii_digit() && matches!(w[1], b'-' | b'.' | b'_') && w[2].is_ascii_digit()
    }) {
        return true;
    }
    q.match_indices(['月', '日'])
        .any(|(i, _)| q[..i].ends_with(|c: char| c.is_ascii_digit()))
        || q.rsplit_once('第')
            .is_some_and(|(_, tail)| ordinal(tail).is_some())
}

// A leading date must be isolated from the title. Accept only a complete
// calendar day; do not normalize “2026年度”, attached project codes or
// numbered subitems. A bracket may also contain a complete workflow marker.
fn leading<'a>(s: &'a str, m: &mut Markers) -> Option<&'a str> {
    let first = s.chars().next()?;
    let right = match first {
        '【' => '】',
        '(' => ')',
        '（' => '）',
        '[' => ']',
        '1' | '2' if m.date.is_none() => {
            for (i, c) in s.char_indices().take(12).skip(8) {
                if !sep(c) {
                    continue;
                }
                if let Some(d) = day(&s[..i]) {
                    let tail = s[i..].trim_start_matches(sep);
                    if tail.starts_with(|c: char| c.is_ascii_digit()) {
                        return None;
                    }
                    m.date = Some(d);
                    return Some(tail);
                }
            }
            return None;
        }
        _ => return None,
    };
    let (token, tail) = s[first.len_utf8()..].split_once(right)?;
    group(token.trim(), m).then(|| tail.trim_start_matches(sep))
}

pub(super) fn split(mut s: &str) -> (&str, Markers) {
    let mut m = Markers::default();
    if let Some(tail) = ["副本 - ", "副本-", "copy of "]
        .iter()
        .find_map(|tag| s.strip_prefix(tag))
    {
        m.status(1);
        s = tail;
    }
    for _ in 0..5 {
        let prefix = if let Some((prefix, tag)) = bracket(s) {
            // Windows' " (1)" convention only. Keep 附件（1） and numbered sections.
            let explicit_copy = ["副本", "复制件", "copy"].iter().any(|label| {
                prefix
                    .trim_end()
                    .strip_suffix(label)
                    .is_some_and(|base| !label.is_ascii() || boundary(base))
            });
            if ((prefix.ends_with(' ') && s.ends_with(')')) || explicit_copy)
                && tag.len() <= 2
                && number(tag).is_some_and(|n| n > 0)
            {
                m.status(1);
            } else if !group(tag, &mut m) {
                break;
            }
            prefix
        } else if let Some(p) = m.peel(s) {
            p
        } else {
            break;
        };
        s = prefix.trim_end_matches(sep);
    }
    // Keep arbitrary bracketed project names intact. Two slots allow e.g.
    // “2026-10-09 【盖章版】报告” without unbounded prefix scanning.
    for _ in 0..2 {
        let Some(tail) = leading(s, &mut m) else {
            break;
        };
        s = tail;
    }
    (s, m)
}
