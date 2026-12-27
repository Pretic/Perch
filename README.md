![Perch | 一款开源离线文件及全文综合检索工具。知更鸟停在翻开的书页上，远山与书脊相连。](docs/images/cover.webp)

# Perch | 一款开源离线文件及全文综合检索工具

**[下载 Windows 安装版](https://github.com/Pretic/Perch/releases/download/v1.0.1/Perch-1.0.1-Setup-x64.exe)**　·　[Windows 便携版](https://github.com/Pretic/Perch/releases/download/v1.0.1/Perch-1.0.1-Portable-x64.zip)　·　[全部版本与校验值](https://github.com/Pretic/Perch/releases)　·　[使用指南](perch/使用说明.txt)　·　[模型下载](#本地语义检索)

Windows 上连按两次 <kbd>Ctrl</kbd>，输入文件名、拼音或扩展名就能找文件。只记得文档里的一句话？按 <kbd>Ctrl</kbd> + <kbd>F</kbd> 查正文，在结果旁边读原文、核对表格。**日常检索可离线使用，无需账号、模型或 API Key。**

**v1.0.1**　·　作者 **Pre by LINUX DO**　·　[MITNC-1.0 许可与限制](#许可)

## 下载与使用

> **日常使用推荐安装版，不推荐使用便携版。** 便携版默认把索引和设置放在程序目录，清理文件夹时容易误删，升级也需手动解压。

| 平台 | 选择版本 | 使用方式 |
| --- | --- | --- |
| Windows 11 x64 | [安装版 EXE](https://github.com/Pretic/Perch/releases/download/v1.0.1/Perch-1.0.1-Setup-x64.exe) | 推荐日常使用，安装到当前用户 |
| Windows 11 x64 | [便携版 ZIP](https://github.com/Pretic/Perch/releases/download/v1.0.1/Perch-1.0.1-Portable-x64.zip) | 完整解压到独立可写目录，运行 `Perch.exe` |
| Linux x86_64 | [命令行版](https://github.com/Pretic/Perch/releases/download/v1.0.1/Perch-1.0.1-Linux-x64-Core.tar.gz) | 预编译包需要 glibc 2.39 或更高版本及 libgcc_s |
| macOS · Apple 芯片或 Intel | [从源码构建](#linux-与-macos) | 目前提供命令行检索核心 |

Windows 桌面版需要 [Microsoft Edge WebView2 运行时](https://developer.microsoft.com/microsoft-edge/webview2/)。安装程序尚未进行代码签名，请从本仓库的 [Releases](https://github.com/Pretic/Perch/releases/latest) 下载并核对 SHA-256。

1. **选目录。** 打开「目录」，先添加一个常用的资料文件夹。文件名索引就绪后，双击 <kbd>Ctrl</kbd> 即可搜索。
2. **查正文。** 偶尔检索可以直接按 <kbd>Ctrl</kbd> + <kbd>F</kbd> 临时查找。经常翻阅的目录建议开启「全文」，收录进度和无法读取的文档可在「索引」中查看。
3. **打开或定位。** 按 <kbd>Enter</kbd> 打开文件，<kbd>Ctrl</kbd> + <kbd>Enter</kbd> 定位到所在文件夹，<kbd>Esc</kbd> 收起快捷窗。

![一图看懂本地搜索。选择资料夹，双击 Ctrl 搜索，定位原文。文件名、拼音、全文和可选的本地语义检索都可离线使用。](docs/images/overview.webp)

### 检查更新

打开 **设置 → 其他 → 软件更新**，点击「检查更新」。默认不自动联网。也可以开启每天自动检查，发现新版本时只提醒，确认后才下载。

- **安装版**会校验安装包的大小和 SHA-256，再打开升级向导。按提示完成升级，沿用安装位置和本机资料库。
- **便携版**会下载并定位校验通过的 ZIP，方便自行解压。不会改写正在使用的程序或数据。
- **离线使用**时保留默认设置即可。需要更新时，可从其他电脑下载[正式版](https://github.com/Pretic/Perch/releases/latest)后拷入。[查看更新与本机数据说明](docs/LOCAL-UPGRADE.md)

## 从一份改造方案查到一笔预算

以下配图使用虚构的「青岚公园」项目，在测试环境中演示 Windows 操作。点击图片可放大查看。

### 先找到那份定稿

双击 <kbd>Ctrl</kbd>，输入 `青岚 改造方案 .docx`。项目名和文件名不必连着写，结尾的 `.docx` 只匹配这一种扩展名。

![Perch 晨曦主题。双击 Ctrl，输入青岚、改造方案和 .docx，在快捷窗中找到定稿、送审稿和初稿。](docs/images/perch.webp)

### 只记得“夜间照明”四个字

在「全文」中输入 `夜间照明`。左侧列出提到这个词的文件，右侧显示选中段落的上下文。比如定稿里写明了每晚 22:00 后主路灯光调至半亮。

![晨曦主题下查找夜间照明，右侧预览改造方案中的命中段落。](docs/images/full-text.webp)

### 只看表格里的那一行

在速搜中输入 `.xlsx`，按空格锁定类型，再按 <kbd>Ctrl</kbd> + <kbd>F</kbd> 查正文。选中预算表，沿着高亮行核对数量、单位、单价和小计。涉及公式或合并单元格时，请打开原表确认。

![月栖主题下选中预算明细，夜间照明一行显示 45 盏、单价 720 元、合计 32,400 元。](docs/images/spreadsheet.webp)

### 初稿和定稿，预算差在哪里？

打开「智能查找」，在两段原文上分别点「对照」。两份方案的灯具单价都是 720 元，数量从 36 盏增加到 45 盏，正好解释了多出的 6,480 元。Perch 能标出部分数字、单位和限定词差异，方便回到原文逐项核对。

![两段原文并排对照，初稿的 36 盏、25,920 元与定稿的 45 盏、32,400 元分别高亮。](docs/images/compare.webp)

同一份定稿在项目、报送和归档目录各存了一份？查正文时可以合并相同副本，展开后仍能按路径逐一打开。文件名速搜保留所有位置，原文件不受影响。

## 快捷窗与常用工具

![左侧普通快捷窗保留刚才查看的结果和已打开标记，右侧 P 模式先展示首项。](docs/images/quick.webp)

| 想做什么 | 默认操作 |
| --- | --- |
| 接着翻下一份材料 | 普通快捷窗打开文件后，默认 10 分钟内再次双击 <kbd>Ctrl</kbd>，可以回到刚才那一页，查看已打开标记 |
| 先看最可能的一项 | 连按 4 次 <kbd>Ctrl</kbd> 进入 P 模式，按 <kbd>↓</kbd> 展开。触发次数可设为 4 至 10 次，也可关闭 |
| 区分新旧文件格式 | 输入 `成果 .doc` 只找 `.doc`，不会混入 `.docx`。同样适用于 `.xls`、`.ppt` 等后缀 |
| 让常用文件靠前 | 「设置 → 搜索」中开启「记住速搜选择」。同一搜索词下的选择会影响排序，明确指定的文件类型仍然生效。[查看排序机制](docs/RANKING.md) |
| 保存附件到正在浏览的目录 | 从支持的「另存为」窗口切到资源管理器，打开目标文件夹，再切回来。核对保存位置和文件名后确认 |
| 快速启动与计算 | 输入 `PowerShell` 启动程序。启用计算器后，输入 `45×720`，按 <kbd>Enter</kbd> 复制结果 |

若其他工具也使用双击 Ctrl 或文件夹跟随，可在「设置 → 快捷键」更换按键，或关闭其中一方的自动跟随。

### 截图识字

速搜输入「截图」并按回车，框选通知后点击工具栏的「文」。提取结果默认保留换行，可以校对、修改后再复制。

![本地截图识字示例。左侧为试灯安排图片，右侧为可编辑的时间、地点和注意事项。](docs/images/ocr.webp)

手动识字和后台识别可以单独使用。后台识别默认关闭。需要搜索扫描 PDF 或图片时，在「设置 → 增强 → 文字识别」选择识别范围并检测引擎。支持 Windows OCR，也可配置 [Tesseract 5 或 PP-OCRv5 Mobile](docs/LOCAL-MODELS.md)。

### 多主题切换

「设置 → 外观」提供晨曦、云白、星霓、月栖四套固定主题和随本地时间变化的流光。主窗口、快捷窗和文件夹跟随栏会一起换色。

![设置中的五款主题，以及同一组搜索结果在云白和月栖主题下的显示效果。](docs/images/theme-guide.webp)

<details>
<summary>放大查看五款主题，并对比云白和星霓下的表格预览</summary>

![外观主题选择器，从左到右为晨曦、云白、星霓、月栖和流光。](docs/images/themes.webp)

![同一份预算表在云白和星霓主题下的预览。](docs/images/cloud-neon.webp)

</details>

## 本地语义检索

如果只记得“晚上几点调暗路灯”，可以试着按大意找相关段落。Windows 版可选用本地 CPU 计算相似度，返回文档和原文片段，时间和数字仍以原件为准。

**Qwen3-Embedding-0.6B GGUF** 推荐使用 `Qwen3-Embedding-0.6B-Q8_0.gguf`，约 639 MB。下面两个渠道任选其一，只需下载这个文件。

| 渠道 | 直接下载 | 查看来源 |
| --- | --- | --- |
| 国内 · 魔搭社区 | [下载 Q8_0 GGUF](https://modelscope.cn/models/Qwen/Qwen3-Embedding-0.6B-GGUF/resolve/master/Qwen3-Embedding-0.6B-Q8_0.gguf) | [Qwen 官方模型库](https://www.modelscope.cn/models/Qwen/Qwen3-Embedding-0.6B-GGUF) |
| 国际 · Hugging Face | [下载 Q8_0 GGUF](https://huggingface.co/Qwen/Qwen3-Embedding-0.6B-GGUF/resolve/main/Qwen3-Embedding-0.6B-Q8_0.gguf) | [文件详情与校验值](https://huggingface.co/Qwen/Qwen3-Embedding-0.6B-GGUF/blob/main/Qwen3-Embedding-0.6B-Q8_0.gguf) |

1. 另行下载配套的 [llama.cpp b13267 · Windows CPU x64 引擎 ZIP](https://github.com/ggml-org/llama.cpp/releases/download/b13267/llama-b13267-bin-win-cpu-x64.zip)，保留原压缩包。缺少运行库时请从微软获取 [Visual C++ x64 运行库](https://aka.ms/vc14/vc_redist.x64.exe)。
2. 在「设置 → 增强 → 语义模型」依次选择「导入引擎」和「导入模型」。请保留 GGUF 文件的本地路径。
3. 在「目录」为一个小文件夹开启「快速语义」，待索引就绪后试搜。经常查具体条款的目录可以选「逐段语义」，建库时间和磁盘用量会随正文数量增加。

离线电脑可以从其他电脑拷入上述文件。[本地组件导入指南与 SHA-256](docs/LOCAL-MODELS.md)

## 本机数据与隐私

- 文件名、正文及语义检索在本机完成。索引可能含路径、正文片段、OCR 结果和向量，资料库未额外加密。请只收录有权处理的目录。
- 安装版默认资料库为 `%LOCALAPPDATA%\Perch\Local\Data`，便携版使用程序旁的 `Data` 目录。迁移后以「索引」页显示的位置为准。[数据位置与备份](docs/LOCAL-UPGRADE.md)
- 主动使用网页搜索时，查询会交给浏览器和所选网站。反馈问题请使用虚构样本，避免公开个人资料库、原文件或含路径的截图。[安全反馈](SECURITY.md)

全文检索支持文本、PDF、Office、部分 WPS 和 OFD 文档。加密、损坏、部分旧格式和扫描件可能无法直接提取正文。可在「索引」查看待检查文件。[支持范围与限制](perch/使用说明.txt) · [OFD 说明](docs/OFD.md)

## Linux 与 macOS

两者共用文件名、拼音和全文检索核心。当前命令行版按次运行，文件变更后需重新执行 `index`。桌面界面、系统热键、截图和模型管理目前仅在 Windows 版提供。

<details>
<summary>从源码构建并试搜一份临时文档</summary>

准备 Rust 1.92 或更高版本和本机 C 编译工具，在仓库根目录运行下列命令。

```sh
cargo build --locked --release -p perch-desktop
demo="$(mktemp -d)"
mkdir "$demo/docs"
printf '技术评审定于周三举行\n' > "$demo/docs/会议纪要.txt"
./target/release/Perch --data "$demo/index" index --full-text "$demo/docs"
./target/release/Perch --data "$demo/index" search --full-text 技术评审
```

使用 Linux 预编译包时，略过编译步骤并将命令中的 `./target/release/Perch` 换成 `./Perch`。PDF 需要单独提供对应平台的 PDFium。[命令行与 JSON 输出](docs/CLI.md)

</details>

## 开发与贡献

[构建与测试](perch/BUILD.md) · [模块边界](docs/ARCHITECTURE.md) · [Windows 安装器](installer/README.md) · [贡献指南](CONTRIBUTING.md) · [持续集成](.github/workflows/ci.yml)

## 友情链接

[LINUX DO](https://linux.do/) · 感谢佬友们在社区分享的开发经验和实用工具。Perch 是个人独立项目。

## 许可

Perch 项目自有且有权按本协议发布的内容使用 **[MIT + NO CLAUDE，MITNC-1.0](LICENSE)**，标识为 `LicenseRef-MITNC-1.0`。项目源码免费公开。许可对特定主体设有限制，不符合 OSI 的开放源代码定义。许可允许符合条件的个人和企业商用，再分发时须保留相关声明和第 2 条限制。完整条款以英文许可文件为准。

已按 MIT 许可的早期贡献仍保留其[原始声明](perch/licenses/Original-MIT.txt)和[后续声明](perch/licenses/Perch-MIT.txt)。第三方组件、数据和模型各自适用其原有条款。请查阅[依赖许可与来源](docs/LICENSES.md)。
