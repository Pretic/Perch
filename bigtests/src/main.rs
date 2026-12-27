use perch_document as parser;
use std::path::Path;
fn check(name: &str, need: &[&str], large: bool) {
    let path = Path::new("bigtests/fixtures").join(name);
    let size = path.metadata().unwrap().len();
    let now = std::time::Instant::now();
    let mut chunks = 0;
    let mut chars = 0;
    let mut found = vec![false; need.len()];
    let mut last = String::new();
    let mut tail = String::new();
    parser::stream(&path, &mut |loc, text| {
        assert!(!loc.is_empty() && !text.is_empty());
        let len = text.chars().count();
        assert!(len <= 760);
        chars += len;
        chunks += 1;
        for (flag, needle) in found.iter_mut().zip(need.iter()) {
            *flag |= text.contains(needle);
        }
        last = loc;
        tail = text;
        assert!(!tail.contains('�'));
        Ok(())
    })
    .unwrap();
    let elapsed = now.elapsed();
    for (flag, needle) in found.iter().zip(need.iter()) {
        assert!(*flag, "{name}: missing {needle}");
    }
    if large {
        assert!(size > 100 * 1024 * 1024);
        if !name.ends_with(".pdf") {
            assert!(chars > 3_000_000);
        }
    }
    if name == "large.xlsx" {
        assert!(tail.contains("第123项\t年度会议材料归档检查清单第0项\t年度会议材料归档检查清单第77777项\t末尾检索词大工作簿"), "{tail}");
    }
    println!("{name}: {size} bytes, {chars} chars incl. overlap, {chunks} chunks in {elapsed:?}, last={last}");
}

fn main() {
    let only = std::env::args().nth(1);
    let tests: &[(&str, &[&str])] = &[
        ("large.txt", &["跨块识别", "末尾检索词大文本"]),
        ("large.docx", &["会议资料摘要", "末尾检索词大文档"]),
        (
            "large.xlsx",
            &[
                "检查清单第499999项",
                "内联单元格数据复核",
                "末尾检索词大工作簿",
            ],
        ),
        ("mixed.xlsx", &["第99999项", "第394578项"]),
        ("single.docx", &["多字节&文档数据", "末尾&单节点标记"]),
        ("large.pdf", &["电力安全专家督查 2"]),
        ("gb18030.txt", &["跨块识别测试𠀀另一个编码", "末尾检索词"]),
        ("utf-16.txt", &["跨块识别测试𠀀另一个编码", "末尾检索词"]),
    ];
    for &(name, need) in tests {
        if only.as_deref().is_none_or(|x| x == name) {
            check(name, need, name.starts_with("large."));
        }
    }
    let mut calls = 0;
    let result = parser::stream(Path::new("bigtests/fixtures/large.txt"), &mut |_, _| {
        calls += 1;
        anyhow::bail!("用户取消")
    });
    assert_eq!(calls, 1);
    assert_eq!(result.unwrap_err().to_string(), "用户取消");
}
