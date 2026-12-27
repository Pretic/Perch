//! Single-file HTML exports disguised as .doc, .wps and .xls. Only the
//! declared inline HTML root is eligible. No attachment traversal, MIME
//! nesting, Content-Location resolution, browser engine or filesystem writes.
use super::*;
use encoding_rs::{Encoding, GB18030, UTF_8};

const HEADER: usize = 32 * 1024;
const BODY: usize = 16 * 1024 * 1024;
const BAD: &str = "Office 网页导出格式不正确";

pub(super) fn recognizes(raw: &[u8]) -> bool {
    let begins = |prefix: &[u8]| {
        raw.get(..prefix.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
    };
    begins(b"MIME-Version:")
        || begins(b"Content-Type:")
        || ((begins(b"From:")
            || begins(b"Subject:")
            || begins(b"Date:")
            || begins(b"Content-Location:"))
            && raw
                .split(|b| *b == b'\n')
                .take_while(|line| !line.trim_ascii().is_empty())
                .any(|line| {
                    line.get(..13)
                        .is_some_and(|s| s.eq_ignore_ascii_case(b"MIME-Version:"))
                }))
}

fn line(reader: &mut impl BufRead, bytes: &mut Vec<u8>, max: usize) -> Result<usize> {
    bytes.clear();
    let len = reader.take(max as u64 + 1).read_until(b'\n', bytes)?;
    ensure!(len <= max, "Office 网页导出数据超过上限");
    Ok(len)
}

fn headers(reader: &mut impl BufRead) -> Result<HashMap<String, String>> {
    let mut values = HashMap::<String, String>::new();
    let mut prev = String::new();
    let mut left = HEADER;
    let mut bytes = Vec::new();
    loop {
        let n = line(reader, &mut bytes, left)?;
        ensure!(n != 0, BAD);
        left -= n;
        let raw = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
        let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
        if raw.is_empty() {
            return Ok(values);
        }
        ensure!(
            !raw.iter().any(|b| b.is_ascii_control() && *b != b'\t'),
            BAD
        );
        let text = String::from_utf8_lossy(raw);
        if text.starts_with([' ', '\t']) {
            let value = values.get_mut(&prev).context(BAD)?;
            value.push(' ');
            value.push_str(text.trim());
        } else {
            let (key, val) = text.split_once(':').context(BAD)?;
            ensure!(
                !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
                BAD
            );
            prev = key.to_ascii_lowercase();
            ensure!(values.len() < 128, "Office 网页导出头过多");
            ensure!(
                values.insert(prev.clone(), val.trim().to_owned()).is_none(),
                BAD
            );
        }
    }
}

fn content_type(headers: &HashMap<String, String>) -> Result<(String, HashMap<String, String>)> {
    if let Some(value) = headers.get("content-disposition") {
        ensure!(
            value.eq_ignore_ascii_case("inline"),
            "不支持将附件作为 Office 正文"
        );
    }
    let value = headers.get("content-type").context(UNKNOWN)?;
    let mut iter = value.split(';');
    let mime = iter.next().context(BAD)?.trim().to_ascii_lowercase();
    let mut params = HashMap::new();
    for field in iter.filter(|s| !s.trim().is_empty()) {
        let (key, val) = field.split_once('=').context(BAD)?;
        let val = val.trim();
        let val = if let Some(rest) = val.strip_prefix('"') {
            rest.strip_suffix('"').context(BAD)?
        } else {
            val
        };
        ensure!(!val.contains('"'), BAD);
        ensure!(
            params
                .insert(key.trim().to_ascii_lowercase(), val.to_owned())
                .is_none(),
            BAD
        );
    }
    Ok((mime, params))
}

fn quoted(input: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        if i % 65536 == 0 {
            sample_checkpoint()?;
        }
        if input[i] != b'=' {
            out.push(input[i]);
            i += 1;
        } else if input[i..].starts_with(b"=\r\n") {
            i += 3;
        } else if input[i..].starts_with(b"=\n") {
            i += 2;
        } else {
            let pair = input.get(i + 1..i + 3).context(BAD)?;
            let hi = (pair[0] as char).to_digit(16).context(BAD)?;
            let lo = (pair[1] as char).to_digit(16).context(BAD)?;
            out.push((hi * 16 + lo) as u8);
            i += 3;
        }
    }
    Ok(out)
}

fn base64(input: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    let mut group = [0u8; 4];
    let mut n = 0;
    let mut ended = false;
    for (i, &ch) in input.iter().enumerate() {
        if i % 65536 == 0 {
            sample_checkpoint()?;
        }
        if ch.is_ascii_whitespace() {
            continue;
        }
        ensure!(!ended, BAD);
        group[n] = match ch {
            b'A'..=b'Z' => ch - b'A',
            b'a'..=b'z' => ch - b'a' + 26,
            b'0'..=b'9' => ch - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' if n >= 2 => 64,
            _ => bail!(BAD),
        };
        n += 1;
        if n == 4 {
            let [a, b, c, d] = group;
            out.push((a << 2) | (b >> 4));
            if c == 64 {
                ensure!(d == 64 && b & 15 == 0, BAD);
            } else {
                out.push((b << 4) | (c >> 2));
                if d == 64 {
                    ensure!(c & 3 == 0, BAD);
                } else {
                    out.push((c << 6) | d);
                }
            }
            ended = d == 64;
            n = 0;
        }
    }
    ensure!(n == 0, BAD);
    Ok(out)
}

pub(super) fn read(file: File, out: &mut Collector) -> Result<()> {
    let mut reader = BufReader::new(file);
    let mut h = headers(&mut reader)?;
    let (mut mime, mut params) = content_type(&h)?;
    let mut item = Vec::new();
    let mut boundary = None;
    if mime == "multipart/related" {
        let raw = params.get("boundary").context(BAD)?;
        ensure!(
            (1..=70).contains(&raw.len()) && raw.bytes().all(|c| c.is_ascii_graphic()),
            BAD
        );
        let tag = format!("--{raw}").into_bytes();
        let mut left = HEADER;
        loop {
            let n = line(&mut reader, &mut item, left)?;
            ensure!(n != 0, BAD);
            left -= n;
            if item.trim_ascii_end() == tag.as_slice() {
                break;
            }
        }
        h = headers(&mut reader)?;
        if let Some(start) = params.get("start") {
            ensure!(h.get("content-id") == Some(start), UNKNOWN);
        }
        (mime, params) = content_type(&h)?;
        boundary = Some(tag);
    }
    ensure!(mime == "text/html" && !params.contains_key("name"), UNKNOWN);
    let mut payload = Vec::new();
    loop {
        sample_checkpoint()?;
        let n = line(&mut reader, &mut item, BODY - payload.len() + 80)?;
        if n == 0 {
            ensure!(boundary.is_none(), BAD);
            break;
        }
        if let Some(tag) = &boundary {
            if matches!(
                item.trim_ascii_end().strip_prefix(tag.as_slice()),
                Some(b"" | b"--")
            ) {
                break;
            }
        }
        ensure!(payload.len() + n <= BODY, "Office 网页正文超过 16 MiB 上限");
        payload.extend_from_slice(&item);
    }
    drop(item);
    let transfer = h
        .get("content-transfer-encoding")
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let decoded = match transfer.as_str() {
        "base64" => base64(&payload)?,
        "quoted-printable" => quoted(&payload)?,
        "" | "7bit" | "8bit" => payload,
        _ => bail!(UNKNOWN),
    };
    let (encoding, skip) = match Encoding::for_bom(&decoded) {
        Some(info) => info,
        None => match params.get("charset") {
            Some(name) => (Encoding::for_label(name.as_bytes()).context(UNKNOWN)?, 0),
            None if std::str::from_utf8(&decoded).is_ok() => (UTF_8, 0),
            None => (GB18030, 0),
        },
    };
    let (text, errors) = encoding.decode_without_bom_handling(&decoded[skip..]);
    ensure!(
        !errors && text.trim_start().starts_with('<') && !text.contains('\0'),
        BAD
    );
    let mut export = office_export::Export::default();
    let mut rest = text.as_ref();
    while !rest.is_empty() {
        sample_checkpoint()?;
        let n = rest.floor_char_boundary(65536);
        export.feed(&rest[..n], out)?;
        rest = &rest[n..];
    }
    export.finish(out)
}
