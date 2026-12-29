#!/usr/bin/env python3
"""Compile authentic Microsoft Fluent System Icons (16px Regular / 20px Filled, MIT)
into the embedded ClipPin Icons TrueType font and generated Rust manifest.

Using Fluent 16_regular (1.5px stroke on 16px grid = ~9.4% relative stroke weight)
gives visibly crisper, medium-bold lines at 18-21px toolbar sizes compared to 20_regular.

Upstream source: @fluentui/svg-icons (MIT, Microsoft Corporation)
Requires: Python 3.10+ and fontTools.

Usage:
  python tools/icons/build_font.py --svg-dir <path-to-fluent-icons-dir>
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import pathlib
import sys
import xml.etree.ElementTree as ET

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.cu2quPen import Cu2QuPen
from fontTools.pens.recordingPen import RecordingPen
from fontTools.pens.transformPen import TransformPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.svgLib.path import SVGPath

ROOT = pathlib.Path(__file__).resolve().parents[2]
FONT_PATH = ROOT / "crates" / "ui-kit" / "assets" / "icons.ttf"
RUST_PATH = ROOT / "crates" / "ui-kit" / "src" / "generated.rs"
MANIFEST_PATH = ROOT / "tools" / "icons" / "upstream.lock.json"

UPM = 1000
ASCENT = 900
DESCENT = -100
FAMILY = "ClipPin Icons"
STYLE = "Regular"
UPSTREAM_VERSION = "1.1.348"
VERSION = f"Version 0.4.0 (Fluent {UPSTREAM_VERSION})"
BASE_CODE = 0xF0000

# (IconId variant, fluent svg filename, Chinese semantic description)
# Prefer 16_regular / 16_filled (thicker relative stroke weight) and 20_filled for the 4 icons without 16px.
ICON_SPECS: list[tuple[str, str, str]] = [
    ("Move", "cursor_16_regular.svg", "鼠标指针（移动选区）"),
    ("Shapes", "shapes_16_regular.svg", "形状（矩形/椭圆/聚光灯）"),
    ("Pen", "edit_16_regular.svg", "画笔"),
    ("Highlight", "highlight_16_regular.svg", "高亮"),
    ("Mosaic", "__MOSAIC_CHECKER__", "马赛克"),
    ("Text", "text_t_16_regular.svg", "文字标注"),
    ("Number", "number_circle_1_16_regular.svg", "序号标注"),
    ("Picker", "eyedropper_16_regular.svg", "取色器"),
    ("Palette", "color_16_regular.svg", "颜色"),
    ("Undo", "arrow_undo_16_regular.svg", "撤销"),
    ("Redo", "arrow_redo_16_regular.svg", "重做"),
    ("Copy", "copy_16_regular.svg", "复制"),
    ("Save", "save_16_regular.svg", "保存"),
    ("Ocr", "scan_text_16_regular.svg", "识别文字（OCR）"),
    ("Smile", "emoji_16_regular.svg", "表情"),
    ("Pin", "pin_16_regular.svg", "置顶（未选中）"),
    ("PinFilled", "pin_16_filled.svg", "置顶（已选中）"),
    ("PinWindow", "pin_16_regular.svg", "贴图到屏幕"),
    ("Star", "star_16_filled.svg", "收藏到图库"),
    ("StarOutline", "star_16_regular.svg", "收藏（未选中）"),
    ("Scroll", "arrow_autofit_height_20_filled.svg", "长截图"),
    ("Close", "dismiss_16_regular.svg", "关闭"),
    ("Search", "search_16_regular.svg", "搜索"),
    ("Layout", "apps_16_regular.svg", "切换布局"),
    ("More", "more_horizontal_16_regular.svg", "更多"),
    ("Settings", "settings_16_regular.svg", "设置"),
    ("Paste", "clipboard_paste_16_regular.svg", "粘贴"),
    ("Delete", "delete_16_regular.svg", "删除"),
    ("Image", "image_16_regular.svg", "图片"),
    ("Files", "folder_16_regular.svg", "文件"),
    ("FolderOpen", "folder_open_16_regular.svg", "打开文件夹"),
    ("Grip", "re_order_dots_vertical_16_regular.svg", "拖动工具栏"),
    ("Plus", "add_16_regular.svg", "加粗/变大"),
    ("Minus", "subtract_16_regular.svg", "变细/变小"),
    ("ChevronDown", "chevron_down_16_regular.svg", "展开"),
    ("ChevronUp", "chevron_up_16_regular.svg", "收起"),
    ("ChevronRight", "chevron_right_16_regular.svg", "返回/前进"),
    ("ArrowLeft", "arrow_left_16_regular.svg", "返回"),
    ("ArrowUpRight", "arrow_up_right_16_regular.svg", "箭头"),
    ("ArrowDownUp", "arrow_sort_16_regular.svg", "排序/上下"),
    ("Check", "checkmark_16_regular.svg", "成功/勾选"),
    ("CheckCircle", "checkmark_circle_16_regular.svg", "已完成"),
    ("Camera", "camera_16_regular.svg", "截图"),
    ("Keyboard", "keyboard_16_regular.svg", "快捷键"),
    ("Display", "desktop_16_regular.svg", "显示器"),
    ("Database", "database_16_regular.svg", "历史数据"),
    ("Tools", "wrench_16_regular.svg", "工具"),
    ("Reload", "arrow_clockwise_16_regular.svg", "刷新"),
    ("Record", "record_16_regular.svg", "录制/状态"),
    ("Sun", "weather_sunny_16_regular.svg", "浅色主题"),
    ("Moon", "weather_moon_16_regular.svg", "深色主题"),
    ("Half", "dark_theme_20_filled.svg", "跟随系统"),
    ("Warn", "warning_16_regular.svg", "警告"),
    ("Info", "info_16_regular.svg", "信息"),
    ("Power", "power_20_filled.svg", "常驻/退出"),
    ("Scissors", "cut_16_regular.svg", "裁剪"),
    ("Crop", "crop_16_regular.svg", "区域选择"),
    ("Fullscreen", "full_screen_maximize_16_regular.svg", "全屏/虚拟桌面"),
    ("Mouse", "cursor_16_regular.svg", "鼠标操作"),
    ("TextCursor", "textbox_16_regular.svg", "文本输入"),
    ("Window", "window_16_regular.svg", "窗口"),
    ("BoundingBox", "select_object_16_regular.svg", "边界框"),
    ("ZoomIn", "zoom_in_16_regular.svg", "放大"),
    ("Download", "arrow_download_20_filled.svg", "保存到目录"),
    ("Clock", "history_16_regular.svg", "时间"),
    ("Tag", "tag_16_regular.svg", "标签"),
    ("Translate", "translate_16_regular.svg", "识别/翻译"),
    ("GripDots", "re_order_dots_vertical_16_regular.svg", "拖动"),
    ("Rect", "square_16_regular.svg", "矩形工具"),
    ("Ellipse", "circle_16_regular.svg", "椭圆工具"),
    ("Arrow", "arrow_up_right_16_regular.svg", "箭头工具"),
    ("Eraser", "eraser_20_filled.svg", "橡皮擦工具"),
    ("Spotlight", "lightbulb_16_regular.svg", "聚光灯工具"),
    ("Blur", "blur_16_regular.svg", "平滑模糊工具"),
]


def fnv1a64(data: bytes) -> int:
    h = 0xCBF29CE484222325
    for b in data:
        h ^= b
        h = (h * 0x00000100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


def _svg_grid_size(svg_path: pathlib.Path) -> float:
    tree = ET.parse(svg_path)
    root = tree.getroot()
    vb = root.attrib.get("viewBox")
    if vb:
        parts = vb.replace(",", " ").split()
        if len(parts) == 4:
            return float(parts[2])
    w = root.attrib.get("width", "16").rstrip("px")
    return float(w)


def _contour_signed_area(pts: list[tuple[float, float]]) -> float:
    area = 0.0
    n = len(pts)
    for i in range(n):
        x0, y0 = pts[i]
        x1, y1 = pts[(i + 1) % n]
        area += x0 * y1 - x1 * y0
    return area * 0.5


def _point_in_poly(pt: tuple[float, float], poly: list[tuple[float, float]]) -> bool:
    px, py = pt
    inside = False
    n = len(poly)
    for i in range(n):
        x0, y0 = poly[i]
        x1, y1 = poly[(i + 1) % n]
        if (y0 > py) != (y1 > py):
            x_int = (x1 - x0) * (py - y0) / (y1 - y0) + x0
            if px < x_int:
                inside = not inside
    return inside


def _sample_contour_points(cmds: list[tuple[str, tuple]]) -> list[tuple[float, float]]:
    pts: list[tuple[float, float]] = []
    for op, args in cmds:
        if op in ("moveTo", "lineTo"):
            pts.append(args[0])
        elif op in ("qCurveTo", "curveTo"):
            pts.extend(args)
    return pts


def svg_to_ttglyph(svg_path: pathlib.Path):
    """Parse a 16x16 or 20x20 Fluent SVG and convert all paths into a TrueType glyph
    with normalized TrueType contour winding (outer=CW, hole=CCW)."""
    from fontTools.pens.reverseContourPen import ReverseContourPen

    grid = _svg_grid_size(svg_path)
    scale = UPM / grid

    svg = SVGPath(str(svg_path))
    rec = RecordingPen()
    svg.draw(rec)

    qrec = RecordingPen()
    cu2qu = Cu2QuPen(qrec, max_err=1.0, reverse_direction=False)
    xform = TransformPen(cu2qu, (scale, 0, 0, -scale, 0, ASCENT))
    rec.replay(xform)

    contours: list[list[tuple[str, tuple]]] = []
    cur: list[tuple[str, tuple]] = []
    for op, args in qrec.value:
        cur.append((op, args))
        if op in ("closePath", "endPath"):
            if len(cur) > 1:
                contours.append(cur)
            cur = []
    if cur:
        contours.append(cur)

    polys = [_sample_contour_points(c) for c in contours]
    areas = [_contour_signed_area(p) for p in polys]

    tt_pen = TTGlyphPen(None)
    for idx, cmds in enumerate(contours):
        if not polys[idx]:
            continue
        probe = polys[idx][0]
        depth = 0
        for other_idx, other_poly in enumerate(polys):
            if other_idx == idx or not other_poly:
                continue
            if abs(areas[other_idx]) > abs(areas[idx]) and _point_in_poly(probe, other_poly):
                depth += 1
        want_cw = (depth % 2) == 0
        is_cw = areas[idx] < 0
        target_pen = tt_pen if (want_cw == is_cw) else ReverseContourPen(tt_pen)
        sub = RecordingPen()
        sub.value = cmds
        sub.replay(target_pen)

    glyph = tt_pen.glyph()
    if glyph.numberOfContours == 0:
        raise ValueError(f"Empty glyph generated from {svg_path}")
    return glyph


def build_mosaic_checker_glyph():
    """Build a crisp PixPin-style 3x3 checkerboard mosaic inside a 1px frame (CW outer, CCW hole)."""
    tt_pen = TTGlyphPen(None)

    def add_cw_rect(x0: int, y0: int, x1: int, y1: int):
        tt_pen.moveTo((x0, y0))
        tt_pen.lineTo((x0, y1))
        tt_pen.lineTo((x1, y1))
        tt_pen.lineTo((x1, y0))
        tt_pen.closePath()

    def add_ccw_rect(x0: int, y0: int, x1: int, y1: int):
        tt_pen.moveTo((x0, y0))
        tt_pen.lineTo((x1, y0))
        tt_pen.lineTo((x1, y1))
        tt_pen.lineTo((x0, y1))
        tt_pen.closePath()

    # Outer square frame: [110..890] x [10..790] with 72-unit stroke
    add_cw_rect(110, 10, 890, 790)
    add_ccw_rect(182, 82, 818, 718)
    # 3x3 alternating checkerboard cells inside [182..818] x [82..718]
    step = 212  # 3 * 212 = 636
    ox, oy = 182, 82
    for row in range(3):
        for col in range(3):
            if (row + col) % 2 == 0:
                x0 = ox + col * step
                y0 = oy + row * step
                add_cw_rect(x0, y0, x0 + step, y0 + step)
    return tt_pen.glyph()


def build_font(svg_dir: pathlib.Path) -> None:
    glyph_order = [".notdef"]
    glyf: dict[str, object] = {}
    metrics: dict[str, tuple[int, int]] = {}
    cmap: dict[int, str] = {}
    manifest_icons: list[dict[str, object]] = []

    notdef_pen = TTGlyphPen(None)
    notdef_pen.moveTo((100, 0))
    notdef_pen.lineTo((100, 800))
    notdef_pen.lineTo((700, 800))
    notdef_pen.lineTo((700, 0))
    notdef_pen.closePath()
    glyf[".notdef"] = notdef_pen.glyph()
    metrics[".notdef"] = (UPM, 100)

    for idx, (variant, svg_name, desc) in enumerate(ICON_SPECS):
        code = BASE_CODE + idx
        gname = f"icon_{variant}"
        if svg_name == "__MOSAIC_CHECKER__":
            glyph = build_mosaic_checker_glyph()
        else:
            svg_file = svg_dir / svg_name
            if not svg_file.exists():
                raise FileNotFoundError(f"Missing Fluent SVG: {svg_file}")
            glyph = svg_to_ttglyph(svg_file)
        glyph_order.append(gname)
        glyf[gname] = glyph
        glyph.recalcBounds(glyf)
        lsb = int(getattr(glyph, "xMin", 0))
        metrics[gname] = (UPM, lsb)
        cmap[code] = gname
        manifest_icons.append(
            {
                "variant": variant,
                "codepoint": f"U+{code:05X}",
                "svg": svg_name,
                "description": desc,
                "contours": int(glyph.numberOfContours),
            }
        )

    fb = FontBuilder(UPM, isTTF=True)
    fb.setupGlyphOrder(glyph_order)
    fb.setupCharacterMap(cmap)
    fb.setupGlyf(glyf)
    fb.setupHorizontalMetrics(metrics)
    fb.setupHorizontalHeader(ascent=ASCENT, descent=DESCENT)
    fb.setupNameTable(
        {
            "familyName": FAMILY,
            "styleName": STYLE,
            "uniqueFontIdentifier": f"{FAMILY}-{UPSTREAM_VERSION}",
            "fullName": f"{FAMILY} {STYLE}",
            "version": VERSION,
            "psName": "ClipPinIcons-Regular",
            "copyright": "Microsoft Fluent System Icons (MIT) subset for ClipPin",
        }
    )
    fb.setupOS2(
        sTypoAscender=ASCENT,
        sTypoDescender=DESCENT,
        usWinAscent=ASCENT,
        usWinDescent=-DESCENT,
    )
    fb.setupPost()

    fb.font["head"].created = 0
    fb.font["head"].modified = 0

    FONT_PATH.parent.mkdir(parents=True, exist_ok=True)
    fb.save(str(FONT_PATH))

    font_bytes = FONT_PATH.read_bytes()
    sha256 = hashlib.sha256(font_bytes).hexdigest()
    fnv = fnv1a64(font_bytes)

    lines = [
        "// Generated by tools/icons/build_font.py. Do not edit by hand.",
        "",
        f'pub const ICON_FAMILY: &str = "{FAMILY}";',
        f'pub const ICON_FONT_SHA256: &str = "{sha256}";',
        f"pub const ICON_FONT_BYTES_LEN: usize = {len(font_bytes)};",
        f"pub const ICON_FONT_FNV1A64: u64 = 0x{fnv:016x};",
        f'pub const ICON_SET_VERSION: &str = "clippin-icon-set 0.4.0-fluent-{UPSTREAM_VERSION}";',
        f"pub const ICON_GLYPH_COUNT: usize = {len(ICON_SPECS)};",
        "",
        "/// (enum variant name, codepoint, description, non-empty glyph flag)",
        "pub const GLYPHS: &[(&str, char, &str, bool)] = &[",
    ]
    codes_rs = []
    for idx, (variant, _svg_name, desc) in enumerate(ICON_SPECS):
        code = BASE_CODE + idx
        lines.append(f'    ("{variant}", \'\\u{{{code:05X}}}\', "{desc}", true),')
        codes_rs.append(f"'\\u{{{code:05X}}}'")
    lines.append("];")
    lines.append("")
    lines.append(
        f"pub const ICON_CODES: [char; ICON_GLYPH_COUNT] = [{', '.join(codes_rs)}];"
    )
    lines.append("")
    RUST_PATH.write_text("\n".join(lines), encoding="utf-8")

    lock = {
        "upstream": "@fluentui/svg-icons",
        "version": UPSTREAM_VERSION,
        "license": "MIT",
        "family": FAMILY,
        "fontBytes": len(font_bytes),
        "fontSha256": sha256,
        "fontFnv1a64": f"0x{fnv:016x}",
        "glyphCount": len(ICON_SPECS),
        "icons": manifest_icons,
    }
    MANIFEST_PATH.write_text(
        json.dumps(lock, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    print(
        f"Built {FONT_PATH} ({len(font_bytes)} bytes, {len(ICON_SPECS)} bolder Fluent glyphs, sha256={sha256[:12]})"
    )


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--svg-dir",
        type=pathlib.Path,
        default=pathlib.Path(os.environ.get("TEMP", "."))
        / "pickboard-fluent-icons"
        / "package"
        / "icons",
    )
    args = parser.parse_args()
    build_font(args.svg_dir)
    return 0


if __name__ == "__main__":
    sys.exit(main())
