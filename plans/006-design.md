# 006 统一 ClipPin 的视觉语言、图标和六个交互表面

P1 · L · 中风险 · 设计系统 · 依赖 001；历史筛选接 002，设置落地接 003  
计划基线：2026-12-15，ClipPin 0.1.0，本地目录无 Git HEAD。交接文件：`plans/006-design.md`。

## 执行边界与漂移检查

在 Windows PowerShell 5.1 下从 `D:\desktop111\clippin` 的隔离开发副本执行。顺序完成，每步都核对输出；不向远端提交，不碰真实历史、个人剪贴板或开机项。只允许修改下述范围及计划索引状态。已有仓库时用隔离分支 `advisor/006-design`，无仓库则保留基线副本，不自动初始化。

上列界面文件、crates/overlay/src/main.rs 的绘制接线、新增 crates/ui-kit/、根和相关 UI crate 的 Cargo.toml、Cargo.lock、tools/icons/ 和 THIRD-PARTY-NOTICES.md。现有两份 icons.ttf 在迁移验证后才可替换。禁止让 daemon 依赖 UI、引入 WebView、重做业务动作、删掉旧功能或使用 PixPin 的素材。

先运行 `git rev-parse --short HEAD`；本次基线返回非仓库。若已有基线提交，以实际登记的 SHA 执行 `git diff --stat <基线SHA>..HEAD -- <本项文件>`。用 `Get-FileHash -Algorithm SHA256 <文件>` 比对以下前 12 位（新文件须先确认不存在）：

- `crates/panel/src/theme.rs C2B97D45D446`
- `crates/panel/src/icons.rs 4A3AD0844CB4`
- `crates/panel/src/main.rs 150890DCFC31`
- `crates/panel/src/settings.rs 41649B009930`
- `crates/overlay/src/toolbar.rs 27B18BF78B2A`
- `crates/overlay/src/glass.rs AC763134E282`
- `crates/pin/src/main.rs 9BA632165640`
- `crates/savebox/src/main.rs 3D7F801CC33B`
- `crates/ocrbox/src/main.rs 4B33EB1A92A7`

前置任务改过同一文件时先审阅差异、记录已批准的新散列再继续。无法解释的变化或引文不符须停报。

## 现状与约束

panel/src/theme.rs:46–69 有深浅 Palette，overlay/src/toolbar.rs:495–498 单独定义 `const ACCENT: [u8; 3] = [0, 95, 184];`。panel/src/icons.rs:10 和 overlay/src/glass.rs:20 都使用 `include_bytes!("../assets/icons.ttf")`，两份字体 SHA-256 前缀均为 8EC1820B7271。toolbar.rs:205–225 主栏已有颜色与加减，:431 又实现参数行。panel/src/main.rs:245–268 把图片、文件合并且将置顶标为收藏。对照项目实拍 docs/_bar4c.png 和 docs/_f1d.png，只看界面，不外发桌面背景。

源码路径省略的 crate 前缀均从 `crates/` 起算。遵循现有 Rust 2021、snake_case、Result 传播和中文用户提示；参考 `crates/core/src/db.rs:28–42` 的 `Store::open`，不要把失败默认为业务成功。设计约束见 `docs/技术栈与功能清单.md:195–204`：常驻私有内存 ≤15 MB，默认不联网，72 小时稳定性独立验收。

## 实施与逐步验证

1. 创建纯 Rust、无 UI 依赖的 clippin-ui-kit：Role、Metrics、IconId、ActionLabel 是共享数据，egui 与 GDI 各只做单位和颜色转换。新建后 workspace 变为 9 个包；旧的 8 只是基线，不把数量写死。验：`cargo test -p clippin-ui-kit tokens_` 至少 5 项；`cargo tree --locked -p clippin-daemon | Select-String 'egui|eframe|clippin-ui-kit'` 无输出。

|语义|浅色|深色|使用规则|
|---|---|---|---|
|底层 / 浮层|#F4F6F9 / #FFFFFF|#15191F / #20262F|面板、对话框、工具栏使用实色；只让截图遮罩半透明|
|正文 / 次文|#182230 / #536274|#F1F5FA / #A9B7CA|正文 14、次文 12、窗口标题 16，中文优先系统字体|
|主色 / 选中底|#155BD7 / #E8F0FF|#8AB6FF / #243A58|选中还要有边线、勾选或形状变化，不能仅靠色差|
|边线 / 危险|#DDE3EB / #B42334|#384454 / #FF919A|警示红只用于失败和破坏性动作，不与标注色混用|

尺寸用 DIP：4 / 8 / 12 / 16 间距，浮层圆角 12、按钮 7，常规图标 20，次要 16，目标区域至少 32×32。面板 480×520 起，尊重已保存尺寸。100%、125%、150%、200% 以窗口所在屏 DPI 一次换算，物理截图像素不得被缩放；egui 不重复乘比例。正文对比度 ≥4.5:1，可操作图形 ≥3:1，禁用状态另测。

2. 主选 [Microsoft Fluent System Icons](https://github.com/microsoft/fluentui-system-icons) 的 Regular 20；同一动作在各处只允许一个 IconId。仅有选择状态的按钮可配 Filled；不混用另一套笔画或用字符替代图形。锁定上游版本、逐枚核对可用文件，生成语义清单、字形表、字体真实 family、校验和及许可说明。没有对应图形时做自有补图，禁止借不相关图标占位。离线内嵌子集，GDI 验证实际字体名，egui 明确注册，窗口图标沿用 ClipPin 独立标识。验：`cargo test --locked -p clippin-ui-kit icons_` 至少 4 项，校验引用完整、码位唯一、字形非空和两端映射相同。

|用户看到的动作|图形方向|容易混淆的对象|
|---|---|---|
|置顶 / 取消置顶|图钉，选中实心|只影响历史排序|
|贴图|两个错位窗口，前窗有小图|不使用图钉|
|收藏到图库|五角星|不使用保存盘或爱心|
|文字标注 / 识别文字|单个 T / 四角扫描框内有文字线|禁止二者都用 Aa|
|长截图 / 复制 / 另存为|纵向展开的页面 / 两张纸 / 保存盘|不再用沙漏表示长截图|
|图片 / 文件 / 表情|山景 / 文件夹 / 笑脸|历史类型与图库入口分开|

3. 截图主栏 44 DIP，常态“移动、形状、画笔、文字、更多标注｜撤销、重做｜识别、长截图、贴图、保存、复制、关闭”。标注工具选中才出现 36 DIP 第二行；其中放颜色、粗细和工具专属项。序号、取色器、图库始终可达；窄屏先折叠次要项，复制、关闭和更多不消失。右端复制为唯一实心主按钮。位置优先选区外下、外上、内侧，按屏幕工作区夹紧，保留手动拖动与展开菜单命中。验：`cargo test --locked -p clippin-overlay toolbar_` 至少 6 项，包含全屏、窄屏、负坐标、高 DPI、参数行和实际命中范围。

4. 历史面板顶栏为品牌、搜索、布局、更多；次行全部、文本、图片、文件、置顶，图库和表情作为独立入口。列表行高 56、缩略图 40、标题与时间两级，悬停出现次动作，键盘聚焦有可见描边。保留卡片模式、键盘选择与拖动预览。设置复用同样的图标、分组、热键胶囊与错误样式；OCR 和保存均左预览右操作，主按钮右下，取消返回；贴图沿用原有内容边界，不让装饰进入导出图片。验：`cargo test --locked -p clippin-panel view_` 至少 4 项；`cargo check --locked -p clippin-pin -p clippin-save -p clippin-ocr` 退出 0。

## 测试与交付门槛

自动测试放在 ui-kit/src/lib.rs、toolbar.rs 和 panel/src/main.rs 的测试模块，参考 toolbar.rs:881。用合成桌面完成 6 表面 × 2 主题 × 4 缩放共 48 个验收格；每格检查无方框字、无裁切、焦点可见、提示与实际按键一致、截图导出无 UI。记录屏幕参数和结果，不提交含真实桌面的截图。设计草案不可作为实机验收。

- [ ] 在已具备 Rust MSVC、Windows SDK 的开发环境运行 `cargo check --locked --workspace --all-targets`、`cargo test --locked --workspace --release`、`cargo build --locked --release --workspace`，均退出 0。无需安装新框架；缺组件先报。若明确新增本地 crate，经审阅仅更新必要锁文件后再使用 --locked。
- [ ] 每个筛选测试命令必须实际运行指定数量的测试，不能以 0 项通过冒充验证。用 `cargo fmt --all -- --check`、`cargo clippy --locked --workspace --all-targets` 对照基线，本项不引入新格式差异或警告；历史问题单列，不做全仓格式化。
- [ ] 用 `git status --short` 或无仓库时对照开发副本文件散列，确认未越界。登记运行环境、通过数、未测项和回退方法；未测则不标 DONE。更新 `plans/README.md` 对应行，除非负责人统一维护。

## 停止条件与维护

若字体不能同时被 GDI 和 egui 正确加载、上游许可或素材来源不清、窄屏有不可达动作或引入常驻 UI 依赖，停止该批次。先交付工具栏与面板的样板，再迁移其他窗口；保留旧图标映射直至六处验收完成。以后新增动作必须登记中文名、图标、提示、禁用原因与键盘入口。 同一步合理修正后连续两次失败或需越界修改时标记 BLOCKED 并说明原因，禁止绕过验收。


## 交付记录（2026-12-15）

- 新增纯数据 crate `clippin-ui-kit`（`Role`/`Metrics`/`IconId`/`ActionLabel`，无 UI 依赖），workspace 9 个包；`cargo tree -p clippin-daemon` 无 `egui/eframe/clippin-ui-kit`。
- 图标：交付环境无外网，无法获取 Fluent System Icons 上游素材，改用 `tools/icons/build_font.py` 自绘的 20 DIP 离线字形集（71 枚，family `ClipPin Icons`，清单/校验和/许可见 `tools/icons/upstream.lock.json`、`tools/icons/README.md`、`THIRD-PARTY-NOTICES.md`）。GDI `GetTextFaceW` 与 egui family 均实测一致；旧两份 Bootstrap 字体保留未删除（不再加载）。
- 六个表面：工具栏 44 DIP + 工具参数行 36 DIP（窄屏折叠、DPI 单次换算、复制为唯一实心主按钮）；面板顶栏品牌/搜索/布局/更多、次行全部/文本/图片/文件/置顶 + 图库/表情独立入口、行高 56/缩略图 40/两级文本/悬停次动作/选中描边；OCR 与保存窗左预览右操作、主按钮右下并接入共享图标与 token；贴图仅配色改用 Border 角色，导出边界未改。
- 自动测试：`tokens_` 9、`icons_` 4、`toolbar_` 8、`view_` 5；`cargo check -p clippin-pin -p clippin-save -p clippin-ocr` 通过。
- 未测项：48 格（6 表面×2 主题×4 缩放）目前只由 `tokens_acceptance_matrix_covers_6_surfaces_2_themes_4_scales` 在 token/图标/度量层验证，未逐格截图人工检查合成桌面像素；窗口级真实 DPI 切换、无方框字与裁切的实机人工复核留待发布前人工验收。
- 回退：本批改动集中在 `work-002` 的 006 提交，`git revert` 该提交即可恢复旧主题/图标/工具栏。


## 参考图视觉修订（2026-12-15，用户确认方案 A）

用户提供界面参考图并选择“全部按图对齐”，在 `advisor/006-visual-revision` 分支落地的修订：

- 面板：主体改为白色浮层实色；顶栏品牌为主色圆角方块 + 白色 P 与 16px 标题（窗口图标仍沿用 ClipPin 独立标识，去掉条数副标）；次行筛选改为纯文字胶囊（选中浅蓝底 + 主色文字），图库/表情改为最右图标入口；列表选中态改为浅蓝底 + 左侧圆角强调条（去掉外描边）；行内次动作按类型显示——图片：识别文字/复制/粘贴，文本：图钉（置顶/取消），文件：更多；标题/副标题按参考图排版（图片显示“区域截图”与“1,280 × 720 · PNG”，文本/文件显示“类型 · 时间”）；底部固定快捷键条为“↑↓ 选择 / 实际绑定 粘贴 / 实际绑定 复制”，上方加细分隔线。
- 工具栏：主栏顺序调整为 保存 → 复制（唯一实心主按钮）→ 关闭（最右）；“移动”图标由四向箭头改为鼠标指针（重新生成图标字体与校验和）；标注选中态改为 SelectedFill 实色胶囊；参数行改为居中胶囊，含 “3 px” 数值、可拖动滑杆（1..=12 档）、竖分隔线与 5 个色点（选中色点为实心圈 + 白色对勾）。
- 说明：列表度量维持计划登记的 56 DIP 行高 / 40 DIP 缩略图（参考图为近似值，未改动 Metrics 与设计 token 计划）；“删除”保持在右键/更多菜单中，图库/表情仍为两个独立入口（参考图只画了星标）；OCR 行内动作调用现有 `clippin-ocr.exe` 打开图片，不新增识别能力。
- 测试同步：`toolbar_` 9（新增滑杆映射、顺序断言更新）、`view_` 7（新增按类型次动作、标题/图片尺寸千分位格式断言）；其余 006/007 用例不变；重跑 006/007 门禁。
