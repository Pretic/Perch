# 截图自动选区回放

在 Linux 的本目录运行，需要 Rust、Python、Pillow 和 Playwright。在环境变量 PERCH_TEST_BROWSER 中指定 Chromium 可执行文件。全部输入都是本地生成的模拟页面。运行时会在当前目录写入临时程序、合成帧和测试结果，请用单独的开发副本运行。

```sh
rustc --edition=2021 -O probe.rs -o probe
python3 -B scenes.py
python3 -B holdout.py
python3 -B eval.py BILINEAR main 3
SNAPTEST_FIXTURES=fixtures-1366 python3 -B eval.py BILINEAR small 3
SNAPTEST_FIXTURES=fixtures-1920 python3 -B eval.py BILINEAR large 3
SNAPTEST_FIXTURES=fixtures-compact python3 -B eval.py BILINEAR compact 3
```

用 Chromium 元素外接矩形作为参考，在固定光标点处将候选按面积排序。hit4 表示至少有一个候选的各边误差均不超过 4 物理像素，top4 表示第一候选满足此标准。负例没有目标，需另看是否生成了候选。Pillow 缩放仅近似 Windows HALFTONE，耗时仅包含已优化的 Rust 像素分析，不含系统取屏、DWM、窗口层级、绘制和输入。

另可运行以下回归，覆盖卡片窄缝、最大化窗口、小弹窗、负坐标、重叠窗口与高精度滚轮。

```sh
rustc --edition=2021 -O --test probe.rs -o snap-unit
./snap-unit
python3 -B panels35.py
SNAPTEST_FIXTURES=fixtures-grid python3 -B eval.py BILINEAR grid 3
```

将一张紧贴模拟速搜窗边缘的完整 BGRA 帧送入 `./probe 宽 高 1 DPI` 的标准输入，还可单独验证选择策略。程序以帧边缘模拟 DWM 报告的窗口边界，断言所有光标坐标的首选均为整窗，每隔 20 像素遍历滚轮候选并验证可回到整窗。输出为通过点数、滚轮循环次数及具有内层候选的抽样点数。此项无法验证 Windows 实机取屏、遮挡层次或真实 DPI，普通的 3 参数模式仍仅测试像素轮廓。
