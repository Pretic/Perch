//! Opt-in synthetic large document tests. Each creates its own temporary
//! archive, never scanning or modifying anything in the user's collection.
use super::*;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

#[test]
fn missing_files_report_no_partial_content() -> Result<()> {
    for ext in [
        "wps", "doc", "docx", "xls", "et", "dps", "ppt", "rtf", "txt",
    ] {
        let (file, handle) = Test::file(ext)?;
        drop(handle);
        let path = file.0.clone();
        drop(file);
        let mut fail = |_, _| panic!("missing document produced a callback");
        assert_eq!(
            sample_failure(&stream(&path, &mut fail).unwrap_err()),
            "access"
        );
        assert_eq!(
            sample_failure(&stream_sample(&path, &mut fail).unwrap_err()),
            "access"
        );
    }
    Ok(())
}

#[test]
#[ignore = "four concurrent readers of a >32 MiB OOXML run"]
fn concurrent_long_run_cancel_sample_and_full_read() -> Result<()> {
    let (file, handle) = Test::file("wps")?;
    let mut z = ZipWriter::new(handle);
    z.start_file(
        "word/document.xml",
        SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
    )?;
    z.write_all(b"<document><p><t>")?;
    const N: usize = 256 * 1024;
    const K: usize = 11;
    let block = "复核&amp;归档".repeat(N);
    for _ in 0..K {
        z.write_all(block.as_bytes())?;
    }
    z.write_all("完毕</t></p></document>".as_bytes())?;
    let len = z.finish()?.metadata()?.len();
    assert!(len > 32 * MIB);
    drop(block);

    let summaries = std::thread::scope(|scope| {
        let handles = (0..4)
            .map(|worker| {
                let path = &file.0;
                scope.spawn(move || -> Result<(usize, usize)> {
                    let mut calls = 0;
                    let mut chars = 0;
                    let mut last = String::new();
                    let mut collect = |loc: String, text: String| -> Result<()> {
                        calls += 1;
                        assert_eq!(loc, "正文 · 段落 1");
                        let n = text.chars().count();
                        assert!((1..=SEGMENT).contains(&n) && !text.contains("&amp;"));
                        if worker == 1 && calls == 11 {
                            bail!("stop reader");
                        }
                        if calls == 1 {
                            assert!(text.starts_with("复核&归档"));
                            chars += n;
                        } else {
                            let overlap = text.chars().take(OVERLAP).collect::<String>();
                            assert!(last.ends_with(&overlap));
                            chars += n - OVERLAP;
                        }
                        last = text;
                        Ok(())
                    };
                    match worker {
                        0 => {
                            let e = stream_sample(path, &mut collect).unwrap_err();
                            assert_eq!(sample_failure(&e), "limit");
                            assert_eq!(calls, 0);
                        }
                        1 => {
                            assert_eq!(
                                stream(path, &mut collect).unwrap_err().to_string(),
                                "stop reader"
                            );
                            assert_eq!(calls, 11);
                        }
                        _ => {
                            stream(path, &mut collect)?;
                            assert_eq!(chars, N * K * 5 + 2);
                            assert!(last.ends_with("完毕"));
                        }
                    }
                    Ok((calls, chars))
                })
            })
            .collect::<Vec<_>>();
        handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect::<Result<Vec<_>>>()
    })?;
    assert_eq!(summaries[2], summaries[3]);
    assert_eq!(std::fs::metadata(&file.0)?.len(), len);
    eprintln!("office long run bytes={len} calls_and_chars={summaries:?}");
    Ok(())
}

#[test]
#[ignore = "12 MiB dictionary spill and reverse lookups across page boundaries"]
fn shared_dictionary_spills_after_cancel_and_reopens() -> Result<()> {
    let (file, handle) = Test::file("et")?;
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let mut z = ZipWriter::new(handle);
    z.start_file("xl/workbook.xml", opts)?;
    z.write_all(b"<workbook/>")?;
    z.start_file("xl/sharedStrings.xml", opts)?;
    const ENTRIES: usize = 16387;
    let repeated = "文本".repeat(128);
    z.write_all(b"<sst>")?;
    for i in 0..ENTRIES {
        write!(z, "<si><t>核对{i:05}{repeated}</t></si>")?;
    }
    z.write_all(b"</sst>")?;
    z.start_file("xl/worksheets/sheet1.xml", opts)?;
    z.write_all(b"<worksheet>")?;
    for i in (0..ENTRIES).rev() {
        write!(z, "<row><c t='s'><v>{i}</v></c></row>")?;
    }
    z.write_all(b"</worksheet>")?;
    let len = z.finish()?.metadata()?.len();
    assert!(len > 8 * MIB && len <= 32 * MIB);
    let err = stream_sample(&file.0, &mut |_, _| panic!("sample spill")).unwrap_err();
    // In a heavily loaded debug build, the 2 s sample timeout may come first.
    assert!(matches!(sample_failure(&err), "limit" | "timeout"));
    assert_eq!(
        stream(&file.0, &mut |_, _| bail!("cancel"))
            .unwrap_err()
            .to_string(),
        "cancel"
    );
    let mut row = 1;
    stream(&file.0, &mut |loc, text| {
        assert!(loc.starts_with(&format!("工作表 1 · 第 {row}")));
        for cell in text.lines() {
            assert_eq!(cell, format!("核对{:05}{repeated}", ENTRIES - row));
            row += 1;
        }
        Ok(())
    })?;
    assert_eq!(row - 1, ENTRIES);
    eprintln!(
        "office spill bytes={len} checked={ENTRIES} sample={}",
        sample_failure(&err)
    );
    Ok(())
}
