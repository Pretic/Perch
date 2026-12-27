//! Local reranking for verified literal hits only. Never use probe identity,
//! folder authorization or a synthetic query as a relevance signal.
use std::cmp::Reverse;

pub(super) const WINDOW: usize = 640;
const ALTERNATIVES: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Strength {
    pub whole: bool,
    // Shared by keyword and the published full-text head.
    title: bool,
    heading: bool,
    repeated: bool,
}

pub(super) fn structured(q: &str) -> bool {
    let b = q.as_bytes();
    b.len() >= 2
        && b.iter().any(u8::is_ascii_alphanumeric)
        && (b[0].is_ascii_alphanumeric() || b[b.len() - 1].is_ascii_alphanumeric())
}

fn continues(edge: u8, adjacent: Option<char>) -> bool {
    adjacent.is_some_and(|c| {
        if edge.is_ascii_digit() {
            c.is_ascii_digit() || ('０'..='９').contains(&c)
        } else {
            edge.is_ascii_alphabetic() && c.is_ascii_alphanumeric()
        }
    })
}

fn closed(q: &str, before: &str, after: &str) -> bool {
    !continues(q.as_bytes()[0], before.chars().next_back())
        && !continues(q.as_bytes()[q.len() - 1], after.chars().next())
}

// ASCII case folding never changes byte offsets. Walk overlapping occurrences:
// in "111", neither "11" is a standalone field.
fn occurrences<'a>(s: &'a str, q: &'a str) -> impl Iterator<Item = (usize, bool)> + 'a {
    let check = structured(q);
    let mut start = 0;
    std::iter::from_fn(move || {
        if q.is_empty() || start >= s.len() {
            return None;
        }
        let at = start + s[start..].find(q)?;
        let end = at + q.len();
        start = at + q.chars().next()?.len_utf8();
        Some((at, !check || closed(q, &s[..at], &s[end..])))
    })
}

pub(super) fn title_whole(q: &str, name: &str) -> bool {
    !structured(q) || contains_complete(name, q)
}

fn contains_complete(name: &str, q: &str) -> bool {
    let lower;
    let text = if q.bytes().any(|b| b.is_ascii_lowercase())
        && name.bytes().any(|b| b.is_ascii_uppercase())
    {
        lower = name.to_ascii_lowercase();
        lower.as_str()
    } else {
        name
    };
    let found = occurrences(text, q).any(|(_, whole)| whole);
    found
}

#[derive(Default)]
pub(super) struct Evidence {
    pub strength: Strength,
    shingles: Vec<u64>,
}

fn label(left: &str, right: &str) -> bool {
    // Bound lookbehind even for a single page filled with the same digit.
    let left = if left.len() > 48 {
        &left[left.floor_char_boundary(left.len() - 48)..]
    } else {
        left
    };
    let lead = left
        .rsplit(['\n', '\r', '\t', '|'])
        .next()
        .unwrap_or("")
        .trim();
    if !lead.is_empty()
        && !(lead.len() <= 20
            && lead
                .chars()
                .all(|c| c.is_ascii_digit() || "一二三四五六七八九十、（）().第章节 ".contains(c)))
    {
        return false;
    }
    right
        .trim_start_matches(' ')
        .chars()
        .next()
        .is_none_or(|c| "：:\r\n|\t".contains(c))
}

// Up to 48 normalized scalars surrounding an actual occurrence, not the whole
// document. Ignore serial digits when comparing templates, never for matching.
// Four-scalar shingles use a polynomial fingerprint solely for a soft tie-break.
fn shingles(s: &str, at: usize, end: usize) -> Vec<u64> {
    let left = s[..at].char_indices().rev().nth(19).map_or(0, |(i, _)| i);
    let mut buf = [0u64; 48];
    let mut len = 0usize;
    let mut last_digit = false;
    for c in s[left..at]
        .chars()
        .chain(std::iter::once('\u{1}'))
        .chain(s[end..].chars().take(28))
    {
        let digit = c.is_ascii_digit() || ('０'..='９').contains(&c);
        if c != '\u{1}' && !c.is_alphanumeric() {
            continue;
        }
        if digit && last_digit {
            continue;
        }
        if len == buf.len() {
            break;
        }
        buf[len] = if digit { 0 } else { c as u64 };
        len += 1;
        last_digit = digit;
    }
    if len < 10 {
        return vec![];
    }
    let mut grams: Vec<_> = buf[..len]
        .windows(4)
        .map(|g| {
            g.iter()
                .fold(0u64, |v, &n| v.wrapping_mul(1_114_113).wrapping_add(n))
        })
        .collect();
    grams.sort_unstable();
    grams.dedup();
    grams
}

impl Evidence {
    // q is already ASCII-folded. Only examine a verified excerpt.
    pub fn new(q: &str, text: &str, name: Option<&str>) -> Self {
        let folded;
        let s = if q.bytes().any(|c| c.is_ascii_lowercase()) {
            folded = text.to_ascii_lowercase();
            folded.as_str()
        } else {
            text
        };
        let mut best = None;
        let mut count = 0;
        let mut previous_end = 0;
        for (at, whole) in occurrences(s, q) {
            let end = at + q.len();
            let head = label(&s[..at], &s[end..]);
            if best.is_none_or(|(w, h, _)| (whole, head) > (w, h)) {
                best = Some((whole, head, at));
            }
            if whole && at >= previous_end {
                count += 1;
                previous_end = end;
            }
            if count >= 2 && best.is_some_and(|(w, h, _)| w && h) {
                break;
            }
        }
        let Some((whole, heading, at)) = best else {
            return Self::default();
        };
        let title = name.is_some_and(|s| contains_complete(s, q));
        Self {
            strength: Strength {
                whole,
                title,
                heading,
                repeated: count >= 2,
            },
            shingles: shingles(s, at, at + q.len()),
        }
    }
    fn similar(&self, other: &Self) -> bool {
        let (a, b) = (&self.shingles, &other.shingles);
        if a.is_empty() || b.is_empty() || 4 * a.len().max(b.len()) > 5 * a.len().min(b.len()) {
            return false;
        }
        if a == b {
            return true;
        }
        let (mut i, mut j, mut both) = (0, 0, 0);
        while i < a.len() && j < b.len() {
            match a[i].cmp(&b[j]) {
                std::cmp::Ordering::Less => i += 1,
                std::cmp::Ordering::Greater => j += 1,
                std::cmp::Ordering::Equal => {
                    i += 1;
                    j += 1;
                    both += 1
                }
            }
        }
        // Jaccard >= 0.8.
        5 * both >= 4 * (a.len() + b.len() - both)
    }
}

// First protect relevance tiers, then allow up to eight representatives in
// each tier. No document is deleted or folded. Stable order inside ties.
pub(super) fn order<T>(rows: &mut [(Evidence, T)]) {
    rows.sort_by_key(|r| Reverse(r.0.strength));
    let mut start = 0;
    while start < rows.len() {
        let end = start + rows[start..].partition_point(|r| r.0.strength == rows[start].0.strength);
        let mut front = start;
        for i in start..end {
            if front - start >= ALTERNATIVES {
                break;
            }
            if rows[start..front].iter().any(|r| r.0.similar(&rows[i].0)) {
                continue;
            }
            rows[front..=i].rotate_right(1);
            front += 1;
        }
        start = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edges_and_overlap_are_not_equivalent_to_substrings() {
        for (query, text, want) in [
            ("31", "３31", false),
            ("11", "111", false),
            ("11", "111，11。", true),
            ("31", "共31万元", true),
            ("31", "31２", false),
            ("doc", "DocX", false),
            ("doc", "原稿.DOC", true),
            ("ab12", "AB123", false),
            ("ab12", "AB12/核对", true),
            ("90", "A90号", true),
            ("12月", "112月", false),
        ] {
            assert_eq!(title_whole(query, text), want, "{query} in {text}");
            assert_eq!(Evidence::new(query, text, None).strength.whole, want);
        }
    }
    #[test]
    fn diversity_is_bounded_and_never_crosses_tiers() {
        let mut rows = vec![];
        for i in 0..1500 {
            let body = match i {
                1300 => "验收情况：\n年度检查汇总".to_string(),
                1456 => "年度附录详列验收情况及变更说明供核对。".to_string(),
                _ => format!("流水号{i}按照验收情况进行校核，记录见所属部门的年度归档附件。"),
            };
            rows.push((Evidence::new("验收情况", &body, None), i));
        }
        order(&mut rows);
        assert_eq!(
            rows.iter().take(5).map(|x| x.1).collect::<Vec<_>>(),
            [1300, 0, 1456, 1, 2]
        );
        let mut all = rows.into_iter().map(|x| x.1).collect::<Vec<_>>();
        all.sort_unstable();
        assert_eq!(all, (0..1500).collect::<Vec<_>>());
    }
}
