//! MS-XLS Date1904, XF, Format, IFmt. Add a searchable calendar date only
//! when the cell actually has a full-date format. Keep the exact serial for
//! existing searches, including fractional time and cached formula results.
use super::*;

#[derive(Default)]
pub(super) struct Formats {
    xf: Vec<u16>,
    custom: HashMap<u16, bool>,
    epoch: u16,
}

impl Formats {
    pub(super) fn observe(&mut self, typ: u16, r: &Records) {
        match typ {
            0x22 => self.epoch = u16le(&r.b, 0).unwrap_or(2),
            // Keep XF indices aligned even when an optional format is invalid.
            0xe0 if self.xf.len() < 65536 => {
                self.xf.push(u16le(&r.b, 2).unwrap_or(u16::MAX));
            }
            0x41e => {
                if let Ok(id) = u16le(&r.b, 0) {
                    // Bound custom metadata. Never consume the next record on
                    // a malformed optional format or print any literal inside it.
                    self.custom.insert(
                        id,
                        r.literal(2).and_then(|p| date_pattern(&p)).unwrap_or(false),
                    );
                }
            }
            _ => {}
        }
    }

    // Resolve once per workbook rather than hashing a format for every cell.
    pub(super) fn resolve(self) -> Calendar {
        let full_dates = self
            .xf
            .into_iter()
            .map(|id| {
                self.custom
                    .get(&id)
                    .copied()
                    .unwrap_or(matches!(id, 14 | 15 | 22 | 30 | 31))
            })
            .collect();
        Calendar {
            full_dates,
            epoch: self.epoch,
        }
    }
}

pub(super) struct Calendar {
    full_dates: Vec<bool>,
    epoch: u16,
}

impl Calendar {
    pub(super) fn render(&self, index: u16, value: f64) -> String {
        if self.full_dates.get(index as usize) == Some(&true) {
            if let Some((year, month, day)) = calendar(value, self.epoch) {
                return format!("{year:04}-{month:02}-{day:02}〔{value}〕");
            }
        }
        value.to_string()
    }
}

fn date_pattern(pattern: &str) -> Option<bool> {
    let pattern = pattern.strip_suffix(";@").unwrap_or(pattern);
    let mut chars = pattern.chars();
    let (mut year, mut month, mut day) = (false, false, false);
    let mut clock = false;
    while let Some(c) = chars.next() {
        match c.to_ascii_lowercase() {
            '"' => {
                chars.find(|&d| d == '"')?;
            }
            '[' => {
                // [$-804] and [$-409] are locale hints, not time tokens.
                if chars.next()? != '$' {
                    return None;
                }
                chars.find(|&d| d == ']')?;
            }
            '\\' | '_' | '*' => {
                chars.next()?;
            }
            ';' | '0' | '#' | '?' | '@' | '%' => return None,
            'h' | 's' => clock = true,
            'm' if !clock => month = true,
            'y' => year = true,
            'd' => day = true,
            _ => {}
        }
    }
    Some(year && month && day)
}

// Convert to zero-based days from 0001-01-01. The Windows date system
// reserves 60 for a fictitious leap day. Leave it numeric rather than
// inventing a civil date. Old Mac books start at 1904-01-01 (serial 0).
fn calendar(serial: f64, epoch: u16) -> Option<(u32, u32, u32)> {
    if !(0.0..2_958_466.0).contains(&serial) {
        return None;
    }
    let n = serial as u32;
    let days = match epoch {
        0 if n > 0 && n != 60 => 693595 + n - 1 - u32::from(n > 60),
        1 => 695055 + n,
        _ => return None,
    };
    if days >= 3652059 {
        return None;
    }
    let cycles = days / 146097;
    let days = days % 146097;
    let centuries = (days / 36524).min(3);
    let days = days - centuries * 36524;
    let blocks = days / 1461;
    let days = days % 1461;
    let years = (days / 365).min(3);
    let mut day = days - years * 365;
    let year = 1 + cycles * 400 + centuries * 100 + blocks * 4 + years;
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let lengths = [
        31,
        28 + u32::from(leap),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    for (i, length) in lengths.into_iter().enumerate() {
        if day < length {
            return Some((year, i as u32 + 1, day + 1));
        }
        day -= length;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_boundaries() {
        for (n, dt) in [
            (1, (1900, 1, 1)),
            (59, (1900, 2, 28)),
            (61, (1900, 3, 1)),
            (1462, (1904, 1, 1)),
            (36585, (2000, 2, 29)),
            (2958465, (9999, 12, 31)),
        ] {
            assert_eq!(calendar(n as f64, 0), Some(dt));
            if n >= 1462 {
                assert_eq!(calendar((n - 1462) as f64, 1), Some(dt));
            }
        }
        for n in [0., -1., f64::NAN, f64::INFINITY, 60.5, 2958466.] {
            assert!(calendar(n, 0).is_none());
        }
        assert!(calendar(2957004., 1).is_none());
    }

    #[test]
    #[ignore = "complete Gregorian range for both BIFF date systems"]
    fn all_civil_dates_1900_to_9999() {
        let mut serial = 1;
        for y in 1900..=9999 {
            for m in 1..=12 {
                let last = match m {
                    2 if y % 400 == 0 || (y % 4 == 0 && y % 100 != 0) => 29,
                    2 => 28,
                    4 | 6 | 9 | 11 => 30,
                    _ => 31,
                };
                for d in 1..=last {
                    if serial == 60 {
                        serial += 1;
                    }
                    assert_eq!(calendar(serial as f64, 0), Some((y, m, d)));
                    if serial >= 1462 {
                        assert_eq!(calendar((serial - 1462) as f64, 1), Some((y, m, d)));
                    }
                    serial += 1;
                }
            }
        }
        assert_eq!(serial, 2958466);
    }
}
