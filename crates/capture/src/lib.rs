//! Portable screenshot engine. Host applications supply tightly packed,
//! top-down, opaque BGRA frames and own their native capture/UI resources.
//! No window handles, filesystem access or clipboard calls enter this crate.
#![forbid(unsafe_code)]

mod codec;
pub mod ink;
pub mod selection;
pub mod snap;
mod stitch;
mod thumbnail;
pub use thumbnail::Thumbnail;

pub use codec::{strip, Destination, Export, Strip};
pub use stitch::{LiveStitch, Stitch};

const MAX_WIDTH: usize = 8192;
const MAX_HEIGHT: usize = 16_000;
const MAX_PIXELS: usize = 16_000_000;

/// Check dimensions before allocating any frame in a platform adapter.
pub fn valid_dimensions(w: usize, h: usize) -> bool {
    (1..=MAX_WIDTH).contains(&w) && (1..=MAX_HEIGHT).contains(&h) && w * h <= MAX_PIXELS
}

/// A valid single capture may still be too small for reliable stitching.
pub fn scrollable(w: usize, h: usize) -> bool {
    w >= 64 && h >= 96 && valid_dimensions(w, h)
}
