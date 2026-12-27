# Perch 命令行检索核心

作者 · Pre by LINUX DO

本包支持本机文件名、拼音与关键词全文检索，输出 JSON。当前命令行版按次运行，结束后不留守护进程，不提供桌面热键、截图窗口、OCR 识别或语义模型管理。

## 快速验证

在解压目录打开终端。以下命令使用临时的合成文档和独立索引。

```sh
./Perch --version
./Perch capabilities
demo="$(mktemp -d)"
mkdir "$demo/docs"
printf '第一轮技术评审材料\n' > "$demo/docs/会议记录.txt"
./Perch --data "$demo/db" index "$demo/docs"
./Perch --data "$demo/db" search 会议
./Perch --data "$demo/db" index --full-text "$demo/docs"
./Perch --data "$demo/db" search --full-text 技术评审
./Perch --data "$demo/db" status
```

## 日常使用

- 省略 --data 时，Linux 使用 $XDG_DATA_HOME/Perch/Data，变量不可用时使用 ~/.local/share/Perch/Data。macOS 使用 ~/Library/Application Support/Perch/Data。此处使用 UTF-8 路径。每个索引目录对应一套独立资料库。
- 首次执行 index 默认只建文件名索引。--full-text 为本次指定目录开启正文，后续刷新保持既有选择。执行 index 会刷新此资料库全部已添加目录。被收录目录请与索引目录分开。暂不支持通过命令行移除单个目录。
- search 默认搜索名称。search --full-text 只查询已有正文索引，标题也可命中。两种搜索首屏均最多返回 80 项。status 的 indexed 为没有错误的文档条目数，skippedOrFailed 为跳过或失败的文档条目数。index 的 unrepresentablePaths 统计本次跳过的非 UTF-8 路径或目录入口。
- 初次试用可用 TXT、Markdown、DOCX、XLSX、PPTX 和兼容的 WPS 文件。内置解析器不保证支持每种加密或旧格式。PDF 解析需另行准备受信任、匹配架构的 PDFium 运行库，在可执行文件旁放置 runtime/libpdfium.so 或 runtime/libpdfium.dylib。本包没有搭载这些运行库。
- Linux 实测包为 x86_64，依赖 glibc 2.39 及以上和 libgcc_s。较旧发行版可按仓库指引在本机编译。macOS 包需由对应平台构建，未完成 Apple 签名及公证。
- 索引可能包含文件名、路径和正文片段。请使用仅当前用户可写的目录。输出 JSON 也可能包含这些内容，不要直接上传资料库或检索结果。查询不启动索引扫描，不会自动刷新变更。更新资料后再次运行 index。

