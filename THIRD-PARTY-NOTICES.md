# Third-Party Notices

PickBoard 自身代码与资源采用 Apache-2.0（见 `Cargo.toml`）。

## 图标

- `crates/ui-kit/assets/icons.ttf`、`crates/ui-kit/src/generated.rs` 与 `tools/icons/`：
  由本仓库 `tools/icons/build_font.py` 生成的 **PickBoard Icons** 自绘字形集，
  版本 `pickboard-icon-set 0.3.0`，许可 Apache-2.0（项目自有）。
  校验和见 `tools/icons/upstream.lock.json`。不包含 Microsoft Fluent 或 Bootstrap 素材。
- `crates/panel/assets/icons.ttf`、`crates/overlay/assets/icons.ttf`：
  历史遗留的 Bootstrap Icons 1.13.1 子集（MIT License, https://icons.getbootstrap.com），
  0.3.0 起不再被程序加载，仅作为迁移对照保留。

## 字体

程序界面中文字体使用系统自带字体（Microsoft YaHei / SimHei / SimSun，按可用性回退），
不随程序分发。

## Rust 依赖

第三方 crate 及其许可见 `Cargo.lock` 与各 crate 的 `Cargo.toml`（anyhow、serde、toml、
rusqlite、image、postcard、egui/eframe、windows/windows-sys 等）。
