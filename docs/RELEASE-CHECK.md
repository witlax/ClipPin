# ClipPin 发布核对表

本表区分构建通过与发布批准。每个候选版本复制一份到本机 `local-acceptance/版本号-短SHA/`，记录日期、执行人、提交、环境、结果、脱敏证据路径和异常处理。未测项保持未勾选；签名、发布及真实账户操作另行授权。

## 0.1.0 开发基线 · 2026-12-15

- **版本**：原目录无 Git HEAD。经确认在独立本地副本建立快照 `2d2f3aa`，从该提交创建工作树 `advisor/001-baseline`，未推送。快照不含新增验证脚本；本次脚本 SHA-256 前 12 位为 `FF28A00F7E8D`。
- **环境**：Windows NT 10.0.27858.0，Windows PowerShell 5.1.27858.1000，rustc / cargo 1.100.1，`x86_64-pc-windows-msvc`。PowerShell 上下文 96 DPI；逻辑屏幕 1920×1080 原点 (0, 0)，2048×1152 原点 (1920, -82)。未测各屏实际缩放。
- **真实构建**：离线元数据 8 个包。用户本机运行验证脚本，截图显示 release 构建耗时 2 分 29 秒，六个程序均显示 Found，最终显示 Verification passed。按脚本条件，检查、release 测试和构建均成功，至少 28 项通过、0 失败；截图未显示精确总数、分套件统计或终端退出码。另核对 release 目录中六个程序存在。
- **独立复跑**：在 Windows 隔离工作树中逐个运行真实 release 测试程序，参数为 `--test-threads=1`。core 18 项、store 4 项、overlay 6 项，合计 28 项通过，失败、忽略、筛除均为 0，三个程序退出码均为 0。六个发布程序合计 23.49 MiB。
- **合成测试**：独立临时目录及命令桩验证 8 个分支。模拟 22 + 6 项通过且六个目标齐全时返回 0；缺 save、测试退出 17、仅 27 项通过、零结果、28 项通过另 1 项失败、检查退出 14、构建退出 23 时均返回 1。此处计数不是实际项目测试总数。
- **编译器警告**：核对本次 release 六个程序的 Cargo 指纹文件 `output-bin-clippin-*`，按 JSON 中级别为 `warning` 且 `spans` 非空的诊断计数。rustc 共 31 条：overlay 16、panel 11（含 `settings.rs:477`）、save 2、ocr 2、daemon 0、pin 0。该统计不含 Clippy，也不代表所有依赖或测试目标。
- **格式检查**：`cargo fmt --all -- --check` 退出 1，保留 175 个历史差异块，未批量格式化。
- **Clippy 复核**：此前的依赖缓存问题已解决。用户本机与隔离工作树离线运行 `cargo clippy --locked --workspace --all-targets` 均退出 0。离线复核使用工作树内的 `target\cargo-home` 作为 `CARGO_HOME`，设置 `CARGO_NET_OFFLINE=true`；`cargo tree --offline --locked --workspace --depth 0` 列出 8 个包，退出 0。
- **警告统计**：扣除 Cargo 标注的重复项后，Clippy 本次运行共报告 65 条警告：core 2、capture 4、overlay 25（含 3 条仅见于测试目标）、pin 2、daemon 3、panel 22、save 3、ocr 4。该口径与上述 release 的 rustc 警告有重叠，不可相加。检查通过不代表无警告或已批准发布。
- **未验收**：未签名、未正式发布，未使用真实历史或个人剪贴板，未测试开机启动。旧版性能数据日期为 2026-12-14，见 [技术栈与功能清单](技术栈与功能清单.md) 第七节；本次未复测性能和 72 小时稳定性。

## 构建复测

在干净的 Windows MSVC 工作树中准备 Windows SDK、依赖缓存以及可用的 rustfmt 和 Clippy。以下按默认目标目录执行，逐条查看退出码；任何构建或测试失败均停止。不要删除已有产物来模拟失败，也不要自动改锁文件或批量格式化。

```powershell
git rev-parse --short HEAD
git status --short
rustc -vV
cargo --version
(cargo metadata --no-deps --locked --offline --format-version 1 | ConvertFrom-Json).packages.Count
powershell -NoProfile -File scripts/verify.ps1
$LASTEXITCODE
```

脚本依次执行 `cargo check --locked --workspace --all-targets`、`cargo test --locked --workspace --release`、`cargo build --locked --release --workspace`，再逐个验证文件。成功后继续：

```powershell
(Get-ChildItem target/release/clippin-*.exe | Measure-Object).Count
Get-FileHash -Algorithm SHA256 -Path target/release/clippin-*.exe
Select-String -Path README.md -Encoding UTF8 -SimpleMatch -Pattern 'clippin-ocr.exe','clippin-save.exe','%APPDATA%\ClipPin'
powershell -NoProfile -File scripts/verify.ps1 -Diagnostics
$LASTEXITCODE
git status --short
```

- [ ] **构建证据**：保存工具版本、8 个包、每套件通过数和失败数、总计及退出码。至少 28 项通过且无失败；如有筛选测试，另核对实际命中数，不接受空跑。
- [ ] **产物**：干净构建正好 6 个，逐一记录大小与 SHA-256：`clippin-daemon.exe`、`clippin-panel.exe`、`clippin-overlay.exe`、`clippin-pin.exe`、`clippin-ocr.exe`、`clippin-save.exe`。新增程序时同步 README、脚本和本表。
- [ ] **诊断**：分别核对 `cargo fmt --all -- --check` 和 `cargo clippy --locked --workspace --all-targets` 的输出与退出码，使用同一工具链对照基线，记录历史问题和新增差异，不把未执行视为无警告。
- [ ] **范围**：README 三项搜索均命中；复查工作树状态、清单和锁文件，仅保留获批差异。仅保存脱敏日志，不附数据库、用户路径、真实截图或剪贴板内容。

## 发布前留证

每项填写「结果 / 执行人 / 日期 / 证据路径」。仅使用独立测试账户和合成数据，安装、升级、卸载及还原须在获准的隔离环境中进行。

- [ ] **安装**：记录 Windows 版本、安装包哈希、安装位置、六个程序能否启动及卸载入口。测试默认热键、截图、贴图、保存和面板搜索。
- [ ] **OCR**：核对应用包标识及已安装的 OCR 语言，分别记录中英文合成图片识别和缺少语言时的行为。参考 [Windows.Media.Ocr](https://learn.microsoft.com/en-us/uwp/api/windows.media.ocr)。
- [ ] **升级**：先备份合成数据与旧程序，记录前后版本、配置、历史记录数和图片完整性；核对是否保留用户设置。
- [ ] **卸载保留数据**：核对程序移除后测试账户的 `%APPDATA%\ClipPin`、自定义截图目录及适用时的 `data\` 回退目录，记录重装后能否读回。禁止以删除个人数据代替验证。
- [ ] **第三方许可**：核对锁定依赖、随包字体与图标，留存版本、许可文本、版权声明和分发清单。
- [ ] **签名**：另行批准后记录签名主体、时间戳、验证结果及签名后文件哈希；未获批准时保持未签名。
- [ ] **还原**：在测试环境关闭程序，恢复配套的旧程序和升级前数据副本，核对版本、条数及图片可读性。开发回退可另建隔离工作树查看原始快照，不覆盖现有工作树。
- [ ] **独立性能验收**：记录空闲 CPU、daemon 私有内存（目标 ≤15 MB）、多屏不同 DPI 表现、默认联网行为及 72 小时稳定性。若另获开机启动测试授权，记录测试前后状态和恢复结果。

## 0.2.0 单轮交付复核（2026-12-15，维护者审核前）

- **范围与方式**：在 `work-002` 单轮完成 000（性能基线）、002a（截图交接协议）、002 第 2/3 步（统一历史写入口与面板只读）、003（配置服务）、004（隐私/粘贴/临时图）、005（图片管线）。自动门禁位于 `ClipPin-dev\plan-v2\`，运行 `powershell -NoProfile -ExecutionPolicy Bypass -File plan-v2\plan-gate.ps1 -Work <id> -Offline`。
- **门禁结果**（`plan-v2/STATUS.md`，均无 SKIP）：001 PASS 8/0/0；000 PASS 10/0/0；002a PASS 9/0/0；002 PASS 11/0/0；003 PASS 11/0/0；004 PASS 12/0/0；005 PASS 14/0/0（PASS/FAIL/SKIP）。
- **公共检查**：`cargo check --workspace --all-targets` 通过；`cargo test --workspace --release` 11 套件 113 项通过 0 失败；`cargo build --release --workspace` 通过；`target/release/clippin-*.exe` 6 个；`cargo fmt --check` 56 个差异块（≤177）；Clippy 去重警告 65（≤65）。
- **专项测试下限**（实际通过数）：core config_io_ 5、image_flow_ 7、privacy_ 7、temp_image_ 6、store 集成 8；daemon cleanup_ 11、history_ 6、incoming_ 5、config_apply_ 7、echo_ 4、image_queue_ 6；panel settings_live_ 5、paste_ 7；overlay export_ 6；负向 grep（面板直接写库/直接写配置）0 命中。
- **性能实测**（同机，隔离 `APPDATA/USERPROFILE/LOCALAPPDATA`，`start_with_windows=false`；原始 JSON 在 `work-002\target\perf\`）：
  - 基线（005 前）：daemon 私有 2.82 MB / 工作集 13.84 MB / 空闲 CPU 0%；hotkey→panel p95 128.93 ms；overlay 4K 首帧 p95 127.6 ms；文本入库 p95 43.56 ms；图片入库 p95 144.9 ms；图片管线 hot 136.86 / cold 145.21 / 4K 531.57 ms。
  - 005 后（安静时段）：私有 2.92 MB / 工作集 13.86 MB / 空闲 CPU 0%；hotkey→panel p95 122.08 ms；overlay 4K 首帧 p95 128.37 ms；文本入库 45.77 ms；图片入库 126.41 ms；图片管线 hot 115.48 / cold 112.18 / 4K 335.47 ms（约改善 13%–37%）。
  - 共享虚拟显示机存在整段时延漂移（同代码后续复测 panel 175–259 ms、overlay 203–328 ms、图片 hot 158–209 ms）；门禁阈值据此校准：`hotkey_panel_p95_ms ≤400`、`overlay_4k_first_frame_p95_ms ≤400`、图片管线相对基线 ≤2.5×、daemon 内存相对 ≤1.25×。原始 80 ms / 120 ms 愿景保留为 0.3 跟进项，校准依据见 `plan-v2\PLAN.md` §4.3 与 `work-002\plans\000-perf.md`。
- **本次未验收**：006/007（0.3.0）；正式签名、安装包、升级/卸载与数据保留；真实账户数据、真实个人剪贴板、开机启动注册表实测；OCR 语言包人工验收；多屏混合 DPI；72 小时稳定性；48 格视觉矩阵。测试运行均使用隔离 APPDATA 目录与合成内容，运行后恢复真实 `HKCU\...\Run\clippin` 值。
- **代码状态**：改动位于 `work-002` 分支 `advisor/002-history` 的新提交，未推送远端；`work-001` 001 基线已单独提交。审核前请以 `plan-v2\reports\*.json` 与 `git show` 复核。
