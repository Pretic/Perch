//! See parser-tests/sheet52.py for fixture generation. No user files.
use perch_document::{parse, stream_sample};
use std::{env, fs, path::PathBuf};
fn main() {
    let dir = PathBuf::from(env::args_os().nth(1).unwrap());
    let expected = fs::read_to_string(dir.join("dates.txt")).unwrap();
    assert_eq!(expected.lines().count(), 5000);
    let mut reference = None;
    for ext in ["xls", "et"] {
        let path = dir.join(format!("图框.{ext}"));
        let rows = parse(&path).unwrap();
        let mut sample = Vec::new();
        stream_sample(&path, &mut |l, t| {
            sample.push((l, t));
            Ok(())
        })
        .unwrap();
        assert_eq!(sample, rows);
        if let Some(ref prev) = reference {
            assert!(prev == &rows);
        }
        let mut all = String::new();
        let mut box_hits = 0;
        for (loc, text) in &rows {
            if loc.ends_with(" · 文本框") {
                if text.contains("设备组核验状态") {
                    box_hits += 1;
                }
            }
            all.push_str(text);
            all.push('\n');
        }
        let mut lines = all.lines().filter(|line| line.starts_with("设备编号"));
        let (mut ids, mut serials, mut dates, mut plain) = (0, 0, 0, 0);
        for (i, expected) in expected.lines().enumerate() {
            let line = lines.next().expect("missing row");
            let mut cols = line.split('\t');
            let label = cols.next().unwrap();
            let date = cols.next().unwrap();
            let number = cols.next().unwrap();
            ids += usize::from(label == format!("设备编号{i:05}"));
            serials += usize::from(date.contains(&(45292 + i).to_string()));
            dates += usize::from(date.contains(expected));
            plain += usize::from(number == "46789");
        }
        let boxes = (0..5000)
            .step_by(100)
            .filter(|i| {
                rows.iter().any(|(loc, text)| {
                    loc == &format!("验收清单{} · 文本框", i / 2500)
                        && text.contains(&format!("设备组核验状态{i:05}"))
                })
            })
            .count();
        assert!(!all.contains("不应收录") && lines.next().is_none());
        println!("{ext} IDs={ids} serials={serials} plain={plain} dates={dates} boxes={boxes} tagged={box_hits} notes=0 sample=ok");
        assert_eq!((ids, serials, plain), (5000, 5000, 5000));
        if env::args_os().nth(2).is_none() {
            assert_eq!((dates, boxes, box_hits), (5000, 50, 50));
        }
        reference = Some(rows);
    }
}
