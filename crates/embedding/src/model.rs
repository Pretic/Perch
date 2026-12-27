//! Local, on-demand Qwen3-Embedding-0.6B using the pinned CPU llama-server.
//! No network discovery or proxy. There is at most one child per Engine.
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const DIM: usize = 1024;
// Keep one 4096-token shared arena and the previous 2048-token per-input
// limit. Short passages benefit from four slots, without four model copies.
// Charge UTF-8 bytes, an upper bound for normal BPE data tokens. A single
// long passage must still make progress and uses the context fallback below.
pub const EMBED_SLOTS: usize = 4;
pub fn fits_batch(count: usize, bytes: usize, next: usize) -> bool {
    count == 0 || (count < EMBED_SLOTS && bytes.saturating_add(next) <= 704)
}
const SUPPORTED: &str = "请选择 Qwen3-Embedding-0.6B 的 GGUF 模型（建议 Q8_0）";

fn n32(r: &mut impl Read) -> Result<u32> {
    let mut buf = [0u8; 4];
    r.read_exact(&mut buf)?;
    Ok(u32::from_le_bytes(buf))
}
fn n64(r: &mut impl Read) -> Result<u64> {
    let mut buf = [0u8; 8];
    r.read_exact(&mut buf)?;
    Ok(u64::from_le_bytes(buf))
}
fn string(r: &mut impl Read) -> Result<String> {
    let len = n64(r)?;
    ensure!(len <= 4096, "模型字段异常");
    let mut bytes = vec![0; len as usize];
    r.read_exact(&mut bytes)?;
    Ok(String::from_utf8(bytes)?)
}
// Metadata arrays may include over 150,000 tokens. Never allocate a vector sized by the header.
fn skip(r: &mut impl Read, ty: u32, count: u64) -> Result<()> {
    let width = match ty {
        0 | 1 | 7 => 1,
        2 | 3 => 2,
        4..=6 => 4,
        10..=12 => 8,
        8 => {
            for _ in 0..count {
                let size = n64(r)?;
                ensure!(
                    size <= 32 * 1024 * 1024
                        && io::copy(&mut r.take(size), &mut io::sink())? == size,
                    "模型字段损坏"
                );
            }
            return Ok(());
        }
        _ => bail!("不支持的模型字段类型"),
    };
    let size = width * count;
    ensure!(
        io::copy(&mut r.take(size), &mut io::sink())? == size,
        "模型文件不完整"
    );
    Ok(())
}
fn read_header(r: &mut io::Take<impl Read>, file_size: u64) -> Result<String> {
    let starting_limit = r.limit();
    let mut alignment = 32u64;
    ensure!(
        n32(r)? == u32::from_le_bytes(*b"GGUF") && matches!(n32(r)?, 2 | 3),
        "{SUPPORTED}"
    );
    let tensors = n64(r)?;
    let entries = n64(r)?;
    ensure!(
        (1..=5000).contains(&tensors) && (1..=8192).contains(&entries),
        "模型头损坏"
    );
    let (mut arch, mut name, mut base) = (String::new(), String::new(), String::new());
    let (mut dim, mut pool) = (0, None);
    for _ in 0..entries {
        let key = string(r)?;
        let kind = n32(r)?;
        match (key.as_str(), kind) {
            ("general.architecture", 8) => arch = string(r)?,
            ("general.alignment", 4) => alignment = u64::from(n32(r)?),
            ("general.name", 8) => name = string(r)?,
            ("general.basename", 8) => base = string(r)?,
            ("qwen3.embedding_length", 4) => dim = n32(r)?,
            ("qwen3.pooling_type", 4) => pool = Some(n32(r)?),
            (_, 9) => {
                let et = n32(r)?;
                let ct = n64(r)?;
                ensure!(ct <= 2_000_000, "模型数组过大");
                skip(r, et, ct)?;
            }
            _ => skip(r, kind, 1)?,
        }
    }
    let title = format!("{name} {base}").to_ascii_lowercase();
    ensure!(
        arch == "qwen3"
            && dim == DIM as u32
            && pool.unwrap_or(3) == 3
            && title.contains("embedding")
            && !title.contains("reranker"),
        "{SUPPORTED}"
    );
    ensure!(
        file_size > 100 * 1024 * 1024
            && !name.is_empty()
            && name.len() < 256
            && !name.chars().any(char::is_control),
        "模型文件不完整或名称异常"
    );
    // Reject obvious truncation before spawning the native inference worker.
    ensure!(
        alignment.is_power_of_two() && alignment <= 65536,
        "模型对齐参数异常"
    );
    let mut data_end = 0u64;
    for _ in 0..tensors {
        let _ = string(r)?;
        let dims = n32(r)?;
        ensure!((1..=4).contains(&dims), "张量信息损坏");
        let mut elements = 1u64;
        for _ in 0..dims {
            elements = elements.checked_mul(n64(r)?).context("模型张量过大")?;
        }
        ensure!(elements > 0 && elements <= 1 << 32, "模型张量维度异常");
        // Bytes per GGML block for common Qwen3 quants. Unknown formats are
        // checked by llama.cpp; we can still validate their starting offsets.
        let (block, bytes) = match n32(r)? {
            0 => (1, 4),
            1 | 30 => (1, 2),
            2 => (32, 18),
            3 => (32, 20),
            6 => (32, 22),
            7 => (32, 24),
            8 => (32, 34),
            10 => (256, 84),
            11 => (256, 110),
            12 => (256, 144),
            13 => (256, 176),
            14 => (256, 210),
            _ => (1, 0),
        };
        let offset = n64(r)?;
        ensure!(offset % alignment == 0, "模型张量地址异常");
        let length = (elements.div_ceil(block) * bytes).max(1);
        data_end = data_end.max(offset.checked_add(length).context("张量地址溢出")?);
    }
    let data_start = (starting_limit - r.limit()).next_multiple_of(alignment);
    ensure!(
        data_start
            .checked_add(data_end)
            .is_some_and(|n| n <= file_size),
        "模型文件不完整"
    );
    Ok(name)
}
fn header(path: &Path) -> Result<String> {
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("safetensors"))
    {
        bail!(
            "当前推理引擎需要 .gguf。请使用 Qwen3-Embedding-0.6B-Q8_0.gguf，改扩展名无法转换格式。"
        );
    }
    let f = File::open(path).context("无法打开模型，请确认文件仍在原位置")?;
    let size = f.metadata()?.len();
    let mut r = BufReader::with_capacity(64 * 1024, f).take(64 * 1024 * 1024);
    let name = read_header(&mut r, size)?;
    ensure!(r.limit() > 0, "模型头超出读取范围");
    Ok(name)
}
pub fn inspect(path: &Path) -> Result<(String, String)> {
    let name = header(path)?;
    let mut f = File::open(path)?;
    let mut data = vec![0; 512 * 1024];
    let mut hash = Sha256::new();
    loop {
        let n = f.read(&mut data)?;
        if n == 0 {
            break;
        }
        hash.update(&data[..n]);
    }
    Ok((name, format!("{:x}", hash.finalize())))
}

#[cfg(windows)]
mod win;

struct Worker {
    child: Child,
    #[cfg(windows)]
    _job: std::os::windows::io::OwnedHandle,
    #[cfg(windows)]
    _engine_files: Vec<File>,
    addr: SocketAddr,
    key: String,
    alias: String,
    path: PathBuf,
    threads: usize,
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
fn random_hex() -> Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("无法初始化本机访问密钥"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
pub const ENGINE_DIRECTORY: &str = "llama-b13267";

#[cfg(any(windows, test))]
fn engine_parent(exe: &Path, local: Option<PathBuf>) -> Result<PathBuf> {
    let marker = exe.with_file_name("Perch.installed");
    match std::fs::symlink_metadata(marker) {
        Ok(meta) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(
                    meta.file_attributes() & 0x400 == 0,
                    "安装标记不能是重解析点"
                );
            }
            ensure!(meta.is_file(), "安装标记无效");
            Ok(local
                .filter(|p| p.is_absolute())
                .context("无法访问本地应用数据目录")?
                .join("Perch")
                .join("Local")
                .join("Engines"))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(exe.with_file_name("runtime")),
        Err(e) => Err(e).context("无法检查安装标记"),
    }
}

#[cfg(windows)]
pub fn engine_root() -> Result<PathBuf> {
    engine_parent(
        &std::env::current_exe()?,
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
    )
}

// The host owns the signed-off file list and local path policy. Never launch
// an imported Windows executable unless its verifier has been registered.
#[cfg(windows)]
type Verifier = fn(&Path) -> Result<Vec<File>>;
#[cfg(windows)]
static VERIFIER: std::sync::OnceLock<Verifier> = std::sync::OnceLock::new();
#[cfg(windows)]
pub fn register_engine_verifier(verify: Verifier) {
    VERIFIER.get_or_init(|| verify);
}

#[cfg(windows)]
fn binary() -> Result<PathBuf> {
    Ok(engine_root()?
        .join(ENGINE_DIRECTORY)
        .join("llama-server.exe"))
}

#[cfg(not(windows))]
fn binary() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("PERCH_LLAMA_DIR") {
        return Ok(PathBuf::from(dir).join("llama-server"));
    }
    Ok(std::env::current_exe()?
        .with_file_name("runtime")
        .join("llama-server"))
}
impl Worker {
    fn start(path: &Path, threads: usize) -> Result<Self> {
        Self::start_checked(path, threads, &|| false)
    }
    fn start_checked(path: &Path, threads: usize, aborted: &dyn Fn() -> bool) -> Result<Self> {
        ensure!(!aborted(), "已取消向量计算");
        header(path)?;
        ensure!(!aborted(), "已取消向量计算");
        let exe = binary()?;
        let key = random_hex()?;
        let alias = format!("perch-{}", &random_hex()?[..24]);
        let addr = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?.local_addr()?;
        let mut cmd = Command::new(&exe);
        for (key, _) in std::env::vars_os() {
            let k = key.to_string_lossy().to_ascii_uppercase();
            if k.starts_with("LLAMA_") || k.starts_with("GGML_") || k.starts_with("HF_") {
                cmd.env_remove(key);
            }
        }
        cmd.current_dir(exe.parent().context("找不到模型引擎目录")?)
            .arg("--model")
            .arg(std::path::absolute(path)?);
        cmd.args([
            "--embedding",
            "--pooling",
            "last",
            "--kv-unified",
            "--kv-unified-per-slot",
            "2048",
        ]);
        let slots = EMBED_SLOTS.to_string();
        cmd.args([
            "--ctx-size",
            "4096",
            "--batch-size",
            "2048",
            "--ubatch-size",
            "2048",
            "--parallel",
            &slots,
            "--host",
            "127.0.0.1",
            "--port",
            &addr.port().to_string(),
            "--alias",
            &alias,
            "--threads",
            &threads.to_string(),
            "--threads-batch",
            &threads.to_string(),
            "--threads-http",
            "2",
            "--gpu-layers",
            "0",
            "--no-webui",
            "--poll",
            "0",
            "--poll-batch",
            "0",
            "--offline",
            "--no-warmup",
            "--cache-ram",
            "0",
            "--prio",
            "-1",
            "--log-disable",
            "--no-slots",
        ])
        .env("LLAMA_API_KEY", &key)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000 | 0x00004000); // CREATE_NO_WINDOW, BELOW_NORMAL_PRIORITY_CLASS
        }
        ensure!(!aborted(), "已取消向量计算");
        #[cfg(windows)]
        let engine_files = {
            let verify = VERIFIER.get().context("尚未初始化语义引擎校验")?;
            let files = verify(exe.parent().context("找不到模型引擎目录")?)
                .context("语义引擎校验失败，请在「设置 → 增强」检查官方引擎 ZIP")?;
            ensure!(!aborted(), "已取消向量计算");
            files
        };
        #[allow(unused_mut)]
        let mut child = cmd
            .spawn()
            .context("语义引擎启动失败，请检查引擎文件和系统运行库")?;
        #[cfg(windows)]
        let job = match win::attach(&child) {
            Ok(j) => j,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e).context("无法管理模型进程");
            }
        };
        let mut worker = Self {
            child,
            #[cfg(windows)]
            _job: job,
            #[cfg(windows)]
            _engine_files: engine_files,
            addr,
            key,
            alias,
            path: path.to_owned(),
            threads,
        };
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(120) {
            ensure!(!aborted(), "已取消向量计算");
            if let Some(code) = worker.child.try_wait()? {
                bail!(
                    "模型引擎启动失败（{code}），请检查 GGUF 是否完整，并检查引擎文件和系统运行库"
                )
            }
            let response = worker.with_cancel("/v1/models", None, 2, aborted);
            ensure!(!aborted(), "已取消向量计算");
            if let Ok((200, res)) = response {
                let model = &res["data"][0];
                ensure!(
                    model["id"] == worker.alias && model["meta"]["n_embd"] == DIM,
                    "模型引擎身份或维度不匹配"
                );
                return Ok(worker);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        bail!("本地模型加载超时")
    }
    // The bundled server returns Content-Length + JSON and honors Connection: close.
    // TcpStream bypasses system proxy settings. Raw documents never enter error strings.
    fn request(&self, route: &str, body: Option<&[u8]>, timeout: u64) -> Result<(u16, Value)> {
        self.with_cancel(route, body, timeout, &|| false)
    }
    fn with_cancel(
        &self,
        route: &str,
        body: Option<&[u8]>,
        timeout: u64,
        aborted: &dyn Fn() -> bool,
    ) -> Result<(u16, Value)> {
        Self::exchange(self.addr, &self.key, route, body, timeout, aborted)
    }
    fn exchange(
        addr: SocketAddr,
        key: &str,
        route: &str,
        body: Option<&[u8]>,
        timeout: u64,
        aborted: &dyn Fn() -> bool,
    ) -> Result<(u16, Value)> {
        let start = Instant::now();
        let check = || -> Result<()> {
            ensure!(!aborted(), "已取消向量计算");
            ensure!(
                start.elapsed() < Duration::from_secs(timeout),
                "本地模型运行超时"
            );
            Ok(())
        };
        check()?;
        let poll = Duration::from_millis(350);
        let mut socket = TcpStream::connect_timeout(&addr, poll)?;
        socket.set_write_timeout(Some(poll))?;
        socket.set_read_timeout(Some(poll))?;
        let method = if body.is_some() { "POST" } else { "GET" };
        let buf = body.unwrap_or_default();
        let mut req=format!("{method} {route} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",buf.len()).into_bytes();
        req.extend_from_slice(buf);
        // The user may revoke permission during startup or connect. Check
        // immediately before each write, including retries of partial writes.
        let mut pending = req.as_slice();
        let writing = Instant::now();
        while !pending.is_empty() {
            check()?;
            ensure!(
                writing.elapsed() < Duration::from_secs(5),
                "本地模型运行超时"
            );
            match socket.write(pending) {
                Ok(0) => bail!("本地模型连接中断"),
                Ok(n) => pending = &pending[n..],
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::TimedOut
                            | io::ErrorKind::WouldBlock
                            | io::ErrorKind::Interrupted
                    ) =>
                {
                    continue
                }
                Err(e) => return Err(e.into()),
            }
        }
        let mut bytes = Vec::with_capacity(32768);
        let mut buf = [0u8; 16384];
        loop {
            check()?;
            match socket.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    ensure!(bytes.len() + n <= 2 * 1024 * 1024, "本地模型返回内容过大");
                    bytes.extend_from_slice(&buf[..n]);
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::TimedOut
                            | io::ErrorKind::WouldBlock
                            | io::ErrorKind::Interrupted
                    ) =>
                {
                    continue
                }
                Err(e) => return Err(e.into()),
            }
        }
        check()?;
        let offset = bytes
            .windows(4)
            .position(|a| a == b"\r\n\r\n")
            .context("本地模型无响应")?;
        let status = std::str::from_utf8(&bytes[..offset])?
            .split_whitespace()
            .nth(1)
            .context("本地模型响应无效")?
            .parse::<u16>()?;
        Ok((status, serde_json::from_slice(&bytes[offset + 4..])?))
    }
    fn vectors(&mut self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        ensure!(self.child.try_wait()?.is_none(), "本地模型已退出");
        let body = serde_json::to_vec(
            &json!({"model":self.alias,"input":texts,"encoding_format":"float"}),
        )?;
        let (code, res) = self
            .request("/v1/embeddings", Some(&body), 180)
            .context("本地模型计算中断，请重试")?;
        if code == 400
            && res["error"]["type"]
                .as_str()
                .is_some_and(|t| t.contains("context"))
        {
            if texts.len() > 1 {
                let (a, b) = texts.split_at(texts.len() / 2);
                let mut out = self.vectors(a)?;
                out.extend(self.vectors(b)?);
                return Ok(out);
            }
            // A piece containing mostly rare characters can exceed the token budget.
            // Represent both parts, weighted by character count, rather than dropping its tail.
            let text = texts[0];
            let n = text.chars().count();
            ensure!(n > 1, "单个文档片段超出模型上下文");
            let idx = text
                .char_indices()
                .nth(n / 2)
                .context("拆分文档片段失败")?
                .0;
            let mut left = self.vectors(&[&text[..idx]])?.remove(0);
            let right = self.vectors(&[&text[idx..]])?.remove(0);
            for (a, b) in left.iter_mut().zip(right) {
                *a = *a * (n / 2) as f32 + b * n.div_ceil(2) as f32;
            }
            normalize(&mut left)?;
            return Ok(vec![left]);
        }
        ensure!(code == 200, "本地模型计算失败（HTTP {code}）");
        let data = res["data"].as_array().context("模型未返回向量")?;
        ensure!(data.len() == texts.len(), "模型返回向量数异常");
        let mut out = vec![Vec::new(); texts.len()];
        for item in data {
            let idx = item["index"].as_u64().context("向量缺失编号")? as usize;
            ensure!(idx < out.len() && out[idx].is_empty(), "向量编号异常");
            let values = item["embedding"].as_array().context("向量格式异常")?;
            ensure!(values.len() == DIM, "向量维度不符");
            let mut vector = Vec::with_capacity(DIM);
            for v in values {
                vector.push(v.as_f64().context("向量数值异常")? as f32);
            }
            normalize(&mut vector)?;
            out[idx] = vector;
        }
        Ok(out)
    }
}
fn normalize(v: &mut [f32]) -> Result<()> {
    let len = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    ensure!(len.is_finite() && len > 1e-10, "向量数值异常");
    for f in v {
        *f /= len;
    }
    Ok(())
}

#[derive(Default)]
pub struct Engine(Option<Worker>);
impl Engine {
    pub fn new() -> Self {
        Self(None)
    }
    pub fn loaded(&self) -> bool {
        self.0.is_some()
    }
    pub fn unload(&mut self) {
        self.0 = None
    }
    pub fn embed(
        &mut self,
        path: &Path,
        threads: usize,
        texts: &[String],
    ) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(vec![]);
        }
        ensure!(
            texts
                .iter()
                .all(|s| !s.trim().is_empty() && s.len() <= 64 * 1024),
            "输入文本为空或过长"
        );
        let threads = threads.clamp(1, 16);
        let restart = match &mut self.0 {
            Some(w) => w.path != path || w.threads != threads || w.child.try_wait()?.is_some(),
            None => true,
        };
        if restart {
            self.unload();
            self.0 = Some(Worker::start(path, threads)?);
        }
        let mut result = Vec::with_capacity(texts.len());
        let w = self.0.as_mut().context("模型未启动")?;
        let mut remaining = texts;
        while !remaining.is_empty() {
            let mut bytes = 0;
            let mut group = Vec::with_capacity(EMBED_SLOTS);
            for text in remaining {
                if !fits_batch(group.len(), bytes, text.len()) {
                    break;
                }
                group.push(text.as_str());
                bytes += text.len();
            }
            remaining = &remaining[group.len()..];
            match w.vectors(&group) {
                Ok(v) => result.extend(v),
                Err(e) => {
                    self.unload();
                    return Err(e);
                }
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_engines_live_outside_the_program_directory() -> Result<()> {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("perch-engine-{}", random_hex()?));
        fs::create_dir(&dir)?;
        let exe = dir.join("Perch.exe");
        let local = dir.join("profile");
        assert_eq!(engine_parent(&exe, None)?, dir.join("runtime"));
        let marker = dir.join("Perch.installed");
        fs::write(&marker, b"")?;
        assert!(engine_parent(&exe, None).is_err());
        assert!(engine_parent(&exe, Some(PathBuf::from("relative"))).is_err());
        assert_eq!(
            engine_parent(&exe, Some(local.clone()))?,
            local.join("Perch").join("Local").join("Engines")
        );
        fs::remove_file(&marker)?;
        fs::create_dir(&marker)?;
        assert!(engine_parent(&exe, Some(local)).is_err());
        fs::remove_dir(&marker)?;
        fs::remove_dir(dir)?;
        Ok(())
    }

    #[test]
    fn only_embedding_headers_are_accepted() {
        fn parse(name: &str, dim: u32, pool: u32) -> Result<String> {
            fn string(buf: &mut Vec<u8>, s: &str) {
                buf.extend((s.len() as u64).to_le_bytes());
                buf.extend(s.as_bytes());
            }
            let mut buf = b"GGUF".to_vec();
            buf.extend(3u32.to_le_bytes());
            buf.extend(1u64.to_le_bytes());
            buf.extend(4u64.to_le_bytes());
            for (key, value) in [("general.architecture", "qwen3"), ("general.name", name)] {
                string(&mut buf, key);
                buf.extend(8u32.to_le_bytes());
                string(&mut buf, value);
            }
            for (key, value) in [
                ("qwen3.embedding_length", dim),
                ("qwen3.pooling_type", pool),
            ] {
                string(&mut buf, key);
                buf.extend(4u32.to_le_bytes());
                buf.extend(value.to_le_bytes());
            }
            string(&mut buf, "tensor");
            buf.extend(1u32.to_le_bytes());
            buf.extend(32u64.to_le_bytes());
            buf.extend(0u32.to_le_bytes());
            buf.extend(0u64.to_le_bytes());
            read_header(&mut buf.as_slice().take(65536), 512 * 1024 * 1024)
        }
        let model = "Qwen3-Embedding-0.6B";
        assert_eq!(parse(model, DIM as u32, 3).unwrap(), model);
        assert!(parse(model, 2560, 3).is_err());
        assert!(parse(model, DIM as u32, 1).is_err());
        for wrong in [
            "Qwen3-0.6B",
            "Qwen3-4B Instruct",
            "Qwen3-Reranker-Embedding",
        ] {
            assert!(parse(wrong, DIM as u32, 3).is_err());
        }
    }

    #[test]
    fn cancelled_before_header_or_connection() -> Result<()> {
        // Even an invalid model must not be inspected after cancellation.
        let err = Worker::start_checked(Path::new("bad"), 1, &|| true)
            .err()
            .context("unexpected worker")?;
        assert_eq!(err.to_string(), "已取消向量计算");
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        for _ in 0..4096 {
            let err = Worker::exchange(
                listener.local_addr()?,
                "test",
                "/v1/models",
                None,
                2,
                &|| true,
            )
            .unwrap_err();
            assert_eq!(err.to_string(), "已取消向量计算");
        }
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        Ok(())
    }

    #[test]
    fn cancellation_after_connect_writes_no_excerpt() -> Result<()> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let checked = std::cell::Cell::new(false);
        let err = Worker::exchange(
            listener.local_addr()?,
            "test",
            "/v1/embeddings",
            Some(b"private synthetic excerpt"),
            5,
            &|| checked.replace(true),
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "已取消向量计算");
        listener.set_nonblocking(true)?;
        let (mut socket, _) = listener.accept()?;
        socket.set_nonblocking(false)?;
        socket.set_read_timeout(Some(Duration::from_secs(2)))?;
        let mut sent = Vec::new();
        socket.read_to_end(&mut sent)?;
        assert!(sent.is_empty());
        Ok(())
    }

    #[test]
    fn startup_probe_can_stop_during_stalled_read() -> Result<()> {
        // The peer accepts TCP but never replies. The second read poll
        // should observe the stop instead of waiting for the model timeout.
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let polls = std::cell::Cell::new(0);
        let err = Worker::exchange(
            listener.local_addr()?,
            "test",
            "/v1/models",
            None,
            5,
            &|| {
                polls.set(polls.get() + 1);
                polls.get() >= 4
            },
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "已取消向量计算");
        Ok(())
    }

    #[test]
    fn loopback_exchange_still_posts_after_checks() -> Result<()> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let addr = listener.local_addr()?;
        let peer = std::thread::spawn(move || -> Result<()> {
            let (mut socket, _) = listener.accept()?;
            socket.set_read_timeout(Some(Duration::from_secs(2)))?;
            let mut received = Vec::new();
            let mut buf = [0u8; 1024];
            while !received.ends_with(b"\r\n\r\nprobe") {
                let n = socket.read(&mut buf)?;
                ensure!(n != 0 && received.len() < 4096, "incomplete probe");
                received.extend_from_slice(&buf[..n]);
            }
            ensure!(
                received.starts_with(b"POST /v1/embeddings HTTP/1.1"),
                "bad route"
            );
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")?;
            Ok(())
        });
        let result =
            Worker::exchange(addr, "test", "/v1/embeddings", Some(b"probe"), 5, &|| false)?;
        peer.join().unwrap()?;
        assert_eq!(result, (200, json!({})));
        Ok(())
    }

    #[test]
    #[ignore = "Set PERCH_QWEN_MODEL to a local GGUF, and PERCH_LLAMA_DIR to the Linux CPU runtime for Linux tests."]
    fn qwen_local_smoke_test() -> Result<()> {
        let path = PathBuf::from(std::env::var_os("PERCH_QWEN_MODEL").context("未指定测试模型")?);
        let (name, fingerprint) = inspect(&path)?;
        eprintln!("{name}  SHA-256 {fingerprint}");
        let texts=[
           "Instruct: Given a search query, retrieve relevant passages from office documents that answer the query\nQuery: 维修人员未持证",
           "电梯维保作业人员无上岗资格证","锅炉水温异常","食堂菜单"
        ].map(str::to_owned);
        let mut engine = Engine::new();
        let vectors = engine.embed(&path, 3, &texts)?;
        assert_eq!(vectors.len(), texts.len());
        assert!(engine.loaded());
        let cosine = |v: &[f32]| vectors[0].iter().zip(v).map(|(x, y)| x * y).sum::<f32>();
        let scores = vectors.iter().map(|v| cosine(v)).collect::<Vec<_>>();
        eprintln!("cosine {scores:?}");
        assert!((scores[0] - 1.).abs() < 1e-5 && scores[1] > scores[2] && scores[1] > scores[3]);
        engine.unload();
        assert!(!engine.loaded());
        assert!(cosine(&engine.embed(&path, 2, &texts[..1])?[0]) > 0.999);
        Ok(())
    }
}
