# reelcore-encdesk

[reelcore-encode](https://github.com/ReelCoreHQ/reelcore-encode) 的 Windows 桌面版：蓝光原盘 → 自动压制 → 发种，不需要 Docker。

- 外壳：Tauri 2（Rust），窗口里就是 encode 的网页管理界面。
- 后台：自带一份 Python 和 encode 源码，按 `[worker] backend = "process"` 跑（每一步一个子进程），见 encode 的 `docs/desktop.md`。
- 核心工具随免安装压缩包（解压即用）：ffmpeg（带 libvmaf）、x264、x265、mkvtoolnix、mediainfo、dovi_tool、hdr10plus_tool、ssimulacra2、7-Zip、Tesseract + RapidOCR、字体。
- 可选插件（设置里下载）：HDR 精评（torch + ColorVideoVDP）、去色带（VapourSynth）。
- 密钥与密码用户在设置里填，存 Windows 凭据管理器，不写文件；设置页默认掩码，可点眼睛按钮查看。
