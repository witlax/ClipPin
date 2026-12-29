# 001 建立可重复构建、测试与版本基线

P0 · M · 低风险 · 工程与测试 · 无依赖  
计划基线：2026-12-15，ClipPin 0.1.0，本地目录无 Git HEAD。交接文件：`plans/001-baseline.md`。

## 执行边界与漂移检查

在 Windows PowerShell 5.1 下从 `D:\desktop111\clippin` 的隔离开发副本执行。顺序完成，每步都核对输出；不向远端提交，不碰真实历史、个人剪贴板或开机项。只允许修改下述范围及计划索引状态。已有仓库时用隔离分支 `advisor/001-baseline`，无仓库则保留基线副本，不自动初始化。

根 README.md、.gitignore、新建 scripts/verify.ps1、docs/RELEASE-CHECK.md；清单和锁文件只读。未经确认不得初始化仓库、上传代码、改版本、搬动旧文件或批量格式化。

先运行 `git rev-parse --short HEAD`；本次基线返回非仓库。若已有基线提交，以实际登记的 SHA 执行 `git diff --stat <基线SHA>..HEAD -- <本项文件>`。用 `Get-FileHash -Algorithm SHA256 <文件>` 比对以下前 12 位（新文件须先确认不存在）：

- `Cargo.toml 9D3384B0C00A`
- `Cargo.lock 353A7EF53344`
- `README.md EF20DC538E8F`
- `.gitignore 6D5B95A320E9`

前置任务改过同一文件时先审阅差异、记录已批准的新散列再继续。无法解释的变化或引文不符须停报。

## 现状与约束

README.md:49–53 写的是 `cargo test --workspace`、15 个测试和四个程序；Cargo.toml:3–12 另有 `"crates/savebox"` 与 `"crates/ocrbox"`。本次扫描计 28 个测试标记，core 22、overlay 6；它是起点，不代表本次跑过。实际数据根见 crates/core/src/paths.rs:4–8：`PathBuf::from(appdata).join("ClipPin")`，数据库名仍为 clippin.db。先能复现，再修改高风险路径。

源码路径省略的 crate 前缀均从 `crates/` 起算。遵循现有 Rust 2021、snake_case、Result 传播和中文用户提示；参考 `crates/core/src/db.rs:28–42` 的 `Store::open`，不要把失败默认为业务成功。设计约束见 `docs/技术栈与功能清单.md:195–204`：常驻私有内存 ≤15 MB，默认不联网，72 小时稳定性独立验收。

## 实施与逐步验证

1. 在隔离的 Windows 开发副本登记 rustc、cargo、工具链、系统版本、分辨率与 DPI。按 .gitignore 现有逐行模式补忽略 *.rs.broken、运行日志和本机验收产物；不删 docs 旧材料。记录无 Git 的事实，若已有仓库则沿用；确认后才建立本地版本基线，默认不推送。验：`(cargo metadata --no-deps --locked --offline --format-version 1 | ConvertFrom-Json).packages.Count` 输出 8。
2. 编写 Windows PowerShell 5.1 兼容的 scripts/verify.ps1。逐个检查原生命令退出码，任一构建或测试失败即非零返回；包含 check、release 测试、release 构建和六个 exe 存在性校验。将格式与 Clippy 单列，首轮登记存量，严禁用改代码绕过失败。验：`powershell -NoProfile -File scripts/verify.ps1` 退出 0；基线至少 28 项通过，0 失败；故意给测试桩设置非零退出码时脚本非零，不改业务源码。
3. 同步 README 的快捷键、实际数据位置、包清单、OCR 前置条件和旧版测量日期。发布清单列明六个 clippin- 前缀程序 daemon/panel/overlay/pin/ocr/save；安装、升级、卸载保留数据、第三方许可、签名与还原分别留证。验：`(Get-ChildItem target/release/clippin-*.exe | Measure-Object).Count` 在干净构建中为 6；`Select-String README.md -SimpleMatch 'clippin-ocr.exe','clippin-save.exe','%APPDATA%\ClipPin'` 三项均命中。

## 测试与交付门槛

在隔离副本复测脚本的成功、无目标文件和测试失败三条分支。以 crates/core/tests/store.rs:7–15 的隔离目录模式为参考，只处理本次创建的合成文件。脚本需记录每套件通过数、失败数和工具版本，不收集用户数据。

- [ ] 在已具备 Rust MSVC、Windows SDK 的开发环境运行 `cargo check --locked --workspace --all-targets`、`cargo test --locked --workspace --release`、`cargo build --locked --release --workspace`，均退出 0。无需安装新框架；缺组件先报。若明确新增本地 crate，经审阅仅更新必要锁文件后再使用 --locked。
- [ ] 每个筛选测试命令必须实际运行指定数量的测试，不能以 0 项通过冒充验证。用 `cargo fmt --all -- --check`、`cargo clippy --locked --workspace --all-targets` 对照基线，本项不引入新格式差异或警告；历史问题单列，不做全仓格式化。
- [ ] 用 `git status --short` 或无仓库时对照开发副本文件散列，确认未越界。登记运行环境、通过数、未测项和回退方法；未测则不标 DONE。更新 `plans/README.md` 对应行，除非负责人统一维护。

## 停止条件与维护

编译需要改依赖、当前通过数低于 28、不是 Windows MSVC 或需要使用真实账户资料时暂停。维护者新增二进制时同步清单和校验，签名与正式发版另行授权。 同一步合理修正后连续两次失败或需越界修改时标记 BLOCKED 并说明原因，禁止绕过验收。
