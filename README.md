# ClipPin

Windows 剪贴板历史管理与截图贴图二合一工具，基于 Rust、Win32 与 SQLite 实现。

## 功能

- **剪贴板历史**
  - 自动记录文本（支持 HTML/RTF 提取）、图片与文件列表，支持关键词与拼音首字母搜索、按类型筛选和置顶收藏。
  - 鼠标悬停文本可自动预览内容；图片支持悬浮放大预览与独立看图窗口（缩放、拖动、复制、保存、贴图、OCR）。
  - 支持来源应用排除、系统隐私标记过滤和常见密钥/令牌跳过，支持在设置中自定义截图条目的标题显示样式。
- **截图与标注**
  - 支持自动识别窗口与界面内部元素（滚轮切换父/子层级）、8 向选区拖拽微调、放大镜取色与延时截图。
  - 提供矩形、椭圆、箭头、画笔、荧光高亮、文字（支持从本机已安装字体自定义常用列表）、序号、马赛克/模糊、聚光灯、橡皮擦与表情贴纸；已绘制标注支持再次点击拖动调整位置、尺寸或箭头方向。
  - 二级工具栏提供图形化样式下拉与自定义 HSV/Hex 调色板；常驻 5 色、工具栏按钮顺序和单次/多次重叠截图均可在设置中配置。
  - 支持滚动长截图与长截图结束后的交互式剪裁。
- **桌面贴图、离线 OCR 与多语言**
  - 支持截图贴图、剪贴板内容直贴以及恢复上次关闭的贴图，支持滚轮缩放、透明度调节、旋转翻转、位置锁定与鼠标穿透。
  - 支持离线文字识别（内置 PaddleOCR PP-OCRv4 与 Windows 系统 OCR 可切换），识别窗口可直接复制或保存原图与文本。
  - 内置简体中文 / English 双语界面，可在「设置 → 通用 → 界面语言」即时切换，并支持自定义主题色、纯色/图片背景与窗口不透明度。

## 目录说明

发行包提供安装版与便携版，解压后根目录为唯一主程序 `ClipPin.exe`：

```text
ClipPin.exe          主程序（托盘常驻、热键与剪贴板监听）
bin/                 面板、截图覆盖层、贴图、OCR、保存窗口子进程
ocr/                 离线 PP-OCRv4 模型与识别引擎
portable.txt         便携模式标记（存在时数据写入同级 data/，否则写入 %APPDATA%\ClipPin）
```

## 默认快捷键

| 范围 | 快捷键 | 说明 |
| --- | --- | --- |
| 全局 | `Ctrl+Shift+V` | 打开剪贴板面板 |
| 全局 | `Ctrl+Shift+A` | 开始截图 |
| 全局 | `Ctrl+Shift+F` | 打开面板并聚焦搜索 |
| 剪贴板面板 | `↑ / ↓`、`Tab`、`Enter`、`1-9`、`Esc` | 选择 / 切分类 / 粘贴 / 快贴 / 关闭 |
| 截图覆盖层 | `Enter`、`Ctrl+S`、`Ctrl+T`、`L`、`Shift+C`、`Esc` | 复制 / 保存 / 贴图 / 长截图 / OCR / 退出 |
| 贴图窗口 | `滚轮`、`Ctrl+滚轮`、`1-4`、`0`、`L`、`O`、`Esc` | 缩放 / 透明度 / 旋转翻转 / 原尺寸 / 锁定 / OCR / 关闭 |

快捷键均可在「设置 → 热键」中修改。

## 从源码构建

需要 Windows 10/11 x64 与 Rust MSVC 工具链：

```powershell
# 检查与测试
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --release

# 可选：下载离线 PP-OCRv4 引擎到 vendor/ocr/
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\fetch-ocr.ps1

# 打包标准版 ZIP、便携版 ZIP 与安装包（输出到 dist/）
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\release.ps1
```

## 许可

本项目采用 [Apache-2.0](LICENSE) 许可协议，第三方声明见 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)。
