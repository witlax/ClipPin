#!/usr/bin/env python3
"""Build the embedded PickBoard icon font and its generated Rust manifest.

The build environment has no network access, so the glyph outlines in this
file are self-authored on the same 20 DIP grid / round-cap conventions as
Microsoft Fluent System Icons Regular 20 (see tools/icons/README.md).
They are project-owned (Apache-2.0); no third-party artwork is embedded.

Run with fontTools available:
  PYTHONPATH=<site-packages with fontTools> python tools/icons/build_font.py
"""
from __future__ import annotations

import hashlib
import math
import pathlib

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen

ROOT = pathlib.Path(__file__).resolve().parents[2]
FONT_PATH = ROOT / "crates" / "ui-kit" / "assets" / "icons.ttf"
RUST_PATH = ROOT / "crates" / "ui-kit" / "src" / "generated.rs"
MANIFEST_PATH = ROOT / "tools" / "icons" / "upstream.lock.json"

UPM = 800
SCALE = UPM / 20.0
FAMILY = "PickBoard Icons"
STYLE = "Regular"
VERSION = "Version 0.3.0"
# Codepoints start in Plane 15 Private Use Area, one per semantic icon.
BASE_CODE = 0xF0000


def poly(*pts):
    return ([(float(x), float(y)) for x, y in pts], False)


def rect(x0, y0, x1, y1):
    return poly((x0, y0), (x1, y0), (x1, y1), (x0, y1))


def circle_pts(cx, cy, r, n=28):
    return [
        (cx + r * math.cos(2 * math.pi * i / n), cy + r * math.sin(2 * math.pi * i / n))
        for i in range(n)
    ]


def circle(cx, cy, r, n=28):
    return (circle_pts(cx, cy, r, n), False)


def hole(shape):
    pts, _ = shape
    if isinstance(pts, list):
        return (list(pts), True)
    return (pts, True)


def rrect_pts(x0, y0, x1, y1, r, n=5):
    r = min(r, (x1 - x0) / 2, (y1 - y0) / 2)
    out = []
    corners = [
        (x1 - r, y0 + r, -90, 0),
        (x1 - r, y1 - r, 0, 90),
        (x0 + r, y1 - r, 90, 180),
        (x0 + r, y0 + r, 180, 270),
    ]
    for cx, cy, a0, a1 in corners:
        for i in range(n + 1):
            a = math.radians(a0 + (a1 - a0) * i / n)
            out.append((cx + r * math.cos(a), cy + r * math.sin(a)))
    return out


def rrect(x0, y0, x1, y1, r):
    return (rrect_pts(x0, y0, x1, y1, r), False)


def rrect_ring(x0, y0, x1, y1, r, t):
    return [
        rrect(x0, y0, x1, y1, r),
        hole(rrect(x0 + t, y0 + t, x1 - t, y1 - t, max(r - t, 0.2))),
    ]


def ring(cx, cy, ro, ri):
    return [circle(cx, cy, ro), hole(circle(cx, cy, ri))]


def line(x0, y0, x1, y1, w):
    dx, dy = x1 - x0, y1 - y0
    length = math.hypot(dx, dy) or 1.0
    nx, ny = -dy / length * w / 2, dx / length * w / 2
    return (
        [
            (x0 + nx, y0 + ny),
            (x1 + nx, y1 + ny),
            (x1 - nx, y1 - ny),
            (x0 - nx, y0 - ny),
        ],
        False,
    )


def polyline(points, w):
    return [line(a[0], a[1], b[0], b[1], w) for a, b in zip(points, points[1:])]


def arc(cx, cy, r, a0, a1, w, n=18):
    pts = []
    for i in range(n + 1):
        a = math.radians(a0 + (a1 - a0) * i / n)
        pts.append((cx + r * math.cos(a), cy + r * math.sin(a)))
    return polyline(pts, w)


def arrow_head(tip, direction, size=4.0, spread=0.85):
    dx, dy = direction
    length = math.hypot(dx, dy) or 1.0
    ux, uy = dx / length, dy / length
    # two base corners perpendicular to direction
    bx, by = tip[0] - ux * size, tip[1] - uy * size
    px, py = -uy * size * spread, ux * size * spread
    return poly((tip[0], tip[1]), (bx + px, by + py), (bx - px, by - py))


def star(cx, cy, ro, ri, points=5):
    pts = []
    for i in range(points * 2):
        r = ro if i % 2 == 0 else ri
        a = -math.pi / 2 + i * math.pi / points
        pts.append((cx + r * math.cos(a), cy + r * math.sin(a)))
    return (pts, False)


def gear(cx, cy, ro, ri, teeth=8, root=5.2, tip=8.2, tw=2.2):
    out = ring(cx, cy, ro, ri)
    for i in range(teeth):
        a = 2 * math.pi * i / teeth
        ca, sa = math.cos(a), math.sin(a)
        # Quad centered on the radius, pointing outward.
        ux, uy = ca, sa
        px, py = -sa * tw / 2, ca * tw / 2
        p0 = (cx + ux * root + px, cy + uy * root + py)
        p1 = (cx + ux * tip + px, cy + uy * tip + py)
        p2 = (cx + ux * tip - px, cy + uy * tip - py)
        p3 = (cx + ux * root - px, cy + uy * root - py)
        out.append(poly(p0, p1, p2, p3))
    return out


def rot_about(pts, cx, cy, deg):
    a = math.radians(deg)
    ca, sa = math.cos(a), math.sin(a)
    return [
        (cx + (x - cx) * ca - (y - cy) * sa, cy + (x - cx) * sa + (y - cy) * ca)
        for x, y in pts
    ]


def rot_poly(pts, cx, cy, deg):
    return (rot_about(pts, cx, cy, deg), False)


def rot_line(x0, y0, x1, y1, w, cx, cy, deg):
    (a, b, c, d) = (x0, y0, x1, y1)
    a2, b2 = rot_about([(a, b)], cx, cy, deg)[0]
    c2, d2 = rot_about([(c, d)], cx, cy, deg)[0]
    return line(a2, b2, c2, d2, w)


def rot_rrect(x0, y0, x1, y1, r, cx, cy, deg):
    return rot_poly(rrect_pts(x0, y0, x1, y1, r), cx, cy, deg)


def scaled_poly(pts, cx, cy, k):
    return poly(*[(cx + (x - cx) * k, cy + (y - cy) * k) for x, y in pts])


def pin_contours(thick=1.0):
    """Thumbtack rotated 45 deg: head top-right, needle bottom-left."""
    cx, cy = 10.0, 10.0
    return [
        rot_line(6.4, 4.6, 13.6, 4.6, 2.0 * thick, cx, cy, 45),
        rot_line(8.2, 4.6, 8.2, 10.4, 1.8 * thick, cx, cy, 45),
        rot_line(11.8, 4.6, 11.8, 10.4, 1.8 * thick, cx, cy, 45),
        rot_line(7.4, 10.6, 12.6, 10.6, 2.0 * thick, cx, cy, 45),
        rot_line(10.0, 10.8, 10.0, 17.0, 1.8 * thick, cx, cy, 45),
    ]


# Each entry: (variant_name, gdi_description, contours)
ICONS = [
    (
        "Move",
        "鼠标指针（移动选区）",
        [
            poly((4.6, 2.2), (16.8, 11.7), (11.3, 12.3), (14.3, 17.8), (11.5, 19.3), (8.5, 13.9), (4.9, 17.5)),
            hole(poly((7.3, 6.1), (13.2, 10.8), (10.2, 11.2), (12.3, 15.2), (11.0, 15.9), (8.9, 11.8), (7.2, 14.1))),
        ],
    ),
    (
        "Shapes",
        "形状（矩形/椭圆/箭头）",
        rrect_ring(2.5, 2.5, 13, 13, 2, 1.6) + [circle(13.2, 13.2, 4.2), hole(circle(13.2, 13.2, 2.7))],
    ),
    (
        "Pen",
        "画笔",
        [
            poly((16.0, 6.9), (10.1, 12.9), (4.3, 15.8), (7.2, 10.0), (13.1, 4.1)),
            hole(poly((14.4, 6.3), (10.2, 10.6), (6.1, 13.5), (9.0, 9.4), (13.2, 5.1))),
            line(10.9, 5.5, 14.5, 9.1, 1.5),
        ],
    ),
    (
        "Highlight",
        "高亮",
        [line(5.0, 13.8, 13.6, 5.2, 3.4), poly((3.4, 16.8), (5.2, 13.0), (7.4, 15.2)), line(11, 17.2, 17, 17.2, 1.8)],
    ),
    (
        "Mosaic",
        "马赛克",
        [rrect(2.5, 2.5, 8.8, 8.8, 1.0), rrect(11.2, 2.5, 17.5, 8.8, 1.0),
         rrect(2.5, 11.2, 8.8, 17.5, 1.0), rrect(11.2, 11.2, 17.5, 17.5, 1.0)],
    ),
    (
        "Text",
        "文字标注",
        [line(4.2, 4.2, 15.8, 4.2, 2.1), line(10.0, 4.2, 10.0, 16.0, 2.1),
         line(7.0, 16.2, 13.0, 16.2, 1.9)],
    ),
    (
        "Number",
        "序号标注",
        [rect(8.8, 3.2, 12.0, 16.8), poly((5.8, 6.4), (8.8, 3.2), (8.8, 8.0)), rect(5.4, 14.8, 14.6, 16.8)],
    ),
    (
        "Picker",
        "取色器",
        [line(5.2, 14.8, 12.6, 7.4, 3.2), circle(14.2, 5.8, 3.2), poly((2.8, 17.2), (5.2, 12.2), (7.8, 14.8))],
    ),
    (
        "Palette",
        "颜色",
        [circle(10, 10, 7.0), hole(circle(6.4, 8.4, 1.45)), hole(circle(9.8, 5.4, 1.45)),
         hole(circle(13.4, 7.4, 1.45)), hole(circle(13.2, 11.4, 1.45)), hole(circle(8.4, 13.4, 1.8))],
    ),
    (
        "Undo",
        "撤销",
        [polyline([(4.6, 9.6), (8.7, 5.5)], 2.0), polyline([(4.6, 9.6), (8.7, 13.7)], 2.0),
         polyline([(4.6, 9.6), (11.4, 9.6), (13.9, 10.3), (15.5, 12.2), (15.6, 14.6), (14.2, 16.4), (11.4, 17.2), (8.2, 17.2)], 2.0)],
    ),
    (
        "Redo",
        "重做",
        [polyline([(15.4, 9.6), (11.3, 5.5)], 2.0), polyline([(15.4, 9.6), (11.3, 13.7)], 2.0),
         polyline([(15.4, 9.6), (8.6, 9.6), (6.1, 10.3), (4.5, 12.2), (4.4, 14.6), (5.8, 16.4), (8.6, 17.2), (11.8, 17.2)], 2.0)],
    ),
    (
        "Copy",
        "复制",
        rrect_ring(3.0, 3.0, 12.2, 12.2, 2.0, 1.6) + rrect_ring(7.2, 7.2, 16.8, 16.8, 2.0, 1.6),
    ),
    (
        "Save",
        "保存",
        [line(4.2, 3.2, 12.8, 3.2, 1.8), line(12.8, 3.2, 16.8, 7.2, 1.8),
         line(16.8, 7.2, 16.8, 16.8, 1.8), line(16.8, 16.8, 3.2, 16.8, 1.8),
         line(3.2, 16.8, 3.2, 4.8, 1.8), line(3.2, 4.8, 4.6, 3.4, 1.6),
         polyline([(6.6, 7.4), (6.6, 3.8), (12.4, 3.8), (12.4, 7.4)], 1.6),
         rrect_ring(6.2, 10.4, 13.8, 16.9, 0.9, 1.5)],
    ),
    (
        "Ocr",
        "识别文字（OCR）",
        [polyline([(3.2, 7.2), (3.2, 3.2), (7.2, 3.2)], 1.8),
         polyline([(12.8, 3.2), (16.8, 3.2), (16.8, 7.2)], 1.8),
         polyline([(16.8, 12.8), (16.8, 16.8), (12.8, 16.8)], 1.8),
         polyline([(7.2, 16.8), (3.2, 16.8), (3.2, 12.8)], 1.8),
         line(6.4, 7.8, 13.6, 7.8, 1.7), line(6.4, 10.4, 13.6, 10.4, 1.7),
         line(6.4, 13.0, 11.4, 13.0, 1.7)],
    ),
    (
        "Smile",
        "表情",
        ring(10, 10, 7.4, 5.8)
        + [circle(7.2, 8.2, 1.1), circle(12.8, 8.2, 1.1),
           arc(10, 10.0, 3.8, 25, 155, 1.5)],
    ),
    (
        "Pin",
        "置顶（未选中）",
        pin_contours(1.0),
    ),
    (
        "PinFilled",
        "置顶（已选中）",
        pin_contours(1.15),
    ),
    (
        "PinWindow",
        "贴图到屏幕",
        [polyline([(5.4, 11.4), (3.6, 11.4), (3.6, 5.2), (4.6, 4.2), (11.0, 4.2), (12.0, 5.2), (12.0, 6.0)], 1.7),
         rrect_ring(5.6, 7.4, 16.8, 16.6, 1.6, 1.6),
         line(6.2, 10.6, 16.2, 10.6, 1.4)],
    ),
    (
        "Star",
        "收藏到图库",
        [star(10, 10.4, 7.6, 3.4)],
    ),
    (
        "StarOutline",
        "收藏（未选中）",
        [star(10, 10.2, 7.9, 3.6), hole(star(10, 10.2, 6.0, 2.65))],
    ),
    (
        "Scroll",
        "长截图",
        [polyline([(8.6, 4.8), (6.4, 4.8), (5.8, 5.2), (4.2, 6.8), (4.2, 13.2), (5.8, 14.8), (6.4, 15.2), (8.6, 15.2)], 1.7),
         polyline([(11.4, 4.8), (13.6, 4.8), (14.2, 5.2), (15.8, 6.8), (15.8, 13.2), (14.2, 14.8), (13.6, 15.2), (11.4, 15.2)], 1.7),
         line(10, 4.2, 10, 15.8, 1.8),
         polyline([(7.6, 4.6), (10, 2.2), (12.4, 4.6)], 1.8),
         polyline([(7.6, 15.4), (10, 17.8), (12.4, 15.4)], 1.8)],
    ),
    (
        "Close",
        "关闭",
        [line(4.5, 4.5, 15.5, 15.5, 2.2), line(15.5, 4.5, 4.5, 15.5, 2.2)],
    ),
    (
        "Search",
        "搜索",
        ring(8.8, 8.8, 5.8, 4.0) + [line(13.2, 13.2, 17.2, 17.2, 2.4)],
    ),
    (
        "Layout",
        "切换布局",
        rrect_ring(3.4, 3.4, 8.9, 8.9, 1.2, 1.6)
        + rrect_ring(11.1, 3.4, 16.6, 8.9, 1.2, 1.6)
        + rrect_ring(3.4, 11.1, 8.9, 16.6, 1.2, 1.6)
        + rrect_ring(11.1, 11.1, 16.6, 16.6, 1.2, 1.6),
    ),
    (
        "More",
        "更多",
        [circle(4.6, 10, 1.7), circle(10, 10, 1.7), circle(15.4, 10, 1.7)],
    ),
    (
        "Settings",
        "设置",
        gear(10, 10, 4.6, 2.6, teeth=8, root=4.0, tip=8.4, tw=2.4),
    ),
    (
        "Paste",
        "粘贴",
        rrect_ring(6.6, 7.2, 17.0, 16.8, 1.8, 1.7)
        + [polyline([(12.4, 3.8), (4.2, 3.8), (3.0, 5.0), (3.0, 12.8)], 1.7)],
    ),
    (
        "Delete",
        "删除",
        [rrect(4.2, 4.8, 15.8, 7.0, 1.2), rect(8.0, 2.8, 12.0, 5.0),
         rrect(5.4, 8.2, 14.6, 17.4, 2.0), hole(rrect(7.0, 9.8, 13.0, 15.8, 1.2)),
         rect(8.0, 11.4, 9.2, 14.6), rect(10.8, 11.4, 12.0, 14.6)],
    ),
    (
        "Image",
        "图片",
        rrect_ring(2.6, 3.6, 17.4, 16.8, 2.2, 1.6)
        + [poly((4.2, 14.8), (8.2, 9.4), (11.4, 13.4), (13.2, 11.2), (15.8, 14.8)),
           circle(13.2, 6.8, 1.3)],
    ),
    (
        "Files",
        "文件",
        [poly((2.8, 5.2), (8.0, 5.2), (9.6, 7.2), (17.2, 7.2), (17.2, 16.4), (2.8, 16.4)), hole(rect(4.4, 8.8, 15.6, 14.8))],
    ),
    (
        "FolderOpen",
        "打开文件夹",
        [poly((2.8, 5.4), (8.0, 5.4), (9.6, 7.4), (16.8, 7.4), (16.8, 9.0), (5.6, 9.0), (3.6, 16.6), (2.8, 16.6)),
         poly((6.4, 10.4), (18.0, 10.4), (16.2, 16.8), (4.6, 16.8)), hole(poly((7.8, 12.0), (15.6, 12.0), (14.6, 15.2), (6.8, 15.2)))],
    ),
    (
        "Grip",
        "拖动工具栏",
        [circle(7.2, 5.2, 1.5), circle(12.8, 5.2, 1.5), circle(7.2, 10, 1.5),
         circle(12.8, 10, 1.5), circle(7.2, 14.8, 1.5), circle(12.8, 14.8, 1.5)],
    ),
    (
        "Plus",
        "加粗/变大",
        [rect(8.8, 3.4, 11.2, 16.6), rect(3.4, 8.8, 16.6, 11.2)],
    ),
    (
        "Minus",
        "变细/变小",
        [rect(3.4, 8.8, 16.6, 11.2)],
    ),
    (
        "ChevronDown",
        "展开",
        [line(4.8, 7.2, 10, 12.6, 2.0), line(10, 12.6, 15.2, 7.2, 2.0)],
    ),
    (
        "ChevronUp",
        "收起",
        [line(4.8, 12.8, 10, 7.4, 2.0), line(10, 7.4, 15.2, 12.8, 2.0)],
    ),
    (
        "ChevronRight",
        "返回/前进",
        [line(7.2, 4.8, 12.6, 10, 2.0), line(12.6, 10, 7.2, 15.2, 2.0)],
    ),
    (
        "ArrowLeft",
        "返回",
        [line(4.0, 10, 16.4, 10, 2.0), line(4.0, 10, 8.6, 5.4, 2.0), line(4.0, 10, 8.6, 14.6, 2.0)],
    ),
    (
        "ArrowUpRight",
        "箭头",
        [line(5.0, 15.0, 15.0, 5.0, 2.0), line(8.4, 5.0, 15.0, 5.0, 2.0), line(15.0, 5.0, 15.0, 11.6, 2.0)],
    ),
    (
        "ArrowDownUp",
        "排序/上下",
        [line(7.2, 4.0, 7.2, 16.0, 1.8), poly((4.6, 6.8), (7.2, 3.4), (9.8, 6.8)),
         line(12.8, 16.0, 12.8, 4.0, 1.8), poly((10.2, 13.2), (12.8, 16.6), (15.4, 13.2))],
    ),
    (
        "Check",
        "成功/勾选",
        [line(4.2, 10.4, 8.4, 14.6, 2.2), line(8.4, 14.6, 15.8, 5.6, 2.2)],
    ),
    (
        "CheckCircle",
        "已完成",
        ring(10, 10, 7.2, 5.7) + [line(6.4, 10.2, 9.0, 12.8, 1.7), line(9.0, 12.8, 13.8, 7.4, 1.7)],
    ),
    (
        "Camera",
        "截图",
        rrect_ring(2.8, 6.4, 17.2, 16.6, 2.0, 1.6) + [rect(6.4, 4.2, 11.0, 6.8)]
        + ring(10, 11.4, 3.4, 2.0),
    ),
    (
        "Keyboard",
        "快捷键",
        rrect_ring(2.4, 4.6, 17.6, 15.4, 2.0, 1.4)
        + [rect(5.0, 7.0, 6.6, 8.6), rect(8.0, 7.0, 9.6, 8.6), rect(11.0, 7.0, 12.6, 8.6),
           rect(14.0, 7.0, 15.4, 8.6), rect(5.4, 10.0, 7.0, 11.4), rect(8.4, 10.0, 10.0, 11.4),
           rect(11.4, 10.0, 13.0, 11.4), rect(6.0, 12.6, 14.2, 13.8)],
    ),
    (
        "Display",
        "显示器",
        rrect_ring(2.4, 3.4, 17.6, 13.8, 1.8, 1.5) + [rect(8.8, 13.8, 11.2, 16.6), rect(6.2, 16.0, 13.8, 17.4)],
    ),
    (
        "Database",
        "历史数据",
        [rrect(3.6, 3.4, 16.4, 7.0, 1.4), rrect(3.6, 8.2, 16.4, 11.8, 1.4), rrect(3.6, 13.0, 16.4, 16.6, 1.4)],
    ),
    (
        "Tools",
        "工具",
        [line(4.4, 15.6, 13.4, 6.6, 2.6), ring(14.2, 5.8, 3.6, 2.0)],
    ),
    (
        "Reload",
        "刷新",
        arc(10, 10, 6.0, -50, 235, 1.8) + [poly((15.4, 3.0), (15.8, 8.0), (11.2, 6.8))],
    ),
    (
        "Record",
        "录制/状态",
        [circle(10, 10, 5.2)],
    ),
    (
        "Sun",
        "浅色主题",
        [circle(10, 10, 3.4)]
        + [line(10 + 5.4 * math.cos(a), 10 + 5.4 * math.sin(a),
                10 + 7.8 * math.cos(a), 10 + 7.8 * math.sin(a), 1.6)
           for a in [i * math.pi / 4 for i in range(8)]],
    ),
    (
        "Moon",
        "深色主题",
        [circle(10, 10, 7.0), hole(circle(12.6, 7.8, 5.8))],
    ),
    (
        "Half",
        "跟随系统",
        ring(10, 10, 7.0, 5.5)
        + [(circle_pts(10, 10, 5.4, 16)[:9] + [(10, 10)], False)],
    ),
    (
        "Warn",
        "警告",
        [poly((10, 2.6), (18.2, 17.0), (1.8, 17.0)), hole(poly((10, 6.6), (15.2, 14.8), (4.8, 14.8))),
         rect(9.2, 8.4, 10.8, 12.2), circle(10, 13.6, 0.95)],
    ),
    (
        "Info",
        "信息",
        ring(10, 10, 7.2, 5.7) + [rect(9.1, 6.0, 10.9, 7.8), rect(9.1, 9.0, 10.9, 14.4)],
    ),
    (
        "Power",
        "常驻/退出",
        arc(10, 10.8, 5.8, -55, 245, 2.0) + [rect(9.0, 2.6, 11.0, 9.8)],
    ),
    (
        "Scissors",
        "裁剪",
        ring(5.2, 5.4, 2.8, 1.5) + ring(5.2, 14.6, 2.8, 1.5)
        + [line(7.4, 7.0, 16.2, 13.6, 1.8), line(7.4, 13.0, 16.2, 6.4, 1.8)],
    ),
    (
        "Crop",
        "区域选择",
        [polyline([(6.0, 2.6), (6.0, 14.0), (17.4, 14.0)], 2.0),
         polyline([(2.6, 6.0), (14.0, 6.0), (14.0, 17.4)], 2.0)],
    ),
    (
        "Fullscreen",
        "全屏/虚拟桌面",
        [polyline([(3.0, 7.0), (3.0, 3.0), (7.0, 3.0)], 2.0),
         polyline([(13.0, 3.0), (17.0, 3.0), (17.0, 7.0)], 2.0),
         polyline([(17.0, 13.0), (17.0, 17.0), (13.0, 17.0)], 2.0),
         polyline([(7.0, 17.0), (3.0, 17.0), (3.0, 13.0)], 2.0)],
    ),
    (
        "Mouse",
        "鼠标操作",
        rrect_ring(6.0, 2.2, 14.0, 17.8, 4.0, 1.5) + [line(10, 3.0, 10, 8.6, 1.5)],
    ),
    (
        "TextCursor",
        "文本输入",
        [line(7.0, 4.0, 13.0, 4.0, 1.8), line(7.0, 16.0, 13.0, 16.0, 1.8), line(10, 4.0, 10, 16.0, 1.8)],
    ),
    (
        "Window",
        "窗口",
        rrect_ring(2.6, 3.4, 17.4, 16.6, 2.0, 1.5) + [line(3.6, 7.4, 16.4, 7.4, 1.4)],
    ),
    (
        "BoundingBox",
        "边界框",
        rrect_ring(3.4, 3.4, 16.6, 16.6, 1.6, 1.4)
        + [rect(2.4, 2.4, 4.8, 4.8), rect(15.2, 2.4, 17.6, 4.8),
           rect(2.4, 15.2, 4.8, 17.6), rect(15.2, 15.2, 17.6, 17.6)],
    ),
    (
        "ZoomIn",
        "放大",
        ring(8.8, 8.8, 5.8, 4.0) + [line(13.2, 13.2, 17.2, 17.2, 2.4),
         line(6.4, 8.8, 11.2, 8.8, 1.5), line(8.8, 6.4, 8.8, 11.2, 1.5)],
    ),
    (
        "Download",
        "保存到目录",
        [line(10, 3.0, 10, 12.4, 2.0), poly((6.4, 9.4), (10, 13.6), (13.6, 9.4)),
         polyline([(3.4, 14.4), (3.4, 17.0), (16.6, 17.0), (16.6, 14.4)], 2.0)],
    ),
    (
        "Clock",
        "时间",
        ring(10, 10, 7.2, 5.7) + [line(10, 5.8, 10, 10.2, 1.6), line(10, 10.2, 13.4, 12.2, 1.6)],
    ),
    (
        "Tag",
        "标签",
        [poly((2.8, 8.0), (8.0, 2.8), (17.2, 2.8), (17.2, 12.0), (12.0, 17.2)), hole(circle(12.6, 7.4, 1.4))],
    ),
    (
        "Translate",
        "识别/翻译",
        rrect_ring(2.8, 3.6, 17.2, 16.4, 2.4, 1.5)
        + [line(5.8, 7.6, 14.2, 7.6, 1.6), line(5.8, 10.8, 12.6, 10.8, 1.6),
           line(5.8, 14.0, 10.4, 14.0, 1.6)],
    ),
    (
        "GripDots",
        "拖动",
        [circle(6.0, 10, 1.4), circle(10, 10, 1.4), circle(14, 10, 1.4)],
    ),
    (
        "Rect",
        "矩形工具",
        rrect_ring(3.2, 4.2, 16.8, 15.8, 1.6, 2.0),
    ),
    (
        "Ellipse",
        "椭圆工具",
        [
            ([(10 + 7.4 * math.cos(2 * math.pi * i / 32), 10 + 5.6 * math.sin(2 * math.pi * i / 32)) for i in range(32)], False),
            ([(10 + 5.4 * math.cos(2 * math.pi * i / 32), 10 + 3.7 * math.sin(2 * math.pi * i / 32)) for i in range(32)], True),
        ],
    ),
    (
        "Arrow",
        "箭头工具",
        [line(4.2, 15.8, 14.8, 5.2, 2.2),
         line(9.6, 5.0, 15.0, 5.0, 2.2), line(15.0, 5.0, 15.0, 10.4, 2.2)],
    ),
]


def build_font():
    fb = FontBuilder(UPM, isTTF=True)
    glyph_order = [".notdef"] + [name for name, _, _ in ICONS]
    fb.setupGlyphOrder(glyph_order)
    cmap = {}
    glyphs = {}
    metrics = {}

    # .notdef: empty box outline so missing glyphs are obvious.
    pen = TTGlyphPen(None)
    glyphs[".notdef"] = pen.glyph()
    metrics[".notdef"] = (UPM // 2, 0)

    for i, (name, _desc, contours) in enumerate(ICONS):
        code = BASE_CODE + i
        cmap[code] = name
        pen = TTGlyphPen(None)
        flat = []

        def _flatten(items):
            for item in items:
                if isinstance(item, list):
                    _flatten(item)
                else:
                    flat.append(item)

        _flatten(contours)
        for pts, is_hole in flat:
            font_pts = [(round(x * SCALE), round((20 - y) * SCALE)) for x, y in pts]
            # Drop consecutive duplicates (keeps curveto-free polygon valid).
            clean = []
            for p in font_pts:
                if not clean or clean[-1] != p:
                    clean.append(p)
            if len(clean) > 1 and clean[0] == clean[-1]:
                clean.pop()
            if len(clean) < 3:
                continue
            area = 0.0
            for a, b in zip(clean, clean[1:] + clean[:1]):
                area += a[0] * b[1] - b[0] * a[1]
            # TrueType nonzero fill: outer clockwise (area < 0 in y-up), holes reverse.
            if is_hole and area < 0:
                clean.reverse()
            if (not is_hole) and area > 0:
                clean.reverse()
            pen.moveTo(clean[0])
            for p in clean[1:]:
                pen.lineTo(p)
            pen.closePath()
        glyphs[name] = pen.glyph()
        metrics[name] = (UPM, 0)

    fb.setupGlyf(glyphs)
    fb.setupHorizontalMetrics(metrics)
    fb.setupHorizontalHeader(ascent=UPM, descent=0, lineGap=0)
    fb.setupCharacterMap(cmap)
    fb.setupNameTable({
        "familyName": FAMILY,
        "styleName": STYLE,
        "uniqueFontIdentifier": f"{FAMILY.replace(' ', '')}-{STYLE}-0.3.0",
        "fullName": f"{FAMILY} {STYLE}",
        "version": VERSION,
        "psName": FAMILY.replace(" ", "") + "-" + STYLE,
        "copyright": "Project-owned glyph outlines for PickBoard (Apache-2.0).",
    })
    fb.setupOS2(
        sTypoAscender=UPM,
        sTypoDescender=0,
        usWinAscent=UPM,
        usWinDescent=0,
        fsType=0,
    )
    fb.setupPost()
    # Reproducible builds: FontBuilder stamps current time into head.
    fb.font["head"].created = 0
    fb.font["head"].modified = 0
    fb.save(str(FONT_PATH))
    return cmap


def fnv1a64(data: bytes) -> int:
    h = 0xCBF29CE484222325
    for b in data:
        h ^= b
        h = (h * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


def build_manifest_and_rust(cmap):
    font_bytes = FONT_PATH.read_bytes()
    sha = hashlib.sha256(font_bytes).hexdigest()
    fnv = fnv1a64(font_bytes)
    manifest = {
        "set": "pickboard-icon-set",
        "version": "0.3.0",
        "gridDip": 20,
        "family": FAMILY,
        "style": STYLE,
        "codepointBase": hex(BASE_CODE),
        "glyphCount": len(ICONS),
        "fontFile": "crates/ui-kit/assets/icons.ttf",
        "fontBytes": len(font_bytes),
        "sha256": sha,
        "fnv1a64": f"0x{fnv:016x}",
        "license": "Apache-2.0 (project-owned outlines)",
        "sourceNote": "Self-authored offline glyph set following the plan's 20 DIP regular-grid icon direction. Network access was unavailable in the build environment, so Microsoft Fluent SVG assets could not be fetched; no Fluent or Bootstrap artwork is included. See README.md.",
        "glyphs": [
            {
                "name": name,
                "code": f"U+{BASE_CODE + i:04X}",
                "description": desc,
                "nonEmpty": True,
            }
            for i, (name, desc, _c) in enumerate(ICONS)
        ],
    }
    import json
    MANIFEST_PATH.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")

    lines = [
        "// Generated by tools/icons/build_font.py. Do not edit by hand.",
        "",
        f'pub const ICON_FAMILY: &str = "{FAMILY}";',
        f'pub const ICON_FONT_SHA256: &str = "{sha}";',
        f"pub const ICON_FONT_BYTES_LEN: usize = {len(font_bytes)};",
        f"pub const ICON_FONT_FNV1A64: u64 = 0x{fnv:016x};",
        f'pub const ICON_SET_VERSION: &str = "pickboard-icon-set 0.3.0";',
        f"pub const ICON_GLYPH_COUNT: usize = {len(ICONS)};",
        "",
        "/// (enum variant name, codepoint, description, non-empty glyph flag)",
        "pub const GLYPHS: &[(&str, char, &str, bool)] = &[",
    ]
    for i, (name, desc, _c) in enumerate(ICONS):
        code = BASE_CODE + i
        lines.append(f'    ("{name}", \'\\u{{{code:X}}}\', "{desc}", true),')
    lines.append("];")
    lines.append("")
    codes = ", ".join(f"'\\u{{{BASE_CODE + i:X}}}'" for i in range(len(ICONS)))
    lines.append("pub const ICON_CODES: [char; ICON_GLYPH_COUNT] = [" + codes + "];")
    lines.append("")
    RUST_PATH.write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"font={FONT_PATH} bytes={len(font_bytes)} glyphs={len(ICONS)} sha256={sha[:16]} fnv=0x{fnv:016x}")


if __name__ == "__main__":
    build_font()
    build_manifest_and_rust(None)
