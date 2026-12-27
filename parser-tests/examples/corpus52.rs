//! Parse an opt-in directory of public fixtures. Never emit text or paths.
//! Pass filenames in a stable order to compare a second binary, one file per invocation.
use std::path::PathBuf;
fn main() {
    for name in std::env::args_os().skip(1) {
        let path = PathBuf::from(name);
        match perch_document::parse(&path) {
            Ok(chunks) => {
                let mut sampled = Vec::new();
                let status = perch_document::stream_sample(&path, &mut |loc, text| {
                    sampled.push((loc, text));
                    Ok(())
                });
                let chars: usize = chunks.iter().map(|(_, t)| t.chars().count()).sum();
                let same = status.is_ok() && sampled == chunks;
                println!("ok {} {} {}", chunks.len(), chars, same);
            }
            Err(_) => println!("failed"),
        }
    }
}

