//! Minimal binary Word containers generated in memory. No customer files.
use super::*;
use std::{
    io::Write,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
fn fixture(doc: &[u8], table: &[u8]) -> Result<Fixture> {
    static N: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "perch-word52-{}-{}.wps",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)?;
    let guard = Fixture(path);
    let mut ole = Container::create(file)?;
    for (name, bytes) in [("WordDocument", doc), ("0Table", table)] {
        if !bytes.is_empty() {
            let mut stream = ole.create_stream(name)?;
            stream.write_all(bytes)?;
            stream.flush()?;
        }
    }
    ole.flush()?;
    Ok(guard)
}
fn put(b: &mut [u8], i: usize, n: usize) {
    b[i..i + 4].copy_from_slice(&(n as u32).to_le_bytes());
}
fn piece_table(entries: &[(usize, usize)]) -> Vec<u8> {
    let mut b = vec![0; 9 + 12 * entries.len()];
    b[0] = 2;
    put(&mut b, 1, 4 + entries.len() * 12);
    for (i, (end, offset)) in entries.iter().enumerate() {
        put(&mut b, 9 + 4 * i, *end);
        put(&mut b, 11 + 4 * entries.len() + 8 * i, *offset);
    }
    b
}
fn doc6(body: &[u8], unit: usize) -> Vec<u8> {
    let mut b = vec![0; 768];
    b[..4].copy_from_slice(&[0xdc, 0xa5, 104, 0]);
    if unit == 2 {
        b[11] = 0x10;
        b[6..8].copy_from_slice(&0x0804u16.to_le_bytes());
    }
    put(&mut b, 24, 768);
    put(&mut b, 28, 768 + body.len());
    put(&mut b, 32, 768 + body.len());
    put(&mut b, 52, body.len() / unit);
    b.extend(body);
    b
}

#[test]
fn old_word_reads_only_body_rejects_locked_and_bad_bounds() -> Result<()> {
    for version in [101, 104] {
        let mut doc = doc6(b"Plan\x13HYPERLINK secret\x14OK\x15\r", 1);
        doc[2] = version;
        doc.extend(b"OLD_DRAFT");
        assert_eq!(parse(&fixture(&doc, &[])?.0)?[0].1, "PlanOK");
        for flag in [0x0100u16, 0x8000, 0x0004, 0x0002] {
            doc[10..12].copy_from_slice(&flag.to_le_bytes());
            assert!(parse(&fixture(&doc, &[])?.0).is_err());
        }
        doc[10..12].fill(0);
        put(&mut doc, 52, u32::MAX as usize);
        assert!(parse(&fixture(&doc, &[])?.0).is_err());
    }
    Ok(())
}

#[test]
fn old_word_fast_save_only_current_pieces() -> Result<()> {
    let mut doc = doc6(b"PlanGONE2026\r", 1);
    doc[10] = 4;
    let clx = piece_table(&[(4, 768), (9, 776)]);
    put(&mut doc, 52, 9);
    put(&mut doc, 352, 781);
    put(&mut doc, 356, clx.len());
    put(&mut doc, 32, 781 + clx.len());
    doc.extend(&clx);
    assert_eq!(parse(&fixture(&doc, &[])?.0)?[0].1, "Plan2026");
    put(&mut doc, 781 + 11 + 8 + 8, 781);
    assert!(parse(&fixture(&doc, &[])?.0).is_err());
    Ok(())
}

#[test]
fn old_word_east_asian_cells_and_column_break() -> Result<()> {
    let doc = doc6(
        &[
            0xd0, 0xd6, 0xc4, 0xce, 0x07, 0, b'A', 0, 0x0e, 0, b'B', 0, 13, 0,
        ],
        2,
    );
    assert_eq!(parse(&fixture(&doc, &[])?.0)?[0].1, "中文\tA\nB");
    Ok(())
}

fn modern(chars: usize, table: &[u8]) -> Vec<u8> {
    let mut b = vec![0; 1024];
    b[..4].copy_from_slice(&[0xec, 0xa5, 193, 0]);
    put(&mut b, 76, chars);
    put(&mut b, 422, table.len());
    b
}
#[test]
fn fragmented_unicode_and_mixed_width_while_hiding_fields() -> Result<()> {
    let table = piece_table(&[(2, 1024), (3, 1036), (7, 0x40000000 + 2 * 1040), (10, 1050)]);
    let mut doc = modern(10, &table);
    doc.resize(1060, 0);
    doc[1024..1028].copy_from_slice(&[b'A', 0, 0x3d, 0xd8]);
    doc[1036..1038].copy_from_slice(&[0, 0xde]);
    doc[1040..1044].copy_from_slice(b"\x13KEY");
    doc[1050..1056].copy_from_slice(&[0x14, 0, b'B', 0, 0x15, 0]);
    assert_eq!(parse(&fixture(&doc, &table)?.0)?[0].1, "A😀B");
    put(&mut doc, 64, 1055);
    assert!(parse(&fixture(&doc, &table)?.0).is_err());
    Ok(())
}

#[test]
fn unanchored_reused_and_final_boxes_and_comments_are_not_emitted() -> Result<()> {
    let strings = [
        "ok\x08\r",
        "COMMENT\r",
        "Visible\r",
        "Unreferenced\r",
        "Deleted\r",
        "Spare\r",
    ];
    let mut table = piece_table(&[(strings.concat().len() + 1, 1024)]);
    let mut doc = modern(strings[0].len(), &table);
    put(&mut doc, 92, strings[1].len());
    put(&mut doc, 100, strings[2..].concat().len());
    doc.extend(
        (strings.concat() + "\r")
            .encode_utf16()
            .flat_map(u16::to_le_bytes),
    );
    put(&mut doc, 154 + 8 * 40, table.len());
    put(&mut doc, 158 + 8 * 40, 34);
    let mut anchors = vec![0; 34];
    put(&mut anchors, 0, 2);
    put(&mut anchors, 4, 4);
    put(&mut anchors, 8, 32);
    table.extend(anchors);
    let mut boxes = vec![0; 4 + 4 * 26];
    let mut end = 0;
    for i in 0..4 {
        end += strings[2 + i].len();
        put(&mut boxes, 4 * (i + 1), end);
        put(&mut boxes, 20 + 22 * i + 14, if i == 1 { 33 } else { 32 });
    }
    boxes[20 + 44 + 8] = 1;
    put(&mut doc, 154 + 8 * 56, table.len());
    put(&mut doc, 158 + 8 * 56, boxes.len());
    table.extend(boxes);
    let file = fixture(&doc, &table)?;
    let all = parse(&file.0)?;
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].1, "ok");
    assert_eq!(all[1].1, "Visible");
    assert!(all[1].0.contains("文本框"));
    let mut count = 0;
    assert!(stream(&file.0, &mut |_, _| {
        count += 1;
        ensure!(count == 1, "cancelled");
        Ok(())
    })
    .is_err());
    assert_eq!(count, 2);
    put(&mut doc, 154 + 8 * 56, u32::MAX as usize);
    assert_eq!(parse(&fixture(&doc, &table)?.0)?.len(), 1);
    Ok(())
}

#[test]
fn old_word_large_complex_storage_refuses_bad_tables() -> Result<()> {
    // Real CP order can differ from physical order. Allocate reversed runs
    // separated by unrelated old bytes. Never search those gaps.
    let n = 4096;
    let mut doc = doc6(&[], 1);
    doc[2] = 101;
    doc[10] = 4;
    let mut entries = Vec::new();
    for i in 0..n {
        doc.extend(format!("T{:04}\rGONE", n - i - 1).as_bytes());
        entries.push(((i + 1) * 6, 768 + (n - i - 1) * 10));
    }
    let mut clx = piece_table(&entries);
    let offset = doc.len();
    put(&mut doc, 28, offset);
    put(&mut doc, 52, n * 6);
    put(&mut doc, 352, offset);
    put(&mut doc, 356, clx.len());
    put(&mut doc, 32, offset + clx.len());
    doc.extend(&clx);
    let text = parse(&fixture(&doc, &[])?.0)?
        .into_iter()
        .map(|(_, s)| s)
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(text.lines().count(), n);
    for (i, s) in text.lines().enumerate() {
        assert_eq!(s, format!("T{i:04}"))
    }
    put(&mut clx, 9 + 4 * (n - 2), 2);
    doc[offset..].copy_from_slice(&clx);
    assert!(parse(&fixture(&doc, &[])?.0).is_err());
    put(&mut doc, 356, u32::MAX as usize);
    assert!(parse(&fixture(&doc, &[])?.0).is_err());
    Ok(())
}

#[test]
fn old_word_never_reads_glossary_macro_or_annotation_text() -> Result<()> {
    let mut doc = doc6(b"Live\rMACRO\rCOMMENT\r", 1);
    doc[2] = 101;
    put(&mut doc, 52, 5);
    put(&mut doc, 64, 6);
    put(&mut doc, 68, 8);
    assert_eq!(parse(&fixture(&doc, &[])?.0)?[0].1, "Live");
    for (at, bad) in [
        (14, 123),
        (24, 128),
        (28, 797),
        (32, 700),
        (64, 100000),
        (68, 100000),
    ] {
        let mut damaged = doc.clone();
        put(&mut damaged, at, bad);
        assert!(parse(&fixture(&damaged, &[])?.0).is_err());
    }
    doc[10] = 2;
    assert!(parse(&fixture(&doc, &[])?.0).is_err());
    Ok(())
}
