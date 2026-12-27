//! Conservative checks before handing known OOXML packages to Office. These
//! guardrails complement (and never replace) the application's Protected View.
use anyhow::{ensure, Context, Result};
use std::{fs::File, io::Read, path::Path};
const ADVICE: &str = "文档包含外部关系、活动内容或不支持的对象。请用原应用另存为 PDF 再导入。";
pub(super) fn inspect(path: &Path, ext: &str) -> Result<()> {
    let expected = match ext {
        "docx" => "word/document.xml",
        "xlsx" => "xl/workbook.xml",
        "pptx" => "ppt/presentation.xml",
        _ => anyhow::bail!("仅支持 DOCX、XLSX 和 PPTX"),
    };
    let mut zip =
        zip::ZipArchive::new(File::open(path)?).context("不是有效的 OOXML 文档，或文档已加密")?;
    ensure!(zip.len() <= 8192, "文档对象太多，请先用原应用另存为 PDF");
    let mut seen = std::collections::HashSet::new();
    let mut xml = Vec::new();
    let mut total = 0u64;
    for i in 0..zip.len() {
        let file = zip.by_index(i)?;
        let name = file.name().to_ascii_lowercase();
        ensure!(
            seen.insert(name.clone()) && !name.contains(['\\', ':', '%']) && !name.contains("../"),
            ADVICE
        );
        ensure!(
            ![
                "vbaproject",
                "macrosheet",
                "activex/",
                "embeddedobject",
                "embeddings/",
                "externallinks/",
                "querytables/",
                "connections.xml",
                "customui/",
                "webextensions/",
                "attachedtoolbars",
                "/ctrlprops/",
                "vba/"
            ]
            .iter()
            .any(|v| name.contains(v)),
            ADVICE
        );
        ensure!(
            !name.ends_with(".bin") || name.contains("/printersettings/"),
            ADVICE
        );
        total = total.saturating_add(file.size());
        ensure!(
            total <= 1_073_741_824,
            "解包后超过 1 GB，请先用原应用另存为 PDF"
        );
        if !name.ends_with(".xml") && !name.ends_with(".rels") && !name.ends_with(".vml") {
            continue;
        }
        let limit = 64 * 1024 * 1024;
        ensure!(file.size() <= limit, "单个文档部件过大，请先另存为 PDF");
        xml.clear();
        file.take(limit + 1).read_to_end(&mut xml)?;
        ensure!(xml.len() <= limit as usize, "文档部件超出限制");
        inspect_xml(&xml)?;
    }
    ensure!(
        seen.contains(expected)
            && seen.contains("[content_types].xml")
            && seen.contains("_rels/.rels"),
        "文档扩展名与内部结构不一致"
    );
    Ok(())
}
fn inspect_xml(xml: &[u8]) -> Result<()> {
    use quick_xml::{events::Event, Reader};
    ensure!(!xml.contains(&0), ADVICE);
    let mut r = Reader::from_reader(xml);
    let mut formula = false;
    let mut fields = String::new();
    loop {
        match r.read_event()? {
            Event::Eof => break,
            Event::DocType(_) | Event::CData(_) => anyhow::bail!(ADVICE),
            Event::Start(e) | Event::Empty(e) => {
                let tag = e.local_name();
                ensure!(
                    !matches!(
                        tag.as_ref(),
                        b"altChunk"
                            | b"OLEObject"
                            | b"oleObject"
                            | b"externalReference"
                            | b"ddeLink"
                            | b"externalData"
                            | b"webPr"
                            | b"subDoc"
                            | b"attachedTemplate"
                    ),
                    ADVICE
                );
                formula = matches!(
                    tag.as_ref(),
                    b"instrText" | b"delInstrText" | b"f" | b"formula" | b"formula1" | b"formula2"
                );
                if tag.as_ref() == b"Relationship"
                    || tag.as_ref() == b"Override"
                    || tag.as_ref() == b"Default"
                    || tag.as_ref() == b"fldSimple"
                {
                    for a in e.attributes() {
                        let a = a?;
                        let value = a
                            .decode_and_unescape_value(r.decoder())?
                            .to_ascii_lowercase();
                        match a.key.local_name().as_ref() {
                            b"TargetMode" => ensure!(value == "internal", ADVICE),
                            b"Target" => ensure!(
                                !value.contains([':', '\\']) && !value.starts_with("//"),
                                ADVICE
                            ),
                            b"ContentType" | b"Type" => ensure!(
                                ![
                                    "macroenabled",
                                    "vbaproject",
                                    "macrosheet",
                                    "activex",
                                    "oleobject",
                                    "attachedtemplate"
                                ]
                                .iter()
                                .any(|v| value.contains(v)),
                                ADVICE
                            ),
                            b"instr" => fields.push_str(&value),
                            _ => {}
                        }
                    }
                }
            }
            Event::End(_) => formula = false,
            Event::Text(t) if formula => {
                fields.push_str(&t.unescape()?);
                ensure!(fields.len() < 8 * 1024 * 1024, ADVICE)
            }
            _ => {}
        }
    }
    fields.retain(|c| !c.is_whitespace());
    fields.make_ascii_uppercase();
    ensure!(
        ![
            "DDE",
            "INCLUDEPICTURE",
            "INCLUDETEXT",
            "IMPORT",
            "DATABASE",
            "WEBSERVICE(",
            "HYPERLINK",
            "LINKEXCEL",
            "LINKWORD",
            "CALL(",
            "REGISTER.ID(",
            "RTD(",
            "|",
            "FILE:",
            "HTTP:",
            "HTTPS:",
            "\\\\"
        ]
        .iter()
        .any(|v| fields.contains(v)),
        ADVICE
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn relationships() {
        assert!(inspect_xml(
            br#"<Relationships><Relationship Target="media/image1.png"/></Relationships>"#
        )
        .is_ok());
        for x in [
            "<Relationship TargetMode='External'/>",
            "<Relationship TargetMode='Ext&#x65;rnal'/>",
            "<Relationship Target='file:///X'/>",
            "<f>WEBSERVICE(A1)</f>",
            "<w:instrText>INC</w:instrText><w:instrText>LUDETEXT</w:instrText>",
            "<Override ContentType='application/vnd.ms-excel.sheet.macroEnabled.main+xml'/>",
            "<x:oleObject/>",
        ] {
            assert!(inspect_xml(x.as_bytes()).is_err(), "{x}")
        }
    }
    #[test]
    fn supplied_case() {
        if let Ok(path) = std::env::var("PERCH_OOXML_FIXTURE") {
            let p = Path::new(&path);
            inspect(p, p.extension().unwrap().to_str().unwrap()).unwrap();
        }
    }
}
