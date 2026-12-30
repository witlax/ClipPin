//! 截图覆盖层自定义 HSV 拾色器与二级工具栏矢量预览绘制（对齐 PixPin 视觉细节）：
//! - 2D 饱和度-明度渐进面板 + 水平彩虹色相滑轨 + 彩虹边框当前色块；
//! - 实线/虚线/点线、实心/折线/双向箭头、空心/圆角/实心矩形与椭圆、实心/空心序号的纯矢量微缩预览。

use crate::annotate::{colorref, ArrowStyle, LineStyle};
use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::Graphics::Gdi::{
    CreatePen, CreateSolidBrush, DeleteObject, Ellipse, GetStockObject, LineTo, MoveToEx, Polygon,
    Rectangle, RoundRect, SelectObject, HDC, HOLLOW_BRUSH, PS_SOLID,
};

pub type Rect = (i32, i32, i32, i32);

/// HSV (h: 0..360, s: 0..1, v: 0..1) → sRGB `[r, g, b]`。
pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [u8; 3] {
    let h = h.rem_euclid(360.0);
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    [
        ((r + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

/// sRGB `[r, g, b]` → HSV `(h: 0..360, s: 0..1, v: 0..1)`。
pub fn rgb_to_hsv(rgb: [u8; 3]) -> (f32, f32, f32) {
    let r = rgb[0] as f32 / 255.0;
    let g = rgb[1] as f32 / 255.0;
    let b = rgb[2] as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let h = if delta < 1e-6 {
        0.0
    } else if (max - r).abs() < 1e-6 {
        60.0 * (((g - b) / delta).rem_euclid(6.0))
    } else if (max - g).abs() < 1e-6 {
        60.0 * (((b - r) / delta) + 2.0)
    } else {
        60.0 * (((r - g) / delta) + 4.0)
    };
    let s = if max < 1e-6 { 0.0 } else { delta / max };
    (h.rem_euclid(360.0), s, max)
}

/// 在后备 BGRA 缓冲区直接绘制 2D 饱和度-明度渐变正方形与圆形准星。
#[allow(clippy::too_many_arguments)]
pub fn draw_sv_square(
    bits: &mut [u8],
    stride: usize,
    canvas_w: i32,
    canvas_h: i32,
    rect: Rect,
    h: f32,
    s: f32,
    v: f32,
) {
    let (x0, y0, x1, y1) = (
        rect.0.max(0),
        rect.1.max(0),
        rect.2.min(canvas_w),
        rect.3.min(canvas_h),
    );
    let rw = (rect.2 - rect.0).max(1) as f32;
    let rh = (rect.3 - rect.1).max(1) as f32;
    let pure = hsv_to_rgb(h, 1.0, 1.0);
    let (pr, pg, pb) = (pure[0] as f32, pure[1] as f32, pure[2] as f32);

    for y in y0..y1 {
        let vy = 1.0 - ((y - rect.1) as f32 / (rh - 1.0).max(1.0)).clamp(0.0, 1.0);
        let row = y as usize * stride;
        for x in x0..x1 {
            let sx = ((x - rect.0) as f32 / (rw - 1.0).max(1.0)).clamp(0.0, 1.0);
            let r = ((255.0 + (pr - 255.0) * sx) * vy).round().clamp(0.0, 255.0) as u8;
            let g = ((255.0 + (pg - 255.0) * sx) * vy).round().clamp(0.0, 255.0) as u8;
            let b = ((255.0 + (pb - 255.0) * sx) * vy).round().clamp(0.0, 255.0) as u8;
            let o = row + x as usize * 4;
            if o + 3 < bits.len() {
                bits[o] = b;
                bits[o + 1] = g;
                bits[o + 2] = r;
                bits[o + 3] = 255;
            }
        }
    }

    // 圆形选中准星（深色外圈 + 白色实环）
    let kx = rect.0 + (s.clamp(0.0, 1.0) * (rw - 1.0)).round() as i32;
    let ky = rect.1 + ((1.0 - v.clamp(0.0, 1.0)) * (rh - 1.0)).round() as i32;
    draw_ring_px(bits, stride, canvas_w, canvas_h, kx, ky, 7.0, 5.5, [28, 32, 40]);
    draw_ring_px(bits, stride, canvas_w, canvas_h, kx, ky, 6.0, 3.8, [255, 255, 255]);
}

/// 在后备 BGRA 缓冲区直接绘制水平彩虹色相滑轨与圆形滑块。
pub fn draw_hue_bar(
    bits: &mut [u8],
    stride: usize,
    canvas_w: i32,
    canvas_h: i32,
    rect: Rect,
    h: f32,
) {
    let rw = (rect.2 - rect.0).max(1) as f32;
    let rh = (rect.3 - rect.1).max(1);
    let rad = (rh / 2).max(2);
    let (x0, y0, x1, y1) = (
        rect.0.max(0),
        rect.1.max(0),
        rect.2.min(canvas_w),
        rect.3.min(canvas_h),
    );
    for y in y0..y1 {
        let row = y as usize * stride;
        for x in x0..x1 {
            // 胶囊圆角裁剪
            let dx = if x < rect.0 + rad {
                rect.0 + rad - x
            } else if x > rect.2 - 1 - rad {
                x - (rect.2 - 1 - rad)
            } else {
                0
            };
            let dy = (y - (rect.1 + rh / 2)).abs();
            if dx > 0 && dx * dx + dy * dy > rad * rad {
                continue;
            }
            let hue = ((x - rect.0) as f32 / (rw - 1.0).max(1.0)).clamp(0.0, 1.0) * 360.0;
            let rgb = hsv_to_rgb(hue, 1.0, 1.0);
            let o = row + x as usize * 4;
            if o + 3 < bits.len() {
                bits[o] = rgb[2];
                bits[o + 1] = rgb[1];
                bits[o + 2] = rgb[0];
                bits[o + 3] = 255;
            }
        }
    }
    let kx = rect.0 + ((h.rem_euclid(360.0) / 360.0) * (rw - 1.0)).round() as i32;
    let ky = (rect.1 + rect.3) / 2;
    let cur = hsv_to_rgb(h, 1.0, 1.0);
    draw_filled_circle_px(bits, stride, canvas_w, canvas_h, kx, ky, 7.5, [180, 188, 200]);
    draw_filled_circle_px(bits, stride, canvas_w, canvas_h, kx, ky, 6.5, [255, 255, 255]);
    draw_filled_circle_px(bits, stride, canvas_w, canvas_h, kx, ky, 4.2, cur);
}

/// 在二级栏绘制彩虹外框 + 当前色内填的圆形/圆角矩形拾色器按钮（对齐 PixPin）。
pub fn draw_rainbow_swatch(
    bits: &mut [u8],
    stride: usize,
    canvas_w: i32,
    canvas_h: i32,
    rect: Rect,
    current_rgb: [u8; 3],
) {
    let cx = (rect.0 + rect.2) as f32 * 0.5;
    let cy = (rect.1 + rect.3) as f32 * 0.5;
    let outer_r = ((rect.2 - rect.0).min(rect.3 - rect.1) as f32 * 0.5).max(4.0);
    let inner_r = (outer_r - 2.6).max(2.0);
    let fill_r = (inner_r - 1.4).max(1.5);
    let (x0, y0, x1, y1) = (
        rect.0.max(0),
        rect.1.max(0),
        rect.2.min(canvas_w),
        rect.3.min(canvas_h),
    );
    for y in y0..y1 {
        let dy = y as f32 + 0.5 - cy;
        let row = y as usize * stride;
        for x in x0..x1 {
            let dx = x as f32 + 0.5 - cx;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist > outer_r {
                continue;
            }
            let rgb = if dist <= fill_r {
                current_rgb
            } else if dist <= inner_r {
                [255, 255, 255]
            } else {
                let angle = dy.atan2(dx).to_degrees().rem_euclid(360.0);
                hsv_to_rgb(angle, 0.92, 0.96)
            };
            let o = row + x as usize * 4;
            if o + 3 < bits.len() {
                bits[o] = rgb[2];
                bits[o + 1] = rgb[1];
                bits[o + 2] = rgb[0];
                bits[o + 3] = 255;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_ring_px(
    bits: &mut [u8],
    stride: usize,
    cw: i32,
    ch: i32,
    cx: i32,
    cy: i32,
    r_out: f32,
    r_in: f32,
    rgb: [u8; 3],
) {
    let ir = r_out.ceil() as i32 + 1;
    for y in (cy - ir).max(0)..=(cy + ir).min(ch - 1) {
        let dy = (y - cy) as f32;
        let row = y as usize * stride;
        for x in (cx - ir).max(0)..=(cx + ir).min(cw - 1) {
            let dx = (x - cx) as f32;
            let d = (dx * dx + dy * dy).sqrt();
            if d >= r_in && d <= r_out {
                let o = row + x as usize * 4;
                if o + 3 < bits.len() {
                    bits[o] = rgb[2];
                    bits[o + 1] = rgb[1];
                    bits[o + 2] = rgb[0];
                    bits[o + 3] = 255;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_filled_circle_px(
    bits: &mut [u8],
    stride: usize,
    cw: i32,
    ch: i32,
    cx: i32,
    cy: i32,
    r: f32,
    rgb: [u8; 3],
) {
    let ir = r.ceil() as i32 + 1;
    for y in (cy - ir).max(0)..=(cy + ir).min(ch - 1) {
        let dy = (y - cy) as f32;
        let row = y as usize * stride;
        for x in (cx - ir).max(0)..=(cx + ir).min(cw - 1) {
            let dx = (x - cx) as f32;
            if dx * dx + dy * dy <= r * r {
                let o = row + x as usize * 4;
                if o + 3 < bits.len() {
                    bits[o] = rgb[2];
                    bits[o + 1] = rgb[1];
                    bits[o + 2] = rgb[0];
                    bits[o + 3] = 255;
                }
            }
        }
    }
}

/// 次级工具栏与下拉选框里的矢量图形微缩预览类型。
#[derive(Debug, Clone, Copy)]
pub enum GraphicKind {
    Line(LineStyle),
    Arrow(ArrowStyle),
    RectPreview { filled: bool, rounded: bool },
    EllipsePreview { filled: bool },
    NumberPreview { hollow: bool },
    RainbowSwatch([u8; 3]),
}

pub struct GraphicDraw {
    pub rect: Rect,
    pub kind: GraphicKind,
    pub rgb: [u8; 3],
}

/// 用 GDI 在工具栏按钮或下拉菜单项中绘制精致的线型/箭头/形状矢量预览。
pub unsafe fn draw_graphic(hdc: HDC, item: &GraphicDraw) {
    let r = item.rect;
    let cy = (r.1 + r.3) / 2;
    let cx = (r.0 + r.2) / 2;
    let col = colorref(item.rgb);
    let mut old_pt = POINT { x: 0, y: 0 };

    match item.kind {
        GraphicKind::RainbowSwatch(_) => {}
        GraphicKind::Line(style) => {
            let pen = CreatePen(PS_SOLID, 2, col);
            let op = SelectObject(hdc, pen);
            let x0 = r.0 + 4;
            let x1 = r.2 - 4;
            match style {
                LineStyle::Solid => {
                    MoveToEx(hdc, x0, cy, &mut old_pt);
                    LineTo(hdc, x1, cy);
                }
                LineStyle::Dashed => {
                    let mut x = x0;
                    while x < x1 {
                        let nx = (x + 6).min(x1);
                        MoveToEx(hdc, x, cy, &mut old_pt);
                        LineTo(hdc, nx, cy);
                        x += 10;
                    }
                }
                LineStyle::Dotted => {
                    let mut x = x0;
                    while x < x1 {
                        let nx = (x + 2).min(x1);
                        MoveToEx(hdc, x, cy, &mut old_pt);
                        LineTo(hdc, nx, cy);
                        x += 5;
                    }
                }
            }
            SelectObject(hdc, op);
            DeleteObject(pen);
        }
        GraphicKind::Arrow(style) => {
            let pen = CreatePen(PS_SOLID, 2, col);
            let brush = CreateSolidBrush(col);
            let op = SelectObject(hdc, pen);
            let ob = SelectObject(hdc, brush);
            let x0 = r.0 + 6;
            let x1 = r.2 - 6;
            let hs = 5;
            match style {
                ArrowStyle::PlainLine => {
                    MoveToEx(hdc, x0, cy, &mut old_pt);
                    LineTo(hdc, x1, cy);
                }
                ArrowStyle::Solid => {
                    MoveToEx(hdc, x0, cy, &mut old_pt);
                    LineTo(hdc, x1 - hs + 1, cy);
                    let pts = [
                        POINT { x: x1, y: cy },
                        POINT { x: x1 - hs - 1, y: cy - hs + 1 },
                        POINT { x: x1 - hs - 1, y: cy + hs - 1 },
                    ];
                    Polygon(hdc, pts.as_ptr(), 3);
                }
                ArrowStyle::DoubleSolid => {
                    MoveToEx(hdc, x0 + hs - 1, cy, &mut old_pt);
                    LineTo(hdc, x1 - hs + 1, cy);
                    let right = [
                        POINT { x: x1, y: cy },
                        POINT { x: x1 - hs - 1, y: cy - hs + 1 },
                        POINT { x: x1 - hs - 1, y: cy + hs - 1 },
                    ];
                    let left = [
                        POINT { x: x0, y: cy },
                        POINT { x: x0 + hs + 1, y: cy - hs + 1 },
                        POINT { x: x0 + hs + 1, y: cy + hs - 1 },
                    ];
                    Polygon(hdc, right.as_ptr(), 3);
                    Polygon(hdc, left.as_ptr(), 3);
                }
                ArrowStyle::Open => {
                    MoveToEx(hdc, x0, cy, &mut old_pt);
                    LineTo(hdc, x1 - 1, cy);
                    MoveToEx(hdc, x1 - hs, cy - hs + 1, &mut old_pt);
                    LineTo(hdc, x1, cy);
                    LineTo(hdc, x1 - hs, cy + hs - 1);
                }
                ArrowStyle::DoubleOpen => {
                    MoveToEx(hdc, x0 + 1, cy, &mut old_pt);
                    LineTo(hdc, x1 - 1, cy);
                    MoveToEx(hdc, x1 - hs, cy - hs + 1, &mut old_pt);
                    LineTo(hdc, x1, cy);
                    LineTo(hdc, x1 - hs, cy + hs - 1);
                    MoveToEx(hdc, x0 + hs, cy - hs + 1, &mut old_pt);
                    LineTo(hdc, x0, cy);
                    LineTo(hdc, x0 + hs, cy + hs - 1);
                }
                ArrowStyle::HollowTaper => {
                    let pts = [
                        POINT { x: x0, y: cy - 1 },
                        POINT { x: x1 - hs - 1, y: cy - 2 },
                        POINT { x: x1 - hs - 1, y: cy - hs },
                        POINT { x: x1, y: cy },
                        POINT { x: x1 - hs - 1, y: cy + hs },
                        POINT { x: x1 - hs - 1, y: cy + 2 },
                        POINT { x: x0, y: cy + 1 },
                    ];
                    SelectObject(hdc, GetStockObject(HOLLOW_BRUSH));
                    Polygon(hdc, pts.as_ptr(), pts.len() as i32);
                }
                ArrowStyle::SolidTaper => {
                    let pts = [
                        POINT { x: x0, y: cy },
                        POINT { x: x1 - hs - 1, y: cy - 2 },
                        POINT { x: x1 - hs - 1, y: cy - hs },
                        POINT { x: x1, y: cy },
                        POINT { x: x1 - hs - 1, y: cy + hs },
                        POINT { x: x1 - hs - 1, y: cy + 2 },
                    ];
                    Polygon(hdc, pts.as_ptr(), pts.len() as i32);
                }
                ArrowStyle::Dimension => {
                    MoveToEx(hdc, x0, cy, &mut old_pt);
                    LineTo(hdc, x1, cy);
                    MoveToEx(hdc, x0, cy - hs, &mut old_pt);
                    LineTo(hdc, x0, cy + hs + 1);
                    MoveToEx(hdc, x1, cy - hs, &mut old_pt);
                    LineTo(hdc, x1, cy + hs + 1);
                }
                ArrowStyle::DoubleDimension => {
                    MoveToEx(hdc, x0 + hs - 1, cy, &mut old_pt);
                    LineTo(hdc, x1 - hs + 1, cy);
                    MoveToEx(hdc, x0, cy - hs, &mut old_pt);
                    LineTo(hdc, x0, cy + hs + 1);
                    MoveToEx(hdc, x1, cy - hs, &mut old_pt);
                    LineTo(hdc, x1, cy + hs + 1);
                    let right = [
                        POINT { x: x1 - 1, y: cy },
                        POINT { x: x1 - hs - 1, y: cy - hs + 1 },
                        POINT { x: x1 - hs - 1, y: cy + hs - 1 },
                    ];
                    let left = [
                        POINT { x: x0 + 1, y: cy },
                        POINT { x: x0 + hs + 1, y: cy - hs + 1 },
                        POINT { x: x0 + hs + 1, y: cy + hs - 1 },
                    ];
                    Polygon(hdc, right.as_ptr(), 3);
                    Polygon(hdc, left.as_ptr(), 3);
                }
            }
            SelectObject(hdc, ob);
            SelectObject(hdc, op);
            DeleteObject(brush);
            DeleteObject(pen);
        }
        GraphicKind::RectPreview { filled, rounded } => {
            let hw = 8;
            let hh = 6;
            let pen = CreatePen(PS_SOLID, 2, col);
            let op = SelectObject(hdc, pen);
            let brush = if filled {
                CreateSolidBrush(col)
            } else {
                std::ptr::null_mut()
            };
            let ob = if filled {
                SelectObject(hdc, brush)
            } else {
                SelectObject(hdc, GetStockObject(HOLLOW_BRUSH))
            };
            if rounded {
                RoundRect(hdc, cx - hw, cy - hh, cx + hw, cy + hh, 6, 6);
            } else {
                Rectangle(hdc, cx - hw, cy - hh, cx + hw, cy + hh);
            }
            SelectObject(hdc, ob);
            SelectObject(hdc, op);
            if !brush.is_null() {
                DeleteObject(brush);
            }
            DeleteObject(pen);
        }
        GraphicKind::EllipsePreview { filled } => {
            let hw = 8;
            let hh = 6;
            let pen = CreatePen(PS_SOLID, 2, col);
            let op = SelectObject(hdc, pen);
            let brush = if filled {
                CreateSolidBrush(col)
            } else {
                std::ptr::null_mut()
            };
            let ob = if filled {
                SelectObject(hdc, brush)
            } else {
                SelectObject(hdc, GetStockObject(HOLLOW_BRUSH))
            };
            Ellipse(hdc, cx - hw, cy - hh, cx + hw, cy + hh);
            SelectObject(hdc, ob);
            SelectObject(hdc, op);
            if !brush.is_null() {
                DeleteObject(brush);
            }
            DeleteObject(pen);
        }
        GraphicKind::NumberPreview { hollow } => {
            let rad = 7;
            let pen = CreatePen(PS_SOLID, 2, col);
            let op = SelectObject(hdc, pen);
            let brush = if !hollow {
                CreateSolidBrush(col)
            } else {
                std::ptr::null_mut()
            };
            let ob = if !hollow {
                SelectObject(hdc, brush)
            } else {
                SelectObject(hdc, GetStockObject(HOLLOW_BRUSH))
            };
            Ellipse(hdc, cx - rad, cy - rad, cx + rad, cy + rad);
            SelectObject(hdc, ob);
            SelectObject(hdc, op);
            if !brush.is_null() {
                DeleteObject(brush);
            }
            DeleteObject(pen);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hsv_rgb_roundtrip_is_accurate() {
        for rgb in [
            [0xD8, 0x4A, 0x2F],
            [0x15, 0x5B, 0xD7],
            [0x27, 0x96, 0x6B],
            [0xFF, 0xFF, 0xFF],
            [0x00, 0x00, 0x00],
            [0xFA, 0xCC, 0x15],
        ] {
            let (h, s, v) = rgb_to_hsv(rgb);
            let back = hsv_to_rgb(h, s, v);
            for i in 0..3 {
                assert!(
                    rgb[i].abs_diff(back[i]) <= 2,
                    "rgb={rgb:?} hsv=({h},{s},{v}) back={back:?}"
                );
            }
        }
    }
}
