//! Old Office, mixed-format exports and WPS share one signature dispatcher.
//! Route OOXML to the existing readers. For legacy MS-CFB, only inspect
//! named root streams and their active text structures. Never run WPS,
//! evaluate macros/formulas or mine arbitrary strings from unused sectors.
use super::*;
type Container = cfb::CompoundFile<File>;
type Stream = cfb::Stream<File>;

#[path = "wps_dps.rs"]
mod dps;
#[path = "wps_et.rs"]
mod et;

#[path = "rtf.rs"]
mod rtf;

#[path = "office_mhtml.rs"]
mod mhtml;

const UNKNOWN: &str = "未识别此文档内部格式。请用 Office 或 WPS 另存为 DOCX、XLSX 或 PPTX 后重试";
const LOCKED: &str = "Office 文件已加密，请使用解密后的副本";
const OLE: &[u8; 8] = b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1";

pub(super) fn read(path: &Path, ext: &str, out: &mut Collector) -> Result<()> {
    // Detect content on the same handle used for parsing. A renamed package
    // must never accidentally reach a binary/markup fallback after a failure.
    let mut f = File::open(path)?;
    let mut buf = [0; 4096];
    let size = f.read(&mut buf)?;
    f.rewind()?;
    let b = &buf[..size];
    // A template suffix can occur on unrelated files. Require the matching
    // structured family and never downgrade it to loose/plain-text export.
    let template = match ext {
        "wpt" => Some("word"),
        "ett" => Some("excel"),
        "dpt" => Some("ppt"),
        _ => None,
    };
    let accepts = |family| template.is_none_or(|t| t == family);
    if b.starts_with(b"PK\x03\x04") || b.starts_with(b"PK\x05\x06") {
        let mut z = Package::open(f)?;
        // A package with two main parts cannot safely be assigned to the
        // first reader that happens to recognize one. Reject ambiguous roots
        // before any callback. Auxiliary components still prefer exact names.
        let roots = ["word/document.xml", "xl/workbook.xml", "ppt/presentation.xml"];
        ensure!(
            !roots.iter().any(|n| z.aliases.ambiguous(n))
                && roots.iter().filter(|n| z.has(n)).count() <= 1,
            "Office 文档主部件冲突，无法识别"
        );
        if accepts("word") && z.has("word/document.xml") {
            return word(&mut z, out);
        }
        if accepts("excel") && z.has("xl/workbook.xml") {
            return spreadsheet(&mut z, out);
        }
        if accepts("ppt") && z.has("ppt/presentation.xml") {
            return slides(&mut z, out);
        }
        bail!(UNKNOWN)
    }
    if b.starts_with(OLE) {
        let mut ole = Container::open(f).context("Office 复合文件不完整或格式不正确")?;
        ensure!(
            !ole.is_stream("EncryptedPackage") && !ole.is_stream("EncryptionInfo"),
            LOCKED
        );
        if accepts("word") && ole.is_stream("WordDocument") {
            return doc(&mut ole, out);
        }
        for name in ["Workbook", "Book"] {
            if accepts("excel") && ole.is_stream(name) {
                return et::workbook(ole.open_stream(name)?, out);
            }
        }
        if accepts("ppt") && ole.is_stream("PowerPoint Document") {
            return dps::presentation(&mut ole, out);
        }
        bail!(UNKNOWN)
    }

    ensure!(template.is_none(), UNKNOWN);
    let raw = b.strip_prefix(b"\xef\xbb\xbf").unwrap_or(b);
    let offset = raw.iter().take_while(|c| c.is_ascii_whitespace()).count();
    if raw[offset..].starts_with(br"{\rtf") {
        f.seek(SeekFrom::Start((b.len() - raw.len() + offset) as u64))?;
        return rtf::read(f, out);
    }
    if mhtml::recognizes(&raw[offset..]) {
        f.seek(SeekFrom::Start((b.len() - raw.len() + offset) as u64))?;
        return mhtml::read(f, out);
    }

    // Some business tools export SpreadsheetML 2003 as UTF-16 without
    // a BOM. Demand an XML/HTML signature before accepting a zero byte.
    let hint = wide_markup(b);
    // Permit textual exports only after checking for binary controls. A
    // non-package .docx/.xlsx/.pptx must have recognizable markup.
    let prefix = if let Some((enc, n)) = encoding_rs::Encoding::for_bom(b) {
        enc.decode_without_bom_handling(&b[n..]).0
    } else if let Some(enc) = hint {
        enc.decode_without_bom_handling(b).0
    } else {
        ensure!(
            !b.iter().any(|c| matches!(*c,0..=8|11|14..=31|127)),
            UNKNOWN
        );
        String::from_utf8_lossy(b)
    };
    let start = prefix.trim_start().to_ascii_lowercase();
    ensure!(
        !start.starts_with("<!doctype ") || start.starts_with("<!doctype html"),
        "不支持含自定义实体的 Office 导出文档"
    );
    let markup = [
        "<?xml",
        "<html",
        "<!doctype html",
        "<head",
        "<body",
        "<table",
        "<workbook",
        "<ss:workbook",
        "<x:workbook",
        "<w:worddocument",
        "<meta",
        "<!--",
        "<style",
        "<div",
        "<p>",
    ]
    .iter()
    .any(|tag| start.starts_with(tag));
    if markup {
        return plain_encoded(f, "office-export", out, hint);
    }
    ensure!(hint.is_none(), UNKNOWN);
    ensure!(
        matches!(
            ext,
            "wps" | "et" | "dps" | "doc" | "xls" | "ppt" | "dot" | "xlt" | "pot" | "pps"
        ) && !start.starts_with("%pdf-")
            && !start.starts_with(r"{\rtf")
            && !start.starts_with("mime-version:")
            && !start.starts_with("content-type:"),
        UNKNOWN
    );
    plain(f, "office-text", out)
}

fn wide_markup(b: &[u8]) -> Option<&'static encoding_rs::Encoding> {
    let pair = b.chunks_exact(2).take(64).find(|pair| {
        !matches!(pair, [9 | 10 | 13 | 32, 0] | [0, 9 | 10 | 13 | 32])
    })?;
    match pair {
        [b'<', 0] => Some(encoding_rs::UTF_16LE),
        [0, b'<'] => Some(encoding_rs::UTF_16BE),
        _ => None,
    }
}

fn u16le(b: &[u8], pos: usize) -> Result<u16> {
    let v = b.get(pos..pos + 2).context("Office 记录不完整")?;
    Ok(u16::from_le_bytes([v[0], v[1]]))
}
fn u32le(b: &[u8], pos: usize) -> Result<u32> {
    let v = b.get(pos..pos + 4).context("Office 记录不完整")?;
    Ok(u32::from_le_bytes([v[0], v[1], v[2], v[3]]))
}
fn at(stream: &mut Stream, pos: u64, buf: &mut [u8]) -> Result<()> {
    ensure!(
        pos <= stream.len() && buf.len() as u64 <= stream.len() - pos,
        "Office 内部记录越界"
    );
    stream.seek(SeekFrom::Start(pos))?;
    stream.read_exact(buf)?;
    Ok(())
}
fn unicode(data: &[u8]) -> Result<String> {
    ensure!(data.len() % 2 == 0, "Office 宽字符不完整");
    Ok(encoding_rs::UTF_16LE
        .decode_without_bom_handling(data)
        .0
        .into_owned())
}

#[path = "wps_doc.rs"]
mod word_binary;
use word_binary::doc;

#[cfg(test)]
#[path = "wps_tests.rs"]
mod tests;

/// ANSI code pages used in Office text exports and pre-Unicode records.
fn codepage(cp: i64) -> Option<&'static encoding_rs::Encoding> {
    use encoding_rs::*;
    Some(match cp {
        65001 => UTF_8,
        936 | 54936 => GB18030,
        950 => BIG5,
        932 => SHIFT_JIS,
        949 => EUC_KR,
        874 => WINDOWS_874,
        1250 => WINDOWS_1250,
        1251 => WINDOWS_1251,
        1252 => WINDOWS_1252,
        1253 => WINDOWS_1253,
        1254 => WINDOWS_1254,
        1255 => WINDOWS_1255,
        1256 => WINDOWS_1256,
        1257 => WINDOWS_1257,
        1258 => WINDOWS_1258,
        _ => return None,
    })
}
