use super::*;
use std::io::Write;

fn extract(
    parts: &[(&str, &str)],
    read: fn(&mut Package, &mut Collector<'_>) -> Result<()>,
) -> Result<Chunks> {
    let mut archive = zip::ZipWriter::new(scratch()?);
    for &(name, text) in parts {
        archive.start_file(name, zip::write::SimpleFileOptions::default())?;
        archive.write_all(text.as_bytes())?;
    }
    let mut f = archive.finish()?;
    f.rewind()?;
    let mut package = Package::open(f)?;
    let mut chunks = Vec::new();
    let mut emit = |location, text| {
        chunks.push((location, text));
        Ok(())
    };
    let mut out = Collector {
        emit: &mut emit,
        first: String::new(),
        last: String::new(),
        buf: String::new(),
        len: 0,
        emitted: false,
        remaining: Some((MAX_OUTPUT, MAX_PARTS)),
    };
    read(&mut package, &mut out)?;
    out.flush()?;
    Ok(chunks)
}

#[test]
fn workbook_cdata_and_escaped_text_share_the_same_cell() -> Result<()> {
    let result = extract(
        &[
            ("xl/workbook.xml", "<workbook/>"),
            (
                "xl/sharedStrings.xml",
                "<sst><si><t>票号<![CDATA[00320000000000000001]]></t>\
                 <rPh sb='0' eb='2'><t><![CDATA[注音]]></t></rPh></si></sst>",
            ),
            (
                "xl/worksheets/sheet1.xml",
                "<worksheet><sheetData><row r='1'>\
                 <c t='s'><v><![CDATA[0]]></v></c>\
                 <c t='inlineStr'><is><t>甲&amp;乙<![CDATA[<代号>&amp;]]></t></is></c>\
                 <c><f><![CDATA[SUM(A2:A3)]]></f></c>\
                 <c><f><![CDATA[A2]]></f><v><![CDATA[46]]></v></c>\
                 </row></sheetData></worksheet>",
            ),
        ],
        spreadsheet,
    )?;
    assert_eq!(result.len(), 1);
    assert_eq!(
        result[0].1,
        "票号00320000000000000001\t甲&乙<代号>&amp;\t=SUM(A2:A3)\t46"
    );
    Ok(())
}

#[test]
fn slide_cdata_runs_and_notes_keep_literal_text() -> Result<()> {
    let result = extract(
        &[
            ("ppt/presentation.xml", "<presentation/>"),
            (
                "ppt/slides/slide1.xml",
                "<sld><p><r><t>甲&amp;乙<![CDATA[<项目>]]></t></r>\
                 <r><t><![CDATA[009988]]></t></r></p></sld>",
            ),
            (
                "ppt/slides/_rels/slide1.xml.rels",
                "<Relationships><Relationship Id='rId1' Target='../notesSlides/notesSlide1.xml'/></Relationships>",
            ),
            (
                "ppt/notesSlides/notesSlide1.xml",
                "<notes><p><r><t><![CDATA[票号&amp;]]></t></r></p></notes>",
            ),
        ],
        slides,
    )?;
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].1, "甲&乙<项目>009988\n票号&amp;");
    Ok(())
}

#[test]
fn mixed_office_prefixes_preserve_sheet_names_rows_and_visible_values() -> Result<()> {
    let parts = [
        (
            "xl/workbook.xml",
            r#"<workbook xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
            xmlns:rel="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
            <sheet name="到货" r:id="a"/><sheet name="验收_x7532_" rel:id="b"/></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships>
            <Relationship Id="a" Target="worksheets/sheet3.xml"/>
            <Relationship Id="b" Target="/XL/worksheets/sheet2.xml"/>
            </Relationships>"#,
        ),
        (
            "xl/worksheets/sheet3.xml",
            r#"<worksheet><row r="16"><c t="s"><v>0</v></c></row></worksheet>"#,
        ),
        (
            r"XL\WORKSHEETS\SHEET2.XML",
            r#"<worksheet><row r="1024">
            <c t="inlineStr"><is><r><t>办公</t></r><r><t>资料</t></r><rPh><t>DO NOT INDEX</t></rPh></is></c>
            <c t="str"><v>编号_x005F_x0031_</v></c>
            </row></worksheet>"#,
        ),
        (
            "xl/sharedstrings.xml",
            "<sst><si><t>入_x5E93__x000D_正常</t></si></sst>",
        ),
        (
            "xl/worksheets/sheet1.xml",
            "<worksheet><row><c><v>OBSOLETE</v></c></row></worksheet>",
        ),
    ];
    assert_eq!(
        extract(&parts, spreadsheet)?,
        vec![
            ("到货 · 第 16 行".into(), "入库 正常".into()),
            ("验收甲 · 第 1024 行".into(), "办公资料\t编号_x0031_".into())
        ]
    );
    Ok(())
}

#[test]
fn mixed_slide_prefixes_keep_order_and_notes_without_orphan_parts() -> Result<()> {
    let parts = [
        (
            "ppt/presentation.xml",
            r#"<p:presentation xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
            xmlns:x="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
            <p:sldId id="257" x:id="second"/><p:sldId id="256" r:id="first"/>
            <p14:sldId id="256"/></p:presentation>"#,
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            r#"<Relationships>
            <Relationship Id="first" Target="slides/slide1.xml"/>
            <Relationship Id="second" Target="SLIDES\slide2.xml"/>
            </Relationships>"#,
        ),
        ("ppt/slides/slide1.xml", "<sld><p><t>第二页</t></p></sld>"),
        ("ppt/slides/slide2.xml", "<sld><p><t>第一页</t></p></sld>"),
        ("ppt/slides/slide3.xml", "<sld><p><t>OBSOLETE</t></p></sld>"),
        (
            "ppt/slides/_rels/slide2.xml.rels",
            r#"<Relationships>
            <Relationship Id="notes" Target="../NOTESSLIDES/notesSlide1.xml"/></Relationships>"#,
        ),
        (
            "ppt/notesSlides/notesSlide1.xml",
            "<notes><p><t>首张备注</t></p></notes>",
        ),
    ];
    assert_eq!(
        extract(&parts, slides)?,
        vec![
            ("幻灯片 1（含备注）".into(), "第一页\n首张备注".into()),
            ("幻灯片 2".into(), "第二页".into())
        ]
    );
    Ok(())
}

#[test]
fn unresolved_manifest_does_not_recover_orphans_or_read_external_targets() {
    for (target, mode) in [
        ("worksheets/sheet1.xml", "External"),
        ("worksheets/sheet1.xml", "external"),
        ("../../xl/worksheets/sheet1.xml", "Internal"),
        ("file:///xl/worksheets/sheet1.xml", "Internal"),
        ("worksheets/absent.xml", "Internal"),
        ("worksheets/SHEET2.xml", "Internal"),
    ] {
        let rels = format!(
            r#"<Relationships><Relationship Id="a" Target="{target}" TargetMode="{mode}"/></Relationships>"#
        );
        let orphan = "<worksheet><row><c><v>OBSOLETE</v></c></row></worksheet>";
        assert!(
            extract(
                &[
                    (
                        "xl/workbook.xml",
                        r#"<workbook><sheet name="试验" r:id="a"/></workbook>"#
                    ),
                    ("xl/_rels/workbook.xml.rels", &rels),
                    ("xl/worksheets/sheet1.xml", orphan),
                    ("xl/worksheets/Sheet2.xml", orphan),
                    ("xl/worksheets/sheet2.xml", orphan),
                ],
                spreadsheet
            )
            .is_err(),
            "{target} {mode}"
        );
    }
}

#[test]
fn spreadsheet_utf16_tokens_are_decoded_only_once() {
    for (input, expected) in [
        ("普通下划线_编号", "普通下划线_编号"),
        ("值_xD83D__xDE00_", "值😀"),
        ("_x005F_x0041_", "_x0041_"),
        ("_xD800_编号", "�编号"),
        ("_x0000_尾部", " 尾部"),
        ("_x无效_xA_", "_x无效_xA_"),
    ] {
        assert_eq!(office_parts::xstring(input), expected);
    }
}

#[test]
fn active_word_sections_ignore_removed_content_and_resolve_custom_parts() -> Result<()> {
    let chunks = extract(
        &[
            (
                "word/document.xml",
                r#"<w:document><w:p><w:t>正文</w:t>
            <w:del><c:chart r:id="deleted"/></w:del>
            <dgm:relIds xmlns:dm="noise" link:dm="model" r:lo="layout"/>
            <dgm:relIds r:dm="model"/></w:p>
            <w:sectPr><w:headerReference link:id="h"/><w:headerReference link:id="h"/>
            <w:footerReference r:id="f"/>
            <w:sectPrChange><w:sectPr><w:headerReference r:id="old"/></w:sectPr></w:sectPrChange>
            </w:sectPr></w:document>"#,
            ),
            (
                "word/_rels/document.xml.rels",
                r#"<Relationships>
            <Relationship Id="h" Target="/WORD/brand.xml"/>
            <Relationship Id="old" Target="header2.xml"/>
            <Relationship Id="f" Target="Footer-A.XML"/>
            <Relationship Id="model" Target="diagrams/data1.xml"/>
            <Relationship Id="layout" Target="diagrams/layout1.xml"/>
            <Relationship Id="deleted" Target="charts/obsolete.xml"/>
            </Relationships>"#,
            ),
            ("word/header2.xml", "<hdr><p><t>旧版</t></p></hdr>"),
            ("word/header3.xml", "<hdr><p><t>未引用</t></p></hdr>"),
            ("word/brand.xml", "<hdr><p><t>已核</t></p></hdr>"),
            ("word/footer-a.xml", "<ftr><p><t>归档</t></p></ftr>"),
            (
                "word/diagrams/data1.xml",
                r#"<dgm:dataModel><dgm:ptLst><dgm:pt>
            <dgm:t><a:p><a:r><a:t>现场</a:t></a:r><a:r><a:t><![CDATA[风险&控制]]></a:t></a:r></a:p></dgm:t>
            <dgm:extLst><a:p><a:t>未展示</a:t></a:p></dgm:extLst>
            </dgm:pt></dgm:ptLst></dgm:dataModel>"#,
            ),
            (
                "word/diagrams/layout1.xml",
                "<dgm:layout><p><t>布局</t></p></dgm:layout>",
            ),
            (
                "word/charts/obsolete.xml",
                "<chartSpace><tx><v>删除文本</v></tx></chartSpace>",
            ),
        ],
        word,
    )?;
    assert_eq!(
        chunks,
        vec![
            ("正文 · 段落 1".into(), "正文".into()),
            ("正文 · 段落 1 · 图示".into(), "现场风险&控制".into()),
            ("页眉 · 段落 1".into(), "已核".into()),
            ("页脚 · 段落 1".into(), "归档".into()),
        ]
    );
    Ok(())
}

#[test]
fn workbook_drawing_and_chart_labels_keep_exact_sheet_without_following_data_links() -> Result<()> {
    let chunks = extract(&[
        ("xl/workbook.xml", "<workbook/>"),
        ("xl/worksheets/sheet2.xml", "<worksheet><drawing r:id='page'/></worksheet>"),
        ("xl/worksheets/_rels/sheet2.xml.rels",
            "<Relationships><Relationship Id='page' Target='../drawings/drawing2.xml'/></Relationships>"),
        ("xl/drawings/drawing2.xml", "<xdr:wsDr><xdr:sp><a:p><a:r><a:t>重点标注</a:t></a:r></a:p></xdr:sp>
            <c:chart r:id='chart'/><c:chart r:id='external'/></xdr:wsDr>"),
        ("xl/drawings/_rels/drawing2.xml.rels", "<Relationships>
            <Relationship Id='chart' Target='../charts/chart1.xml'/>
            <Relationship Id='external' Target='../charts/chart2.xml' TargetMode='external'/>
            </Relationships>"),
        ("xl/charts/chart1.xml", "<c:chartSpace><c:chart><c:title><c:tx><a:p><a:t>考核&amp;审核</a:t></a:p></c:tx></c:title>
            <c:ser><c:tx><c:strRef><c:f>DATA!B1</c:f><c:strCache><c:pt><c:v>已完成</c:v></c:pt></c:strCache></c:strRef></c:tx>
            <c:val><c:numCache><c:pt><c:v>43851</c:v></c:pt></c:numCache></c:val></c:ser></c:chart></c:chartSpace>"),
        ("xl/charts/chart2.xml", "<chartSpace><tx><v>外链</v></tx></chartSpace>"),
    ], spreadsheet)?;
    assert_eq!(
        chunks,
        vec![
            ("工作表 2 · 文本框".into(), "重点标注".into()),
            ("工作表 2 · 图表".into(), "考核&审核\n已完成".into()),
        ]
    );
    Ok(())
}

#[test]
fn broken_optional_drawing_does_not_hide_slide_text_or_leak_partial_labels() -> Result<()> {
    let chunks = extract(
        &[
            ("ppt/presentation.xml", "<presentation/>"),
            (
                "ppt/slides/slide1.xml",
                "<sld><p><t>计划</t></p><c:chart r:id='bad'/><c:chart r:id='other'/></sld>",
            ),
            (
                "ppt/slides/_rels/slide1.xml.rels",
                "<Relationships>
            <Relationship Id='bad' Target='../charts/chart1.xml'/>
            <Relationship Id='other' Target='../embeddings/other.xml'/>
            </Relationships>",
            ),
            (
                "ppt/charts/chart1.xml",
                "<chartSpace><tx><v>被截断</v></tx>",
            ),
            (
                "ppt/embeddings/other.xml",
                "<chartSpace><tx><v>嵌入工作簿</v></tx></chartSpace>",
            ),
        ],
        slides,
    )?;
    assert_eq!(chunks, vec![("幻灯片 1".into(), "计划".into())]);
    Ok(())
}

#[test]
fn numbered_fallback_handles_legacy_paths_in_numeric_order() -> Result<()> {
    let sheet = |v| format!("<worksheet><row><c><v>{v}</v></c></row></worksheet>");
    let sheets = extract(
        &[
            (r"XL\WORKBOOK.XML", "<workbook/>"),
            (r"XL\WorkSheets\Sheet10.XML", &sheet("归档")),
            ("xl/worksheets/Sheet2.XML", &sheet("验收")),
            ("xl/worksheets/sheet3.xml", &sheet("准确路径")),
            ("XL/WORKSHEETS/SHEET3.XML", &sheet("非标准副本")),
        ],
        spreadsheet,
    )?;
    assert_eq!(
        sheets,
        vec![
            ("工作表 2 · 第 1 行".into(), "验收".into()),
            ("工作表 3 · 第 1 行".into(), "准确路径".into()),
            ("工作表 10 · 第 1 行".into(), "归档".into()),
        ]
    );
    let deck = extract(
        &[
            (r"PPT\presentation.xml", "<presentation/>"),
            (r"PPT\SLIDES\SLIDE2.XML", "<sld><p><t>例会</t></p></sld>"),
            (r"PPT\SLIDES\_rels\SLIDE2.XML.rels", "<Relationships><Relationship Id='n' Target='../notesSlides/notesSlide1.xml'/></Relationships>"),
            (r"PPT\notesSlides\notesSlide1.xml", "<notes><p><t>附件</t></p></notes>"),
        ],
        slides,
    )?;
    assert_eq!(deck[0].1, "例会\n附件");
    let body = extract(
        &[
            (
                "word/document.xml",
                "<document><p><t>合同</t></p></document>",
            ),
            (r"WORD\HEADER3.XML", "<hdr><p><t>归档号</t></p></hdr>"),
        ],
        word,
    )?;
    assert_eq!(body[1].1, "归档号");
    Ok(())
}

#[test]
fn ambiguous_manifest_is_not_a_license_to_read_unreferenced_parts() {
    let orphan = "<worksheet><row><c><v>未引用</v></c></row></worksheet>";
    let input = [
        (
            "xl/workbook.xml",
            "<workbook><sheet name='新表' r:id='a'/></workbook>",
        ),
        ("XL/_rels/workbook.xml.rels", "<Relationships/>"),
        (r"xl\_rels\WORKBOOK.XML.RELS", "<Relationships/>"),
        ("xl/worksheets/sheet1.xml", orphan),
    ];
    assert!(extract(&input, spreadsheet).is_err());
    assert!(extract(
        &[
            ("xl/workbook.xml", "<workbook/>"),
            ("XL/worksheets/Sheet2.xml", orphan),
            ("xl/worksheets/SHEET2.XML", orphan),
        ],
        spreadsheet
    )
    .is_err());
}

#[test]
fn missing_or_conflicting_notes_cannot_hide_slide_or_choose_an_arbitrary_copy() -> Result<()> {
    let missing = "<Relationship Id='n' Target='../notesSlides/missing.xml'/>";
    let both = "<Relationship Id='n' Target='../notesSlides/notesSlide1.xml'/>\
                <Relationship Id='m' Target='../notesSlides/notesSlide2.xml'/>";
    for rel in [missing, both] {
        let result = extract(
            &[
                ("ppt/presentation.xml", "<presentation/>"),
                ("ppt/slides/slide1.xml", "<sld><p><t>正文</t></p></sld>"),
                (
                    "ppt/slides/_rels/slide1.xml.rels",
                    &format!("<Relationships>{rel}</Relationships>"),
                ),
                (
                    "ppt/notesSlides/notesSlide1.xml",
                    "<notes><p><t>冲突甲</t></p></notes>",
                ),
                (
                    "ppt/notesSlides/notesSlide2.xml",
                    "<notes><p><t>冲突乙</t></p></notes>",
                ),
            ],
            slides,
        )?;
        assert_eq!(result, vec![("幻灯片 1".into(), "正文".into())]);
    }
    Ok(())
}
