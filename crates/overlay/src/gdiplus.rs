//! 零依赖 Windows GDI+（`gdiplus.dll`）抗锯齿矢量渲染封装。
//!
//! 传统 GDI（`Ellipse` / `Polyline` / `Polygon` / `RoundRect`）是 1-bit 锯齿光栅化，
//! 导致画笔、斜向箭头、圆角矩形与数字序号圆环边缘毛边明显。
//! 这里直接调用系统内置 `gdiplus.dll` 的 C 平面接口开启 `SmoothingModeAntiAlias` +
//! `PixelOffsetModeHighQuality`，在零外部依赖下获得丝滑亚像素抗锯齿矢量轮廓。

use std::ffi::c_void;
use std::sync::OnceLock;

use windows_sys::Win32::Graphics::Gdi::HDC;

#[repr(C)]
struct GdiplusStartupInput {
    gdiplus_version: u32,
    debug_event_callback: *mut c_void,
    suppress_background_thread: i32,
    suppress_external_codecs: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PointF {
    pub x: f32,
    pub y: f32,
}

#[link(name = "gdiplus")]
extern "system" {
    fn GdiplusStartup(
        token: *mut usize,
        input: *const GdiplusStartupInput,
        output: *mut c_void,
    ) -> i32;
    fn GdipCreateFromHDC(hdc: HDC, graphics: *mut *mut c_void) -> i32;
    fn GdipDeleteGraphics(graphics: *mut c_void) -> i32;
    fn GdipSetSmoothingMode(graphics: *mut c_void, mode: i32) -> i32;
    fn GdipSetPixelOffsetMode(graphics: *mut c_void, mode: i32) -> i32;
    fn GdipTranslateWorldTransform(graphics: *mut c_void, dx: f32, dy: f32, order: i32) -> i32;
    fn GdipRotateWorldTransform(graphics: *mut c_void, angle: f32, order: i32) -> i32;
    fn GdipCreatePen1(color: u32, width: f32, unit: i32, pen: *mut *mut c_void) -> i32;
    fn GdipDeletePen(pen: *mut c_void) -> i32;
    fn GdipSetPenLineCap197819(
        pen: *mut c_void,
        start_cap: i32,
        end_cap: i32,
        dash_cap: i32,
    ) -> i32;
    fn GdipSetPenLineJoin(pen: *mut c_void, join: i32) -> i32;
    fn GdipSetPenDashStyle(pen: *mut c_void, style: i32) -> i32;
    fn GdipCreateSolidFill(color: u32, brush: *mut *mut c_void) -> i32;
    fn GdipDeleteBrush(brush: *mut c_void) -> i32;
    fn GdipDrawLine(
        graphics: *mut c_void,
        pen: *mut c_void,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
    ) -> i32;
    fn GdipDrawLines(
        graphics: *mut c_void,
        pen: *mut c_void,
        points: *const PointF,
        count: i32,
    ) -> i32;
    fn GdipDrawRectangle(
        graphics: *mut c_void,
        pen: *mut c_void,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    ) -> i32;
    fn GdipFillRectangle(
        graphics: *mut c_void,
        brush: *mut c_void,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    ) -> i32;
    fn GdipDrawEllipse(
        graphics: *mut c_void,
        pen: *mut c_void,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    ) -> i32;
    fn GdipFillEllipse(
        graphics: *mut c_void,
        brush: *mut c_void,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    ) -> i32;
    fn GdipDrawPolygon(
        graphics: *mut c_void,
        pen: *mut c_void,
        points: *const PointF,
        count: i32,
    ) -> i32;
    fn GdipFillPolygon(
        graphics: *mut c_void,
        brush: *mut c_void,
        points: *const PointF,
        count: i32,
        fill_mode: i32,
    ) -> i32;
    fn GdipCreatePath(fill_mode: i32, path: *mut *mut c_void) -> i32;
    fn GdipDeletePath(path: *mut c_void) -> i32;
    fn GdipAddPathArc(
        path: *mut c_void,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        start_angle: f32,
        sweep_angle: f32,
    ) -> i32;
    fn GdipClosePathFigure(path: *mut c_void) -> i32;
    fn GdipDrawPath(graphics: *mut c_void, pen: *mut c_void, path: *mut c_void) -> i32;
    fn GdipFillPath(graphics: *mut c_void, brush: *mut c_void, path: *mut c_void) -> i32;
}

const SMOOTHING_MODE_ANTIALIAS: i32 = 4;
const PIXEL_OFFSET_MODE_HIGH_QUALITY: i32 = 2;
const UNIT_PIXEL: i32 = 2;
const LINE_CAP_ROUND: i32 = 2;
const DASH_CAP_ROUND: i32 = 2;
const LINE_JOIN_MITER: i32 = 0;
const LINE_JOIN_ROUND: i32 = 2;
const MATRIX_ORDER_PREPEND: i32 = 0;

pub const DASH_SOLID: i32 = 0;
pub const DASH_DASH: i32 = 1;
pub const DASH_DOT: i32 = 2;

static STARTUP: OnceLock<bool> = OnceLock::new();

pub fn ensure_init() -> bool {
    *STARTUP.get_or_init(|| unsafe {
        let mut token: usize = 0;
        let input = GdiplusStartupInput {
            gdiplus_version: 1,
            debug_event_callback: std::ptr::null_mut(),
            suppress_background_thread: 0,
            suppress_external_codecs: 0,
        };
        GdiplusStartup(&mut token, &input, std::ptr::null_mut()) == 0
    })
}

#[inline]
pub fn argb(a: u8, rgb: [u8; 3]) -> u32 {
    ((a as u32) << 24) | ((rgb[0] as u32) << 16) | ((rgb[1] as u32) << 8) | (rgb[2] as u32)
}

pub struct Graphics {
    ptr: *mut c_void,
}

impl Graphics {
    /// 从 GDI `HDC` 创建抗锯齿 `Graphics`，可选叠加绕 `(cx, cy)` 顺时针旋转 `angle_rad`。
    pub unsafe fn from_hdc(hdc: HDC, rotate: Option<(f32, f32, f32)>) -> Option<Self> {
        if !ensure_init() || hdc.is_null() {
            return None;
        }
        let mut g: *mut c_void = std::ptr::null_mut();
        if GdipCreateFromHDC(hdc, &mut g) != 0 || g.is_null() {
            return None;
        }
        GdipSetSmoothingMode(g, SMOOTHING_MODE_ANTIALIAS);
        GdipSetPixelOffsetMode(g, PIXEL_OFFSET_MODE_HIGH_QUALITY);
        if let Some((cx, cy, angle_rad)) = rotate {
            if angle_rad.abs() > 0.001 {
                GdipTranslateWorldTransform(g, cx, cy, MATRIX_ORDER_PREPEND);
                GdipRotateWorldTransform(g, angle_rad.to_degrees(), MATRIX_ORDER_PREPEND);
                GdipTranslateWorldTransform(g, -cx, -cy, MATRIX_ORDER_PREPEND);
            }
        }
        Some(Self { ptr: g })
    }

    unsafe fn make_pen(color: u32, width: f32, dash_style: i32, round_join: bool) -> *mut c_void {
        let mut pen: *mut c_void = std::ptr::null_mut();
        if GdipCreatePen1(color, width.max(1.0), UNIT_PIXEL, &mut pen) != 0 || pen.is_null() {
            return std::ptr::null_mut();
        }
        GdipSetPenLineCap197819(pen, LINE_CAP_ROUND, LINE_CAP_ROUND, DASH_CAP_ROUND);
        GdipSetPenLineJoin(
            pen,
            if round_join {
                LINE_JOIN_ROUND
            } else {
                LINE_JOIN_MITER
            },
        );
        if dash_style != DASH_SOLID {
            GdipSetPenDashStyle(pen, dash_style);
        }
        pen
    }

    pub unsafe fn draw_line(
        &self,
        a: (f32, f32),
        b: (f32, f32),
        color: u32,
        width: f32,
        dash_style: i32,
    ) {
        let pen = Self::make_pen(color, width, dash_style, true);
        if !pen.is_null() {
            GdipDrawLine(self.ptr, pen, a.0, a.1, b.0, b.1);
            GdipDeletePen(pen);
        }
    }

    pub unsafe fn draw_polyline(
        &self,
        pts: &[PointF],
        color: u32,
        width: f32,
        dash_style: i32,
    ) {
        if pts.len() < 2 {
            return;
        }
        let pen = Self::make_pen(color, width, dash_style, true);
        if !pen.is_null() {
            GdipDrawLines(self.ptr, pen, pts.as_ptr(), pts.len() as i32);
            GdipDeletePen(pen);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub unsafe fn draw_rect(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: u32,
        width: f32,
        dash_style: i32,
    ) {
        let pen = Self::make_pen(color, width, dash_style, false);
        if !pen.is_null() {
            GdipDrawRectangle(self.ptr, pen, x, y, w.max(1.0), h.max(1.0));
            GdipDeletePen(pen);
        }
    }

    pub unsafe fn fill_rect(&self, x: f32, y: f32, w: f32, h: f32, color: u32) {
        let mut brush: *mut c_void = std::ptr::null_mut();
        if GdipCreateSolidFill(color, &mut brush) == 0 && !brush.is_null() {
            GdipFillRectangle(self.ptr, brush, x, y, w.max(1.0), h.max(1.0));
            GdipDeleteBrush(brush);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub unsafe fn draw_round_rect(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        color: u32,
        width: f32,
        dash_style: i32,
    ) {
        let path = Self::make_round_rect_path(x, y, w, h, radius);
        if path.is_null() {
            return;
        }
        let pen = Self::make_pen(color, width, dash_style, true);
        if !pen.is_null() {
            GdipDrawPath(self.ptr, pen, path);
            GdipDeletePen(pen);
        }
        GdipDeletePath(path);
    }

    pub unsafe fn fill_round_rect(&self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: u32) {
        let path = Self::make_round_rect_path(x, y, w, h, radius);
        if path.is_null() {
            return;
        }
        let mut brush: *mut c_void = std::ptr::null_mut();
        if GdipCreateSolidFill(color, &mut brush) == 0 && !brush.is_null() {
            GdipFillPath(self.ptr, brush, path);
            GdipDeleteBrush(brush);
        }
        GdipDeletePath(path);
    }

    unsafe fn make_round_rect_path(x: f32, y: f32, w: f32, h: f32, radius: f32) -> *mut c_void {
        let w = w.max(2.0);
        let h = h.max(2.0);
        let d = (radius * 2.0).clamp(2.0, w.min(h));
        let mut path: *mut c_void = std::ptr::null_mut();
        if GdipCreatePath(0, &mut path) != 0 || path.is_null() {
            return std::ptr::null_mut();
        }
        GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
        GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
        GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
        GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(path);
        path
    }

    #[allow(clippy::too_many_arguments)]
    pub unsafe fn draw_ellipse(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: u32,
        width: f32,
        dash_style: i32,
    ) {
        let pen = Self::make_pen(color, width, dash_style, true);
        if !pen.is_null() {
            GdipDrawEllipse(self.ptr, pen, x, y, w.max(1.0), h.max(1.0));
            GdipDeletePen(pen);
        }
    }

    pub unsafe fn fill_ellipse(&self, x: f32, y: f32, w: f32, h: f32, color: u32) {
        let mut brush: *mut c_void = std::ptr::null_mut();
        if GdipCreateSolidFill(color, &mut brush) == 0 && !brush.is_null() {
            GdipFillEllipse(self.ptr, brush, x, y, w.max(1.0), h.max(1.0));
            GdipDeleteBrush(brush);
        }
    }

    pub unsafe fn draw_polygon(
        &self,
        pts: &[PointF],
        color: u32,
        width: f32,
        round_join: bool,
    ) {
        if pts.len() < 3 {
            return;
        }
        let pen = Self::make_pen(color, width, DASH_SOLID, round_join);
        if !pen.is_null() {
            GdipDrawPolygon(self.ptr, pen, pts.as_ptr(), pts.len() as i32);
            GdipDeletePen(pen);
        }
    }

    pub unsafe fn fill_polygon(&self, pts: &[PointF], color: u32) {
        if pts.len() < 3 {
            return;
        }
        let mut brush: *mut c_void = std::ptr::null_mut();
        if GdipCreateSolidFill(color, &mut brush) == 0 && !brush.is_null() {
            GdipFillPolygon(self.ptr, brush, pts.as_ptr(), pts.len() as i32, 0);
            GdipDeleteBrush(brush);
        }
    }
}

impl Drop for Graphics {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                GdipDeleteGraphics(self.ptr);
            }
            self.ptr = std::ptr::null_mut();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clippin_capture::dib::Dib;

    #[test]
    fn gdiplus_draws_smooth_antialiased_circle_on_dib() {
        let mut dib = Dib::new(64, 64).expect("create dib");
        for px in dib.bits_mut().as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[255, 255, 255, 255]);
        }
        unsafe {
            let g = Graphics::from_hdc(dib.dc, None).expect("gdiplus graphics");
            g.fill_ellipse(8.0, 8.0, 48.0, 48.0, argb(255, [0xD6, 0x47, 0x50]));
        }
        let bits = dib.bits();
        // 抗锯齿圆环边缘应同时存在纯色像素与半混合平滑过渡像素，而非纯 1-bit 锯齿
        let mut partial = 0usize;
        let mut solid = 0usize;
        for px in bits.as_chunks::<4>().0 {
            if px[2] == 0xD6 && px[1] == 0x47 && px[0] == 0x50 {
                solid += 1;
            } else if px[2] < 255 && px[2] > 0xD6 {
                partial += 1;
            }
        }
        assert!(solid > 800, "solid pixels={solid}");
        assert!(partial > 20, "expected smooth anti-aliased edge pixels, got {partial}");
    }
}
