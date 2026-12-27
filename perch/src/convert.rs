//! One on-demand Perch process per converter window. This entry point runs
//! before the application singleton, database, indexers, models or hotkeys.
use crate::fileops::ConversionInput;
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    fs,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};
use windows::{
    core::HSTRING,
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS},
        Storage::FileSystem::MoveFileW,
    },
};
mod image;
mod office;
mod ooxml;
mod pdf;
mod window;
const ARG: &str = "--convert-window";
const LIMIT: usize = 128;
const THEME: &str = "PERCH_CONVERTER_THEME";

pub fn request(v: &Value, theme: crate::appearance::Theme) -> Result<Value> {
    let paths = match &v["paths"] {
        Value::Null => vec![],
        a => serde_json::from_value::<Vec<PathBuf>>(a.clone()).context("源文件列表无效")?,
    };
    ensure!(paths.len() <= LIMIT, "每次最多 128 个文件");
    for p in &paths {
        ensure!(
            local(p) && !kind(&extension(p)).is_empty(),
            "请选择本地 PDF、图片或办公文档"
        )
    }
    let exe = std::env::current_exe()?;
    std::process::Command::new(&exe)
        .current_dir(exe.parent().context("程序目录无效")?)
        .env(THEME, theme.name())
        .arg(ARG)
        .args(paths)
        .spawn()
        .context("未能打开格式转换窗口")?;
    Ok(json!(true))
}
pub fn dispatch() -> bool {
    let mut it = std::env::args_os().skip(1);
    if !it.next().is_some_and(|a| a == ARG) {
        return false;
    }
    if let Err(e) = window::run() {
        crate::shell::alert(&format!("格式转换窗口无法打开。\n{e:#}"))
    }
    true
}
fn local(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    path.is_absolute()
        && matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)))
        && !path.components().any(|c| {
            matches!(c, Component::ParentDir)
                || matches!(c,Component::Normal(n) if n.to_string_lossy().contains(':'))
        })
}
fn extension(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
}
fn kind(ext: &str) -> &'static str {
    match ext {
        "pdf" => "pdf",
        "png" | "jpg" | "jpeg" | "bmp" => "image",
        "doc" | "docx" | "rtf" | "odt" => "text",
        "xls" | "xlsx" | "ods" => "sheet",
        "ppt" | "pptx" | "odp" => "slides",
        _ => "",
    }
}
fn validate(path: &Path) -> Result<()> {
    ensure!(
        local(path) && !kind(&extension(path)).is_empty(),
        "请选择本地 PDF、图片或办公文档"
    );
    let meta = path.symlink_metadata().context("源文件已移动或不可读")?;
    ensure!(
        meta.is_file() && meta.file_attributes() & (0x400 | 0x1000 | 0x40000 | 0x400000) == 0,
        "请使用已完整下载到本机的普通文件"
    );
    ensure!(meta.len() > 0, "无法转换空文件");
    Ok(())
}
fn stem(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .take(110)
        .collect()
}

struct Scratch(PathBuf);
impl Scratch {
    fn new(dir: &Path) -> Result<Self> {
        ensure!(dir.is_absolute(), "临时目录无效");
        let mut rand = [0; 16];
        getrandom::fill(&mut rand).map_err(|_| anyhow::anyhow!("无法创建转换任务"))?;
        let p = dir.join(format!(".perch-{:032x}", u128::from_le_bytes(rand)));
        fs::create_dir(&p).context("无法创建临时目录，请检查磁盘空间或更换输出位置")?;
        Ok(Self(p))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
struct Batch<'a> {
    files: &'a [PathBuf],
    dest: &'a Path,
    fmt: &'a str,
    dpi: u32,
    range: &'a str,
    merge: bool,
    stop: &'a AtomicBool,
    notify: &'a dyn Fn(Value),
    written: usize,
    use_ms: bool,
}
impl Batch<'_> {
    fn update(&self, text: &str, progress: f64) {
        (self.notify)(
            json!({"type":"progress","text":text,"progress":progress,"written":self.written}),
        );
    }
    fn publish(&mut self, staged: &Path, stem: &str) -> Result<()> {
        pdf::check(self.stop)?;
        ensure!(staged.metadata()?.len() > 0, "输出文件为空");
        let from = HSTRING::from(staged.as_os_str());
        for i in 1..=9999 {
            pdf::check(self.stop)?;
            let tag = if i == 1 {
                String::new()
            } else {
                format!(" ({i})")
            };
            let path = self.dest.join(format!("{stem}{tag}.{}", self.fmt));
            // MoveFileW refuses existing files. Do not check then overwrite.
            match unsafe { MoveFileW(&from, &HSTRING::from(path.as_os_str())) } {
                Ok(()) => {
                    self.written += 1;
                    return Ok(());
                }
                Err(e)
                    if e.code() == ERROR_ALREADY_EXISTS.to_hresult()
                        || e.code() == ERROR_FILE_EXISTS.to_hresult() =>
                {
                    continue
                }
                Err(e) => return Err(e).context("无法保存，请检查目标位置和文件名长度"),
            }
        }
        anyhow::bail!("同名文件过多，请更换保存位置")
    }
    fn run(&mut self) -> Result<()> {
        ensure!(
            !self.files.is_empty() && self.files.len() <= LIMIT,
            "请先添加文件"
        );
        let meta = self.dest.symlink_metadata().context("输出文件夹不可用")?;
        ensure!(
            local(self.dest) && meta.is_dir() && meta.file_attributes() & 0x400 == 0,
            "请选择本地输出文件夹"
        );
        let _apt = image::Apartment::enter()?;
        let n = self.files.len();
        let image_format = matches!(self.fmt, "png" | "jpg");
        ensure!(
            image_format
                || matches!(
                    self.fmt,
                    "pdf" | "docx" | "xlsx" | "pptx" | "odt" | "ods" | "odp"
                ),
            "不支持的目标格式"
        );
        // Capture all inputs before any writes. A later file can be edited,
        // replaced or renamed while earlier jobs run for several minutes.
        let mut inputs = Vec::with_capacity(n);
        for file in self.files {
            pdf::check(self.stop)?;
            validate(file)?;
            inputs.push(ConversionInput::capture(file)?);
            let ext = extension(file);
            let k = kind(&ext);
            ensure!(
                match k {
                    "image" => image_format || self.fmt == "pdf",
                    "pdf" => image_format,
                    "text" => image_format || matches!(self.fmt, "pdf" | "odt" | "docx"),
                    "sheet" => image_format || matches!(self.fmt, "pdf" | "ods" | "xlsx"),
                    "slides" => image_format || matches!(self.fmt, "pdf" | "odp" | "pptx"),
                    _ => false,
                },
                "文件与目标格式不匹配"
            );
        }
        let stage = Scratch::new(self.dest)?;
        let output = stage.0.join(format!("result.{}", self.fmt));
        if self.merge {
            ensure!(
                self.fmt == "pdf" && self.files.iter().all(|p| kind(&extension(p)) == "image"),
                "合并仅适用于图片转 PDF"
            );
            let mut writer = pdf::Writer::new(fs::File::create_new(&output)?, n)?;
            for (i, file) in self.files.iter().enumerate() {
                self.update(
                    &format!("正在合并 {}/{} · {}", i + 1, n, stem(file)),
                    i as f64 / n as f64,
                );
                pdf::check(self.stop)?;
                inputs[i].verify()?;
                writer.page(image::decode(file, self.stop)?, self.stop)?;
            }
            writer.finish()?;
            // Merged images form one output. Recheck the complete source
            // set, including the earliest page, just before publication.
            for input in &inputs {
                pdf::check(self.stop)?;
                input.verify()?;
            }
            self.publish(&output, &format!("{} - 合并", stem(&self.files[0])))?;
            return Ok(());
        }
        for (i, file) in self.files.iter().enumerate() {
            pdf::check(self.stop)?;
            let ext = extension(file);
            if ext == self.fmt || (ext == "jpeg" && self.fmt == "jpg") {
                continue;
            }
            let input = &inputs[i];
            input.verify()?;
            let k = kind(&ext);
            let name = stem(file);
            self.update(&format!("{}/{} · {name}", i + 1, n), i as f64 / n as f64);
            if k == "image" {
                let f = image::decode(file, self.stop)?;
                if self.fmt == "pdf" {
                    let mut writer = pdf::Writer::new(fs::File::create_new(&output)?, 1)?;
                    writer.page(f, self.stop)?;
                    writer.finish()?;
                } else {
                    fs::File::create_new(&output)?;
                    image::encode(&output, f, self.fmt, 96, self.stop)?;
                }
                input.verify()?;
                self.publish(&output, &name)?;
                continue;
            }
            let work;
            let doc = if k == "pdf" {
                file.clone()
            } else {
                work = Scratch::new(&std::env::temp_dir())?;
                office::export(
                    file,
                    if image_format { "pdf" } else { self.fmt },
                    &work,
                    self.stop,
                    self.use_ms,
                )?
            };
            if !image_format {
                fs::copy(&doc, &output)?;
                input.verify()?;
                self.publish(&output, &name)?;
                continue;
            }
            let stop = self.stop;
            pdf::render(&doc, self.dpi, self.range, stop, |page, j, count, f| {
                self.update(
                    &format!("{name} · 第 {page} 页（{j}/{count}）"),
                    (i as f64 + (j - 1) as f64 / count as f64) / n as f64,
                );
                fs::File::create_new(&output)?;
                image::encode(&output, f, self.fmt, self.dpi, stop)?;
                input.verify()?;
                self.publish(&output, &format!("{name} - {page:03}"))
            })?;
        }
        ensure!(self.written > 0, "所选文件已经是目标格式");
        Ok(())
    }
}
