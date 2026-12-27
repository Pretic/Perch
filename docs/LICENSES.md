# 发布许可与依赖核对

## 适用范围

[项目许可](../LICENSE)采用 [MITNC-1.0 原文](https://github.com/the-shop/mitnc/blob/main/versions/MITNC-1.0/LICENSE)及项目版权声明。第 2 条限定的主体包括 Anthropic、关联方，以及在条款限定情形下的代理人和自动系统。第 2(c) 条说明公开托管及独立第三方用户的情形。请勿把它标作普通 MIT 或笼统的非商业许可。[OSI 定义第 5 条](https://opensource.org/osd)要求不得歧视个人或群体。

早期已按 MIT 提供的内容保留其声明。发布包含这些内容的副本时，请同时保留 [Original-MIT.txt](../perch/licenses/Original-MIT.txt) 和 [Perch-MIT.txt](../perch/licenses/Perch-MIT.txt)。对没有权利重新许可的代码、素材和第三方组件，项目许可不改变原有权利与条件。

## 依赖清单

| 范围 | 文件 | 核对方式 |
| --- | --- | --- |
| Rust、构建及测试依赖 | [版本清单](../perch/licenses/Rust-Inventory.json)、[许可正文](../perch/licenses/Rust-Dependencies.txt) | 用每份 Cargo.lock 中的名称、版本和归档摘要对应上游许可及附加通知 |
| Windows 原生组件、字典、OCR、语义引擎 | [来源与边界](THIRD-PARTY-RUNTIME.md)、[Windows 文件清单](../scripts/windows-runtime.json) | 对照实际随附的二进制、字典及各自版本的声明 |
| 文档解析 | [WPS 相关依赖](../perch/licenses/WPS-Rust-Licenses.txt)、[Zstandard](../perch/licenses/Zstd-LICENSE.txt) | 额外保留 Rust 封装所包含的原生库许可和数据声明 |
| 可选模型和运行时 | [使用指南](LOCAL-MODELS.md) | 用户自行从相应上游取得。若改变打包方式，须重新检查再分发权 |

v1.0.1 的五份锁文件共涉及 108 个注册表包名、112 个不同的包名与版本组合。统计涵盖各平台、测试和构建依赖，单个程序只会链接其中一部分。

- 包的许可表达式包含 AND 时必须同时处理所列要求。例如 encoding_rs 的 BSD-3-Clause、unicode-ident 的 Unicode-3.0 以及 zstd-sys 的两项 BSD 条件。对 r-efi 使用 MIT 选项。Zstandard 原生库使用 BSD 选项。
- 工具链通知包括 Rust 标准库、MinGW-w64 运行时及 GCC 运行库例外。Windows 系统库和本机外部应用不随程序复制。不同工具链、目标平台和原生 SDK 会改变实际条件。制作 macOS 二进制前还需核对构建时的 Apple SDK 协议及签名、公证要求。
- WebView2Loader 与系统 WebView2 Runtime 单独管理。Windows 产品仅携带前者及其上游声明。PDFium 的许可目录随 Windows 成品保留，纯源码仓库提供核验脚本、出处和致谢。

## 重新构建时

先运行 `python3 scripts/check_rust_licenses.py`。缓存齐全后增加 `--archives` 核对归档和许可正文。更换依赖时先人工核对许可和嵌入资源，再按脚本说明更新清单并复查差异。请勿直接将新增许可证加入已检查范围。工具检查无法代替权利归属确认或对新条款的判断。

不要把系统目录里的 Visual C++ DLL、第三方运行时整包、已导入的模型或签名证书加入源码和安装包。公开发行的每个平台都应独立检查实际文件和对应声明。
