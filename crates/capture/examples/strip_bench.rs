//! cargo run --locked --release -p perch-capture --example strip_bench
//! Times only the BGRA → opaque RGBA/base64 bridge. No screen access, window,
//! JSON serialization, disk I/O, clipboard access or external benchmark crate.
use anyhow::{ensure, Result};
use std::{hint::black_box, time::Instant};

const W: usize = 3840;
const H: usize = 2160;
const RUNS: usize = 20;

fn encode(frame: &[u8]) -> Result<usize> {
    let mut bytes = 0;
    let mut y = 0;
    while y < H {
        let strip = perch_capture::strip(W, H, frame, y)?;
        ensure!((1..=H - y).contains(&strip.rows), "invalid strip height");
        y += strip.rows;
        bytes += black_box(&strip.data).len();
    }
    Ok(bytes)
}

fn main() -> Result<()> {
    let frame: Vec<u8> = (0..W * H * 4)
        .map(|i| (i.wrapping_mul(10983) >> 8) as u8)
        .collect();
    let expected = encode(&frame)?;
    ensure!(
        expected == (W * H * 4).div_ceil(3) * 4,
        "wrong output length for 4K frame"
    );
    let mut micros = [0u128; RUNS];
    for elapsed in &mut micros {
        let start = Instant::now();
        let bytes = encode(black_box(&frame))?;
        *elapsed = start.elapsed().as_micros();
        ensure!(bytes == expected, "inconsistent frame length");
    }
    micros.sort_unstable();
    let median = (micros[RUNS / 2 - 1] + micros[RUNS / 2]) / 2;
    println!(
        "BGRA to RGBA/base64 {W}x{H}, {expected} bytes, {RUNS} runs, median {median} us, p95 {} us",
        micros[(RUNS * 95).div_ceil(100) - 1]
    );
    Ok(())
}
