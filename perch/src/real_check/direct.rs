//! Read a short prefix of an explicitly authorized, already pinned local file.
//! No OCR, Office automation, scratch files or changes to the user's index.
use super::*;

pub(super) fn supported(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| parser::supported(&ext.to_ascii_lowercase()))
        && !path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("~$"))
}

pub(super) fn parts(path: &Path, stop: &dyn Fn() -> bool) -> Result<Vec<String>> {
    ensure!(!stop(), STOPPED);
    ensure!(supported(path), "此文件不参与正文取样");
    let mut samples = Vec::with_capacity(3);
    let parsed = parser::stream_sample(path, &mut |_, text| {
        ensure!(!stop(), STOPPED);
        let text = text.trim();
        if !text.is_empty() {
            samples.push(text.chars().take(768).collect());
        }
        // Stop in the callback, before the parser requests another chunk.
        ensure!(samples.len() < 3, "文档取样已完成");
        Ok(())
    });
    ensure!(!stop(), STOPPED);
    if samples.len() < 3 {
        parsed?;
    }
    Ok(samples)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    struct Sample(PathBuf);
    impl Sample {
        fn new(ext: &str) -> Self {
            Self(
                std::env::temp_dir()
                    .join(format!("本机样本-{:016x}.{ext}", getrandom::u64().unwrap())),
            )
        }
    }
    impl Drop for Sample {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    #[test]
    fn accepts_supported_documents_but_skips_owner_files_and_media() {
        for name in [
            "资料.DoCx",
            "表格.XLSX",
            "幻灯片.pptm",
            "OFD.ofd",
            "附件.PDF",
            "内容.Wps",
            "表格.et",
            "资料.md",
            "记录.tXt",
        ] {
            assert!(supported(Path::new(name)), "{name}");
        }
        for name in ["~$资料.docx", "音乐.mp3", "图片.png", "未知", "邮件.lnk"] {
            assert!(!supported(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn text_uses_bounded_chunks_and_respects_stop() -> Result<()> {
        let file = Sample::new("TXT");
        let text = "这是没有编入资料库的测试段落。".repeat(1000);
        fs::write(&file.0, &text)?;
        let parts_read = parts(&file.0, &|| false)?;
        assert_eq!(parts_read.len(), 3);
        assert!(parts_read
            .iter()
            .all(|s| s.chars().count() <= 768 && text.contains(s)));
        let checks = std::cell::Cell::new(0);
        assert!(parts(&file.0, &|| {
            checks.set(checks.get() + 1);
            checks.get() >= 2
        })
        .is_err());
        assert_eq!(fs::read_to_string(&file.0)?, text);
        Ok(())
    }

    #[test]
    fn docx_uses_the_office_reader_and_rejects_invalid_archives() -> Result<()> {
        let file = Sample::new("docx");
        fs::write(&file.0, b"invalid")?;
        assert!(parts(&file.0, &|| false).is_err());
        let mut zip = zip::ZipWriter::new(fs::File::create(&file.0)?);
        zip.start_file(
            "word/document.xml",
            zip::write::SimpleFileOptions::default(),
        )?;
        zip.write_all(
            "<document><body><p><r><t>项目验收资料共计十五份</t></r></p></body></document>"
                .as_bytes(),
        )?;
        drop(zip.finish()?);
        assert_eq!(parts(&file.0, &|| false)?, ["项目验收资料共计十五份"]);
        Ok(())
    }
}
