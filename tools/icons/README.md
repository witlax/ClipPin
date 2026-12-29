# ClipPin Icons (Microsoft Fluent System Icons 20px)

`build_font.py` 从官方 **Microsoft Fluent System Icons** (`@fluentui/svg-icons` v1.1.348, MIT)
SVG 源码编译生成 `crates/ui-kit/assets/icons.ttf` 与 `crates/ui-kit/src/generated.rs`，
并把 74 枚字形清单、码位、字体大小、SHA-256 与 FNV-1a 校验和写入 `tools/icons/upstream.lock.json`。

## 来源与许可

- 上游来源：`@fluentui/svg-icons` v1.1.348（`20_regular` / `20_filled` 规格），MIT 许可，
  已完整归档至 `THIRD-PARTY-NOTICES.md`。
- 轮廓转换：通过 `fontTools.svgLib.path.SVGPath` → `Cu2QuPen` → 按多边形嵌套深度自动校正
  TrueType 绕向（外轮廓顺时针、内孔逆时针）→ `TTGlyphPen`，消除所有反色或漏填充字形。
- 新增动作必须先在 `build_font.py` 的 `ICON_SPECS` 中登记 Fluent SVG 文件名、重新生成字体与清单，
  再在 `clippin_ui_kit::IconId` 与 `ActionId` 注册中文名、图标与提示。

## 生成与校验

```powershell
python tools/icons/build_font.py --svg-dir <path-to-fluent-icons-dir>
cargo test --locked -p clippin-ui-kit
cargo test --locked -p clippin-overlay toolbar_
```

- 字体 family 为 `ClipPin Icons`（Regular），码位从 `U+F0000` 起按语义顺序分配（当前 74 枚）。
- `head.created/modified` 固定为 0，重复生成字节完全一致（SHA-256 稳定）。
- 校验：`icons_manifest_matches_embedded_font` 复核字节长度与 FNV-1a；
  `toolbar_gdi_resolves_the_embedded_family` 通过 GDI `AddFontMemResourceEx` + `GetTextFaceW`
  验证真实 family 名；egui 侧在面板 / 设置 / OCR / 保存对话框注册同名 family。
