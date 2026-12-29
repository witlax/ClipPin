//! 覆盖层标注：矩形、椭圆、箭头、画笔、高亮、马赛克、文字、序号。
//!
//! 只存「屏幕坐标」的图元列表，画的时候减掉窗口原点。
//! 马赛克要从画布取像素，所以 draw 收一个采样闭包。

use clippin_capture::dib::Dib;
use windows_sys::Win32::Foundation::{COLORREF, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    AlphaBlend, BitBlt, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, Ellipse,
    GetStockObject, LineTo, MoveToEx, Polygon, Polyline, Rectangle, RoundRect, SelectObject,
    SetBkMode, SetTextColor, TextOutW, AC_SRC_ALPHA, BLENDFUNCTION, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DT_CENTER, DT_LEFT, DT_TOP, DT_WORDBREAK,
    FW_BOLD, FW_NORMAL, HDC, HOLLOW_BRUSH, OUT_DEFAULT_PRECIS, PS_DASH, PS_DOT, PS_SOLID, SRCCOPY,
    TRANSPARENT,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    /// 移动/调整选区：不落图形，按住选区拖动即可整体挪位置。
    Move,
    Rect,
    Ellipse,
    Arrow,
    Pen,
    Highlight,
    Mosaic,
    Text,
    Number,
    /// 取色器：不落图形，只把光标处的颜色设成当前颜色。
    Picker,
    /// 表情贴纸：把表情包里的 PNG 贴到截图上。
    Sticker,
    /// 聚光灯（PixPin 特色）：高亮框选区域，压暗选区内其余部分。
    Spotlight,
    /// 橡皮擦：点击或划过已有标注直接擦除。
    Eraser,
}

impl Tool {
    pub const ALL: [Tool; 13] = [
        Tool::Move,
        Tool::Rect,
        Tool::Ellipse,
        Tool::Arrow,
        Tool::Pen,
        Tool::Highlight,
        Tool::Mosaic,
        Tool::Text,
        Tool::Number,
        Tool::Picker,
        Tool::Sticker,
        Tool::Spotlight,
        Tool::Eraser,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tool::Move => "移动选区",
            Tool::Rect => "矩形",
            Tool::Ellipse => "椭圆",
            Tool::Arrow => "箭头",
            Tool::Pen => "画笔",
            Tool::Highlight => "高亮",
            Tool::Mosaic => "马赛克 / 模糊",
            Tool::Text => "文字",
            Tool::Number => "序号",
            Tool::Picker => "取色",
            Tool::Sticker => "表情贴纸",
            Tool::Spotlight => "聚光灯",
            Tool::Eraser => "橡皮擦",
        }
    }
}

/// 表情贴纸的像素数据（RGBA，按 BGRA 顺序存好，方便 GDI AlphaBlend）。
/// 放一份 Arc 让 Shape 的 clone 很便宜（撤销/拖动会频繁 clone）。
#[derive(Debug, Clone)]
pub struct Sticker {
    pub bgra: std::sync::Arc<Vec<u8>>,
    pub w: u32,
    pub h: u32,
}

/// 调色板（默认 5 枚常驻快捷色）：红、橙、绿、蓝、灰；实际优先读 config.shot_palette()。
pub const PALETTE: [[u8; 3]; 5] = [
    [0xD6, 0x47, 0x50],
    [0xEF, 0xA9, 0x3F],
    [0x27, 0x96, 0x6B],
    [0x15, 0x5B, 0xD7],
    [0x62, 0x6B, 0x7C],
];

/// 扩展 18 色调色板（3 行 × 6 列，点击次级栏调色板图标弹出）。
pub const EXTENDED_PALETTE: [[u8; 3]; 18] = [
    [0xDC, 0x26, 0x26],
    [0xEA, 0x58, 0x0C],
    [0xCA, 0x8A, 0x04],
    [0x16, 0xA3, 0x4A],
    [0x02, 0x84, 0xC7],
    [0x15, 0x5B, 0xD7],
    [0x7C, 0x3A, 0xED],
    [0xDB, 0x27, 0x77],
    [0xF4, 0x3F, 0x5E],
    [0xFB, 0x92, 0x3C],
    [0x22, 0xC5, 0x5E],
    [0x38, 0xBD, 0xF8],
    [0x11, 0x18, 0x27],
    [0x4B, 0x55, 0x63],
    [0x9C, 0xA3, 0xAF],
    [0xE5, 0xE7, 0xEB],
    [0xFF, 0xFF, 0xFF],
    [0xFA, 0xCC, 0x15],
];

/// 文字标注可选字体列表：(短显示名, Windows 字体族名)。
pub const TEXT_FONTS: &[(&str, &str)] = &[
    ("雅黑", "Microsoft YaHei UI"),
    ("黑体", "SimHei"),
    ("宋体", "SimSun"),
    ("楷体", "KaiTi"),
    ("等宽", "Consolas"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineStyle {
    #[default]
    Solid,
    Dashed,
    Dotted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ArrowStyle {
    #[default]
    Solid,
    Open,
    Double,
}

/// 选中已有标注后的可拖拽控制点。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShapeHandle {
    None,
    Body,
    Start,
    End,
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
}

pub fn colorref(rgb: [u8; 3]) -> COLORREF {
    (rgb[0] as u32) | ((rgb[1] as u32) << 8) | ((rgb[2] as u32) << 16)
}

#[derive(Debug, Clone)]
pub struct Shape {
    pub tool: Tool,
    /// 起点（矩形/椭圆/文字是左上，箭头/画笔是落笔点）。
    pub a: (i32, i32),
    pub b: (i32, i32),
    /// 画笔轨迹。
    pub points: Vec<(i32, i32)>,
    pub color: [u8; 3],
    pub width: i32,
    /// 文字内容；序号工具里存的是序号本身。
    pub text: String,
    /// 贴纸像素（仅 `Tool::Sticker` 有值）。
    pub sticker: Option<Sticker>,
    /// 矩形/椭圆是否实心填充。
    pub filled: bool,
    /// 矩形是否启用圆角。
    pub rounded: bool,
    /// 线条样式（画笔/矩形/椭圆/箭头）。
    pub line_style: LineStyle,
    /// 箭头样式（实心/空心折线/双向）。
    pub arrow_style: ArrowStyle,
    /// 马赛克工具：false = 像素马赛克，true = 平滑高斯模糊。
    pub blur: bool,
    /// 聚光灯工具：false = 矩形，true = 椭圆。
    pub round_spotlight: bool,
    /// 文字加粗。
    pub bold: bool,
    /// 文字斜体。
    pub italic: bool,
    /// 文字字体下标（索引 `TEXT_FONTS`）。
    pub font_idx: usize,
    /// 序号是否为空心圈样式。
    pub hollow_number: bool,
}

impl Shape {
    pub fn new(tool: Tool, a: (i32, i32), color: [u8; 3], width: i32) -> Self {
        Self {
            tool,
            a,
            b: a,
            points: vec![a],
            color,
            width,
            text: String::new(),
            sticker: None,
            filled: false,
            rounded: false,
            line_style: LineStyle::Solid,
            arrow_style: ArrowStyle::Solid,
            blur: false,
            round_spotlight: false,
            bold: true,
            italic: false,
            font_idx: 0,
            hollow_number: false,
        }
    }

    /// 命中检测：优先端点/角点/边中点，其次本体，用于拖拽移动/缩放/调箭头方向。
    pub fn hit_handle(&self, pt: (i32, i32), tol: i32) -> ShapeHandle {
        let near = |p: (i32, i32)| (pt.0 - p.0).abs() <= tol && (pt.1 - p.1).abs() <= tol;
        match self.tool {
            Tool::Arrow => {
                if near(self.a) {
                    return ShapeHandle::Start;
                }
                if near(self.b) {
                    return ShapeHandle::End;
                }
                if dist_to_segment(pt, self.a, self.b) <= (tol + self.width).max(8) as f32 {
                    return ShapeHandle::Body;
                }
                ShapeHandle::None
            }
            Tool::Rect | Tool::Ellipse | Tool::Mosaic | Tool::Spotlight => {
                let (x0, y0, x1, y1) = (
                    self.a.0.min(self.b.0),
                    self.a.1.min(self.b.1),
                    self.a.0.max(self.b.0),
                    self.a.1.max(self.b.1),
                );
                let mx = (x0 + x1) / 2;
                let my = (y0 + y1) / 2;
                if near((x0, y0)) {
                    return ShapeHandle::TopLeft;
                }
                if near((x1, y0)) {
                    return ShapeHandle::TopRight;
                }
                if near((x0, y1)) {
                    return ShapeHandle::BottomLeft;
                }
                if near((x1, y1)) {
                    return ShapeHandle::BottomRight;
                }
                if near((mx, y0)) {
                    return ShapeHandle::Top;
                }
                if near((mx, y1)) {
                    return ShapeHandle::Bottom;
                }
                if near((x0, my)) {
                    return ShapeHandle::Left;
                }
                if near((x1, my)) {
                    return ShapeHandle::Right;
                }
                if pt.0 >= x0 - tol && pt.0 <= x1 + tol && pt.1 >= y0 - tol && pt.1 <= y1 + tol {
                    return ShapeHandle::Body;
                }
                ShapeHandle::None
            }
            _ => {
                let (x0, y0, x1, y1) = self.bounds();
                if pt.0 >= x0 - tol && pt.0 <= x1 + tol && pt.1 >= y0 - tol && pt.1 <= y1 + tol {
                    ShapeHandle::Body
                } else {
                    ShapeHandle::None
                }
            }
        }
    }

    /// 拖拽控制点更新图形位置 / 尺寸 / 方向。
    pub fn apply_drag(&mut self, handle: ShapeHandle, dx: i32, dy: i32, pt: (i32, i32)) {
        match handle {
            ShapeHandle::None => {}
            ShapeHandle::Body => {
                self.a = (self.a.0 + dx, self.a.1 + dy);
                self.b = (self.b.0 + dx, self.b.1 + dy);
                for p in &mut self.points {
                    p.0 += dx;
                    p.1 += dy;
                }
            }
            ShapeHandle::Start => {
                self.a = pt;
            }
            ShapeHandle::End => {
                self.b = pt;
            }
            h => {
                let mut x0 = self.a.0.min(self.b.0);
                let mut y0 = self.a.1.min(self.b.1);
                let mut x1 = self.a.0.max(self.b.0);
                let mut y1 = self.a.1.max(self.b.1);
                match h {
                    ShapeHandle::TopLeft => {
                        x0 = pt.0.min(x1 - 6);
                        y0 = pt.1.min(y1 - 6);
                    }
                    ShapeHandle::TopRight => {
                        x1 = pt.0.max(x0 + 6);
                        y0 = pt.1.min(y1 - 6);
                    }
                    ShapeHandle::BottomLeft => {
                        x0 = pt.0.min(x1 - 6);
                        y1 = pt.1.max(y0 + 6);
                    }
                    ShapeHandle::BottomRight => {
                        x1 = pt.0.max(x0 + 6);
                        y1 = pt.1.max(y0 + 6);
                    }
                    ShapeHandle::Top => {
                        y0 = pt.1.min(y1 - 6);
                    }
                    ShapeHandle::Bottom => {
                        y1 = pt.1.max(y0 + 6);
                    }
                    ShapeHandle::Left => {
                        x0 = pt.0.min(x1 - 6);
                    }
                    ShapeHandle::Right => {
                        x1 = pt.0.max(x0 + 6);
                    }
                    _ => {}
                }
                self.a = (x0, y0);
                self.b = (x1, y1);
            }
        }
    }

    /// 绘制选中图形的交互编辑手柄（矩形/椭圆/马赛克/聚光灯画 8 点，箭头画首尾 2 点）。
    pub unsafe fn draw_edit_handles(&self, hdc: HDC, offset: (i32, i32)) {
        let accent = colorref([0x15, 0x5B, 0xD7]);
        let white = colorref([255, 255, 255]);
        let draw_dot = |cx: i32, cy: i32| {
            let r = 5;
            let pen = CreatePen(PS_SOLID, 2, accent);
            let brush = CreateSolidBrush(white);
            let op = SelectObject(hdc, pen);
            let ob = SelectObject(hdc, brush);
            Ellipse(hdc, cx - r, cy - r, cx + r, cy + r);
            SelectObject(hdc, ob);
            SelectObject(hdc, op);
            DeleteObject(brush);
            DeleteObject(pen);
        };

        if self.tool == Tool::Arrow {
            draw_dot(self.a.0 - offset.0, self.a.1 - offset.1);
            draw_dot(self.b.0 - offset.0, self.b.1 - offset.1);
            return;
        }

        let (x0, y0, x1, y1) = match self.tool {
            Tool::Rect | Tool::Ellipse | Tool::Mosaic | Tool::Spotlight => (
                self.a.0.min(self.b.0) - offset.0,
                self.a.1.min(self.b.1) - offset.1,
                self.a.0.max(self.b.0) - offset.0,
                self.a.1.max(self.b.1) - offset.1,
            ),
            _ => {
                let (bx0, by0, bx1, by1) = self.bounds();
                (
                    bx0 - 3 - offset.0,
                    by0 - 3 - offset.1,
                    bx1 + 3 - offset.0,
                    by1 + 3 - offset.1,
                )
            }
        };
        let pen = CreatePen(PS_DASH, 1, accent);
        let op = SelectObject(hdc, pen);
        let ob = SelectObject(hdc, GetStockObject(HOLLOW_BRUSH));
        Rectangle(hdc, x0, y0, x1, y1);
        SelectObject(hdc, ob);
        SelectObject(hdc, op);
        DeleteObject(pen);

        if matches!(
            self.tool,
            Tool::Rect | Tool::Ellipse | Tool::Mosaic | Tool::Spotlight
        ) {
            let mx = (x0 + x1) / 2;
            let my = (y0 + y1) / 2;
            for (hx, hy) in [
                (x0, y0),
                (mx, y0),
                (x1, y0),
                (x1, my),
                (x1, y1),
                (mx, y1),
                (x0, y1),
                (x0, my),
            ] {
                draw_dot(hx, hy);
            }
        }
    }

    /// 贴纸的显示边长（DIP 概念里按物理像素，最长边 120px，等比缩放）。
    pub fn sticker_side(&self) -> (i32, i32) {
        if let Some(s) = &self.sticker {
            let max = 120i32;
            let w = s.w.max(1) as i32;
            let h = s.h.max(1) as i32;
            let k = (max as f32 / w.max(h) as f32).min(1.0);
            (
                (w as f32 * k).round().max(16.0) as i32,
                (h as f32 * k).round().max(16.0) as i32,
            )
        } else {
            (self.width.max(1), self.width.max(1))
        }
    }

    pub fn bounds(&self) -> (i32, i32, i32, i32) {
        if self.tool == Tool::Sticker {
            let (sw, sh) = self.sticker_side();
            let (cx, cy) = self.a;
            return (cx - sw / 2 - 4, cy - sh / 2 - 4, cx + sw / 2 + 4, cy + sh / 2 + 4);
        }
        let mut x0 = self.a.0.min(self.b.0);
        let mut y0 = self.a.1.min(self.b.1);
        let mut x1 = self.a.0.max(self.b.0);
        let mut y1 = self.a.1.max(self.b.1);
        for (x, y) in &self.points {
            x0 = x0.min(*x);
            y0 = y0.min(*y);
            x1 = x1.max(*x);
            y1 = y1.max(*y);
        }
        let pad = match self.tool {
            Tool::Highlight => self.width * 4,
            Tool::Number => self.width + 12,
            _ => self.width,
        };
        (x0 - pad, y0 - pad, x1 + pad, y1 + pad)
    }

    /// `offset` 是「屏幕坐标 → 目标 DC 坐标」要减掉的原点。
    /// `sample` 按屏幕坐标取 BGR，马赛克用。
    pub unsafe fn draw(&self, hdc: HDC, offset: (i32, i32), sample: &dyn Fn(i32, i32) -> [u8; 3]) {
        match self.tool {
            Tool::Rect | Tool::Ellipse => self.draw_box(hdc, offset),
            Tool::Arrow => self.draw_arrow(hdc, offset),
            Tool::Pen => self.draw_pen(hdc, offset),
            Tool::Highlight => self.draw_highlight(hdc, offset),
            Tool::Mosaic => self.draw_mosaic(hdc, offset, sample),
            Tool::Text => self.draw_text(hdc, offset),
            Tool::Number => self.draw_number(hdc, offset),
            Tool::Sticker => self.draw_sticker(hdc, offset),
            // 聚光灯统一在 draw_spotlights 层渲染；取色器/移动/橡皮擦不直接落图形
            Tool::Picker | Tool::Move | Tool::Spotlight | Tool::Eraser => {}
        }
    }

    /// 贴纸：把 RGBA 按目标尺寸缩放后 AlphaBlend 到画布（centers on `a`）。
    /// 透明 PNG 必须预乘 alpha 并使用 `AC_SRC_ALPHA`，否则透明区域会变黑块。
    unsafe fn draw_sticker(&self, hdc: HDC, offset: (i32, i32)) {
        let Some(s) = &self.sticker else { return };
        let (sw, sh) = self.sticker_side();
        let (cx, cy) = (self.a.0 - offset.0, self.a.1 - offset.1);
        let x = cx - sw / 2;
        let y = cy - sh / 2;
        if let Ok(src) = clippin_capture::dib::Dib::new(s.w.max(1), s.h.max(1)) {
            let mut premul = (*s.bgra).clone();
            clippin_capture::dib::premultiply(&mut premul);
            src.copy_from(&premul);
            let blend = BLENDFUNCTION {
                BlendOp: 0,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            AlphaBlend(hdc, x, y, sw, sh, src.dc, 0, 0, s.w as i32, s.h as i32, blend);
        }
    }

    unsafe fn draw_box(&self, hdc: HDC, offset: (i32, i32)) {
        let gdi_style = match self.line_style {
            LineStyle::Solid => PS_SOLID,
            LineStyle::Dashed => PS_DASH,
            LineStyle::Dotted => PS_DOT,
        };
        let pen_w = if self.line_style == LineStyle::Solid {
            self.width
        } else {
            1
        };
        let pen = CreatePen(gdi_style, pen_w, colorref(self.color));
        let old_pen = SelectObject(hdc, pen);
        let fill_brush = if self.filled {
            CreateSolidBrush(colorref(self.color))
        } else {
            std::ptr::null_mut()
        };
        let old_brush = if self.filled {
            SelectObject(hdc, fill_brush)
        } else {
            SelectObject(hdc, GetStockObject(HOLLOW_BRUSH))
        };
        let (x0, y0, x1, y1) = (
            self.a.0.min(self.b.0),
            self.a.1.min(self.b.1),
            self.a.0.max(self.b.0),
            self.a.1.max(self.b.1),
        );
        let (lx0, ly0, lx1, ly1) = (
            x0 - offset.0,
            y0 - offset.1,
            x1 - offset.0,
            y1 - offset.1,
        );
        if self.tool == Tool::Rect {
            if self.rounded {
                let rad = ((lx1 - lx0).min(ly1 - ly0) / 4).clamp(6, 28);
                RoundRect(hdc, lx0, ly0, lx1, ly1, rad, rad);
            } else {
                Rectangle(hdc, lx0, ly0, lx1, ly1);
            }
        } else {
            Ellipse(hdc, lx0, ly0, lx1, ly1);
        }
        SelectObject(hdc, old_brush);
        if !fill_brush.is_null() {
            DeleteObject(fill_brush);
        }
        SelectObject(hdc, old_pen);
        DeleteObject(pen);

        // 当用户选了虚线/点线且线宽 > 1 时，为矩形叠加清晰的粗虚线分段
        if !self.filled && self.line_style != LineStyle::Solid && self.width > 1 && self.tool == Tool::Rect {
            let corners = [(lx0, ly0), (lx1, ly0), (lx1, ly1), (lx0, ly1), (lx0, ly0)];
            draw_styled_polyline(hdc, &corners, self.width, self.color, self.line_style);
        }
    }

    unsafe fn draw_pen(&self, hdc: HDC, offset: (i32, i32)) {
        let pts: Vec<(i32, i32)> = self
            .points
            .iter()
            .map(|&(x, y)| (x - offset.0, y - offset.1))
            .collect();
        if pts.len() < 2 {
            return;
        }
        if self.line_style == LineStyle::Solid {
            let pen = CreatePen(PS_SOLID, self.width, colorref(self.color));
            let old_pen = SelectObject(hdc, pen);
            let gpts: Vec<POINT> = pts.iter().map(|&(x, y)| POINT { x, y }).collect();
            Polyline(hdc, gpts.as_ptr(), gpts.len() as i32);
            SelectObject(hdc, old_pen);
            DeleteObject(pen);
        } else {
            draw_styled_polyline(hdc, &pts, self.width, self.color, self.line_style);
        }
    }

    /// 高亮笔：沿轨迹叠半透明色块。
    ///
    /// 段之间按 `band/2` 步进插值补点，否则快速拖动时会出现一个个断开的方块。
    unsafe fn draw_highlight(&self, hdc: HDC, offset: (i32, i32)) {
        let band = (self.width * 4).clamp(8, 36);
        if self.points.len() < 2 {
            // 只点了一下：画一个方块
            if let Some(&(x, y)) = self.points.first() {
                blend_square(hdc, offset, (x, y), band, self.color);
            }
            return;
        }
        let step = (band / 2).max(2);
        let mut prev = self.points[0];
        for &next in self.points.iter().skip(1) {
            let (dx, dy) = (next.0 - prev.0, next.1 - prev.1);
            let dist = ((dx * dx + dy * dy) as f32).sqrt();
            let steps = (dist / step as f32).ceil() as i32;
            for i in 0..=steps {
                let t = if steps == 0 { 0.0 } else { i as f32 / steps as f32 };
                let x = prev.0 + (dx as f32 * t) as i32;
                let y = prev.1 + (dy as f32 * t) as i32;
                blend_square(hdc, offset, (x, y), band, self.color);
            }
            prev = next;
        }
    }

    unsafe fn draw_mosaic(&self, hdc: HDC, offset: (i32, i32), sample: &dyn Fn(i32, i32) -> [u8; 3]) {
        if self.blur {
            self.draw_blur(hdc, offset, sample);
            return;
        }
        let (x0, y0, x1, y1) = (
            self.a.0.min(self.b.0),
            self.a.1.min(self.b.1),
            self.a.0.max(self.b.0),
            self.a.1.max(self.b.1),
        );
        let block = (self.width * 3 + 4).clamp(6, 36);
        let mut y = y0;
        while y < y1 {
            let mut x = x0;
            while x < x1 {
                let rgb = sample(x + block / 2, y + block / 2);
                let w = block.min(x1 - x);
                let h = block.min(y1 - y);
                let brush = CreateSolidBrush(colorref(rgb));
                let old = SelectObject(hdc, brush);
                // 画笔同色，避免块之间有 1px 缝
                let pen = CreatePen(PS_SOLID, 1, colorref(rgb));
                let old_pen = SelectObject(hdc, pen);
                Rectangle(
                    hdc,
                    x - offset.0,
                    y - offset.1,
                    x - offset.0 + w,
                    y - offset.1 + h,
                );
                SelectObject(hdc, old_pen);
                DeleteObject(pen);
                SelectObject(hdc, old);
                DeleteObject(brush);
                x += block;
            }
            y += block;
        }
    }

    /// 平滑模糊（两遍可分离盒式滤波，近似高斯模糊）。
    unsafe fn draw_blur(&self, hdc: HDC, offset: (i32, i32), sample: &dyn Fn(i32, i32) -> [u8; 3]) {
        let (x0, y0, x1, y1) = (
            self.a.0.min(self.b.0),
            self.a.1.min(self.b.1),
            self.a.0.max(self.b.0),
            self.a.1.max(self.b.1),
        );
        let w = (x1 - x0) as usize;
        let h = (y1 - y0) as usize;
        if w < 2 || h < 2 {
            return;
        }
        // 大区域降采样后再模糊，拖框时保持流畅
        let step = ((w.max(h) / 480) + 1).min(4);
        let sw = w.div_ceil(step);
        let sh = h.div_ceil(step);
        let mut rgb = vec![0u8; sw * sh * 3];
        for sy in 0..sh {
            let py = y0 + (sy * step).min(h - 1) as i32;
            for sx in 0..sw {
                let px = x0 + (sx * step).min(w - 1) as i32;
                let c = sample(px, py);
                let o = (sy * sw + sx) * 3;
                rgb[o] = c[0];
                rgb[o + 1] = c[1];
                rgb[o + 2] = c[2];
            }
        }
        let radius = ((self.width * 2) as usize / step).clamp(2, 22);
        box_blur_rgb(&mut rgb, sw, sh, radius);
        box_blur_rgb(&mut rgb, sw, sh, radius);

        let Ok(mut dib) = Dib::new(w as u32, h as u32) else {
            return;
        };
        let stride = dib.stride;
        let bits = dib.bits_mut();
        for y in 0..h {
            let sy = (y / step).min(sh - 1);
            for x in 0..w {
                let sx = (x / step).min(sw - 1);
                let so = (sy * sw + sx) * 3;
                let doff = y * stride + x * 4;
                bits[doff] = rgb[so + 2];
                bits[doff + 1] = rgb[so + 1];
                bits[doff + 2] = rgb[so];
                bits[doff + 3] = 255;
            }
        }
        BitBlt(
            hdc,
            x0 - offset.0,
            y0 - offset.1,
            w as i32,
            h as i32,
            dib.dc,
            0,
            0,
            SRCCOPY,
        );
    }

    unsafe fn draw_text(&self, hdc: HDC, offset: (i32, i32)) {
        if self.text.is_empty() {
            return;
        }
        let (x0, y0, x1, y1) = self.bounds();
        let mut rect = RECT {
            left: x0 - offset.0,
            top: y0 - offset.1,
            right: (x1 - offset.0).max(x0 - offset.0 + 40),
            bottom: (y1 - offset.1).max(y0 - offset.1 + 28),
        };
        let font = make_styled_font(self.width + 12, self.bold, self.italic, self.font_idx);
        let old_font = SelectObject(hdc, font);
        let wide: Vec<u16> = self.text.encode_utf16().collect();
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, colorref(self.color));
        DrawTextW(
            hdc,
            wide.as_ptr(),
            wide.len() as i32,
            &mut rect,
            DT_LEFT | DT_TOP | DT_WORDBREAK,
        );
        SelectObject(hdc, old_font);
        DeleteObject(font);
    }

    /// 序号：支持实心圆 + 白字 或 空心彩框 + 彩字，方便讲步骤。
    unsafe fn draw_number(&self, hdc: HDC, offset: (i32, i32)) {
        let r = (self.width + 10).clamp(12, 26);
        let (cx, cy) = (self.a.0 - offset.0, self.a.1 - offset.1);
        let (fill_col, border_col, border_w, text_col) = if self.hollow_number {
            ([255, 255, 255], self.color, 2, colorref(self.color))
        } else {
            (self.color, [255, 255, 255], 1, 0x00FF_FFFF)
        };
        let brush = CreateSolidBrush(colorref(fill_col));
        let old_brush = SelectObject(hdc, brush);
        let pen = CreatePen(PS_SOLID, border_w, colorref(border_col));
        let old_pen = SelectObject(hdc, pen);
        Ellipse(hdc, cx - r, cy - r, cx + r, cy + r);
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
        DeleteObject(pen);
        DeleteObject(brush);

        let font = make_font((r as f32 * 1.15) as i32);
        let old_font = SelectObject(hdc, font);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, text_col);
        let mut rect = RECT {
            left: cx - r,
            top: cy - r,
            right: cx + r,
            bottom: cy + r,
        };
        let wide: Vec<u16> = self.text.encode_utf16().collect();
        DrawTextW(
            hdc,
            wide.as_ptr(),
            wide.len() as i32,
            &mut rect,
            DT_CENTER | dt_vcenter_single(),
        );
        SelectObject(hdc, old_font);
        DeleteObject(font);
    }

    unsafe fn draw_arrow(&self, hdc: HDC, offset: (i32, i32)) {
        let (ax, ay) = (self.a.0 - offset.0, self.a.1 - offset.1);
        let (bx, by) = (self.b.0 - offset.0, self.b.1 - offset.1);
        if self.line_style == LineStyle::Solid {
            let pen = CreatePen(PS_SOLID, self.width, colorref(self.color));
            let old_pen = SelectObject(hdc, pen);
            MoveToEx(hdc, ax, ay, std::ptr::null_mut());
            LineTo(hdc, bx, by);
            SelectObject(hdc, old_pen);
            DeleteObject(pen);
        } else {
            draw_styled_polyline(hdc, &[(ax, ay), (bx, by)], self.width, self.color, self.line_style);
        }

        let dx = (bx - ax) as f32;
        let dy = (by - ay) as f32;
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1.0 {
            return;
        }
        let (ux, uy) = (dx / len, dy / len);
        let head = (self.width as f32 * 4.0).clamp(10.0, 28.0);
        let wing = head * 0.45;
        let draw_tip = |tip: (f32, f32), dir: (f32, f32)| {
            let base = (tip.0 - dir.0 * head, tip.1 - dir.1 * head);
            let left = (base.0 - dir.1 * wing, base.1 + dir.0 * wing);
            let right = (base.0 + dir.1 * wing, base.1 - dir.0 * wing);
            if self.arrow_style == ArrowStyle::Open {
                let pen = CreatePen(PS_SOLID, self.width.max(2), colorref(self.color));
                let old_pen = SelectObject(hdc, pen);
                MoveToEx(hdc, left.0 as i32, left.1 as i32, std::ptr::null_mut());
                LineTo(hdc, tip.0 as i32, tip.1 as i32);
                LineTo(hdc, right.0 as i32, right.1 as i32);
                SelectObject(hdc, old_pen);
                DeleteObject(pen);
            } else {
                let pts = [
                    POINT { x: tip.0 as i32, y: tip.1 as i32 },
                    POINT { x: left.0 as i32, y: left.1 as i32 },
                    POINT { x: right.0 as i32, y: right.1 as i32 },
                ];
                let brush = CreateSolidBrush(colorref(self.color));
                let old_brush = SelectObject(hdc, brush);
                let pen = CreatePen(PS_SOLID, 1, colorref(self.color));
                let old_pen = SelectObject(hdc, pen);
                Polygon(hdc, pts.as_ptr(), 3);
                SelectObject(hdc, old_pen);
                SelectObject(hdc, old_brush);
                DeleteObject(pen);
                DeleteObject(brush);
            }
        };
        draw_tip((bx as f32, by as f32), (ux, uy));
        if self.arrow_style == ArrowStyle::Double {
            draw_tip((ax as f32, ay as f32), (-ux, -uy));
        }
    }
}

fn dist_to_segment(p: (i32, i32), a: (i32, i32), b: (i32, i32)) -> f32 {
    let (px, py) = (p.0 as f32, p.1 as f32);
    let (ax, ay) = (a.0 as f32, a.1 as f32);
    let (bx, by) = (b.0 as f32, b.1 as f32);
    let dx = bx - ax;
    let dy = by - ay;
    let len2 = dx * dx + dy * dy;
    if len2 < 1.0 {
        return ((px - ax).powi(2) + (py - ay).powi(2)).sqrt();
    }
    let t = (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0);
    let cx = ax + t * dx;
    let cy = ay + t * dy;
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}

/// 支持任意粗细的清晰虚线 / 点线折线绘制（绕开 GDI CreatePen 宽虚线退化成实线的限制）。
unsafe fn draw_styled_polyline(
    hdc: HDC,
    pts: &[(i32, i32)],
    width: i32,
    color: [u8; 3],
    style: LineStyle,
) {
    if pts.len() < 2 {
        return;
    }
    let (on_len, off_len) = match style {
        LineStyle::Solid => (1000.0_f32, 0.0_f32),
        LineStyle::Dashed => ((width as f32 * 3.5).max(8.0), (width as f32 * 2.5).max(6.0)),
        LineStyle::Dotted => ((width as f32 * 1.1).max(2.0), (width as f32 * 2.4).max(5.0)),
    };
    let period = on_len + off_len;
    let pen = CreatePen(PS_SOLID, width.max(1), colorref(color));
    let old_pen = SelectObject(hdc, pen);
    let mut acc = 0.0_f32;
    for seg in pts.windows(2) {
        let (x0, y0) = (seg[0].0 as f32, seg[0].1 as f32);
        let (x1, y1) = (seg[1].0 as f32, seg[1].1 as f32);
        let dx = x1 - x0;
        let dy = y1 - y0;
        let len = (dx * dx + dy * dy).sqrt();
        if len < 0.5 {
            continue;
        }
        let (ux, uy) = (dx / len, dy / len);
        let mut pos = 0.0_f32;
        while pos < len {
            let phase = (acc + pos) % period;
            if phase < on_len {
                let run = (on_len - phase).min(len - pos);
                let sx = (x0 + ux * pos).round() as i32;
                let sy = (y0 + uy * pos).round() as i32;
                let ex = (x0 + ux * (pos + run)).round() as i32;
                let ey = (y0 + uy * (pos + run)).round() as i32;
                MoveToEx(hdc, sx, sy, std::ptr::null_mut());
                LineTo(hdc, ex, ey);
                pos += run;
            } else {
                let skip = (period - phase).min(len - pos);
                pos += skip;
            }
        }
        acc += len;
    }
    SelectObject(hdc, old_pen);
    DeleteObject(pen);
}

/// DT_VCENTER | DT_SINGLELINE（windows-sys 里没有单独导出这两个组合名）。
fn dt_vcenter_single() -> u32 {
    0x4 | 0x20
}

unsafe fn blend_square(hdc: HDC, offset: (i32, i32), at: (i32, i32), band: i32, color: [u8; 3]) {
    let Ok(src) = Dib::new(1, 1) else { return };
    // DIB 是 B,G,R,A 顺序，传 RGB 进去要倒过来，否则红蓝互换
    src.copy_from(&[color[2], color[1], color[0], 255]);
    let blend = BLENDFUNCTION {
        BlendOp: 0,
        BlendFlags: 0,
        SourceConstantAlpha: 96,
        AlphaFormat: 0,
    };
    let x = at.0 - offset.0 - band / 2;
    let y = at.1 - offset.1 - band / 2;
    AlphaBlend(hdc, x, y, band, band, src.dc, 0, 0, 1, 1, blend);
}

fn make_font(height: i32) -> windows_sys::Win32::Graphics::Gdi::HFONT {
    make_styled_font(height, true, false, 0)
}

fn make_styled_font(
    height: i32,
    bold: bool,
    italic: bool,
    font_idx: usize,
) -> windows_sys::Win32::Graphics::Gdi::HFONT {
    let face_name = TEXT_FONTS
        .get(font_idx % TEXT_FONTS.len())
        .map(|(_, f)| *f)
        .unwrap_or("Microsoft YaHei UI");
    let face: Vec<u16> = face_name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        CreateFontW(
            -height.max(8),
            0,
            0,
            0,
            if bold { FW_BOLD as i32 } else { FW_NORMAL as i32 },
            u32::from(italic),
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            DEFAULT_PITCH as u32,
            face.as_ptr(),
        )
    }
}

/// 实时文字输入预览（跟随当前字体、加粗、斜体与颜色）。
#[allow(clippy::too_many_arguments)]
pub fn label_styled(
    hdc: HDC,
    x: i32,
    y: i32,
    text: &str,
    size: i32,
    color: [u8; 3],
    bold: bool,
    italic: bool,
    font_idx: usize,
) {
    unsafe {
        let font = make_styled_font(size, bold, italic, font_idx);
        let old_font = SelectObject(hdc, font);
        SetBkMode(hdc, TRANSPARENT as i32);
        let wide: Vec<u16> = text.encode_utf16().collect();
        SetTextColor(hdc, colorref(color));
        TextOutW(hdc, x, y, wide.as_ptr(), wide.len() as i32);
        SelectObject(hdc, old_font);
        DeleteObject(font);
    }
}

/// 白字 + 深色描边，在花花绿绿的截图上能看清。
pub fn label(hdc: HDC, x: i32, y: i32, text: &str, size: i32, color: [u8; 3]) {
    unsafe {
        let font = make_font(size);
        let old_font = SelectObject(hdc, font);
        SetBkMode(hdc, TRANSPARENT as i32);
        let wide: Vec<u16> = text.encode_utf16().collect();
        SetTextColor(hdc, colorref([16, 16, 16]));
        for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
            TextOutW(hdc, x + dx, y + dy, wide.as_ptr(), wide.len() as i32);
        }
        SetTextColor(hdc, colorref(color));
        TextOutW(hdc, x, y, wide.as_ptr(), wide.len() as i32);
        SelectObject(hdc, old_font);
        DeleteObject(font);
    }
}

/// 在矩形里居中画一行文字（工具栏按钮标签用）。
#[allow(dead_code)]
pub fn text_in_rect(hdc: HDC, rect: RECT, text: &str, size: i32, color: [u8; 3]) {
    unsafe {
        let font = make_font(size);
        let old_font = SelectObject(hdc, font);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, colorref(color));
        let mut rect = rect;
        let wide: Vec<u16> = text.encode_utf16().collect();
        DrawTextW(
            hdc,
            wide.as_ptr(),
            wide.len() as i32,
            &mut rect,
            DT_CENTER | dt_vcenter_single(),
        );
        SelectObject(hdc, old_font);
        DeleteObject(font);
    }
}

/// 可分离盒式模糊（水平 + 垂直两遍），用于马赛克工具的「平滑模糊」模式。
fn box_blur_rgb(rgb: &mut [u8], w: usize, h: usize, radius: usize) {
    if w == 0 || h == 0 || radius == 0 {
        return;
    }
    let mut tmp = vec![0u8; rgb.len()];
    // 水平一遍
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let x0 = x.saturating_sub(radius);
            let x1 = (x + radius + 1).min(w);
            let count = (x1 - x0) as u32;
            let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
            for ix in x0..x1 {
                let o = (row + ix) * 3;
                r += rgb[o] as u32;
                g += rgb[o + 1] as u32;
                b += rgb[o + 2] as u32;
            }
            let dst = (row + x) * 3;
            tmp[dst] = (r / count) as u8;
            tmp[dst + 1] = (g / count) as u8;
            tmp[dst + 2] = (b / count) as u8;
        }
    }
    // 垂直一遍
    for y in 0..h {
        let y0 = y.saturating_sub(radius);
        let y1 = (y + radius + 1).min(h);
        let count = (y1 - y0) as u32;
        for x in 0..w {
            let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
            for iy in y0..y1 {
                let o = (iy * w + x) * 3;
                r += tmp[o] as u32;
                g += tmp[o + 1] as u32;
                b += tmp[o + 2] as u32;
            }
            let dst = (y * w + x) * 3;
            rgb[dst] = (r / count) as u8;
            rgb[dst + 1] = (g / count) as u8;
            rgb[dst + 2] = (b / count) as u8;
        }
    }
}

/// 屏幕点 `(px, py)` 是否落在某个聚光灯高亮窗口内部。
pub fn spotlight_contains(shape: &Shape, px: i32, py: i32) -> bool {
    let x0 = shape.a.0.min(shape.b.0);
    let y0 = shape.a.1.min(shape.b.1);
    let x1 = shape.a.0.max(shape.b.0);
    let y1 = shape.a.1.max(shape.b.1);
    if x1 <= x0 || y1 <= y0 || px < x0 || px >= x1 || py < y0 || py >= y1 {
        return false;
    }
    if !shape.round_spotlight {
        return true;
    }
    let rx = (x1 - x0) as f32 * 0.5;
    let ry = (y1 - y0) as f32 * 0.5;
    let cx = x0 as f32 + rx;
    let cy = y0 as f32 + ry;
    let nx = (px as f32 + 0.5 - cx) / rx.max(0.5);
    let ny = (py as f32 + 0.5 - cy) / ry.max(0.5);
    nx * nx + ny * ny <= 1.0
}

/// 聚光灯层：只要存在任意 `Tool::Spotlight` 图元，就把选区里聚光灯外的像素压暗，
/// 并在每个聚光灯区域外描一圈柔和亮边（实时预览与最终导出共用同一函数）。
pub unsafe fn draw_spotlights(
    hdc: HDC,
    sel: (i32, i32, i32, i32),
    offset: (i32, i32),
    shapes: &[Shape],
    draft: Option<&Shape>,
) {
    let spots: Vec<&Shape> = shapes
        .iter()
        .chain(draft)
        .filter(|s| {
            s.tool == Tool::Spotlight
                && (s.b.0 - s.a.0).abs() > 1
                && (s.b.1 - s.a.1).abs() > 1
        })
        .collect();
    if spots.is_empty() {
        return;
    }
    let (sx0, sy0, sx1, sy1) = sel;
    let w = (sx1 - sx0).max(1) as u32;
    let h = (sy1 - sy0).max(1) as u32;
    // 用最后一个聚光灯的强度（width 1..12 → alpha 60..210）控制遮罩浓度
    let strength = spots.last().map(|s| s.width).unwrap_or(5).clamp(1, 12);
    let dim_alpha = (60 + strength * 12).min(210) as u8;

    if let Ok(mut mask) = Dib::new(w, h) {
        let stride = mask.stride;
        let bits = mask.bits_mut();
        for ly in 0..h as i32 {
            let py = sy0 + ly;
            let row = ly as usize * stride;
            for lx in 0..w as i32 {
                let px = sx0 + lx;
                let lit = spots.iter().any(|s| spotlight_contains(s, px, py));
                let o = row + lx as usize * 4;
                if lit {
                    bits[o] = 0;
                    bits[o + 1] = 0;
                    bits[o + 2] = 0;
                    bits[o + 3] = 0;
                } else {
                    // 预乘纯黑遮罩：RGB=0, A=dim_alpha
                    bits[o] = 0;
                    bits[o + 1] = 0;
                    bits[o + 2] = 0;
                    bits[o + 3] = dim_alpha;
                }
            }
        }
        let blend = BLENDFUNCTION {
            BlendOp: 0,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        AlphaBlend(
            hdc,
            sx0 - offset.0,
            sy0 - offset.1,
            w as i32,
            h as i32,
            mask.dc,
            0,
            0,
            w as i32,
            h as i32,
            blend,
        );
    }

    // 给每个聚光灯区域画一圈精致的 1px 亮白边
    let pen = CreatePen(PS_SOLID, 1, colorref([255, 255, 255]));
    let old_pen = SelectObject(hdc, pen);
    let old_brush = SelectObject(hdc, GetStockObject(HOLLOW_BRUSH));
    for s in spots {
        let (x0, y0, x1, y1) = (
            s.a.0.min(s.b.0) - offset.0,
            s.a.1.min(s.b.1) - offset.1,
            s.a.0.max(s.b.0) - offset.0,
            s.a.1.max(s.b.1) - offset.1,
        );
        if s.round_spotlight {
            Ellipse(hdc, x0, y0, x1, y1);
        } else {
            Rectangle(hdc, x0, y0, x1, y1);
        }
    }
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annotate_box_blur_smooths_sharp_edge() {
        let (w, h) = (16, 8);
        let mut rgb = vec![0u8; w * h * 3];
        for y in 0..h {
            for x in (w / 2)..w {
                let o = (y * w + x) * 3;
                rgb[o] = 240;
                rgb[o + 1] = 240;
                rgb[o + 2] = 240;
            }
        }
        box_blur_rgb(&mut rgb, w, h, 3);
        let mid_left = rgb[(4 * w + 7) * 3];
        let mid_right = rgb[(4 * w + 8) * 3];
        assert!(mid_left > 20 && mid_left < 220, "左边缘应平滑过渡: {mid_left}");
        assert!(mid_right > 20 && mid_right < 220, "右边缘应平滑过渡: {mid_right}");
    }

    #[test]
    fn annotate_spotlight_cutout_excludes_rect_and_ellipse() {
        let mut r = Shape::new(Tool::Spotlight, (10, 10), [0, 0, 0], 5);
        r.b = (30, 30);
        r.round_spotlight = false;
        assert!(spotlight_contains(&r, 20, 20));
        assert!(!spotlight_contains(&r, 5, 20));

        let mut e = Shape::new(Tool::Spotlight, (10, 10), [0, 0, 0], 5);
        e.b = (30, 30);
        e.round_spotlight = true;
        assert!(spotlight_contains(&e, 20, 20));
        assert!(!spotlight_contains(&e, 11, 11), "椭圆四角应在遮罩内");
    }

    fn sticker(w: u32, h: u32) -> Shape {
        let mut s = Shape::new(Tool::Sticker, (100, 100), [0, 0, 0], 3);
        s.sticker = Some(Sticker {
            bgra: std::sync::Arc::new(vec![0; (w * h * 4) as usize]),
            w,
            h,
        });
        s
    }

    #[test]
    fn sticker_side_scales_long_edge_to_120_and_keeps_aspect() {
        let s = sticker(400, 200);
        assert_eq!(s.sticker_side(), (120, 60));
        let s = sticker(50, 100);
        assert_eq!(s.sticker_side(), (50, 100)); // 小图不放大，保持原尺寸
        let s = sticker(32, 32);
        assert_eq!(s.sticker_side(), (32, 32));
    }

    #[test]
    fn sticker_bounds_center_on_anchor_with_padding() {
        let s = sticker(120, 60); // side = (120,60)
        let (x0, y0, x1, y1) = s.bounds();
        assert_eq!((x0, y0, x1, y1), (100 - 60 - 4, 100 - 30 - 4, 100 + 60 + 4, 100 + 30 + 4));
    }

    #[test]
    fn tool_all_contains_sticker() {
        assert_eq!(Tool::ALL.len(), 13);
        assert!(Tool::ALL.contains(&Tool::Sticker));
        assert!(Tool::ALL.contains(&Tool::Spotlight));
        assert!(Tool::ALL.contains(&Tool::Eraser));
        assert_eq!(Tool::Sticker.label(), "表情贴纸");
        assert_eq!(Tool::Spotlight.label(), "聚光灯");
        assert_eq!(Tool::Eraser.label(), "橡皮擦");
    }

    #[test]
    fn shape_drag_moves_resizes_and_redirects_arrow() {
        let mut rect = Shape::new(Tool::Rect, (100, 100), [0x15, 0x5B, 0xD7], 3);
        rect.b = (200, 180);
        assert_eq!(rect.hit_handle((100, 100), 8), ShapeHandle::TopLeft);
        assert_eq!(rect.hit_handle((200, 180), 8), ShapeHandle::BottomRight);
        assert_eq!(rect.hit_handle((150, 140), 8), ShapeHandle::Body);

        rect.apply_drag(ShapeHandle::BottomRight, 20, 30, (220, 210));
        assert_eq!(rect.b, (220, 210));

        rect.apply_drag(ShapeHandle::Body, 10, -15, (160, 125));
        assert_eq!(rect.a, (110, 85));
        assert_eq!(rect.b, (230, 195));

        let mut arrow = Shape::new(Tool::Arrow, (50, 60), [0xD6, 0x47, 0x50], 3);
        arrow.b = (150, 160);
        assert_eq!(arrow.hit_handle((50, 60), 8), ShapeHandle::Start);
        assert_eq!(arrow.hit_handle((150, 160), 8), ShapeHandle::End);
        assert_eq!(arrow.hit_handle((100, 110), 8), ShapeHandle::Body);
        arrow.apply_drag(ShapeHandle::End, 0, 0, (180, 40));
        assert_eq!(arrow.b, (180, 40));
        arrow.apply_drag(ShapeHandle::Start, 0, 0, (20, 30));
        assert_eq!(arrow.a, (20, 30));
    }
}
