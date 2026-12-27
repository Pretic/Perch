//! Literal queries can exceed the parser's overlap. If a match is missing
//! from both chunks, its first OVERLAP + 1 scalars MUST be in the left one.
//! Probe that prefix, then verify the entire literal over a proven seam.
use super::*;
use parser::{OVERLAP, SEGMENT};

pub(super) struct Bridge<'a> {
    pub prefix: &'a str,
    pub probe: Literal<'a>,
    tail: usize,
}

impl<'a> Bridge<'a> {
    pub fn new(q: &'a str) -> Option<Self> {
        if q.len() <= OVERLAP + 1 {
            return None;
        }
        let cut = q.char_indices().nth(OVERLAP + 1)?.0;
        Some(Self {
            prefix: &q[..cut],
            probe: Literal::new(&q[..cut]),
            tail: q[cut..].chars().count(),
        })
    }

    // A pasted boilerplate prefix may occur on every page, while an
    // identifier near the end occurs just once. Every OVERLAP+1 subphrase
    // must be fully contained in one of the chunks. A two-scalar overlap
    // between probes also keeps trigrams straddling a probe boundary.
    pub fn selective_window(
        &self,
        db: &Connection,
        q: &str,
        table: &'static str,
        terms: &str,
    ) -> Result<Option<(&'static str, String)>> {
        fn narrow(db: &Connection, table: &'static str, terms: &str) -> Result<bool> {
            if terms.is_empty() {
                return Ok(false);
            }
            Ok(!db
                .prepare_cached(&format!(
                    "SELECT rowid FROM {table} WHERE {table} MATCH ? LIMIT 1 OFFSET 128"
                ))?
                .exists([terms])?)
        }
        if narrow(db, table, terms)? {
            return Ok(None);
        }
        let mut end = q.len();
        while end > self.prefix.len() {
            let start = q[..end].char_indices().rev().nth(OVERLAP).unwrap().0;
            let (table, terms) = postings(db, &q[start..end])?;
            if narrow(db, table, &terms)? {
                return Ok(Some((table, terms)));
            }
            end = start + q[start..end].char_indices().nth(2).unwrap().0;
        }
        Ok(None)
    }

    // Each accepted location identifies one parser input, even if very long.
    // Exclude ranges, slides, OFD and OCR: multiple unrelated text objects
    // may carry exactly the same page label.
    pub fn eligible(ext: &str, loc: &str, text: &str) -> bool {
        fn numbered(s: &str, prefix: &str, suffix: &str) -> bool {
            s.strip_prefix(prefix)
                .and_then(|n| n.strip_suffix(suffix))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        }
        if text.chars().count() != SEGMENT {
            return false;
        }
        fn word(loc: &str) -> bool {
            // Binary Word labels include the individual story number.
            // Do not join unnumbered OOXML headers or unrelated textboxes.
            let Some((story, part)) = loc.split_once(" · ") else {
                return false;
            };
            if !matches!(story, "正文" | "脚注" | "尾注")
                && !["脚注 ", "尾注 ", "页眉 ", "页脚 ", "文本框 ", "页眉页脚文本框 "]
                    .iter().any(|prefix| numbered(story, prefix, ""))
            {
                return false;
            }
            numbered(part, "段落 ", "")
                || part.split_once(" 第 ").is_some_and(|(table, row)| {
                    numbered(table, "表 ", "") && numbered(row, "", " 行")
                })
        }
        fn sheet(loc: &str) -> bool {
            loc.rsplit_once(" · ")
                .is_some_and(|(_, row)| numbered(row, "第 ", " 行"))
        }
        match ext {
            "pdf" => numbered(loc, "第 ", " 页"),
            // Office and WPS readers dispatch by signature. Reuse only
            // locations that remain specific to a single paragraph or row.
            kind if parser::is_office(kind) => {
                word(loc) || sheet(loc) || numbered(loc, "第 ", " 行")
            }
            "txt" | "md" | "markdown" | "csv" | "tsv" | "log" | "json" | "xml" | "html" | "htm"
            | "yaml" | "yml" => numbered(loc, "第 ", " 行"),
            _ => false,
        }
    }

    pub fn verify(&self, left: &mut String, right: &str, needle: &mut Literal<'_>) -> bool {
        let Some((start, _)) = left.char_indices().nth(SEGMENT - OVERLAP) else {
            return false;
        };
        let Some(extra) = right.strip_prefix(&left[start..]) else {
            return false;
        };
        // Append at most q.len() - OVERLAP - 1 scalars, so a match fully
        // contained in the right chunk is never attributed to the left.
        let end = extra
            .char_indices()
            .nth(self.tail)
            .map_or(extra.len(), |p| p.0);
        let old = left.len();
        left.push_str(&extra[..end]);
        if needle.contains(left) {
            return true;
        }
        left.truncate(old);
        false
    }

    pub fn indexed(
        &self,
        db: &Connection,
        id: i64,
        pos: i64,
        loc: &str,
        left: &mut String,
        needle: &mut Literal<'_>,
    ) -> Result<bool> {
        let next = db
            .prepare_cached("SELECT body FROM readable WHERE d=? AND pos=? AND loc=?")?
            .query_row(params![id, pos + 1, loc], |r| store::decode(r.get_ref(0)?))
            .optional()?;
        Ok(next.is_some_and(|right| self.verify(left, &right, needle)))
    }
}

// Hybrid ranking carries chunk IDs only. Restore complete evidence from
// the same snapshot when materializing a verified result.
pub(crate) fn evidence(db: &Connection, item: &mut Value, q: &str) -> Result<()> {
    let Some(bridge) = Bridge::new(q) else {
        return Ok(());
    };
    let mut needle = Literal::new(q);
    let text = string(item, "text")?;
    let loc = string(item, "loc")?;
    if !needle.contains(text) && Bridge::eligible(string(item, "ext")?, loc, text) {
        let mut left = text.to_owned();
        if bridge.indexed(
            db,
            item["id"].as_i64().context("文档编号")?,
            item["pos"].as_i64().context("正文位置")?,
            loc,
            &mut left,
            &mut needle,
        )? {
            item["text"] = Value::String(left);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arbitrary_utf8_cut_keeps_the_first_matching_position() {
        assert!(Bridge::new(&"中".repeat(OVERLAP + 1)).is_none());
        for n in [OVERLAP + 2, 89, 128, 257, 500, 512] {
            let q = format!(
                "甲{}乙",
                "A𠀀📝文".chars().cycle().take(n - 2).collect::<String>()
            );
            let folded = q.to_ascii_lowercase();
            let mut needle = Literal::new(&folded);
            let mut b = Bridge::new(&folded).unwrap();
            for head in OVERLAP..n {
                let at = q.char_indices().nth(head).unwrap().0;
                let mut left = format!("{}{}", "字".repeat(SEGMENT - head), &q[..at]);
                let offset = q.char_indices().nth(head - OVERLAP).unwrap().0;
                assert!(Bridge::eligible("txt", "第 1 行", &left));
                assert!(!needle.contains(&left));
                if head > OVERLAP {
                    assert!(b.probe.contains(&left));
                }
                let found = b.verify(&mut left, &q[offset..], &mut needle);
                // With only OVERLAP characters on the left, the full
                // match is already in the right chunk, at position zero.
                assert_eq!(found, head > OVERLAP);
                assert_eq!(left.contains(&q), found);
            }
        }
    }

    #[test]
    fn never_combine_pages_non_adjacent_chunks_or_unrelated_objects() -> Result<()> {
        let q = format!("甲{}乙", "丙".repeat(OVERLAP));
        let mut left = format!(
            "{}甲{}",
            "中".repeat(SEGMENT - OVERLAP - 1),
            "丙".repeat(OVERLAP)
        );
        let right = format!("{}乙", "丙".repeat(OVERLAP));
        for (ext, loc) in [
            ("txt", "第 2–3 行"),
            ("pptx", "第 1 页"),
            ("ofd", "第 1 页"),
            ("pdf", "第 1 页 · OCR"),
            ("docx", "页眉 · 段落 1"),
            ("wps", "页脚 · 段落 1"),
            ("et", "工作表 · 第 2–3 行"),
            ("dps", "幻灯片 4"),
            ("ppt", "幻灯片 1"),
            ("xls", "预算表 · 第 1–4 行"),
            ("wps", "正文 · 段落 2–4"),
        ] {
            assert!(!Bridge::eligible(ext, loc, &left));
        }
        for (ext, loc) in [
            ("pdf", "第 1 页"),
            ("docx", "正文 · 段落 2"),
            ("doc", "正文 · 段落 1"),
            ("rtf", "正文 · 段落 1"),
            ("xls", "预算表 · 第 2 行"),
            ("docx", "正文 · 表 2 第 1 行"),
            ("docx", "脚注 · 段落 1"),
            ("docm", "尾注 · 表 3 第 2 行"),
            ("wps", "正文 · 段落 1"),
            ("wpt", "脚注 1 · 段落 3"),
            ("wpt", "文本框 2 · 段落 1"),
            ("ett", "审查 · 第 5 行"),
            ("wps", "正文 · 表 2 第 3 行"),
            ("et", "预算 · 第 5 行"),
            ("dps", "第 1 行"),
            ("xlsx", "表单 · 第 2 行"),
            ("md", "第 1 行"),
        ] {
            assert!(Bridge::eligible(ext, loc, &left));
        }
        let bridge = Bridge::new(&q).unwrap();
        let mut needle = Literal::new(&q);
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE readable(d INTEGER,pos INTEGER,loc TEXT,body TEXT, UNIQUE(d,pos))",
        )?;
        let sql = "INSERT INTO readable VALUES(?,?,?,?)";
        db.execute(sql, params![4, 2, "第 2 页", right])?;
        db.execute(sql, params![4, 3, "第 1 页", right])?;
        db.execute(sql, params![5, 2, "第 1 页", right])?;
        assert!(!bridge.indexed(&db, 4, 1, "第 1 页", &mut left, &mut needle)?);
        db.execute(
            "UPDATE readable SET loc='第 1 页',body=? WHERE d=4 AND pos=2",
            [format!("{}乙", "丁".repeat(OVERLAP))],
        )?;
        assert!(!bridge.indexed(&db, 4, 1, "第 1 页", &mut left, &mut needle)?);
        db.execute("UPDATE readable SET body=? WHERE d=4 AND pos=2", [&right])?;
        assert!(bridge.indexed(&db, 4, 1, "第 1 页", &mut left, &mut needle)?);
        assert!(left.ends_with(&q));
        Ok(())
    }
}
