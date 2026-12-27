//! Word 97+ [MS-DOC] §§2.3, 2.4.1, 2.5, 2.8. All text, including auxiliary
//! stories, comes from the current CLX. Do not scan unreferenced bytes.
use super::*;
use std::collections::HashSet;

#[path = "wps_doc6.rs"]
mod doc6;
#[cfg(test)]
#[path = "wps_doc_tests.rs"]
mod tests;

pub(super) fn doc(ole: &mut Container, out: &mut Collector) -> Result<()> {
    let mut text = ole.open_stream("WordDocument")?;
    let mut fib = [0; 626]; // through fcPlcfHdrtxbxTxt
    let size = text.len().min(fib.len() as u64) as usize;
    ensure!(size >= 426, "Word 文件头不完整");
    at(&mut text, 0, &mut fib[..size])?;
    let flags = u16le(&fib, 10)?;
    ensure!(flags & 0x8100 == 0, LOCKED);
    if matches!(u16le(&fib, 0)?, 0xa5dc | 0xa697) && matches!(u16le(&fib, 2)?, 101 | 104) {
        return doc6::read(&mut text, &fib, flags, out);
    }
    ensure!(
        u16le(&fib, 0)? == 0xa5ec && u16le(&fib, 2)? >= 0xc1,
        UNKNOWN
    );
    let chars = u32le(&fib, 76)?;
    let name = if flags & 512 != 0 { "1Table" } else { "0Table" };
    let mut table = ole.open_stream(name).context("Word 缺少文字位置表")?;
    let clx = table_bytes(&fib, &mut table, 33, 32 * 1024 * 1024).context("Word 文字位置表异常")?;
    let mac = u32le(&fib, 64)? as u64;
    let limit = if mac == 0 {
        text.len()
    } else {
        mac.min(text.len())
    };
    let mut reader = ReaderDoc::new(&clx, &mut text, limit, chars)?;
    reader.read_story(0, chars, "正文", out)?;

    // If the auxiliary character counts disagree with the CP table, do not
    // infer any optional content from bytes beyond the main story.
    let mut lengths = [0u32; 6];
    for (n, pos) in lengths.iter_mut().zip([80, 84, 92, 96, 100, 104]) {
        *n = u32le(&fib, pos)?;
    }
    let [foot, header, comment, endnote, boxes, hboxes] = lengths;
    let total = chars as u64 + lengths.into_iter().map(u64::from).sum::<u64>();
    if total == chars as u64 || total + 1 != reader.last as u64 || total + 1 > limit {
        return Ok(());
    }
    let mut start = chars;
    // PLC table numbers are zero-based FibRgFcLcb97 entries. The comment
    // story only contributes its length. It is never made searchable.
    let mut valid_headers = false;
    for (length, idx, owner) in [
        (foot, 3, chars),
        (header, 11, chars),
        (comment, 0, 0),
        (endnote, 47, chars),
        (boxes, 56, chars),
        (hboxes, 58, header),
    ] {
        if length != 0 && idx != 0 && (idx != 58 || valid_headers) {
            sample_checkpoint()?;
            // A missing/corrupt optional PLC cannot make the main story
            // unreadable. Output callback errors always propagate.
            if let Ok(ranges) = sections(&fib, &mut table, idx, length, owner) {
                if idx == 11 {
                    valid_headers = !ranges.is_empty();
                }
                for (i, (a, b, name)) in ranges.into_iter().enumerate() {
                    reader.read_story(start + a, start + b, &format!("{name} {}", i + 1), out)?;
                }
            }
        }
        start += length;
    }
    Ok(())
}

fn table_bytes(fib: &[u8], table: &mut Stream, index: usize, max: usize) -> Result<Vec<u8>> {
    let pos = u32le(fib, 154 + 8 * index)? as u64;
    let size = u32le(fib, 158 + 8 * index)? as usize;
    ensure!(
        size > 0 && size <= max && pos + size as u64 <= table.len(),
        "Word 引用表异常"
    );
    let mut data = vec![0; size];
    at(table, pos, &mut data)?;
    Ok(data)
}

fn records(data: &[u8], width: usize) -> Result<usize> {
    ensure!(
        data.len() >= 4 && (data.len() - 4) % (4 + width) == 0,
        "Word 位置表异常"
    );
    let n = (data.len() - 4) / (4 + width);
    ensure!(n <= 262144, "Word 子文档过多");
    Ok(n)
}

// Headers consist of six separator stories, then six stories per section.
// Footnotes/endnotes also require parallel references in the main document.
// Textboxes need a live shape ID in the correct anchor PLC.
fn sections(
    fib: &[u8],
    table: &mut Stream,
    idx: usize,
    len: u32,
    owner: u32,
) -> Result<Vec<(u32, u32, &'static str)>> {
    let fetch = |table: &mut Stream, i| table_bytes(fib, table, i, 8 * 1024 * 1024);
    let plc = fetch(table, idx)?;
    let width = if idx >= 56 { 22 } else { 0 };
    let n = records(&plc, width)?;
    ensure!(n >= 2 && u32le(&plc, 0)? == 0, "Word 子文档起点异常");
    let mut anchors = HashSet::new();
    if idx == 11 {
        let sed = fetch(table, 6)?;
        ensure!(n == 7 + 6 * records(&sed, 12)?, "Word 节数不匹配");
    } else {
        let (ref_idx, ref_width) = match idx {
            3 => (2, 2),
            47 => (46, 2),
            56 => (40, 26),
            58 => (41, 26),
            _ => bail!(UNKNOWN),
        };
        let refs = fetch(table, ref_idx)?;
        let count = records(&refs, ref_width)?;
        ensure!(width != 0 || count == n - 1, "Word 注释数不匹配");
        for i in 0..count {
            let pos = u32le(&refs, 4 * i)?;
            ensure!(
                pos < owner && (i == 0 || u32le(&refs, 4 * i - 4)? < pos),
                "Word 锚点异常"
            );
            if width != 0 {
                let id = u32le(&refs, 4 * (count + 1) + 26 * i)?;
                if id != 0 {
                    anchors.insert(id);
                }
            }
        }
    }
    let mut result = Vec::new();
    let mut a = 0;
    // Last range is a guard/spare even when fReusable happens to be zero.
    for i in 0..n - 1 {
        let b = u32le(&plc, 4 * (i + 1))?;
        ensure!(a <= b && b < len, "Word 子文档范围异常");
        let name = match idx {
            3 => Some("脚注"),
            47 => Some("尾注"),
            11 if i < 6 => None,
            11 if matches!(i % 6, 0 | 1 | 4) => Some("页眉"),
            11 => Some("页脚"),
            _ => {
                let entry = 4 * (n + 1) + 22 * i;
                (b - a > 1
                    && u16le(&plc, entry + 8)? == 0
                    && anchors.remove(&u32le(&plc, entry + 14)?))
                .then_some(if idx == 56 {
                    "文本框"
                } else {
                    "页眉页脚文本框"
                })
            }
        };
        if let Some(label) = name {
            if a < b {
                result.push((a, b, label))
            }
        }
        a = b;
    }
    ensure!(width != 0 || a == len - 1, "Word 子文档终点异常");
    Ok(result)
}

struct ReaderDoc<'a> {
    text: &'a mut Stream,
    data: &'a [u8],
    count: usize,
    limit: u64,
    last: u32,
    block: Box<[u8]>,
}
impl<'a> ReaderDoc<'a> {
    fn new(clx: &'a [u8], text: &'a mut Stream, limit: u64, chars: u32) -> Result<Self> {
        ensure!(chars as u64 <= limit, "Word 正文长度异常");
        let mut p = 0;
        while clx.get(p) == Some(&1) {
            sample_checkpoint()?;
            p += 3 + u16le(clx, p + 1)? as usize;
        }
        ensure!(clx.get(p) == Some(&2), UNKNOWN);
        let size = u32le(clx, p + 1)? as usize;
        let data = clx
            .get(p + 5..p + 5 + size)
            .context("Word 文字位置表不完整")?;
        ensure!(size >= 4 && (size - 4) % 12 == 0, "Word 片段表异常");
        let count = (size - 4) / 12;
        ensure!(u32le(data, 0)? == 0, "Word 正文位置异常");
        let mut last = 0;
        for i in 1..=count {
            if i % 4096 == 0 {
                sample_checkpoint()?
            }
            let cp = u32le(data, 4 * i)?;
            ensure!(cp >= last, "Word 正文顺序异常");
            last = cp;
        }
        ensure!(last >= chars, "Word 正文不完整");
        Ok(Self {
            text,
            data,
            count,
            limit,
            last,
            block: vec![0; 32768].into_boxed_slice(),
        })
    }
    fn read_story(
        &mut self,
        mut cp: u32,
        end: u32,
        label: &str,
        out: &mut Collector,
    ) -> Result<()> {
        let (mut lo, mut hi) = (0, self.count);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if u32le(self.data, (mid + 1) * 4)? <= cp {
                lo = mid + 1
            } else {
                hi = mid
            }
        }
        let mut paragraph = Paragraph::new(label);
        let mut high = None;
        for i in lo..self.count {
            if cp == end {
                break;
            }
            sample_checkpoint()?;
            let first = u32le(self.data, i * 4)?;
            let next = u32le(self.data, (i + 1) * 4)?.min(end);
            if next == cp {
                continue;
            }
            let fc = u32le(self.data, (self.count + 1) * 4 + 8 * i + 2)? as u64;
            let packed = fc & 0x40000000 != 0;
            let start = if packed { (fc & 0x3fffffff) / 2 } else { fc };
            let unit = if packed { 1 } else { 2 };
            let mut pos = start + u64::from(cp - first) * unit;
            let mut left = (next - cp) as usize * unit as usize;
            ensure!(
                start >= 426 && pos + left as u64 <= self.limit,
                "Word 正文偏移异常"
            );
            while left != 0 {
                sample_checkpoint()?;
                let len = left.min(self.block.len());
                let buf = &mut self.block[..len];
                at(self.text, pos, buf)?;
                let mut body = &buf[..];
                // A surrogate pair can straddle both I/O and PCD boundaries.
                if let Some(lead) = high.take() {
                    let mut ch = char::REPLACEMENT_CHARACTER;
                    if !packed && matches!(u16le(body, 0)?, 0xdc00..=0xdfff) {
                        ch = char::decode_utf16([lead, u16le(body, 0)?])
                            .next()
                            .unwrap()
                            .unwrap_or(ch);
                        body = &body[2..];
                    }
                    paragraph.push(ch, out)?;
                }
                if !packed && body.len() >= 2 {
                    let tail = u16le(body, body.len() - 2)?;
                    if matches!(tail, 0xd800..=0xdbff) {
                        high = Some(tail);
                        body = &body[..body.len() - 2];
                    }
                }
                let enc = if packed {
                    encoding_rs::WINDOWS_1252
                } else {
                    encoding_rs::UTF_16LE
                };
                let decoded = enc.decode_without_bom_handling(body).0;
                for c in decoded.chars() {
                    paragraph.push(c, out)?;
                }
                pos += len as u64;
                left -= len;
            }
            cp = next;
        }
        if high.is_some() {
            paragraph.push(char::REPLACEMENT_CHARACTER, out)?;
        }
        paragraph.flush(out)?;
        out.flush()
    }
}

struct Paragraph<'a> {
    label: &'a str,
    number: u32,
    line: String,
    fields: Vec<bool>,
    hidden: usize,
}
impl<'a> Paragraph<'a> {
    fn new(label: &'a str) -> Self {
        Self {
            label,
            number: 1,
            line: String::new(),
            fields: Vec::new(),
            hidden: 0,
        }
    }
    fn location(&self) -> String {
        format!("{} · 段落 {}", self.label, self.number)
    }
    fn flush(&mut self, out: &mut Collector) -> Result<()> {
        if !self.line.is_empty() {
            out.add(&self.location(), &self.line)?;
            self.line.clear();
        }
        self.number += 1;
        Ok(())
    }
    fn push(&mut self, c: char, out: &mut Collector) -> Result<()> {
        match c {
            '\x13' => {
                ensure!(self.fields.len() < 128, "Word 域嵌套异常");
                self.fields.push(true);
                self.hidden += 1;
            }
            '\x14' => {
                if let Some(f @ true) = self.fields.last_mut() {
                    *f = false;
                    self.hidden -= 1;
                }
            }
            '\x15' => {
                if self.fields.pop() == Some(true) {
                    self.hidden -= 1;
                }
            }
            _ if self.hidden > 0 => {}
            '\r' | '\n' | '\x0b' | '\x0c' | '\x0e' => self.flush(out)?,
            '\x1e' => self.line.push('-'),
            '\x07' | '\t' => self.line.push('\t'),
            _ if !c.is_control() => self.line.push(c),
            _ => {}
        }
        if self.line.len() >= 8192 {
            out.reduce(&self.location(), &mut self.line)?;
        }
        Ok(())
    }
}
