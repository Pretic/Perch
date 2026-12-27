//! Frozen synthetic character statistics for short Chinese text.
//! Use one independent, checksummed Zstd frame per row. A nonzero Zstd
//! dictionary ID distinguishes this format from the historical plain frame.
//! V1 is immutable: never re-train it from user data or replace its bytes.
use std::{cell::RefCell, io};
use zstd::bulk::{Compressor, Decompressor};
use zstd::zstd_safe;

mod v1;
use v1::V1;
const ID: u32 = 0xD531;
const LIMIT: usize = 65536;

#[derive(Default)]
pub struct Encoder {
    plain: Option<Compressor<'static>>,
    dictionary: Option<Compressor<'static>>,
    scratch: Vec<u8>,
}

// Reject already dense blocks, long passages, and non-CJK prefixes
// before paying for a second compression. Count UTF-8 lead bytes only.
fn candidate(text: &[u8], old: usize) -> bool {
    text.len() <= 768
        && old * 5 >= text.len() * 3
        && text
            .iter()
            .take(96)
            .filter(|&&b| (0xe4..=0xe9).contains(&b))
            .take(8)
            .count()
            == 8
}

impl Encoder {
    pub fn compress(&mut self, text: &str) -> io::Result<Vec<u8>> {
        let data = text.as_bytes();
        if !(128..=LIMIT).contains(&data.len()) {
            return Ok(Vec::new());
        }
        if self.plain.is_none() {
            self.plain = Some(Compressor::new(1)?);
        }
        let mut frame = self.plain.as_mut().unwrap().compress(data)?;
        let old = frame.len().min(data.len());
        // Compare the actual row payload, including its frame overhead.
        // No dependence on dictionary size, input order, or failure history.
        if candidate(data, old) {
            if let Ok(new) = self.trial(data) {
                if new.len() + 12 <= old && new.len() * 100 <= old * 94 {
                    frame.clear();
                    frame.extend_from_slice(new);
                }
            }
        }
        Ok(frame)
    }

    fn trial(&mut self, data: &[u8]) -> io::Result<&[u8]> {
        if self.dictionary.is_none() {
            // Share the precomputed character tables across write groups.
            // This contains only V1, never a document or compression context.
            static TABLE: std::sync::OnceLock<zstd::dict::EncoderDictionary<'static>> =
                std::sync::OnceLock::new();
            let table = TABLE.get_or_init(|| zstd::dict::EncoderDictionary::copy(V1, 1));
            let mut z = Compressor::with_prepared_dictionary(table)?;
            z.set_parameter(zstd_safe::CParameter::ChecksumFlag(true))?;
            self.dictionary = Some(z);
        }
        self.scratch.clear();
        self.scratch.reserve(zstd_safe::compress_bound(data.len()));
        self.dictionary
            .as_mut()
            .unwrap()
            .compress_to_buffer(data, &mut self.scratch)?;
        Ok(&self.scratch)
    }
}

pub fn encoded(frame: &[u8]) -> bool {
    frame.get(4).is_some_and(|f| f & 3 != 0) && frame.starts_with(&[0x28, 0xb5, 0x2f, 0xfd])
}

thread_local! {
    static DECODER: RefCell<Option<Decompressor<'static>>> = const { RefCell::new(None) };
}

fn frame_size(frame: &[u8]) -> Option<usize> {
    if frame.len() > LIMIT
        || !encoded(frame)
        || frame[4] & 4 == 0
        || zstd_safe::get_dict_id_from_frame(frame)?.get() != ID
        || zstd_safe::find_frame_compressed_size(frame).ok()? != frame.len()
    {
        return None;
    }
    let size = usize::try_from(zstd_safe::get_frame_content_size(frame).ok()??).ok()?;
    if !(128..=LIMIT).contains(&size) {
        return None;
    }
    Some(size)
}

fn with_decoder<T>(decode: impl FnOnce(&mut Decompressor<'static>) -> Option<T>) -> Option<T> {
    DECODER
        .try_with(|slot| {
            let mut decoder = slot.try_borrow_mut().ok()?;
            if decoder.is_none() {
                *decoder = Some(Decompressor::with_dictionary(V1).ok()?);
            }
            decode(decoder.as_mut()?)
        })
        .ok()?
}

/// Decode bytes directly into reusable storage. Only the returned prefix
/// is valid. As for a regular Zstd frame, callers validate UTF-8 before use.
pub fn restore_into(frame: &[u8], buffer: &mut [u8]) -> Option<usize> {
    let size = frame_size(frame)?;
    let out = buffer.get_mut(..size)?;
    let written = with_decoder(|d| d.decompress_to_buffer(frame, out).ok())?;
    (written == size).then_some(written)
}

pub fn restore(frame: &[u8]) -> Option<String> {
    let size = frame_size(frame)?;
    let raw = with_decoder(|d| d.decompress(frame, size).ok())?;
    if raw.len() != size {
        return None;
    }
    String::from_utf8(raw).ok()
}

#[cfg(test)]
mod checks;
