use super::*;
use windows::{
    core::{w, HSTRING},
    Win32::{
        Foundation::*,
        System::{Com::*, Threading::*},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
};

// Consumed only after all worker threads in the previous instance have exited.
// The command line carries a nonce, never a caller-selected filesystem path.
const REQUEST: &str = ".perch-relocate.json";
#[derive(Serialize, Deserialize)]
struct Transfer {
    from: PathBuf,
    base: Option<PathBuf>,
    token: String,
}
static REQUESTED: Mutex<Option<Transfer>> = Mutex::new(None);

pub(super) fn queue(hwnd: HWND, app: &App, base: Option<&Path>) -> Result<bool> {
    let root = data_dir::root(app.installed)?;
    let from = app.path.parent().context("索引目录无效")?;
    let to = data_dir::relocation::target(&root, from, base)?;
    let prompt=format!("将索引迁移到这里？\n\n{}\n\nPerch 将退出并自动重启。复制并校验成功后才会清理原索引。原文档和模型位置不变。请勿选择同步盘或共享目录。\n\n已设置的关机倒计时会取消。",to.display());
    if unsafe {
        MessageBoxW(
            Some(hwnd),
            &HSTRING::from(prompt),
            w!("Perch · 迁移索引"),
            MB_OKCANCEL | MB_DEFBUTTON2 | MB_ICONQUESTION,
        )
    } != IDOK
    {
        return Ok(false);
    }
    ensure!(!fileops::receipt::busy(), "请等待文件操作完成");
    let token = format!(
        "{:016x}",
        getrandom::u64().map_err(|_| anyhow::anyhow!("无法创建迁移任务"))?
    );
    *REQUESTED.lock().unwrap() = Some(Transfer {
        from: from.to_owned(),
        base: base.map(Path::to_owned),
        token,
    });
    Ok(true)
}

fn restart(root: &Path, exe: &Path, plan: Transfer) -> Result<()> {
    let file = root.join(REQUEST);
    preferences::stage(&file, REQUEST, &serde_json::to_vec(&plan)?)?;
    if let Err(e) = std::process::Command::new(exe)
        .arg("--perch-move")
        .arg(std::process::id().to_string())
        .arg(plan.token)
        .spawn()
    {
        let _ = fs::remove_file(file);
        return Err(e).context("自动重启失败。索引仍保留在原位置，请手动打开 Perch");
    }
    Ok(())
}

fn wait_previous() -> Result<Option<String>> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--perch-move")) {
        return Ok(None);
    }
    let pid = args
        .next()
        .and_then(|s| s.to_str()?.parse::<u32>().ok())
        .context("重启参数无效")?;
    let token = args
        .next()
        .and_then(|s| s.into_string().ok())
        .context("重启参数无效")?;
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            let result = WaitForSingleObject(h, 15000);
            let _ = CloseHandle(h);
            ensure!(
                result == WAIT_OBJECT_0,
                "仍有任务未退出。索引未移动，请重新打开 Perch。"
            );
        }
    }
    Ok(Some(token))
}

struct Progress(IProgressDialog);
impl Drop for Progress {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.StopProgressDialog();
        }
    }
}

fn transfer(root: &Path, token: String) -> Result<(PathBuf, bool)> {
    let next = root.join(REQUEST);
    let file = fs::File::open(&next)?;
    ensure!(file.metadata()?.len() < 65536, "任务信息异常");
    let plan: Transfer = serde_json::from_reader(file)?;
    ensure!(
        plan.token == token && plan.from == data_dir::resolve(root)?,
        "索引位置已变化，迁移已取消"
    );
    fs::remove_file(next)?;
    let _apt = shell::Apartment::enter()?;
    unsafe {
        let ui: IProgressDialog =
            CoCreateInstance(&CLSID_ProgressDialog, None, CLSCTX_INPROC_SERVER)?;
        ui.SetTitle(w!("Perch · 迁移索引"))?;
        ui.StartProgressDialog(None, None, PROGDLG_NOTIME, None)?;
        let prog = Progress(ui);
        let ui = &prog.0;
        ui.SetLine(1, w!("正在复制资料库，请保持磁盘连接"), false, None)?;
        ui.SetLine(
            2,
            &HSTRING::from(plan.base.as_deref().unwrap_or(root).as_os_str()),
            true,
            None,
        )?;
        data_dir::relocation::relocate(root, plan.base.as_deref(), |n, total, verify| {
            if verify {
                let _ = ui.SetLine(1, w!("正在检查索引完整性，请稍候"), false, None);
            }
            let _ = ui.SetProgress64(n, total.max(1));
            !ui.HasUserCancelled().as_bool()
        })
    }
}

pub(super) fn run() {
    if convert::dispatch() {
        return;
    }
    check::maybe();
    if let Err(e) = (|| -> Result<()> {
        let transfer_token = wait_previous()?;
        if !shell::first_instance()? {
            return Ok(());
        }
        let exe = std::env::current_exe()?;
        let base = exe.parent().context("无法读取程序目录")?;
        let installed = base.join("Perch.installed").is_file();
        let root = data_dir::root(installed)?;
        fs::create_dir_all(&root)?;
        // The UI singleton is session-local; also serialize profile access across sessions.
        let owner = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join(".perch-profile.lock"))?;
        owner
            .try_lock()
            .context("其他会话正在使用此资料库，请先退出该会话中的 Perch")?;
        match data_dir::relocation::interrupted(&root) {
            Ok(Some(msg)) => unsafe {
                MessageBoxW(
                    None,
                    &HSTRING::from(msg),
                    w!("Perch · 上次迁移"),
                    MB_OK | MB_ICONINFORMATION,
                );
            },
            Err(e) => shell::alert(&format!("请检查上次迁移的临时文件。{e:#}")),
            _ => {}
        }
        if let Some(token) = transfer_token {
            match transfer(&root, token) {
                Ok((dst, cleaned)) => {
                    let note = if cleaned {
                        ""
                    } else {
                        "\n原位置仍有文件占用，请检查原索引占用。"
                    };
                    let message =
                        format!("已迁移索引到 {}\n原文档与模型未移动。{note}", dst.display());
                    unsafe {
                        MessageBoxW(
                            None,
                            &HSTRING::from(message),
                            w!("Perch · 迁移完成"),
                            MB_OK | MB_ICONINFORMATION,
                        );
                    }
                }
                Err(e) => shell::alert(&format!("迁移未完成，继续使用原索引。\n{e:#}")),
            }
        }
        let data = data_dir::resolve(&root)?;
        shell::run(App::start_at(data, installed)?)?;
        if let Some(plan) = REQUESTED.lock().unwrap().take() {
            restart(&root, &exe, plan)?;
        }
        Ok(())
    })() {
        shell::alert(&format!("Perch 未能完成操作。{e:#}"))
    }
}
