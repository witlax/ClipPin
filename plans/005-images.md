# 005 缩短热键等待，合并截图与剪贴板图片处理

P1 · L · 高风险 · 性能与可靠性 · 依赖 002、003、004  
计划基线：2026-12-15，ClipPin 0.1.0，本地目录无 Git HEAD。交接文件：`plans/005-images.md`。

## 执行边界与漂移检查

在 Windows PowerShell 5.1 下从 `D:\desktop111\clippin` 的隔离开发副本执行。顺序完成，每步都核对输出；不向远端提交，不碰真实历史、个人剪贴板或开机项。只允许修改下述范围及计划索引状态。已有仓库时用隔离分支 `advisor/005-images`，无仓库则保留基线副本，不自动初始化。

上列文件及此前建立的 crates/daemon/src/history.rs，新增同目录 image_worker.rs、scripts/measure-images.ps1；不更换截图后端、像素哈希算法、存量文件命名或数据库 schema。

先运行 `git rev-parse --short HEAD`；本次基线返回非仓库。若已有基线提交，以实际登记的 SHA 执行 `git diff --stat <基线SHA>..HEAD -- <本项文件>`。用 `Get-FileHash -Algorithm SHA256 <文件>` 比对以下前 12 位（新文件须先确认不存在）：

- `crates/core/src/clipboard.rs C63EC5F09C90`
- `crates/core/src/image_util.rs 9F27BF95CF92`
- `crates/core/src/db.rs F98AE57A6B66`
- `crates/daemon/src/main.rs DCA2E5220B19`
- `crates/overlay/src/main.rs 633C7DECE5E7`
- `crates/core/src/ipc.rs 7C5E23C5A6E3`

前置任务改过同一文件时先审阅差异、记录已批准的新散列再继续。无法解释的变化或引文不符须停报。

## 现状与约束

daemon/src/main.rs:500–511 的 `on_clipboard_update();` 和热键共用消息线程；core/src/clipboard.rs:230–251 持有剪贴板直到 `decode_dib(&dib)`。image_util.rs:4–22 的指纹、缩放会解码，daemon:594、398、db.rs:207 又分别计算指纹。overlay:2285–2296 用分钟粒度路径且 `let _ = ipc::call`。默认路径最多有四次 PNG 解码，不等于四份同时驻留；耗时须实测。

源码路径省略的 crate 前缀均从 `crates/` 起算。遵循现有 Rust 2021、snake_case、Result 传播和中文用户提示；参考 `crates/core/src/db.rs:28–42` 的 `Store::open`，不要把失败默认为业务成功。设计约束见 `docs/技术栈与功能清单.md:195–204`：常驻私有内存 ≤15 MB，默认不联网，72 小时稳定性独立验收。

## 实施与逐步验证

1. 先加无正文、无路径的分段计时与计数。采用自生成无敏感内容的 1080p、4K、8K 和长条图；留存当前版数据，区分冷、热各 50 次，记录中位数与 P95。验：`powershell -NoProfile -File scripts/measure-images.ps1 -Mode Baseline` 生成 target 下基线，缺少真实可见时间则标记未测，不可用进程启动代替首帧。
2. 快速复制当前格式受控快照并释放系统剪贴板，后移解码、编码、指纹和缩放；校对序列号，不能把下次复制当本次内容。按字节和数量限流，初始预算待验证：排队最多 3 张且总计不超过 128 MiB，单张超预算单独拒绝并明确提示，不阻塞热键、不静默丢弃。验：`cargo test --locked -p clippin-daemon image_queue_` 至少 5 项通过，含积压、超限、顺序、取消、文本不被阻塞。
3. 引入处理结果结构：原始像素指纹、存储像素指纹、最终尺寸和编码字节。一次解码、可选降采样、至多一次必要编码；相同尺寸复用指纹，缩放后重新计算存储指纹；存盘和入库不再重复解码。主动保存保持原分辨率。验：`cargo test --locked -p clippin-core image_flow_` 至少 6 项通过，覆盖同像素不同压缩、透明通道、损坏输入、上下限和原图不变。
4. 截图直传与系统回读以同一操作关联去重，明确只由一条路径执行存储；独占创建临时文件，检查 IPC 连接、写入和业务回执，失败分清“已复制、未入历史”，不能把关闭记录视作错误。验：`cargo test --locked -p clippin-overlay export_` 至少 4 项通过；`powershell -NoProfile -File scripts/measure-images.ps1 -Mode Compare` 输出同机前后对比，不得降低正确率。

## 测试与交付门槛

在 image_worker.rs、image_util.rs、overlay/src/main.rs 的测试模块生成合成数据，参考 image_util.rs:42–55。统计正常 PNG 入库全量解码次数 ≤1；同一截图复制加直传仅一次写入。真机在隔离 Windows 测试账户使用合成图片，记录硬件与 DPI；热键到面板 P95 目标 ≤80 ms、4K 冻结首帧 ≤120 ms；60 秒空闲单核 ≤0.1%、daemon 私有内存 ≤15 MB。未测不签收。

- [ ] 在已具备 Rust MSVC、Windows SDK 的开发环境运行 `cargo check --locked --workspace --all-targets`、`cargo test --locked --workspace --release`、`cargo build --locked --release --workspace`，均退出 0。无需安装新框架；缺组件先报。若明确新增本地 crate，经审阅仅更新必要锁文件后再使用 --locked。
- [ ] 每个筛选测试命令必须实际运行指定数量的测试，不能以 0 项通过冒充验证。用 `cargo fmt --all -- --check`、`cargo clippy --locked --workspace --all-targets` 对照基线，本项不引入新格式差异或警告；历史问题单列，不做全仓格式化。
- [ ] 用 `git status --short` 或无仓库时对照开发副本文件散列，确认未越界。登记运行环境、通过数、未测项和回退方法；未测则不标 DONE。更新 `plans/README.md` 对应行，除非负责人统一维护。

## 停止条件与维护

如快照错序、旧图片不再去重、热键线程等待队列或需要操作本人剪贴板则停止。保留旧管线作为构建期回滚选择，不能同时运行两条重复写入。长期测试另记录 72 小时同负载回稳后的私有内存增量，目标 <2 MB。 同一步合理修正后连续两次失败或需越界修改时标记 BLOCKED 并说明原因，禁止绕过验收。
