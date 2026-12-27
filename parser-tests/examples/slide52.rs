//! See parser-tests/slide52.py. Only report counts, not paths or document content.
use perch_document::{parse, stream_sample};
use std::{env, path::PathBuf};

fn main() {
    let root = PathBuf::from(env::args_os().nth(1).expect("fixture directory"));
    let measure = env::args_os().nth(2).as_deref() == Some("--measure".as_ref());
    for (family, count) in [("speaker", 192), ("art", 64)] {
        let mut reference = None;
        for ext in ["ppt", "dps", "pot", "pps", "pptx"] {
            let path = root.join(format!("{family}.{ext}"));
            let parsed = parse(&path);
            let mut sampled = Vec::new();
            let check = stream_sample(&path, &mut |loc, text| {
                sampled.push((loc, text));
                Ok(())
            });
            assert_eq!(parsed.is_ok(), check.is_ok());
            let Ok(chunks) = parsed else {
                println!("family={family} extension={ext} readable=false");
                assert!(measure);
                continue;
            };
            assert!(chunks == sampled);
            if let Some(prev) = &reference {
                assert!(&chunks == prev);
                continue;
            }
            let mut main = 0;
            let mut notes = 0;
            let mut extra = 0;
            for i in 1..=count {
                let with_note = family == "speaker" && i % 4 != 0;
                let loc = format!("幻灯片 {i}");
                let label = format!("{loc} · 备注");
                let row = chunks.iter().filter(|(l, _)| l == &loc).collect::<Vec<_>>();
                if row.len() != 1 {
                    continue;
                }
                let (_, body) = row[0];
                let has =
                    |body: &str, tag: &str| body.matches(&format!("{tag}{i:04}")).count() == 1;
                if family == "speaker" {
                    main += usize::from(has(body, "报告标题") && has(body, "现场正文"));
                    let note = chunks.iter().find(|(l, _)| l == &label);
                    if let Some((_, text)) = note {
                        notes += usize::from(
                            with_note && has(text, "发言提纲") && has(text, "复核条目"),
                        );
                        extra += usize::from(text.contains('*') || !with_note);
                    }
                } else {
                    main += usize::from(has(body, "艺术标题"));
                }
                extra += usize::from(body.contains('*'));
            }
            let expected = if family == "speaker" { 144 } else { 0 };
            println!("family={family} pages={main}/{count} speaker_notes={notes}/{expected} spurious={extra}");
            if !measure {
                assert_eq!(
                    (main, notes, extra, chunks.len()),
                    (count, expected, 0, count + expected)
                );
            }
            reference = Some(chunks);
        }
    }
}
