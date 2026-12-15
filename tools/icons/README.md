# PickBoard Icons (0.3.0)

`build_font.py` 生成 `crates/ui-kit/assets/icons.ttf` 与 `crates/ui-kit/src/generated.rs`，
并把字形清单、码位、字体大小、SHA-256 与 FNV-1a 校验和写入 `tools/icons/upstream.lock.json`。

## 来源与取舍

- 计划首选 Microsoft Fluent System Icons Regular 20（MIT）。交付环境没有外网
  （`raw.githubusercontent.com` 不可达），无法锁定上游版本并逐枚下载 SVG，因此本轮采用
  **项目自绘的离线字形集**：20 DIP 网格、圆角/实心轮廓与 Fluent Regular 20 的视觉规格一致，
  但**不包含任何 Microsoft Fluent 或 Bootstrap Icons 的图形素材**。所有轮廓定义在本文件
  同目录的 `build_font.py` 中可审计，许可为项目 Apache-2.0（`THIRD-PARTY-NOTICES.md`）。
- 旧的 `crates/panel/assets/icons.ttf` 与 `crates/overlay/assets/icons.ttf`
  （Bootstrap Icons 子集，MIT）暂时保留在仓库中以免扩大改动面；面板与覆盖层已不再加载它们。
  待人工确认后可在后续清理提交中删除。
- 新增动作必须先在 `build_font.py` 增加轮廓、重新生成字体与清单，再在
  `pickboard_ui_kit::ActionId` 登记中文名、图标与提示；禁止用字符（如 `★`、`Aa`）替代图形。

## 生成与校验

生成脚本需要 fontTools（本机位于 `.workbuddy` Python 环境的 site-packages）。
把该 site-packages 加入 `PYTHONPATH` 后执行 `python tools/icons/build_font.py`，
然后运行 `cargo test -p pickboard-ui-kit icons_` 与 `cargo test -p myco-overlay toolbar_`。

- 字体 family 为 `PickBoard Icons`（Regular），码位从 `U+F0000` 起按语义顺序分配。
- `head.created/modified` 固定为 0，重复生成字节一致（SHA-256 稳定）。
- 校验：`icons_manifest_matches_embedded_font` 复核字节长度与 FNV-1a；
  `toolbar_gdi_resolves_the_embedded_family` 通过 GDI `AddFontMemResourceEx` + `GetTextFaceW`
  验证真实 family 名；egui 侧在面板/OCR/保存窗注册同名 family。

## 差异记录

计划原文要求“主选 Fluent Regular 20”；在离线下无法合规取得上游素材，本轮以自绘字形集交付，
语义、码位、清单、许可、GDI/egui 双端加载与校验均按计划落实。若后续需要换回 Fluent 官方
子集，只需替换 `build_font.py` 的轮廓来源并保持 `IconId` 名称/语义不变，调用方无需改动。
