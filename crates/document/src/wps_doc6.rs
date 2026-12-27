//! Conservative support for Word 6.0 / 95 flat text in WordDocument.
//! The old fixed FIB layout differs from MS-DOC (97+). See
//! https://fileformats.org/document/word-processing/doc/word6/fib/
//! https://old-file-viewer.bobpritchett.com/docs/word6-format/
//! Never infer an offset from the first printable byte, and never use the
//! contiguous path for fast-saved files where obsolete text can survive.
use super::*;

pub(super) fn read(text: &mut Stream, fib: &[u8], flags: u16, out: &mut Collector) -> Result<()> {
    ensure!(u32le(fib, 14)? == 0, LOCKED);
    ensure!(
        flags & 0x0002 == 0,
        "暂不支持 Word 6/95 自动图文集文档，请另存为 DOCX 后重试"
    );
    let wide = flags & 0x1000 != 0;
    let enc = if wide {
        match u16le(fib, 6)? {
            0x0804 | 0x1004 => encoding_rs::GBK,
            0x0404 | 0x0c04 | 0x1404 => encoding_rs::BIG5,
            0x0411 => encoding_rs::SHIFT_JIS,
            0x0412 => encoding_rs::EUC_KR,
            _ => bail!(UNKNOWN),
        }
    } else {
        match u16le(fib, 20)? {
            0 => encoding_rs::WINDOWS_1252,
            256 => encoding_rs::MACINTOSH,
            _ => bail!(UNKNOWN),
        }
    };
    let unit = if wide { 2 } else { 1 };
    let pos = u32le(fib, 24)? as u64;
    let end = u32le(fib, 28)? as u64;
    let limit = u32le(fib, 32)? as u64;
    let chars = u32le(fib, 52)? as u64;
    let mut all = chars;
    for i in (56..=80).step_by(4) {
        all += u32le(fib, i)? as u64;
    }
    let limit = limit.min(text.len());
    ensure!(
        pos >= 512 && end <= limit && pos + all * unit <= limit,
        "Word 6/95 正文偏移异常"
    );
    let mut para = Paragraph::new("正文");
    let mut buf = vec![0; 32768];
    let mut emit = |stream: &mut Stream, mut offset: u64, mut left: u64| -> Result<()> {
        while left != 0 {
            sample_checkpoint()?;
            let n = left.min(buf.len() as u64) as usize;
            at(stream, offset, &mut buf[..n])?;
            let size = if wide {
                // Pre-Unicode East Asian Word stores a DBCS code per little-endian
                // WORD. An ASCII code has a zero high byte and emits a single byte.
                let mut j = 0;
                for i in (0..n).step_by(2) {
                    let (lo, hi) = (buf[i], buf[i + 1]);
                    if hi != 0 {
                        ensure!(hi >= 0x80 && lo >= 0x40, "Word 6/95 双字节文字异常");
                        buf[j] = hi;
                        j += 1;
                    }
                    buf[j] = lo;
                    j += 1;
                }
                j
            } else {
                n
            };
            let decoded = enc
                .decode_without_bom_handling_and_without_replacement(&buf[..size])
                .context("Word 6/95 文字编码不支持")?;
            for c in decoded.chars() {
                para.push(c, out)?;
            }
            left -= n as u64;
            offset += n as u64;
        }
        Ok(())
    };
    if flags & 4 == 0 {
        ensure!(
            pos + all * unit == end || pos + (all + 1) * unit == end,
            "Word 6/95 正文长度异常"
        );
        emit(text, pos, chars * unit)?;
    } else {
        // Fast saves use a CLX in the WordDocument stream itself. Descriptors
        // contain literal file offsets and are not FcCompressed (Word 97+).
        let clx_pos = u32le(fib, 352)? as u64;
        let clx_size = u32le(fib, 356)? as usize;
        ensure!(
            clx_pos >= pos && clx_size <= 32 * 1024 * 1024 && clx_pos + clx_size as u64 <= limit,
            "Word 6/95 片段表越界"
        );
        let mut clx = vec![0; clx_size];
        at(text, clx_pos, &mut clx)?;
        let reader = ReaderDoc::new(&clx, text, limit, chars as u32)?;
        ensure!(
            reader.last as u64 == all || reader.last as u64 == all + 1,
            "Word 6/95 片段表长度异常"
        );
        let mut cp = 0;
        for i in 0..reader.count {
            if cp == chars {
                break;
            }
            let next = (u32le(reader.data, (i + 1) * 4)? as u64).min(chars);
            let offset = u32le(reader.data, (reader.count + 1) * 4 + 8 * i + 2)? as u64;
            let bytes = (next - cp) * unit;
            ensure!(
                offset >= pos
                    && offset + bytes <= limit
                    && (offset + bytes <= clx_pos || offset >= clx_pos + clx_size as u64),
                "Word 6/95 片段偏移异常"
            );
            emit(reader.text, offset, bytes)?;
            cp = next;
        }
    }
    para.flush(out)
}
