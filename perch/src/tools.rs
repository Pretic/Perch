//! Explicit, fixed desktop actions. The search text only produces suggestions.
//! Scheduling never hands Windows a pending shutdown. Closing Perch, switching
//! this tool off or cancelling just drops the sender for this one local timer.
use super::{App, Settings};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    sync::{atomic::Ordering, mpsc, Arc, Mutex, Weak},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const MAX_MINUTES: u64 = 24 * 60;
const RESUME_GUARD: u64 = 120_000;
const STALE_MS: u64 = 5_000;

fn delay(token: &str) -> Option<u64> {
    // A suggestion only. Even a valid duration requires a fresh confirmation.
    let token = token.strip_suffix('后').unwrap_or(token);
    let end = token
        .as_bytes()
        .iter()
        .take_while(|c| c.is_ascii_digit())
        .count();
    if end == 0 || end > 4 {
        return None;
    }
    let minutes = token[..end].parse::<u64>().ok()?
        * match &token[end..] {
            "" | "分" | "分钟" | "m" | "min" | "mins" => 1,
            "小时" | "h" | "hr" => 60,
            _ => return None,
        };
    (1..=MAX_MINUTES).contains(&minutes).then_some(minutes)
}

fn shutdown_intent(q: &str) -> Option<Option<u64>> {
    for name in [
        "定时关机",
        "自动关机",
        "倒计时关机",
        "关机",
        "shutdown",
        "poweroff",
        "dsgj",
        "gj",
    ] {
        if q == name {
            return Some(None);
        }
        if let Some(value) = q.strip_prefix(name).or_else(|| q.strip_suffix(name)) {
            if let Some(n) = delay(value) {
                return Some(Some(n));
            }
        }
    }
    matches!(
        q,
        "定时"
            | "定时关"
            | "关机倒计时"
            | "guanji"
            | "dingshiguanji"
            | "shut"
            | "shutd"
            | "shutdo"
            | "关机时间"
    )
    .then_some(None)
}

pub(crate) fn items(q: &str, s: &Settings) -> Vec<Value> {
    if (!s.tool_ocr && !s.tool_format && !s.tool_capture && !s.tool_shutdown && !s.tool_notes)
        || q.is_empty()
        || q.len() > 96
    {
        return vec![];
    }
    let q = q
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect::<String>();
    let row = |number: i64, key: &str, name: &str, hint: &str| {
        // Named files and application IDs live in other JS-safe integer ranges.
        json!({"id":-5_000_000_000_000_000i64-number,"kind":"app","ext":"tool","toolId":key,
            "name":name,"iconKey":key,"category":"Perch 工具","path":hint,
            "source":"Perch 工具","canReveal":false,"mt":0,"sz":0})
    };
    let mut result = Vec::new();
    let q = q.as_str();
    if s.tool_notes && matches!(q,"便签"|"便笺"|"便利贴"|"备忘录"|"记事贴"|"桌面便签"|"笔记"|"note"|"notes"|"sticky"|"bianqian"|"bianjian"|"bq") {
        result.push(row(6,"notes","桌面便签","打开最近的便签 · 自动保存到本机"));
    }
    if s.tool_notes && matches!(q,"新建便签"|"新便签"|"新建便笺"|"newnote") {
        result.push(row(7,"noteNew","新建便签","新建一张空白 TXT 便签"));
    }
    if s.tool_shutdown {
        if let Some(minutes) = shutdown_intent(q) {
            let mut value = row(1, "shutdown", "定时关机", "选择延迟时间，确认后开始倒计时");
            if let Some(n) = minutes {
                value["minutes"] = json!(n);
                value["path"] = json!(format!("确认后将在 {n} 分钟后关机"));
            }
            result.push(value);
        }
        if matches!(
            q,
            "关机"
                | "定时关机"
                | "shutdown"
                | "取消定时关机"
                | "取消关机"
                | "终止关机"
                | "停止关机"
                | "撤销关机"
                | "关闭定时关机"
                | "取消定时"
                | "qxgj"
                | "qxdsgj"
                | "quxiaoguanji"
                | "cancelshutdown"
                | "shutdowncancel"
        ) {
            result.push(row(
                2,
                "cancel",
                "取消定时关机",
                "仅取消在 Perch 中设置的倒计时",
            ));
        }
    }
    if s.tool_capture
        && matches!(
            q,
            "截图"
                | "截屏"
                | "屏幕截图"
                | "截图工具"
                | "长截图"
                | "滚动截图"
                | "滚动长截图"
                | "截图标注"
                | "截图与标注"
                | "屏幕捕获"
                | "屏幕截取"
                | "屏幕快照"
                | "jt"
                | "jp"
                | "jietu"
                | "jieping"
                | "snip"
                | "snippingtool"
                | "screenshot"
                | "screenclip"
                | "capture"
        )
    {
        result.push(row(
            3,
            "capture",
            "截图",
            "框选、标注、文字识别与滚动长截图",
        ));
    }
    if s.tool_ocr
        && matches!(
            q,
            "ocr"
                | "截图识别"
                | "文字提取"
                | "识别文字"
                | "图片识别"
                | "文字识别"
                | "提取文字"
                | "截屏识别"
                | "屏幕识别"
                | "截图取字"
                | "图片转文字"
                | "识别"
        )
    {
        result.push(row(
            4,
            "ocr",
            "文字识别",
            "截图取字、粘贴或导入图片 · 本地 OCR",
        ));
    }
    if s.tool_format
        && matches!(
            q,
            "格式转换"
                | "格式"
                | "转换"
                | "文件转换"
                | "文档转换"
                | "图片转pdf"
                | "pdf转图片"
                | "gszh"
                | "convert"
        )
    {
        result.push(row(
            5,
            "format",
            "格式转换",
            "PDF、图片与办公文档 · 批量转换",
        ));
    }
    result
}

pub(crate) fn request(app: &App, v: &Value) -> Result<Value> {
    let tools = &app.tools;
    let action = v["action"].as_str().context("缺少工具操作")?;
    match action {
        "status" => Ok(tools.status()),
        "cancel" => tools.cancel(),
        "shutdown" => {
            let minutes = confirmed_minutes(v)?;
            // Serialize arming with preference changes. Disabling the tool
            // stops any current ticket when the new settings are applied.
            let settings = app.settings.lock().unwrap();
            ensure!(settings.tool_shutdown, "定时关机工具已关闭");
            ensure!(!app.stop.load(Ordering::SeqCst), "Perch 正在退出");
            let result = tools.schedule(minutes)?;
            // shutdown() may have cleared the slot after our first check
            // but before the schedule lock was acquired.
            if app.stop.load(Ordering::SeqCst) {
                tools.stop();
                bail!("Perch 正在退出")
            }
            Ok(result)
        }
        _ => bail!("不支持的工具操作"),
    }
}

fn confirmed_minutes(v: &Value) -> Result<u64> {
    ensure!(v["confirmed"] == true, "请先确认关机时间并保存工作");
    ensure!(
        ["command", "args", "arguments", "path", "force", "program"]
            .iter()
            .all(|k| v.get(*k).is_none()),
        "不接受外部命令或参数"
    );
    v["minutes"]
        .as_u64()
        .filter(|n| (1..=MAX_MINUTES).contains(n))
        .context("请填写 1 到 1440 之间的整数分钟")
}

#[derive(Copy, Clone, Debug)]
struct Clock {
    wall: u64,
    elapsed: u64,
    awake: u64,
}
fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
fn clock() -> Result<Clock> {
    let (elapsed, awake) = system::ticks()?;
    Ok(Clock {
        wall: wall_ms(),
        elapsed,
        awake,
    })
}

#[derive(Debug, PartialEq)]
enum Step {
    Wait,
    Fire,
    Abort(&'static str),
}
fn step(previous: Clock, now: Clock, deadline: u64, resumed: bool) -> Step {
    let elapsed = now.elapsed.saturating_sub(previous.elapsed);
    if now.wall.abs_diff(previous.wall.saturating_add(elapsed)) > STALE_MS
        || now.elapsed < previous.elapsed
    {
        return Step::Abort("系统时间发生变化，定时关机已取消");
    }
    let asleep = elapsed.saturating_sub(now.awake.saturating_sub(previous.awake));
    if (resumed || asleep > 1_000) && deadline.saturating_sub(now.elapsed) <= RESUME_GUARD {
        return Step::Abort("电脑刚刚恢复运行，定时关机已取消");
    }
    if now.elapsed.saturating_sub(deadline) > STALE_MS {
        return Step::Abort("已错过预定时间，定时关机已取消");
    }
    if now.elapsed >= deadline {
        Step::Fire
    } else {
        Step::Wait
    }
}

#[derive(Default)]
pub(crate) struct State {
    slot: Arc<Mutex<Slot>>,
}
#[derive(Default)]
struct Slot {
    job: Option<Job>,
    ticket: u64,
    dispatching: bool,
    message: String,
}
struct Job {
    due: u64,
    minutes: u64,
    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    wake: mpsc::Sender<()>,
}

impl Slot {
    fn status(&self) -> Value {
        let (minutes, due) = self.job.as_ref().map_or((0, 0), |j| (j.minutes, j.due));
        json!({"active":self.job.is_some(),"minutes":minutes,"dueMs":due,
            "remainingSeconds":due.saturating_sub(wall_ms()).div_ceil(1000),
            "message":self.message})
    }
    fn end(&mut self, message: &str) {
        self.job = None;
        self.message = message.into();
    }
}
impl State {
    pub(crate) fn status(&self) -> Value {
        self.slot.lock().unwrap().status()
    }
    pub(crate) fn stop(&self) {
        let mut slot = self.slot.lock().unwrap();
        if slot.job.is_some() {
            slot.end("定时关机已取消")
        }
    }
    #[cfg(any(windows, test))]
    pub(crate) fn resume(&self) {
        if let Some(job) = self.slot.lock().unwrap().job.as_ref() {
            let _ = job.wake.send(());
        }
    }
    fn cancel(&self) -> Result<Value> {
        let mut slot = self.slot.lock().unwrap();
        ensure!(!slot.dispatching, "已向系统提交关机请求，无法从 Perch 撤回");
        if slot.job.is_some() {
            slot.end("定时关机已取消")
        } else {
            slot.end("当前没有 Perch 定时关机任务")
        }
        Ok(slot.status())
    }
    fn schedule(&self, minutes: u64) -> Result<Value> {
        ensure!((1..=MAX_MINUTES).contains(&minutes), "请输入有效的倒计时");
        let mut slot = self.slot.lock().unwrap();
        ensure!(
            slot.job.is_none() && !slot.dispatching,
            "已有定时关机任务，请先取消"
        );
        let (wake, signal) = mpsc::channel();
        let owner = Arc::downgrade(&self.slot);
        let start = clock()?;
        let duration = minutes * 60_000;
        slot.ticket = slot.ticket.wrapping_add(1);
        let ticket = slot.ticket;
        thread::Builder::new()
            .name("PerchTimer".into())
            .spawn(move || timer(owner, ticket, signal, start, start.elapsed + duration))
            .context("无法启动计时任务")?;
        slot.job = Some(Job {
            minutes,
            due: start.wall + duration,
            wake,
        });
        slot.message = format!("定时关机已开启，倒计时 {minutes} 分钟");
        Ok(slot.status())
    }
}

fn timer(
    owner: Weak<Mutex<Slot>>,
    ticket: u64,
    signal: mpsc::Receiver<()>,
    mut last: Clock,
    deadline: u64,
) {
    // No thread exists while unarmed. An armed timer checks for undelivered
    // suspend/resume messages at most twice a minute and at the deadline.
    let action = loop {
        let delay = Duration::from_millis(deadline.saturating_sub(last.elapsed).min(30_000));
        let resumed = match signal.recv_timeout(delay) {
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
            Err(mpsc::RecvTimeoutError::Timeout) => false,
            Ok(()) => true,
        };
        let Ok(now) = clock() else {
            break Step::Abort("无法核对计时状态，定时关机已取消");
        };
        let action = step(last, now, deadline, resumed);
        if action != Step::Wait {
            break action;
        }
        last = now;
    };
    let Some(owner) = owner.upgrade() else { return };
    let mut slot = owner.lock().unwrap();
    if slot.job.is_none() || slot.ticket != ticket {
        return;
    }
    if let Step::Abort(message) = action {
        slot.end(message);
        return;
    }
    // Last cancellation boundary. Keep the lock through process creation
    // only, so "cancel succeeded" can never race with a stale job submission.
    let child = match system::submit() {
        Err(e) => {
            slot.end(&format!("关机请求失败，{e}"));
            return;
        }
        Ok(child) => child,
    };
    slot.end("已向 Windows 提交关机请求");
    slot.dispatching = true;
    drop(slot);
    let message = child.outcome();
    let mut slot = owner.lock().unwrap();
    slot.dispatching = false;
    slot.message = message.into();
}

#[cfg(all(windows, not(test)))]
mod system {
    use super::*;
    use std::{
        ffi::OsString,
        os::windows::{ffi::OsStringExt, process::CommandExt},
        path::PathBuf,
        process::{Child, Command, Stdio},
    };
    use windows::Win32::System::{
        SystemInformation::{GetSystemDirectoryW, GetTickCount64},
        WindowsProgramming::QueryUnbiasedInterruptTime,
    };
    pub(super) fn ticks() -> Result<(u64, u64)> {
        let mut awake = 0;
        // SAFETY: output is a writable u64. Unbiased time excludes sleep.
        unsafe {
            QueryUnbiasedInterruptTime(&mut awake)
                .ok()
                .context("无法读取系统计时状态")?;
            Ok((GetTickCount64(), awake / 10_000))
        }
    }
    pub(super) struct Submission(Child);
    pub(super) fn submit() -> Result<Submission> {
        let mut path = [0u16; 32_768];
        // SAFETY: Windows returns a UTF-16 count excluding the terminator.
        let n = unsafe { GetSystemDirectoryW(Some(&mut path)) } as usize;
        ensure!(n > 0 && n < path.len(), "无法定位 Windows 系统目录");
        let base = PathBuf::from(OsString::from_wide(&path[..n]));
        ensure!(base.is_absolute(), "无法定位 Windows 系统目录");
        // Windows implies /f for positive /t. Keep the entire countdown in
        // Perch. No force, shell, PATH search, user arguments, /a or /p.
        let process = Command::new(base.join("shutdown.exe"))
            .current_dir(&base)
            .args(["/s", "/t", "0"])
            .creation_flags(0x08000000)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(Submission(process))
    }
    impl Submission {
        pub(super) fn outcome(mut self) -> &'static str {
            match self.0.wait() {
                Ok(s) if s.success() => "已向 Windows 提交关机请求",
                _ => "Windows 未接受关机请求，请检查权限或系统中已有的关机任务",
            }
        }
    }
}

// No desktop actions are compiled into unit tests or the Linux adapter.
#[cfg(any(not(windows), test))]
mod system {
    use super::*;
    pub(super) fn ticks() -> Result<(u64, u64)> {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        let n = START
            .get_or_init(std::time::Instant::now)
            .elapsed()
            .as_millis() as u64;
        Ok((n, n))
    }
    pub(super) struct Submission;
    pub(super) fn submit() -> Result<Submission> {
        Ok(Submission)
    }
    impl Submission {
        pub(super) fn outcome(self) -> &'static str {
            "模拟计时完成，未执行系统关机"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_are_bounded_opt_in_and_never_commands() {
        let mut s = Settings {
            tool_capture: true,
            tool_shutdown: true,
            ..Default::default()
        };
        for (q, id) in [
            ("桌面便签", "notes"),
            ("便签", "notes"),
            ("新建便签", "noteNew"),
            ("定时关机", "shutdown"),
            ("取消关机", "cancel"),
            ("截屏", "capture"),
            ("屏幕截图", "capture"),
            ("截图与标注", "capture"),
            ("长截图", "capture"),
            ("滚动截图", "capture"),
            ("snip", "capture"),
        ] {
            let rows = items(q, &s);
            assert_eq!(rows[0]["toolId"], id);
            assert_eq!(rows[0]["kind"], "app");
            assert!(rows[0].get("launchId").is_none());
            assert_eq!(rows[0]["canReveal"], false);
        }
        assert_eq!(items("关机", &s).len(), 2);
        for (q, min) in [
            ("定时关机 30", 30),
            ("关机 2小时", 120),
            ("60 分钟后关机", 60),
            ("Shut Down 1h", 60),
            ("关机1440", 1440),
        ] {
            assert_eq!(items(q, &s)[0]["minutes"], min);
        }
        for q in [
            "",
            "a",
            "关机 0",
            "关机 1.5",
            "shutdown /s",
            "关机 1441",
            "关机 -2",
            "关机3 && open",
            "截图.exe",
        ] {
            assert!(items(q, &s).is_empty(), "{q}");
        }
        s.tool_notes = false;
        assert!(items("便签",&s).is_empty() && items("newnote",&s).is_empty());
        s.tool_shutdown = false;
        assert!(items("关机", &s).is_empty());
        assert!(items("取消关机", &s).is_empty());
        assert_eq!(items("截图", &s).len(), 1);
        s.tool_capture = false;
        assert!(items("截图", &s).is_empty());
    }

    #[test]
    fn require_explicit_confirmation_and_integer_delay() {
        for v in [
            json!({"minutes":30}),
            json!({"minutes":30,"confirmed":"true"}),
            json!({"minutes":-1,"confirmed":true}),
            json!({"minutes":0,"confirmed":true}),
            json!({"minutes":1.1,"confirmed":true}),
            json!({"minutes":1441,"confirmed":true}),
            json!({"minutes":1,"confirmed":true,"force":true}),
            json!({"minutes":1,"confirmed":true,"args":["/f"]}),
        ] {
            assert!(confirmed_minutes(&v).is_err(), "{v}");
        }
        assert_eq!(
            confirmed_minutes(&json!({"minutes":1,"confirmed":true})).unwrap(),
            1
        );
    }

    #[test]
    fn guard_against_sleep_and_clock_changes() {
        let sample = |ms| Clock {
            wall: ms + 10_000,
            elapsed: ms,
            awake: ms,
        };
        let deadline = 300_000;
        let normal = step(sample(275_000), sample(deadline), deadline, false);
        assert_eq!(normal, Step::Fire);
        let resumed = step(
            sample(275_000),
            Clock {
                awake: 276_000,
                ..sample(deadline)
            },
            deadline,
            false,
        );
        assert!(matches!(resumed, Step::Abort(_)));
        let missed = step(sample(275_000), sample(310_000), deadline, false);
        assert!(matches!(missed, Step::Abort(_)));
        let wall = step(
            sample(275_000),
            Clock {
                wall: 510_000,
                ..sample(300_000)
            },
            deadline,
            false,
        );
        assert!(matches!(wall, Step::Abort(_)));
        assert!(matches!(
            step(sample(170_000), sample(180_000), deadline, true),
            Step::Abort(_)
        ));
        assert_eq!(
            step(sample(5_000), sample(30_000), deadline, true),
            Step::Wait
        );
    }

    #[test]
    fn timers_are_cancellable_and_stale_workers_cannot_fire() {
        let state = State::default();
        assert_eq!(state.status()["active"], false);
        let job = state.schedule(3).unwrap();
        assert_eq!(job["minutes"], 3);
        assert_eq!(job["active"], true);
        assert!((1..=180).contains(&job["remainingSeconds"].as_u64().unwrap()));
        assert!(state.schedule(1).is_err());
        assert_eq!(state.cancel().unwrap()["active"], false);
        state.schedule(1).unwrap();
        state.resume();
        for _ in 0..100 {
            if state.status()["active"] == false {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(state.status()["active"], false);
        assert!(state.status()["message"].as_str().unwrap().contains("恢复"));
        state.schedule(1).unwrap();
        state.stop();
        assert_eq!(state.status()["active"], false);
        assert_eq!(state.status()["dueMs"], 0);
    }

    #[test]
    fn only_the_mock_backend_can_expire_in_tests() {
        let s = State::default();
        let (wake, signal) = mpsc::channel();
        let now = clock().unwrap();
        s.slot.lock().unwrap().job = Some(Job {
            wake,
            due: now.wall,
            minutes: 1,
        });
        timer(Arc::downgrade(&s.slot), u64::MAX, signal, now, now.elapsed);
        assert_eq!(s.status()["active"], true);
        let (wake, signal) = mpsc::channel();
        s.slot.lock().unwrap().job = Some(Job {
            wake,
            due: now.wall,
            minutes: 1,
        });
        timer(Arc::downgrade(&s.slot), 0, signal, now, now.elapsed);
        assert_eq!(s.status()["active"], false);
        assert!(s.status()["message"].as_str().unwrap().contains("模拟"));
    }
}
