use perch_capture::LiveStitch;
use std::io::{Read, Write};
fn main() -> anyhow::Result<()> {
    let mut input = std::io::stdin().lock();
    let args = std::env::args()
        .skip(1)
        .map(|v| v.parse::<usize>())
        .collect::<Result<Vec<_>, _>>()?;
    let [w, h, n]: [usize; 3] = args
        .try_into()
        .map_err(|_| anyhow::anyhow!("expected width height frame_count"))?;
    anyhow::ensure!(perch_capture::scrollable(w, h) && n > 0, "bad fixture size");
    let mut read = || -> std::io::Result<Vec<u8>> {
        let mut b = vec![0; w * h * 4];
        input.read_exact(&mut b)?;
        Ok(b)
    };
    let mut s = LiveStitch::take_frame(w, h, &mut read()?)?;
    for i in 1..n {
        let rows = s
            .track_frame(&read()?)
            .map_err(|e| anyhow::anyhow!("step {i} at {} px: {e}", s.height()))?;
        assert_ne!(rows, 0);
    }
    std::io::stdout().write_all(&s.finish())?;
    Ok(())
}
