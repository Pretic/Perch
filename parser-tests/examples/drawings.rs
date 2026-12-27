//! Disposable fixtures from parser-tests/drawings.py only.
use perch_document::{parse, stream_sample};
use std::{env, path::PathBuf};

fn main() {
    let folder = PathBuf::from(env::args_os().nth(1).expect("fixture directory"));
    let read = |name: &str| {
        let file = folder.join(name);
        let chunks = parse(&file).unwrap();
        let mut sampled = Vec::new();
        stream_sample(&file, &mut |loc, text| {
            sampled.push((loc, text));
            Ok(())
        })
        .unwrap();
        assert_eq!(sampled, chunks);
        chunks
    };
    let word = read("variant.wps");
    let reference = read("reference.docx");
    let labels = ["示例项目页眉", "示例项目页脚"];
    println!(
        "Word referenced headers and footers {}/2, orphans {}",
        labels
            .iter()
            .filter(|s| word.iter().any(|(_, t)| t.contains(**s)))
            .count(),
        word.iter().filter(|(_, t)| t.contains("过期页眉")).count()
    );
    let mut all_ok = word == reference
        && labels
            .iter()
            .all(|s| word.iter().any(|(_, t)| t.contains(s)));
    for (file, count, marker) in [
        ("charts.et", 64, "考核图标题"),
        ("slides.dps", 96, "投产图标题"),
        ("slides.dps", 96, "投产系列"),
    ] {
        let docs = read(file);
        let hits = (0..count)
            .filter(|&i| {
                let key = format!("{marker}{i:02}");
                let loc = if file == "charts.et" {
                    format!("分项{i:02} · 图表")
                } else {
                    format!("幻灯片 {} · 图表", i + 1)
                };
                docs.iter()
                    .filter(|(l, t)| l == &loc && t.contains(&key))
                    .count()
                    == 1
            })
            .count();
        println!("{file} {marker} text and location {hits}/{count}");
        all_ok &= hits == count;
    }
    assert!(all_ok);
}
