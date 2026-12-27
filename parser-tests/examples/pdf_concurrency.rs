//! Offline integration gate. Place the platform PDFium library in runtime/
//! next to this example, then run it with a synthetic multipage PDF with
//! text on every page. It verifies that a slow consumer does not stall a
//! simultaneous PDF operation. Never print document text or the file name.
use perch_document::{pdf_count, pdf_page, stream};
use std::{env, path::PathBuf, sync::mpsc, thread, time::Duration};

fn main() {
    let path = PathBuf::from(env::args_os().nth(1).expect("synthetic PDF fixture"));
    let pages = pdf_count(&path).unwrap();
    assert!(pages >= 5);
    let (start_tx, start_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let other = path.clone();
    let worker = thread::spawn(move || {
        start_rx.recv().unwrap();
        let frame = pdf_page(&other, pages).unwrap();
        assert_eq!(frame.pixels.len(), frame.width * frame.height * 4);
        done_tx.send(frame.total).unwrap();
    });
    let mut overlap = false;
    let mut callbacks = 0;
    stream(&path, &mut |_, _| {
        if callbacks == 0 {
            start_tx.send(()).unwrap();
            overlap = done_rx.recv_timeout(Duration::from_secs(2)) == Ok(pages);
        }
        callbacks += 1;
        Ok(())
    })
    .unwrap();
    worker.join().unwrap();
    assert!(overlap, "PDF preview blocked behind extraction callback");
    assert!(callbacks >= pages);
    // Direct re-entry would deadlock without the preceding lock fix.
    let mut reentry = 0;
    stream(&path, &mut |_, _| {
        if reentry < 5 {
            assert_eq!(pdf_count(&path).unwrap(), pages);
            reentry += 1;
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(reentry, 5);
    let mut readers = Vec::new();
    for _ in 0..4 {
        let p = path.clone();
        readers.push(thread::spawn(move || {
            for _ in 0..8 {
                let mut count = 0;
                stream(&p, &mut |_, _| {
                    count += 1;
                    Ok(())
                })
                .unwrap();
                assert_eq!(count, callbacks);
            }
        }));
    }
    for reader in readers {
        reader.join().unwrap()
    }
    println!("PDF pages={pages} callbacks={callbacks} reentry={reentry} concurrent_passes=32");
}
