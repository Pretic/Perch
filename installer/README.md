# Perch v1.0.1 · Windows 安装器

作者 · Pre by LINUX DO

安装程序为 Windows 11 x64 当前用户构建。使用系统的 Microsoft Edge WebView2 运行时呈现安装页，以 Windows Installer 处理安装、修复和卸载。本目录不参与 macOS 或 Linux 的命令行程序安装。

## 安装与维护

- 安装版在 `%LOCALAPPDATA%\Perch\Local` 保存资料库。迁移过索引时请保留 `.perch-index.json` 和迁移目录。外部模型请保留在导入时的位置。
- 全新安装默认使用 `%LOCALAPPDATA%\Programs\Perch`。选择其他位置时请使用本机固定磁盘上的可写空目录，避开云同步区、资料库、链接和网络盘。便携版请完整解压到全新的空目录，在程序旁的 `Data` 目录建立独立资料库，不参与安装版升级。
- 可识别的较低版本可在原位置升级。本产品同一版本可修复。正常退出等待超过 8 秒时，可重试或显式选择「强制关闭」。后者可能中断文件操作、丢失未保存内容。便携实例请单独退出。
- 若注册位置、产品状态、用户范围或安装标记存在冲突，请先核对系统安装记录和原安装包。卸载不会清理用户资料库，不会删除程序目录中的外来文件。

## 构建与分发

在源码根目录准备 Python 3.11 以上、Rust 1.92 以上、`x86_64-pc-windows-gnu` 标准库、MinGW-w64、wixl 和 msitools。根据根目录 README 准备对应的 Windows 依赖后，从 Linux 运行下列命令。

```sh
python3 scripts/windows_runtime.py verify
python3 -B installer/test_payload.py
python3 package_release.py ../release --msi
python3 scripts/check_delivery.py ../release
```

`--msi` 额外保留审核用的中间包。普通用户只需运行 Setup EXE，无需直接调用 MSI。安装前可点击标题栏「许可协议 · MITNC」阅读内置的根目录 LICENSE。随附的原有贡献和第三方组件保留各自许可。打包检查会拒绝缺失的必要声明以及误放入程序目录的 Visual C++ 运行库 DLL。若自行启用依赖该运行库的可选功能，请从 Microsoft 官方渠道安装相应运行库。

安装器编译时绑定 `PERCH_SETUP_MSI` 和 `PERCH_SETUP_SUMS_SHA256`。脚本比对文件与清单、安装包与嵌入内容、图标和产品标识。安装向导还会在事务成功后核对安装目录文件，校验失败时不自动启动程序，请用原安装包修复。收到重启提示时请先重启 Windows。

## 后续升级与回滚

每次发布新版本时更新三段 ProductVersion 和 ProductCode，保持 UpgradeCode 不变。MSI 先检查安装范围、版本、目录和重复安装状态，检测到相同版本的其他产品或更高版本会停止。只在同版修复时使用 REINSTALL。正常升级会在 InstallInitialize 与 ProcessComponents 之间移除已核实的旧产品。若检测到事务回滚被禁用，安装器会停止升级。安装后核验在 MSI 事务外执行。

Windows 注册位置为 `HKCU\Software\Perch\Installer`。安装器默认创建开始菜单快捷方式，桌面快捷方式可选。首次安装不主动启用登录启动。仅在原启动命令与安装位置相符时迁移或移除该项。

## 验证

界面测试需要 Python Playwright 与 Chromium。可设置 `PERCH_TEST_BROWSER` 指定本机浏览器。下列命令在源码根目录运行，替换示例 MSI 文件路径后使用。核对安装表不会实际安装软件。

```sh
cargo test --manifest-path installer/Cargo.toml --locked
python3 -B installer/ui_test.py
python3 -B installer/test_transaction.py ../release/candidate.msi
python3 -B installer/check_upgrade.py --expect-blocked ../test/higher.msi ../release/candidate.msi
python3 -B installer/check_upgrade.py ../test/lower.msi ../release/candidate.msi
```

最后两项分别验证拒绝覆盖已安装的更高版本、允许从较低版本升级。检查使用同一产品系列、不同 ProductCode 的真实安装包。

Windows 终验请用普通用户和隔离资料，覆盖中文和空格目录、取消、同版修复、拒绝降级、卸载后资料留存、高缩放和托盘运行。强制退出与故障回滚测试只对可丢弃的测试内容执行。另见 [退出流程自测](diagnostic/README.md)。

## 可选签名

常规构建不会接触签名凭据。已有受信任的签名证书和 Windows SDK 时，可用 `Sign-Release.ps1` 对安装器副本签名。该脚本仅处理最外层 EXE，使用当前账户证书库与 HTTPS 时间戳服务。请勿将证书私钥、口令或签名凭据提交到仓库。签署主程序或 MSI 时需在对应封装阶段进行，重新生成清单与校验值，并复测最终交付文件。
