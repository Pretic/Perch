//! MS-PPT §2.1.2 and §2.4.14. Resolve the current user-edit chain,
//! not every record in the file. Older/deleted slides and slide masters
//! are not searchable. Embedded drawings use OfficeArtClientTextbox.
use super::*;
use std::collections::HashSet;
#[derive(Clone, Copy)]
struct Rec {
    typ: u16,
    flags: u16,
    from: u64,
    end: u64,
}
impl Rec {
    fn read(f: &mut Stream, offset: u64, limit: u64) -> Result<Self> {
        sample_checkpoint()?;
        let mut header = [0; 8];
        at(f, offset, &mut header)?;
        let from = offset + 8;
        let end = from + u32le(&header, 4)? as u64;
        ensure!(end <= limit && end <= f.len(), "PowerPoint 子记录越界");
        Ok(Self {
            typ: u16le(&header, 2)?,
            flags: u16le(&header, 0)?,
            from,
            end,
        })
    }
    fn body(&self, f: &mut Stream, max: u64) -> Result<Vec<u8>> {
        let len = self.end - self.from;
        ensure!(len <= max, "PowerPoint 文字或目录记录异常");
        let mut data = vec![0; len as usize];
        at(f, self.from, &mut data)?;
        Ok(data)
    }
    fn each(
        &self,
        f: &mut Stream,
        mut cb: impl FnMut(&mut Stream, Self) -> Result<()>,
    ) -> Result<()> {
        let mut p = self.from;
        while p < self.end {
            let child = Self::read(f, p, self.end)?;
            cb(f, child)?;
            p = child.end;
        }
        Ok(())
    }
}
fn map_slides(f: &mut Stream, mut edit: u64) -> Result<(Rec, HashMap<u32, u64>)> {
    let mut entries = HashMap::new();
    let mut doc_id = None;
    let mut bound = f.len();
    let mut count = 0;
    while edit != 0 {
        count += 1;
        ensure!(count <= 16384, "PowerPoint 版本链异常");
        let user = Rec::read(f, edit, bound)?;
        ensure!(
            user.typ == 4085 && user.end - user.from >= 28,
            "PowerPoint 缺少编辑历史"
        );
        let a = user.body(f, 32)?;
        ensure!(a.len() == 28 || u32le(&a, 28)? == 0, LOCKED);
        let prev = u32le(&a, 8)? as u64;
        let dir = u32le(&a, 12)? as u64;
        ensure!(prev < dir && dir < edit, "PowerPoint 版本顺序异常");
        doc_id.get_or_insert(u32le(&a, 16)?);
        let rb = Rec::read(f, dir, edit)?;
        ensure!(matches!(rb.typ, 6001 | 6002), "PowerPoint 持久对象表无效");
        let d = rb.body(f, 8 * MIB)?;
        let mut p = 0;
        while p < d.len() {
            let first = u32le(&d, p)?;
            let n = first >> 20;
            let start = first & 0xfffff;
            ensure!(
                n > 0 && start > 0 && start + n <= 0x100000,
                "PowerPoint 对象数量异常"
            );
            p += 4;
            for id in start..start + n {
                if id.is_multiple_of(1024) {
                    sample_checkpoint()?;
                }
                let offset = u32le(&d, p)? as u64;
                ensure!(offset < dir, "PowerPoint 对象位置无效");
                entries.entry(id).or_insert(offset);
                p += 4;
            }
        }
        if rb.typ == 6001 {
            break;
        }
        bound = dir;
        edit = prev;
    }
    let off = entries
        .get(&doc_id.context(UNKNOWN)?)
        .context("PowerPoint 主文档不完整")?;
    let doc = Rec::read(f, *off, f.len())?;
    ensure!(doc.typ == 1000, "PowerPoint 缺少主文档");
    Ok((doc, entries))
}
fn run(f: &mut Stream, rec: Rec, loc: &str, out: &mut Collector) -> Result<()> {
    let b = rec.body(f, 4 * MIB)?;
    let text = if rec.typ == 0xf00b {
        // Reject unterminated geometry text. Do not read any bytes after its terminator.
        let Some(n) = b.chunks_exact(2).position(|unit| unit == [0, 0]) else {
            return Ok(());
        };
        unicode(&b[..n * 2])?
    } else if rec.typ == 4000 || rec.typ == 4026 {
        unicode(&b)?
    } else {
        b.into_iter().map(char::from).collect()
    };
    for line in text.split(['\r', '\n', '\x0b', '\0']) {
        out.add(loc, line)?;
    }
    Ok(())
}
// MS-ODRAW §§2.2.7, 2.3.22. An OfficeArtFOPT holds six-byte descriptors,
// then complex values in descriptor order. Read only the descriptors and
// the actual, enabled Unicode WordArt string, never images or shape names.
fn word_art(f: &mut Stream, opt: Rec) -> Result<Option<Rec>> {
    let bytes = usize::from(opt.flags >> 4) * 6; // At most 4095 properties.
    let mut payload = opt.from + bytes as u64;
    if opt.flags & 15 != 3 || bytes < 12 || payload > opt.end {
        return Ok(None);
    }
    let mut table = vec![0; bytes];
    at(f, opt.from, &mut table)?;
    let mut text = None;
    let mut enabled = false;
    for desc in table.chunks_exact(6) {
        let op = u16le(desc, 0)?;
        let value = u32le(desc, 2)?;
        if op == 0x00ff {
            enabled = value & 0x4000_4000 == 0x4000_4000; // fUsefGtext and fGtext.
        }
        if op & 0x8000 != 0 {
            let end = payload + u64::from(value);
            if end > opt.end {
                return Ok(None);
            }
            if op & 0x3fff == 0xc0 {
                if text.is_some() || value < 4 || value % 2 != 0 || value as u64 > 4 * MIB {
                    return Ok(None);
                }
                text = Some(Rec {
                    typ: 0xf00b,
                    flags: 0,
                    from: payload,
                    end,
                });
            }
            payload = end;
        }
    }
    Ok(text.filter(|_| enabled))
}

fn shapes(
    f: &mut Stream,
    node: Rec,
    notes: bool,
    depth: usize,
    emit: &mut dyn FnMut(&mut Stream, Rec) -> Result<()>,
) -> Result<()> {
    ensure!(depth < 64, "PowerPoint 绘图嵌套过深");
    let mut active = false;
    let mut include = !notes;
    let mut pos = node.from;
    while pos < node.end {
        let r = Rec::read(f, pos, node.end)?;
        pos = r.end;
        match r.typ {
            // MS-ODRAW §2.2.40. Ignore the rest of a deleted shape.
            0xf00a if node.typ == 0xf004 => {
                if r.end - r.from != 8 || u32le(&r.body(f, 8)?, 4)? & 8 != 0 {
                    return Ok(());
                }
                active = true;
            }
            0xf00b if active && !notes => {
                if let Some(rec) = word_art(f, r)? {
                    emit(f, rec)?;
                }
            }
            // MS-PPT §2.9. Only Tx_TYPE_NOTES. Do not import page numbers,
            // footer placeholders or arbitrary shapes from a notes page.
            3999 if notes && node.typ == 0xf00d => {
                include = r.end - r.from == 4 && u32le(&r.body(f, 4)?, 0)? == 2;
            }
            4000 | 4008 if include => emit(f, r)?,
            0xf00d => shapes(f, r, notes, depth + 1, emit)?,
            1036 | 0xf002..=0xf004 if r.flags & 15 == 15 => shapes(f, r, notes, depth + 1, emit)?,
            _ => {}
        }
    }
    Ok(())
}

// MS-PPT §§2.4.14.6–7, 2.5.6. The notes list can appear after the
// slides. A notes id is not a persist id and neither is a slide number.
fn notes_directory(
    f: &mut Stream,
    doc: Rec,
    entries: &HashMap<u32, u64>,
) -> Result<HashMap<u32, Option<u64>>> {
    let mut map = HashMap::new();
    doc.each(f, |f, list| {
        if list.typ == 4080 && list.flags == 0x2f {
            list.each(f, |f, p| {
                if p.typ == 1011 && p.end - p.from == 20 {
                    let data = p.body(f, 20)?;
                    let id = u32le(&data, 12)?;
                    if id != 0 {
                        let offset = entries.get(&u32le(&data, 0)?).copied();
                        // Conflicting references are never resolved by order.
                        map.entry(id).and_modify(|v| *v = None).or_insert(offset);
                        ensure!(map.len() <= entries.len(), "PowerPoint 备注编号异常");
                    }
                }
                Ok(())
            })?;
        }
        Ok(())
    })?;
    Ok(map)
}

// Require both the slide → notes and notes → slide references. Validate
// optional notes before touching the collector so broken notes cannot
// suppress an otherwise readable slide or hide a callback error.
fn linked_notes(
    f: &mut Stream,
    slide: Rec,
    persist: &[u8],
    notes: &HashMap<u32, Option<u64>>,
    seen: &mut HashSet<u64>,
) -> Result<Vec<Rec>> {
    if notes.is_empty() || persist.len() != 20 {
        return Ok(Vec::new());
    }
    let owner = u32le(persist, 12)?;
    let atom = Rec::read(f, slide.from, slide.end)?;
    ensure!(
        owner != 0 && atom.typ == 1007 && atom.end - atom.from == 24,
        UNKNOWN
    );
    let id = u32le(&atom.body(f, 24)?, 16)?;
    let Some(&Some(offset)) = notes.get(&id) else {
        return Ok(Vec::new());
    };
    let note = Rec::read(f, offset, f.len())?;
    ensure!(note.typ == 1008 && note.flags == 15, UNKNOWN);
    let back = Rec::read(f, note.from, note.end)?;
    ensure!(
        back.typ == 1009
            && back.end - back.from == 8
            && u32le(&back.body(f, 8)?, 0)? == owner
            && seen.insert(offset),
        UNKNOWN
    );
    let mut records = Vec::new();
    shapes(f, note, true, 0, &mut |_, rec| {
        let size = rec.end - rec.from;
        ensure!(
            records.len() < 4096 && size <= 4 * MIB && (rec.typ != 4000 || size % 2 == 0),
            UNKNOWN
        );
        records.push(rec);
        Ok(())
    })?;
    Ok(records)
}

// MS-PPT §§2.4.15, 2.5.16. A per-slide block replaces the default,
// including when it turns all fields off. Index a shared footer just
// once, on the first inheriting slide. Never invent the current date.
fn footer(f: &mut Stream, container: Rec) -> Result<Option<Rec>> {
    let flags = if container.typ == 1000 { 0x3f } else { 0xf };
    let mut block = None;
    container.each(f, |_, r| {
        if r.typ == 4057 && r.flags == flags {
            block = Some(r);
        }
        Ok(())
    })?;
    Ok(block)
}

fn footer_text(f: &mut Stream, block: Rec) -> Result<[Option<Rec>; 2]> {
    let atom = Rec::read(f, block.from, block.end)?;
    ensure!(atom.typ == 4058 && atom.end - atom.from == 4, UNKNOWN);
    let flags = u16le(&atom.body(f, 4)?, 2)?;
    let mut fields = [None; 2];
    block.each(f, |_, r| {
        let len = r.end - r.from;
        if r.typ == 4026 && len <= 65536 && len % 2 == 0 {
            match r.flags {
                0 if flags & 7 == 5 => fields[0] = Some(r),
                0x20 if flags & 0x20 != 0 => fields[1] = Some(r),
                _ => {}
            }
        }
        Ok(())
    })?;
    Ok(fields)
}

fn finish_slide(
    f: &mut Stream,
    loc: &str,
    note_text: &mut Vec<Rec>,
    footer: Option<Rec>,
    out: &mut Collector,
) -> Result<()> {
    out.flush()?;
    if let Some(block) = footer {
        let fields = footer_text(f, block).unwrap_or_default();
        sample_checkpoint()?;
        for rec in fields.into_iter().flatten() {
            run(f, rec, &format!("{loc} · 页脚"), out)?;
        }
        out.flush()?;
    }
    if !note_text.is_empty() {
        for rec in note_text.drain(..) {
            run(f, rec, &format!("{loc} · 备注"), out)?;
        }
        out.flush()?;
    }
    Ok(())
}

pub(super) fn presentation(ole: &mut Container, out: &mut Collector) -> Result<()> {
    let mut usr = ole
        .open_stream("Current User")
        .context("PowerPoint 缺少当前版本标识")?;
    let mut h = [0; 20];
    at(&mut usr, 0, &mut h)?;
    ensure!(u16le(&h, 2)? == 4086, UNKNOWN);
    ensure!(u32le(&h, 12)? == 0xe391c05f, LOCKED);
    let mut f = ole.open_stream("PowerPoint Document")?;
    let (doc, entries) = map_slides(&mut f, u32le(&h, 16)? as u64)?;
    let notes = notes_directory(&mut f, doc, &entries).unwrap_or_default();
    sample_checkpoint()?;
    let mut default_footer = footer(&mut f, doc)?;
    let mut visited = HashSet::new();
    let mut seen_notes = HashSet::new();
    let mut index = 0;
    let mut loc = String::new();
    doc.each(&mut f, |f, list| {
        if list.typ != 4080 || list.flags >> 4 != 0 {
            return Ok(());
        }
        let mut pending = Vec::new();
        let mut selected_footer = None;
        list.each(f, |f, r| {
            match r.typ {
                1011 => {
                    finish_slide(f, &loc, &mut pending, selected_footer.take(), out)?;
                    index += 1;
                    loc = format!("幻灯片 {index}");
                    let persist = r.body(f, 64)?;
                    let id = u32le(&persist, 0)?;
                    let offset = *entries.get(&id).context("PowerPoint 幻灯片未找到")?;
                    ensure!(visited.insert(offset), "PowerPoint 幻灯片重复引用");
                    let slide = Rec::read(f, offset, f.len())?;
                    ensure!(slide.typ == 1006, "PowerPoint 幻灯片记录无效");
                    shapes(f, slide, false, 0, &mut |f, rec| run(f, rec, &loc, out))?;
                    selected_footer = footer(f, slide)?.or_else(|| default_footer.take());
                    pending = linked_notes(f, slide, &persist, &notes, &mut seen_notes)
                        .unwrap_or_default();
                    sample_checkpoint()?;
                }
                4000 | 4008 if index > 0 => run(f, r, &loc, out)?,
                _ => {}
            }
            Ok(())
        })?;
        finish_slide(f, &loc, &mut pending, selected_footer.take(), out)
    })?;
    out.flush()
}

#[cfg(test)]
#[path = "wps_dps_tests.rs"]
mod tests;
