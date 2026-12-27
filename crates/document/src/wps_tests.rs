//! Small deterministic fixtures; no WPS install or user data required.
use super::*;
use std::{
    io::Write,
    path::PathBuf,
    sync::atomic::{AtomicU32, Ordering},
};

struct Test(PathBuf);
impl Test {
    fn file(ext: &str) -> Result<(Self, File)> {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!(
            "perch-wps-test-{}-{}.{ext}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let f = std::fs::OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&p)?;
        Ok((Self(p), f))
    }
    fn ole(ext: &str, parts: &[(&str, &[u8])]) -> Result<Self> {
        let (file, f) = Self::file(ext)?;
        let mut doc = Container::create(f)?;
        for (name, b) in parts {
            let mut stream = doc.create_stream(name)?;
            stream.write_all(b)?;
            stream.flush()?;
        }
        doc.flush()?;
        Ok(file)
    }
    fn value(&self) -> Result<String> {
        Ok(parse(&self.0)?
            .into_iter()
            .map(|(loc, text)| format!("{loc} {text}"))
            .collect::<Vec<_>>()
            .join("\n"))
    }
}
impl Drop for Test {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}
fn put32(b: &mut [u8], i: usize, n: u32) {
    b[i..i + 4].copy_from_slice(&n.to_le_bytes())
}

#[test]
fn extensions_and_xml_package_detection() -> Result<()> {
    for ext in ["WPS", "et", "dps", "doc", "dot", "xls", "xlt", "ppt", "pot", "pps"] {
        assert!(supported(&ext.to_lowercase()));
        let (file, f) = Test::file(ext)?;
        let mut z = zip::ZipWriter::new(f);
        z.start_file(
            "word/document.xml",
            zip::write::SimpleFileOptions::default(),
        )?;
        z.write_all(
            "<w:document><w:body><w:p><w:r><w:t>全文验证</w:t></w:r></w:p></w:body></w:document>"
                .as_bytes(),
        )?;
        drop(z.finish()?);
        assert!(file.value()?.contains("全文验证"));
    }
    let (file, mut f) = Test::file("et")?;
    f.write_all("<table><tr><td>字段</td><td>高压</td></tr></table>".as_bytes())?;
    drop(f);
    let v = file.value()?;
    assert!(v.contains("高压") && !v.contains("table"));
    Ok(())
}

#[test]
fn word_piece_table_uses_live_text_and_skips_field_codes() -> Result<()> {
    let mut doc = vec![0; 1024];
    doc[..4].copy_from_slice(&[0xec, 0xa5, 0xc1, 0]);
    let src = wide("方案\u{13}HYPERLINK old\u{14}已公开\u{15}\r");
    let n = src.len() as u32 / 2;
    put32(&mut doc, 76, n);
    put32(&mut doc, 422, 21);
    doc[512..512 + src.len()].copy_from_slice(&src);
    doc.extend_from_slice(&wide("已删除的历史段落"));
    let mut clx = vec![2; 21];
    put32(&mut clx, 1, 16);
    put32(&mut clx, 5, 0);
    put32(&mut clx, 9, n);
    put32(&mut clx, 15, 512);
    for ext in ["wps", "WPT", "DOC", "dot", "docx"] {
        let file = Test::ole(ext, &[("WordDocument", &doc), ("0Table", &clx)])?;
        let v = file.value()?;
        assert!(v.contains("方案已公开") && !v.contains("HYPERLINK") && !v.contains("已删除"));
    }
    put32(&mut clx, 15, 0x3fffffff);
    assert!(
        Test::ole("wps", &[("WordDocument", &doc), ("0Table", &clx)])?
            .value()
            .is_err()
    );
    Ok(())
}

fn rec(b: &mut Vec<u8>, typ: u16, d: &[u8]) {
    b.extend(typ.to_le_bytes());
    b.extend((d.len() as u16).to_le_bytes());
    b.extend(d);
}
#[test]
fn et_continuation_mixed_width_sparse_cells_and_rk() -> Result<()> {
    let mut b = Vec::new();
    rec(&mut b, 0x809, &[0, 6, 5, 0]);
    let sheet = b.len() + 4;
    rec(&mut b, 0x85, &[0, 0, 0, 0, 0, 0, 1, 0, b'A']);
    rec(&mut b, 0xfc, &[1, 0, 0, 0, 1, 0, 0, 0, 4, 0, 0, b'Q', b'1']);
    let mut more = vec![1];
    more.extend(wide("进度"));
    rec(&mut b, 0x3c, &more);
    rec(&mut b, 10, &[]);
    let n = b.len() as u32;
    put32(&mut b, sheet, n);
    rec(&mut b, 0x809, &[0, 6, 16, 0]);
    rec(&mut b, 0xfd, &[9, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    rec(&mut b, 0x27e, &[9, 0, 2, 0, 0, 0, 170, 0, 0, 0]); // 42
    rec(&mut b, 10, &[]);
    for ext in ["et", "eTt", "XLS", "xlt", "xlsx"] {
        let v = Test::ole(ext, &[("Workbook", &b)])?.value()?;
        assert!(v.contains("A · 第 10 行 Q1进度\t\t42"), "{v}");
    }
    Ok(())
}
fn atom(typ: u16, container: bool, data: &[u8]) -> Vec<u8> {
    let mut r = vec![if container { 15 } else { 0 }, 0];
    r.extend(typ.to_le_bytes());
    r.extend((data.len() as u32).to_le_bytes());
    r.extend(data);
    r
}
#[test]
fn dps_presentation_ignores_unreferenced_drawing() -> Result<()> {
    let mut list = atom(1011, false, &2u32.to_le_bytes());
    list.extend(atom(4008, false, b"Q1"));
    let mut f = atom(1000, true, &atom(4080, true, &list));
    f.extend(atom(1006, true, &atom(4000, false, &wide("历史版本"))));
    let slide = f.len() as u32;
    f.extend(atom(
        1006,
        true,
        &atom(0xf00d, false, &atom(4000, false, &wide("项目实施"))),
    ));
    let dir = f.len() as u32;
    let mut entries = vec![1, 0, 0x20, 0, 0, 0, 0, 0];
    entries.extend(slide.to_le_bytes());
    f.extend(atom(6002, false, &entries));
    let mut current = vec![0; 20];
    current[2..4].copy_from_slice(&4086u16.to_le_bytes());
    put32(&mut current, 12, 0xe391c05f);
    put32(&mut current, 16, f.len() as u32);
    let mut info = vec![0; 28];
    put32(&mut info, 12, dir);
    put32(&mut info, 16, 1);
    f.extend(atom(4085, false, &info));
    for ext in ["dps", "dpt", "PPT", "pot", "pps", "pptx"] {
        let file = Test::ole(ext, &[("Current User", &current), ("PowerPoint Document", &f)])?;
        let v = file.value()?;
        assert!(v.contains("项目实施") && v.contains("Q1") && !v.contains("历史版本"));
    }
    Ok(())
}

#[test]
fn encrypted_broken_or_unknown_documents_do_not_fall_back_to_raw_strings() -> Result<()> {
    let file = Test::ole("wps", &[("EncryptedPackage", b"private")])?;
    assert!(file.value().unwrap_err().to_string().contains("加密"));
    let file = Test::ole("dps", &[("Summary", b"private")])?;
    assert!(file.value().is_err());
    let (file, mut f) = Test::file("et")?;
    f.write_all(b"\x00junk\x00data")?;
    drop(f);
    assert!(file.value().is_err());
    Ok(())
}

fn bytes(ext: &str, data: &[u8]) -> Result<Test> {
    let (file, mut f) = Test::file(ext)?;
    f.write_all(data)?;
    Ok(file)
}

#[test]
fn office_rejects_binary_garbage_broken_archives_and_encryption() -> Result<()> {
    for ext in ["doc", "xls", "ppt", "docx", "xlsx", "pptx", "rtf", "wpt", "ett", "dpt"] {
        for bad in [b"PK\x03\x04damaged".as_slice(), OLE, b"\x00not a document", b"%PDF-1.6"] {
            let err = bytes(ext, bad)?.value().unwrap_err();
            assert!(!format!("{err:#}").contains("EOCD"));
            assert_ne!(sample_failure(&err), "encrypted");
        }
        let err = Test::ole(ext, &[("EncryptedPackage", b"hidden")])?.value().unwrap_err();
        assert_eq!(sample_failure(&err), "encrypted");
    }
    assert_eq!(sample_failure(&bytes("xlsx", b"invalid")?.value().unwrap_err()), "unsupported");
    let mut protected = Vec::new();
    rec(&mut protected, 0x809, &[0, 6, 5, 0]);
    rec(&mut protected, 0x2f, &[1,2,3,4]);
    assert_eq!(sample_failure(&Test::ole("xls", &[("Workbook", &protected)])?.value().unwrap_err()), "encrypted");
    Ok(())
}

#[test]
fn excel_95_byte_labels_use_declared_chinese_codepage() -> Result<()> {
    let mut workbook = Vec::new();
    rec(&mut workbook, 0x809, &[0, 5, 5, 0]);
    rec(&mut workbook, 0x42, &936u16.to_le_bytes());
    let sheet = workbook.len() + 4;
    let mut bound = vec![0, 0, 0, 0, 0, 0, 4];
    bound.extend_from_slice(&encoding_rs::GBK.encode("清单").0);
    rec(&mut workbook, 0x85, &bound);
    rec(&mut workbook, 10, &[]);
    let offset = workbook.len() as u32;
    put32(&mut workbook, sheet, offset);
    rec(&mut workbook, 0x809, &[0, 5, 16, 0]);
    let mut label = vec![3, 0, 0, 0, 0, 0, 8, 0];
    label.extend_from_slice(&encoding_rs::GBK.encode("会务经费").0);
    rec(&mut workbook, 0x204, &label);
    rec(&mut workbook, 10, &[]);
    let text = Test::ole("xls", &[("Book", &workbook)])?.value()?;
    assert!(text.contains("清单 · 第 4 行 会务经费"), "{text}");
    Ok(())
}

#[test]
fn rtf_handles_font_charsets_unicode_pairs_and_ignores_hidden_groups() -> Result<()> {
    let src = br"{\rtf1\ansi\ansicpg1252{\fonttbl{\f0\fcharset0 Arial;}{\f1\fcharset134 SimSun;}}
      {\info{\title SECRET}}{\f1\'d6\'d0\'ce\'c4}\u-10179?\u-8704?\par
      {\*\generator SECRET}{\deleted SECRET}{\v SECRET}{\pict\bin3 {}x}
      {\field{\*\fldinst HYPERLINK SECRET}{\fldrslt A\{B\}}}\uc2\u20013\'d6\'d0\u25991ab}SECRET";
    for ext in ["rtf", "doc", "docx", "wps"] {
        let v = bytes(ext, src)?.value()?;
        assert!(v.contains("中文😀") && v.contains("A{B}中文"), "{v}");
        assert!(!v.contains("SECRET") && !v.contains("SimSun"), "{v}");
    }
    let s = bytes("doc", br"{\rtf1\ansi\ansicpg936 \'d6\'d0\'ce\'c4}")?.value()?;
    assert!(s.contains("中文"));
    Ok(())
}

#[test]
fn rtf_respects_nesting_and_callback_boundaries() -> Result<()> {
    for bad in [r"{\rtf1", r"{\rtf1\bin20 {x}}", r"{\rtf1\'gg}", r"{\rtf1\uc9999 text}",r"{\rtf1\u9999999999999999999999999?}"] {
        assert!(bytes("rtf", bad.as_bytes())?.value().is_err(), "{bad}");
    }
    let nested = format!("{{\\rtf1 {}x{}", "{".repeat(256), "}".repeat(257));
    assert_eq!(sample_failure(&bytes("rtf", nested.as_bytes())?.value().unwrap_err()), "limit");
    let long = format!("{{\\rtf1 {}}}", "x".repeat(90000));
    let f = bytes("rtf", long.as_bytes())?;
    let mut calls = 0;
    let result = stream_sample(&f.0, &mut |_, text| {
        assert!(text.chars().count() <= SEGMENT);
        calls += 1;
        bail!("stop")
    });
    assert_eq!(calls, 1);
    assert_eq!(result.unwrap_err().to_string(), "stop");
    Ok(())
}

#[test]
fn html_xml_and_plain_office_exports_have_rows_and_no_active_content() -> Result<()> {
    let markup = "<HTML><HEAD><style>SECRET</style></HEAD><body><!-- SECRET -->\
                  <script>if(x < 1){}SECRET</script><table><tr><td>专家<b>评审</b></td>\
                  <td x='a>b'>甲&amp;乙</td></tr><tr><td>地区</td><td>江苏</td></tr></table></body></HTML>";
    let mut utf16 = vec![255,254];
    utf16.extend(wide(markup));
    for data in [markup.as_bytes(), &encoding_rs::GBK.encode(markup).0, &utf16] {
        let v = bytes("xls", data)?.value()?;
        assert!(v.contains("专家评审\t甲&乙\n地区\t江苏"), "{v}");
        assert!(!v.contains("SECRET"));
    }
    let xml = "<?xml version='1.0'?><Workbook><ss:Row><Cell><Data>编号</Data></Cell>\
               <Cell><Data><![CDATA[A&1]]></Data></Cell></ss:Row></Workbook>";
    for ext in ["xls","xlsx","et"] {
        let v = bytes(ext, xml.as_bytes())?.value()?;
        assert!(v.contains("编号\tA&1"), "{v}");
    }
    assert!(bytes("xls", &encoding_rs::GBK.encode("经费\t2035\n小计\t800").0)?.value()?.contains("经费\t2035"));
    Ok(())
}

#[test]
fn spreadsheet_xml_export_has_original_sparse_rows_and_multiple_sheets() -> Result<()> {
    let xml = "<?xml version='1.0'?><Workbook xmlns:ss='urn:schemas-microsoft-com:office:spreadsheet'>\
        <DocumentProperties><Author>HIDDEN</Author></DocumentProperties>\
        <Worksheet ss:Name='试验&amp;审查'><Table>\
        <Row/><Row ss:Index='18'><Cell ss:MergeAcross='1'><Data>工作组</Data></Cell>\
        <Cell><Data><![CDATA[甲&乙]]></Data><Comment><Data>HIDDEN</Data></Comment></Cell>\
        <Cell ss:Index='6' ss:Formula='HIDDEN'><Data>702</Data></Cell></Row>\
        <Row/><Row><Cell><Data>末行</Data></Cell></Row></Table>\
        <WorksheetOptions><Other>HIDDEN</Other></WorksheetOptions></Worksheet>\
        <Worksheet ss:Name='核对'><Table><Row><Cell><Data>第二表</Data></Cell></Row>\
        </Table></Worksheet></Workbook>";
    let mut wide_xml=vec![255,254];
    wide_xml.extend(wide(xml));
    for data in [xml.as_bytes(), &encoding_rs::GBK.encode(xml).0, &wide_xml] {
        let f=bytes("xls",data)?;
        let expected=vec![
            ("试验&审查 · 第 18–20 行".to_owned(), "工作组\t\t甲&乙\t\t\t702\n末行".to_owned()),
            ("核对 · 第 1 行".to_owned(), "第二表".to_owned())
        ];
        assert_eq!(parse(&f.0)?,expected);
        let mut got=Vec::new();
        stream_sample(&f.0,&mut |loc,text| {got.push((loc,text));Ok(())})?;
        assert_eq!(got,expected);
    }
    for bad in [xml.replace("Index='18'", "Index='0'"),xml.replace("Index='6'", "Index='99999999999'"),xml.replace("</Worksheet></Workbook>","")] {
        assert_eq!(sample_failure(&bytes("et",bad.as_bytes())?.value().unwrap_err()),"malformed");
    }
    Ok(())
}

#[test]
fn templates_require_matching_office_structure() -> Result<()> {
    for ext in ["wpt", "ett", "dpt"] {
        assert!(supported(ext));
        for payload in [
            "ordinary text", "<table><tr><td>text</td></tr></table>",
            "<?xml version='1.0'?><unrelated>text</unrelated>", r"{\rtf1 private}",
        ] {
            assert!(bytes(ext, payload.as_bytes())?.value().is_err());
        }
        let (file, f) = Test::file(ext)?;
        let mut z = zip::ZipWriter::new(f);
        z.start_file("word/document.xml", zip::write::SimpleFileOptions::default())?;
        z.write_all(b"<w:document><w:body><w:p><w:r><w:t>TEXT</w:t></w:r></w:p></w:body></w:document>")?;
        drop(z.finish()?);
        if ext == "wpt" {
            assert!(file.value()?.contains("TEXT"));
        } else {
            assert!(file.value().is_err());
        }
    }
    Ok(())
}

#[test]
fn bomless_utf16_sheet_prefixes_keep_real_row_locations() -> Result<()> {
    let xml = " \r\n<ss:Workbook xmlns:ss='urn:schemas-microsoft-com:office:spreadsheet'>\
        <ss:Worksheet ss:Name='用量'><ss:Table><ss:Row ss:Index='27'>\
        <ss:Cell><ss:Data ss:Type='String'>复核 😀</ss:Data></ss:Cell>\
        </ss:Row></ss:Table></ss:Worksheet></ss:Workbook>";
    let be: Vec<_> = xml.encode_utf16().flat_map(u16::to_be_bytes).collect();
    for data in [wide(xml), be, xml.as_bytes().to_vec()] {
        for ext in ["xls", "et", "xlsx"] {
            let f = bytes(ext, &data)?;
            let content = parse(&f.0)?;
            assert_eq!(content, [("用量 · 第 27 行".to_owned(), "复核 😀".to_owned())]);
            let mut actual = Vec::new();
            stream_sample(&f.0, &mut |loc, text| {
                actual.push((loc, text));
                Ok(())
            })?;
            assert_eq!(actual, content);
        }
    }
    for s in ["<random>不得输出</random>", "二进制 A", "plain"] {
        assert!(bytes("xls", &wide(s))?.value().is_err());
    }
    Ok(())
}

#[test]
fn single_file_web_exports_read_only_the_inline_root() -> Result<()> {
    let mime = "From: <Saved by Office>\r\nMIME-Version: 1.0\r\n\
        Content-Type: multipart/related; type=\"text/html\";\r\n\tboundary=\"_part1\"; start=\"<body>\"\r\n\r\n\
        PREAMBLE\r\n--_part1\r\nContent-ID: <body>\r\n\
        Content-Type: text/html; charset=gb2312\r\nContent-Transfer-Encoding: quoted-printable\r\n\
        Content-Location: file:///NOT_A_DOCUMENT\r\n\r\n<html><head><title>HIDDEN</title></head>\
        <body><table><tr><td>=D6=D0=\r\n=CE=C4</td><td>Q1&amp;Q2</td></tr></table>\
        <script>HIDDEN</script><iframe>HIDDEN</iframe></body></html>\r\n\
        --_part1\r\nContent-Type: text/html\r\n\r\n<p>HIDDEN</p>\r\n--_part1--\r\n";
    for ext in ["doc", "wps", "xls", "xlsx", "docx"] {
        let file = bytes(ext, mime.as_bytes())?;
        assert_eq!(file.value()?, "第 1 行 中文\tQ1&Q2");
    }
    for bad in [
        mime.replace("Content-ID: <body>", "Content-ID: <other>"),
        mime.replace("Content-ID:", "Content-Disposition: attachment\r\nContent-ID:"),
        mime.replace("=D6", "=QZ"),
        mime.replace("charset=gb2312", "charset=unknown"),
        mime.replace("quoted-printable", "nonstandard"),
        mime.replace("text/html; charset", "application/octet-stream; charset"),
        mime.split("\r\n--_part1\r\nContent-Type:").next().unwrap().to_string(),
    ] {
        assert!(bytes("doc", bad.as_bytes())?.value().is_err());
    }
    Ok(())
}

#[test]
fn base64_export_rejects_truncation_and_hidden_content() -> Result<()> {
    let head = "MIME-Version: 1.0\nContent-Type: text/html; charset=UTF-8\nContent-Transfer-Encoding: base64\n\n";
    let body = "PGh0bWw+PGJvZHk+5qC46aqM5rWL6K+VPC9ib2R5PjwvaHRtbD4=";
    let doc = bytes("doc", format!("{head}{body}").as_bytes())?;
    assert_eq!(doc.value()?, "第 1 行 核验测试");
    for data in ["<xyz>", "AAA", "Q===", "QQ==QQ==", "AB==", "QQ=A"] {
        assert!(bytes("doc", format!("{head}{data}").as_bytes())?.value().is_err());
    }
    let header = format!("MIME-Version: 1.0\nSubject: {}\n\n", "Q".repeat(32768));
    let err = bytes("xls", header.as_bytes())?.value().unwrap_err();
    assert_eq!(sample_failure(&err), "limit");
    Ok(())
}

#[test]
fn office_rejects_conflicting_or_duplicated_main_parts() -> Result<()> {
    for extra in ["XL/workbook.xml", "PPT/presentation.xml", "WORD/document.xml"] {
        let (file, f) = Test::file("docx")?;
        let mut z = zip::ZipWriter::new(f);
        for part in ["word/document.xml",extra] {
            z.start_file(part, zip::write::SimpleFileOptions::default())?;
            z.write_all(b"<document><p><t>UNEXPECTED</t></p></document>")?;
        }
        drop(z.finish()?);
        let mut calls = 0;
        let err = stream(&file.0,&mut |_,_| { calls += 1; Ok(()) }).unwrap_err();
        assert_eq!(sample_failure(&err), "unsupported");
        assert_eq!(calls,0);
    }
    Ok(())
}

#[test]
fn office_export_blocks_declared_entities_and_propagates_cancel() -> Result<()> {
    for xml in [
        "<!DOCTYPE Workbook [<!ENTITY x 'ignored'>]><Workbook/>",
        "<?xml version='1.0'?><!DOCTYPE Workbook [<!ENTITY x 'ignored'>]><Workbook/>",
    ] {
        assert!(bytes("xls", xml.as_bytes())?.value().is_err());
    }
    let src=format!("Content-Type: text/html; charset=utf-8\r\n\r\n<p>{}</p>", "复核".repeat(80_000));
    let doc=bytes("doc",src.as_bytes())?;
    let mut calls=0;
    let err=stream_sample(&doc.0,&mut |_,_| {calls+=1; bail!("cancel")}).unwrap_err();
    assert_eq!(calls,1);
    assert_eq!(err.to_string(),"cancel");
    Ok(())
}

#[path = "wps_stress.rs"]
mod stress;
