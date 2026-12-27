use perch_document as parser;
use std::path::Path;
fn main() {
    let check = |name: &str, expected: &[&str]| {
        let path = Path::new("parser-tests/fixtures").join(name);
        let start = std::time::Instant::now();
        let result = parser::parse(&path);
        if expected.is_empty() {
            let err = result.unwrap_err();
            println!("{}: {err}", name);
            return 0;
        }
        let chunks = result.unwrap();
        let combined = chunks
            .iter()
            .map(|(l, t)| format!("{l}|{t}"))
            .collect::<Vec<_>>()
            .join("\n");
        for word in expected {
            assert!(
                combined.contains(word),
                "{}: missing {word} in {:?}",
                name,
                combined.chars().take(500).collect::<String>()
            );
        }
        for (l, t) in &chunks {
            assert!(t.chars().count() <= 760 && !t.is_empty() && !l.is_empty());
        }
        println!(
            "{name}: {} 片段，{:?}，首片位置 {}，末片位置 {}",
            chunks.len(),
            start.elapsed(),
            chunks[0].0,
            chunks.last().unwrap().0
        );
        chunks.len()
    };
    assert!(
        check(
            "长报告.docx",
            &[
                "第200项",
                "分割文本 & 承载能力",
                "周转物资",
                "定期检验",
                "年度评审",
                "责任单位"
            ]
        ) < 15
    );
    assert!(
        check(
            "检查表.xlsx",
            &[
                "检查清单",
                "第1000条",
                "作业承载率",
                "点检表",
                "试验单位",
                "A1&B1"
            ]
        ) < 60
    );
    check("工作簿.xlsx", &["实验室", "专家组", "质量监测", "2"]);
    check("演示文稿.pptx", &["第3项", "会议纪要", "纪要备注 2"]);
    check("中文页.pdf", &["电力安全专家督查", "第 2 页"]);
    check("扫描页.pdf", &[]);
    let pdf = Path::new("parser-tests/fixtures/中文页.pdf");
    assert_eq!(parser::pdf_count(pdf).unwrap(), 2);
    assert!(parser::pdf_image_pages(pdf, &[0, 1, 2, 3])
        .unwrap()
        .is_empty());
    assert!(parser::pdf_page(pdf, 3).is_err());
    let preview = parser::pdf_page(pdf, 2).unwrap();
    assert_eq!(preview.total, 2);
    assert!((1..=1100).contains(&preview.width) && (1..=1500).contains(&preview.height));
    assert_eq!(preview.pixels.len(), preview.width * preview.height * 4);
    drop(preview);
    let ocr = parser::pdf_ocr_page(pdf, 1).unwrap();
    assert!((1..=2400).contains(&ocr.width) && (1..=2400).contains(&ocr.height));
    assert_eq!(ocr.pixels.len(), ocr.width * ocr.height * 4);
    drop(ocr);
    check("gbk.txt", &["检查资料明细"]);
    check("long.md", &["甲乙丙丁+1234", "边界结尾"]);
    check("带BOM.docx", &["第200项", "正文 · 表 1 第 1–3 行"]);
    check("broken.docx", &[]);
    assert!(check("excess.txt", &["xxxxxxxxxx"]) > 3900);
    // Independent preview, search, and indexing threads can overlap PDF work.
    let readers = (0..4)
        .map(|_| {
            std::thread::spawn(|| {
                for _ in 0..5 {
                    let mut pages = 0;
                    parser::stream(
                        Path::new("parser-tests/fixtures/中文页.pdf"),
                        &mut |_, text| {
                            assert!(text.contains("电力安全专家督查"));
                            pages += 1;
                            Ok(())
                        },
                    )
                    .unwrap();
                    assert_eq!(pages, 2);
                }
            })
        })
        .collect::<Vec<_>>();
    for reader in readers {
        reader.join().unwrap();
    }
}
