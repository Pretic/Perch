# 构建与测试 Perch

作者 · Pre by LINUX DO

下列命令均在仓库根目录执行。需要 Rust 1.92 或更高版本、Python 3.11 或更高版本和本机 C 工具链。JavaScript 回归测试使用 Node.js 22 或更高版本。保留仓库内的锁文件。首次编译会由 Cargo 取得依赖，网络受限时可事先准备缓存。

## 先验证源码

```sh
python3 scripts/check_public.py
python3 scripts/check_rust_licenses.py
python3 scripts/check_boundaries.py
cargo test --locked --workspace
node scripts/test_offline.js
```

在 Linux 上另可运行安装器测试。Windows 原生检查用 x64 开发者终端和下方的便携构建脚本。特定系统的测试范围见[持续集成](../.github/workflows/ci.yml)。测试需要真实模型、独立大型语料或大量磁盘写入时使用显式开关，默认测试不会下载用户模型。

## Linux 和 macOS

```sh
cargo build --locked --release -p perch-desktop
python3 scripts/cli_smoke.py target/release/Perch
python3 scripts/pack_core.py target/release/Perch ../release
```

请在目标系统和目标架构上执行。Linux 需要 C 编译工具和链接器，macOS 需要 Xcode 命令行工具。输出的压缩包包括本机命令、[使用说明](../docs/CLI.md)和授权声明。它不含 Windows 运行库。不要把文件路径和真实输出作为 CI 样本上传。

## 准备 Windows 运行库

纯源码仓库不含 Windows DLL。以下第一条命令会联网，从微软 NuGet 和 PDFium 构建项目获取指定归档。已包含运行库的构建材料只需验证。Windows 终端可将 `python3` 替换为 `py -3`。

```sh
python3 scripts/windows_runtime.py fetch
python3 scripts/windows_runtime.py verify
```

离线构建时可从[官方 WebView2 SDK 包](https://api.nuget.org/v3-flatcontainer/microsoft.web.webview2/1.0.3800.47/microsoft.web.webview2.1.0.3800.47.nupkg)和[PDFium x64 压缩包](https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F8206/pdfium-win-x64.tgz)取得原件，分别存为同一目录下的 `web.nupkg`、`pdf.tgz`，在干净源码目录执行 `python3 scripts/windows_runtime.py from-archives /path/to/archives`。脚本验证两个归档及选出的 22 个文件，不接受其他版本或覆盖本地运行目录。

## Windows 本机便携构建

准备 x86_64-pc-windows-msvc Rust 工具链、Visual Studio 的 C++ 桌面工具和 Windows SDK。完成依赖准备后运行 `scripts\Build-Portable.cmd`。脚本测试关键模块，在 `dist` 生成便携版压缩包。MSVC 自编译产物需要重新核对其运行时依赖。

## 在 Linux 上构建 Windows 安装包

需要 Rust 的 Windows GNU 目标、MinGW-w64 x64 GCC、windres、binutils、wixl 和 msitools。先准备 Windows 运行库，再执行下列命令。发布目录须在源码树外。使用新的空目录，避免旧构建混入。

```sh
rustup target add x86_64-pc-windows-gnu
cargo test --locked --manifest-path installer/Cargo.toml
python3 -B installer/test_payload.py
python3 -B package_release.py ../release --msi
python3 -B installer/test_transaction.py ../release/Perch-1.0.1.msi
python3 -B scripts/check_delivery.py ../release
```

`--msi` 保留用于核查的中间文件，面向用户提供 Setup EXE。详见[安装流程和事务检查](../installer/README.md)。发布时只选取已核验的文件，保留许可和致谢。发布前检查二进制中的本机路径，建议在固定的无个人标识的构建目录中编译，或设置 Rust 的 `--remap-path-prefix`。

## 额外验证

- 运行 `python3 scripts/check_rust_licenses.py --archives` 会核对 Cargo 缓存中的归档，需预先取得所有锁定版本，包括跨平台和构建依赖。
- 设置 `PERCH_TEST_LLAMA_ZIP` 为[指定的原始引擎压缩包](../docs/LOCAL-MODELS.md)的本地绝对路径，再运行 `cargo test --locked -p perch-desktop --lib engine_import -- --include-ignored`。此测试核对导入和文件变更，不运行包内的引擎。
- 在临时磁盘空间充足的机器上，可执行 `cargo test --locked -p perch-desktop --lib -- repeated_interrupted_writer_restarts stress_restart_and_autosave --ignored`，验证中断恢复和便签保存。
- `qa-stdio` 和 `field-qa` 用于专门测试。面向用户的构建不启用这两个特性。正式发布前仍需在目标系统核对安装、卸载、文件操作及可选组件。
