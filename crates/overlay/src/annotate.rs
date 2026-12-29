//! 覆盖层标注：矩形、椭圆、箭头、画笔、高亮、马赛克、文字、序号。
//!
//! 只存「屏幕坐标」的图元列表，画的时候减掉窗口原点。
//! 马赛克要从画布取像素，所以 draw 收一个采样闭包。

use myco_capture::dib::Dib;
use windows_sys::Win32::Foundation::{COLORREF, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    AlphaBlend, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, Ellipse,
    GetStockObject, LineTo, MoveToEx, Polygon, Polyline, Rectangle, SelectObject, SetBkMode,
    SetTextColor, TextOutW, AC_SRC_ALPHA, BLENDFUNCTION, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DT_CENTER, DT_LEFT, DT_TOP, DT_WORDBREAK, FW_BOLD, HDC,
    HOLLOW_BRUSH, OUT_DEFAULT_PRECIS, PS_SOLID, TRANSPARENT,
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
}

impl Tool {
    pub const ALL: [Tool; 11] = [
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
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tool::Move => "移动选区",
            Tool::Rect => "矩形",
            Tool::Ellipse => "椭圆",
            Tool::Arrow => "箭头",
            Tool::Pen => "画笔",
            Tool::Highlight => "高亮",
            Tool::Mosaic => "马赛克",
            Tool::Text => "文字",
            Tool::Number => "序号",
            Tool::Picker => "取色",
            Tool::Sticker => "表情贴纸",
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

/// 调色板（参考图顺序）：红、橙、绿、蓝、灰；默认选蓝。
pub const PALETTE: [[u8; 3]; 5] = [
    [0xD6, 0x47, 0x50],
    [0xEF, 0xA9, 0x3F],
    [0x27, 0x96, 0x6B],
    [0x15, 0x5B, 0xD7],
    [0x62, 0x6B, 0x7C],
];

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
            // 取色器不留痕
            Tool::Picker | Tool::Move => {}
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
        if let Ok(src) = myco_capture::dib::Dib::new(s.w.max(1), s.h.max(1)) {
            let mut premul = (*s.bgra).clone();
            myco_capture::dib::premultiply(&mut premul);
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
        let pen = CreatePen(PS_SOLID, self.width, colorref(self.color));
        let old_pen = SelectObject(hdc, pen);
        let old_brush = SelectObject(hdc, GetStockObject(HOLLOW_BRUSH));
        let (x0, y0, x1, y1) = (self.a.0.min(self.b.0), self.a.1.min(self.b.1), self.a.0.max(self.b.0), self.a.1.max(self.b.1));
        if self.tool == Tool::Rect {
            Rectangle(hdc, x0 - offset.0, y0 - offset.1, x1 - offset.0, y1 - offset.1);
        } else {
            Ellipse(hdc, x0 - offset.0, y0 - offset.1, x1 - offset.0, y1 - offset.1);
        }
        SelectObject(hdc, old_brush);
        SelectObject(hdc, old_pen);
        DeleteObject(pen);
    }

    unsafe fn draw_pen(&self, hdc: HDC, offset: (i32, i32)) {
        let pen = CreatePen(PS_SOLID, self.width, colorref(self.color));
        let old_pen = SelectObject(hdc, pen);
        let pts: Vec<POINT> = self
            .points
            .iter()
            .map(|&(x, y)| POINT {
                x: x - offset.0,
                y: y - offset.1,
            })
            .collect();
        if pts.len() >= 2 {
            Polyline(hdc, pts.as_ptr(), pts.len() as i32);
        }
        SelectObject(hdc, old_pen);
        DeleteObject(pen);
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
        let (x0, y0, x1, y1) = (
            self.a.0.min(self.b.0),
            self.a.1.min(self.b.1),
            self.a.0.max(self.b.0),
            self.a.1.max(self.b.1),
        );
        let block = (self.width * 4).clamp(8, 24);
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
                Rectangle(hdc, x - offset.0, y - offset.1, x - offset.0 + w, y - offset.1 + h);
                SelectObject(hdc, old_pen);
                DeleteObject(pen);
                SelectObject(hdc, old);
                DeleteObject(brush);
                x += block;
            }
            y += block;
        }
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
        let font = make_font(self.width + 12);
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

    /// 序号：实心圆 + 白字，方便讲步骤。
    unsafe fn draw_number(&self, hdc: HDC, offset: (i32, i32)) {
        let r = (self.width + 10).clamp(12, 22);
        let (cx, cy) = (self.a.0 - offset.0, self.a.1 - offset.1);
        let brush = CreateSolidBrush(colorref(self.color));
        let old_brush = SelectObject(hdc, brush);
        let pen = CreatePen(PS_SOLID, 1, colorref([255, 255, 255]));
        let old_pen = SelectObject(hdc, pen);
        Ellipse(hdc, cx - r, cy - r, cx + r, cy + r);
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
        DeleteObject(pen);
        DeleteObject(brush);

        let font = make_font((r as f32 * 1.15) as i32);
        let old_font = SelectObject(hdc, font);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, 0x00FF_FFFF);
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
        let pen = CreatePen(PS_SOLID, self.width, colorref(self.color));
        let old_pen = SelectObject(hdc, pen);
        MoveToEx(hdc, ax, ay, std::ptr::null_mut());
        LineTo(hdc, bx, by);
        SelectObject(hdc, old_pen);
        DeleteObject(pen);

        let dx = (bx - ax) as f32;
        let dy = (by - ay) as f32;
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1.0 {
            return;
        }
        let (ux, uy) = (dx / len, dy / len);
        let head = (self.width as f32 * 4.0).clamp(10.0, 26.0);
        let wing = head * 0.45;
        let tip = (bx as f32, by as f32);
        let base = (tip.0 - ux * head, tip.1 - uy * head);
        let left = (base.0 - uy * wing, base.1 + ux * wing);
        let right = (base.0 + uy * wing, base.1 - ux * wing);
        let pts = [
            POINT { x: tip.0 as i32, y: tip.1 as i32 },
            POINT { x: left.0 as i32, y: left.1 as i32 },
            POINT { x: right.0 as i32, y: right.1 as i32 },
        ];
        let brush = CreateSolidBrush(colorref(self.color));
        let old_brush = SelectObject(hdc, brush);
        Polygon(hdc, pts.as_ptr(), 3);
        SelectObject(hdc, old_brush);
        DeleteObject(brush);
    }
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
    unsafe {
        CreateFontW(
            -height.max(8),
            0,
            0,
            0,
            FW_BOLD as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            DEFAULT_PITCH as u32,
            std::ptr::null(),
        )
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

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(Tool::ALL.len(), 11);
        assert!(Tool::ALL.contains(&Tool::Sticker));
        assert_eq!(Tool::Sticker.label(), "表情贴纸");
    }
}
