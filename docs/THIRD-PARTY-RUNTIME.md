# 第三方运行库与资料

本项目的许可证只适用于有权以该许可发布的项目内容。第三方代码、字典、运行库和模型继续适用各自的许可。打包者须随程序保留适用的版权、许可、免责条款和必要的致谢。请勿将整个开发机运行目录直接复制到公开发布包。

## 随程序交付

| 组件 | 用途和适用范围 | 许可与核验依据 |
| --- | --- | --- |
| [SQLite](https://www.sqlite.org/copyright.html) | 索引、全文和本地设置 | 上游将 SQLite 交付代码置于公有领域。Rust 封装另有许可。 |
| [Zstandard](https://github.com/facebook/zstd) | 正文压缩 | 采用 BSD-3-Clause 选项。[许可文件](../perch/licenses/Zstd-LICENSE.txt)与锁定的 zstd-sys 内原生库许可一致。 |
| [pinyin-data 0.15.0](https://github.com/mozillazg/pinyin-data/tree/v0.15.0) | 经 pinyin 0.11.0 生成拼音数据 | [MIT 许可](../perch/licenses/pinyin-data-LICENSE.txt)。 |
| [PaddleOCR 字符表](https://github.com/PaddlePaddle/PaddleOCR/blob/main/ppocr/utils/dict/ppocrv5_dict.txt) | 源码中的 ppkeys.txt，可编入程序 | [Apache 2.0](../perch/licenses/OCR/PaddleOCR-License.txt)。原始字典未改动，[来源与可选文件说明](../perch/licenses/OCR/SOURCES.txt)。 |
| [Microsoft.Web.WebView2 1.0.3800.47](https://www.nuget.org/packages/Microsoft.Web.WebView2/1.0.3800.47) | Windows x64 窗口加载器 | 此版 NuGet 包的[许可](../perch/licenses/WebView2-LICENSE.txt)和[通知](../perch/licenses/WebView2-NOTICE.txt)与对应 DLL 一并保留。另需本机 [WebView2 Runtime](https://learn.microsoft.com/microsoft-edge/webview2/concepts/distribution)。 |
| [PDFium Windows x64](https://github.com/bblanchon/pdfium-binaries/releases/tag/chromium%2F8206) | Windows PDF 解析与预览，161.0.8206.0，无 V8 | Windows 发行包内 runtime/pdfium-licenses/ 保留打包项目的 MIT 许可、VERSION 和全部 18 份上游组件文件。另附 [IJG、FreeType 等致谢](../perch/licenses/vendors/PDFium-Credits.txt)。 |

Rust 依赖声明及相应许可见 [perch/licenses](../perch/licenses)。Linux 和 macOS 的命令行包不带 Windows DLL。自行添加 PDFium 等原生库时，应保留对应平台和构建版本的完整声明。

### 文件核对

下列值为 SHA-256。使用上游原件比对字节和许可文件，更新依赖时应同步复核。文件校验不能代替对来源和再分发条款的判断。

| 文件 | SHA-256 |
| --- | --- |
| WebView2 包内 runtimes/win-x64/native/WebView2Loader.dll | `86545b66cdb0603bc26b626fb9ad610cb6e71f28d468f5ea66df23b03dda96d5` |
| [pdfium-win-x64.tgz](https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F8206/pdfium-win-x64.tgz) | `6b24b1d1247e2471ef90042546ec8500bffc3d6948b03c367bc148e87dd45489` |
| PDFium 包内 bin/pdfium.dll | `6cf559f7cfc9b780802a2416494b3b3043f67be8e09b08037a3b35e6a7002f8b` |
| perch/src/ocr/ppkeys.txt | `d1979e9f794c464c0d2e0b70a7fe14dd978e9dc644c0e71f14158cdf8342af1b` |

## 由用户另行准备

- **Visual C++ 运行库**。不附带可再发行安装器、合并模块或单独的 MSVCP、VCRUNTIME 文件。部分可选组件需要它们。请通过 [Microsoft 官方下载页](https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist?view=msvc-170) 安装受支持的 x64 运行库。免费发布不自动获得[再分发许可](https://learn.microsoft.com/cpp/windows/redistributing-visual-cpp-files?view=msvc-170)。
- **本地语义检索**。Windows x64 对应 [llama.cpp b13267 官方 CPU 压缩包](https://github.com/ggml-org/llama.cpp/releases/download/b13267/llama-b13267-bin-win-cpu-x64.zip)。此 ZIP 共 27,237,007 字节，SHA-256 为 `d1ece60cfb215e689e3e75bbfafd9e12f32a063d293e1a8b319710325bc30d01`。52 个文件位于压缩包根目录，其中包括 llama-server.exe、llama-server-impl.dll、llama-common.dll、llama.dll、mtmd.dll、ggml.dll、ggml-base.dll、ggml-cpu 系列、libomp.dll 和 LICENSE-LLVM-OpenMP。上游包不含 VC++ 运行库。嵌入模型需另备。打包时排除本地已导入的运行目录。若计划自行分发，还需核对内嵌的前端资源、字体、BoringSSL、JSON、HTTP、OpenMP 和其他依赖声明。
- **文字识别**。Windows 原生识别依赖本机系统组件。选择其他引擎时，自行安装 [Tesseract](https://github.com/tesseract-ocr/tesseract) 及语言数据，或准备相应的 PP-OCRv5 模型与 ONNX Runtime。相关许可副本用于说明来源，不代表发行包内包含这些文件。分发 Tesseract 预编译版时还需核对 Leptonica 及实际编入的 JPEG、TIFF 等图像解码库。
- **格式转换**。部分操作调用本机另外安装的 Microsoft Office 或 LibreOffice。项目未附带这些办公套件。使用者自行遵守相应许可。

## 资源与发布检查

界面使用本地 SVG、ICO 和系统字体。仓库保留图标生成脚本。发布者还需确认品牌图形来源及使用权。开发与测试用的浏览器、字体、转换软件等工具无需随应用分发。请保留第三方许可中的原作者和联系信息，不要用项目名替换。
