use super::*;
pub(crate) use perch_index::scheduling::Foreground;
pub(crate) use perch_platform::LowIo;
impl App {
    pub(crate) fn yield_index(&self) -> bool {
        self.searching.load(SeqCst) != 0 || self.foreground.should_yield()
    }
}

mod window;
mod pacing;
pub(crate) use pacing::{Pacing, Progress};
pub(crate) use window::Window;
mod policy;
use policy::{Controller, Plan, Sample};

/// No process names, foreground captions, or personal file paths are needed.
/// Sampling piggybacks on the scanner and existing work/status requests.
#[derive(Default)]
pub(crate) struct Governor(Mutex<Controller>);

#[cfg(windows)]
fn system_sample() -> Sample {
    use windows::Win32::{
        Foundation::FILETIME,
        System::{
            Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
            SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::{GetActiveProcessorGroupCount, GetSystemTimes},
        },
    };
    fn ticks(f: FILETIME) -> u64 {
        (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime)
    }
    let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    let mut memory = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    let mut power = SYSTEM_POWER_STATUS::default();
    // SAFETY: writable, initialized outputs are stack locals, correctly sized
    // for each synchronous API. GetSystemTimes describes one processor group
    // on multi-group hosts; do not present that as machine-wide utilization.
    let (cpu_ok, mem_ok, power_ok) = unsafe {
        (
            GetActiveProcessorGroupCount() == 1
                && GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).is_ok(),
            GlobalMemoryStatusEx(&mut memory).is_ok(),
            GetSystemPowerStatus(&mut power).is_ok(),
        )
    };
    Sample {
        ticks: if cpu_ok {
            ticks(kernel).checked_add(ticks(user)).map(|total| (ticks(idle), total))
        } else {
            None
        },
        available_mb: mem_ok.then_some(memory.ullAvailPhys / (1024 * 1024)),
        battery: (power_ok && power.ACLineStatus <= 1).then_some(power.ACLineStatus == 0),
        saver: power_ok && power.SystemStatusFlag == 1,
        logical: thread::available_parallelism().map_or(1, usize::from),
    }
}

#[cfg(not(windows))]
fn system_sample() -> Sample {
    Sample {
        logical: thread::available_parallelism().map_or(1, usize::from),
        ..Default::default()
    }
}

impl App {
    fn load_plan(&self) -> (bool, Plan, Sample, Option<u32>) {
        let (auto, manual) = {
            let s = self.settings.lock().unwrap();
            (s.adaptive_threads, s.threads)
        };
        let mut c = self.governor.0.lock().unwrap();
        c.update(Instant::now(), system_sample);
        let plan = if auto {
            c.plan(self.searching.load(SeqCst) > 0)
        } else {
            Plan::manual(manual)
        };
        (auto, plan, c.sample, c.cpu)
    }

    pub(crate) fn embedding_threads(&self) -> usize {
        self.load_plan().1.embedding
    }

    pub(crate) fn load_snapshot(&self) -> Value {
        let (auto, plan, sample, cpu) = self.load_plan();
        json!({
            "adaptive": auto, "cpu": cpu, "availableMb": sample.available_mb,
            "battery": sample.battery == Some(true),
            "delayMs": plan.delay_ms, "batch": plan.batch, "embedding": plan.embedding,
        })
    }

    pub(crate) fn poll_load(&self, settings: &Settings) {
        if settings.adaptive_threads {
            self.governor.0.lock().unwrap().update(Instant::now(), system_sample);
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_limits_survive_and_new_profiles_adapt() -> Result<()> {
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        assert!(store::pref::<Settings>(&db, "settings")?.adaptive_threads);
        for n in 1..=6 {
            store::set(&db, "settings", &json!({"threads":n}))?;
            let (old, _) = preferences::restore(&db)?;
            assert!(!old.adaptive_threads);
            assert_eq!(old.threads, n);
            let mut new = old;
            new.adaptive_threads = true;
            store::set(&db, "settings", &new)?;
            assert!(store::pref::<Settings>(&db, "settings")?.adaptive_threads);
        }
        Ok(())
    }

    #[test]
    fn concurrent_callers_preserve_manual_plan_and_snapshot_schema() -> Result<()> {
        struct Temp(PathBuf);
        impl Drop for Temp {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let id = getrandom::u64().map_err(|e| anyhow::anyhow!("{e}"))?;
        let dir = Temp(std::env::temp_dir().join(format!("perch-load-{id:016x}")));
        fs::create_dir(&dir.0)?;
        let (app, _rx) = App::open_at(dir.0.clone(), false)?;
        let expected = ["adaptive","cpu","availableMb","battery","delayMs","batch","embedding"];
        let snapshot = app.load_snapshot();
        let keys = snapshot.as_object().unwrap();
        assert_eq!(keys.len(), expected.len());
        assert!(expected.iter().all(|k| keys.contains_key(*k)));
        assert_eq!(snapshot["adaptive"], true);
        {
            let mut s = app.settings.lock().unwrap();
            s.adaptive_threads = false;
            s.threads = 7;
        }
        thread::scope(|workers| {
            for _ in 0..8 {
                workers.spawn(|| {
                    for _ in 0..1000 {
                        assert_eq!(app.load_snapshot()["batch"], 64);
                        assert_eq!(app.embedding_threads(), 7);
                        let work = Window::default().next(&app);
                        assert_eq!(work.files, 64);
                        assert!(work.rest.is_zero());
                    }
                });
            }
        });
        assert_eq!(app.load_snapshot()["adaptive"], false);
        app.shutdown();
        Ok(())
    }
}

