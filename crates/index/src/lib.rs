//! Full-text postings, identifiers, dictionary compression and foreground scheduling.
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::{
    collections::HashSet,
    sync::atomic::{AtomicBool, Ordering::SeqCst},
};
mod grams;
pub mod packing;
pub mod scheduling;
pub use grams::{index_compact, index_with_pairs, pair_query, terminal_pair_query};

pub mod templates;

fn is_cjk(ch: char) -> bool {
    matches!(ch as u32,0x3400..=0x9fff|0x20000..=0x323af|0x3040..=0x30ff|0xf900..=0xfaff)
}

// Match Chinese/Japanese unigrams and adjacent pairs even without word segmentation.
// Index words and numeric identifiers separately. Only letter/number runs enter MATCH.
pub fn terms(s: &str, query: bool) -> Vec<String> {
    let mut v = Vec::new();
    let mut prev = None;
    let mut n = 0;
    let mut word = String::new();
    for ch in s.chars().chain(std::iter::once(' ')) {
        let cjk = is_cjk(ch);
        if (cjk || !ch.is_alphanumeric()) && !word.is_empty() {
            v.push(std::mem::take(&mut word))
        }
        if cjk {
            if !query {
                v.push(ch.to_string())
            }
            if let Some(c) = prev {
                v.push([c, ch].iter().collect());
            }
            prev = Some(ch);
            n += 1;
        } else {
            if query && n == 1 {
                v.push(prev.unwrap().to_string());
            }
            prev = None;
            n = 0;
            if ch.is_alphanumeric() && word.len() < 80 {
                word.push(ch.to_ascii_lowercase())
            }
        }
    }
    if query {
        v.truncate(48)
    }
    v.sort_unstable();
    v.dedup();
    v
}
fn identifier_spans(s: &str) -> impl DoubleEndedIterator<Item = &str> {
    s.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '.' | '/' | '+'))
        .filter(|part| part.len() >= 3 && part.as_bytes().iter().any(u8::is_ascii_alphanumeric))
}
pub fn index_identifier(insert: &mut rusqlite::Statement<'_>, id: i64, body: &str) -> Result<()> {
    // Preserve span order and the separating spaces used by the trigram
    // tokenizer. The common case of one identifier needs no temporary string.
    let mut spans = identifier_spans(body);
    if let Some(first) = spans.next() {
        if let Some(second) = spans.next() {
            let mut text =
                String::with_capacity((first.len() + second.len() + 1).max(body.len().min(256)));
            text.push_str(first);
            for part in std::iter::once(second).chain(spans) {
                text.push(' ');
                text.push_str(part);
            }
            insert.execute(params![id, text])?;
        } else {
            insert.execute(params![id, first])?;
        }
    }
    Ok(())
}
pub fn identifier_query(s: &str) -> String {
    // Detail=none only accepts individual trigrams. A restricted alphabet
    // keeps the MATCH expression literal. Every hit still requires a byte match.
    let mut seen = HashSet::new();
    let mut terms = Vec::new();
    for span in identifier_spans(s) {
        for i in 0..=span.len() - 3 {
            let gram = &span[i..i + 3];
            if gram.bytes().any(|b| b.is_ascii_alphanumeric()) && seen.insert(gram) {
                terms.push(format!("\"{gram}\""));
                if terms.len() == 24 {
                    // Many revisions and serial numbers share the entire prefix.
                    // Keep all existing predicates, additionally intersect up to
                    // four distinct grams from the end of this exact same window.
                    // Neither the overlap boundary nor the final verifier changes.
                    let mut tail = Vec::with_capacity(4);
                    'tail: for suffix in identifier_spans(s).rev() {
                        for j in (0..=suffix.len() - 3).rev() {
                            let t = &suffix[j..j + 3];
                            if t.bytes().any(|b| b.is_ascii_alphanumeric()) && seen.insert(t) {
                                tail.push(format!("\"{t}\""));
                                if tail.len() == 4 {
                                    break 'tail;
                                }
                            }
                        }
                    }
                    tail.append(&mut terms);
                    return tail.join(" AND ");
                }
            }
        }
    }
    terms.join(" AND ")
}
// Small chunks use plain text. Larger ones may use Zstd or a shared dictionary.
pub fn decode(v: rusqlite::types::ValueRef<'_>) -> rusqlite::Result<String> {
    use rusqlite::types::ValueRef;
    match v {
        ValueRef::Text(t) => Ok(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(b) if templates::encoded(b) => {
            templates::restore(b).ok_or(rusqlite::Error::InvalidQuery)
        }
        ValueRef::Blob(b) if packing::encoded(b) => {
            packing::restore(b).ok_or(rusqlite::Error::InvalidQuery)
        }
        ValueRef::Blob(b) => {
            // Keep a separate plain context per worker. Never size an allocation
            // from an unchecked frame header or let a dictionary leak across codecs.
            thread_local! {
                static DECODER: std::cell::RefCell<Option<zstd::bulk::Decompressor<'static>>> =
                    const { std::cell::RefCell::new(None) };
            }
            let capacity = zstd::zstd_safe::get_frame_content_size(b)
                .ok()
                .flatten()
                .and_then(|n| usize::try_from(n).ok())
                .unwrap_or(65536)
                .min(65536);
            DECODER
                .try_with(|slot| {
                    let mut ctx = slot.try_borrow_mut().ok()?;
                    if ctx.is_none() {
                        *ctx = Some(zstd::bulk::Decompressor::new().ok()?);
                    }
                    String::from_utf8(ctx.as_mut()?.decompress(b, capacity).ok()?).ok()
                })
                .ok()
                .flatten()
                .ok_or(rusqlite::Error::InvalidQuery)
        }
        _ => Err(rusqlite::Error::InvalidQuery),
    }
}
// Build the same set of tokens without allocating a String per character
// or sorting thousands of transient Strings. FTS5 detail=none ignores order.
// Collect byte ranges from the one normalized source, borrowing their storage.
pub fn postings(body: &str) -> String {
    let s = body.to_ascii_lowercase();
    let mut out = String::with_capacity(s.len() * 2);
    let mut seen = HashSet::with_capacity(s.len().min(384));
    if s.is_ascii() {
        for word in s.split(|ch: char| !ch.is_ascii_alphanumeric()) {
            let term = &word[..word.len().min(80)];
            if !term.is_empty() && seen.insert(term) {
                out.push_str(term);
                out.push(' ');
            }
        }
        return out;
    }
    // Each Unicode scalar fits in 21 bits. Keep a direct slot for the first
    // CJK token with each hash. Words and collisions use the full string set;
    // a collision can only change the cost, never the set of indexed tokens.
    const CACHE_BITS: u32 = 11;
    let mut keys = [0u64; 1 << CACHE_BITS];
    let mut add = |key: u64, value| {
        let slot = &mut keys[(key.wrapping_mul(0x9e3779b97f4a7c15) >> (64 - CACHE_BITS)) as usize];
        if key != 0 && *slot == 0 {
            *slot = key;
        } else if (key != 0 && *slot == key) || !seen.insert(value) {
            return;
        }
        out.push_str(value);
        out.push(' ');
    };
    let mut word = None;
    let mut end = 0usize;
    let mut prev = None;
    for (i, ch) in s.char_indices().chain(std::iter::once((s.len(), ' '))) {
        if is_cjk(ch) {
            if let Some(first) = word.take() {
                add(0, &s[first..end]);
            }
            let tail = i + ch.len_utf8();
            let key = ch as u64;
            add(key, &s[i..tail]);
            if let Some((j, previous)) = prev {
                add((previous << 21) | key, &s[j..tail]);
            }
            prev = Some((i, key));
        } else {
            prev = None;
            if ch.is_alphanumeric() {
                let from = *word.get_or_insert(i);
                if i - from < 80 {
                    end = i + ch.len_utf8();
                }
            } else if let Some(first) = word.take() {
                add(0, &s[first..end]);
            }
        }
    }
    out
}

#[cfg(test)]
mod posting_tests {
    use super::*;

    #[test]
    fn collisions_preserve_exact_word_and_pair_sets() {
        let dense: String = (0x4e00..0x8200).filter_map(char::from_u32).collect();
        let long = "Ab9".repeat(56);
        for text in [
            dense.repeat(2),
            format!("{long} XYZ.-.xyZ 7 88 {}", long.to_lowercase()),
            format!("{long}𠀚𠀚 漢字・ツ 㐀豈 ÉÏÉ μg\n ✅ 2026/06  水电站 𠀚𠀚"),
        ] {
            let mut got: Vec<_> = postings(&text)
                .split_whitespace()
                .map(str::to_owned)
                .collect();
            got.sort_unstable();
            assert_eq!(got, terms(&text, false));
        }
    }

    #[test]
    fn trigram_text_preserves_exact_identifier_sequences() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE sample(id INTEGER PRIMARY KEY, body TEXT)")?;
        let mut add = db.prepare("INSERT INTO sample VALUES(?,?)")?;
        for (id, input) in [
            "中文 ---- ... AB ++",
            "中文 AB_+3",
            "G/H 12 标题 2026-04 XYZ XYZ ...",
        ]
        .into_iter()
        .enumerate()
        {
            index_identifier(&mut add, id as i64, input)?;
            let stored: Option<String> = db
                .query_row("SELECT body FROM sample WHERE id=?", [id], |r| r.get(0))
                .optional()?;
            let expected = identifier_spans(input).collect::<Vec<_>>().join(" ");
            assert_eq!(stored, (!expected.is_empty()).then_some(expected));
        }
        Ok(())
    }
}
