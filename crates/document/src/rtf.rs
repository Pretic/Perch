//! Read only the visible text of an RTF stream. Keep code pages, destinations
//! and \uc inside their groups. Never open external links or embedded objects.
use super::*;
use encoding_rs::{Encoding, WINDOWS_1252};

type Input = std::iter::Peekable<std::io::Bytes<BufReader<File>>>;
const BROKEN: &str = "RTF 文档不完整或格式不正确";

fn byte(input: &mut Input) -> Result<u8> {
    Ok(input.next().context(BROKEN)??)
}

fn peek(input: &mut Input) -> Option<u8> {
    input.peek().and_then(|value| value.as_ref().ok().copied())
}

fn hex(input: &mut Input) -> Result<u8> {
    let mut x = 0;
    for _ in 0..2 {
        x = x * 16 + (byte(input)? as char).to_digit(16).context(BROKEN)? as u8;
    }
    Ok(x)
}

fn parameter(input: &mut Input) -> Result<Option<i64>> {
    let negative = peek(input) == Some(b'-');
    if negative { byte(input)?; }
    let mut number = None;
    let mut digits = 0;
    while peek(input).is_some_and(|value| value.is_ascii_digit()) {
        let v = number.unwrap_or(0);
        digits += 1;
        ensure!(digits <= 12 && v <= u32::MAX as i64, BROKEN);
        number = Some(v * 10 + (byte(input)? - b'0') as i64);
    }
    if peek(input) == Some(b' ') { byte(input)?; }
    Ok(number.map(|v| if negative { -v } else { v }))
}

#[derive(Clone, Copy)]
struct State {
    font: i64,
    in_table: bool,
    ignored: bool,
    hidden: bool,
    deleted: bool,
    uc: usize,
    default: &'static Encoding,
}

impl State {
    fn visible(self) -> bool {
        !(self.ignored || self.hidden || self.deleted)
    }
}

// In RTF a Unicode escape represents a single UTF-16 code unit. Surrogate
// pairs are frequently separated by a legacy fallback byte after each unit.
#[derive(Default)]
struct Text {
    bytes: Vec<u8>,
    high: Option<u16>,
    line: String,
    number: usize,
}
impl Text {
    fn end_pair(&mut self) {
        if self.high.take().is_some() {
            self.line.push(char::REPLACEMENT_CHARACTER);
        }
    }
    fn unicode(&mut self, unit: u16) {
        if let Some(high) = self.high.take() {
            if matches!(unit, 0xdc00..=0xdfff) {
                self.line.extend(char::decode_utf16([high, unit])
                    .map(|ch| ch.unwrap_or(char::REPLACEMENT_CHARACTER)));
                return;
            }
            self.line.push(char::REPLACEMENT_CHARACTER);
        }
        if matches!(unit, 0xd800..=0xdbff) {
            self.high = Some(unit);
        } else if unit >= 32 {
            self.line.push(char::from_u32(unit.into()).unwrap_or(char::REPLACEMENT_CHARACTER));
        }
    }
    fn decode(&mut self, state: State, fonts: &HashMap<i64, &'static Encoding>) {
        if self.bytes.is_empty() { return; }
        self.end_pair();
        let encoding = fonts.get(&state.font).copied().unwrap_or(state.default);
        let decoded = encoding.decode_without_bom_handling(&self.bytes).0;
        self.line.extend(decoded.chars().filter(|&c| c == '\t' || !c.is_control()));
        self.bytes.clear();
    }
    fn location(&self) -> String {
        format!("正文 · 段落 {}", self.number + 1)
    }
    fn newline(&mut self, out: &mut Collector) -> Result<()> {
        self.end_pair();
        out.add(&self.location(), &self.line)?;
        self.line.clear();
        self.number += 1;
        Ok(())
    }
}

pub(super) fn read(file: File, out: &mut Collector) -> Result<()> {
    let mut input = BufReader::with_capacity(65536, file).bytes().peekable();
    let mut state = State {
        font: 0, in_table: false, ignored: false, hidden: false, deleted: false,
        uc: 1, default: WINDOWS_1252
    };
    let mut groups = Vec::new();
    let mut fonts = HashMap::new();
    let mut default_font = 0;
    let mut skip = 0usize;
    let mut text = Text::default();
    let mut ticks = 0usize;
    let mut word = String::with_capacity(32);
    while let Some(item) = input.next() {
        if ticks.is_multiple_of(4096) { sample_checkpoint()?; }
        ticks += 1;
        if text.bytes.len() >= 16384 {
            // Do not cut a multibyte sequence merely because a chunk is full.
            let enc = fonts.get(&state.font).copied().unwrap_or(state.default);
            if text.bytes.len() >= 16388 || enc.decode_without_bom_handling_and_without_replacement(&text.bytes).is_some() {
                text.decode(state, &fonts);
            }
        }
        if text.line.len() >= 8192 {
            out.reduce(&text.location(), &mut text.line)?;
        }
        let c = item?;
        match c {
            b'{' | b'}' => {
                text.decode(state, &fonts);
                skip = 0;
                if c == b'{' {
                    ensure!(groups.len() < 256, "RTF 嵌套过深");
                    groups.push(state);
                } else {
                    state = groups.pop().context(BROKEN)?;
                    if groups.is_empty() {
                        // Ignore stale data beyond the top-level group.
                        return text.newline(out);
                    }
                }
                continue;
            }
            b'\r' | b'\n' => continue,
            b'\\' => {}
            _ => {
                if skip > 0 { skip -= 1; }
                else if state.visible() { text.bytes.push(c); }
                continue;
            }
        }
        let id = byte(&mut input)?;
        if matches!(id, b'\'' | b'\\' | b'{' | b'}') {
            let v = if id == b'\'' { hex(&mut input)? } else { id };
            if skip > 0 { skip -= 1; }
            else if state.visible() { text.bytes.push(v); }
            continue;
        }
        text.decode(state, &fonts);
        if !id.is_ascii_alphabetic() {
            if skip > 0 { skip -= 1; continue; }
            if id == b'*' { state.ignored = true; }
            if state.visible() {
                match id {
                    b'~' => text.line.push(' '),
                    b'_' => text.line.push('-'),
                    b'\r' | b'\n' => text.newline(out)?,
                    _ => {}
                }
            }
            continue;
        }
        word.clear();
        word.push(id as char);
        while peek(&mut input).is_some_and(|b| b.is_ascii_alphabetic()) {
            ensure!(word.len() < 64, BROKEN);
            word.push(byte(&mut input)? as char);
        }
        let arg = parameter(&mut input)?;
        let n = arg.unwrap_or(1);
        if word == "bin" {
            // \bin payload may itself contain braces and control characters.
            ensure!(matches!(arg, Some(0..=536870912)), BROKEN);
            for i in 0..n {
                if i % 65536 == 0 { sample_checkpoint()?; }
                byte(&mut input)?;
            }
            skip = skip.saturating_sub(1);
            continue;
        }
        if skip > 0 && word != "u" { skip -= 1; continue; }
        if state.in_table {
            match word.as_str() {
                "f" => state.font = n,
                "cpg" | "fcharset" => {
                    let cp = match n {
                        _ if word == "cpg" => n,
                        128 => 932,
                        129 => 949,
                        134 => 936,
                        136 => 950,
                        161 => 1253,
                        162 => 1254,
                        163 => 1258,
                        177 => 1255,
                        178 => 1256,
                        186 => 1257,
                        204 => 1251,
                        222 => 874,
                        238 => 1250,
                        _ => continue,
                    };
                    ensure!(fonts.len() < 4096, "RTF 字体过多");
                    if let Some(enc) = codepage(cp) { fonts.insert(state.font, enc); }
                }
                _ => {}
            }
            continue;
        }
        if state.ignored { continue; }
        match word.as_str() {
            "fonttbl" => { state.in_table = true; state.ignored = true; }
            "stylesheet" | "colortbl" | "info" | "pict" | "object" | "objdata" | "filetbl"
            | "datastore" | "themedata" | "fldinst" | "datafield" | "xmlopen" | "generator"
            | "listtable" | "listoverridetable" | "revtbl" | "rsidtbl" | "latentstyles"
            | "shp" | "shppict" | "nonshppict" | "annotation" | "atnauthor" | "atnid"
            | "header" | "headerl" | "headerr" | "headerf" | "footer" | "footerl"
            | "footerr" | "footerf" | "footnote" | "pntext" | "listtext" => state.ignored = true,
            "v" => state.hidden = n != 0,
            "deleted" => state.deleted = n != 0,
            "plain" => { state.font = default_font; state.hidden = false; }
            "deff" => { default_font = n; state.font = n; }
            "f" => state.font = n,
            "ansicpg" => state.default = codepage(n).context("暂无法识别 RTF 字符编码")?,
            "uc" => { ensure!((0..=255).contains(&n), BROKEN); state.uc = n as usize; }
            _ if !state.visible() => {}
            "u" => {
                ensure!(matches!(arg, Some(-32768..=65535)), BROKEN);
                text.unicode(n as u16);
                skip = state.uc;
            }
            "par" | "line" | "page" | "sect" | "row" | "nestrow" => text.newline(out)?,
            "tab" | "cell" | "nestcell" => text.line.push('\t'),
            "emdash" => text.line.push('—'),
            "endash" => text.line.push('–'),
            "lquote" => text.line.push('‘'),
            "rquote" => text.line.push('’'),
            "ldblquote" => text.line.push('“'),
            "rdblquote" => text.line.push('”'),
            "bullet" => text.line.push('•'),
            _ => {}
        }
    }
    bail!(BROKEN)
}
