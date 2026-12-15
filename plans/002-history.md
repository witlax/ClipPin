# 002 数据库异常时保全原图，统一历史变更入口

P0 · L · 高风险 · 数据可靠性 · 依赖 001  
计划基线：2026-12-15，PickBoard 0.1.0，本地目录无 Git HEAD。交接文件：`plans/002-history.md`。

## 执行边界与漂移检查

在 Windows PowerShell 5.1 下从 `D:\desktop111\myco` 的隔离开发副本执行。顺序完成，每步都核对输出；不向远端提交，不碰真实历史、个人剪贴板或开机项。只允许修改下述范围及计划索引状态。已有仓库时用隔离分支 `advisor/002-history`，无仓库则保留基线副本，不自动初始化。

上列文件，新增 crates/daemon/src/history.rs、cleanup.rs；不改数据库格式、不改图像编码、不迁移真实用户目录。保留当前 IPC 枚举原有顺序，新增项仅追加。

先运行 `git rev-parse --short HEAD`；本次基线返回非仓库。若已有基线提交，以实际登记的 SHA 执行 `git diff --stat <基线SHA>..HEAD -- <本项文件>`。用 `Get-FileHash -Algorithm SHA256 <文件>` 比对以下前 12 位（新文件须先确认不存在）：

- `crates/core/src/db.rs F98AE57A6B66`
- `crates/daemon/src/main.rs DCA2E5220B19`
- `crates/panel/src/main.rs 150890DCFC31`
- `crates/core/src/ipc.rs 7C5E23C5A6E3`
- `crates/core/tests/store.rs 47074A0CF7E0`

前置任务改过同一文件时先审阅差异、记录已批准的新散列再继续。无法解释的变化或引文不符须停报。

## 现状与约束

core/src/db.rs:353–365 的 `Err(_) => Vec::new(),` 和 `iter.filter_map(|r| r.ok())` 可能把查询失败当作空集。daemon/src/main.rs:353–386 依据 `for path in store.blob_paths()` 清理不在集合里的旧文件。panel/src/main.rs:55、832–857、2371–2373 用可写库直接修改；daemon:144–150、185–189、300–327 另有两个写入口。误删风险来自引用快照不可靠，并非 SQLite 不合适。

源码路径省略的 crate 前缀均从 `crates/` 起算。遵循现有 Rust 2021、snake_case、Result 传播和中文用户提示；参考 `crates/core/src/db.rs:28–42` 的 `Store::open`，不要把失败默认为业务成功。设计约束见 `docs/技术栈与功能清单.md:195–204`：常驻私有内存 ≤15 MB，默认不联网，72 小时稳定性独立验收。

## 实施与逐步验证

1. 将 blob_paths 改为返回 Result 的全量读取；准备、查询、任意行解码失败均中止。将清理拆为获取完整引用、列候选、执行三个步骤；元数据异常、未知文件、非普通文件均跳过。只允许管理规范命名的程序自有图片和缩略图，保留 120 秒保护。先写故障注入测试，再接调用方。验：`cargo test --locked -p myco-daemon cleanup_` 至少 6 项通过，查询异常场景删除数为 0。
2. 将剪贴板写入、SaveImage、置顶、单删、多删、含或不含置顶的分时清空交给同一个写入者，清理与写入串行。失效快照不得跨写任务复用；文件用同目录独占暂存并原子发布。保留 WAL，写失败不得回成功，临时失败可重试；清理按写入触发并节流。验：`cargo test --locked -p myco-daemon history_` 至少 5 项通过，含并发同图、清理交错、写失败、置顶、分时清除。
3. 面板改用 Store::open_readonly，所有变更走带结果的 IPC，必要时追加 ClearIncludingPinned 请求。处理通信错误及 Response::Err；只有成功才刷新并显示成功提示。增加按种类过滤再分页：不能只筛最新 300 条。图片与文件各有独立类型，置顶不等于图库收藏。验：`cargo test --locked -p myco-core --test store` 至少 7 项通过；`Select-String crates/panel/src/main.rs -Pattern 'store\.(delete|toggle_pin|clear_before)|Store::open\('` 无命中。

## 测试与交付门槛

测试放在 cleanup.rs、history.rs 的 cfg(test) 和 core/tests/store.rs。注入读取失败、坏行、有效空库、近期文件、旧孤儿、已引用文件；合成 301 条新文本加 1 条旧图仍能按图检索。增加 0 上限、置顶跨页和同秒排序测试，created_at 相同用 id 稳定排序。

- [ ] 在已具备 Rust MSVC、Windows SDK 的开发环境运行 `cargo check --locked --workspace --all-targets`、`cargo test --locked --workspace --release`、`cargo build --locked --release --workspace`，均退出 0。无需安装新框架；缺组件先报。若明确新增本地 crate，经审阅仅更新必要锁文件后再使用 --locked。
- [ ] 每个筛选测试命令必须实际运行指定数量的测试，不能以 0 项通过冒充验证。用 `cargo fmt --all -- --check`、`cargo clippy --locked --workspace --all-targets` 对照基线，本项不引入新格式差异或警告；历史问题单列，不做全仓格式化。
- [ ] 用 `git status --short` 或无仓库时对照开发副本文件散列，确认未越界。登记运行环境、通过数、未测项和回退方法；未测则不标 DONE。更新 `plans/README.md` 对应行，除非负责人统一维护。

## 停止条件与维护

未能明确文件所有权、有效记录出现断链、测试需要真实目录、跨版本 IPC 无法区分时停止。保留既有库及原图；功能回退不能回到查询失败仍删除的路径。后续调整缩略图命名必须同步清理测试。 同一步合理修正后连续两次失败或需越界修改时标记 BLOCKED 并说明原因，禁止绕过验收。
