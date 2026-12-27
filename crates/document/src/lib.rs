//! Streaming readers. OOXML members are opened by name and never unpacked.
//! Large XLSX shared-string dictionaries use a bounded RAM cache plus a private temporary file.
use anyhow::{bail, ensure, Context, Result};
use quick_xml::{
    events::{BytesStart, BytesText, Event},
    Reader,
};
use std::{
    collections::HashMap,
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
};
use zip::ZipArchive;

mod ofd;
mod office_drawings;
mod office_export;
mod office_parts;
mod pdf;
pub use pdf::PdfDocument;
mod scratch;
mod shared_strings;
use shared_strings::SharedStrings;
mod wps;
mod diagnostic;
pub use diagnostic::sample_failure;

pub use scratch::scratch;

/// Scalar counts used by both the collector and cross-chunk literal verification.
pub const SEGMENT: usize = 760;
pub const OVERLAP: usize = 64;
const MIB: u64 = 1024 * 1024;
/// Stable diagnostic for unchanged files that should not be expanded on each query.
pub const EXPANSION_LIMIT: &str = "文档展开量超限";
const MAX_OUTPUT: u64 = 512 * MIB;
const MAX_PARTS: usize = 500_000;
pub type Chunks = Vec<(String, String)>;

/// Includes both old binary Office families and newer ZIP-based exports.
/// Only these known document extensions may enter the container dispatcher.
pub fn is_office(ext: &str) -> bool {
    matches!(
        ext,
        "doc" | "dot" | "rtf" | "wps" | "wpt" | "docx" | "docm" | "dotx" | "dotm"
            | "xls" | "xlt" | "et" | "ett" | "xlsx" | "xlsm" | "xltx" | "xltm"
            | "ppt" | "pot" | "pps" | "dps" | "dpt" | "pptx" | "pptm" | "potx" | "potm"
            | "ppsx" | "ppsm"
    )
}

pub fn supported(ext: &str) -> bool {
    is_office(ext) || matches!(
        ext,
        "pdf" | "ofd" | "txt" | "md" | "markdown" | "csv" | "tsv" | "log"
            | "json" | "xml" | "html" | "htm" | "yaml" | "yml"
    )
}

/// Compatibility helper for tests and small documents. Prefer stream() in production.
pub fn parse(path: &Path) -> Result<Chunks> {
    let mut chunks = Vec::new();
    stream(path, &mut |loc, text| {
        chunks.push((loc, text));
        Ok(())
    })?;
    Ok(chunks)
}

// A sample is parsed synchronously on the caller's thread.  The regular
// indexer may be running in parallel and must retain its own limits.
thread_local! {
    static SAMPLE_END: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
}

fn sampling() -> bool {
    SAMPLE_END.get().is_some()
}

fn sample_checkpoint() -> Result<()> {
    if let Some(end) = SAMPLE_END.get() {
        ensure!(std::time::Instant::now() < end, "本次文档取样超时");
    }
    Ok(())
}

struct SampleScope(Option<std::time::Instant>);
impl SampleScope {
    fn enter() -> Self {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let previous = SAMPLE_END.get();
        SAMPLE_END.set(Some(previous.map_or(end, |outer| outer.min(end))));
        Self(previous)
    }
}
impl Drop for SampleScope {
    fn drop(&mut self) {
        SAMPLE_END.set(self.0);
    }
}

/// Stream for short, in-memory tests only. Skip oversized dictionaries before
/// creating a scratch file. The deadline is cooperative, including between PDF
/// pages, and cannot interrupt an individual native call.
pub fn stream_sample(
    path: &Path,
    emit: &mut dyn FnMut(String, String) -> Result<()>,
) -> Result<()> {
    let _scope = SampleScope::enter();
    stream(path, &mut |loc, text| {
        sample_checkpoint()?;
        emit(loc, text)
    })
}

/// Emits location + text as the source is read. A callback error immediately
/// cancels the read. Consumers should only commit persistent state after Ok.
pub fn stream(path: &Path, emit: &mut dyn FnMut(String, String) -> Result<()>) -> Result<()> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    ensure!(supported(&ext), "此文件格式只支持按名称查找");
    let mut out = Collector {
        emit,
        first: String::new(),
        last: String::new(),
        buf: String::new(),
        len: 0,
        emitted: false,
        remaining: Some((MAX_OUTPUT, MAX_PARTS)),
    };
    match ext.as_str() {
        ext if is_office(ext) => wps::read(path, ext, &mut out)?,
        "pdf" => pdf::read(path, &mut out)?,
        "ofd" => ofd::read(path, &mut out)?,
        _ => {
            // Text streams cannot expand references like shared workbook
            // strings. Keep their existing configurable input size policy.
            out.remaining = None;
            plain(File::open(path)?, &ext, &mut out)?
        }
    }
    out.flush()?;
    if !out.emitted {
        if ext == "pdf" {
            bail!("PDF 未提取到文字，可能是扫描件，需要 OCR");
        }
        bail!("文档没有可提取的文字");
    }
    Ok(())
}

// Adjacent short lines or table rows are grouped without inventing page numbers.
// A long line is split with a small overlap, including its final partial segment.
struct Collector<'a> {
    emit: &'a mut dyn FnMut(String, String) -> Result<()>,
    buf: String,
    first: String,
    last: String,
    len: usize,
    emitted: bool,
    remaining: Option<(u64, usize)>,
}
impl Collector<'_> {
    fn send(&mut self, location: String, text: String) -> Result<()> {
        // Account for the complete spill record before yielding any of it.
        // On failure stream() returns Err, so the caller discards the entire stage.
        if let Some((bytes, parts)) = &mut self.remaining {
            let record = (location.len() + text.len() + 8) as u64;
            ensure!(
                *bytes >= record && *parts > 0,
                "{EXPANSION_LIMIT}。单份文档展开后超过 512 MiB 或 50 万片段，请拆分后重试"
            );
            *bytes -= record;
            *parts -= 1;
        }
        self.emitted = true;
        (self.emit)(location, text)
    }
    fn flush(&mut self) -> Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let mut loc = std::mem::take(&mut self.first);
        if !self.last.is_empty() && self.last != loc {
            let suffix = if loc.ends_with(" 行") { " 行" } else { "" };
            let from = loc.trim_end_matches(suffix);
            let prefix = from.trim_end_matches(|c: char| c.is_ascii_digit());
            // Compress a range only when both locations refer to the same sheet,
            // table or paragraph sequence. Different source contexts keep both names.
            let end = self
                .last
                .strip_prefix(prefix)
                .and_then(|v| v.strip_suffix(suffix))
                .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()));
            if self.last.strip_prefix(&loc) == Some(" · 备注") {
                loc.push_str("（含备注）");
            } else if let Some(end) = end {
                loc.truncate(from.len());
                loc.push('–');
                loc.push_str(end);
                loc.push_str(suffix);
            } else {
                loc.push_str(" 至 ");
                loc.push_str(&self.last);
            }
        }
        let text = std::mem::take(&mut self.buf);
        self.last.clear();
        self.len = 0;
        self.send(loc, text)
    }
    // Flush long unterminated lines or paragraphs incrementally, retaining
    // the same overlap at buffer boundaries as at ordinary split points.
    fn reduce(&mut self, loc: &str, line: &mut String) -> Result<()> {
        if line.len() < 8192 {
            return Ok(());
        }
        self.flush()?;
        let mut rest = line.as_str();
        while rest.len() > 4 * SEGMENT {
            let mut it = rest.char_indices();
            let next = it.nth(SEGMENT - OVERLAP).unwrap().0;
            let end = it.nth(OVERLAP - 1).unwrap().0;
            if !rest[..end].trim().is_empty() {
                self.send(loc.to_owned(), rest[..end].to_owned())?;
            }
            rest = &rest[next..];
        }
        let used = line.len() - rest.len();
        line.drain(..used);
        Ok(())
    }
    fn add(&mut self, loc: &str, raw: &str) -> Result<()> {
        let s = raw.trim();
        if s.is_empty() {
            return Ok(());
        }
        let n = s.chars().count();
        if self.len + n + 1 > SEGMENT {
            self.flush()?;
        }
        if n > SEGMENT {
            let mut rest = s;
            loop {
                let mut iter = rest.char_indices();
                let pivot = iter.nth(SEGMENT - OVERLAP).map(|x| x.0);
                if let Some((i, _)) = iter.nth(OVERLAP - 1) {
                    self.send(loc.into(), rest[..i].into())?;
                    rest = &rest[pivot.unwrap()..];
                } else {
                    self.send(loc.into(), rest.into())?;
                    return Ok(());
                }
            }
        }
        if self.buf.is_empty() {
            self.first.push_str(loc);
        } else {
            self.buf.push('\n');
            self.len += 1;
        }
        self.last.clear();
        self.last.push_str(loc);
        self.buf.push_str(s);
        self.len += n;
        Ok(())
    }
}

fn plain(file: File, ext: &str, out: &mut Collector) -> Result<()> {
    plain_encoded(file, ext, out, None)
}

fn plain_encoded(
    mut file: File,
    ext: &str,
    out: &mut Collector,
    hint: Option<&'static encoding_rs::Encoding>,
) -> Result<()> {
    use encoding_rs::{CoderResult, Decoder, Encoding, GB18030, UTF_8};
    const BLOCK: usize = 64 * 1024;
    // Don't pick a legacy encoding from a broken code unit at a block boundary.
    // Entirely ASCII prefixes are emitted immediately; defer the choice until
    // non-ASCII data appears. A BOM takes precedence and is consumed only once.
    let mut input = vec![0u8; BLOCK + 4];
    let mut decoder: Option<Decoder> = hint.map(|enc| enc.new_decoder_without_bom_handling());
    let mut output = String::with_capacity(3 * BLOCK + 64);
    let mut first = true;
    let mut errors = 0;
    let markup = matches!(ext, "html" | "htm" | "xml");
    let mut export = (ext == "office-export").then(office_export::Export::default);
    let mut inside = false;
    let mut line = String::new();
    let mut number = 1usize;
    loop {
        sample_checkpoint()?;
        let mut n = 0;
        while n < BLOCK {
            let got = file.read(&mut input[n..BLOCK])?;
            if got == 0 {
                break;
            }
            n += got;
        }
        let mut start = 0;
        if first {
            first = false;
            if let Some((enc, skip)) = Encoding::for_bom(&input[..n]) {
                decoder = Some(enc.new_decoder_without_bom_handling());
                start = skip;
            }
        }
        if decoder.is_none() && !input[..n].is_ascii() {
            if n == BLOCK
                && std::str::from_utf8(&input[..n]).is_err_and(|e| e.error_len().is_none())
            {
                // Decode the first multibyte sequence even when it straddles the initial sample.
                let k = file.read(&mut input[n..])?;
                n += k;
            }
            let enc = match std::str::from_utf8(&input[..n]) {
                Ok(_) => UTF_8,
                Err(e) if e.error_len().is_none() && n >= BLOCK => UTF_8,
                Err(_) => GB18030,
            };
            decoder = Some(enc.new_decoder_without_bom_handling());
        }
        let text = if let Some(d) = &mut decoder {
            output.clear();
            let (status, read, bad) = d.decode_to_string(&input[start..n], &mut output, n < BLOCK);
            ensure!(
                matches!(status, CoderResult::InputEmpty) && read == n - start,
                "解码缓冲区不足"
            );
            if bad {
                errors += output.matches('\u{fffd}').count();
                ensure!(errors < 11, "无法识别文件编码，请转为 UTF-8");
            }
            output.as_str()
        } else {
            std::str::from_utf8(&input[..n])?
        };
        ensure!(
            !text.contains('\0') && (ext != "office-text"
                || !text.chars().any(|ch| ch.is_control() && !matches!(ch, '\t' | '\n' | '\r' | '\u{c}'))),
            "文件可能包含二进制内容，暂无法按文本读取"
        );
        if let Some(export) = export.as_mut() {
            export.feed(text, out)?;
            if n < BLOCK { return export.finish(out); }
            continue;
        }
        for piece in text.split_inclusive('\n') {
            let end = piece.ends_with('\n');
            let s = piece.strip_suffix('\n').unwrap_or(piece);
            if markup {
                for c in s.chars() {
                    match c {
                        '<' => {
                            inside = true;
                            line.push(' ')
                        }
                        '>' if inside => inside = false,
                        _ if !inside => line.push(c),
                        _ => {}
                    }
                }
            } else {
                line.push_str(s)
            }
            if end {
                if !line.trim().is_empty() {
                    let loc = format!("第 {number} 行");
                    if markup {
                        let text = quick_xml::escape::unescape(&line).unwrap_or((&line[..]).into());
                        out.add(&loc, &text)?;
                    } else {
                        out.add(&loc, &line)?;
                    }
                }
                line.clear();
                number += 1;
            } else if line.len() >= 8192 {
                out.reduce(&format!("第 {number} 行"), &mut line)?;
            }
        }
        if n < BLOCK {
            break;
        }
    }
    if !line.trim().is_empty() {
        let loc = format!("第 {number} 行");
        if markup {
            let text = quick_xml::escape::unescape(&line).unwrap_or((&line[..]).into());
            out.add(&loc, &text)?;
        } else {
            out.add(&loc, &line)?;
        }
    }
    Ok(())
}

struct Package {
    aliases: office_parts::Aliases,
    zip: ZipArchive<BufReader<File>>,
    remaining: u64,
}

// quick-xml normally collects an entire text node into one event. Some
// producers put a whole document into a single w:t. For a run crossing the
// read buffer, pass successive complete UTF-8 slices to the same consumer,
// keeping split entities and code points until the following read. Leave
// the opening '<' of the next markup for quick-xml's regular state machine.
fn long_run<R: Read>(
    reader: &mut Reader<BufReader<std::io::Take<R>>>,
    pending: &mut Vec<u8>,
    visitor: &mut impl FnMut(Event<'_>) -> Result<()>,
) -> Result<()> {
    loop {
        // This path can consume a whole multi-megabyte run as a single
        // XML event, bypassing the normal event-count checkpoints.
        sample_checkpoint()?;
        reader.get_mut().get_mut().set_limit(32 * MIB);
        let mut stream = reader.stream();
        let bytes = stream.fill_buf()?;
        ensure!(!bytes.is_empty(), "Office 文本节点不完整");
        let marker = bytes.iter().position(|b| *b == b'<');
        let n = marker.unwrap_or(bytes.len());
        pending.extend_from_slice(&bytes[..n]);
        stream.consume(n);
        let mut end = pending.len();
        if marker.is_none() {
            // Split before an incomplete multibyte code point or '&amp;'.
            if let Err(err) = std::str::from_utf8(pending) {
                ensure!(err.error_len().is_none(), "Office 文本编码无效");
                end = err.valid_up_to();
            }
            if let Some(pos) = pending[..end]
                .iter()
                .rposition(|b| matches!(b, b'&' | b';'))
            {
                if pending[pos] == b'&' {
                    ensure!(end - pos <= 64, "Office 实体引用过长");
                    end = pos;
                }
            }
        }
        if end != 0 {
            visitor(Event::Text(BytesText::from_escaped(std::str::from_utf8(
                &pending[..end],
            )?)))?;
            pending.drain(..end);
        }
        if marker.is_some() {
            return Ok(());
        }
    }
}
impl Package {
    fn open(file: File) -> Result<Self> {
        let zip = ZipArchive::new(BufReader::new(file))
            .map_err(|_| anyhow::anyhow!("Office 压缩包不完整或格式不正确，请核对原文件"))?;
        ensure!(zip.len() <= 30000, "Office 文件中的内部对象过多");
        Ok(Self {
            aliases: office_parts::Aliases::build(&zip)?,
            zip,
            remaining: if sampling() { 32 * MIB } else { 8192 * MIB },
        })
    }
    fn has(&self, name: &str) -> bool {
        self.zip.index_for_name(name).is_some() || self.aliases.lookup(name).is_some()
    }
    // A conflicting set of aliases is not a missing relationship manifest.
    // A directory fallback in that case risks indexing an obsolete part.
    fn has_manifest(&self, canonical: &str) -> Result<bool> {
        let found = self.has(canonical);
        ensure!(
            found || !self.aliases.ambiguous(canonical),
            "Office 内部关系清单名称冲突，无法识别"
        );
        Ok(found)
    }
    fn xml(&mut self, name: &str, mut visitor: impl FnMut(Event<'_>) -> Result<()>) -> Result<()> {
        let name = if self.zip.index_for_name(name).is_some() {
            name
        } else {
            self.aliases.lookup(name).unwrap_or(name)
        };
        let member = self
            .zip
            .by_name(name)
            .with_context(|| format!("Office 文件缺少或无法读取 {name}"))?;
        let size = member.size();
        ensure!(
            size <= self.remaining && size <= 4096 * MIB,
            "{EXPANSION_LIMIT}。Office 内部 XML 单个超过 4 GiB 或累计超过 8 GiB"
        );
        self.remaining -= size;
        let mut reader = Reader::from_reader(BufReader::with_capacity(
            32768,
            member.take(size + 1).take(32 * MIB),
        ));
        reader.config_mut().expand_empty_elements = true;
        let mut depth: usize = 0;
        let mut buf = Vec::with_capacity(4096);
        let mut events = 0usize;
        loop {
            if events.is_multiple_of(2048) {
                sample_checkpoint()?;
            }
            events += 1;
            // quick-xml buffers a single node at a time. Bound only one
            // pathological node, not the size of the whole XML part.
            reader.get_mut().get_mut().set_limit(32 * MIB);
            let event = reader
                .read_event_into(&mut buf)
                .context("Office 内部 XML 不完整")?;
            ensure!(
                reader.get_ref().get_ref().limit() != 0,
                "Office 内部 XML 单个节点过大"
            );
            match &event {
                Event::Eof => break,
                Event::Start(_) => {
                    depth += 1;
                    ensure!(depth <= 512, "Office 内部结构过深");
                }
                Event::End(_) => {
                    ensure!(depth > 0, "Office 内部结构无效");
                    depth -= 1;
                }
                Event::DocType(_) => bail!("不支持含自定义实体的 Office 文档"),
                _ => {}
            }
            let split = matches!(&event, Event::Start(e) if e.local_name().as_ref() == b"t")
                && !reader.get_ref().buffer().contains(&b'<');
            visitor(event)?;
            buf.clear();
            if split {
                long_run(&mut reader, &mut buf, &mut visitor)?;
            }
        }
        ensure!(
            depth == 0 && reader.into_inner().into_inner().into_inner().limit() == 1,
            "Office 内部数据不完整"
        );
        Ok(())
    }
}

fn attr(e: &BytesStart<'_>, key: &[u8]) -> Result<Option<String>> {
    for a in e.attributes().with_checks(false) {
        let a = a?;
        if a.key.as_ref() == key {
            ensure!(a.value.len() <= 8192, "Office 属性值过长");
            return Ok(Some(a.unescape_value()?.into_owned()));
        }
    }
    Ok(None)
}

// No external relationships are opened. Relationship targets are only looked up
// inside the same ZIP archive. Never resolve absolute filesystem or network paths.
fn relationships(z: &mut Package, file: &str, base: &str) -> Result<HashMap<String, String>> {
    let mut rels = HashMap::new();
    let mut remaining = 32 * MIB;
    if z.has(file) {
        z.xml(file, |ev| {
            if let Event::Start(e) = ev {
                if e.local_name().as_ref() == b"Relationship"
                    && !attr(&e, b"TargetMode")?.is_some_and(|v| v.eq_ignore_ascii_case("external"))
                {
                    if let (Some(id), Some(path)) = (attr(&e, b"Id")?, attr(&e, b"Target")?) {
                        let bytes = (id.len() + path.len()) as u64;
                        ensure!(
                            remaining >= bytes,
                            "{EXPANSION_LIMIT}。Office 内部关系列表过大"
                        );
                        remaining -= bytes;
                        let path = path.replace('\\', "/");
                        if path.contains(':') || path.starts_with("//") {
                            return Ok(());
                        }
                        let mut parts = if path.starts_with('/') {
                            vec![]
                        } else {
                            base.split('/').collect::<Vec<_>>()
                        };
                        for p in path.split('/') {
                            match p {
                                "" | "." => {}
                                ".." => {
                                    if parts.pop().is_none() {
                                        return Ok(());
                                    }
                                }
                                _ => parts.push(p),
                            }
                        }
                        ensure!(rels.len() < 30000, "Office 内部关系过多");
                        rels.insert(id, parts.join("/"));
                    }
                }
            }
            Ok(())
        })?;
    }
    Ok(rels)
}

fn office_part(path: &str, parent: &str) -> bool {
    path.get(..parent.len()).is_some_and(|s| s.eq_ignore_ascii_case(parent))
}

// Used only when a manifest is absent. Use the same bounded alias map
// as explicit relationships and return canonical names so related parts
// (e.g. slide notes) have correct parent paths even with DOS separators.
fn numbered(z: &Package, prefix: &str) -> Result<Vec<(usize, String)>> {
    let mut files = Vec::new();
    for name in z.aliases.normalized_names() {
        let Some(suffix) = name.strip_prefix(prefix).and_then(|s| s.strip_suffix(".xml")) else {
            continue;
        };
        let Ok(i) = suffix.parse::<usize>() else { continue };
        ensure!(z.has(name), "Office 内部部件名称冲突，无法识别");
        files.push((i, name.to_owned()));
    }
    files.sort_unstable();
    Ok(files)
}

fn word(z: &mut Package, out: &mut Collector) -> Result<()> {
    let mut files = vec![("word/document.xml".to_owned(), "正文")];
    if !z.has_manifest("word/_rels/document.xml.rels")? {
        for (prefix, tag) in [("word/header", "页眉"), ("word/footer", "页脚")] {
            for (_, n) in numbered(z, prefix)? {
                files.push((n, tag))
            }
        }
    }
    for (name, tag) in [
        ("word/footnotes.xml", "脚注"),
        ("word/endnotes.xml", "尾注"),
    ] {
        if z.has(name) {
            files.push((name.to_owned(), tag))
        }
    }
    let mut files = std::collections::VecDeque::from(files);
    while let Some((name, tag)) = files.pop_front() {
        let mut drawings = office_drawings::Parts::default();
        let mut first = true;
        let mut wrong_root = false;
        let (mut table, mut row, mut para, mut table_depth, mut del) =
            (0usize, 0usize, 0usize, 0usize, 0usize);
        let mut line = String::new();
        let mut in_text = false;
        z.xml(&name, |ev| {
            if wrong_root {
                return Ok(());
            }
            match ev {
                Event::Start(e) => {
                    if first {
                        first = false;
                        let key = e.local_name();
                        if (tag == "页眉" && key.as_ref() != b"hdr")
                            || (tag == "页脚" && key.as_ref() != b"ftr")
                        {
                            wrong_root = true;
                            return Ok(());
                        }
                    }
                    if del == 0 {
                        drawings.observe(
                            &e,
                            if tag == "正文" { "word" } else { "word-part" },
                            || {
                                if table_depth == 0 {
                                    format!("{tag} · 段落 {para}")
                                } else {
                                    format!("{tag} · 表 {table} 第 {row} 行")
                                }
                            },
                        )?;
                    }
                    match e.local_name().as_ref() {
                        b"del" | b"moveFrom" | b"sectPrChange" => del += 1,
                        b"tbl" => {
                            table_depth += 1;
                            if table_depth == 1 {
                                out.flush()?;
                                table += 1;
                                row = 0;
                            }
                        }
                        b"tr" if table_depth == 1 => row += 1,
                        b"p" if table_depth == 0 => para += 1,
                        b"t" if del == 0 => in_text = true,
                        b"tab" | b"br" | b"cr" => line.push(' '),
                        _ => {}
                    }
                }
                Event::Text(t) if in_text => line.push_str(&t.unescape()?),
                Event::CData(t) if in_text => line.push_str(&String::from_utf8_lossy(&t)),
                Event::End(e) => match e.local_name().as_ref() {
                    b"del" | b"moveFrom" | b"sectPrChange" => del = del.saturating_sub(1),
                    b"tbl" => {
                        table_depth = table_depth.saturating_sub(1);
                        if table_depth == 0 {
                            out.flush()?;
                        }
                    }
                    b"t" => in_text = false,
                    b"tc" => line.push('\t'),
                    b"p" if table_depth == 0 => {
                        out.add(&format!("{tag} · 段落 {para}"), &line)?;
                        line.clear();
                    }
                    b"p" => line.push(' '),
                    b"tr" if table_depth == 1 => {
                        out.add(&format!("{tag} · 表 {table} 第 {row} 行"), &line)?;
                        line.clear();
                    }
                    _ => {}
                },
                _ => {}
            }
            if line.len() >= 8192 {
                if table_depth == 0 {
                    out.reduce(&format!("{tag} · 段落 {para}"), &mut line)?;
                } else {
                    out.reduce(&format!("{tag} · 表 {table} 第 {row} 行"), &mut line)?;
                }
            }
            Ok(())
        })?;
        out.flush()?;
        for header in drawings.resolve(z, &name, out)?.into_iter().rev() {
            files.push_front(header);
        }
    }
    Ok(())
}

fn spreadsheet(z: &mut Package, out: &mut Collector) -> Result<()> {
    let manifest = z.has_manifest("xl/_rels/workbook.xml.rels")?;
    let rels = relationships(z, "xl/_rels/workbook.xml.rels", "xl")?;
    let mut sheets = Vec::new();
    z.xml("xl/workbook.xml", |ev| {
        if let Event::Start(e) = ev {
            if e.local_name().as_ref() == b"sheet" {
                let title = attr(&e, b"name")?.unwrap_or_else(|| "工作表".into());
                let id = office_parts::relationship_id(&e)?.unwrap_or_default();
                if let Some(path) = rels.get(&id) {
                    if office_part(path, "xl/worksheets/") {
                        ensure!(
                            title.len() < 512 && sheets.len() < 4096,
                            "工作表名称过长或工作表过多"
                        );
                        sheets.push((office_parts::xstring(&title).into_owned(), path.to_owned()));
                    }
                } else if manifest {
                    bail!("Excel 工作表关系缺少或无效");
                }
            }
        }
        Ok(())
    })?;
    if sheets.is_empty() && !manifest {
        for (n, path) in numbered(z, "xl/worksheets/sheet")? {
            sheets.push((format!("工作表 {n}"), path))
        }
    }
    let mut strings = SharedStrings::default();
    if z.has("xl/sharedStrings.xml") {
        let mut text = String::new();
        let mut in_text = false;
        let mut phonetic = false;

        z.xml("xl/sharedStrings.xml", |ev| {
            match ev {
                Event::Start(e) => match e.local_name().as_ref() {
                    b"rPh" => phonetic = true,
                    b"t" if !phonetic => in_text = true,
                    _ => {}
                },
                Event::Text(t) if in_text => text.push_str(&t.unescape()?),
                // CDATA carries literal text. Preserve it without a second entity decode.
                Event::CData(t) if in_text => text.push_str(std::str::from_utf8(t.as_ref())?),
                Event::End(e) => match e.local_name().as_ref() {
                    b"t" => in_text = false,
                    b"rPh" => phonetic = false,
                    b"si" => {
                        strings.push(&office_parts::xstring(&text))?;
                        text.clear();
                    }
                    _ => {}
                },
                _ => {}
            }
            ensure!(text.len() <= 256 * 1024, "Excel 单个共享字符串超过保护上限");
            Ok(())
        })?;
    }
    strings.finish()?;
    for (title, path) in sheets {
        let mut row = String::new();
        let mut row_num = 0usize;
        let (mut column, mut previous) = (0usize, 0usize);
        let mut kind = String::new();
        let mut value = String::new();
        let mut formula = String::new();
        let mut data = 0u8;
        let mut phonetic = false;
        let mut drawings = office_drawings::Parts::default();
        z.xml(&path, |ev| {
            match ev {
                Event::Start(e) => match e.local_name().as_ref() {
                    b"drawing" => drawings.observe(&e, "xl", || title.clone())?,
                    b"row" => {
                        column = 0;
                        previous = 0;
                        row_num = attr(&e, b"r")?
                            .and_then(|n| n.parse().ok())
                            .unwrap_or(row_num.saturating_add(1))
                    }
                    b"c" => {
                        let cell = attr(&e, b"r")?.unwrap_or_default();
                        let col = cell
                            .bytes()
                            .take(3)
                            .take_while(u8::is_ascii_alphabetic)
                            .fold(0usize, |acc, ch| {
                                acc * 26 + usize::from(ch.to_ascii_uppercase() - b'A' + 1)
                            });
                        column = if col == 0 { column + 1 } else { col };
                        kind = attr(&e, b"t")?.unwrap_or_default();
                        value.clear();
                        formula.clear();
                    }
                    b"rPh" => phonetic = true,
                    b"v" | b"t" if !phonetic => data = 1,
                    b"f" => data = 2,
                    _ => {}
                },
                Event::Text(t) if data == 1 => value.push_str(&t.unescape()?),
                Event::Text(t) if data == 2 => formula.push_str(&t.unescape()?),
                Event::CData(t) if data == 1 => value.push_str(std::str::from_utf8(t.as_ref())?),
                Event::CData(t) if data == 2 => formula.push_str(std::str::from_utf8(t.as_ref())?),
                Event::End(e) => match e.local_name().as_ref() {
                    b"rPh" => phonetic = false,
                    b"f" | b"v" | b"t" => data = 0,
                    b"c" => {
                        let text = if value.is_empty() {
                            formula.as_str()
                        } else if kind == "s" {
                            let i = value
                                .trim()
                                .parse::<usize>()
                                .context("Excel 共享文本编号无效")?;
                            strings.get(i)?
                        } else if kind == "b" {
                            if value == "1" {
                                "TRUE"
                            } else {
                                "FALSE"
                            }
                        } else {
                            value.as_str()
                        };
                        if !text.trim().is_empty() {
                            if !row.is_empty() {
                                for _ in 0..column.saturating_sub(previous).clamp(1, 32) {
                                    row.push('\t');
                                }
                            }
                            previous = column;
                            if value.is_empty() {
                                row.push('=');
                            }
                            if matches!(kind.as_str(), "inlineStr" | "str") && !value.is_empty() {
                                row.push_str(office_parts::xstring(text).trim());
                            } else {
                                row.push_str(text.trim());
                            }
                            if row.len() >= 8192 {
                                out.reduce(&format!("{title} · 第 {row_num} 行"), &mut row)?;
                            }
                        }
                    }
                    b"row" => {
                        if !row.is_empty() {
                            out.add(&format!("{title} · 第 {row_num} 行"), &row)?;
                            row.clear();
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
            ensure!(
                value.len() + formula.len() <= 512 * 1024,
                "Excel 单个单元格过长"
            );
            Ok(())
        })?;
        out.flush()?;
        drawings.resolve(z, &path, out)?;
    }
    Ok(())
}

fn slides(z: &mut Package, out: &mut Collector) -> Result<()> {
    let manifest = z.has_manifest("ppt/_rels/presentation.xml.rels")?;
    let rels = relationships(z, "ppt/_rels/presentation.xml.rels", "ppt")?;
    let mut order = Vec::new();
    z.xml("ppt/presentation.xml", |ev| {
        if let Event::Start(e) = ev {
            if e.local_name().as_ref() == b"sldId" {
                // p14 section references carry only a numeric id and must
                // not be interpreted as additional slides.
                if let Some(id) = office_parts::relationship_id(&e)? {
                    if let Some(target) = rels.get(&id) {
                        ensure!(order.len() < 16000, "演示文稿页数过多");
                        ensure!(office_part(target, "ppt/slides/"), "幻灯片路径无效");
                        order.push(target.to_owned());
                    } else if manifest {
                        bail!("演示文稿幻灯片关系缺少或无效");
                    }
                }
            }
        }
        Ok(())
    })?;
    if order.is_empty() && !manifest {
        order = numbered(z, "ppt/slides/slide")?
            .into_iter()
            .map(|(_, s)| s)
            .collect();
    }
    for (i, slide) in order.iter().enumerate() {
        let name = slide.rsplit('/').next().unwrap_or_default();
        let slide_rels = match relationships(z, &format!("ppt/slides/_rels/{name}.rels"), "ppt/slides") {
            Ok(rels) => rels,
            Err(error) => {
                office_drawings::optional_xml(error)?;
                HashMap::new()
            }
        };
        // A dangling note is optional. Two different note targets are
        // ambiguous and must not be picked by randomized HashMap order.
        let mut notes = slide_rels.values().filter(|n| office_part(n, "ppt/notesSlides/"));
        let note = notes.next().filter(|n| z.has(n) && notes.all(|other| other == *n));
        for (is_note, file) in [(false, Some(slide)), (true, note)] {
            let Some(file) = file else { continue };
            let loc = format!("幻灯片 {}{}", i + 1, if is_note { " · 备注" } else { "" });
            let mut line = String::new();
            let mut in_text = false;
            let mut drawings = office_drawings::Parts::default();
            z.xml(file, |ev| {
                match ev {
                    Event::Start(e) if e.local_name().as_ref() == b"t" => in_text = true,
                    Event::Start(e) => drawings.observe(&e, "ppt", || loc.clone())?,
                    Event::Text(t) if in_text => line.push_str(&t.unescape()?),
                    Event::CData(t) if in_text => line.push_str(std::str::from_utf8(t.as_ref())?),
                    Event::End(e) => match e.local_name().as_ref() {
                        b"t" => in_text = false,
                        b"br" | b"tab" => line.push(' '),
                        b"p" => {
                            out.add(&loc, &line)?;
                            line.clear();
                        }
                        _ => {}
                    },
                    _ => {}
                }
                if line.len() >= 8192 {
                    out.reduce(&loc, &mut line)?;
                }
                Ok(())
            })?;
            if is_note {
                drawings.resolve(z, file, out)?;
            } else {
                drawings.resolve_with(z, "ppt", &slide_rels, out)?;
            }
        }
        out.flush()?;
    }
    Ok(())
}

/// One caller-owned raster, independent of the PDFium handles and library lock.
pub struct PdfFrame {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
    pub total: i32,
}

pub fn pdf_page(path: &Path, page: i32) -> Result<PdfFrame> {
    pdf::render(path, page, 1100.0, 1500.0)
}

/// Higher resolution than the preview, bounded to 5.76 MP per OCR page.
/// Inference runs *after* returning the frame and releasing PDFium's lock.
pub fn pdf_ocr_page(path: &Path, page: i32) -> Result<PdfFrame> {
    PdfDocument::open(path)?.ocr_page(page)
}

pub fn pdf_count(path: &Path) -> Result<i32> {
    pdf::count(path)
}
/// Probe short native text pages without rasterizing them.
pub fn pdf_image_pages(path: &Path, candidates: &[i32]) -> Result<Vec<i32>> {
    pdf::image_pages(path, candidates)
}

#[cfg(test)]
mod expansion_tests {
    use super::*;
    use std::io::Write;

    // Reuse the same dictionary cell through multiple rows. Reduced limits
    // exercise the exact production emit path without creating a large file.
    fn workbook(bytes: u64, parts: usize, records: &mut Vec<usize>) -> Result<()> {
        let mut archive = zip::ZipWriter::new(scratch()?);
        let opts = zip::write::SimpleFileOptions::default();
        archive.start_file("xl/workbook.xml", opts)?;
        archive.write_all(b"<workbook/>")?;
        archive.start_file("xl/sharedStrings.xml", opts)?;
        write!(archive, "<sst><si><t>{}</t></si></sst>", "数".repeat(760))?;
        archive.start_file("xl/worksheets/sheet1.xml", opts)?;
        let row = "<row><c t=\"s\"><v>0</v></c></row>";
        write!(archive, "<worksheet>{row}{row}{row}</worksheet>")?;
        let mut f = archive.finish()?;
        f.rewind()?;
        let mut package = Package::open(f)?;
        let mut collector = Collector {
            emit: &mut |loc, text| {
                records.push(loc.len() + text.len() + 8);
                Ok(())
            },
            first: String::new(),
            last: String::new(),
            buf: String::new(),
            len: 0,
            emitted: false,
            remaining: Some((bytes, parts)),
        };
        spreadsheet(&mut package, &mut collector)
    }

    #[test]
    fn shared_references_charge_each_record_before_emitting() -> Result<()> {
        let mut records = Vec::new();
        workbook(MAX_OUTPUT, MAX_PARTS, &mut records)?;
        assert_eq!(records.len(), 3);
        let size = records.iter().sum::<usize>() as u64;
        workbook(size, 3, &mut Vec::new())?;
        for (bytes, parts) in [(size - 1, 3), (size, 2)] {
            let mut got = Vec::new();
            let err = workbook(bytes, parts, &mut got).unwrap_err();
            assert!(err.to_string().starts_with(EXPANSION_LIMIT));
            assert_eq!(got, records[..2]);
        }
        Ok(())
    }
}

#[cfg(test)]
mod office_tests;
