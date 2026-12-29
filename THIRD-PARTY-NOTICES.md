# Third-Party Notices

ClipPin is licensed under the Apache License, Version 2.0.

## Embedded Icon Font

- **Microsoft Fluent System Icons** (`@fluentui/svg-icons` v1.1.348)
  - Copyright (c) Microsoft Corporation
  - License: MIT License
  - Source: https://github.com/microsoft/fluentui-system-icons
  - Usage: 74 Regular/Filled icons compiled offline into a compact TrueType subset (`crates/ui-kit/assets/icons.ttf`, family `ClipPin Icons`) by `tools/icons/build_font.py`. Exact glyph manifest and SHA-256 are recorded in `tools/icons/upstream.lock.json`.

## Offline High-Accuracy OCR Engine (Optional / Bundled in Release)

- **RapidOCR-json** (v0.2.0) & **RapidOCR / PaddleOCR PP-OCRv4**
  - License: Apache License, Version 2.0
  - Source: https://github.com/hiroi-sora/RapidOCR-json / https://github.com/PaddlePaddle/PaddleOCR
- **ONNX Runtime** (bundled inside RapidOCR-json)
  - Copyright (c) Microsoft Corporation
  - License: MIT License

## Rust Crates

All Rust crate dependencies and their exact locked versions are listed in `Cargo.lock`, using permissive licenses (MIT / Apache-2.0 / Zlib / BSD / Unicode-3.0). Key runtime crates include:

- `egui` / `eframe` / `epaint` (MIT OR Apache-2.0)
- `rusqlite` with bundled SQLite (MIT / Public Domain)
- `image` (MIT OR Apache-2.0)
- `windows` / `windows-sys` (MIT OR Apache-2.0)
- `serde` / `toml` / `postcard` / `anyhow` (MIT OR Apache-2.0)
