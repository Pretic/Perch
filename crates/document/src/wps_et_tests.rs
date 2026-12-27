//! Narrow BIFF fixtures complement the independent writer in parser-tests/sheet52.py.
use super::*;
use std::io::Write;

fn rec(b: &mut Vec<u8>, kind: u16, data: &[u8]) {
    b.extend(kind.to_le_bytes());
    b.extend((data.len() as u16).to_le_bytes());
    b.extend_from_slice(data);
}
fn fixture(version: u8, cells: &[u8], epoch: u16) -> Result<String> {
    let mut doc = Container::create(crate::scratch()?)?;
    let mut bytes = Vec::new();
    rec(&mut bytes, 0x809, &[0, version, 5, 0]);
    rec(&mut bytes, 0x42, &936u16.to_le_bytes());
    rec(&mut bytes, 0x22, &epoch.to_le_bytes());
    for id in [0, 14, 31, 164, 165, 166] {
        let mut xf = vec![0u8; 20];
        xf[2] = id;
        rec(&mut bytes, 0xe0, &xf);
    }
    for (id, code) in [
        (164, "[$-804]yyyy\"年\"m\"月\"d\"日\";@"),
        (165, "0 \"ymd\""),
        (166, "hh:mm:ss"),
    ] {
        let mut d = vec![id, 0];
        if version == 6 {
            d.extend((code.encode_utf16().count() as u16).to_le_bytes());
            d.push(1);
            d.extend(code.encode_utf16().flat_map(u16::to_le_bytes));
        } else {
            let value = encoding_rs::GBK.encode(code).0;
            d.push(value.len() as u8);
            d.extend_from_slice(&value);
        }
        rec(&mut bytes, 0x41e, &d);
    }
    let mut bound = vec![0; 6];
    bound.push(1);
    if version == 6 {
        bound.push(0);
    }
    bound.push(b'A');
    let patch = bytes.len() + 4;
    rec(&mut bytes, 0x85, &bound);
    rec(&mut bytes, 10, &[]);
    let start = bytes.len() as u32;
    bytes[patch..patch + 4].copy_from_slice(&start.to_le_bytes());
    rec(&mut bytes, 0x809, &[0, version, 16, 0]);
    bytes.extend_from_slice(cells);
    rec(&mut bytes, 10, &[]);
    let mut stream = doc.create_stream("Workbook")?;
    stream.write_all(&bytes)?;
    stream.rewind()?;
    let mut result = String::new();
    let mut collector = Collector {
        emit: &mut |loc, text| {
            result.push_str(&format!("{loc}|{text}\n"));
            Ok(())
        },
        buf: String::new(),
        first: String::new(),
        last: String::new(),
        len: 0,
        emitted: false,
        remaining: None,
    };
    workbook(stream, &mut collector)?;
    Ok(result)
}

#[test]
fn dbcs_and_surrogate_continue_boundaries() -> Result<()> {
    for (version, text) in [(5, "验收合格"), (6, "验𠀀收")] {
        let raw = if version == 5 {
            encoding_rs::GBK.encode(text).0.into_owned()
        } else {
            text.encode_utf16().flat_map(u16::to_le_bytes).collect()
        };
        let unit = if version == 5 { 1 } else { 2 };
        for cut in (unit..raw.len()).step_by(unit) {
            let mut data = vec![0; 6];
            data.extend(((raw.len() / unit) as u16).to_le_bytes());
            let mut tail = vec![];
            if version == 6 {
                data.push(1);
                tail.push(1);
            }
            data.extend_from_slice(&raw[..cut]);
            tail.extend_from_slice(&raw[cut..]);
            let mut cells = vec![];
            rec(&mut cells, 0x204, &data);
            assert!(fixture(version, &cells, 0).is_err());
            rec(&mut cells, 0x3c, &tail);
            assert_eq!(
                fixture(version, &cells, 0)?,
                format!("A · 第 1 行|{text}\n")
            );
        }
    }
    Ok(())
}

#[test]
fn styles_and_cached_values_keep_exact_serials() -> Result<()> {
    let mut cells = vec![];
    for (col, style) in [0, 1, 2, 3, 4, 5, 200].into_iter().enumerate() {
        let mut d = vec![0, 0, col as u8, 0, style, 0];
        d.extend(45292f64.to_le_bytes());
        rec(&mut cells, 0x203, &d);
    }
    let mut d = vec![0, 0, 7, 0, 3, 0];
    d.extend(45292.5f64.to_le_bytes());
    d.extend([0; 8]);
    rec(&mut cells, 6, &d);
    let mut mul = vec![0, 0, 8, 0];
    for index in [0u16, 1] {
        mul.extend(index.to_le_bytes());
        mul.extend((45292u32 * 4 + 2).to_le_bytes());
    }
    mul.extend(9u16.to_le_bytes());
    rec(&mut cells, 0xbd, &mul);
    for version in [5, 6] {
        let val = fixture(version, &cells, 0)?;
        assert_eq!(val.matches("45292").count(), 10);
        assert_eq!(val.matches("2024-01-01").count(), 5);
        assert!(val.contains("2024-01-01〔45292.5〕\t45292\t2024-01-01〔45292〕"));
        assert_eq!(
            fixture(version, &cells, 1)?.matches("2028-01-02").count(),
            5
        );
        assert!(!fixture(version, &cells, 2)?.contains('〔'));
    }
    Ok(())
}

#[test]
fn boxes_skip_notes_secret_input_orphan_and_truncated_strings() {
    let mut boxes = boxes::Boxes::default();
    for (kind, flags, expected) in [
        (0x19, 0, None),
        (0xd, 0, None),
        (6, 128, None),
        (2, 0, Some("A𠀀")),
        (0x1e, 0, Some("A𠀀")),
    ] {
        let mut obj = [0; 22];
        obj[..5].copy_from_slice(&[21, 0, 18, 0, kind]);
        let mut txo = [0; 18];
        txo[1] = flags;
        txo[10] = 3;
        txo[12] = 16;
        assert!(boxes.observe(0x5d, &obj).is_none());
        boxes.observe(0xec, &[]);
        boxes.observe(0x1b6, &txo);
        assert!(boxes.observe(0x3c, &[0, b'A']).is_none());
        assert!(boxes.observe(0x3c, &[1, 64, 216]).is_none());
        assert_eq!(boxes.observe(0x3c, &[1, 0, 220]).as_deref(), expected);
        boxes.observe(0x1b6, &txo);
        assert!(boxes.observe(0x3c, &[0, b'X', b'Y', b'Z']).is_none());
        boxes.observe(0x5d, &obj);
        boxes.observe(0x1b6, &txo);
        assert!(boxes.observe(0x3c, &[1, 0]).is_none());
        assert!(boxes.observe(0x3c, &[0, b'X', b'Y', b'Z']).is_none());
    }
}

#[test]
fn print_titles_exclude_dynamic_fields_and_saved_views() -> Result<()> {
    assert_eq!(boxes::print_text("&L&Z&F&C&A&R&P/&N &D &T"), None);
    assert_eq!(
        boxes::print_text("&C&\"宋体,加粗\"&12合&&作&B项目&B&K336699计划&R&P").as_deref(),
        Some("合&作项目计划")
    );
    let mut cells = vec![];
    rec(&mut cells, 0x14, b"\x04\0\0&CAB");
    rec(&mut cells, 0x15, b"\xff\0\0x");
    rec(&mut cells, 0x1aa, &[]);
    rec(&mut cells, 0x14, b"\x05\0\0&COLD");
    assert_eq!(fixture(6, &cells, 0)?, "A · 页眉|AB\n");
    Ok(())
}
