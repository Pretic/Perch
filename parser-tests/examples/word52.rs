//! Fixture checker. See parser-tests/word52.py for the generated CFB.
use perch_document::{parse, stream_sample};
use std::{env, path::PathBuf};
fn main() {
    let root = PathBuf::from(env::args_os().nth(1).expect("temporary fixture directory"));
    let measure = env::args_os().nth(2).is_some_and(|v| v == "--measure");
    let mut original = None;
    for ext in ["doc", "dot", "wps", "docx"] {
        let path = root.join(format!("specimen.{ext}"));
        let chunks = parse(&path).unwrap();
        let mut sample = Vec::new();
        stream_sample(&path, &mut |loc, body| {
            sample.push((loc, body));
            Ok(())
        })
        .unwrap();
        assert_eq!(chunks, sample);
        if let Some(expected) = &original {
            assert_eq!(expected, &chunks);
            continue;
        }
        for (label, term, count) in [
            ("正文", "审核项目", 64),
            ("脚注", "引用依据", 64),
            ("尾注", "补充情况", 64),
            ("文本框", "技术批示", 64),
            ("页眉", "检验页首", 1),
            ("页脚", "检验页尾", 1),
        ] {
            let (mut hits, mut locs) = (0, 0);
            for i in 0..count {
                let word = if count == 1 {
                    term.to_owned()
                } else {
                    format!("{term}{i:03}")
                };
                hits += chunks.iter().any(|(_, b)| b.contains(&word)) as usize;
                locs += chunks
                    .iter()
                    .any(|(l, b)| l.contains(label) && b.contains(&word))
                    as usize;
            }
            println!("{label} text={hits}/{count} located={locs}/{count}");
            if !measure {
                assert_eq!((hits, locs), (count, count))
            }
        }
        original = Some(chunks);
    }
    println!("4 extensions, full and sample extraction agree");
}
