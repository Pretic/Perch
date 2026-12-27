//! OFD text layer (GB/T 33190). Follow the package relationships, never walk
//! arbitrary XML files. No extraction to disk, font loading or signature logic.
use super::*;
use std::collections::HashSet;
use zip::result::ZipError;

const PART: u64 = 16 * MIB;
const MAX_REFS: usize = 10000;
const MAX_RUNS: usize = 50_000;
struct Book {
    zip: ZipArchive<BufReader<File>>,
    left: u64,
    reads: usize,
    paths: HashMap<String, usize>,
}

// Search categorizes password errors separately. A damaged or incomplete
// package does not establish that a password is required.
fn archive_error(err: ZipError) -> anyhow::Error {
    let message = match &err {
        ZipError::InvalidPassword | ZipError::UnsupportedArchive(ZipError::PASSWORD_REQUIRED) => {
            "OFD 文件已加密，需要密码"
        }
        ZipError::Io(_) => "OFD 文件读取失败",
        _ => "OFD 文件损坏或格式不正确",
    };
    anyhow::Error::new(err).context(message)
}

// OFD absolute paths are rooted *inside* the package. Relative paths use
// the referencing XML part's directory. Reject drive names, URIs, UNC and
// traversal past the package root, even though all lookups stay in memory.
fn resolve(source: &str, target: &str) -> Result<String> {
    let name = target.trim().replace('\\', "/");
    ensure!(
        !name.is_empty()
            && name.len() <= 1024
            && !name.starts_with("//")
            && !name.contains(':')
            && !name.chars().any(char::is_control),
        "OFD 内部路径无效"
    );
    let mut parts = Vec::new();
    if !name.starts_with('/') {
        if let Some((base, _)) = source.rsplit_once('/') {
            parts.extend(base.split('/'));
        }
    }
    for p in name.split('/') {
        match p {
            "" | "." => {}
            ".." => ensure!(parts.pop().is_some(), "OFD 引用超出文档范围"),
            other => parts.push(other),
        }
    }
    let path = parts.join("/");
    ensure!(
        path.len() <= 1024 && path.to_ascii_lowercase().ends_with(".xml"),
        "OFD 内部 XML 路径无效"
    );
    Ok(path)
}

fn value(e: &BytesStart<'_>, key: &[u8]) -> Result<Option<String>> {
    for a in e.attributes().with_checks(false) {
        let a = a?;
        if a.key.local_name().as_ref() == key {
            ensure!(a.value.len() <= 8192, "OFD 属性过长");
            return Ok(Some(a.unescape_value()?.into_owned()));
        }
    }
    Ok(None)
}

impl Book {
    fn open(path: &Path) -> Result<Self> {
        let zip = ZipArchive::new(BufReader::new(File::open(path)?)).map_err(archive_error)?;
        ensure!(zip.len() <= 30_000, "{EXPANSION_LIMIT}。OFD 内部对象过多");
        let mut paths = HashMap::new();
        for name in zip.file_names() {
            if name.len() > 1024 || !name.to_ascii_lowercase().ends_with(".xml") {
                continue;
            }
            let key = resolve("", name)?.to_ascii_lowercase();
            ensure!(
                paths
                    .insert(
                        key,
                        zip.index_for_name(name).context("OFD 内部 XML 不存在")?
                    )
                    .is_none(),
                "OFD 内部 XML 路径重复"
            );
        }
        Ok(Self {
            zip,
            left: if super::sampling() {
                32 * MIB
            } else {
                128 * MIB
            },
            reads: 0,
            paths,
        })
    }

    fn xml(
        &mut self,
        path: &str,
        root: &[u8],
        mut visit: impl FnMut(&[Vec<u8>], Event<'_>) -> Result<()>,
    ) -> Result<()> {
        super::sample_checkpoint()?;
        self.reads += 1;
        ensure!(
            self.reads <= MAX_REFS * 2,
            "{EXPANSION_LIMIT}。OFD 引用过多"
        );
        let index = self
            .paths
            .get(&path.to_ascii_lowercase())
            .context("OFD 缺少引用的 XML 页面")?;
        let member = self.zip.by_index(*index).map_err(archive_error)?;
        let size = member.size();
        ensure!(
            size <= self.left && size <= PART && member.compressed_size() <= PART + MIB,
            "{EXPANSION_LIMIT}。OFD 单项 XML 超过 16 MiB 或累计超过 128 MiB"
        );
        self.left -= size;
        let mut bytes = Vec::with_capacity(size as usize);
        member
            .take(size + 1)
            .read_to_end(&mut bytes)
            .context("OFD 内部 XML 已损坏")?;
        ensure!(bytes.len() as u64 == size, "OFD 页面长度不一致");
        let mut reader = Reader::from_reader(bytes.as_slice());
        reader.config_mut().expand_empty_elements = true;
        let mut stack = Vec::<Vec<u8>>::new();
        let mut found = false;
        loop {
            let event = reader.read_event().context("OFD XML 不完整")?;
            match &event {
                Event::Start(e) => {
                    if stack.is_empty() {
                        ensure!(
                            !found && e.local_name().as_ref() == root,
                            "OFD XML 根节点错误"
                        );
                        found = true;
                    }
                    ensure!(
                        stack.len() < 96 && e.name().as_ref().len() < 512,
                        "OFD XML 结构过深或节点名称过长"
                    );
                    stack.push(e.local_name().as_ref().to_vec());
                }
                Event::End(_) => ensure!(!stack.is_empty(), "OFD XML 结构无效"),
                Event::DocType(_) => bail!("不支持带自定义实体的 OFD 文档"),
                Event::Eof => break,
                Event::Text(t) if stack.is_empty() => ensure!(
                    t.as_ref().iter().all(u8::is_ascii_whitespace),
                    "OFD XML 格式错误"
                ),
                _ => {}
            }
            let end = matches!(event, Event::End(_));
            if !stack.is_empty() {
                visit(&stack, event)?
            }
            if end {
                stack.pop();
            }
        }
        ensure!(found && stack.is_empty(), "OFD XML 不完整");
        Ok(())
    }
}

#[derive(Default)]
struct Run {
    text: String,
    x: f32,
    y: f32,
    w: f32,
    size: f32,
    placed: bool,
}
fn number(s: &str) -> Option<f32> {
    s.parse::<f32>()
        .ok()
        .filter(|x| x.is_finite() && x.abs() < 1e6)
}
impl Run {
    fn start(e: &BytesStart<'_>) -> Result<Self> {
        let mut run = Run {
            size: 3.5,
            ..Default::default()
        };
        if let Some(b) = value(e, b"Boundary")? {
            let mut dims = b.split_ascii_whitespace().map(number);
            if let (Some(Some(x)), Some(Some(y)), Some(Some(w))) =
                (dims.next(), dims.next(), dims.next())
            {
                (run.x, run.y, run.w, run.placed) = (x, y, w.max(0.0), true);
            }
        }
        if let Some(size) = value(e, b"Size")?.as_deref().and_then(number) {
            run.size = size.clamp(0.5, 100.0);
        }
        Ok(run)
    }
}
#[derive(Default)]
struct Page {
    runs: Vec<Run>,
    templates: Vec<String>,
}
impl Page {
    fn read(book: &mut Book, path: &str) -> Result<Self> {
        let mut page = Self::default();
        let mut current = None::<Run>;
        let mut hidden = None;
        let mut baseline = None;
        book.xml(path, b"Page", |stack, ev| {
            let tag = stack.last().unwrap().as_slice();
            if let Some(level) = hidden {
                if matches!(ev, Event::End(_)) && stack.len() == level {
                    hidden = None;
                }
                return Ok(());
            }
            if let Event::Start(e) = &ev {
                if matches!(value(e, b"Visible")?.as_deref(), Some("false" | "0"))
                    || value(e, b"Alpha")?.as_deref() == Some("0")
                {
                    hidden = Some(stack.len());
                    return Ok(());
                }
                if stack.len() == 2 && tag == b"Template" {
                    if let Some(id) = value(e, b"TemplateID")? {
                        ensure!(
                            page.templates.len() < 16,
                            "{EXPANSION_LIMIT}。OFD 单页模板过多"
                        );
                        page.templates.push(id)
                    }
                }
            }
            if stack.get(1).map(Vec::as_slice) != Some(b"Content") {
                return Ok(());
            }
            match ev {
                Event::Start(e) if tag == b"TextObject" => {
                    current = Some(Run::start(&e)?);
                    baseline = None;
                }
                Event::Start(e) if tag == b"TextCode" => {
                    if let Some(run) = current.as_mut() {
                        // Consecutive codes in one object frequently split a word
                        // or invoice number. Only explicit row changes break it.
                        if let Some(y) = value(&e, b"Y")?.as_deref().and_then(number) {
                            if baseline.is_some_and(|b: f32| (b - y).abs() > run.size * 0.6) {
                                run.text.push('\n')
                            }
                            baseline = Some(y);
                        }
                    }
                }
                Event::Text(t) if tag == b"TextCode" => {
                    if let Some(run) = current.as_mut() {
                        run.text.push_str(&t.unescape()?)
                    }
                }
                Event::CData(t) if tag == b"TextCode" => {
                    if let Some(run) = current.as_mut() {
                        run.text.push_str(std::str::from_utf8(t.as_ref())?)
                    }
                }
                Event::End(_) if tag == b"TextObject" => {
                    if let Some(run) = current.take().filter(|r| !r.text.trim().is_empty()) {
                        ensure!(
                            page.runs.len() < MAX_RUNS,
                            "{EXPANSION_LIMIT}。OFD 单页文字对象过多"
                        );
                        page.runs.push(run);
                    }
                }
                _ => {}
            }
            Ok(())
        })?;
        Ok(page)
    }
    fn emit(mut self, loc: &str, out: &mut Collector<'_>) -> Result<()> {
        if self.runs.iter().all(|r| r.placed) {
            // Page objects need not be in reading order. Group nearby baselines
            // and keep numbers split across touching objects searchable.
            self.runs.sort_by(|a, b| a.y.total_cmp(&b.y));
            let mut rest = self.runs.as_mut_slice();
            while let Some(head) = rest.first() {
                let n = rest
                    .iter()
                    .take_while(|r| r.y - head.y <= 0.38 * r.size.min(head.size))
                    .count();
                let (row, tail) = rest.split_at_mut(n);
                row.sort_by(|a, b| a.x.total_cmp(&b.x));
                let mut text = String::new();
                let mut right = 0.0;
                for r in row {
                    if !text.is_empty() && r.x - right > r.size * 0.55 {
                        text.push(' ')
                    }
                    text.push_str(&r.text);
                    right = r.x + r.w;
                }
                out.add(loc, &text)?;
                rest = tail;
            }
        } else {
            for r in self.runs {
                out.add(loc, &r.text)?
            }
        }
        Ok(())
    }
}

pub(super) fn read(path: &Path, out: &mut Collector<'_>) -> Result<()> {
    let mut book = Book::open(path)?;
    let mut roots = Vec::new();
    let mut link = String::new();
    book.xml("OFD.xml", b"OFD", |stack, ev| {
        if stack.len() == 3 && stack[1] == b"DocBody" && stack[2] == b"DocRoot" {
            match ev {
                Event::Text(t) => link.push_str(&t.unescape()?),
                Event::CData(t) => link.push_str(std::str::from_utf8(t.as_ref())?),
                Event::End(_) => {
                    ensure!(roots.len() < 128, "{EXPANSION_LIMIT}。OFD 文档数量过多");
                    roots.push(resolve("", &link)?);
                    link.clear();
                }
                _ => {}
            }
        }
        Ok(())
    })?;
    ensure!(!roots.is_empty(), "OFD 文档缺少入口信息");
    let mut total = 0usize;
    let multiple = roots.len() > 1;
    for (doc, root) in roots.into_iter().enumerate() {
        let mut pages = Vec::new();
        let mut templates = HashMap::new();
        book.xml(&root, b"Document", |stack, ev| {
            if let Event::Start(e) = ev {
                if stack.len() == 3 && stack[1] == b"Pages" && stack[2] == b"Page" {
                    total += 1;
                    ensure!(total <= MAX_REFS, "{EXPANSION_LIMIT}。OFD 页数过多");
                    pages.push(resolve(
                        &root,
                        &value(&e, b"BaseLoc")?.context("OFD 缺少页面位置")?,
                    )?);
                } else if stack.len() == 3
                    && stack[1] == b"CommonData"
                    && stack[2] == b"TemplatePage"
                {
                    if let (Some(id), Some(loc)) = (value(&e, b"ID")?, value(&e, b"BaseLoc")?) {
                        ensure!(
                            templates.len() < 1024,
                            "{EXPANSION_LIMIT}。OFD 模板数量过多"
                        );
                        templates.insert(id, resolve(&root, &loc)?);
                    }
                }
            }
            Ok(())
        })?;
        for (i, path) in pages.into_iter().enumerate() {
            let loc = if multiple {
                format!("文档 {} · 第 {} 页", doc + 1, i + 1)
            } else {
                format!("第 {} 页", i + 1)
            };
            let mut page = Page::read(&mut book, &path)?;
            let mut seen = HashSet::new();
            for id in &page.templates {
                if let Some(path) = templates.get(id).filter(|p| seen.insert(*p)) {
                    let template = Page::read(&mut book, path)?;
                    ensure!(
                        page.runs.len() + template.runs.len() <= MAX_RUNS,
                        "{EXPANSION_LIMIT}。OFD 单页文字对象过多"
                    );
                    page.runs.extend(template.runs);
                }
            }
            page.emit(&loc, out)?;
            out.flush()?;
        }
    }
    ensure!(
        out.emitted,
        "OFD 没有可提取的文字，可能是扫描件或轮廓字。请打开原文件查看"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn fixture(parts: &[(&str, &str)]) -> Result<Chunks> {
        static ID: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "perch-{}-{}.OFD",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        let mut archive = zip::ZipWriter::new(File::create_new(&path)?);
        for &(name, body) in parts {
            archive.start_file(name, zip::write::SimpleFileOptions::default())?;
            archive.write_all(body.as_bytes())?;
        }
        drop(archive.finish()?);
        let result = parse(&path);
        std::fs::remove_file(path)?;
        result
    }
    const MANIFEST:&str="<ofd:OFD xmlns:ofd='http://www.ofdspec.org/2016'><ofd:DocBody><ofd:DocRoot>/Doc_0/Document.xml</ofd:DocRoot></ofd:DocBody></ofd:OFD>";
    const DOC: &str = "<Document><Pages><Page ID='2' BaseLoc='Pages/P.xml'/></Pages></Document>";

    #[test]
    fn invoice_page_order_templates_and_split_digits() -> Result<()> {
        let chunks=fixture(&[
            ("OFD.xml",MANIFEST),
            ("Doc_0/Document.xml","<Document><CommonData><TemplatePage ID='11' BaseLoc='Tpl.xml'/></CommonData>
                <Pages><Page ID='2' BaseLoc='Pages/P.xml'/><Page ID='1' BaseLoc='/Doc_0/A.xml'/></Pages></Document>"),
            ("Doc_0/A.xml","<Page><Content><Layer><TextObject><TextCode>备注 &amp; 说明</TextCode></TextObject></Layer></Content></Page>"),
            ("Doc_0/Tpl.xml","<Page><Content><Layer><TextObject Boundary='0 1 40 4'><TextCode>电子发票</TextCode></TextObject></Layer></Content></Page>"),
            ("Doc_0/Pages/P.xml","<ofd:Page xmlns:ofd='http://www.ofdspec.org/2016'><ofd:Template TemplateID='11'/><ofd:Content><ofd:Layer>
                <ofd:TextObject Boundary='20 9 7 4'><ofd:TextCode><![CDATA[890]]></ofd:TextCode></ofd:TextObject>
                <ofd:TextObject Boundary='1 9 19 4'><ofd:TextCode>1234</ofd:TextCode><ofd:TextCode>567</ofd:TextCode></ofd:TextObject>
                <ofd:TextObject Visible='false'><ofd:TextCode>隐藏</ofd:TextCode></ofd:TextObject>
                </ofd:Layer></ofd:Content></ofd:Page>"),
            ("Doc_0/Attachments/secret.xml","<Page><Content><Layer><TextObject><TextCode>附件</TextCode></TextObject></Layer></Content></Page>")
        ])?;
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].0, "第 1 页");
        assert!(chunks[0].1.starts_with("电子发票") && chunks[0].1.contains("1234567890"));
        assert!(!chunks[0].1.contains("隐藏") && !chunks[0].1.contains("附件"));
        assert_eq!(
            chunks[1],
            ("第 2 页".to_string(), "备注 & 说明".to_string())
        );
        Ok(())
    }

    #[test]
    fn multiple_doc_bodies_keep_distinct_page_locations() -> Result<()> {
        let chunks = fixture(&[
            ("OFD.xml","<OFD><DocBody><DocRoot>First.xml</DocRoot></DocBody><DocBody><DocRoot>Second.xml</DocRoot></DocBody></OFD>"),
            ("First.xml", DOC),
            ("Second.xml", DOC),
            ("Pages/P.xml", "<Page><Content><Layer><TextObject><TextCode>票据</TextCode></TextObject></Layer></Content></Page>"),
        ])?;
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].0, "文档 1 · 第 1 页");
        assert_eq!(chunks[1].0, "文档 2 · 第 1 页");
        Ok(())
    }

    #[test]
    fn image_pages_without_text_report_a_clear_reason() {
        let e = fixture(&[
            ("OFD.xml", MANIFEST),
            ("Doc_0/Document.xml", DOC),
            (
                "Doc_0/Pages/P.xml",
                "<Page><Content><Layer><ImageObject ResourceID='2'/></Layer></Content></Page>",
            ),
        ])
        .unwrap_err();
        assert!(e.to_string().contains("扫描件"), "{e}");
    }

    #[test]
    fn invalid_parts_and_entities_fail_closed() {
        assert!(fixture(&[("OFD.xml", "<!DOCTYPE OFD><OFD/>")])
            .unwrap_err()
            .to_string()
            .contains("实体"));
        for t in [
            "../../outside.xml",
            "https://example.org/a.xml",
            r"\\server\share\a.xml",
            "/a.pdf",
            r"C:\a.xml",
        ] {
            assert!(resolve("Doc_0/Document.xml", t).is_err());
        }
        assert_eq!(
            resolve("Doc_0/Document.xml", "../Pages/P.xml").unwrap(),
            "Pages/P.xml"
        );
        assert!(fixture(&[
            ("OFD.xml", MANIFEST),
            ("Doc_0/Document.xml", DOC),
            ("Doc_0/Pages/P.xml", "<Page><Content>")
        ])
        .is_err());
    }

    #[test]
    fn damaged_packages_are_not_classified_as_password_protected() {
        let err = ZipArchive::new(std::io::Cursor::new(b"")).unwrap_err();
        let message = archive_error(err).to_string();
        assert!(message.contains("格式"));
        assert!(!message.contains("密码") && !message.contains("已加密"));
        for err in [
            ZipError::InvalidPassword,
            ZipError::UnsupportedArchive(ZipError::PASSWORD_REQUIRED),
        ] {
            assert!(archive_error(err).to_string().contains("需要密码"));
        }
    }

    #[test]
    fn compressed_oversized_xml_is_refused_before_extracting() {
        let payload = " ".repeat(PART as usize + 1);
        let e = fixture(&[("OFD.xml", &payload)]).unwrap_err();
        assert!(e.to_string().contains("16 MiB"), "{e}");
    }
}
