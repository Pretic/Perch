//! Resolve the parts actually referenced by the workbook / presentation.
//! Only look up names in the open archive. Never scan all entries to find an
//! alternative sheet for a dangling or external relationship.
use super::*;

fn normalized(path: &str) -> String {
    path.replace('\\', "/").to_ascii_lowercase()
}

/// A few exporters use DOS path separators or different case in the manifest.
/// Keep a bounded fallback index, ignoring media. The exact spelling takes
/// precedence. Never guess between two differently named candidate parts.
#[derive(Default)]
pub(super) struct Aliases(HashMap<String, Option<String>>);

impl Aliases {
    pub(super) fn build(zip: &ZipArchive<BufReader<File>>) -> Result<Self> {
        let mut bytes = 0;
        let mut names = HashMap::new();
        for path in zip.file_names() {
            let ext = path.rsplit('.').next().unwrap_or("");
            if !ext.eq_ignore_ascii_case("xml") && !ext.eq_ignore_ascii_case("rels") {
                continue;
            }
            bytes += path.len();
            ensure!(bytes <= 8 * MIB as usize, "Office 内部路径数据过大");
            names
                .entry(normalized(path))
                .and_modify(|v| *v = None)
                .or_insert_with(|| Some(path.to_owned()));
        }
        Ok(Self(names))
    }

    pub(super) fn normalized_names(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }

    // The caller passes a canonical, lower-case archive key.
    pub(super) fn ambiguous(&self, name: &str) -> bool {
        matches!(self.0.get(name), Some(None))
    }

    pub(super) fn lookup(&self, name: &str) -> Option<&str> {
        self.0.get(&normalized(name))?.as_deref()
    }
}

/// Namespace prefixes are chosen by the producer. Do not confuse a slide's
/// unqualified numeric id or a namespace declaration with the relationship.
pub(super) fn relationship_id(e: &BytesStart<'_>) -> Result<Option<String>> {
    if let Some(id) = attr(e, b"r:id")? {
        return Ok(Some(id));
    }
    for a in e.attributes().with_checks(false) {
        let a = a?;
        let key = a.key.as_ref();
        if key.ends_with(b":id") && !key.starts_with(b"xmlns:") {
            ensure!(a.value.len() <= 8192, "Office 属性值过长");
            return Ok(Some(a.unescape_value()?.into_owned()));
        }
    }
    Ok(None)
}

/// ST_Xstring uses _xHHHH_ for UTF-16 code units. Decode exactly once so
/// _x005F_x0041_ stays the literal _x0041_, and never inject a NUL into FTS.
pub(super) fn xstring(s: &str) -> std::borrow::Cow<'_, str> {
    fn unit(src: &[u8]) -> Option<u16> {
        let token = src.get(..7)?;
        if !token.starts_with(b"_x")
            || token[6] != b'_'
            || !token[2..6].iter().all(u8::is_ascii_hexdigit)
        {
            return None;
        }
        u16::from_str_radix(std::str::from_utf8(&token[2..6]).ok()?, 16).ok()
    }
    if !s.contains("_x") {
        return s.into();
    }
    let mut decoded = String::with_capacity(s.len());
    let mut tail = s;
    while let Some(pos) = tail.find("_x") {
        decoded.push_str(&tail[..pos]);
        tail = &tail[pos..];
        let Some(high) = unit(tail.as_bytes()) else {
            decoded.push('_');
            tail = &tail[1..];
            continue;
        };
        tail = &tail[7..];
        let ch = if matches!(high, 0xd800..=0xdbff) {
            if let Some(low @ 0xdc00..=0xdfff) = unit(tail.as_bytes()) {
                tail = &tail[7..];
                char::from_u32(0x10000 + (((high - 0xd800) as u32) << 10) + (low - 0xdc00) as u32)
            } else {
                None
            }
        } else {
            char::from_u32(high as u32)
        };
        let ch = ch.unwrap_or(char::REPLACEMENT_CHARACTER);
        decoded.push(if ch.is_control() { ' ' } else { ch });
    }
    decoded.push_str(tail);
    decoded.into()
}
