//! Deterministic stress case for the 125% scale Chromium page in qa/capture_scroll.py.
//! Input is the reference BGRA image with exactly one fixed header and footer.
use perch_capture::LiveStitch;
use std::io::Read;
use std::time::Instant;
fn main() {
    let w = 1000;
    let h = 800;
    let mut sheet = vec![0u8; 4100 * w * 4];
    std::io::stdin().read_exact(&mut sheet).unwrap();
    let frame = |y: usize| {
        let mut pixels = sheet[y * w * 4..(y + h) * w * 4].to_owned();
        pixels[..80 * w * 4].copy_from_slice(&sheet[..80 * w * 4]);
        pixels[750 * w * 4..].copy_from_slice(&sheet[4050 * w * 4..]);
        for r in 0..h {
            let v = if (r..r + 70).contains(&(y * 700 / 3300)) {
                101
            } else {
                244
            };
            pixels[((r + 1) * w - 10) * 4..(r + 1) * w * 4].fill(v);
        }
        pixels
    };
    let mut state = 127u32;
    let mut dur = Vec::new();
    let mut rejected = 0;
    let mut wrong = 0;
    let mut total = 0;
    for _ in 0..40 {
        let mut s = LiveStitch::take_frame(w, h, &mut frame(0)).unwrap();
        let mut y = 0usize;
        for t in 0..100 {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let offset = match t % 5 {
                0 => state as usize % 25 + 1,
                1 => state as usize % 120 + 10,
                2 => state as usize % 190 + 60,
                3 => state as usize % 350 + 120,
                _ => state as usize % 100 + 20,
            };
            let next = if t % 5 == 4 {
                y.saturating_sub(offset)
            } else {
                y + offset
            };
            if next > 3300 {
                break;
            }
            let px = frame(next);
            let at = Instant::now();
            let result = s.track_frame(&px);
            dur.push(at.elapsed().as_micros());
            total += 1;
            if result.is_err() {
                rejected += 1;
                println!("rejected at y={y} next={next}");
                continue;
            }
            if s.height() != next + h {
                wrong += 1;
                println!("wrong at y={y} next={next} result={:?}", result);
                break;
            }
            y = next;
            if !s
                .pixels()
                .chunks_exact(w * 4)
                .skip(80)
                .take(y + h - 130)
                .zip(sheet.chunks_exact(w * 4).skip(80))
                .all(|(l, r)| l[..(w - 10) * 4] == r[..(w - 10) * 4])
            {
                wrong += 1;
                println!("bad seam at y={y}");
                break;
            }
        }
    }
    dur.sort_unstable();
    println!("frames {total}, rejected {rejected}, misaligned {wrong}, latency in us p50={} p95={} p99={}",dur[total/2],dur[total*95/100],dur[total*99/100]);
    assert_eq!((total, rejected, wrong), (1432, 0, 0));
    let mut bad = 0;
    let mut total = 0;
    for i in 0..180 {
        let y = (i * 79) % 1410;
        let next = y + 680 + (i * 101) % 1200;
        let mut s = LiveStitch::take_frame(w, h, &mut frame(y)).unwrap();
        let result = s.track_frame(&frame(next));
        if matches!(result,Ok(d) if d!=0) {
            bad += 1;
            println!("false {y} -> {next}: {result:?}");
        }
        total += 1;
    }
    println!("nonoverlap total {total} wrong {bad}");
    assert_eq!(bad, 0);
}
