//! Synthetic-only comparison driver for parser-tests/office_variants.py.
use perch_document::parse;
use std::{env, path::PathBuf};

fn main() {
    let directory = PathBuf::from(env::args_os().nth(1).expect("fixture directory"));
    let read = |file: &str| parse(&directory.join(file)).expect("read known Office fixture");
    let mut passed = true;
    for (ext, marker, expected) in [("xlsx", "安全审查事项", 32000), ("pptx", "演示页审查", 160)]
    {
        let a = read(&format!("original.{ext}"));
        let b = read(&format!("alias.{ext}"));
        let count = b
            .iter()
            .map(|(_, s)| s.matches(marker).count())
            .sum::<usize>();
        let ok = count == expected && a == b;
        println!("{ext} markers={count}/{expected} equal_text_and_locations={ok}");
        passed &= ok;
    }
    let reference = read("reference.xlsx");
    let ok = reference == read("export.xls") && reference == read("export.xlsx");
    println!("Sparse XML spreadsheet vs LibreOffice & openpyxl equal_text_and_locations={ok}");
    assert!(passed && ok);
}
