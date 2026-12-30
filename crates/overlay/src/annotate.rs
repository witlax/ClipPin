//! 覆盖层标注：矩形、椭圆、箭头、画笔、高亮、马赛克、文字、序号。
//!
//! 只存「屏幕坐标」的图元列表，画的时候减掉窗口原点。
//! 马赛克要从画布取像素，所以 draw 收一个采样闭包。

use clippin_capture::dib::Dib;
use windows_sys::Win32::Foundation::{COLORREF, POINT, RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::{
    AlphaBlend, BitBlt, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, Ellipse,
    ExtCreatePen, GetDC, GetStockObject, GetTextExtentPoint32W, LineTo, ModifyWorldTransform,
    MoveToEx, Polygon, Polyline, Rectangle, ReleaseDC, RoundRect, SelectObject, SetBkMode,
    SetGraphicsMode, SetTextColor, SetWorldTransform, TextOutW, AC_SRC_ALPHA, BLENDFUNCTION,
    BS_SOLID, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DT_CALCRECT,
    DT_CENTER, DT_LEFT, DT_NOCLIP, DT_NOPREFIX, DT_TOP, FW_BOLD, FW_NORMAL, GM_ADVANCED,
    GM_COMPATIBLE, HDC, HOLLOW_BRUSH, LOGBRUSH, MWT_IDENTITY, OUT_DEFAULT_PRECIS, PS_DASH, PS_DOT,
    PS_ENDCAP_ROUND, PS_GEOMETRIC, PS_JOIN_MITER, PS_JOIN_ROUND, PS_SOLID, SRCCOPY, TRANSPARENT,
    XFORM,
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
        use clippin_core::i18n::tr;
        match self {
            Tool::Move => tr("移动选区", "Move"),
            Tool::Rect => tr("矩形", "Rectangle"),
            Tool::Ellipse => tr("椭圆", "Ellipse"),
            Tool::Arrow => tr("箭头", "Arrow"),
            Tool::Pen => tr("画笔", "Pen"),
            Tool::Highlight => tr("高亮", "Highlighter"),
            Tool::Mosaic => tr("马赛克 / 模糊", "Mosaic / Blur"),
            Tool::Text => tr("文字", "Text"),
            Tool::Number => tr("序号", "Number"),
            Tool::Picker => tr("取色", "Color Picker"),
            Tool::Sticker => tr("表情贴纸", "Sticker"),
            Tool::Spotlight => tr("聚光灯", "Spotlight"),
            Tool::Eraser => tr("橡皮擦", "Eraser"),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineStyle {
    #[default]
    Solid,
    Dashed,
    Dotted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ArrowStyle {
    /// 纯直线（无箭头）
    PlainLine,
    /// 标准实心单箭头
    #[default]
    Solid,
    /// 双向实心箭头
    DoubleSolid,
    /// 精致折线单箭头
    Open,
    /// 双向折线箭头
    DoubleOpen,
    /// PixPin 风格空心锥形箭头（内部透明）
    HollowTaper,
    /// PixPin 风格实心锥形箭头
    SolidTaper,
    /// 标尺直线 `|───|`
    Dimension,
    /// 双向标尺箭头 `|◀──▶|`
    DoubleDimension,
}

impl ArrowStyle {
    pub const ALL: [ArrowStyle; 9] = [
        ArrowStyle::PlainLine,
        ArrowStyle::Solid,
        ArrowStyle::DoubleSolid,
        ArrowStyle::Open,
        ArrowStyle::DoubleOpen,
        ArrowStyle::HollowTaper,
        ArrowStyle::SolidTaper,
        ArrowStyle::Dimension,
        ArrowStyle::DoubleDimension,
    ];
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
    /// 顶部旋转把手（拖动绕中心自由旋转，按住 Shift 每 15° 吸附）
    Rotate,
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
    /// 文字字体族名（支持任意本机已安装的 Windows 字体）。
    pub font_name: String,
    /// 序号是否为空心圈样式。
    pub hollow_number: bool,
    /// 旋转角度（弧度，绕外框中心顺时针旋转）。
    pub angle: f32,
    /// 贴纸等比缩放倍率（默认 1.0）。
    pub scale: f32,
    /// 文字描边开关、粗细（1..=6 px）与描边色。
    pub text_outline: bool,
    pub text_outline_width: i32,
    pub text_outline_color: [u8; 3],
    /// 文本框背景开关、不透明度（0..=100）、圆角（0..=20）、内边距（2..=24）与背景色。
    pub text_box: bool,
    pub text_box_opacity: u8,
    pub text_box_radius: i32,
    pub text_box_pad: i32,
    pub text_box_bg: [u8; 3],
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
            font_name: "Microsoft YaHei UI".to_owned(),
            hollow_number: false,
            angle: 0.0,
            scale: 1.0,
            text_outline: false,
            text_outline_width: 2,
            text_outline_color: [0x11, 0x18, 0x27],
            text_box: false,
            text_box_opacity: 100,
            text_box_radius: 5,
            text_box_pad: 10,
            text_box_bg: [255, 255, 255],
        }
    }

    pub fn supports_rotate(&self) -> bool {
        matches!(self.tool, Tool::Rect | Tool::Ellipse | Tool::Text | Tool::Sticker)
    }

    /// 返回图元未旋转时的本地包围盒 `(x0, y0, x1, y1)`（用于中心旋转与控制点对齐）。
    pub fn unrotated_box(&self) -> (i32, i32, i32, i32) {
        match self.tool {
            Tool::Rect | Tool::Ellipse | Tool::Mosaic | Tool::Spotlight => (
                self.a.0.min(self.b.0),
                self.a.1.min(self.b.1),
                self.a.0.max(self.b.0),
                self.a.1.max(self.b.1),
            ),
            Tool::Text => (
                self.a.0.min(self.b.0),
                self.a.1.min(self.b.1),
                self.a.0.max(self.b.0).max(self.a.0 + 24),
                self.a.1.max(self.b.1).max(self.a.1 + 20),
            ),
            Tool::Number => {
                let r = (self.width + 10).clamp(12, 46);
                (self.a.0 - r, self.a.1 - r, self.a.0 + r, self.a.1 + r)
            }
            Tool::Sticker => {
                let (sw, sh) = self.sticker_side();
                let (cx, cy) = self.a;
                (cx - sw / 2, cy - sh / 2, cx + sw / 2, cy + sh / 2)
            }
            _ => self.bounds(),
        }
    }

    pub fn center(&self) -> (f32, f32) {
        let (x0, y0, x1, y1) = self.unrotated_box();
        ((x0 + x1) as f32 * 0.5, (y0 + y1) as f32 * 0.5)
    }

    /// 旋转控制柄在屏幕坐标系中的中心点（位于顶部中点上方 24px 处，随 `angle` 旋转）。
    pub fn rotate_handle_pos(&self) -> Option<(i32, i32)> {
        if !self.supports_rotate() {
            return None;
        }
        let (x0, y0, x1, _) = self.unrotated_box();
        let top_mid = ((x0 + x1) as f32 * 0.5, (y0 - 24) as f32);
        let p = rotate_point_f(top_mid, self.center(), self.angle);
        Some((p.0.round() as i32, p.1.round() as i32))
    }

    /// 用 GDI 真实测量更新文字图元的右下角 `b`，彻底杜绝中文字体截断或异常换行。
    pub fn sync_text_bounds(&mut self) {
        if self.tool != Tool::Text {
            return;
        }
        let pad = if self.text_box { self.text_box_pad.clamp(2, 24) } else { 0 };
        let out_pad = if self.text_outline { self.text_outline_width.clamp(1, 6) } else { 0 };
        let (tw, th) = measure_text_size(
            &self.text,
            self.width + 12,
            self.bold,
            self.italic,
            &self.font_name,
        );
        self.b = (
            self.a.0 + tw + (pad + out_pad) * 2 + 4,
            self.a.1 + th + (pad + out_pad) * 2 + 2,
        );
    }

    /// 命中检测：优先旋转柄/端点/角点/边中点，其次本体，支持旋转后的坐标逆变换。
    pub fn hit_handle(&self, pt: (i32, i32), tol: i32) -> ShapeHandle {
        let near = |a: (i32, i32), b: (i32, i32), r: i32| {
            (a.0 - b.0).abs() <= r && (a.1 - b.1).abs() <= r
        };
        if let Some(rh) = self.rotate_handle_pos() {
            if near(pt, rh, tol + 2) {
                return ShapeHandle::Rotate;
            }
        }
        // 把屏幕点逆旋转到图元本地坐标系
        let lpt = if self.angle.abs() > 0.001 && self.supports_rotate() {
            let p = rotate_point_f((pt.0 as f32, pt.1 as f32), self.center(), -self.angle);
            (p.0.round() as i32, p.1.round() as i32)
        } else {
            pt
        };

        match self.tool {
            Tool::Arrow => {
                if near(pt, self.a, tol) {
                    return ShapeHandle::Start;
                }
                if near(pt, self.b, tol) {
                    return ShapeHandle::End;
                }
                if dist_to_segment(pt, self.a, self.b) <= (tol + self.width).max(8) as f32 {
                    return ShapeHandle::Body;
                }
                ShapeHandle::None
            }
            Tool::Rect | Tool::Ellipse | Tool::Mosaic | Tool::Spotlight => {
                let (x0, y0, x1, y1) = self.unrotated_box();
                let mx = (x0 + x1) / 2;
                let my = (y0 + y1) / 2;
                if near(lpt, (x0, y0), tol) {
                    return ShapeHandle::TopLeft;
                }
                if near(lpt, (x1, y0), tol) {
                    return ShapeHandle::TopRight;
                }
                if near(lpt, (x0, y1), tol) {
                    return ShapeHandle::BottomLeft;
                }
                if near(lpt, (x1, y1), tol) {
                    return ShapeHandle::BottomRight;
                }
                if near(lpt, (mx, y0), tol) {
                    return ShapeHandle::Top;
                }
                if near(lpt, (mx, y1), tol) {
                    return ShapeHandle::Bottom;
                }
                if near(lpt, (x0, my), tol) {
                    return ShapeHandle::Left;
                }
                if near(lpt, (x1, my), tol) {
                    return ShapeHandle::Right;
                }
                // 实心图形与马赛克命中整个填充区域；空心矩形/椭圆/聚光灯只命中边框，内部留空可继续绘制！
                let solid_interior =
                    self.tool == Tool::Mosaic || (self.filled && matches!(self.tool, Tool::Rect | Tool::Ellipse));
                if solid_interior {
                    if lpt.0 >= x0 - tol
                        && lpt.0 <= x1 + tol
                        && lpt.1 >= y0 - tol
                        && lpt.1 <= y1 + tol
                    {
                        return ShapeHandle::Body;
                    }
                } else {
                    let band = (tol + self.width / 2).max(7);
                    let is_ellipse = self.tool == Tool::Ellipse
                        || (self.tool == Tool::Spotlight && self.round_spotlight);
                    if is_ellipse {
                        let rx = ((x1 - x0) as f32 * 0.5).max(1.0);
                        let ry = ((y1 - y0) as f32 * 0.5).max(1.0);
                        let cx = (x0 + x1) as f32 * 0.5;
                        let cy = (y0 + y1) as f32 * 0.5;
                        let nx = (lpt.0 as f32 - cx) / rx;
                        let ny = (lpt.1 as f32 - cy) / ry;
                        let d_norm = (nx * nx + ny * ny).sqrt();
                        let approx_dist = (d_norm - 1.0).abs() * rx.min(ry);
                        if approx_dist <= band as f32 {
                            return ShapeHandle::Body;
                        }
                    } else {
                        let in_outer = lpt.0 >= x0 - band
                            && lpt.0 <= x1 + band
                            && lpt.1 >= y0 - band
                            && lpt.1 <= y1 + band;
                        let on_edge = (lpt.0 - x0).abs() <= band
                            || (lpt.0 - x1).abs() <= band
                            || (lpt.1 - y0).abs() <= band
                            || (lpt.1 - y1).abs() <= band;
                        if in_outer && on_edge {
                            return ShapeHandle::Body;
                        }
                    }
                }
                ShapeHandle::None
            }
            Tool::Text | Tool::Number | Tool::Sticker => {
                let (x0, y0, x1, y1) = self.unrotated_box();
                if near(lpt, (x0, y0), tol) {
                    return ShapeHandle::TopLeft;
                }
                if near(lpt, (x1, y0), tol) {
                    return ShapeHandle::TopRight;
                }
                if near(lpt, (x0, y1), tol) {
                    return ShapeHandle::BottomLeft;
                }
                if near(lpt, (x1, y1), tol) {
                    return ShapeHandle::BottomRight;
                }
                if lpt.0 >= x0 - tol && lpt.0 <= x1 + tol && lpt.1 >= y0 - tol && lpt.1 <= y1 + tol
                {
                    return ShapeHandle::Body;
                }
                ShapeHandle::None
            }
            Tool::Pen | Tool::Highlight => {
                // 画笔 / 荧光高亮只命中真实笔画路径附近，不命中空的外接矩形角落
                let hit_r = if self.tool == Tool::Highlight {
                    (tol + (self.width * 2).clamp(4, 18)) as f32
                } else {
                    (tol + self.width / 2).max(7) as f32
                };
                if self.points.len() == 1 {
                    let p0 = self.points[0];
                    if ((pt.0 - p0.0) as f32).hypot((pt.1 - p0.1) as f32) <= hit_r {
                        return ShapeHandle::Body;
                    }
                } else {
                    for seg in self.points.windows(2) {
                        if dist_to_segment(pt, seg[0], seg[1]) <= hit_r {
                            return ShapeHandle::Body;
                        }
                    }
                }
                ShapeHandle::None
            }
            _ => ShapeHandle::None,
        }
    }

    /// 拖拽控制点更新图形位置 / 尺寸 / 方向 / 旋转角度（`snap_15` 按住 Shift 时 15° 吸附）。
    pub fn apply_drag_ext(
        &mut self,
        handle: ShapeHandle,
        dx: i32,
        dy: i32,
        pt: (i32, i32),
        snap_15: bool,
    ) {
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
            ShapeHandle::Rotate => {
                let (cx, cy) = self.center();
                let mut ang = (pt.1 as f32 - cy).atan2(pt.0 as f32 - cx) + std::f32::consts::FRAC_PI_2;
                if snap_15 {
                    let step = std::f32::consts::PI / 12.0;
                    ang = (ang / step).round() * step;
                }
                self.angle = ang;
            }
            h if matches!(self.tool, Tool::Text | Tool::Number | Tool::Sticker) => {
                // 文字/序号/贴纸拖四角等比缩放（按指针到中心距离的变化调整字号/半径/倍率）
                let (cx, cy) = self.center();
                let (x0, y0, x1, y1) = self.unrotated_box();
                let old_r = (((x1 - x0) as f32 * 0.5).hypot((y1 - y0) as f32 * 0.5)).max(12.0);
                let new_r = ((pt.0 as f32 - cx).hypot(pt.1 as f32 - cy)).max(10.0);
                let ratio = (new_r / old_r).clamp(0.5, 2.0);
                let _ = h;
                match self.tool {
                    Tool::Text => {
                        let old_font = (self.width + 12) as f32;
                        let next_font = (old_font * ratio).round().clamp(13.0, 96.0) as i32;
                        self.width = (next_font - 12).clamp(1, 84);
                        self.sync_text_bounds();
                        // 保持文字块中心稳定
                        let (ncx, ncy) = self.center();
                        let sdx = (cx - ncx).round() as i32;
                        let sdy = (cy - ncy).round() as i32;
                        self.a = (self.a.0 + sdx, self.a.1 + sdy);
                        self.b = (self.b.0 + sdx, self.b.1 + sdy);
                    }
                    Tool::Number => {
                        let next_r = new_r.clamp(12.0, 46.0).round() as i32;
                        self.width = (next_r - 10).clamp(1, 36);
                    }
                    Tool::Sticker => {
                        self.scale = (self.scale * ratio).clamp(0.25, 4.0);
                    }
                    _ => {}
                }
            }
            h => {
                let lpt = if self.angle.abs() > 0.001 && self.supports_rotate() {
                    let p = rotate_point_f((pt.0 as f32, pt.1 as f32), self.center(), -self.angle);
                    (p.0.round() as i32, p.1.round() as i32)
                } else {
                    pt
                };
                let mut x0 = self.a.0.min(self.b.0);
                let mut y0 = self.a.1.min(self.b.1);
                let mut x1 = self.a.0.max(self.b.0);
                let mut y1 = self.a.1.max(self.b.1);
                match h {
                    ShapeHandle::TopLeft => {
                        x0 = lpt.0.min(x1 - 6);
                        y0 = lpt.1.min(y1 - 6);
                    }
                    ShapeHandle::TopRight => {
                        x1 = lpt.0.max(x0 + 6);
                        y0 = lpt.1.min(y1 - 6);
                    }
                    ShapeHandle::BottomLeft => {
                        x0 = lpt.0.min(x1 - 6);
                        y1 = lpt.1.max(y0 + 6);
                    }
                    ShapeHandle::BottomRight => {
                        x1 = lpt.0.max(x0 + 6);
                        y1 = lpt.1.max(y0 + 6);
                    }
                    ShapeHandle::Top => {
                        y0 = lpt.1.min(y1 - 6);
                    }
                    ShapeHandle::Bottom => {
                        y1 = lpt.1.max(y0 + 6);
                    }
                    ShapeHandle::Left => {
                        x0 = lpt.0.min(x1 - 6);
                    }
                    ShapeHandle::Right => {
                        x1 = lpt.0.max(x0 + 6);
                    }
                    _ => {}
                }
                self.a = (x0, y0);
                self.b = (x1, y1);
            }
        }
    }

    #[cfg(test)]
    pub fn apply_drag(&mut self, handle: ShapeHandle, dx: i32, dy: i32, pt: (i32, i32)) {
        self.apply_drag_ext(handle, dx, dy, pt, false);
    }

    /// 绘制选中图形的交互编辑手柄（支持旋转后的外框、角点缩放柄、顶部旋转柄与箭头首尾点）。
    pub unsafe fn draw_edit_handles(&self, hdc: HDC, offset: (i32, i32)) {
        let accent = colorref([0x15, 0x5B, 0xD7]);
        let white = colorref([255, 255, 255]);
        let draw_dot = |cx: i32, cy: i32, r: i32| {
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
            draw_dot(self.a.0 - offset.0, self.a.1 - offset.1, 5);
            draw_dot(self.b.0 - offset.0, self.b.1 - offset.1, 5);
            return;
        }

        let (x0, y0, x1, y1) = self.unrotated_box();
        let center = self.center();
        let map = |lx: i32, ly: i32| -> (i32, i32) {
            let p = if self.angle.abs() > 0.001 && self.supports_rotate() {
                rotate_point_f((lx as f32, ly as f32), center, self.angle)
            } else {
                (lx as f32, ly as f32)
            };
            (p.0.round() as i32 - offset.0, p.1.round() as i32 - offset.1)
        };

        // 旋转后的四边虚线外框
        let c0 = map(x0, y0);
        let c1 = map(x1, y0);
        let c2 = map(x1, y1);
        let c3 = map(x0, y1);
        let box_pts = [
            POINT { x: c0.0, y: c0.1 },
            POINT { x: c1.0, y: c1.1 },
            POINT { x: c2.0, y: c2.1 },
            POINT { x: c3.0, y: c3.1 },
            POINT { x: c0.0, y: c0.1 },
        ];
        let pen = CreatePen(PS_DASH, 1, accent);
        let op = SelectObject(hdc, pen);
        Polyline(hdc, box_pts.as_ptr(), 5);
        SelectObject(hdc, op);
        DeleteObject(pen);

        // 顶部旋转连接杆 + 旋转圆柄（绿蓝强调，易于识别）
        if let Some(rh) = self.rotate_handle_pos() {
            let top_mid = map((x0 + x1) / 2, y0);
            let rh_loc = (rh.0 - offset.0, rh.1 - offset.1);
            let stem_pen = CreatePen(PS_SOLID, 2, accent);
            let osp = SelectObject(hdc, stem_pen);
            MoveToEx(hdc, top_mid.0, top_mid.1, std::ptr::null_mut());
            LineTo(hdc, rh_loc.0, rh_loc.1);
            SelectObject(hdc, osp);
            DeleteObject(stem_pen);
            draw_dot(rh_loc.0, rh_loc.1, 6);
            // 旋转圆柄内画一个小圆心提示可拖拽旋转
            let dot_b = CreateSolidBrush(accent);
            let dot_p = CreatePen(PS_SOLID, 1, accent);
            let ob = SelectObject(hdc, dot_b);
            let op = SelectObject(hdc, dot_p);
            Ellipse(hdc, rh_loc.0 - 2, rh_loc.1 - 2, rh_loc.0 + 2, rh_loc.1 + 2);
            SelectObject(hdc, op);
            SelectObject(hdc, ob);
            DeleteObject(dot_p);
            DeleteObject(dot_b);
        }

        if matches!(
            self.tool,
            Tool::Rect | Tool::Ellipse | Tool::Mosaic | Tool::Spotlight
        ) {
            let mx = (x0 + x1) / 2;
            let my = (y0 + y1) / 2;
            for (hx, hy) in [
                map(x0, y0),
                map(mx, y0),
                map(x1, y0),
                map(x1, my),
                map(x1, y1),
                map(mx, y1),
                map(x0, y1),
                map(x0, my),
            ] {
                draw_dot(hx, hy, 5);
            }
        } else if matches!(self.tool, Tool::Text | Tool::Number | Tool::Sticker) {
            for (hx, hy) in [c0, c1, c2, c3] {
                draw_dot(hx, hy, 5);
            }
        }
    }

    /// 贴纸的显示边长（最长边 120px 基准，再乘用户角点拖拽缩放倍率 `scale`）。
    pub fn sticker_side(&self) -> (i32, i32) {
        if let Some(s) = &self.sticker {
            let max = 120i32;
            let w = s.w.max(1) as i32;
            let h = s.h.max(1) as i32;
            let k = (max as f32 / w.max(h) as f32).min(1.0) * self.scale.clamp(0.25, 4.0);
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
        // 矢量图形（矩形/椭圆/箭头/画笔/高亮/序号）走 GDI+ 亚像素抗锯齿管线（旋转也在 GDI+ 内平滑变换）
        if matches!(
            self.tool,
            Tool::Rect | Tool::Ellipse | Tool::Arrow | Tool::Pen | Tool::Highlight | Tool::Number
        ) {
            let rot = if self.angle.abs() > 0.001 && self.supports_rotate() {
                let (cx, cy) = self.center();
                Some((cx - offset.0 as f32, cy - offset.1 as f32, self.angle))
            } else {
                None
            };
            match self.tool {
                Tool::Rect | Tool::Ellipse => self.draw_box_aa(hdc, offset, rot),
                Tool::Arrow => self.draw_arrow_aa(hdc, offset),
                Tool::Pen => self.draw_pen_aa(hdc, offset),
                Tool::Highlight => self.draw_highlight_aa(hdc, offset),
                Tool::Number => self.draw_number_aa(hdc, offset),
                _ => {}
            }
            return;
        }

        let rotated = self.angle.abs() > 0.001 && self.supports_rotate();
        let prev_mode = if rotated {
            let mode = SetGraphicsMode(hdc, GM_ADVANCED);
            let (cx, cy) = self.center();
            let lcx = cx - offset.0 as f32;
            let lcy = cy - offset.1 as f32;
            let cos_a = self.angle.cos();
            let sin_a = self.angle.sin();
            let xform = XFORM {
                eM11: cos_a,
                eM12: sin_a,
                eM21: -sin_a,
                eM22: cos_a,
                eDx: lcx - lcx * cos_a + lcy * sin_a,
                eDy: lcy - lcx * sin_a - lcy * cos_a,
            };
            SetWorldTransform(hdc, &xform);
            Some(mode)
        } else {
            None
        };

        match self.tool {
            Tool::Mosaic => self.draw_mosaic(hdc, offset, sample),
            Tool::Text => self.draw_text(hdc, offset),
            Tool::Sticker => self.draw_sticker(hdc, offset),
            // 聚光灯统一在 draw_spotlights 层渲染；取色器/移动/橡皮擦不直接落图形
            _ => {}
        }

        if let Some(mode) = prev_mode {
            ModifyWorldTransform(hdc, std::ptr::null(), MWT_IDENTITY);
            SetGraphicsMode(hdc, if mode == 0 { GM_COMPATIBLE } else { mode });
        }
    }

    fn gdip_dash_style(&self) -> i32 {
        match self.line_style {
            LineStyle::Solid => crate::gdiplus::DASH_SOLID,
            LineStyle::Dashed => crate::gdiplus::DASH_DASH,
            LineStyle::Dotted => crate::gdiplus::DASH_DOT,
        }
    }

    unsafe fn draw_box_aa(
        &self,
        hdc: HDC,
        offset: (i32, i32),
        rot: Option<(f32, f32, f32)>,
    ) {
        let Some(g) = crate::gdiplus::Graphics::from_hdc(hdc, rot) else {
            self.draw_box(hdc, offset);
            return;
        };
        let (x0, y0, x1, y1) = (
            self.a.0.min(self.b.0) - offset.0,
            self.a.1.min(self.b.1) - offset.1,
            self.a.0.max(self.b.0) - offset.0,
            self.a.1.max(self.b.1) - offset.1,
        );
        let (x, y, w, h) = (x0 as f32, y0 as f32, (x1 - x0).max(1) as f32, (y1 - y0).max(1) as f32);
        let col = crate::gdiplus::argb(255, self.color);
        let pen_w = self.width.max(1) as f32;
        let dash = self.gdip_dash_style();
        if self.tool == Tool::Rect {
            if self.rounded {
                let rad = (w.min(h) * 0.14).clamp(4.0, 20.0);
                if self.filled {
                    g.fill_round_rect(x, y, w, h, rad, col);
                } else {
                    g.draw_round_rect(x, y, w, h, rad, col, pen_w, dash);
                }
            } else if self.filled {
                g.fill_rect(x, y, w, h, col);
            } else {
                g.draw_rect(x, y, w, h, col, pen_w, dash);
            }
        } else if self.filled {
            g.fill_ellipse(x, y, w, h, col);
        } else {
            g.draw_ellipse(x, y, w, h, col, pen_w, dash);
        }
    }

    unsafe fn draw_pen_aa(&self, hdc: HDC, offset: (i32, i32)) {
        if self.points.is_empty() {
            return;
        }
        let Some(g) = crate::gdiplus::Graphics::from_hdc(hdc, None) else {
            self.draw_pen(hdc, offset);
            return;
        };
        let col = crate::gdiplus::argb(255, self.color);
        let pen_w = self.width.max(1) as f32;
        if self.points.len() == 1 {
            let (px, py) = (
                (self.points[0].0 - offset.0) as f32,
                (self.points[0].1 - offset.1) as f32,
            );
            let r = pen_w * 0.5;
            g.fill_ellipse(px - r, py - r, pen_w, pen_w, col);
            return;
        }
        let pts: Vec<crate::gdiplus::PointF> = self
            .points
            .iter()
            .map(|&(x, y)| crate::gdiplus::PointF {
                x: (x - offset.0) as f32,
                y: (y - offset.1) as f32,
            })
            .collect();
        g.draw_polyline(&pts, col, pen_w, self.gdip_dash_style());
    }

    /// 抗锯齿连续半透明荧光高亮：单条 GDI+ 半透明路径一次绘出，彻底消除叠加色块与锯齿。
    unsafe fn draw_highlight_aa(&self, hdc: HDC, offset: (i32, i32)) {
        if self.points.is_empty() {
            return;
        }
        let Some(g) = crate::gdiplus::Graphics::from_hdc(hdc, None) else {
            self.draw_highlight(hdc, offset);
            return;
        };
        let band = (self.width * 4).clamp(8, 36) as f32;
        let col = crate::gdiplus::argb(110, self.color);
        if self.points.len() == 1 {
            let (px, py) = (
                (self.points[0].0 - offset.0) as f32,
                (self.points[0].1 - offset.1) as f32,
            );
            let r = band * 0.5;
            g.fill_ellipse(px - r, py - r, band, band, col);
            return;
        }
        let pts: Vec<crate::gdiplus::PointF> = self
            .points
            .iter()
            .map(|&(x, y)| crate::gdiplus::PointF {
                x: (x - offset.0) as f32,
                y: (y - offset.1) as f32,
            })
            .collect();
        g.draw_polyline(&pts, col, band, crate::gdiplus::DASH_SOLID);
    }

    /// 抗锯齿序号徽章：丝滑圆形外轮廓（实心白边 / 透明空心彩环）+ 居中数字。
    unsafe fn draw_number_aa(&self, hdc: HDC, offset: (i32, i32)) {
        let r = (self.width + 10).clamp(12, 46);
        let (cx, cy) = (self.a.0 - offset.0, self.a.1 - offset.1);
        let text_col = if self.hollow_number {
            colorref(self.color)
        } else {
            0x00FF_FFFF
        };
        if let Some(g) = crate::gdiplus::Graphics::from_hdc(hdc, None) {
            let rf = r as f32;
            let (x, y, d) = (cx as f32 - rf, cy as f32 - rf, rf * 2.0);
            if self.hollow_number {
                let bw = (rf / 6.5).clamp(2.2, 4.2);
                g.draw_ellipse(
                    x,
                    y,
                    d,
                    d,
                    crate::gdiplus::argb(255, self.color),
                    bw,
                    crate::gdiplus::DASH_SOLID,
                );
            } else {
                g.fill_ellipse(x, y, d, d, crate::gdiplus::argb(255, self.color));
                g.draw_ellipse(
                    x + 0.5,
                    y + 0.5,
                    d - 1.0,
                    d - 1.0,
                    crate::gdiplus::argb(220, [255, 255, 255]),
                    1.2,
                    crate::gdiplus::DASH_SOLID,
                );
            }
        } else {
            self.draw_number(hdc, offset);
            return;
        }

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

    /// 9 种对齐 PixPin 的抗锯齿箭头 / 纯直线 / 标尺渲染（全 GDI+ 亚像素平滑轮廓）。
    unsafe fn draw_arrow_aa(&self, hdc: HDC, offset: (i32, i32)) {
        let Some(g) = crate::gdiplus::Graphics::from_hdc(hdc, None) else {
            self.draw_arrow(hdc, offset);
            return;
        };
        let (ax, ay) = ((self.a.0 - offset.0) as f32, (self.a.1 - offset.1) as f32);
        let (bx, by) = ((self.b.0 - offset.0) as f32, (self.b.1 - offset.1) as f32);
        let dx = bx - ax;
        let dy = by - ay;
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1.0 {
            return;
        }
        let (ux, uy) = (dx / len, dy / len);
        let (px, py) = (-uy, ux);
        let w = self.width.max(1) as f32;
        let head = (w * 4.2 + 6.0).clamp(12.0, 34.0).min(len * 0.65);
        let wing = head * 0.44;
        let col = crate::gdiplus::argb(255, self.color);

        if matches!(self.arrow_style, ArrowStyle::HollowTaper | ArrowStyle::SolidTaper) {
            let neck_len = head * 0.85;
            let neck_w = (w * 0.9 + 2.5).clamp(2.5, 11.0);
            let tail_w = if self.arrow_style == ArrowStyle::HollowTaper {
                (w * 0.25).clamp(1.0, 3.0)
            } else {
                0.6
            };
            let neck = (bx - ux * neck_len, by - uy * neck_len);
            let pts = [
                crate::gdiplus::PointF { x: ax + px * tail_w, y: ay + py * tail_w },
                crate::gdiplus::PointF { x: neck.0 + px * neck_w, y: neck.1 + py * neck_w },
                crate::gdiplus::PointF { x: neck.0 + px * wing * 1.15, y: neck.1 + py * wing * 1.15 },
                crate::gdiplus::PointF { x: bx, y: by },
                crate::gdiplus::PointF { x: neck.0 - px * wing * 1.15, y: neck.1 - py * wing * 1.15 },
                crate::gdiplus::PointF { x: neck.0 - px * neck_w, y: neck.1 - py * neck_w },
                crate::gdiplus::PointF { x: ax - px * tail_w, y: ay - py * tail_w },
            ];
            if self.arrow_style == ArrowStyle::SolidTaper {
                g.fill_polygon(&pts, col);
            } else {
                let sw = (w * 0.5 + 1.0).clamp(2.0, 5.0);
                g.draw_polygon(&pts, col, sw, false);
            }
            return;
        }

        let retract_b = match self.arrow_style {
            ArrowStyle::Solid | ArrowStyle::DoubleSolid | ArrowStyle::DoubleDimension => head * 0.72,
            ArrowStyle::Open | ArrowStyle::DoubleOpen => (w * 0.4).min(head * 0.2),
            _ => 0.0,
        };
        let retract_a = match self.arrow_style {
            ArrowStyle::DoubleSolid | ArrowStyle::DoubleDimension => head * 0.72,
            ArrowStyle::DoubleOpen => (w * 0.4).min(head * 0.2),
            _ => 0.0,
        };
        let sa = (ax + ux * retract_a, ay + uy * retract_a);
        let sb = (bx - ux * retract_b, by - uy * retract_b);
        g.draw_line(sa, sb, col, w, self.gdip_dash_style());

        let draw_solid_tip = |tip: (f32, f32), dir: (f32, f32)| {
            let base = (tip.0 - dir.0 * head, tip.1 - dir.1 * head);
            let left = (base.0 - dir.1 * wing, base.1 + dir.0 * wing);
            let right = (base.0 + dir.1 * wing, base.1 - dir.0 * wing);
            let pts = [
                crate::gdiplus::PointF { x: tip.0, y: tip.1 },
                crate::gdiplus::PointF { x: left.0, y: left.1 },
                crate::gdiplus::PointF { x: right.0, y: right.1 },
            ];
            g.fill_polygon(&pts, col);
        };

        let draw_open_tip = |tip: (f32, f32), dir: (f32, f32)| {
            let base = (tip.0 - dir.0 * head * 0.88, tip.1 - dir.1 * head * 0.88);
            let left = (base.0 - dir.1 * wing, base.1 + dir.0 * wing);
            let right = (base.0 + dir.1 * wing, base.1 - dir.0 * wing);
            let pts = [
                crate::gdiplus::PointF { x: left.0, y: left.1 },
                crate::gdiplus::PointF { x: tip.0, y: tip.1 },
                crate::gdiplus::PointF { x: right.0, y: right.1 },
            ];
            g.draw_polyline(&pts, col, w.max(2.0), crate::gdiplus::DASH_SOLID);
        };

        let draw_cap_bar = |end_pt: (f32, f32)| {
            let bar_half = (head * 0.52).max(w * 2.0 + 4.0);
            let p0 = (end_pt.0 + px * bar_half, end_pt.1 + py * bar_half);
            let p1 = (end_pt.0 - px * bar_half, end_pt.1 - py * bar_half);
            g.draw_line(p0, p1, col, w.max(2.0), crate::gdiplus::DASH_SOLID);
        };

        match self.arrow_style {
            ArrowStyle::PlainLine => {}
            ArrowStyle::Solid => draw_solid_tip((bx, by), (ux, uy)),
            ArrowStyle::DoubleSolid => {
                draw_solid_tip((bx, by), (ux, uy));
                draw_solid_tip((ax, ay), (-ux, -uy));
            }
            ArrowStyle::Open => draw_open_tip((bx, by), (ux, uy)),
            ArrowStyle::DoubleOpen => {
                draw_open_tip((bx, by), (ux, uy));
                draw_open_tip((ax, ay), (-ux, -uy));
            }
            ArrowStyle::Dimension => {
                draw_cap_bar((ax, ay));
                draw_cap_bar((bx, by));
            }
            ArrowStyle::DoubleDimension => {
                draw_cap_bar((ax, ay));
                draw_cap_bar((bx, by));
                draw_solid_tip((bx, by), (ux, uy));
                draw_solid_tip((ax, ay), (-ux, -uy));
            }
            ArrowStyle::HollowTaper | ArrowStyle::SolidTaper => {}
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
        let pad = if self.text_box { self.text_box_pad.clamp(2, 24) } else { 0 };
        let out_pad = if self.text_outline { self.text_outline_width.clamp(1, 6) } else { 0 };
        let size = self.width + 12;
        let (tw, th) = measure_text_size(&self.text, size, self.bold, self.italic, &self.font_name);
        let bx0 = self.a.0 - offset.0;
        let by0 = self.a.1 - offset.1;
        let bw = (tw + (pad + out_pad) * 2 + 4).max(24);
        let bh = (th + (pad + out_pad) * 2 + 2).max(20);

        // 1. 可选文本框（对齐 PixPin：支持不透明度、圆角、内边距与细边框）
        if self.text_box {
            draw_text_box_bg(
                hdc,
                (bx0, by0, bx0 + bw, by0 + bh),
                self.text_box_bg,
                self.text_box_opacity,
                self.text_box_radius,
            );
        }

        let font = make_styled_font(size, self.bold, self.italic, &self.font_name);
        let old_font = SelectObject(hdc, font);
        let wide: Vec<u16> = self.text.encode_utf16().collect();
        SetBkMode(hdc, TRANSPARENT as i32);
        let tx = bx0 + pad + out_pad;
        let ty = by0 + pad + out_pad;

        // 2. 可选文字描边（环形均匀采样，边缘圆润无锯齿）
        if self.text_outline && self.text_outline_width > 0 {
            let ow = self.text_outline_width.clamp(1, 6);
            SetTextColor(hdc, colorref(self.text_outline_color));
            let steps = (ow * 8).clamp(8, 24);
            for s in 0..steps {
                let a = (s as f32 / steps as f32) * std::f32::consts::TAU;
                let dx = (a.cos() * ow as f32).round() as i32;
                let dy = (a.sin() * ow as f32).round() as i32;
                if dx == 0 && dy == 0 {
                    continue;
                }
                let mut r = RECT {
                    left: tx + dx,
                    top: ty + dy,
                    right: tx + dx + tw + 16,
                    bottom: ty + dy + th + 16,
                };
                DrawTextW(
                    hdc,
                    wide.as_ptr(),
                    wide.len() as i32,
                    &mut r,
                    DT_LEFT | DT_TOP | DT_NOPREFIX | DT_NOCLIP,
                );
            }
        }

        // 3. 主体文字（绝不强行 DT_WORDBREAK 截断中文）
        let mut rect = RECT {
            left: tx,
            top: ty,
            right: tx + tw + 16,
            bottom: ty + th + 16,
        };
        SetTextColor(hdc, colorref(self.color));
        DrawTextW(
            hdc,
            wide.as_ptr(),
            wide.len() as i32,
            &mut rect,
            DT_LEFT | DT_TOP | DT_NOPREFIX | DT_NOCLIP,
        );
        SelectObject(hdc, old_font);
        DeleteObject(font);
    }

    /// 序号：实心圆 + 白字，或真正透明内部的空心彩框 + 彩字（使用 `HOLLOW_BRUSH` 不再填白底）。
    unsafe fn draw_number(&self, hdc: HDC, offset: (i32, i32)) {
        let r = (self.width + 10).clamp(12, 46);
        let (cx, cy) = (self.a.0 - offset.0, self.a.1 - offset.1);
        let (border_col, border_w, text_col) = if self.hollow_number {
            (self.color, (r / 7).clamp(2, 4), colorref(self.color))
        } else {
            ([255, 255, 255], 1, 0x00FF_FFFF)
        };
        let fill_brush = if self.hollow_number {
            std::ptr::null_mut()
        } else {
            CreateSolidBrush(colorref(self.color))
        };
        let old_brush = if self.hollow_number {
            SelectObject(hdc, GetStockObject(HOLLOW_BRUSH))
        } else {
            SelectObject(hdc, fill_brush)
        };
        let pen = CreatePen(PS_SOLID, border_w, colorref(border_col));
        let old_pen = SelectObject(hdc, pen);
        Ellipse(hdc, cx - r, cy - r, cx + r, cy + r);
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
        DeleteObject(pen);
        if !fill_brush.is_null() {
            DeleteObject(fill_brush);
        }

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

    /// 9 种对齐 PixPin 的箭头 / 纯直线 / 标尺渲染（彻底修复空心箭头与折线箭头穿帮问题）。
    unsafe fn draw_arrow(&self, hdc: HDC, offset: (i32, i32)) {
        let (ax, ay) = (self.a.0 - offset.0, self.a.1 - offset.1);
        let (bx, by) = (self.b.0 - offset.0, self.b.1 - offset.1);
        let dx = (bx - ax) as f32;
        let dy = (by - ay) as f32;
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1.0 {
            return;
        }
        let (ux, uy) = (dx / len, dy / len);
        let (px, py) = (-uy, ux);
        let w = self.width.max(1);
        let head = (w as f32 * 4.2 + 6.0).clamp(12.0, 34.0).min(len * 0.65);
        let wing = head * 0.44;
        let col = colorref(self.color);

        // 锥形空心/实心箭头：整体 7 顶点多边形，空心使用 HOLLOW_BRUSH 真正透明内部！
        if matches!(self.arrow_style, ArrowStyle::HollowTaper | ArrowStyle::SolidTaper) {
            let neck_len = head * 0.85;
            let neck_w = (w as f32 * 0.9 + 2.5).clamp(2.5, 11.0);
            let tail_w = if self.arrow_style == ArrowStyle::HollowTaper {
                (w as f32 * 0.25).clamp(1.0, 3.0)
            } else {
                0.6
            };
            let neck = (bx as f32 - ux * neck_len, by as f32 - uy * neck_len);
            let pts = [
                POINT {
                    x: (ax as f32 + px * tail_w).round() as i32,
                    y: (ay as f32 + py * tail_w).round() as i32,
                },
                POINT {
                    x: (neck.0 + px * neck_w).round() as i32,
                    y: (neck.1 + py * neck_w).round() as i32,
                },
                POINT {
                    x: (neck.0 + px * wing * 1.15).round() as i32,
                    y: (neck.1 + py * wing * 1.15).round() as i32,
                },
                POINT { x: bx, y: by },
                POINT {
                    x: (neck.0 - px * wing * 1.15).round() as i32,
                    y: (neck.1 - py * wing * 1.15).round() as i32,
                },
                POINT {
                    x: (neck.0 - px * neck_w).round() as i32,
                    y: (neck.1 - py * neck_w).round() as i32,
                },
                POINT {
                    x: (ax as f32 - px * tail_w).round() as i32,
                    y: (ay as f32 - py * tail_w).round() as i32,
                },
            ];
            let lb = LOGBRUSH {
                lbStyle: BS_SOLID,
                lbColor: col,
                lbHatch: 0,
            };
            let stroke_w = if self.arrow_style == ArrowStyle::HollowTaper {
                (w / 2 + 1).clamp(2, 5) as u32
            } else {
                1
            };
            let pen = ExtCreatePen(
                (PS_GEOMETRIC | PS_SOLID | PS_JOIN_MITER) as u32,
                stroke_w,
                &lb,
                0,
                std::ptr::null(),
            );
            let brush = if self.arrow_style == ArrowStyle::SolidTaper {
                CreateSolidBrush(col)
            } else {
                std::ptr::null_mut()
            };
            let op = SelectObject(hdc, pen);
            let ob = if brush.is_null() {
                SelectObject(hdc, GetStockObject(HOLLOW_BRUSH))
            } else {
                SelectObject(hdc, brush)
            };
            Polygon(hdc, pts.as_ptr(), pts.len() as i32);
            SelectObject(hdc, ob);
            SelectObject(hdc, op);
            DeleteObject(pen);
            if !brush.is_null() {
                DeleteObject(brush);
            }
            return;
        }

        // 计算杆身起止点：实心箭头将杆身略微回缩到箭翼根部，避免粗线冲出尖端
        let retract_b = match self.arrow_style {
            ArrowStyle::Solid | ArrowStyle::DoubleSolid | ArrowStyle::DoubleDimension => head * 0.72,
            ArrowStyle::Open | ArrowStyle::DoubleOpen => (w as f32 * 0.4).min(head * 0.2),
            _ => 0.0,
        };
        let retract_a = match self.arrow_style {
            ArrowStyle::DoubleSolid | ArrowStyle::DoubleDimension => head * 0.72,
            ArrowStyle::DoubleOpen => (w as f32 * 0.4).min(head * 0.2),
            _ => 0.0,
        };
        let sa = (
            (ax as f32 + ux * retract_a).round() as i32,
            (ay as f32 + uy * retract_a).round() as i32,
        );
        let sb = (
            (bx as f32 - ux * retract_b).round() as i32,
            (by as f32 - uy * retract_b).round() as i32,
        );
        if self.line_style == LineStyle::Solid {
            let lb = LOGBRUSH {
                lbStyle: BS_SOLID,
                lbColor: col,
                lbHatch: 0,
            };
            let pen = ExtCreatePen(
                (PS_GEOMETRIC | PS_SOLID | PS_ENDCAP_ROUND | PS_JOIN_ROUND) as u32,
                w as u32,
                &lb,
                0,
                std::ptr::null(),
            );
            let old_pen = SelectObject(hdc, pen);
            MoveToEx(hdc, sa.0, sa.1, std::ptr::null_mut());
            LineTo(hdc, sb.0, sb.1);
            SelectObject(hdc, old_pen);
            DeleteObject(pen);
        } else {
            draw_styled_polyline(hdc, &[sa, sb], w, self.color, self.line_style);
        }

        let draw_solid_tip = |tip: (f32, f32), dir: (f32, f32)| {
            let base = (tip.0 - dir.0 * head, tip.1 - dir.1 * head);
            let left = (base.0 - dir.1 * wing, base.1 + dir.0 * wing);
            let right = (base.0 + dir.1 * wing, base.1 - dir.0 * wing);
            let pts = [
                POINT {
                    x: tip.0.round() as i32,
                    y: tip.1.round() as i32,
                },
                POINT {
                    x: left.0.round() as i32,
                    y: left.1.round() as i32,
                },
                POINT {
                    x: right.0.round() as i32,
                    y: right.1.round() as i32,
                },
            ];
            let brush = CreateSolidBrush(col);
            let old_brush = SelectObject(hdc, brush);
            let pen = CreatePen(PS_SOLID, 1, col);
            let old_pen = SelectObject(hdc, pen);
            Polygon(hdc, pts.as_ptr(), 3);
            SelectObject(hdc, old_pen);
            SelectObject(hdc, old_brush);
            DeleteObject(pen);
            DeleteObject(brush);
        };

        let draw_open_tip = |tip: (f32, f32), dir: (f32, f32)| {
            let base = (tip.0 - dir.0 * head * 0.88, tip.1 - dir.1 * head * 0.88);
            let left = (base.0 - dir.1 * wing, base.1 + dir.0 * wing);
            let right = (base.0 + dir.1 * wing, base.1 - dir.0 * wing);
            let lb = LOGBRUSH {
                lbStyle: BS_SOLID,
                lbColor: col,
                lbHatch: 0,
            };
            let pen = ExtCreatePen(
                (PS_GEOMETRIC | PS_SOLID | PS_ENDCAP_ROUND | PS_JOIN_ROUND) as u32,
                w.max(2) as u32,
                &lb,
                0,
                std::ptr::null(),
            );
            let old_pen = SelectObject(hdc, pen);
            let pts = [
                POINT {
                    x: left.0.round() as i32,
                    y: left.1.round() as i32,
                },
                POINT {
                    x: tip.0.round() as i32,
                    y: tip.1.round() as i32,
                },
                POINT {
                    x: right.0.round() as i32,
                    y: right.1.round() as i32,
                },
            ];
            Polyline(hdc, pts.as_ptr(), 3);
            SelectObject(hdc, old_pen);
            DeleteObject(pen);
        };

        let draw_cap_bar = |end_pt: (f32, f32)| {
            let bar_half = (head * 0.52).max(w as f32 * 2.0 + 4.0);
            let p0 = (
                (end_pt.0 + px * bar_half).round() as i32,
                (end_pt.1 + py * bar_half).round() as i32,
            );
            let p1 = (
                (end_pt.0 - px * bar_half).round() as i32,
                (end_pt.1 - py * bar_half).round() as i32,
            );
            let lb = LOGBRUSH {
                lbStyle: BS_SOLID,
                lbColor: col,
                lbHatch: 0,
            };
            let pen = ExtCreatePen(
                (PS_GEOMETRIC | PS_SOLID | PS_ENDCAP_ROUND) as u32,
                w.max(2) as u32,
                &lb,
                0,
                std::ptr::null(),
            );
            let old_pen = SelectObject(hdc, pen);
            MoveToEx(hdc, p0.0, p0.1, std::ptr::null_mut());
            LineTo(hdc, p1.0, p1.1);
            SelectObject(hdc, old_pen);
            DeleteObject(pen);
        };

        match self.arrow_style {
            ArrowStyle::PlainLine => {}
            ArrowStyle::Solid => draw_solid_tip((bx as f32, by as f32), (ux, uy)),
            ArrowStyle::DoubleSolid => {
                draw_solid_tip((bx as f32, by as f32), (ux, uy));
                draw_solid_tip((ax as f32, ay as f32), (-ux, -uy));
            }
            ArrowStyle::Open => draw_open_tip((bx as f32, by as f32), (ux, uy)),
            ArrowStyle::DoubleOpen => {
                draw_open_tip((bx as f32, by as f32), (ux, uy));
                draw_open_tip((ax as f32, ay as f32), (-ux, -uy));
            }
            ArrowStyle::Dimension => {
                draw_cap_bar((ax as f32, ay as f32));
                draw_cap_bar((bx as f32, by as f32));
            }
            ArrowStyle::DoubleDimension => {
                draw_cap_bar((ax as f32, ay as f32));
                draw_cap_bar((bx as f32, by as f32));
                draw_solid_tip((bx as f32, by as f32), (ux, uy));
                draw_solid_tip((ax as f32, ay as f32), (-ux, -uy));
            }
            ArrowStyle::HollowTaper | ArrowStyle::SolidTaper => {}
        }
    }
}

/// 围绕 `center` 顺时针旋转二维点 `angle` 弧度。
pub fn rotate_point_f(pt: (f32, f32), center: (f32, f32), angle: f32) -> (f32, f32) {
    let dx = pt.0 - center.0;
    let dy = pt.1 - center.1;
    let c = angle.cos();
    let s = angle.sin();
    (center.0 + dx * c - dy * s, center.1 + dx * s + dy * c)
}

/// 用 GDI `DrawTextW(DT_CALCRECT)` 真实测量多行中英文像素宽高（绝不误算中文宽度）。
pub fn measure_text_size(
    text: &str,
    size: i32,
    bold: bool,
    italic: bool,
    font_name: &str,
) -> (i32, i32) {
    let line_h = (size as f32 * 1.25).round().max(16.0) as i32;
    if text.is_empty() {
        return (12, line_h);
    }
    unsafe {
        let hdc = GetDC(std::ptr::null_mut());
        if hdc.is_null() {
            let cols = text.lines().map(|l| l.chars().count() as i32).max().unwrap_or(1);
            let lines = text.split('\n').count().max(1) as i32;
            return ((cols * size).max(16), lines * line_h);
        }
        let font = make_styled_font(size, bold, italic, font_name);
        let old = SelectObject(hdc, font);
        let mut max_w = 12i32;
        let mut total_h = 0i32;
        for line in text.split('\n') {
            if line.is_empty() {
                total_h += line_h;
                continue;
            }
            let wide: Vec<u16> = line.encode_utf16().collect();
            let mut r = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            DrawTextW(
                hdc,
                wide.as_ptr(),
                wide.len() as i32,
                &mut r,
                DT_CALCRECT | DT_LEFT | DT_TOP | DT_NOPREFIX,
            );
            max_w = max_w.max(r.right - r.left + if italic { size / 4 + 3 } else { 2 });
            total_h += (r.bottom - r.top).max(line_h);
        }
        SelectObject(hdc, old);
        DeleteObject(font);
        ReleaseDC(std::ptr::null_mut(), hdc);
        (max_w.max(12), total_h.max(line_h))
    }
}

/// 将字符下标（`0..=s.chars().count()`）安全转换为 UTF-8 字节下标。
pub fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

/// 在光标位置插入单个字符并前移光标。
pub fn caret_insert_char(buf: &mut String, caret: &mut usize, c: char, max_chars: usize) -> bool {
    let total = buf.chars().count();
    if total >= max_chars {
        return false;
    }
    let idx = (*caret).min(total);
    let byte = char_to_byte_idx(buf, idx);
    buf.insert(byte, c);
    *caret = idx + 1;
    true
}

/// 在光标位置插入多字符文本（自动过滤 `\r`）并同步推进光标。
pub fn caret_insert_str(buf: &mut String, caret: &mut usize, text: &str, max_chars: usize) -> bool {
    let mut changed = false;
    for c in text.chars() {
        if c == '\r' {
            continue;
        }
        if !caret_insert_char(buf, caret, c, max_chars) {
            break;
        }
        changed = true;
    }
    changed
}

/// Backspace：删除光标前一个字符。
pub fn caret_backspace(buf: &mut String, caret: &mut usize) -> bool {
    let total = buf.chars().count();
    let idx = (*caret).min(total);
    if idx == 0 {
        *caret = 0;
        return false;
    }
    let b0 = char_to_byte_idx(buf, idx - 1);
    let b1 = char_to_byte_idx(buf, idx);
    buf.drain(b0..b1);
    *caret = idx - 1;
    true
}

/// Delete：删除光标后一个字符。
pub fn caret_delete(buf: &mut String, caret: &mut usize) -> bool {
    let total = buf.chars().count();
    let idx = (*caret).min(total);
    if idx >= total {
        *caret = total;
        return false;
    }
    let b0 = char_to_byte_idx(buf, idx);
    let b1 = char_to_byte_idx(buf, idx + 1);
    buf.drain(b0..b1);
    *caret = idx;
    true
}

/// 光标左移 1 个字符。
pub fn caret_move_left(caret: &mut usize) {
    *caret = caret.saturating_sub(1);
}

/// 光标右移 1 个字符。
pub fn caret_move_right(buf: &str, caret: &mut usize) {
    let total = buf.chars().count();
    *caret = (*caret + 1).min(total);
}

/// 光标移至当前行首（`all = true` 时移至全文开头）。
pub fn caret_move_home(buf: &str, caret: &mut usize, all: bool) {
    if all {
        *caret = 0;
        return;
    }
    let chars: Vec<char> = buf.chars().collect();
    let mut idx = (*caret).min(chars.len());
    while idx > 0 && chars[idx - 1] != '\n' {
        idx -= 1;
    }
    *caret = idx;
}

/// 光标移至当前行尾（`all = true` 时移至全文末尾）。
pub fn caret_move_end(buf: &str, caret: &mut usize, all: bool) {
    let chars: Vec<char> = buf.chars().collect();
    if all {
        *caret = chars.len();
        return;
    }
    let mut idx = (*caret).min(chars.len());
    while idx < chars.len() && chars[idx] != '\n' {
        idx += 1;
    }
    *caret = idx;
}

/// 光标按行上下移动（保持当前列号，超出行长时自动贴合目标行尾）。
pub fn caret_move_vertical(buf: &str, caret: &mut usize, up: bool) {
    let chars: Vec<char> = buf.chars().collect();
    let idx = (*caret).min(chars.len());
    // 按 '\n' 拆出每行起止字符区间 [start, end)（不含换行符）
    let mut lines: Vec<(usize, usize)> = Vec::new();
    let mut start = 0usize;
    for (i, &c) in chars.iter().enumerate() {
        if c == '\n' {
            lines.push((start, i));
            start = i + 1;
        }
    }
    lines.push((start, chars.len()));

    let mut cur_row = lines.len().saturating_sub(1);
    let mut cur_col = 0usize;
    for (row, &(s, e)) in lines.iter().enumerate() {
        if idx >= s && idx <= e {
            cur_row = row;
            cur_col = idx - s;
            break;
        }
    }
    if up {
        if cur_row == 0 {
            *caret = 0;
        } else {
            let (ps, pe) = lines[cur_row - 1];
            *caret = ps + cur_col.min(pe - ps);
        }
    } else if cur_row + 1 >= lines.len() {
        *caret = chars.len();
    } else {
        let (ns, ne) = lines[cur_row + 1];
        *caret = ns + cur_col.min(ne - ns);
    }
}

/// 测量指定字符下标 `caret_char` 处的光标坐标 `(x_offset, y_offset, line_height)`。
pub fn measure_caret_offset_at(
    text: &str,
    caret_char: usize,
    size: i32,
    bold: bool,
    italic: bool,
    font_name: &str,
) -> (i32, i32, i32) {
    let line_h = (size as f32 * 1.25).round().max(16.0) as i32;
    let total = text.chars().count();
    let clamped = caret_char.min(total);
    let prefix = &text[..char_to_byte_idx(text, clamped)];
    let lines: Vec<&str> = prefix.split('\n').collect();
    let cur_line_prefix = lines.last().copied().unwrap_or("");
    let y_off = (lines.len().saturating_sub(1) as i32) * line_h;
    if cur_line_prefix.is_empty() {
        return (0, y_off, line_h);
    }
    unsafe {
        let hdc = GetDC(std::ptr::null_mut());
        if hdc.is_null() {
            return (
                cur_line_prefix.chars().count() as i32 * size / 2,
                y_off,
                line_h,
            );
        }
        let font = make_styled_font(size, bold, italic, font_name);
        let old = SelectObject(hdc, font);
        let wide: Vec<u16> = cur_line_prefix.encode_utf16().collect();
        let mut sz = SIZE { cx: 0, cy: 0 };
        GetTextExtentPoint32W(hdc, wide.as_ptr(), wide.len() as i32, &mut sz);
        SelectObject(hdc, old);
        DeleteObject(font);
        ReleaseDC(std::ptr::null_mut(), hdc);
        (sz.cx + if italic { 2 } else { 0 }, y_off, sz.cy.max(line_h))
    }
}

/// 测量正在输入的文字末行光标 `(x_offset, y_offset, line_height)`，确保 2px 闪烁光标精准贴合字尾。
#[allow(dead_code)]
pub fn measure_caret_offset(
    text: &str,
    size: i32,
    bold: bool,
    italic: bool,
    font_name: &str,
) -> (i32, i32, i32) {
    measure_caret_offset_at(text, text.chars().count(), size, bold, italic, font_name)
}

/// 根据相对文字内容原点的点击坐标 `(rel_x, rel_y)` 反推最接近的字符光标下标（支持鼠标点击精准定位光标）。
pub fn hit_test_text_caret(
    text: &str,
    rel_x: i32,
    rel_y: i32,
    size: i32,
    bold: bool,
    italic: bool,
    font_name: &str,
) -> usize {
    if text.is_empty() {
        return 0;
    }
    let line_h = (size as f32 * 1.25).round().max(16.0) as i32;
    let lines: Vec<&str> = text.split('\n').collect();
    let target_row = if rel_y <= 0 {
        0
    } else {
        ((rel_y / line_h) as usize).min(lines.len().saturating_sub(1))
    };
    let mut base_char = 0usize;
    for l in lines.iter().take(target_row) {
        base_char += l.chars().count() + 1; // +1 for '\n'
    }
    let line = lines[target_row];
    if line.is_empty() || rel_x <= 0 {
        return base_char;
    }
    let chars: Vec<char> = line.chars().collect();
    unsafe {
        let hdc = GetDC(std::ptr::null_mut());
        if hdc.is_null() {
            let approx = ((rel_x as f32 / (size.max(8) as f32 * 0.5)).round() as usize)
                .min(chars.len());
            return base_char + approx;
        }
        let font = make_styled_font(size, bold, italic, font_name);
        let old = SelectObject(hdc, font);
        let mut best_col = chars.len();
        let mut prev_w = 0i32;
        let mut prefix = String::with_capacity(line.len());
        for (i, &c) in chars.iter().enumerate() {
            prefix.push(c);
            let wide: Vec<u16> = prefix.encode_utf16().collect();
            let mut sz = SIZE { cx: 0, cy: 0 };
            GetTextExtentPoint32W(hdc, wide.as_ptr(), wide.len() as i32, &mut sz);
            let mid = (prev_w + sz.cx) / 2;
            if rel_x <= mid {
                best_col = i;
                break;
            }
            prev_w = sz.cx;
        }
        SelectObject(hdc, old);
        DeleteObject(font);
        ReleaseDC(std::ptr::null_mut(), hdc);
        base_char + best_col
    }
}

/// 计算正在编辑的文字输入框的外围屏幕矩形 `(x0, y0, x1, y1)`（绘制与点击定位共用）。
pub fn text_editing_box_rect(preview_shape: &Shape, is_empty: bool) -> (i32, i32, i32, i32) {
    let pad = if preview_shape.text_box {
        preview_shape.text_box_pad.clamp(2, 24)
    } else {
        0
    };
    let out_pad = if preview_shape.text_outline {
        preview_shape.text_outline_width.clamp(1, 6)
    } else {
        0
    };
    let size = preview_shape.width + 12;
    let display_text = if is_empty {
        clippin_core::i18n::tr("输入文字", "Type text")
    } else {
        preview_shape.text.as_str()
    };
    let (tw, th) = measure_text_size(
        display_text,
        size,
        preview_shape.bold,
        preview_shape.italic,
        &preview_shape.font_name,
    );
    let bx0 = preview_shape.a.0;
    let by0 = preview_shape.a.1;
    let bw = (tw + (pad + out_pad) * 2 + 12).max(48);
    let bh = (th + (pad + out_pad) * 2 + 4).max(size + 10);
    (bx0, by0, bx0 + bw, by0 + bh)
}

/// 带不透明度、圆角与精致细边的文本框背景（对齐 PixPin 文本框效果）。
unsafe fn draw_text_box_bg(
    hdc: HDC,
    rect: (i32, i32, i32, i32),
    bg: [u8; 3],
    opacity_pct: u8,
    radius: i32,
) {
    let w = (rect.2 - rect.0).max(2);
    let h = (rect.3 - rect.1).max(2);
    let rad = radius.clamp(0, (w.min(h) / 2).max(0));
    let alpha = ((opacity_pct.min(100) as f32 / 100.0) * 255.0).round() as u8;

    if alpha > 0 {
        if let Ok(mut dib) = Dib::new(w as u32, h as u32) {
            let stride = dib.stride;
            let bits = dib.bits_mut();
            let r_f = rad as f32;
            let premul_r = ((bg[0] as u32 * alpha as u32) / 255) as u8;
            let premul_g = ((bg[1] as u32 * alpha as u32) / 255) as u8;
            let premul_b = ((bg[2] as u32 * alpha as u32) / 255) as u8;
            for y in 0..h {
                let row = y as usize * stride;
                for x in 0..w {
                    let inside = if rad <= 0 {
                        true
                    } else {
                        let dx = if x < rad {
                            (rad - x) as f32 - 0.5
                        } else if x >= w - rad {
                            (x - (w - rad)) as f32 + 0.5
                        } else {
                            0.0
                        };
                        let dy = if y < rad {
                            (rad - y) as f32 - 0.5
                        } else if y >= h - rad {
                            (y - (h - rad)) as f32 + 0.5
                        } else {
                            0.0
                        };
                        dx * dx + dy * dy <= r_f * r_f
                    };
                    if inside {
                        let o = row + x as usize * 4;
                        bits[o] = premul_b;
                        bits[o + 1] = premul_g;
                        bits[o + 2] = premul_r;
                        bits[o + 3] = alpha;
                    }
                }
            }
            let blend = BLENDFUNCTION {
                BlendOp: 0,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            AlphaBlend(hdc, rect.0, rect.1, w, h, dib.dc, 0, 0, w, h, blend);
        }
    }

    // 文本框清晰细边（亮底用深炭灰边，深底用浅灰边）
    let lum = bg[0] as u32 * 3 + bg[1] as u32 * 6 + bg[2] as u32;
    let border = if lum > 1400 {
        [0x1E, 0x24, 0x2E]
    } else {
        [0xE2, 0xE8, 0xF0]
    };
    let pen = CreatePen(PS_SOLID, 1, colorref(border));
    let op = SelectObject(hdc, pen);
    let ob = SelectObject(hdc, GetStockObject(HOLLOW_BRUSH));
    if rad > 0 {
        RoundRect(hdc, rect.0, rect.1, rect.2, rect.3, rad * 2, rad * 2);
    } else {
        Rectangle(hdc, rect.0, rect.1, rect.2, rect.3);
    }
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    DeleteObject(pen);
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
    make_styled_font(height, true, false, "Microsoft YaHei UI")
}

fn make_styled_font(
    height: i32,
    bold: bool,
    italic: bool,
    font_name: &str,
) -> windows_sys::Win32::Graphics::Gdi::HFONT {
    let face_name = if font_name.trim().is_empty() {
        "Microsoft YaHei UI"
    } else {
        font_name.trim()
    };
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

/// 实时文字输入预览（完整渲染文本框、描边、字体、加粗、斜体、编辑虚线框与 2px 闪烁光标）。
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_text_editing_preview(
    hdc: HDC,
    preview_shape: &Shape,
    is_empty: bool,
    caret_visible: bool,
    caret_char: usize,
) {
    let pad = if preview_shape.text_box {
        preview_shape.text_box_pad.clamp(2, 24)
    } else {
        0
    };
    let out_pad = if preview_shape.text_outline {
        preview_shape.text_outline_width.clamp(1, 6)
    } else {
        0
    };
    let size = preview_shape.width + 12;
    let display_text = if is_empty {
        clippin_core::i18n::tr("输入文字", "Type text")
    } else {
        preview_shape.text.as_str()
    };
    let (bx0, by0, bx1, by1) = text_editing_box_rect(preview_shape, is_empty);
    let bw = bx1 - bx0;
    let bh = by1 - by0;

    if is_empty {
        if preview_shape.text_box {
            draw_text_box_bg(
                hdc,
                (bx0, by0, bx0 + bw, by0 + bh),
                preview_shape.text_box_bg,
                preview_shape.text_box_opacity,
                preview_shape.text_box_radius,
            );
        }
        let font = make_styled_font(
            size,
            preview_shape.bold,
            preview_shape.italic,
            &preview_shape.font_name,
        );
        let old_font = SelectObject(hdc, font);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, colorref([148, 163, 184]));
        let wide: Vec<u16> = display_text.encode_utf16().collect();
        let mut r = RECT {
            left: bx0 + pad + out_pad + 2,
            top: by0 + pad + out_pad,
            right: bx0 + bw,
            bottom: by0 + bh,
        };
        DrawTextW(
            hdc,
            wide.as_ptr(),
            wide.len() as i32,
            &mut r,
            DT_LEFT | DT_TOP | DT_NOPREFIX | DT_NOCLIP,
        );
        SelectObject(hdc, old_font);
        DeleteObject(font);
    } else {
        preview_shape.draw(hdc, (0, 0), &|_, _| [0, 0, 0]);
    }

    // 清晰虚线编辑外框（方便定位正在输入的文本块）
    let pen = CreatePen(PS_DASH, 1, colorref([0x15, 0x5B, 0xD7]));
    let op = SelectObject(hdc, pen);
    let ob = SelectObject(hdc, GetStockObject(HOLLOW_BRUSH));
    Rectangle(hdc, bx0 - 2, by0 - 2, bx0 + bw + 2, by0 + bh + 2);
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    DeleteObject(pen);

    // 醒目 2px 闪烁插入光标（带 1px 反色描边，亮底/暗底/彩色底一律清晰可见）
    if caret_visible {
        let (cx_off, cy_off, lh) = if is_empty {
            (0, 0, (size as f32 * 1.2).round() as i32)
        } else {
            measure_caret_offset_at(
                &preview_shape.text,
                caret_char,
                size,
                preview_shape.bold,
                preview_shape.italic,
                &preview_shape.font_name,
            )
        };
        let cx = bx0 + pad + out_pad + cx_off + 2;
        let cy0 = by0 + pad + out_pad + cy_off + 1;
        let cy1 = cy0 + lh.max(14) - 2;
        let lum = preview_shape.color[0] as u32 * 3
            + preview_shape.color[1] as u32 * 6
            + preview_shape.color[2] as u32;
        let (outer, inner) = if lum > 1600 {
            ([255, 255, 255], [0x11, 0x18, 0x27])
        } else {
            ([255, 255, 255], [0x15, 0x5B, 0xD7])
        };
        let halo = CreatePen(PS_SOLID, 4, colorref(outer));
        let oh = SelectObject(hdc, halo);
        MoveToEx(hdc, cx, cy0, std::ptr::null_mut());
        LineTo(hdc, cx, cy1);
        SelectObject(hdc, oh);
        DeleteObject(halo);

        let caret = CreatePen(PS_SOLID, 2, colorref(inner));
        let oc = SelectObject(hdc, caret);
        MoveToEx(hdc, cx, cy0, std::ptr::null_mut());
        LineTo(hdc, cx, cy1);
        SelectObject(hdc, oc);
        DeleteObject(caret);
    }
}

/// 实时文字输入预览（兼容旧签名）。
#[allow(dead_code, clippy::too_many_arguments)]
pub fn label_styled(
    hdc: HDC,
    x: i32,
    y: i32,
    text: &str,
    size: i32,
    color: [u8; 3],
    bold: bool,
    italic: bool,
    font_name: &str,
) {
    unsafe {
        let font = make_styled_font(size, bold, italic, font_name);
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
        assert_eq!(rect.hit_handle((150, 140), 8), ShapeHandle::None);
        assert_eq!(rect.hit_handle((125, 100), 8), ShapeHandle::Body);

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

    #[test]
    fn shape_rotation_and_corner_scaling_work() {
        let mut rect = Shape::new(Tool::Rect, (100, 100), [0x15, 0x5B, 0xD7], 3);
        rect.b = (200, 160);
        let rh = rect.rotate_handle_pos().expect("矩形支持旋转柄");
        assert_eq!(rect.hit_handle(rh, 8), ShapeHandle::Rotate);
        // 拖到中心右侧（90°），按住 Shift 吸附应精准落到 PI/2
        rect.apply_drag_ext(ShapeHandle::Rotate, 0, 0, (240, 130), true);
        assert!(
            (rect.angle - std::f32::consts::FRAC_PI_2).abs() < 0.02,
            "90° 吸附失败: {}",
            rect.angle
        );

        // 文字角点缩放应改变字号并保持中心附近
        let mut txt = Shape::new(Tool::Text, (100, 100), [0, 0, 0], 6);
        txt.text = "测试文字".to_owned();
        txt.sync_text_bounds();
        let w0 = txt.width;
        txt.apply_drag_ext(ShapeHandle::BottomRight, 0, 0, (txt.b.0 + 40, txt.b.1 + 30), false);
        assert!(txt.width > w0, "拖大文字角点应放大字号: {} -> {}", w0, txt.width);

        // 序号角点缩放应改变圆半径
        let mut num = Shape::new(Tool::Number, (120, 120), [0xD6, 0x47, 0x50], 4);
        num.text = "1".to_owned();
        let nw0 = num.width;
        num.apply_drag_ext(ShapeHandle::BottomRight, 0, 0, (150, 150), false);
        assert!(num.width > nw0);

        // 贴纸角点缩放应改变 scale 倍率
        let mut st = sticker(120, 120);
        st.apply_drag_ext(ShapeHandle::BottomRight, 0, 0, (220, 220), false);
        assert!(st.scale > 1.0);
        assert_eq!(ArrowStyle::ALL.len(), 9);
        assert!(ArrowStyle::ALL.contains(&ArrowStyle::PlainLine));
        assert!(ArrowStyle::ALL.contains(&ArrowStyle::HollowTaper));
    }

    #[test]
    fn text_measurement_handles_cjk_and_multiline_without_clipping() {
        let (w1, h1) = measure_text_size("是的啊", 24, true, false, "Microsoft YaHei UI");
        let (w2, h2) = measure_text_size("是的啊\n第二行更长一些", 24, true, false, "Microsoft YaHei UI");
        assert!(w1 >= 40, "中文测量宽度过窄: {w1}");
        assert!(w2 > w1, "长行宽度应大于短行: {w2} vs {w1}");
        assert!(h2 >= h1 * 2 - 4, "两行高度应约为单行两倍: {h2} vs {h1}");
        let (cx, cy, lh) = measure_caret_offset("第一行\n是的啊", 24, true, false, "Microsoft YaHei UI");
        assert!(cx >= 40 && cy > 0 && lh >= 20, "光标位置异常: ({cx},{cy},{lh})");
    }

    #[test]
    fn text_caret_navigation_and_middle_editing_work() {
        let mut buf = "你好世界\nabc".to_owned();
        let mut caret = buf.chars().count(); // 8 (行2末尾)
        caret_move_left(&mut caret);
        assert_eq!(caret, 7); // ab|c
        caret_insert_char(&mut buf, &mut caret, 'X', 400);
        assert_eq!(buf, "你好世界\nabXc");
        assert_eq!(caret, 8); // abX|c
        caret_backspace(&mut buf, &mut caret);
        assert_eq!(buf, "你好世界\nabc");
        assert_eq!(caret, 7); // ab|c
        caret_delete(&mut buf, &mut caret);
        assert_eq!(buf, "你好世界\nab");
        assert_eq!(caret, 7);

        // 上下方向键跨行移动并保留列号
        caret_move_vertical(&buf, &mut caret, true);
        assert_eq!(caret, 2); // 你好|世界
        caret_insert_str(&mut buf, &mut caret, "中", 400);
        assert_eq!(buf, "你好中世界\nab");
        assert_eq!(caret, 3);

        caret_move_home(&buf, &mut caret, false);
        assert_eq!(caret, 0);
        caret_move_end(&buf, &mut caret, false);
        assert_eq!(caret, 5); // 你好中世界|
        caret_move_vertical(&buf, &mut caret, false);
        assert_eq!(caret, 8); // 下一行只有 2 个字符，自动贴合行尾

        // 中间光标像素偏移应小于行尾偏移
        let (x_mid, y_mid, _) = measure_caret_offset_at(&buf, 2, 24, true, false, "Microsoft YaHei UI");
        let (x_end, y_end, _) = measure_caret_offset_at(&buf, 5, 24, true, false, "Microsoft YaHei UI");
        assert!(x_mid > 0 && x_mid < x_end && y_mid == 0 && y_end == 0);
    }

    #[test]
    fn hollow_shapes_hit_only_border_and_not_empty_interior() {
        let mut r = Shape::new(Tool::Rect, (100, 100), PALETTE[0], 3);
        r.b = (300, 260);
        r.filled = false;
        assert_eq!(r.hit_handle((200, 180), 8), ShapeHandle::None, "空心矩形内部不应触发拖动");
        assert_eq!(r.hit_handle((100, 180), 8), ShapeHandle::Left, "左中控制点应命中");
        assert_eq!(r.hit_handle((150, 100), 8), ShapeHandle::Body, "空心矩形边框应可拖动");

        r.filled = true;
        assert_eq!(r.hit_handle((200, 180), 8), ShapeHandle::Body, "实心矩形内部可拖动");

        let mut e = Shape::new(Tool::Ellipse, (100, 100), PALETTE[0], 3);
        e.b = (300, 260);
        e.filled = false;
        assert_eq!(e.hit_handle((200, 180), 8), ShapeHandle::None, "空心椭圆内部不应触发拖动");
        assert_eq!(e.hit_handle((200, 100), 8), ShapeHandle::Top, "椭圆上控制点应命中");

        let mut p = Shape::new(Tool::Pen, (100, 100), PALETTE[0], 3);
        p.points = vec![(100, 100), (300, 300)];
        assert_eq!(p.hit_handle((100, 300), 8), ShapeHandle::None, "画笔空角落不应触发拖动");
        assert_eq!(p.hit_handle((200, 200), 8), ShapeHandle::Body, "画笔路径本身应可拖动");
    }
}
