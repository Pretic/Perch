use super::*;

#[cfg(windows)]
pub(super) fn snapshot() -> Value {
    use windows::Win32::{Foundation::FILETIME, System::Threading::*};
    #[link(name = "kernel32")]
    extern "system" {
        fn K32GetProcessMemoryInfo(h: *mut std::ffi::c_void, buf: *mut usize, len: u32) -> i32;
    }
    unsafe {
        let h = GetCurrentProcess();
        let (mut c, mut e, mut k, mut u) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        let ticks = |v: FILETIME| (u64::from(v.dwHighDateTime) << 32) | u64::from(v.dwLowDateTime);
        let time_ok = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u).is_ok();
        let mut handles = 0;
        let handle_ok = GetProcessHandleCount(h, &mut handles).is_ok();
        // PROCESS_MEMORY_COUNTERS on x64 starts with two u32, then eight SIZE_T fields.
        let mut mem = [0usize; 9];
        let bytes = std::mem::size_of_val(&mem) as u32;
        let mem_ok = K32GetProcessMemoryInfo(h.0, mem.as_mut_ptr(), bytes) != 0;
        json!({"cpu_ms":(ticks(k)+ticks(u))/10000,"handles":handles,"working_kib":mem[2]/1024,
       "peak_kib":mem[1]/1024,"sampled":time_ok&&handle_ok&&mem_ok})
    }
}
#[cfg(not(windows))]
pub(super) fn snapshot() -> Value {
    let s = fs::read_to_string("/proc/self/status").unwrap_or_default();
    let val = |key: &str| {
        s.lines()
            .find(|l| l.starts_with(key))
            .and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok())
            .unwrap_or(0)
    };
    json!({"working_kib":val("VmRSS:"),"peak_kib":val("VmHWM:"),"threads":val("Threads:")})
}

#[cfg(windows)]
pub(super) fn space(root: &Path) -> Result<bool> {
    use windows::{core::HSTRING, Win32::Storage::FileSystem::GetDiskFreeSpaceExW};
    let mut bytes = 0;
    unsafe {
        GetDiskFreeSpaceExW(
            &HSTRING::from(root.as_os_str()),
            Some(&mut bytes),
            None,
            None,
        )?;
    }
    Ok(bytes > 1536 * 1024 * 1024)
}
#[cfg(not(windows))]
pub(super) fn space(_: &Path) -> Result<bool> {
    Ok(true)
}

#[cfg(windows)]
pub(super) fn close_test(root: &Path) -> Result<Value> {
    use std::io::Read;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    let data = include_bytes!(concat!(env!("OUT_DIR"), "/field-probe.bin"));
    ensure!(data.starts_with(b"MZ"), "missing probe");
    let exe = root.join("Perch-Close-Probe.exe");
    {
        let mut f = fs::File::create_new(&exe)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    let mut pinned = fs::OpenOptions::new().read(true).share_mode(1).open(&exe)?;
    let mut verify = Vec::new();
    pinned.read_to_end(&mut verify)?;
    ensure!(verify == data, "probe changed");
    let mut child = Command::new(&exe)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .spawn()?;
    let start = Instant::now();
    let code = loop {
        if let Some(status) = child.try_wait()? {
            break status.success();
        }
        if start.elapsed() > Duration::from_secs(65) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("timeout");
        }
        thread::sleep(Duration::from_millis(80));
    };
    let v: Value = serde_json::from_reader(child.stdout.take().context("pipe")?.take(4096))?;
    let mut out = json!({});
    for k in [
        "ok",
        "graceful",
        "timeout",
        "stale_refused",
        "path_refused",
        "marker_refused",
        "force",
        "cleanup",
    ] {
        out[k] = json!(v[k].as_bool().unwrap_or(false));
    }
    for k in ["elapsed_ms", "wait_ms", "stage"] {
        out[k] = json!(v[k].as_u64().unwrap_or(0));
    }
    out["ok"] = json!(code && out["ok"] == true);
    Ok(out)
}
#[cfg(windows)]
pub(super) fn finish(msg: &str) {
    use windows::{
        core::{w, HSTRING},
        Win32::UI::WindowsAndMessaging::*,
    };
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(msg),
            w!("Perch · 本机测试"),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}
#[cfg(not(windows))]
pub(super) fn finish(msg: &str) {
    println!("{msg}");
}
