//! Optional encoding for runs of numbered filenames. The same matcher
//! scores each normalized spelling once for a nonnumeric singleton. An
//! ASCII digit becomes '0', preserving UTF-8 offsets and extension rules.
//! All original digits, including custom pinyin, remain available for
//! numeric, mixed and refinement searches. Ordinary blocks keep PNB2.
use super::*;

pub(super) const TAG: &[u8; 4] = b"PND3";
const LIMIT: usize = 64;
#[derive(Default)]
pub(super) struct Encoder {
    keys: std::collections::HashMap<Vec<u8>, u16>,
    word: Vec<u8>,
    dictionary: Vec<u8>,
    digits: Vec<u8>,
    ids: Vec<u16>,
}

impl Encoder {
    pub(super) fn add(&mut self, fields: [&str; 3]) {
        if self.keys.len() > LIMIT || self.dictionary.len() + self.digits.len() > 65536 {
            return;
        }
        self.word.clear();
        let start = self.digits.len();
        let mut counts = [0usize; 3];
        for (i, s) in fields.into_iter().enumerate() {
            let before = self.digits.len();
            for b in s.bytes() {
                if b.is_ascii_digit() {
                    self.digits.push(b);
                    self.word.push(b'0');
                } else {
                    self.word.push(b);
                }
            }
            counts[i] = self.digits.len() - before;
            self.word.push(0);
        }
        let run = &self.digits[start..];
        // Only alias whole, identical digit lanes. Splitting one serial
        // number (e.g. 111111 in an ASCII name) into artificial thirds
        // would invalidate the contiguous digit prefilter.
        let n = counts[0];
        if n > 0 && counts == [n, n, n] && run[..n] == run[n..2 * n] && run[..n] == run[2 * n..] {
            self.digits.truncate(start + n);
            self.word.push(b'1');
        } else {
            self.word.push(b'0');
        }
        let key = if let Some(&key) = self.keys.get(&self.word) {
            key
        } else {
            let key = self.keys.len() as u16;
            self.keys.insert(self.word.clone(), key);
            self.dictionary.extend_from_slice(&self.word);
            key
        };
        self.ids.push(key);
    }

    pub(super) fn finish(
        self,
        raw: &mut Vec<u8>,
        dict_len: usize,
        meta: &mut [u8],
        z: &mut zstd::bulk::Compressor<'_>,
    ) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
        let rows = meta.len() / REC;
        if rows < 64
            || self.ids.len() != rows
            || self.keys.len() > LIMIT
            || self.dictionary.len() + self.digits.len() > 65536
            || self.keys.len() * 8 > rows
            || 6 + dict_len + self.dictionary.len() + self.digits.len() + meta.len() > MAX_BYTES
        {
            return Ok(None);
        }
        raw.truncate(6 + dict_len);
        raw.extend_from_slice(&self.dictionary);

        for (i, (row, key)) in meta.chunks_exact_mut(REC).zip(self.ids).enumerate() {
            let delta = u16::from_le_bytes([row[0], row[1]]) - i as u16;
            row[..2].copy_from_slice(&delta.to_le_bytes());
            row[28..30].copy_from_slice(&key.to_le_bytes());
            row[30..].fill(0);
        }
        raw.extend_from_slice(meta);
        Ok(Some((z.compress(raw)?, z.compress(&self.digits)?)))
    }
}

struct Family<'a> {
    fields: [&'a str; 3],
    digits: usize,
    score: (i64, Why),
    last_dir: Option<&'a str>,
    last_match: Option<(i64, Why)>,
}
pub(super) struct Decoder<'a> {
    families: Vec<Family<'a>>,
    digits: Option<&'a [u8]>,
    restore: Vec<u8>,
    single: bool,
    generalize: bool,
    anchor: Vec<u8>,
}

impl<'a> Decoder<'a> {
    pub(super) fn parse(
        text: &'a [u8],
        meta: &[u8],
        values: Option<&'a [u8]>,
        q: &Query,
        finders: &[memchr::memmem::Finder<'_>],
    ) -> Result<Self> {
        let size = meta
            .chunks_exact(REC)
            .map(|r| u16::from_le_bytes([r[28], r[29]]) as usize + 1)
            .max()
            .unwrap_or(0);
        ensure!(size <= LIMIT, "模板数越界");
        let common = q
            .singleton()
            .filter(|(s, _)| !s.bytes().any(|b| b.is_ascii_digit()));
        let generalize = q.parts.iter().all(|(_, p)| match p {
            Part::Word { value, .. } | Part::Path(value) => {
                !value.bytes().any(|c| c.is_ascii_digit())
            }
            Part::Extensions(_) => true,
            _ => false,
        });
        let anchor = q.singleton().map_or_else(Vec::new, |(s, _)| {
            s.as_bytes()
                .split(|c| !c.is_ascii_digit())
                .max_by_key(|a| a.len())
                .unwrap_or_default()
                .to_vec()
        });
        let mut families = Vec::with_capacity(size);
        let mut rest = std::str::from_utf8(text)?;
        for _ in 0..size {
            let mut fields = [""; 3];
            let mut digits = 0;
            for entry in &mut fields {
                let (value, next) = rest
                    .split_once('\0')
                    .ok_or_else(|| anyhow::anyhow!("名称模板不完整"))?;
                *entry = value;
                rest = next;
                digits += value.bytes().filter(|&x| x == b'0').count();
            }
            if let Some(tail) = rest.strip_prefix('1') {
                ensure!(digits > 0 && digits % 3 == 0, "名称数字无效");
                digits /= 3;
                rest = tail;
            } else {
                rest = rest
                    .strip_prefix('0')
                    .ok_or_else(|| anyhow::anyhow!("名称标识无效"))?;
            }
            let [name, py, ab] = fields;
            let score = if let Some((token, roman)) = common {
                classify(name, py, ab, token, roman, Some(&finders[0]))
            } else {
                (0, Why::Name)
            };
            families.push(Family {
                fields,
                digits,
                score,
                last_dir: None,
                last_match: None,
            });
        }
        ensure!(
            rest.is_empty() && values.is_none_or(|v| v.iter().all(u8::is_ascii_digit)),
            "模板数字无效"
        );
        Ok(Self {
            families,
            digits: values,
            restore: Vec::new(),
            single: common.is_some(),
            generalize,
            anchor,
        })
    }
    /// No digit stream means neither a refinement nor an executable needs
    /// the original spelling. Reject clear misses before decoding row data.
    #[inline]
    pub(super) fn misses(&self, key: usize) -> bool {
        self.single && self.digits.is_none() && self.families[key].score.0 == 0
    }
    pub(super) fn row(
        &mut self,
        key: usize,
        dir: Option<&'a str>,
        q: &Query,
        finders: &[memchr::memmem::Finder<'_>],
        refine: bool,
    ) -> Result<Option<(i64, Why, [&str; 3])>> {
        let f = &mut self.families[key];
        let nums = if let Some(rest) = self.digits {
            ensure!(f.digits <= rest.len(), "模板数字不足");
            let (nums, left) = rest.split_at(f.digits);
            self.digits = Some(left);
            nums
        } else {
            &[]
        };
        let Some(dir) = dir else { return Ok(None) };
        if self.single {
            if f.score.0 == 0 {
                return Ok(None);
            }
            if !refine {
                return Ok(Some((f.score.0, f.score.1, f.fields)));
            }
        } else if self.generalize {
            // A digit-free compound query has identical evidence within
            // (template, parent). Keep one result per template in this block.
            if f.last_dir != Some(dir) {
                let [name, py, ab] = f.fields;
                f.last_match = match_row(q, finders, dir, name, py, ab);
                f.last_dir = Some(dir);
            }
            return Ok(f.last_match.map(|(n, w)| (n, w, f.fields)));
        } else if !self.anchor.is_empty()
            && !nums.windows(self.anchor.len()).any(|s| s == self.anchor)
        {
            // A contiguous run of digits stays contiguous in the digit
            // stream. Passing this filter alone never counts as a hit.
            return Ok(None);
        }
        self.restore.clear();
        for s in f.fields {
            self.restore.extend_from_slice(s.as_bytes());
        }
        let mut nums = nums.iter().cycle();
        for b in &mut self.restore {
            if *b == b'0' {
                *b = *nums.next().ok_or_else(|| anyhow::anyhow!("模板数字缺失"))?;
            }
        }
        let (name, others) = std::str::from_utf8(&self.restore)?.split_at(f.fields[0].len());
        let (py, ab) = others.split_at(f.fields[1].len());
        let score = if self.single {
            f.score
        } else {
            let Some(score) = match_row(q, finders, dir, name, py, ab) else {
                return Ok(None);
            };
            score
        };
        Ok(Some((score.0, score.1, [name, py, ab])))
    }
}

// A digit-free term has exactly the same evidence for every expansion of
// a template when directory evidence and executable bonuses are irrelevant.
// Only reuse scores inside one query. Compare the complete dictionary on a
// hit; the CRC selects a slot, never decides whether two dictionaries match.
#[derive(Default)]
pub(super) struct Scores {
    slots: Vec<(Vec<u8>, Vec<Option<(i64, Why)>>)>,
    uncached: Vec<Option<(i64, Why)>>,
}
impl Scores {
    pub(super) fn resolve(
        &mut self,
        text: &[u8],
        meta: &[u8],
        q: &Query,
        finders: &[memchr::memmem::Finder<'_>],
    ) -> Result<&[Option<(i64, Why)>]> {
        // 32 small slots, each with <= 4096 dictionary bytes + <= 64 scores.
        let scores = if text.len() <= 4096 {
            self.slots.resize_with(32, Default::default);
            let slot = crc32fast::hash(text) as usize % self.slots.len();
            let (previous, scores) = &mut self.slots[slot];
            if !scores.is_empty() && previous == text {
                return Ok(scores);
            }
            previous.clear();
            previous.extend_from_slice(text);
            scores
        } else {
            &mut self.uncached
        };
        let decoded = Decoder::parse(text, meta, None, q, finders)?;
        scores.clear();
        for f in decoded.families {
            let [name, py, ab] = f.fields;
            scores.push(if decoded.single {
                (f.score.0 > 0).then_some(f.score)
            } else {
                match_row(q, finders, "", name, py, ab)
            });
        }
        Ok(scores)
    }
}

#[cfg(test)]
#[test]
fn colliding_template_slots_require_identical_dictionary() -> Result<()> {
    let q = Query::parse("技术 ext:md")?;
    let finders = needles(&q);
    let mut cache = Scores::default();
    let meta = [0u8; REC];
    let key = |prefix: &str| format!("{prefix}-0.md\0\0\u{0}0").into_bytes();
    let yes = key("技术");
    let slot = |v: &[u8]| crc32fast::hash(v) as usize % 32;
    let no = (0..1024)
        .map(|i| key(&"x".repeat(i)))
        .find(|v| slot(v) == slot(&yes))
        .unwrap();
    for (text, expected) in [
        (&yes, true),
        (&yes, true),
        (&no, false),
        (&yes, true),
        (&key(&"x".repeat(5000)), false),
    ] {
        let scores = cache.resolve(text, &meta, &q, &finders)?;
        assert_eq!(scores.len(), 1);
        assert_eq!(scores[0].is_some(), expected);
    }
    Ok(())
}
