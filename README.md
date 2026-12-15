# PickBoard

高性能、轻量的剪贴板管理 + 截图二合一工具（Windows 优先）。

当前进度：**M7**（工具栏遮挡兜底 / 横向滚动长截图 / 截图内快捷键可配）。剪贴板（文本 / 文件 / 图片）监听、去重落库、**忽略自身写入的回声指纹**、托盘、双热键、历史面板（列表 + 卡片、多选、分时段清除）、**截图覆盖层（框选 + 移动选区 + 九种标注 + 图标化工具栏 + 纵向/横向滚动拼接）**、**贴图窗口**、**设置页（左导航、实时生效、分区恢复默认、全局与截图内快捷键全部可录制 + 冲突探测）**、**孤儿图片回收**、**保存后托盘提示**、进程间命令总线都已跑通并实拍验证。

> 内部标识仍沿用 `myco`：可执行文件名（`myco-daemon.exe` 等）、IPC 管道名、数据库文件名都未改，只有显示名（窗口标题 / 托盘提示 / 默认截图目录 `Pictures\PickBoard`）换成 PickBoard。

## 结构

```
crates/
├─ core/      模型、SQLite、配置、热键解析、Win32 剪贴板、敏感识别、命名管道 IPC
├─ capture/   BitBlt 全屏抓取、裁切、PNG/JPEG 编解码、离屏 DIB
├─ daemon/    常驻：托盘 + 双热键 + 剪贴板监听 + 写库 + IPC 服务端
├─ panel/     egui 历史面板 + 设置页（按需启动）
├─ overlay/   截图覆盖层：GDI 全屏冻结帧 + 选区 + 标注（按需启动）
└─ pin/       贴图窗口：分层窗口显示 PNG，拖动/缩放/另存（按需启动）
```

## 进程与职责

| 进程 | 存活期 | 职责 |
| --- | --- | --- |
| `myco-daemon` | 常驻 | 托盘、两个全局热键、剪贴板监听、写库、图片落盘、IPC 服务端、按需拉起其他进程 |
| `myco-panel` | 按需，关闭即退 | 历史面板（搜索/筛选/预览/粘贴）+ 设置页（`--settings`） |
| `myco-overlay` | 按需，截完即退 | 抓屏 → 选区 → 标注 → 复制/存盘/贴图 |
| `myco-pin` | 每张图一个 | 置顶贴图窗口，滚轮缩放、右键菜单、Ctrl+C 复制 |

覆盖层、贴图都用原生 Win32 + GDI 画，不引 OpenGL/WebView：截图是「按热键必须立刻出现」的场景，省掉拉起图形上下文那 100MB 和几百毫秒。

## 进程间通信

命名管道 `\\.\pipe\myco-daemon` + postcard 序列化，只传短命令，图片一律传文件路径。

```
Ping | OpenPanel | OpenSettings | StartCapture
SaveImage{png_path,width,height} | TogglePin(id) | Delete(id) | ClearUnpinned
Notify{title,text,open_path} | ReloadConfig | Shutdown
```

`Notify` 让覆盖层/Panel 能请求 daemon 弹托盘气泡而不自己抢窗口焦点；`open_path` 非空时点气泡直接打开刚保存的文件。

daemon 起一个服务线程串行 accept（空闲时阻塞，CPU 真零），其余进程「连一次 → 发一条 → 读一条 → 断开」。

## 构建与测试

```powershell
cargo build --release
cargo test --workspace      # 15 个测试：拼音表、敏感识别、去重、置顶/淘汰、v1→v2 迁移、时间格式化、入库降采样
```

产物在 `target\release\`：`myco-daemon.exe`(2.76MB)、`myco-panel.exe`(7.21MB)、`myco-overlay.exe`(0.68MB)、`myco-pin.exe`(0.78MB)。

> 编译注意：本机 Rust 装在 `C:\Program Files\Rust stable MSVC 1.100\bin`，该目录不在默认 PATH 里。构建前先 `$env:PATH = 'C:\Program Files\Rust stable MSVC 1.100\bin;' + $env:PATH`，否则 build script 报 `program not found`。

## 运行

```powershell
.\target\release\myco-daemon.exe     # 托盘出现图标，开始记录
# Ctrl+Shift+V 面板 · Ctrl+Shift+A 截图
# 托盘右键 →「设置...」（等价于 myco-panel.exe --settings）
```

数据目录：`%APPDATA%\myco\`（`myco.db`、`blobs\`、`incoming\`、`config.toml`、`myco.log`）。

## 快捷键

**全局（daemon 注册，可在设置页改）**

| 键 | 行为 |
| --- | --- |
| `Ctrl+Shift+V` | 打开历史面板（贴光标弹出） |
| `Ctrl+Shift+A` | 进入截图 |

**历史面板**

下面这些都能在设置页「热键」里改（默认值如下）。

| 键 | 行为 |
| --- | --- |
| ↑ / ↓ | 选择 |
| Enter / 双击 | 粘贴回原窗口（图片以 CF_DIB 回贴） |
| Ctrl+1..9 | 直接粘贴第 1–9 条（固定） |
| Ctrl+C | 只复制不粘贴（可改） |
| Ctrl+P | 置顶 / 取消置顶（可改） |
| Delete | 删除选中；多选时批量删（可改） |
| Ctrl+点 / Shift+点 | 多选 / 连选（固定） |
| Tab | 切换筛选（全部 → 文本 → 文件与图片 → 收藏）（固定） |
| Esc | 关闭（可改） |

**截图覆盖层**

| 键 / 操作 | 行为 |
| --- | --- |
| 拖动鼠标 | 框选；双击 = 整个虚拟桌面 |
| 工具栏（鼠标点） | 8 个工具 + 5 个颜色 + 粗细 −/+ + 撤销/重做 + 复制/保存/贴图/× |
| 1–8 | 矩形 / 椭圆 / 箭头 / 画笔 / 高亮 / 马赛克 / 文字 / 序号 |
| Ctrl+1..5 | 换颜色（红/橙/黄/绿/蓝） |
| `[` `]` / 滚轮 | 线条粗细（1–12） |
| Ctrl+Z / Ctrl+Y | 撤销一笔 / 重做 |
| Backspace | 退回重选（保留已画的标注直到确认清空） |
| Enter 或 Ctrl+C | 复制到剪贴板并入库（勾了自动存盘则同时落文件） |
| Ctrl+S | 存文件（按模板命名 + 重名自动加序号 + 托盘提示） |
| Ctrl+P | 贴到桌面（生成贴图窗口） |
| Esc / 右键 | 退出（正在打字时先取消这次输入） |

**贴图窗口**

| 键 / 操作 | 行为 |
| --- | --- |
| 左键拖动 | 移动 |
| 滚轮 | 缩放（0.1×–5×） |
| 右键 | 复制图片 / 另存为 / 原始大小 / 关闭 |
| Ctrl+C / Ctrl+S / Esc | 复制 / 另存为 / 关闭 |

搜索框支持三类命中：中文子串、字面英文、**拼音首字母**（`bj` → 背景噪声）。

**设置页**

| 操作 | 行为 |
| --- | --- |
| 点「录制」→ 按组合键 | 自动填成 `Ctrl+Shift+V` 这类格式，Esc 取消；4 秒收不到键会提示「可能被别的程序占着」；也支持直接在框里改 |
| 改任意一项 | **即时生效**（停手 400ms 落盘），没有保存按钮 |
| 「恢复本页默认」 | 只回滚当前分区（通用 / 截图 / 保存 / 剪贴板 / 热键…） |
| 热键冲突 | 落盘前先 `RegisterHotKey` 试一次：被别的程序占着显示「⚠ 已被其他程序占用」，两个全局键写重了显示「和另一个热键重复」，两种情况都不落盘 |
| 「选择…」 | 弹系统文件夹选择框；下方显示解析后的真实路径 |
| 维护区按钮 | 打开截图目录 / 数据目录 / 配置文件、清空未收藏项、通知 daemon 重载 |

## 已实现（对照功能清单）

- **CB-01 完成**：文本、文件列表、图片三种格式入库；HTML / RTF 来源会先转成纯文本（按 `StartFragment:` 切片、去标签、解实体；RTF 跳过 `fonttbl/colortbl/pict` 等控制组，认 `\uN` 与 `\'hh` 转义）。
- **CB-02** 内容 hash 去重；图片按「尺寸 + 像素」取指纹，所以「我们合成的 PNG」与「系统回读剪贴板再编码的 PNG」不会存成两条。
- **CB-04/05/06** 置顶（不参与淘汰）、单条删除、条数 + 天数双限淘汰。
- **CB-07** 文本超 `max_text_kb` 截断；**图片入库前按 `image_max_px` 降采样**（默认长边 4096，省内存/磁盘，用户主动保存的文件不受影响）。
- **CB-08** 敏感内容跳过（私钥 / AWS 密钥 / JWT / 常见 token 前缀）。
- **PN-02/03/04** 即时搜索、拼音首字母、类型筛选。
- **PN-05/07/09/10** 键盘操作、选中即预览、贴光标弹出（按显示器工作区夹取）、失焦自动隐藏。
- **SC-01..06 完成**：全屏冻结帧、任意矩形选区（尺寸角标 + 角点手柄）、**九种标注（矩形/椭圆/箭头/画笔/高亮/序号/文字/马赛克/取色）**、可点击工具栏、撤销/重做、复制 / 存盘 / 贴图三条出口。
- **SC-09 窗口识别**：鼠标悬停即高亮光标下的顶层窗口（按 z 序枚举，排除自身/托盘/桌面），单击直接选整窗，双击选全屏。
- **SC-10 标注可再编辑**：文字点选后可改字、可删除；任意标注单击选中（白框 + `Del` 删除），带序号映射重排。
- **SC-11 放大镜取色**：11×11 像素放大 8 倍、中心白框、实时 `#RRGGBB`，点击即写入剪贴板。
- **SC-12 滚动长截图**：`Ctrl+Shift+S` 进入；覆盖层用 `WDA_EXCLUDE` 从抓屏中隐身、`SetWindowPos` 降到目标窗口下一层，滚轮原生落到目标窗口；低层鼠标钩子旁听（不拦截）滚轮，逐帧按「正文整体位移量」拼接，静态状态栏不重复。
- **SC-07/08 完成**：保存目录可换（系统文件夹选择框）、文件名模板 `{date}{time}{w}{h}`、重名自动加 `(2)`、保存后托盘气泡提示（点气泡直接打开文件）、可选「保存后把路径写进剪贴板」。
- **ST-01..03** 置顶贴图、拖动、滚轮缩放、右键菜单、另存为。
- **CF-01 完成**：设置页左导航七分区（通用 / 截图 / 保存 / 剪贴板 / 热键 / 维护 / 关于），标题与按钮全部走内嵌图标字体（Bootstrap Icons 1.13.1 子集，MIT，27KB）；热键**录制器**（按一下组合键自动填，4 秒无键给提示），目录选择、路径预览、模板示例、图片最长边、主题与字号**即时预览**；**没有保存按钮**，改完停手 400ms 自动落盘；每区有「恢复本页默认」。
- **CF-02** 配置变更通过 IPC 让 daemon 重注册热键、同步开机自启，不用重启。
- **CF-03 完成**：开机自启真实写 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`，启动时与配置对齐（路径去掉 `\\?\` 前缀，避免登录时拉不起来）。
- **CF-04 完成**：主题 `system/light/dark`，`system` 读 `AppsUseLightTheme` 判断系统深浅色。
- **CF-05** 版本迁移：`PRAGMA user_version` 1 → 2，自动补 `py` 列并回填拼音。
- **CF-06 完成**：可自定义快捷键 7 个（全局 2 + 面板内 5），落盘前 `RegisterHotKey` 试注册，冲突当场红字提示且不落盘。
- **PN-11 完成**：列表 / 卡片两种视图，卡片显示真缩略图（对齐 Win11 剪贴板），选择记忆在 `panel_view`。
- **PN-12 完成**：`Ctrl` 点加减选、`Shift` 连选，底部浮出「已选 N 条 / 删除选中 / 取消选择」。
- **PN-13 完成**：`⋯` →「清除记录…」，5 档时间段 + 保留置顶 + 实时条数预估 + 二次确认（按钮变红再点一次），语义对齐 Edge。
- **PN-14 完成**：面板默认 480×520，右下角抓手可拖，松手 500ms 落 `panel_w/panel_h`，下次照旧；预览区高度也能拖（80–420）。
- **SY-01 完成**：托盘菜单：打开面板 / 截图 / 设置 / 打开截图目录 / 暂停记录 / 退出。
- **CB-09 完成**：粘贴/复制后不再把自己写回的内容重新入库置顶（`Echo` 回声指纹，30 秒过期，一次写入只吞一次）。
- **CB-10 完成**：`blobs\` 与 `thumbs\` 里的孤儿文件按 600 秒节流回收，2 分钟内新建的跳过。

## 当前限制（下一步要补的）

- **WGC 未接**：HDR / 部分受保护窗口上 BitBlt 会黑屏，已加 `PrintWindow` 回退（只救回前台窗口），真正的 WGC 捕获仍未写。
- **滚动长截图的边界**：只支持「内容整体上移」的滚动；横向滚动、滚动时内容同时缩放、无惯性动画的快速甩滚可能接缝不齐。目标窗口有静态页脚时按「底部相同行」自动剥离，不会重复。
- **横向滚动长截图**未支持。
- 截图工具内的快捷键仍写死（覆盖层是独立进程的自绘窗口，等它接完统一配置）。
- 粘贴对提权窗口无效（UIPI）。
- 拼音只覆盖 GB2312 一级字库（3755 字），多音字取常用读音。

## 设计约束

- 不引入 WebView / async runtime；常驻进程所有线程空闲阻塞。
- 面板、覆盖层、贴图都按需启动、用完退出，保证常驻内存两位数 MB。
- 目标：空闲 CPU ≤0.1% 单核，daemon 私有内存 ≤15MB。

## 实测（release，Windows 11 x64，双屏 4480×1440，虚拟显卡环境）

| 进程 | exe | 工作集 | 私有内存 | 空闲 CPU |
| --- | --- | --- | --- | --- |
| `myco-daemon.exe` | 2.76 MB | 11.8 MB | **1.9 MB** | **0%（累计 0.09s）** |
| `myco-overlay.exe` | 0.68 MB | 78.9 MB | 58.2 MB | 退出即释放 |
| `myco-pin.exe` | 0.78 MB | 30.0 MB | 9.8 MB | 0% |
| `myco-panel.exe`（设置页） | 7.21 MB | 111.8 MB | 97.3 MB | 0.1%（输入框光标闪烁） |
| 空白 eframe 窗口基线 | — | 125 MB | 112 MB | 0% |

说明：

- 常驻侧完全达标（私有 1.9MB、CPU 真零）；设置页拆出后新建的 shell/autostart/timefmt 模块没增加常驻开销。
- 覆盖层的 58MB = 一张 4480×1440 冻结帧（25.8MB）+ 同尺寸后备缓冲（25.8MB）+ 代码。它是「截图那一瞬间」的开销，截完进程退出即全部归还；对 4K 单屏约 66MB 上限。
- 面板内存是 egui + OpenGL 上下文的固定开销，**与业务代码无关**——空白 eframe 窗口就有 112MB，面板只在打开时存在。

复现基线：`cargo run --release --example blank_window -p myco-panel`。

## 界面截图

| 文件 | 内容 |
| --- | --- |
| `docs/overlay-toolbar-m5.png` | 覆盖层工具栏（M5）：条高压到 40，图标 21px `FW_SEMIBOLD`，`−/＋` 不再糊成横线 |
| `docs/panel-card-m5.png` | 历史面板卡片视图：左侧真缩略图、右上 `⋯`、右下角图钉（对齐 Win11 剪贴板） |
| `docs/panel-multi-m5.png` | 多选状态：两张卡描蓝边 + 左侧蓝杠，底部「已选 2 条 / 删除选中 / 取消选择」 |
| `docs/panel-clear-m5.png` | 清除记录对话框：5 档时间段、保留置顶、实时条数预览、全屏遮罩 |
| `docs/settings-hotkey-m5.png` | 设置页「热键」：全局 2 行 + 面板内 5 行，都可改，无保存按钮 |
| `docs/settings-conflict-m5.png` | 冲突提醒：两个全局热键写重 → 两行都红字「和另一个热键重复」，配置未落盘 |
| `docs/overlay-toolbar-m4.png` | 覆盖层工具栏（M4）：握把 + 15 个图标槽位，浅灰半透明圆角单行条 |
| `docs/overlay-tooltip-m4.png` | 悬停 0.52s 出现的浅色气泡「滚动长截图 Ctrl+Shift+S」 |
| `docs/overlay-popup-m4.png` | 形状二级弹层（矩形 / 椭圆 / 箭头）贴主条上方，当前项蓝底 |
| `docs/panel-m4.png` | 历史面板（M4）：Win11 灰卡片、类型图标、来源/时间、底部预览 |
| `docs/panel-menu-m4.png` | 顶栏右键菜单：设置 / 清空未收藏 / 打开数据目录 / 重新载入 / 退出 |
| `docs/settings-m4.png` | 设置页（M4）：左侧七项导航 + 右侧内容卡片 |
| `docs/settings-general-m4.png` | 设置页「通用」：主题三选、面板字号、开机自启、界面语言 |
| `docs/settings-hotkey-m4.png` | 设置页「热键」（旧版，对比用） |
| `docs/panel-m3.png` | 历史面板（M3 旧版，对比用） |
| `docs/overlay-m3.png` | 覆盖层框选 800×420：选区外压暗、尺寸角标、可点击工具栏（8 工具 / 5 色 / 粗细 / 撤销重做 / 复制保存贴图） |
| `docs/settings-m3.png` | 设置页上半：热键录制、截图行为、保存目录与模板、格式与遮罩 |
| `docs/settings-bottom.png` | 设置页下半：历史存储、外观与启动、维护区、常驻底部「保存 / 恢复默认」 |
| `docs/settings-dark.png` | 深色主题即时预览 |
| `docs/folder-picker.png` | 系统「浏览文件夹」选择截图保存目录 |
| `docs/save-notify.png` | Ctrl+S 保存后右下角托盘气泡（点击直达文件） |

## 开发用例子程序

```powershell
# 空白 eframe 窗口基线（内存对比）
cargo run --release --example blank_window -p myco-panel
# 把一张 PNG 以 CF_DIB 写进剪贴板，验证图片回贴链路
cargo run --release --example image_clipboard -p myco-core -- <png 路径>
# 直接给 daemon 发命令（调试/自动化）
cargo run --release --example ipc_cli -p myco-core -- capture
cargo run --release --example ipc_cli -p myco-core -- settings
cargo run --release --example ipc_cli -p myco-core -- reload
# 打印最近几条记录（核对「忽略自身写入」「清除」这类改动）
cargo run -q --release --example db_dump -p myco-core -- 10
```



