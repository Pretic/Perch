//! MS-XLS BIFF8 and Excel 5/95 BIFF5. Resolve only referenced strings, keeping the same bounded
//! SST page cache as XLSX. Nothing is allocated from the declared SST count.
use super::*;

#[path = "wps_et_boxes.rs"]
mod boxes;
#[path = "wps_et_dates.rs"]
mod dates;

struct Records {
    f: Stream,
    b: Vec<u8>,
    pos: usize,
    ansi: Option<&'static encoding_rs::Encoding>,
}
impl Records {
    fn next(&mut self) -> Result<u16> {
        sample_checkpoint()?;
        let mut head = [0; 4];
        self.f.read_exact(&mut head).context("Excel 记录头不完整")?;
        let n = u16le(&head, 2)? as usize;
        self.b.resize(n, 0);
        self.f.read_exact(&mut self.b)?;
        self.pos = 0;
        u16le(&head, 0)
    }
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        let slice = self
            .b
            .get(self.pos..self.pos + n)
            .context("Excel 记录长度无效")?;
        self.pos += n;
        Ok(slice)
    }
    // Optional BIFF5 byte strings and BIFF8 XLUnicodeString, wholly within
    // one record. A bad format or print title cannot eat the following cell.
    fn literal(&self, offset: usize) -> Option<String> {
        let b = self.b.get(offset..)?;
        if let Some(ansi) = self.ansi {
            let len = usize::from(*b.first()?);
            return Some(
                ansi.decode_without_bom_handling_and_without_replacement(b.get(1..1 + len)?)?
                    .into_owned(),
            );
        }
        let len = u16le(b, 0).ok()? as usize;
        if len > 255 {
            return None;
        }
        match *b.get(2)? {
            0 => Some(b.get(3..3 + len)?.iter().copied().map(char::from).collect()),
            1 => unicode(b.get(3..3 + len * 2)?).ok(),
            _ => None,
        }
    }

    fn continuation(&mut self) -> Result<()> {
        ensure!(
            self.next()? == 0x003c && !self.b.is_empty(),
            "Excel 跨记录文本不完整"
        );
        Ok(())
    }
    fn skip(&mut self, mut count: usize) -> Result<()> {
        while count != 0 {
            if self.pos == self.b.len() {
                self.continuation()?
            }
            let n = count.min(self.b.len() - self.pos);
            self.pos += n;
            count -= n;
        }
        Ok(())
    }
    // MS-XLS §2.5.293. Continue records carry a new compression flag only
    // while in the character array. The following formatting runs do not.
    fn text(&mut self, short: bool) -> Result<String> {
        if self.pos == self.b.len() {
            self.continuation()?
        }
        let mut n = if short {
            self.take(1)?[0] as usize
        } else {
            u16le(self.take(2)?, 0)? as usize
        };
        // BIFF5 Book streams use a byte length and the workbook CODEPAGE,
        // with no BIFF8 Unicode flags. Only decode declared string bytes.
        if let Some(encoding) = self.ansi {
            let mut joined = Vec::new();
            let data = if n <= self.b.len() - self.pos {
                self.take(n)?
            } else {
                // Join before decoding, since a DBCS lead byte and its trail
                // byte may be on opposite sides of a record boundary.
                while n != 0 {
                    if self.pos == self.b.len() {
                        self.continuation()?;
                    }
                    let len = n.min(self.b.len() - self.pos);
                    joined.extend_from_slice(self.take(len)?);
                    n -= len;
                }
                joined.as_slice()
            };
            return Ok(encoding
                .decode_without_bom_handling_and_without_replacement(data)
                .context("无法识别 Excel 旧版文本编码")?
                .into_owned());
        }
        let flags = self.take(1)?[0];
        let rich = if flags & 8 != 0 {
            u16le(self.take(2)?, 0)? as usize * 4
        } else {
            0
        };
        let ext = if flags & 4 != 0 {
            u32le(self.take(4)?, 0)? as usize
        } else {
            0
        };
        let mut wide = flags & 1 != 0;
        let mut value = String::new();
        let mut units = Vec::new();
        while n != 0 {
            if self.pos == self.b.len() {
                self.continuation()?;
                wide = self.take(1)?[0] & 1 != 0;
            }
            let unit = if wide { 2 } else { 1 };
            let chars = n.min((self.b.len() - self.pos) / unit);
            ensure!(chars != 0, "Excel 字符串被截断");
            let part = self.take(chars * unit)?;
            if chars < n || !units.is_empty() {
                // Keep surrogate pairs together across Continue, even through
                // a change of BIFF compression. No extra copy on unsplit SSTs.
                if wide {
                    units.extend(
                        part.chunks_exact(2)
                            .map(|p| u16::from_le_bytes([p[0], p[1]])),
                    );
                } else {
                    units.extend(part.iter().copied().map(u16::from));
                }
            } else if wide {
                value = unicode(part)?;
            } else {
                value.extend(part.iter().map(|c| char::from(*c)))
            }
            n -= chars;
        }
        if !units.is_empty() {
            value = String::from_utf16_lossy(&units);
        }
        self.skip(rich + ext)?;
        Ok(value)
    }
}

fn rk(raw: u32) -> f64 {
    let n = if raw & 2 != 0 {
        ((raw as i32) >> 2) as f64
    } else {
        f64::from_bits(((raw & !3) as u64) << 32)
    };
    if raw & 1 != 0 {
        n / 100.
    } else {
        n
    }
}
fn number(b: &[u8]) -> Result<f64> {
    let n: [u8; 8] = b.get(6..14).context("Excel 数值不完整")?.try_into()?;
    Ok(f64::from_le_bytes(n))
}

#[derive(Default)]
struct Rows {
    title: String,
    row: u32,
    col: usize,
    buf: String,
    produced: u64,
}
impl Rows {
    fn flush(&mut self, out: &mut Collector) -> Result<()> {
        if !self.buf.is_empty() {
            out.add(&format!("{} · 第 {} 行", self.title, self.row), &self.buf)?;
            self.buf.clear();
        }
        self.col = 0;
        Ok(())
    }
    fn cell(&mut self, row: u16, col: u16, value: &str, out: &mut Collector) -> Result<()> {
        let v = value.trim();
        if v.is_empty() {
            return Ok(());
        }
        let n = row as u32 + 1;
        if self.row != n {
            self.flush(out)?;
            self.row = n;
        }
        let ix = col as usize;
        if !self.buf.is_empty() {
            for _ in 0..ix.saturating_sub(self.col).clamp(1, 32) {
                self.buf.push('\t')
            }
        }
        self.col = ix;
        self.produced += v.len() as u64;
        ensure!(self.produced <= 8192 * MIB, "Excel 展开文字总量超过 8 GiB");
        self.buf.push_str(v);
        if self.buf.len() >= 8192 {
            out.reduce(
                &format!("{} · 第 {} 行", self.title, self.row),
                &mut self.buf,
            )?;
        }
        Ok(())
    }
}

pub(super) fn workbook(f: Stream, out: &mut Collector) -> Result<()> {
    let mut r = Records {
        f,
        b: Vec::new(),
        pos: 0,
        ansi: None,
    };
    ensure!(r.next()? == 0x0809 && u16le(&r.b, 2)? == 5, UNKNOWN);
    match u16le(&r.b, 0)? {
        0x600 => {}
        0x500 => r.ansi = Some(encoding_rs::WINDOWS_1252),
        _ => bail!(UNKNOWN),
    }
    let mut sheets = Vec::new();
    let mut strings = SharedStrings::default();
    let mut formats = dates::Formats::default();
    loop {
        match r.next()? {
            0x000a => break,
            0x002f => bail!(LOCKED),
            0x0042 if r.ansi.is_some() => {
                let cp = u16le(&r.b, 0)?;
                let cp = if cp == 32769 { 1252 } else { cp };
                r.ansi = Some(codepage(cp.into()).context("暂不支持此 Excel 旧版文本编码")?);
            }
            typ @ (0x22 | 0xe0 | 0x41e) => formats.observe(typ, &r),
            0x0085 => {
                let offset = u32le(&r.b, 0)?;
                let flags = u16le(&r.b, 4)?;
                if flags >> 8 == 0 {
                    ensure!(sheets.len() < 16384, "Excel 工作表过多");
                    r.pos = 6;
                    let name = r.text(true)?;
                    ensure!(name.len() <= 256, "Excel 工作表名称过长");
                    sheets.push((offset, name));
                }
            }
            0x00fc => {
                let count = u32le(&r.b, 4)?;
                ensure!(
                    count <= u32le(&r.b, 0)? && u64::from(count) <= r.f.len() / 3,
                    "Excel 共享文本计数无效"
                );
                r.pos = 8;
                for i in 0..count {
                    if i.is_multiple_of(1024) {
                        sample_checkpoint()?;
                    }
                    strings.push(&r.text(false)?)?
                }
            }
            _ => {}
        }
    }
    strings.finish()?;
    let formats = formats.resolve();
    // Keep file order for sequential I/O. Validate all sheet boundaries
    // before reading so duplicate offsets cannot multiply parse time.
    sheets.sort_by_key(|x| x.0);
    let mut row = Rows::default();
    for (start, title) in sheets {
        ensure!(
            start as u64 >= r.f.stream_position()?,
            "Excel 工作表位置重叠"
        );
        r.f.seek(SeekFrom::Start(start as u64))?;
        ensure!(
            r.next()? == 0x0809 && u16le(&r.b, 2)? == 0x0010,
            "Excel 缺少工作表记录"
        );
        row.title = title;
        let mut pending = None;
        let mut nested = 0usize;
        let mut boxes = boxes::Boxes::default();
        let mut margins = [None, None];
        let mut in_setup = true;
        loop {
            let typ = r.next()?;
            if nested == 0 && r.ansi.is_none() {
                if let Some(text) = boxes.observe(typ, &r.b) {
                    row.flush(out)?;
                    out.flush()?;
                    out.add(&format!("{} · 文本框", row.title), &text)?;
                    out.flush()?;
                }
            }
            match typ {
                0x002f => bail!(LOCKED),
                0x0809 => {
                    nested += 1;
                    continue;
                }
                0x000a if nested > 0 => {
                    nested -= 1;
                    continue;
                }
                0x000a => break,
                _ if nested > 0 => continue,
                // A separate custom view can contain another print setup.
                // Only retain the current worksheet's Header and Footer.
                0x200 | 0x1aa => {
                    in_setup = false;
                    continue;
                }
                0x14 | 0x15 if in_setup => {
                    margins[usize::from(typ - 0x14)] =
                        r.literal(0).and_then(|v| boxes::print_text(&v));
                    continue;
                }
                0x0207 => {
                    if let Some((i, j)) = pending.take() {
                        row.cell(i, j, &r.text(false)?, out)?
                    }
                    continue;
                }
                0xfd | 0x204 | 0xd6 | 0x203 | 0x27e | 0xbd | 0x205 | 6 => {}
                _ => continue,
            }
            let (i, j) = (u16le(&r.b, 0)?, u16le(&r.b, 2)?);
            ensure!(j <= 255, "Excel 工作表列号无效");
            pending = None;
            match typ {
                0xfd => row.cell(i, j, strings.get(u32le(&r.b, 6)? as usize)?, out)?,
                0x204 | 0xd6 => {
                    r.pos = 6;
                    row.cell(i, j, &r.text(false)?, out)?;
                }
                0x203 => row.cell(i, j, &formats.render(u16le(&r.b, 4)?, number(&r.b)?), out)?,
                0x27e => row.cell(
                    i,
                    j,
                    &formats.render(u16le(&r.b, 4)?, rk(u32le(&r.b, 6)?)),
                    out,
                )?,
                0xbd => {
                    let last = u16le(&r.b, r.b.len() - 2)?;
                    ensure!(
                        last >= j && last <= 255 && r.b.len() == 6 + (last - j + 1) as usize * 6,
                        "Excel 数组记录长度无效"
                    );
                    for col in j..=last {
                        let at = 4 + (col - j) as usize * 6;
                        row.cell(
                            i,
                            col,
                            &formats.render(u16le(&r.b, at)?, rk(u32le(&r.b, at + 2)?)),
                            out,
                        )?;
                    }
                }
                0x205 => {
                    let b = u16le(&r.b, 6)?;
                    if b < 2 {
                        row.cell(i, j, if b == 0 { "FALSE" } else { "TRUE" }, out)?;
                    }
                }
                6 => {
                    if u16le(&r.b, 12)? != 0xffff {
                        row.cell(i, j, &formats.render(u16le(&r.b, 4)?, number(&r.b)?), out)?;
                    } else if r.b[6] == 0 {
                        pending = Some((i, j))
                    } else if r.b[6] == 1 {
                        row.cell(i, j, if r.b[8] == 0 { "FALSE" } else { "TRUE" }, out)?;
                    }
                }
                _ => {}
            }
        }
        row.flush(out)?;
        out.flush()?;
        for (kind, text) in ["页眉", "页脚"].into_iter().zip(margins) {
            if let Some(value) = text {
                out.add(&format!("{} · {kind}", row.title), &value)?;
                out.flush()?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "wps_et_tests.rs"]
mod tests;
