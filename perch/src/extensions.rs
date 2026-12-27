//! Treat a free-standing .suffix as a file constraint before paging/ranking.
//! Both search windows submit the user's original text until a tag is pinned.
//! Do not rewrite quoted words, paths, literal body queries, or decimal numbers.
use super::*;

fn suffix(word: &str) -> Option<&str> {
    let s = word.strip_prefix('.')?;
    (s.len() <= 20
        && s.bytes().any(|b| b.is_ascii_alphabetic())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'-')))
        .then_some(s)
}

pub(super) fn normalize(v: &mut Value) {
    let browse = v["op"] == "fileAction" && v["action"] == "browse";
    if !(browse || (v["op"] == "search" && v["mode"] == "file" && v["kind"] != "folder"))
        || v["literalDots"] == true
        || v.get("ext").is_some_and(|e| e != "")
    {
        return;
    }
    let Some(q) = v["q"].as_str() else { return };
    if !q.contains('.') || q.len() > if browse { 2048 } else { 8192 } {
        return;
    }
    let mut terms = Vec::new();
    let mut types = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    // Follow the same quote rules as the file-name grammar. Splitting quoted
    // phrases at whitespace could silently change a search for "a .doc b".
    for (i, c) in q.char_indices().chain([(q.len(), ' ')]) {
        if matches!(c, '"' | '“' | '”') {
            quoted = !quoted;
        }
        if !quoted && c.is_whitespace() {
            let word = &q[start..i];
            if let Some(e) = suffix(word) {
                types.push(e.to_ascii_lowercase());
            } else if !word.is_empty() {
                terms.push(word);
            }
            start = i + c.len_utf8();
        }
    }
    if quoted || types.is_empty() || terms.len()+types.len() > if browse { 48 } else { 80 } {
        return;
    }
    types.sort_unstable();
    types.dedup();
    let mut query = terms.join(" ");
    if types.len() == 1 {
        v["ext"] = json!(types[0]);
    } else if !browse {
        // Use the existing OR operator; explicit ext: groups remain independent.
        if !query.is_empty() {
            query.push(' ');
        }
        query.push_str("ext:");
        query.push_str(&types.join(","));
    } else {
        // Folder browsing has no query language; its SQL filter is single-valued.
        return;
    }
    v["q"] = json!(query);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn search(q: &str) -> Value {
        let mut v = json!({"op":"search","mode":"file","q":q});
        normalize(&mut v);
        v
    }

    #[test]
    fn exact_extensions_and_multiple_types() {
        for ext in ["doc","docx","dot","xls","xlt","ppt","pps","pot","rtf","wps","et","dps","wpt","ett","dpt","mp3","7z","c++","q_1"] {
            let token = format!(".{}",ext.to_ascii_uppercase());
            for (input, expected) in [(token.clone(),String::new()),
                 (format!("成果　{token}"),"成果".into()),
                 (format!("{token} 成果"),"成果".into()),
                 (format!("“项目　成果” {token} !草稿"),"“项目　成果” !草稿".into())] {
                let result = search(&input);
                assert_eq!(result["q"],expected);
                assert_eq!(result["ext"],ext);
            }
        }
        assert_eq!(search("成果 .Xls .doc .DOC")["q"], "成果 ext:doc,xls");
    }

    #[test]
    fn respects_literal_scope_and_existing_contract() {
        for word in ["doc",r#""成果 .doc 备份""#,".docx.bak",r#"D:\项目\报告.doc"#,
                     "size:>.5MB", ".5","1.25", ".5+1", "ext:pdf,doc", "*.doc", "!.doc", "报告.doc", "path:.doc", "“.doc”", "“项目 .doc"] {
            let v = search(word);
            assert_eq!(v["q"],word);
            assert!(v.get("ext").is_none());
        }
        for mut v in [json!({"op":"search","mode":"file","q":".mp3","literalDots":true}),
                      json!({"op":"search","mode":"file","q":".doc","kind":"folder"}),
                      json!({"op":"search","mode":"file","q":".doc","ext":"pdf"}),
                      json!({"op":"search","mode":"file","q":".doc","ext":42}),
                      json!({"op":"search","mode":"keyword","q":".doc"}),
                      json!({"op":"search","mode":"hybrid","q":".doc"}),
                      json!({"op":"webSearch","q":".doc"})] {
            let original = v.clone();
            normalize(&mut v);
            assert_eq!(v,original);
        }
        let mut v = json!({"op":"fileAction","action":"browse","q":"成果 .DOC","ext":""});
        normalize(&mut v);
        assert_eq!(v["q"],"成果");
        assert_eq!(v["ext"],"doc");
    }
}
