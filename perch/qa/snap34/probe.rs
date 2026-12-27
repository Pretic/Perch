#![allow(dead_code)]
use std::{
    hint::black_box,
    io::{self, Read},
    time::Instant,
};
#[path = "../../../crates/capture/src/selection.rs"]
mod selection;
#[path = "../../../crates/capture/src/snap.rs"]
mod snap;
fn valid_dimensions(w: usize, h: usize) -> bool {
    (1..=8192).contains(&w) && (1..=16000).contains(&h) && w * h <= 16_000_000
}
fn main() {
    let args: Vec<usize> = std::env::args()
        .skip(1)
        .map(|s| s.parse().unwrap())
        .collect();
    let (w, h, n) = (args[0], args[1], args[2]);
    let mut data = Vec::new();
    io::stdin().read_to_end(&mut data).unwrap();
    assert!(n >= 1 && valid_dimensions(w, h));
    assert_eq!(data.len(), w * h * 4);
    let mut samples = Vec::new();
    let mut out = Vec::new();
    for _ in 0..n {
        let start = Instant::now();
        let panels = black_box(snap::panels(black_box(&data), w, h));
        samples.push(start.elapsed().as_micros() as usize);
        out = panels;
    }
    // A fourth argument is the DPI of a tightly cropped test palette.
    // The real host obtains this outer rectangle from DWM before selection.
    if let Some(&dpi) = args.get(3) {
        let frame = selection::Rect(0, 0, w as i32, h as i32);
        let mut scene = snap::Targets::new(out);
        scene.window(frame, [], None, dpi as u32, true);
        let mut checks = 0u64;
        let mut cycles = 0u64;
        let mut has_child = 0u64;
        let mut wheel = snap::Wheel::default();
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let pt = (x, y);
                assert_eq!(wheel.current(&scene, pt), Some(frame));
                checks += 1;
                if x % 20 == 0 && y % 20 == 0 {
                    let mut count = 0;
                    for rect in scene.choices(pt) {
                        assert_eq!(wheel.current(&scene, pt), Some(rect));
                        wheel.turn(&scene, pt, 120);
                        count += 1;
                    }
                    assert_eq!(wheel.current(&scene, pt), Some(frame));
                    cycles += 1;
                    has_child += u64::from(count > 1);
                    wheel = snap::Wheel::default();
                }
            }
        }
        println!(r#"{{"whole":{checks},"cycles":{cycles},"withInner":{has_child}}}"#);
        return;
    }
    let rects = out
        .into_iter()
        .map(|selection::Rect(l, t, r, b)| [l, t, r, b])
        .collect::<Vec<_>>();
    println!(r#"{{"us":{:?},"rects":{:?}}}"#, samples, rects);
}
