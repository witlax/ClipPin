# 004 尊重历史排除意图，避免误粘贴和临时图残留

P0 · L · 高风险 · 用户控制 · 依赖 002、003  
计划基线：2026-12-15，ClipPin 0.1.0，本地目录无 Git HEAD。交接文件：`plans/004-privacy.md`。

## 执行边界与漂移检查

在 Windows PowerShell 5.1 下从 `D:\desktop111\clippin` 的隔离开发副本执行。顺序完成，每步都核对输出；不向远端提交，不碰真实历史、个人剪贴板或开机项。只允许修改下述范围及计划索引状态。已有仓库时用隔离分支 `advisor/004-privacy`，无仓库则保留基线副本，不自动初始化。

上列文件及新建 crates/core/src/privacy.rs、temp_image.rs、lib.rs 模块声明、crates/panel/src/paste.rs；仅处理本程序临时图，不改用户主动保存、收藏、历史图片和其他程序文件。

先运行 `git rev-parse --short HEAD`；本次基线返回非仓库。若已有基线提交，以实际登记的 SHA 执行 `git diff --stat <基线SHA>..HEAD -- <本项文件>`。用 `Get-FileHash -Algorithm SHA256 <文件>` 比对以下前 12 位（新文件须先确认不存在）：

- `crates/core/src/clipboard.rs C63EC5F09C90`
- `crates/core/src/config.rs 0061A03D895D`
- `crates/daemon/src/main.rs DCA2E5220B19`
- `crates/panel/src/main.rs 150890DCFC31`
- `crates/panel/src/settings.rs 41649B009930`
- `crates/overlay/src/main.rs 633C7DECE5E7`
- `crates/ocrbox/src/main.rs 4B33EB1A92A7`

前置任务改过同一文件时先审阅差异、记录已批准的新散列再继续。无法解释的变化或引文不符须停报。

## 现状与约束

daemon/src/main.rs:579–618 在图片和文件之后才有 `sensitive::classify(&text)`。panel/src/main.rs:890–912 切焦后 `Sleep(60);` 就发粘贴按键，未最终确认目标。overlay/src/main.rs:2234–2241 写 `clippin-ocr-{stamp}-{}.png` 后异步启动，ocrbox/src/main.rs:62–94 也接受外部文件路径。清理必须限定在本程序拥有的临时文件，不能删任意输入。

源码路径省略的 crate 前缀均从 `crates/` 起算。遵循现有 Rust 2021、snake_case、Result 传播和中文用户提示；参考 `crates/core/src/db.rs:28–42` 的 `Store::open`，不要把失败默认为业务成功。设计约束见 `docs/技术栈与功能清单.md:195–204`：常驻私有内存 ≤15 MB，默认不联网，72 小时稳定性独立验收。

## 实施与逐步验证

1. 在读取正文和图片前统一判断暂停、系统历史排除、来源应用排除、类型开关；任一明确排除都不入库也不生成缩略图。尊重 ExcludeClipboardContentFromMonitorProcessing 和 CanIncludeInClipboardHistory=0。来源不确定且启用严格排除时不记。主动保存和手动复制仍可使用；暂停时连 SaveImage 自动入库也阻止。记录仅包含分类和计数。验：`cargo test --locked -p clippin-core privacy_` 至少 7 项通过，含文本、文件、图像三条路径。
2. 用可注入的焦点接口，校验原窗口、所属进程及当前前台；恢复失败或目标变化只复制，显示“已复制，请手动粘贴”，不向其他窗口发键。不尝试跨权限强制切焦。文件条目回写真实文件列表，单列“复制路径”。自身写入的回声采用先登记、失败撤销、短期有效且精确匹配，禁止只按较短前缀吞掉真实复制。验：`cargo test --locked -p clippin-panel paste_` 至少 6 项通过；`cargo test --locked -p clippin-daemon echo_` 至少 3 项通过。
3. OCR 临时图片使用专属目录、独占文件和明确所有权；预览/重识别结束再释放。启动失败父进程回收，正常关闭子进程回收，异常退出下次仅回收能确认闲置的自有图。外部命令行传入文件一律只读。验：`cargo test --locked -p clippin-core temp_image_` 至少 5 项通过；`cargo check --locked -p clippin-ocr -p clippin-overlay` 退出 0。

## 测试与交付门槛

在 privacy.rs、paste.rs、daemon/src/main.rs 和 temp_image.rs 内构造假事件、假窗口与测试目录。测试应验证排除路径在读取内容前短路、焦点切换时发送按键次数为零、外部 PNG 和仍被使用的临时文件始终存在。补充无 OCR 语言包及无包标识的人工验收。

- [ ] 在已具备 Rust MSVC、Windows SDK 的开发环境运行 `cargo check --locked --workspace --all-targets`、`cargo test --locked --workspace --release`、`cargo build --locked --release --workspace`，均退出 0。无需安装新框架；缺组件先报。若明确新增本地 crate，经审阅仅更新必要锁文件后再使用 --locked。
- [ ] 每个筛选测试命令必须实际运行指定数量的测试，不能以 0 项通过冒充验证。用 `cargo fmt --all -- --check`、`cargo clippy --locked --workspace --all-targets` 对照基线，本项不引入新格式差异或警告；历史问题单列，不做全仓格式化。
- [ ] 用 `git status --short` 或无仓库时对照开发副本文件散列，确认未越界。登记运行环境、通过数、未测项和回退方法；未测则不标 DONE。更新 `plans/README.md` 对应行，除非负责人统一维护。

## 停止条件与维护

遇到依赖真实剪贴板、需要提升权限、无法确定文件所有权或排除后仍生成内容缓存时暂停。正式版不要承诺所有绿色版都能使用系统 OCR。资料：[微软剪贴板格式](https://learn.microsoft.com/en-us/windows/win32/dataxchg/clipboard-formats)；[系统 OCR 支持范围](https://learn.microsoft.com/en-us/uwp/api/windows.media.ocr)。 同一步合理修正后连续两次失败或需越界修改时标记 BLOCKED 并说明原因，禁止绕过验收。
