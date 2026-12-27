//! BIFF8 MS-XLS FtCmo / TxO / Continue. Read a text, geometry or OfficeArt
//! object only. No macros, form input, password text, notes, or leftovers.
//! Malformed optional records must not consume the next cell or sheet.
use super::*;

#[derive(Default)]
pub(super) struct Boxes {
    allowed: bool,
    remaining: usize,
    units: Vec<u16>,
}

impl Boxes {
    pub(super) fn observe(&mut self, typ: u16, b: &[u8]) -> Option<String> {
        if typ != 0x3c {
            self.remaining = 0;
            self.units.clear();
        }
        match typ {
            0x5d => {
                self.allowed = b.len() >= 22
                    && b.starts_with(&[0x15, 0, 0x12, 0])
                    && matches!(u16le(b, 4).ok(), Some(2..=4 | 6 | 9 | 0x1e));
            }
            0xec | 0xeb => {} // MSODRAWING or MSODRAWINGGROUP
            0x1b6 => {
                if std::mem::take(&mut self.allowed)
                    && b.len() >= 16
                    && u16le(b, 0).ok()? & 0x8000 == 0
                {
                    let runs = u16le(b, 12).ok()?;
                    if runs >= 16 && runs.is_multiple_of(8) {
                        self.remaining = u16le(b, 10).ok()? as usize;
                    }
                }
            }
            0x3c if self.remaining != 0 => {
                let left = std::mem::take(&mut self.remaining);
                let (&flag, data) = b.split_first()?;
                let len = match flag {
                    1 if data.len().is_multiple_of(2) => data.len() / 2,
                    0 => data.len(),
                    _ => return None,
                };
                if len == 0 || len > left {
                    return None;
                }
                if flag == 0 {
                    self.units.extend(data.iter().copied().map(u16::from));
                } else {
                    self.units.extend(
                        data.chunks_exact(2)
                            .map(|p| u16::from_le_bytes([p[0], p[1]])),
                    );
                }
                self.remaining = left - len;
                if self.remaining == 0 {
                    let text = String::from_utf16(&self.units).ok()?;
                    if !text.trim().is_empty()
                        && text.chars().all(|c| !c.is_control() || c.is_whitespace())
                    {
                        return Some(text);
                    }
                }
            }
            0x3c => {}
            _ => self.allowed = false,
        }
        None
    }
}

// Header/Footer (MS-XLS §2.4). Strip layout, font names, dynamic fields and
// color codes. Never expand a path, filename, timestamp or a sheet field.
pub(super) fn print_text(raw: &str) -> Option<String> {
    let mut chars = raw.chars().peekable();
    let mut value = String::new();
    while let Some(c) = chars.next() {
        if c != '&' {
            if !c.is_control() || c.is_whitespace() {
                value.push(c);
            }
            continue;
        }
        match chars.next()?.to_ascii_uppercase() {
            '&' => value.push('&'),
            '"' => {
                chars.find(|&c| c == '"')?;
            }
            '0'..='9' => {
                for _ in 0..2 {
                    if chars.next_if(char::is_ascii_digit).is_none() {
                        break;
                    }
                }
            }
            'B' | 'I' | 'S' | 'X' | 'Y' | 'U' | 'E' | 'O' | 'H' => {}
            'K' => {
                for _ in 0..6 {
                    chars.next_if(|c| c.is_ascii_hexdigit() || matches!(c, '+' | '-'))?;
                }
            }
            'P' | 'N' => {
                if chars.next_if(|c| matches!(c, '+' | '-')).is_some() {
                    while chars.next_if(char::is_ascii_digit).is_some() {}
                }
                value.push(' ');
            }
            _ => value.push(' '),
        }
    }
    value
        .chars()
        .any(char::is_alphanumeric)
        .then(|| value.trim().to_string())
}
