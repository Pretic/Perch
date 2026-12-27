# Perch 本地模型导入指南

**只搜文件名、可复制的文档正文或查阅原文摘录，无需下载模型。** 截图识字可先在「设置 → 增强 → 文字识别」选用已有的 Windows OCR，点击「检测引擎」。

如需增强功能，在「设置 → 增强」查看对应的「？」帮助。用浏览器在可联网的电脑上下载所需文件，再传到使用 Perch 的电脑。可放在 D 盘的专用文件夹中。请保留导入位置。模型移动后需重新选择。不要使用网络共享、按需下载的占位文件或指向其他目录的链接。

## 按需求选择

| 想做什么 | 准备哪些文件 | 导入位置 |
| --- | --- | --- |
| 按意思查找文档 | llama.cpp 引擎 ZIP 和 Qwen3-Embedding GGUF | 语义模型 → 导入引擎 → 导入模型 |
| 用 Tesseract 识别中英文 | 已安装的 Tesseract 5 和同一文件夹中的中英文语言包 | 文字识别 → Tesseract 5 → 导入语言包 |
| 用 PP-OCRv5 识别中文印刷件 | 同一文件夹中的检测模型、识别模型和微软运行库 | 文字识别 → PP-OCRv5 Mobile → 选择增强包 |

## 语义搜索

Windows 使用本地 CPU 计算。只使用文件名和全文搜索时不需要以下组件。

1. 检查本机是否有 [Visual C++ x64 运行库](https://aka.ms/vc14/vc_redist.x64.exe)。缺少时从微软安装。
2. 从 llama.cpp 上游下载 [b13267 Windows CPU x64 ZIP](https://github.com/ggml-org/llama.cpp/releases/download/b13267/llama-b13267-bin-win-cpu-x64.zip)。保持原始文件，在「设置 → 增强 → 语义模型」选择「导入引擎」。程序只接受 SHA-256 为 `d1ece60cfb215e689e3e75bbfafd9e12f32a063d293e1a8b319710325bc30d01` 的压缩包，不会下载或执行其他压缩包中的程序。
3. 点击「导入模型」选择原有的本地 GGUF 文件。如需下载，请查下表。模型使用者自行核对来源与许可。

Qwen3-Embedding-0.6B 的 Q8_0 GGUF 可直接从[国内魔搭](https://modelscope.cn/models/Qwen/Qwen3-Embedding-0.6B-GGUF/resolve/master/Qwen3-Embedding-0.6B-Q8_0.gguf)或[国际 Hugging Face](https://huggingface.co/Qwen/Qwen3-Embedding-0.6B-GGUF/resolve/main/Qwen3-Embedding-0.6B-Q8_0.gguf)下载，两者任选其一。

国内魔搭仓库请打开「模型文件」，按表中**完整文件名**下载。国际 Hugging Face 链接直接指向单个文件的详情页，点 Download 即可。无需下载整个仓库，也不要把 safetensors 文件改名为 GGUF。

| 功能 | 建议文件 | 国内 | 国际 |
| --- | --- | --- | --- |
| 语义搜索 | Qwen3-Embedding-0.6B-Q8_0.gguf | [魔搭](https://www.modelscope.cn/models/Qwen/Qwen3-Embedding-0.6B-GGUF) | [Hugging Face](https://huggingface.co/Qwen/Qwen3-Embedding-0.6B-GGUF/blob/main/Qwen3-Embedding-0.6B-Q8_0.gguf) |

- **语义搜索**。选中带 Embedding 的文件。导入后到「目录」将一个小文件夹改为「快速语义」，待向量建立后试搜。需要更精细的段落定位时，可为重点目录启用「逐段语义」。

## Tesseract 5 语言包

请先安装 Tesseract 5。程序识别系统 Program Files 或用户本地 Programs 下的 Tesseract-OCR 目录。Windows 自带识别可用时无需安装。

1. 打开[国内 Gitee 镜像](https://gitee.com/mirrors_tesseract-ocr/tessdata_fast)或[国际官方仓库](https://github.com/tesseract-ocr/tessdata_fast)。Gitee 是第三方同步仓库，建议核对下方校验值。
2. 下载[简体中文](https://github.com/tesseract-ocr/tessdata_fast/blob/main/chi_sim.traineddata) chi_sim.traineddata 和[英文](https://github.com/tesseract-ocr/tessdata_fast/blob/main/eng.traineddata) eng.traineddata，保留原名，放在同一文件夹。GitHub 页面点「Download raw file」下载文件。不要另存网页。
3. 在「文字识别」选择「Tesseract 5」，点「导入语言包」，选择直接包含这两个文件的文件夹。检测通过后保存设置。

如需繁体中文，可另建文件夹，放入 [chi_tra.traineddata](https://github.com/tesseract-ocr/tessdata_fast/blob/main/chi_tra.traineddata) 和英文语言包。简体与繁体语言包在同一目录时优先使用简体。

## PP-OCRv5 Mobile 增强包

**两个模型在仓库中的原名都是 inference.onnx。** 下载第一份后先改名，再下载第二份，避免覆盖。

| 所需文件 | 国内 | 国际 | 保存文件名 |
| --- | --- | --- | --- |
| 文字检测 | [魔搭](https://www.modelscope.cn/models/PaddlePaddle/PP-OCRv5_mobile_det_onnx) | [Hugging Face](https://huggingface.co/PaddlePaddle/PP-OCRv5_mobile_det_onnx/blob/main/inference.onnx) | det.onnx |
| 文字识别 | [魔搭](https://www.modelscope.cn/models/PaddlePaddle/PP-OCRv5_mobile_rec_onnx) | [Hugging Face](https://huggingface.co/PaddlePaddle/PP-OCRv5_mobile_rec_onnx/blob/main/inference.onnx) | rec.onnx |

第三个文件是微软的 **ONNX Runtime 1.22.0，Windows x64 CPU 版**。从以下官方渠道任选一个。没有列入未经核实的第三方 DLL 下载站。

- [GitHub ZIP](https://github.com/microsoft/onnxruntime/releases/download/v1.22.0/onnxruntime-win-x64-1.22.0.zip) 解压后，从 lib 文件夹取出 onnxruntime.dll。
- [微软 NuGet 包](https://www.nuget.org/packages/Microsoft.ML.OnnxRuntime/1.22.0) 在页面点「Download package」，用解压工具打开 .nupkg 或将其后缀改成 .zip 再解压。从 runtimes/win-x64/native 取出 onnxruntime.dll。

把 det.onnx、rec.onnx 和 onnxruntime.dll 放在同一文件夹的第一层。字符表由 Perch 提供。选择「PP-OCRv5 Mobile」，点「选择增强包」选中这个文件夹。检测通过后保存设置。若校验失败，请检查文件名和版本，尤其留意 Windows 隐藏扩展名造成的重复后缀。

**后台收录与手动识别分开控制。** 只用截图识字，无需开启后台识别。要搜索图片或扫描件，请给所在目录启用全文或语义索引，再在「文字识别」开启后台识别，勾选「扫描 PDF」或「图片」并保存。处理 PDF 时还需在收录范围中包含 PDF。

## 文件校验

在文件所在目录打开 PowerShell，执行下面的命令可查看该目录所有文件的 SHA-256。逐项对比下表，英文字母的大小写不影响结果。命令只读取文件。

~~~powershell
Get-ChildItem -File | Get-FileHash -Algorithm SHA256 | Format-List Path, Hash
~~~

| 文件 | SHA-256 |
| --- | --- |
| Qwen3-Embedding-0.6B-Q8_0.gguf | 06507c7b42688469c4e7298b0a1e16deff06caf291cf0a5b278c308249c3e439 |
| chi_sim.traineddata | a5fcb6f0db1e1d6d8522f39db4e848f05984669172e584e8d76b6b3141e1f730 |
| eng.traineddata | 7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2 |
| det.onnx | a431985659dc921974177a95adcfbb90fd9e51989a5e04d70d0b75f597b6e61d |
| rec.onnx | da72dc72ca4dc220df0dfde68c1dedc31c58d3e76a25871122e5056227d50092 |
| onnxruntime.dll | 579b636403983254346a5c1d80bd28f1519cd1e284cd204f8d4ff41f8d711559 |

PP-OCRv5 的两个模型和运行库必须与上表一致。若仓库文件更新，可在 Hugging Face 文件历史中找到校验值相符的版本。其他文件的校验值用于核对表中示例版本，不适用于所有量化版本。下载渠道可能变更，同名文件请在导入前确认来源和版本。
