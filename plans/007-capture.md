# 007 让快捷键、鼠标、工具栏使用同一套截图动作

P1 · L · 高风险 · 交互一致性 · 依赖 003、005、006  
计划基线：2026-12-15，ClipPin 0.1.0，本地目录无 Git HEAD。交接文件：`plans/007-capture.md`。

## 执行边界与漂移检查

在 Windows PowerShell 5.1 下从 `D:\desktop111\clippin` 的隔离开发副本执行。顺序完成，每步都核对输出；不向远端提交，不碰真实历史、个人剪贴板或开机项。只允许修改下述范围及计划索引状态。已有仓库时用隔离分支 `advisor/007-capture`，无仓库则保留基线副本，不自动初始化。

上列文件、新建 crates/core/src/shot_actions.rs、crates/overlay/src/interaction.rs、selection.rs；接已有 UI kit 的动作语义，不改抓屏驱动、滚动拼接算法、全局热键默认值、用户原有绑定和其他应用行为。

先运行 `git rev-parse --short HEAD`；本次基线返回非仓库。若已有基线提交，以实际登记的 SHA 执行 `git diff --stat <基线SHA>..HEAD -- <本项文件>`。用 `Get-FileHash -Algorithm SHA256 <文件>` 比对以下前 12 位（新文件须先确认不存在）：

- `crates/overlay/src/main.rs 633C7DECE5E7`
- `crates/overlay/src/toolbar.rs 27B18BF78B2A`
- `crates/core/src/config.rs 0061A03D895D`
- `crates/panel/src/settings.rs 41649B009930`
- `crates/core/src/hotkey.rs 6AF3EB042A75`
- `crates/core/src/lib.rs 7E44BA2130FD`

前置任务改过同一文件时先审阅差异、记录已批准的新散列再继续。无法解释的变化或引文不符须停报。

## 现状与约束

overlay/src/main.rs:111–118 只有 Selecting、Annotating、Scrolling 三阶段；:780–793 双击只处理 Selecting，:795–815 右键可能直接退出，:847–904 的回退会清除标注，:970–978 非滚动状态滚轮总改笔宽。core/src/config.rs:116–117 为 `key_shot_pin: "Ctrl+P".to_string(),` 和 `key_shot_scroll: "Ctrl+Shift+S".to_string(),`；toolbar.rs:128–138 硬编码提示。最需要防止的回归是旧用户按长截图却意外写文件。

源码路径省略的 crate 前缀均从 `crates/` 起算。遵循现有 Rust 2021、snake_case、Result 传播和中文用户提示；参考 `crates/core/src/db.rs:28–42` 的 `Store::open`，不要把失败默认为业务成功。设计约束见 `docs/技术栈与功能清单.md:195–204`：常驻私有内存 ≤15 MB，默认不联网，72 小时稳定性独立验收。

## 实施与逐步验证

1. 定义 ShotAction、InputContext、BindingProfile 和纯 resolve(context,event)。按优先级处理弹层、中文输入法组合、文字编辑、滚动、拖拽、标注对象、选区和待选；每个输入只消费一次。键盘、工具栏、鼠标、提示、设置录制器都查同一个动作表。旧配置无版本字段时按原习惯迁移，保留自定义键；全新安装采用“快捷截图”方案。切换前展示变更列表和冲突，支持恢复原方案；不静默注册 Ctrl+1 等新全局键。验：`cargo test --locked -p clippin-core shot_profile_` 至少 7 项，包含原版、全新、冲突、恢复、自定义、提示同步及重复触发。

|场景|原配置保留|新方案及一致性规则|
|---|---|---|
|全局打开截图|Ctrl+Shift+A 或用户设置|不变；仅覆盖层内借鉴熟悉操作|
|复制|Enter、Ctrl+C|加选区空白处双击；文字编辑、控件与标注对象优先，禁止误结束|
|贴图|Ctrl+P 或用户设置|Ctrl+T / 中键；不等同于历史置顶|
|长截图|Ctrl+Shift+S 或用户设置|L；进入滚动后仅滚动逻辑消费滚轮|
|另存为 / 快速保存|原保存绑定及行为保持，快速保存未绑定|Ctrl+S 打开选择框，Ctrl+Shift+S 直接使用已验证目录；明确另存不受自动保存改写|
|识别文字|已有工具栏按钮|Shift+C；不在编辑文字时触发|
|全屏与微调|保留已有自定义动作|Ctrl+A 当前屏，再按选虚拟桌面；方向键移动 1 物理 px、Shift 收对应边、Ctrl 扩对应边|
|空格 / 滚轮|不抢文本输入|调整大小时按住空格暂移；空闲轻按切换工具栏；移动工具滚轮缩放选区，画笔调粗细|
|退出|保留 Esc 可退出|先关弹窗、取消输入或取消对象选择；未提交标注须可恢复或确认放弃|

以上新方案的常用键参考 [PixPin 基础截图](https://pixpin.cn/docs/screenshot/basics) 与 [快速上手](https://pixpin.cn/docs/getting-started/quick-start)。右键回退、旧版迁移、编辑保护和全局键取舍是 ClipPin 自己的决策，并非声称完全复刻。

2. 纯几何层按虚拟桌面物理像素计算，显示屏坐标先减 frame 原点。窗口悬停、单击选窗、拖动框选保留；移动时 Shift 锁轴、拉角时 Shift 正方形、Alt 以中心缩放、空格释放后续拖不跳变。边界裁剪后不翻转，至少保留 1 像素。先验真实双击消息序列，第一次抬起改变阶段后第二击仍只能提交一次。验：`cargo test --locked -p clippin-overlay selection_` 至少 10 项，包括左侧副屏、混合缩放、角点反向、单屏与跨屏。
3. 右键按“收弹层 → 取消当前草稿或回移动工具 → 退回重选 → 退出”逐层执行；有标注时重选保留可撤销快照，确认放弃才丢弃。Esc 保持快速退出语义，有未提交工作先保护。输入法候选选择 Enter 不得复制截图；滚动阶段退出先解除滚动状态，不穿透到复制。每次恢复同步光标、选中工具、提示及高亮。验：`cargo test --locked -p clippin-overlay interaction_` 至少 12 项，含右键序列、输入法、双击控件、滚动和重选撤销。
4. 拆分 SaveAs / QuickSave / Copy / Pin / Ocr。另存为取消回编辑，不关闭选区，不写库；保存窗口缺失不得静默快速落盘。文件写入失败可重试；自动保存、复制路径、历史联动由同一规则计算，不得覆盖显式复制图片。更新快捷键页和工具栏提示，显示实际生效的绑定。验：`cargo test --locked -p clippin-overlay finish_action_` 至少 8 项；`cargo test --locked -p clippin-panel shot_bindings_` 至少 3 项。

## 测试与交付门槛

在 shot_actions.rs、selection.rs、interaction.rs 和 settings.rs 写表驱动测试；参考 config.rs:334–361 和 overlay/src/main.rs:1978–2024。额外人工验收：左屏负坐标，100%+150% 混屏，中文输入，连续双击，拖到屏边，取消另存，旧配置 Ctrl+Shift+S 确实不保存；将同一合成选区从三种入口完成复制，最终像素及副作用计数相同。

- [ ] 在已具备 Rust MSVC、Windows SDK 的开发环境运行 `cargo check --locked --workspace --all-targets`、`cargo test --locked --workspace --release`、`cargo build --locked --release --workspace`，均退出 0。无需安装新框架；缺组件先报。若明确新增本地 crate，经审阅仅更新必要锁文件后再使用 --locked。
- [ ] 每个筛选测试命令必须实际运行指定数量的测试，不能以 0 项通过冒充验证。用 `cargo fmt --all -- --check`、`cargo clippy --locked --workspace --all-targets` 对照基线，本项不引入新格式差异或警告；历史问题单列，不做全仓格式化。
- [ ] 用 `git status --short` 或无仓库时对照开发副本文件散列，确认未越界。登记运行环境、通过数、未测项和回退方法；未测则不标 DONE。更新 `plans/README.md` 对应行，除非负责人统一维护。

## 停止条件与维护

存在自定义键覆盖、误保存、标注丢失、鼠标事件重复提交或退出后滚轮未恢复时停止。UI 元素级识别、自由选区、录屏、自动上传均不在本轮；不为追求对齐改写全局工作习惯。新增手势先补状态转移测试，再接 Win32 消息。 同一步合理修正后连续两次失败或需越界修改时标记 BLOCKED 并说明原因，禁止绕过验收。


## 交付记录（2026-12-15）

- 新增 `crates/core/src/shot_actions.rs`：`ShotAction`/`InputContext`/`BindingProfile`/纯 `resolve`，覆盖弹层→IME→文字编辑→滚动→拖拽→选中对象→选区→待选优先级；`legacy`/`quick` 方案、变更列表、冲突（含全局热键与保留的 Ctrl+数字）、备份/恢复；`Config` 新增 `shot_profile`、可选绑定 `key_shot_quick_save/key_shot_ocr/key_shot_screen` 与 `shot_bindings_prev`。旧 TOML 缺 `shot_profile` 时按 `legacy_default()` 补齐并叠加已有字段（自定义键保留）；`Config::default()` 新装即 `quick`。
- 新增 `overlay/src/selection.rs`：虚拟桌面物理像素纯几何（负坐标/混合缩放/不缩放像素）、Shift 锁轴/正方形、Alt 中心缩放、空格暂移不跳变、边界不翻转至少 1px、双击序列单次提交。
- 新增 `overlay/src/interaction.rs`：右键分层（收弹层→取消输入/草稿/对象→移动工具→重选保留快照→放弃确认→退出）、Esc 有未提交工作先保护、IME 候选 Enter 不复制、滚动退出不穿透、双击控件不复制、快照恢复同步光标/工具/提示/高亮；`FinishAction`（Copy/SaveAs/QuickSave/Pin/Ocr）与 `plan_finish` 统一保存/剪贴板/路径/历史规则。
- 接线：overlay 键盘/滚轮/右键/双击改走共享动作表与交互层；另存为取消或失败重新显示覆盖层并保留选区/标注/不入库，保存窗口缺失返回错误不静默落盘，快速保存目录先校验，写入失败重试一次；工具栏提示显示当前方案实际绑定；设置页新增方案预览/确认切换/恢复原方案与 3 个可选键录制行。
- 测试结果：`cargo test -p clippin-core shot_profile_` 14 通过；`-p clippin-overlay selection_` 15 通过；`-p clippin-overlay interaction_` 模块筛选 23 通过（其中 interaction_ 前缀用例 12 个，其余为同模块 finish_action_ 用例）；`-p clippin-overlay finish_action_` 11 通过（含三入口产生同一复制计划）；`-p clippin-panel shot_bindings_` 4 通过；workspace release 196 项通过 0 失败；6 个 exe；fmt 15 块、clippy 61；完整证据见 `plan-v2/reports/007.json`。
- 未执行的人工验收（真实桌面）：左侧副屏负坐标实机拖框、100%+150% 混屏窗口、微软中文输入法候选回车、真实连续双击消息、拖到屏边、另存为对话框取消后继续标注、旧配置从 0.2.0 实机升级与旧 Ctrl+Shift+S 长截图不保存、同一真实选区三入口像素级对比。上述逻辑由纯函数/状态机测试覆盖，像素导出复用 005 的 export_ 测试；发布前需按本清单逐项人工复核，未勾选前不应视为已完成实机验收。
- 回退：`git revert` 本批 007 提交即可；配置新增字段向后兼容，回退后旧程序忽略未知字段。
