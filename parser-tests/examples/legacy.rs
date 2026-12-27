//! Developer-only fixture check. Never prints document text or paths.
use perch_document::{parse, stream_sample, SEGMENT};
use std::{env, path::{Path, PathBuf}, thread};

fn check(root: &Path) {
    let cases: &[(&str, &[&str])] = &[
        ("word", &["第200项", "周转物资", "定期检验"]),
        ("sheet", &["检查清单", "第1000条", "试验单位"]),
        ("slides", &["第3项", "项目管理人员", "幻灯片 3"]),
    ];
    let mut checks = 0;
    for (family, markers) in cases {
        let originals = std::fs::read_dir(root).unwrap();
        let renamed = std::fs::read_dir(root.join("renamed")).unwrap();
        for entry in originals.chain(renamed) {
            let path = entry.unwrap().path();
            if !path.file_stem().is_some_and(|s| s == *family) {
                continue;
            }
            let chunks = parse(&path).expect("legacy document must be readable");
            let mut sampled = Vec::new();
            stream_sample(&path, &mut |loc, text| {
                sampled.push((loc, text));
                Ok(())
            })
            .expect("sampling must be available");
            assert_eq!(chunks.len(), sampled.len());
            assert!(chunks == sampled);
            assert!(chunks.iter().all(|(loc, body)| {
                !loc.is_empty() && !body.is_empty() && body.chars().count() <= SEGMENT
            }));
            for marker in *markers {
                let hit = chunks.iter().any(|(loc, text)| {
                    loc.contains(marker) || text.contains(marker)
                });
                assert!(hit, "expected fixture marker for {family}");
            }
            checks += 1;
        }
    }
    assert_eq!(checks, 17);
}

fn main() {
    let root = PathBuf::from(env::args_os().nth(1).expect("fixture directory"));
    let repeats = env::var("PERCH_LEGACY_REPEATS")
        .map(|n| n.parse::<usize>().unwrap())
        .unwrap_or(1)
        .clamp(1, 128);
    let workers = repeats.min(4);
    thread::scope(|scope| {
        let root = &root;
        for i in 0..workers {
            scope.spawn(move || {
                for _ in (i..repeats).step_by(workers) {
                    check(root);
                }
            });
        }
    });
    println!("17 Office/RTF fixtures x {repeats} rounds, {workers} workers, extraction and sampling agree");
}
