use anyhow::{Context, Result};
use std::path::PathBuf;
const RUN_KEY: windows::core::PCWSTR =
    windows::core::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
fn login_entry(installed: bool) -> windows::core::PCWSTR {
    if installed {
        windows::core::w!("Perch.Desktop")
    } else {
        windows::core::w!("Perch.Portable")
    }
}

fn launch_command() -> Result<String> {
    Ok(format!("\"{}\" --tray", std::env::current_exe()?.display()))
}

fn run_entry_matches(entry: windows::core::PCWSTR) -> bool {
    use windows::Win32::System::Registry::*;
    let Ok(expected) = launch_command() else {
        return false;
    };
    let mut value = vec![0u16; expected.encode_utf16().count() + 1];
    let mut bytes = (value.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            entry,
            RRF_RT_REG_SZ,
            None,
            Some(value.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    status.is_ok()
        && bytes as usize == value.len() * 2
        && String::from_utf16_lossy(&value[..value.len() - 1]).eq_ignore_ascii_case(&expected)
}

pub fn startup(on: bool, installed: bool) -> Result<()> {
    use windows::{core::HSTRING, Win32::System::Registry::*};
    let name = login_entry(installed);
    if !on && !run_entry_matches(name) {
        return Ok(());
    }
    let command = launch_command()?;
    unsafe {
        let mut k = HKEY::default();
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            Some(0),
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut k,
            None,
        )
        .ok()?;
        let r = if on {
            let bytes: Vec<u8> = HSTRING::from(command)
                .iter()
                .copied()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect();
            RegSetValueExW(k, name, Some(0), REG_SZ, Some(&bytes))
        } else {
            RegDeleteValueW(k, name)
        };
        let _ = RegCloseKey(k);
        if on || r.0 != 2 {
            r.ok()?;
        }
    }
    Ok(())
}

pub fn startup_enabled(installed: bool) -> bool {
    run_entry_matches(login_entry(installed))
}
pub fn profile_root() -> Result<PathBuf> {
    Ok(std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .context("无法访问本地应用数据目录")?
        .join("Perch")
        .join("Local"))
}

pub const HOST: &str = "windows";
pub fn on_battery() -> bool {
    unsafe {
        use windows::Win32::System::Power::*;
        let mut s = SYSTEM_POWER_STATUS::default();
        GetSystemPowerStatus(&mut s).is_ok() && s.ACLineStatus == 0
    }
}
pub fn hidden(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    m.file_attributes() & (2 | 4 | 1024 | 4096 | 0x40000 | 0x400000) != 0
}
pub fn background_thread() {
    unsafe {
        use windows::Win32::System::Threading::*;
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

// Enter background I/O and CPU scheduling only during off-lock document reads.
// In particular never lower priority while sharing a SQLite write transaction.
pub struct LowIo(bool);
impl LowIo {
    pub fn enter() -> Self {
        unsafe {
            use windows::Win32::System::Threading::*;
            return Self(
                SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN).is_ok(),
            );
        }
    }
}
impl Drop for LowIo {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                use windows::Win32::System::Threading::*;
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_END);
            }
        }
    }
}
