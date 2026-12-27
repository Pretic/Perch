//! XLSX and ET may reference their dictionaries out of order. Use one UTF-8
//! pool and four bytes per string. Beyond the RAM budget, keep one offset
//! per page, with a small LRU for interleaved labels and row-specific text.
use super::{scratch, EXPANSION_LIMIT, MAX_OUTPUT};
use anyhow::{ensure, Context, Result};
use std::{
    fs::File,
    io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write},
};

const PAGE: usize = 32;
const MAX_TEXT: usize = 256 * 1024;
const MEMORY: usize = 8 * 1024 * 1024;
const MAX_CACHED: usize = 8;
// At most 8 MiB of text, plus a 128-byte page header at the limit.
const CACHE_MEMORY: usize = MEMORY + PAGE * 4;
const _: () = assert!(PAGE * MAX_TEXT <= MEMORY);

#[derive(Default)]
struct Pool {
    data: String,
    ends: Vec<u32>,
}

impl Pool {
    fn push(&mut self, text: &str) {
        // A single very long first value should not set the growth increment
        // for the whole dictionary. Grow large pools in bounded steps.
        let required = self.data.len() + text.len();
        if required > self.data.capacity() && required > MAX_TEXT {
            self.data
                .reserve_exact(required.next_multiple_of(MAX_TEXT) - self.data.len());
        }
        self.data.push_str(text);
        self.ends.push(self.data.len() as u32);
    }

    fn get(&self, i: usize) -> Result<&str> {
        let end = *self.ends.get(i).context("Excel 共享文本编号无效")? as usize;
        let start = if i == 0 { 0 } else { self.ends[i - 1] as usize };
        self.data.get(start..end).context("Excel 共享文本缺失")
    }

    fn memory(&self) -> usize {
        self.data.capacity() + self.ends.capacity() * 4
    }

    // Only our private, automatically removed scratch file uses this format.
    // Read an entire page, including UTF-8 validation, in two bulk passes.
    fn read(file: &mut impl Read, len: usize) -> Result<Self> {
        let mut header = [0u8; 4 * PAGE];
        file.read_exact(&mut header[..len * 4])?;
        let mut ends = Vec::with_capacity(len);
        let mut prev = 0;
        for b in header[..len * 4].chunks_exact(4) {
            let end = u32::from_le_bytes(b.try_into()?);
            ensure!(
                end >= prev && end - prev <= MAX_TEXT as u32,
                "Excel 共享文本长度异常"
            );
            ends.push(end);
            prev = end;
        }
        let mut data = vec![0; prev as usize];
        file.read_exact(&mut data)?;
        Ok(Self {
            data: String::from_utf8(data)?,
            ends,
        })
    }
}

#[derive(Default)]
pub(super) struct SharedStrings {
    items: Pool,
    offsets: Vec<u64>,
    writing: Option<BufWriter<File>>,
    reading: Option<BufReader<File>>,
    pages: Vec<(usize, Pool)>,
    count: usize,
    written: u64,
    cached: usize,
    next_page: usize,
}

impl SharedStrings {
    pub(super) fn push(&mut self, s: &str) -> Result<()> {
        ensure!(s.len() <= MAX_TEXT, "Excel 单个共享字符串超过保护上限");
        // Bound the entire on-disk dictionary, including the unfinished page.
        // A workbook may contain many unused values before its first visible row.
        let pending = self.items.data.len() + s.len() + (self.items.ends.len() + 1) * 4;
        ensure!(
            self.written + pending as u64 <= MAX_OUTPUT,
            "{EXPANSION_LIMIT}。表格共享文本超过 512 MiB，请拆分后重试"
        );
        if self.writing.is_none() && self.items.data.len() + s.len() + (self.count + 1) * 4 > MEMORY
        {
            ensure!(!super::sampling(), "表格字典超过本次内存取样上限");
            self.writing = Some(BufWriter::with_capacity(65536, scratch()?));
            let old = std::mem::take(&mut self.items);
            for i in 0..old.ends.len() {
                self.append(old.get(i)?)?;
            }
        }
        self.count += 1;
        self.append(s)
    }

    fn append(&mut self, s: &str) -> Result<()> {
        self.items.push(s);
        if self.writing.is_some() && self.items.ends.len() == PAGE {
            self.flush_page()?;
        }
        Ok(())
    }

    fn flush_page(&mut self) -> Result<()> {
        let file = self.writing.as_mut().context("共享字符串临时文件异常")?;
        self.offsets.push(self.written);
        for end in &self.items.ends {
            file.write_all(&end.to_le_bytes())?;
        }
        file.write_all(self.items.data.as_bytes())?;
        self.written += (self.items.ends.len() * 4 + self.items.data.len()) as u64;
        self.items.data.clear();
        self.items.ends.clear();
        Ok(())
    }

    pub(super) fn finish(&mut self) -> Result<()> {
        if self.writing.is_some() && !self.items.ends.is_empty() {
            self.flush_page()?;
        }
        if let Some(mut writer) = self.writing.take() {
            writer.flush()?;
            let mut file = writer.into_inner()?;
            file.rewind()?;
            self.reading = Some(BufReader::with_capacity(65536, file));
            self.items = Pool::default();
        }
        Ok(())
    }

    pub(super) fn get(&mut self, id: usize) -> Result<&str> {
        let Some(file) = &mut self.reading else {
            return self.items.get(id);
        };
        ensure!(id < self.count, "Excel 共享文本编号无效");
        let page = id / PAGE;
        if let Some(hit) = self.pages.iter().rposition(|p| p.0 == page) {
            if hit + 1 != self.pages.len() {
                let cached = self.pages.remove(hit);
                self.pages.push(cached);
            }
        } else {
            if self.next_page != page {
                file.seek(SeekFrom::Start(self.offsets[page]))?;
            }
            let pool = Pool::read(file, PAGE.min(self.count - page * PAGE))?;
            let bytes = pool.memory();
            while !self.pages.is_empty()
                && (self.pages.len() >= MAX_CACHED || self.cached + bytes > CACHE_MEMORY)
            {
                self.cached -= self.pages.remove(0).1.memory();
            }
            self.cached += bytes;
            self.pages.push((page, pool));
            self.next_page = page + 1;
        }
        self.pages.last().unwrap().1.get(id % PAGE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_scope_rejects_spill_and_restores_the_normal_parser() -> Result<()> {
        assert!(!crate::sampling());
        let mut strings = SharedStrings::default();
        let text = "x".repeat(MAX_TEXT);
        {
            let _scope = crate::SampleScope::enter();
            {
                let _nested = crate::SampleScope::enter();
                assert!(crate::sampling());
            }
            for _ in 1..MEMORY / MAX_TEXT {
                strings.push(&text)?;
            }
            assert!(strings.push(&text).is_err());
            assert!(strings.writing.is_none() && strings.reading.is_none());
        }
        assert!(!crate::sampling());
        strings.push(&text)?;
        assert!(strings.writing.is_some());
        Ok(())
    }

    #[test]
    fn dictionary_limit_counts_pending_offsets_and_utf8() -> Result<()> {
        let mut strings = SharedStrings {
            written: MAX_OUTPUT - 11,
            ..Default::default()
        };
        strings.push("中")?;
        strings.push("")?;
        let err = strings.push("").unwrap_err();
        assert!(err.to_string().starts_with(EXPANSION_LIMIT));
        assert_eq!(strings.count, 2);
        Ok(())
    }

    #[test]
    fn small_pool_needs_no_scratch_file() -> Result<()> {
        let mut strings = SharedStrings::default();
        for s in ["标题", "", "𠀀"] {
            strings.push(s)?;
        }
        strings.finish()?;
        assert!(strings.reading.is_none());
        assert_eq!(strings.get(2)?, "𠀀");
        assert_eq!(strings.get(1)?, "");
        assert_eq!(strings.get(0)?, "标题");
        assert!(strings.get(3).is_err());
        Ok(())
    }

    #[test]
    fn spill_preserves_order_partial_tail_and_lru() -> Result<()> {
        let mut strings = SharedStrings::default();
        let count = PAGE * 16 + 3;
        let body = "中".repeat(6400);
        for i in 0..count {
            strings.push(&format!("{i}{body}"))?;
        }
        strings.push("")?;
        strings.finish()?;
        assert!(strings.reading.is_some());
        assert_eq!(strings.get(count)?, "");
        for i in (0..count).rev().chain([0, PAGE, count - 1, PAGE - 1, 0]) {
            assert_eq!(strings.get(i)?, format!("{i}{body}"));
            assert!(strings.pages.len() <= MAX_CACHED && strings.cached <= CACHE_MEMORY);
        }
        assert!(strings.get(count + 1).is_err());
        Ok(())
    }

    #[test]
    fn maximum_cell_size_stays_bounded() -> Result<()> {
        let mut strings = SharedStrings::default();
        let text = "x".repeat(MAX_TEXT);
        for _ in 0..PAGE * 3 {
            strings.push(&text)?;
        }
        assert!(strings.push(&format!("{text}x")).is_err());
        strings.finish()?;
        for i in [PAGE * 2, 1, PAGE] {
            assert_eq!(strings.get(i)?, text);
            assert!(strings.cached <= CACHE_MEMORY);
        }
        Ok(())
    }

    #[test]
    fn corrupt_lengths_and_utf8_are_rejected() {
        assert!(Pool::read(&mut &u32::MAX.to_le_bytes()[..], 1).is_err());
        assert!(Pool::read(&mut &[1, 0, 0, 0, 255][..], 1).is_err());
        assert!(Pool::read(&mut &[1, 0, 0, 0, 0, 0, 0, 0][..], 2).is_err());
    }
}
