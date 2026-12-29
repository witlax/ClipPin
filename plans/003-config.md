# 003 设置即时生效，写入失败可恢复

P0 · L · 中高风险 · 配置与快捷键 · 依赖 001、002  
计划基线：2026-12-15，ClipPin 0.1.0，本地目录无 Git HEAD。交接文件：`plans/003-config.md`。

## 执行边界与漂移检查

在 Windows PowerShell 5.1 下从 `D:\desktop111\clippin` 的隔离开发副本执行。顺序完成，每步都核对输出；不向远端提交，不碰真实历史、个人剪贴板或开机项。只允许修改下述范围及计划索引状态。已有仓库时用隔离分支 `advisor/003-config`，无仓库则保留基线副本，不自动初始化。

上列文件、新建 crates/daemon/src/config_service.rs；不动数据库、图片内容及截图引擎。面板尺寸等偏好只能更新自己的字段，不准覆盖整个过时快照。

先运行 `git rev-parse --short HEAD`；本次基线返回非仓库。若已有基线提交，以实际登记的 SHA 执行 `git diff --stat <基线SHA>..HEAD -- <本项文件>`。用 `Get-FileHash -Algorithm SHA256 <文件>` 比对以下前 12 位（新文件须先确认不存在）：

- `crates/core/src/config.rs 0061A03D895D`
- `crates/core/src/hotkey.rs 6AF3EB042A75`
- `crates/core/src/ipc.rs 7C5E23C5A6E3`
- `crates/daemon/src/main.rs DCA2E5220B19`
- `crates/panel/src/settings.rs 41649B009930`
- `crates/panel/src/main.rs 150890DCFC31`

前置任务改过同一文件时先审阅差异、记录已批准的新散列再继续。无法解释的变化或引文不符须停报。

## 现状与约束

daemon/src/main.rs:475–485 的 `let config = current_config();` 从缓存读取并写回原值。core/src/config.rs:127–138 解析失败 `.unwrap_or_default()`，daemon:110–111 随即 `let _ = config.save();`。panel/src/settings.rs:273–278 忽略重载结果，221–233 校验遗漏第三个全局键；panel/src/main.rs:987、1201 整份保存窗口偏好。配置是否真正生效必须由应用它的进程确认。

源码路径省略的 crate 前缀均从 `crates/` 起算。遵循现有 Rust 2021、snake_case、Result 传播和中文用户提示；参考 `crates/core/src/db.rs:28–42` 的 `Store::open`，不要把失败默认为业务成功。设计约束见 `docs/技术栈与功能清单.md:195–204`：常驻私有内存 ≤15 MB，默认不联网，72 小时稳定性独立验收。

## 实施与逐步验证

1. 区分文件不存在、合法、不可读、解析失败；沿用 `#[serde(default)]` 兼容旧字段。只有明确首次启动才能初始化，错误时保留原件和最近有效值；没有可信配置时暂停记录并提示。采用同目录临时文件、刷新、原子替换，不先删除原件。验：`cargo test --locked -p clippin-core config_io_` 至少 5 项通过，含坏 TOML 原字节不变、写失败恢复、旧字段补齐。
2. 以 daemon 为唯一写入者，设置页发送有版本号的字段补丁；旧版本冲突返回当前快照供合并。三组全局快捷键解析成规范修饰键和键码后检查重复；本地键按上下文去重，不接受解析时被静默忽略的 Win 修饰键。先验证并准备，应用失败恢复旧注册、旧配置及启动项；失败细节可见。IPC 工作线程等待消息线程的实际结果，不能把 PostMessage 成功当作应用成功；设置超时，不持锁等待。验：`cargo test --locked -p clippin-daemon config_apply_` 至少 6 项通过，含冲突、交换、未占用、回滚、超时和陈旧修订。
3. 保留约 400 ms 防抖，最后一次编辑重置计时；关闭窗口前处理未提交状态。控件显示“应用中 / 已生效 / 未生效：原因”，仅收到成功才更新 saved。偏好走字段级补丁。验：`cargo test --locked -p clippin-panel settings_live_` 至少 4 项通过；`Select-String crates/panel/src/main.rs,crates/panel/src/settings.rs -Pattern '(config|draft)\.save\(|autostart::sync'` 无直接写入。

## 测试与交付门槛

在 config.rs、config_service.rs、settings.rs 内做纯逻辑测试，参考 config.rs:334 的组合键断言。用假的注册器、启动项和存储，不操作真实注册表。模拟改搜索热键、关闭图片记录、同时调整窗口宽度；重启前后均保留三个字段。

- [ ] 在已具备 Rust MSVC、Windows SDK 的开发环境运行 `cargo check --locked --workspace --all-targets`、`cargo test --locked --workspace --release`、`cargo build --locked --release --workspace`，均退出 0。无需安装新框架；缺组件先报。若明确新增本地 crate，经审阅仅更新必要锁文件后再使用 --locked。
- [ ] 每个筛选测试命令必须实际运行指定数量的测试，不能以 0 项通过冒充验证。用 `cargo fmt --all -- --check`、`cargo clippy --locked --workspace --all-targets` 对照基线，本项不引入新格式差异或警告；历史问题单列，不做全仓格式化。
- [ ] 用 `git status --short` 或无仓库时对照开发副本文件散列，确认未越界。登记运行环境、通过数、未测项和回退方法；未测则不标 DONE。更新 `plans/README.md` 对应行，除非负责人统一维护。

## 停止条件与维护

不可逆覆盖、消息线程互等、旧版本配置字段丢失或需要管理员权限即停止。后续新增键必须同时覆盖录制器、热键解析、冲突检测、操作提示与迁移。 同一步合理修正后连续两次失败或需越界修改时标记 BLOCKED 并说明原因，禁止绕过验收。
