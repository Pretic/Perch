//! Repeatable typeahead benchmark. Use only the paused names16 synthetic catalog.
use super::*;

#[test]
#[ignore = "requires PERCH_FIXTURE36 with a generated million-name catalog"]
fn typeahead36() -> Result<()> {
    let path = PathBuf::from(std::env::var("PERCH_FIXTURE36")?);
    ensure!(path.join("synthetic36").is_file(), "missing test marker");
    let app = App::start(path)?;
    let run = (|| -> Result<()> {
        let request = |q: &str| json!({"op":"search","mode":"file","q":q,"limit":5});
        let fresh = || -> Result<()> {
            let row = app.request(request("A105310"))?;
            ensure!(
                row["total"] == 1,
                "unexpected sentinel count {}",
                row["total"]
            );
            Ok(())
        };
        fresh()?;
        for title in ["技术", "专家 审", "dm:9999d"] {
            let complete = app.request(request(title))?;
            let mut elapsed = Vec::new();
            let mut stale = 0;
            for i in 0..12 {
                let popup = i % 2 == 0;
                let window = if popup { &app.quick_scans } else { &app.scans };
                let token = window.reserve();
                let mut job = request(title);
                job["_popup"] = json!(popup);
                job["_token"] = json!(token);
                let (out, time) = thread::scope(|s| {
                    let (send, recv) = std::sync::mpsc::sync_channel(0);
                    let cancel = s.spawn(move || {
                        recv.recv().unwrap();
                        thread::sleep(Duration::from_millis(6));
                        window.reserve();
                    });
                    send.send(()).unwrap();
                    let start = Instant::now();
                    let result = app.request(job);
                    let time = start.elapsed().as_micros();
                    cancel.join().unwrap();
                    (result, time)
                });
                elapsed.push(time);
                match out {
                    Ok(page) => {
                        ensure!(page["total"] == complete["total"]);
                        stale += 1;
                    }
                    Err(e) => ensure!(e.to_string().contains("已被新查询替代"), "{e}"),
                }
            }
            elapsed.sort();
            println!(
                "typeahead36 q={title:?} hits={} returned={stale} us={elapsed:?}",
                complete["total"]
            );
            if std::env::var_os("PERCH_EXPECT_CANCEL").is_some() {
                assert_eq!(stale, 0);
            }
            fresh()?;
            let token = app.quick_scans.reserve();
            app.scans.reserve();
            let mut other = request(title);
            other["_popup"] = json!(true);
            other["_token"] = json!(token);
            let page = app.request(other)?;
            assert_eq!(page["total"], complete["total"]);
        }
        Ok(())
    })();
    app.shutdown();
    run
}
