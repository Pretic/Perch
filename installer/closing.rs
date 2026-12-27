//! Shutdown is scoped to the identified, registered desktop host. The WebView
//! can request an action but never provides process IDs, executable paths or time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Instance {
    pid: u32,
    created: u64,
    window: usize,
}

#[derive(Debug, Eq, PartialEq)]
enum Action {
    RequestExit,
    Terminate,
    Refuse,
}

fn action(
    now: Instance,
    timed_out: Option<Instance>,
    installed: bool,
    same_owner: bool,
    same_session: bool,
    same_path: bool,
) -> Action {
    if !(installed && same_owner && same_session && same_path)
        || now.pid == 0
        || now.created == 0
        || now.window == 0
    {
        return Action::Refuse;
    }
    match timed_out {
        None => Action::RequestExit,
        Some(old) if old == now => Action::Terminate,
        _ => Action::Refuse,
    }
}

#[cfg(windows)]
pub mod native {
    use super::*;
    use anyhow::{bail, ensure, Context, Result};
    use std::{
        ffi::OsString,
        os::windows::{ffi::OsStringExt, fs::MetadataExt},
        path::Path,
    };
    use windows::{
        core::{w, Owned, PCWSTR, PWSTR},
        Win32::{Foundation::*, Security::*, System::Threading::*, UI::WindowsAndMessaging::*},
    };
    const HOST_EXIT: u32 = WM_APP + 36; // Same as the tray's Exit command in shell.rs.
    const UNVERIFIED: &str =
        "未能确认正在运行的是本次安装的 Perch。请检查便携版或其他会话，稍后再试。";

    pub fn running() -> bool {
        unsafe { FindWindowW(w!("Perch.Desktop.Host"), PCWSTR::null()).is_ok() }
    }

    unsafe fn token(process: HANDLE) -> Result<Owned<HANDLE>> {
        let mut h = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut h)?;
        Ok(Owned::new(h))
    }

    unsafe fn session(h: HANDLE) -> Result<u32> {
        let mut id = 0u32;
        let mut len = 0;
        GetTokenInformation(
            h,
            TokenSessionId,
            Some(std::ptr::addr_of_mut!(id).cast()),
            4,
            &mut len,
        )?;
        ensure!(len == 4, UNVERIFIED);
        Ok(id)
    }

    // TOKEN_USER contains a pointer into the caller's buffer. Keep both
    // pointer-aligned buffers live and stationary until EqualSid has returned.
    unsafe fn same_user(a: HANDLE, b: HANDLE) -> Result<bool> {
        let mut users = [[0usize; 64]; 2];
        for (h, buf) in [a, b].into_iter().zip(&mut users) {
            let mut len = 0;
            GetTokenInformation(
                h,
                TokenUser,
                Some(buf.as_mut_ptr().cast()),
                std::mem::size_of_val(buf) as u32,
                &mut len,
            )?;
            ensure!(
                len as usize >= std::mem::size_of::<TOKEN_USER>(),
                UNVERIFIED
            );
        }
        let one = &*users[0].as_ptr().cast::<TOKEN_USER>();
        let two = &*users[1].as_ptr().cast::<TOKEN_USER>();
        Ok(EqualSid(one.User.Sid, two.User.Sid).is_ok())
    }

    pub fn close(dir: &Path, ticket: Option<Instance>) -> Result<Option<Instance>> {
        close_verified(dir, ticket, w!("Perch.Desktop.Host"), None)
    }

    // The local self-test passes a private class AND the ID of its own child.
    // Neither identifier can be supplied from the installer's WebView.
    pub(crate) fn close_verified(
        dir: &Path,
        ticket: Option<Instance>,
        class: PCWSTR,
        required_pid: Option<u32>,
    ) -> Result<Option<Instance>> {
        for name in ["Perch.installed", "Perch.exe"] {
            let m = std::fs::symlink_metadata(dir.join(name)).context(UNVERIFIED)?;
            ensure!(m.is_file() && m.file_attributes() & 0x400 == 0, UNVERIFIED);
        }
        unsafe {
            let window = FindWindowW(class, PCWSTR::null()).context(UNVERIFIED)?;
            let mut pid = 0;
            GetWindowThreadProcessId(window, Some(&mut pid));
            ensure!(
                pid != 0
                    && pid != GetCurrentProcessId()
                    && required_pid.is_none_or(|wanted| wanted == pid)
                    && ticket.is_none_or(|old| old.pid == pid && old.window == window.0 as usize),
                UNVERIFIED
            );
            let mut access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
            if ticket.is_some() {
                access |= PROCESS_TERMINATE;
            }
            let process = Owned::new(
                OpenProcess(access, false, pid)
                    .context("无法访问当前 Perch 进程，请检查运行权限。")?,
            );
            let mut name = vec![0u16; 32768];
            let mut len = name.len() as u32;
            QueryFullProcessImageNameW(
                *process,
                PROCESS_NAME_FORMAT(0),
                PWSTR(name.as_mut_ptr()),
                &mut len,
            )?;
            let image = OsString::from_wide(&name[..len as usize]);
            let (mut start, mut end, mut kernel, mut user) = Default::default();
            GetProcessTimes(*process, &mut start, &mut end, &mut kernel, &mut user)?;
            let now = Instance {
                pid,
                window: window.0 as usize,
                created: (u64::from(start.dwHighDateTime) << 32) | u64::from(start.dwLowDateTime),
            };
            let me = token(GetCurrentProcess())?;
            let target = token(*process)?;
            let which = action(
                now,
                ticket,
                true,
                same_user(*me, *target)?,
                session(*me)? == session(*target)?,
                image.eq_ignore_ascii_case(dir.join("Perch.exe").as_os_str()),
            );
            let mut owner = 0;
            GetWindowThreadProcessId(window, Some(&mut owner));
            ensure!(owner == pid, UNVERIFIED);
            ensure!(which != Action::Refuse, UNVERIFIED);
            match WaitForSingleObject(*process, 0) {
                WAIT_OBJECT_0 => return Ok(None),
                WAIT_TIMEOUT => (),
                _ => bail!("无法确认原程序的运行状态，请重试。"),
            }
            match which {
                Action::RequestExit => {
                    if let Err(e) = PostMessageW(Some(window), HOST_EXIT, WPARAM(0), LPARAM(0)) {
                        ensure!(
                            e.code() == ERROR_NOT_ENOUGH_QUOTA.to_hresult(),
                            "无法通知 Perch 退出，请检查运行权限后重试。"
                        );
                    }
                }
                Action::Terminate => {
                    if let Err(e) = TerminateProcess(*process, 1) {
                        if WaitForSingleObject(*process, 0) != WAIT_OBJECT_0 {
                            return Err(e).context("未能关闭 Perch。");
                        }
                    }
                }
                Action::Refuse => bail!(UNVERIFIED),
            }
            match WaitForSingleObject(*process, 8000) {
                WAIT_OBJECT_0 => Ok(None),
                WAIT_TIMEOUT if ticket.is_none() => Ok(Some(now)),
                _ => bail!("Perch 尚未完全退出，本次安装已暂停。请稍后重试。"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const OLD: Instance = Instance {
        pid: 123,
        created: 456,
        window: 100,
    };
    #[test]
    fn normal_install_never_terminates() {
        assert_eq!(
            action(OLD, None, true, true, true, true),
            Action::RequestExit
        );
        assert_eq!(
            action(OLD, Some(OLD), true, true, true, true),
            Action::Terminate
        );
    }
    #[test]
    fn reject_different_process_or_reused_pid() {
        for now in [
            Instance { pid: 789, ..OLD },
            Instance {
                created: 457,
                ..OLD
            },
            Instance { pid: 0, ..OLD },
            Instance { window: 0, ..OLD },
            Instance { window: 101, ..OLD },
        ] {
            assert_eq!(
                action(now, Some(OLD), true, true, true, true),
                Action::Refuse
            );
        }
    }
    #[test]
    fn reject_unverified_install_path_or_user() {
        for b in 0..15 {
            for ticket in [None, Some(OLD)] {
                assert_eq!(
                    action(OLD, ticket, b & 1 != 0, b & 2 != 0, b & 4 != 0, b & 8 != 0),
                    Action::Refuse
                );
            }
        }
    }
}
