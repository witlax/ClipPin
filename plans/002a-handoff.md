# 002a 截图交接协议（从 002 审阅结论与 005 第 4 步提前）

状态：DONE（2026-12-15，门禁 002a 通过 9/0/0）

## 交付

- `crates/overlay/src/handoff.rs`：`clippin-in-{pid}-{seq}.png` 全局唯一命名、`.part` 独占创建（create_new，同名绝不覆盖）、写完关闭后 rename 发布；`deliver()` 按 v2 协议只交文件名并检查业务回执，失败（服务断开/业务拒绝）返回“图片未入历史：原因”并清理自己的交接文件。
- `crates/core/src/ipc.rs`：追加 `Request::HandoffImage { name, width, height }`（原枚举顺序不变）；旧 `SaveImage` 保留枚举但 daemon 明确拒绝。
- `crates/daemon/src/incoming.rs`：`is_own_name` 归属校验、`accept_own` 仅接受 `incoming` 目录内自有命名普通文件（拒绝符号链接/重解析点），业务成功后才删除；失败保留文件；`cleanup_stale` 启动清理只回收自有命名且超过 120 秒保护期的文件，不做整目录删除；`reject_legacy` 不读不删任意路径。
- `crates/overlay/src/main.rs` `finish_capture`：入库失败时分清“已复制，未入历史 / 截图已保存，未入历史 / 截图完成，未入历史”并弹出对应提示；`push_to_daemon` 改用 v2 交接。

## 自动门禁证据

- `cargo test --locked -p clippin-overlay export_`：6 项通过（并发唯一、同名不覆盖、服务断开清理、业务拒绝回传、成功保留、回声指纹一致）。
- `cargo test --locked -p clippin-daemon incoming_`：5 项通过（非自有路径拒绝、自有文件成功入库并删除、未完成 `.part` 保留、重放/旧版请求拒绝且外部文件保留、清理只删超期自有文件）。
- 公共门禁：check / release 测试 113 项 0 失败 / release 构建 / 6 个 exe / fmt 56 ≤ 177 / clippy 65 ≤ 65。
