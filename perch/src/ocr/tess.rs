//! Isolated, one-page Tesseract jobs. Never execute a program found via PATH,
//! the model picker, a shell, or the current document's directory.
use super::MAX_TEXT;
use anyhow::{bail, ensure, Context, Result};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub(super) struct App {
    bin: PathBuf,
    data: PathBuf,
    pub(super) lang: &'static str,
}

#[cfg(windows)]
fn candidates() -> Vec<PathBuf> {
    use webview2_com::take_pwstr;
    use windows::Win32::UI::Shell::*;
    let mut files = Vec::new();
    if let Ok(p) = std::env::current_exe() {
        let bundled = p
            .with_file_name("runtime")
            .join("tesseract")
            .join("tesseract.exe");
        if local_file(&bundled) {
            return vec![bundled];
        }
    }
    for id in [
        FOLDERID_ProgramFiles,
        FOLDERID_ProgramFilesX86,
        FOLDERID_LocalAppData,
    ] {
        // SAFETY: SHGetKnownFolderPath allocates a fresh string consumed once by take_pwstr.
        if let Ok(path) = unsafe { SHGetKnownFolderPath(&id, KF_FLAG_DONT_VERIFY, None) } {
            let mut path = PathBuf::from(take_pwstr(path));
            if id == FOLDERID_LocalAppData {
                path.push("Programs")
            }
            files.push(path.join("Tesseract-OCR").join("tesseract.exe"));
        }
    }
    files
}
#[cfg(not(windows))]
fn candidates() -> Vec<PathBuf> {
    vec![
        #[cfg(target_os = "macos")]
        "/opt/homebrew/bin/tesseract".into(),
        "/usr/bin/tesseract".into(),
        "/usr/local/bin/tesseract".into(),
    ]
}

fn local_file(path: &Path) -> bool {
    #[cfg(windows)]
    let Ok(_locks) = crate::local_models::pin(path) else {
        return false;
    };
    path.is_absolute() && fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0)
}

const ZH: &str = "chi_sim.traineddata";
const ZT: &str = "chi_tra.traineddata";
const EN: &str = "eng.traineddata";
fn language(dir: &Path) -> Result<&'static str> {
    match [ZH, ZT, EN].map(|s| local_file(&dir.join(s))) {
        [true, _, true] => Ok("chi_sim+eng"),
        [true, _, false] => Ok("chi_sim"),
        [false, true, true] => Ok("chi_tra+eng"),
        [false, true, false] => Ok("chi_tra"),
        [false, false, true] => Ok("eng"),
        _ => bail!("所选目录中未找到有效的 chi_sim、chi_tra 或 eng.traineddata 文件"),
    }
}

fn import_directory(model: &str) -> Result<PathBuf> {
    ensure!(
        !model.is_empty(),
        "请在文字识别设置中选择 Tesseract 语言包目录，或选择 Windows OCR"
    );
    let mut dir = PathBuf::from(model);
    crate::local_models::check(&dir)?;
    // Retain support for an explicitly selected .traineddata file in older
    // preferences. The executable always comes from the fixed candidates.
    if dir.extension().is_some_and(|s| s.eq_ignore_ascii_case("traineddata")) {
        ensure!(
            local_file(&dir)
                && [ZH, ZT, EN]
                    .iter()
                    .any(|s| dir.file_name().is_some_and(|v| v.eq_ignore_ascii_case(s))),
            "请选择 chi_sim、chi_tra 或 eng.traineddata 模型文件"
        );
        dir.pop();
    }
    Ok(dir)
}

impl App {
    pub(super) fn locate(model: &str) -> Result<Self> {
        let model = model.trim();
        #[cfg(windows)]
        let data = import_directory(model)?;
        let bin = candidates()
            .into_iter()
            .find(|p| local_file(p))
            .context("找不到 Tesseract。请完整解压运行包，或安装本机 Tesseract 5")?;
        #[cfg(not(windows))]
        let data = if model.is_empty() {
            let here = bin.with_file_name("tessdata");
            #[cfg(target_os = "macos")]
            let fallback = bin
                .parent()
                .and_then(Path::parent)
                .context("无法确定语言包目录")?
                .join("share/tessdata");
            #[cfg(not(target_os = "macos"))]
            let fallback = PathBuf::from("/usr/share/tesseract-ocr/5/tessdata");
            if here.is_dir() { here } else { fallback }
        } else {
            import_directory(model)?
        };
        let lang = language(&data)?;
        Ok(Self { bin, data, lang })
    }
    pub(super) fn run(&self, pixels: Vec<u8>, end: Instant) -> Result<String> {
        self.read(pixels, end, None)
    }
    pub(super) fn read(
        &self,
        pixels: Vec<u8>,
        end: Instant,
        layout: Option<&mut super::Layout>,
    ) -> Result<String> {
        ensure!(Instant::now() < end, "识别图片超时");
        let base = self.bin.parent().context("无法定位 Tesseract")?;
        // Recheck at launch and keep the selected language files and every
        // parent directory pinned for the entire lifetime of the child.
        #[cfg(windows)]
        let _locks = {
            let mut locks = crate::local_models::pin(&self.bin)?;
            for lang in self.lang.split('+') {
                locks.extend(crate::local_models::pin(
                    &self.data.join(format!("{lang}.traineddata")),
                )?);
            }
            locks
        };
        let mut command = Command::new(&self.bin);
        command
            .current_dir(base)
            .args(["stdin", "stdout", "--tessdata-dir"])
            .arg(&self.data)
            .args(["-l", self.lang, "--oem", "1", "--dpi", "200"])
            .env_remove("TESSDATA_PREFIX")
            .env("OMP_NUM_THREADS", "1")
            .env("OMP_THREAD_LIMIT", "1")
            .env("PATH", base)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
            command.creation_flags(0x0800_4000);
        }
        // Ask the same process for TSV instead of running OCR a second time.
        // Avoid depending on an external configs/tsv file.
        if layout.is_some() {
            command.args(["-c", "tessedit_create_tsv=1"]);
        }
        let mut child = command
            .spawn()
            .context("无法启动 Tesseract，请检查组件是否完整")?;
        let mut input = child.stdin.take().context("无法传输 OCR 图像")?;
        let mut output = child
            .stdout
            .take()
            .context("无法读取 OCR 结果")?
            .take(MAX_TEXT as u64 + 1);
        // Concurrent draining avoids a full pipe deadlock. Killing the single
        // direct child closes both pipe ends before the worker threads join.
        thread::scope(|scope| -> Result<String> {
            let writer = thread::Builder::new()
                .name("OcrInput".into())
                .spawn_scoped(scope, move || input.write_all(&pixels));
            let reader = thread::Builder::new()
                .name("OcrOutput".into())
                .spawn_scoped(scope, move || -> std::io::Result<Vec<u8>> {
                    let mut result = Vec::new();
                    output.read_to_end(&mut result)?;
                    Ok(result)
                });
            let (Ok(writer), Ok(reader)) = (writer, reader) else {
                let _ = child.kill();
                let _ = child.wait();
                bail!("无法启动 OCR 数据传输线程")
            };
            let status = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break status,
                    Ok(None) if Instant::now() < end => thread::sleep(Duration::from_millis(20)),
                    outcome => {
                        let _ = child.kill();
                        let _ = child.wait();
                        outcome.context("无法检查识别进程")?;
                        bail!("OCR 单页识别超时，本页已中止")
                    }
                }
            };
            ensure!(
                status.success(),
                "Tesseract 识别失败，请检查所选语言模型和安装组件"
            );
            writer
                .join()
                .map_err(|_| anyhow::anyhow!("OCR 输入中断"))??;
            let result = reader
                .join()
                .map_err(|_| anyhow::anyhow!("OCR 输出中断"))??;
            ensure!(result.len() <= MAX_TEXT, "本页识别结果过长");
            let value = String::from_utf8(result).context("OCR 返回了无效文本")?;
            match layout {
                Some(out) => Ok(transcript(&value, out)),
                None => Ok(value),
            }
        })
    }
}

fn transcript(value: &str, out: &mut super::Layout) -> String {
    if !value.starts_with("level\tpage_num\t") {
        return value.to_owned();
    }
    let mut text = String::new();
    let mut line = 0;
    for row in value.lines().skip(1) {
        if row.starts_with("4\t") {
            line += 1;
            continue;
        }
        if !row.starts_with("5\t") {
            continue;
        }
        let mut fields = row.splitn(12, '\t').skip(6);
        let rect: [Option<f32>; 4] = std::array::from_fn(|_| fields.next()?.parse().ok());
        let Some(word) = fields.nth(1).filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        if !text.is_empty() {
            text.push(if out.0.last().is_some_and(|b| b.line == line) {
                ' '
            } else {
                '\n'
            });
        }
        text.push_str(word);
        if let [Some(x), Some(y), Some(w), Some(h)] = rect {
            out.add(line, [x, y, w, h], word);
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn geometry_uses_word_rows_and_line_boundaries() {
        let mut boxes = super::super::Layout::default();
        let tsv="level\tpage_num\tother\n4\t1\n5\t1\t1\t1\t1\t1\t13\t21\t35\t18\t98\tA\n5\t1\t1\t1\t1\t2\t52\t21\t20\t18\t95\tB\n4\t1\n5\t1\t1\t1\t2\t1\t13\t50\t35\t21\t95\t测试\n";
        assert_eq!(transcript(tsv, &mut boxes), "A B\n测试");
        assert_eq!(boxes.0.len(), 3);
        assert_eq!(boxes.0[1].x, 52.);
        assert_eq!(boxes.0[2].line, 2);
        assert_eq!(transcript("legacy", &mut boxes), "legacy");
    }
    #[test]
    fn reject_relative_and_unknown_language() {
        assert!(App::locate("relative").is_err());
        assert!(language(Path::new("")).is_err());
        assert!(App::locate("unknown.traineddata").is_err());
        assert!(App::locate(r"\\server\share\tessdata").is_err());
    }
    #[cfg(windows)]
    #[test]
    fn old_language_packs_are_never_auto_selected() {
        assert!(App::locate("").is_err());
        assert!(App::locate("  ").is_err());
    }
}
