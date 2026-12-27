//! Standalone Win32 integration probe for the exact shutdown implementation used by Setup.
//! The only target is a self-launched, time-limited hidden host in a random directory.
//! No registry, real Perch class, user profile, installed binaries or desktop mutex.
#![allow(non_snake_case)]
#[cfg(windows)]
#[allow(dead_code)]
#[path = "../closing.rs"]
mod closing;
#[cfg(windows)]
mod probe {
    use super::closing::{native::close_verified, Instance};
    use anyhow::{anyhow, ensure, Result};
    use serde_json::json;
    use std::{
        env, fs,
        io::{copy, Write},
        os::windows::{fs::MetadataExt, process::CommandExt},
        path::{Path, PathBuf},
        process::{Child, Command, Stdio},
        thread,
        time::{Duration, Instant},
    };
    use windows::{
        core::{w, HSTRING, PCWSTR},
        Win32::{
            Foundation::*,
            System::{LibraryLoader::GetModuleHandleW, Threading::CREATE_NO_WINDOW},
            UI::WindowsAndMessaging::*,
        },
    };

    const SENTINEL: i32 = 73;
    const MARKER: &str = "Perch.installed";
    const EXE: &str = "Perch.exe";

    fn class_name(id: &str) -> Result<HSTRING> {
        ensure!(id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()));
        Ok(HSTRING::from(format!("Perch.Setup.IsolatedHost.{id}")))
    }

    // No inputs other than a fixed mode and the random suffix are accepted.
    unsafe extern "system" fn window_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    fn host(id: &str, accept: bool) -> Result<i32> {
        let class = class_name(id)?;
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let name = PCWSTR(class.as_ptr());
            ensure!(
                RegisterClassW(&WNDCLASSW {
                    lpszClassName: name,
                    lpfnWndProc: Some(window_proc),
                    hInstance: instance,
                    ..Default::default()
                }) != 0
            );
            let window = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                name,
                w!("Perch local diagnostic"),
                WINDOW_STYLE::default(),
                0,
                0,
                1,
                1,
                None,
                None,
                Some(instance),
                None,
            )?;
            ensure!(SetTimer(Some(window), 1, 30000, None) != 0);
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                if message.hwnd == window && message.message == WM_TIMER {
                    break;
                }
                if message.hwnd == window && message.message == WM_APP + 36 {
                    if accept {
                        return Ok(SENTINEL);
                    }
                    // Acknowledge receipt without exiting. Simulates unsaved work.
                    fs::File::create_new("notice")?.sync_all()?;
                    continue;
                }
                DispatchMessageW(&message);
            }
        }
        Ok(2)
    }

    #[derive(Default)]
    struct Metrics {
        stage: u32,
        graceful: bool,
        timeout: bool,
        stale_refused: bool,
        path_refused: bool,
        marker_refused: bool,
        force: bool,
        cleanup: bool,
        wait_ms: u64,
    }

    struct Local {
        id: String,
        dir: PathBuf,
    }
    impl Local {
        fn new() -> Result<Self> {
            let mut bits = [0u8; 16];
            getrandom::fill(&mut bits).map_err(|_| anyhow!("random"))?;
            let id = format!("{:032x}", u128::from_le_bytes(bits));
            let dir = env::current_dir()?.join(format!("pc-{id}"));
            fs::create_dir(&dir)?;
            Ok(Self { id, dir })
        }
        fn prepare(&self) -> Result<()> {
            let metadata = fs::symlink_metadata(&self.dir)?;
            ensure!(metadata.is_dir() && metadata.file_attributes() & 0x400 == 0);
            let mut input = fs::File::open(env::current_exe()?)?;
            let mut output = fs::File::create_new(self.dir.join(EXE))?;
            ensure!(copy(&mut input, &mut output)? == input.metadata()?.len());
            output.sync_all()?;
            Ok(())
        }
        fn clean(&self) -> bool {
            // Never recursively delete the working directory. Remove only our own files.
            for _ in 0..15 {
                let Some(m) = fs::symlink_metadata(&self.dir).ok() else {
                    return !self.dir.exists();
                };
                if !m.is_dir() || m.file_attributes() & 0x400 != 0 {
                    return false;
                }
                for f in ["notice", MARKER, EXE] {
                    let _ = fs::remove_file(self.dir.join(f));
                }
                if fs::remove_dir(&self.dir).is_ok() {
                    return true;
                }
                thread::sleep(Duration::from_millis(50));
            }
            false
        }
    }

    struct OwnedHost {
        child: Child,
        class: HSTRING,
    }
    impl OwnedHost {
        fn start(local: &Local, accept: bool) -> Result<Self> {
            let class = class_name(&local.id)?;
            let child = Command::new(local.dir.join(EXE))
                .current_dir(&local.dir)
                .args([if accept { "--accept" } else { "--hold" }, &local.id])
                .creation_flags(CREATE_NO_WINDOW.0)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            let mut this = OwnedHost { child, class };
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(6) {
                ensure!(this.child.try_wait()?.is_none());
                unsafe {
                    if let Ok(window) = FindWindowW(PCWSTR(this.class.as_ptr()), PCWSTR::null()) {
                        let mut owner = 0;
                        GetWindowThreadProcessId(window, Some(&mut owner));
                        if owner == this.child.id() {
                            return Ok(this);
                        }
                    }
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(anyhow!("host"))
        }
        fn request(&mut self, dir: &Path, ticket: Option<Instance>) -> Result<Option<Instance>> {
            ensure!(self.child.try_wait()?.is_none());
            close_verified(
                dir,
                ticket,
                PCWSTR(self.class.as_ptr()),
                Some(self.child.id()),
            )
        }
    }
    impl Drop for OwnedHost {
        fn drop(&mut self) {
            if matches!(self.child.try_wait(), Ok(None)) {
                // Kill only the process represented by the owned Child handle.
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }
    fn exercise(local: &Local, m: &mut Metrics) -> Result<()> {
        m.stage = 2;
        local.prepare()?;
        let mut good = OwnedHost::start(local, true)?;
        m.stage = 3;
        m.marker_refused =
            good.request(&local.dir, None).is_err() && good.child.try_wait()?.is_none();
        ensure!(m.marker_refused);
        fs::File::create_new(local.dir.join(MARKER))?.write_all(b"isolated probe")?;
        m.stage = 4;
        // A separate path with a valid marker and executable must be refused.
        let other = Local::new()?;
        let mismatch = (|| -> Result<bool> {
            other.prepare()?;
            fs::File::create_new(other.dir.join(MARKER))?;
            Ok(good.request(&other.dir, None).is_err() && good.child.try_wait()?.is_none())
        })();
        ensure!(other.clean());
        m.path_refused = mismatch?;
        ensure!(m.path_refused);
        m.stage = 5;
        m.graceful = good.request(&local.dir, None)?.is_none()
            && good.child.wait()?.code() == Some(SENTINEL);
        ensure!(m.graceful);
        m.stage = 6;
        let mut slow = OwnedHost::start(local, false)?;
        let t = Instant::now();
        let ticket = slow
            .request(&local.dir, None)?
            .ok_or_else(|| anyhow!("timeout"))?;
        m.wait_ms = t.elapsed().as_millis() as u64;
        m.timeout = m.wait_ms >= 7900
            && slow.child.try_wait()?.is_none()
            && local.dir.join("notice").is_file();
        ensure!(m.timeout);
        m.stage = 7;
        m.force = slow.request(&local.dir, Some(ticket))?.is_none()
            && slow.child.wait()?.code() == Some(1);
        ensure!(m.force);
        m.stage = 8;
        let mut replacement = OwnedHost::start(local, true)?;
        m.stale_refused = replacement.request(&local.dir, Some(ticket)).is_err()
            && replacement.child.try_wait()?.is_none()
            && replacement.request(&local.dir, None)?.is_none()
            && replacement.child.wait()?.code() == Some(SENTINEL);
        ensure!(m.stale_refused);
        m.stage = 9;
        Ok(())
    }

    pub fn run() -> i32 {
        let args: Vec<_> = env::args_os().skip(1).collect();
        if args.len() == 2 && (args[0] == "--accept" || args[0] == "--hold") {
            return host(&args[1].to_string_lossy(), args[0] == "--accept").unwrap_or(2);
        }
        let t = Instant::now();
        let mut m = Metrics {
            stage: 1,
            ..Default::default()
        };
        if args.is_empty() {
            if let Ok(local) = Local::new() {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    exercise(&local, &mut m)
                }));
                m.cleanup = local.clean();
                if matches!(r, Ok(Ok(()))) && m.cleanup {
                    m.stage = 10;
                }
            }
        }
        let ok = m.stage == 10;
        println!(
            "{}",
            json!({"ok":ok,"stage":m.stage,"graceful":m.graceful,
            "timeout":m.timeout,"stale_refused":m.stale_refused,"path_refused":m.path_refused,
            "marker_refused":m.marker_refused,"force":m.force,"cleanup":m.cleanup,
            "wait_ms":m.wait_ms,"elapsed_ms":t.elapsed().as_millis() as u64})
        );
        if ok {
            0
        } else {
            1
        }
    }
}

#[cfg(windows)]
fn main() {
    std::panic::set_hook(Box::new(|_| {}));
    std::process::exit(probe::run());
}
#[cfg(not(windows))]
fn main() {
    std::process::exit(2);
}
