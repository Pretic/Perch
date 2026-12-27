//! Many reports downloaded as ".xls" actually contain an HTML table or
//! Excel 2003 XML. Keep row/cell boundaries and inline runs. Only emit text;
//! never render the markup, evaluate an expression, or fetch any references.
use super::*;

#[derive(Default)]
pub(super) struct Export {
    tag: Option<String>,
    quote: Option<char>,
    skip: Option<String>,
    line: String,
    row: usize,
    entity: String,
    workbook: bool,
    sheet: Option<Sheet>,
}

// SpreadsheetML 2003, as exported under XLS/ET names by many business systems.
// Keep the original worksheet and sparse coordinates. Never evaluate Formula,
// import external metadata, or use the number of nonempty rows as a locator.
#[derive(Default)]
struct Sheet {
    name: String,
    offset: usize,
    row: usize,
    col: usize,
    merge: usize,
    cell: bool,
    data: bool,
}

fn sheet_attr(raw: &str, key: &[u8]) -> Result<Option<String>> {
    let raw = raw.trim_end_matches('/');
    let n = raw.split_ascii_whitespace().next().unwrap_or("").len();
    let tag = BytesStart::from_content(raw, n);
    for a in tag.attributes().with_checks(false) {
        let a = a.context("Excel XML 属性无效")?;
        if a.key.local_name().as_ref() == key && !a.key.as_ref().starts_with(b"xmlns:") {
            ensure!(a.value.len() <= 2048, "Excel XML 属性值过长");
            return Ok(Some(a.unescape_value()?.into_owned()));
        }
    }
    Ok(None)
}

fn coordinate(raw: &str, key: &[u8], default: usize, max: usize) -> Result<usize> {
    let n = match sheet_attr(raw, key)? {
        Some(s) => s.trim().parse::<usize>().context("Excel XML 坐标无效")?,
        None => default,
    };
    ensure!(
        n <= max && (n > 0 || key == b"MergeAcross"),
        "Excel XML 坐标无效"
    );
    Ok(n)
}

impl Export {
    fn visible(&self) -> bool {
        self.skip.is_none() && self.sheet.as_ref().is_none_or(|s| s.data)
    }

    fn sheet_tag(&mut self, raw: &str, name: &str, end: bool, out: &mut Collector) -> Result<()> {
        let empty = raw.ends_with('/');
        let sheet = self.sheet.as_mut().expect("inside a sheet");
        match name {
            "worksheet" if end => {
                self.end_line(out)?;
                out.flush()?;
                self.sheet = None;
            }
            "table" if !end => {
                sheet.offset = coordinate(raw, b"TopCell", 1, 1_048_576)? - 1;
                sheet.row = 0;
            }
            "row" if !end => {
                sheet.row = coordinate(raw, b"Index", sheet.row + 1, 1_048_576)?;
                sheet.col = 0;
                sheet.merge = 0;
                sheet.cell = false;
                sheet.data = false;
            }
            "row" => {
                sheet.cell = false;
                sheet.data = false;
                self.end_line(out)?;
            }
            "cell" if !end => {
                let col = coordinate(raw, b"Index", sheet.col + sheet.merge + 1, 16_384)?;
                if !self.line.is_empty() {
                    for _ in 0..col.saturating_sub(sheet.col).clamp(1, 32) {
                        self.line.push('\t');
                    }
                }
                sheet.col = col;
                sheet.merge = coordinate(raw, b"MergeAcross", 0, 16_383)?;
                sheet.cell = !empty;
            }
            "cell" => {
                sheet.cell = false;
                sheet.data = false;
            }
            "data" => sheet.data = sheet.cell && !end && !empty,
            "br" if sheet.data => self.line.push(' '),
            _ => {}
        }
        Ok(())
    }

    fn loc(&self) -> String {
        if let Some(sheet) = &self.sheet {
            format!("{} · 第 {} 行", sheet.name, sheet.offset + sheet.row.max(1))
        } else {
            format!("第 {} 行", self.row + 1)
        }
    }

    fn end_line(&mut self, out: &mut Collector) -> Result<()> {
        if !self.line.trim().is_empty() {
            out.add(&self.loc(), &self.line)?;
            self.row += 1;
        }
        self.line.clear();
        Ok(())
    }

    fn end_entity(&mut self) {
        if !self.entity.is_empty() {
            match self.entity.as_str() {
                "&nbsp;" => self.line.push(' '),
                "&ndash;" => self.line.push('–'),
                "&mdash;" => self.line.push('—'),
                e => match quick_xml::escape::unescape(e) {
                    Ok(text) => self.line.extend(text.chars().filter(|c| !c.is_control())),
                    Err(_) => self.line.push_str(e),
                },
            }
            self.entity.clear();
        }
    }

    fn end_tag(&mut self, raw: &str, out: &mut Collector) -> Result<()> {
        let raw = raw.trim();
        let end = raw.starts_with('/');
        let name = raw
            .trim_start_matches('/')
            .split_ascii_whitespace()
            .next()
            .unwrap_or_default()
            .trim_end_matches('/')
            .rsplit(':')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if name == "!entity" || (name == "!doctype" && raw.contains('[')) {
            bail!("不支持含自定义实体的 Office 导出文档");
        }
        if let Some(ignored) = &self.skip {
            if end && ignored == &name {
                self.skip = None;
            } else if name == "body" && ignored == "head" {
                self.skip = None;
            }
            return Ok(());
        }
        if self.sheet.is_some() {
            if !end
                && !raw.ends_with('/')
                && matches!(name.as_str(), "script" | "style" | "comment" | "object")
            {
                self.skip = Some(name);
                return Ok(());
            }
            return self.sheet_tag(raw, &name, end, out);
        }
        match name.as_str() {
            "workbook" => self.workbook = !end,
            "worksheet" if self.workbook && !end && !raw.ends_with('/') => {
                self.end_line(out)?;
                out.flush()?;
                let name = sheet_attr(raw, b"Name")?.unwrap_or_else(|| "工作表".to_owned());
                ensure!(
                    name.len() < 512 && !name.chars().any(char::is_control),
                    "Excel 工作表名称无效"
                );
                self.sheet = Some(Sheet {
                    name,
                    ..Sheet::default()
                });
            }
            "customdocumentproperties" | "excelworkbook" if !end && !raw.ends_with('/') => {
                self.skip = Some(name)
            }
            "script" | "style" | "head" | "documentproperties" | "styles" | "bindata"
            | "object" | "docpr" | "title" | "iframe" | "template"
                if !end && !raw.ends_with('/') =>
            {
                self.skip = Some(name)
            }
            "tr" | "row" | "p" | "div" | "br" | "h1" | "h2" | "h3" | "h4" | "li" | "hr" => {
                self.end_line(out)?
            }
            "td" | "th" | "cell" if end || raw.ends_with('/') => self.line.push('\t'),
            "tab" if !end => self.line.push('\t'),
            _ => {}
        }
        Ok(())
    }

    pub(super) fn feed(&mut self, block: &str, out: &mut Collector) -> Result<()> {
        for ch in block.chars() {
            if let Some(tag) = &mut self.tag {
                ensure!(tag.len() < 1024 * 1024, "Office 导出标签过长");
                if tag.starts_with("!--") {
                    if ch == '>' && tag.ends_with("--") {
                        self.tag = None;
                    } else {
                        tag.push(ch);
                    }
                } else if tag.starts_with("![CDATA[") {
                    if ch == '>' && tag.ends_with("]]") {
                        if self.skip.is_none() && self.sheet.as_ref().is_none_or(|s| s.data) {
                            self.line.push_str(&tag[8..tag.len() - 2]);
                        }
                        self.tag = None;
                    } else {
                        tag.push(ch);
                    }
                } else if let Some(quote) = self.quote {
                    if ch == quote {
                        self.quote = None;
                    }
                    tag.push(ch);
                } else if ch == '>' {
                    let tag = self.tag.take().unwrap();
                    self.end_tag(&tag, out)?;
                } else if ch == '<' && self.skip.is_some() {
                    // Script source may itself contain '<' operators.
                    tag.clear();
                } else {
                    if ch == '\'' || ch == '"' {
                        self.quote = Some(ch);
                    }
                    tag.push(ch);
                }
            } else if ch == '<' {
                self.end_entity();
                self.tag = Some(String::new());
            } else if self.visible() {
                if !self.entity.is_empty()
                    && !(ch.is_ascii_alphanumeric() || ch == '#' || ch == ';')
                {
                    self.end_entity();
                }
                if ch == '&' || !self.entity.is_empty() {
                    self.entity.push(ch);
                    if ch == ';' || self.entity.len() >= 64 {
                        self.end_entity();
                    }
                } else if ch.is_ascii_whitespace() {
                    if !self.line.is_empty() && !self.line.ends_with(['\t', ' ']) {
                        self.line.push(' ');
                    }
                } else if !ch.is_control() {
                    self.line.push(ch);
                }
            }
            if self.line.len() >= 8192 {
                out.reduce(&self.loc(), &mut self.line)?;
            }
        }
        Ok(())
    }

    pub(super) fn finish(&mut self, out: &mut Collector) -> Result<()> {
        ensure!(self.sheet.is_none(), "Excel XML 工作表不完整");
        self.end_entity();
        self.end_line(out)
    }
}
