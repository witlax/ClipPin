//! 浮层底：共享设计 token 的圆角 + 半透明，外加内嵌 `ClipPin Icons` 字体。
//!
//! 为什么不用 GDI 的 AlphaBlend 做半透明：AC_SRC_ALPHA 要求源位图预乘，
//! 而且对 32bpp DIB 的通道解释在不同驱动上并不一致（实测蓝色块被画成品红）。
//! 覆盖层的画布本来就是一块可直接写的 DIB，直接在像素上混合更快、更可控：
//! 一次内存遍历就得到圆角 + 抗锯齿 + 任意透明度，不依赖 GDI 的色彩语义。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::{
    AddFontMemResourceEx, CreateFontW, DeleteObject, DrawTextW, SelectObject, SetBkMode,
    SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
    FW_NORMAL, HDC, HFONT, OUT_TT_PRECIS, TRANSPARENT,
};

pub type Rect = (i32, i32, i32, i32);

pub const FAMILY: &str = clippin_ui_kit::ICON_FAMILY;
pub const BYTES: &[u8] = clippin_ui_kit::ICON_FONT;

/// 用到的字形：统一来自 `clippin-ui-kit` 的 IconId，不再自带码位表。
#[allow(dead_code)]
pub mod ico {
    use clippin_ui_kit::IconId;
    pub const GRIP: char = IconId::Grip.code();
    pub const SQUARE: char = IconId::Rect.code();
    pub const CIRCLE: char = IconId::Ellipse.code();
    pub const ARROW_UP_RIGHT: char = IconId::Arrow.code();
    pub const LINE: char = IconId::Minus.code();
    pub const PENCIL: char = IconId::Pen.code();
    pub const HIGHLIGHTER: char = IconId::Highlight.code();
    pub const GRID_3X3: char = IconId::Mosaic.code();
    pub const TYPE: char = IconId::Text.code();
    pub const NUMBER_1: char = IconId::Number.code();
    pub const EYEDROPPER: char = IconId::Picker.code();
    pub const PALETTE: char = IconId::Palette.code();
    pub const DASH: char = IconId::Minus.code();
    pub const PLUS: char = IconId::Plus.code();
    pub const UNDO: char = IconId::Undo.code();
    pub const REDO: char = IconId::Redo.code();
    pub const CLIPBOARD: char = IconId::Copy.code();
    pub const DOWNLOAD: char = IconId::Download.code();
    pub const PIN: char = IconId::PinWindow.code();
    pub const X_LG: char = IconId::Close.code();
    pub const CHEVRON_DOWN: char = IconId::ChevronDown.code();
    pub const CHECK2: char = IconId::Check.code();
    pub const TRASH: char = IconId::Delete.code();
    pub const SCROLL: char = IconId::Scroll.code();
    pub const COPY: char = IconId::Copy.code();
    pub const THREE_DOTS: char = IconId::More.code();
    pub const MOUSE: char = IconId::Move.code();
    pub const BRUSH: char = IconId::Pen.code();
    pub const SAVE: char = IconId::Save.code();
    pub const SMILE: char = IconId::Smile.code();
    pub const SUN: char = IconId::Sun.code();
    pub const HALF: char = IconId::Half.code();
    pub const ERASER: char = IconId::Eraser.code();
    pub const SPOTLIGHT: char = IconId::Spotlight.code();
    pub const BLUR: char = IconId::Blur.code();
    pub const ARROW_LEFT: char = IconId::ArrowLeft.code();
    pub const CHEVRON_RIGHT: char = IconId::ChevronRight.code();
}

static FONT_OK: AtomicBool = AtomicBool::new(false);

/// 把内嵌 TTF 注册到本进程（进程级，进程退出自动释放）。
pub fn ensure_font() {
    if FONT_OK.swap(true, Ordering::SeqCst) {
        return;
    }
    unsafe {
        let count = 0u32;
        AddFontMemResourceEx(
            BYTES.as_ptr() as *const core::ffi::c_void,
            BYTES.len() as u32,
            std::ptr::null_mut(),
            &count,
        );
    }
}

/// 字号 → HFONT 的缓存，避免每帧几十次 CreateFontW。
fn font(len: i32) -> HFONT {
    static CACHE: OnceLock<Mutex<Vec<(i32, isize)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(list) = cache.lock() {
        if let Some((_, handle)) = list.iter().find(|(size, _)| *size == len) {
            return *handle as HFONT;
        }
    }
    let face: Vec<u16> = FAMILY.encode_utf16().chain(std::iter::once(0)).collect();
    let font = unsafe {
        CreateFontW(
            -len.max(8),
            0,
            0,
            0,
            // 自绘字形本身已按 20 DIP 实心轮廓设计，不再做合成加粗。
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_TT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            DEFAULT_PITCH as u32,
            face.as_ptr(),
        )
    };
    if let Ok(mut list) = cache.lock() {
        list.push((len, font as isize));
    }
    font
}

/// 在矩形中心画一个图标字形。
pub unsafe fn icon_in(hdc: HDC, ch: char, r: Rect, size: i32, rgb: [u8; 3]) {
    let f = font(size);
    let old = SelectObject(hdc, f);
    SetBkMode(hdc, TRANSPARENT as i32);
    SetTextColor(hdc, crate::annotate::colorref(rgb));
    let mut buf = [0u16; 4];
    let len = ch.encode_utf16(&mut buf).len();
    let mut rect = RECT {
        left: r.0,
        top: r.1,
        right: r.2,
        bottom: r.3,
    };
    // DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX
    DrawTextW(
        hdc,
        buf.as_ptr(),
        len as i32,
        &mut rect,
        0x1 | 0x4 | 0x20 | 0x800,
    );
    SelectObject(hdc, old);
}

/// 在 `center` 处画图标（给定中心点和字号）。
#[allow(dead_code)]
pub unsafe fn icon_at(hdc: HDC, ch: char, center: (i32, i32), size: i32, rgb: [u8; 3]) {
    let half = size;
    icon_in(
        hdc,
        ch,
        (
            center.0 - half,
            center.1 - half,
            center.0 + half,
            center.1 + half,
        ),
        size,
        rgb,
    );
}

/// 画一行普通文字（系统字体，tooltip 与状态提示用）。
pub unsafe fn caption(hdc: HDC, r: Rect, text: &str, size: i32, rgb: [u8; 3]) {
    let face = "Microsoft YaHei UI";
    let face: Vec<u16> = face.encode_utf16().chain(std::iter::once(0)).collect();
    let f = CreateFontW(
        -size.max(8),
        0,
        0,
        0,
        FW_NORMAL as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_TT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        DEFAULT_PITCH as u32,
        face.as_ptr(),
    );
    let old = SelectObject(hdc, f);
    SetBkMode(hdc, TRANSPARENT as i32);
    SetTextColor(hdc, crate::annotate::colorref(rgb));
    let wide: Vec<u16> = text.encode_utf16().collect();
    let mut rect = RECT {
        left: r.0,
        top: r.1,
        right: r.2,
        bottom: r.3,
    };
    DrawTextW(
        hdc,
        wide.as_ptr(),
        wide.len() as i32,
        &mut rect,
        0x1 | 0x4 | 0x20 | 0x800,
    );
    SelectObject(hdc, old);
    DeleteObject(f);
}

// ------------------------------------------------------------------ 像素混合

fn round_coverage(x: i32, y: i32, w: i32, h: i32, rad: i32) -> f32 {
    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
    let (fw, fh, fr) = (w as f32, h as f32, rad as f32);
    let cx = px.clamp(fr, fw - fr);
    let cy = py.clamp(fr, fh - fr);
    let (dx, dy) = (px - cx, py - cy);
    let dist = (dx * dx + dy * dy).sqrt();
    (fr + 0.5 - dist).clamp(0.0, 1.0)
}

fn lerp(dst: u8, src: u8, a: f32) -> u8 {
    (dst as f32 * (1.0 - a) + src as f32 * a).clamp(0.0, 255.0) as u8
}

/// 在画布上混一块圆角半透明色（真 alpha 混合，圆角带一像素抗锯齿）。
///
/// `canvas` 是自上而下 32bpp DIB 的像素，内存顺序 B,G,R,A。
#[allow(clippy::too_many_arguments)]
pub fn blend_round(
    canvas: &mut [u8],
    stride: usize,
    cw: i32,
    ch: i32,
    r: Rect,
    radius: i32,
    rgb: [u8; 3],
    alpha: u8,
) {
    let (w, h) = (r.2 - r.0, r.3 - r.1);
    if w <= 0 || h <= 0 || alpha == 0 {
        return;
    }
    let rad = radius.min(w / 2).min(h / 2).max(0);
    let x0 = r.0.max(0);
    let y0 = r.1.max(0);
    let x1 = r.2.min(cw);
    let y1 = r.3.min(ch);
    let base = alpha as f32 / 255.0;
    for y in y0..y1 {
        for x in x0..x1 {
            let cover = round_coverage(x - r.0, y - r.1, w, h, rad);
            if cover <= 0.0 {
                continue;
            }
            let a = base * cover;
            let i = y as usize * stride + x as usize * 4;
            if i + 3 >= canvas.len() {
                continue;
            }
            canvas[i] = lerp(canvas[i], rgb[2], a);
            canvas[i + 1] = lerp(canvas[i + 1], rgb[1], a);
            canvas[i + 2] = lerp(canvas[i + 2], rgb[0], a);
            canvas[i + 3] = 255;
        }
    }
}

/// 1px 描边（四边各一条）。
#[allow(dead_code)]
pub fn blend_hairline(
    canvas: &mut [u8],
    stride: usize,
    cw: i32,
    ch: i32,
    r: Rect,
    rgb: [u8; 3],
    alpha: u8,
) {
    blend_round(
        canvas,
        stride,
        cw,
        ch,
        (r.0, r.1, r.2, r.1 + 1),
        0,
        rgb,
        alpha,
    );
    blend_round(
        canvas,
        stride,
        cw,
        ch,
        (r.0, r.3 - 1, r.2, r.3),
        0,
        rgb,
        alpha,
    );
    blend_round(
        canvas,
        stride,
        cw,
        ch,
        (r.0, r.1, r.0 + 1, r.3),
        0,
        rgb,
        alpha,
    );
    blend_round(
        canvas,
        stride,
        cw,
        ch,
        (r.2 - 1, r.1, r.2, r.3),
        0,
        rgb,
        alpha,
    );
}

/// 圆点（色块、线宽预览）。
#[allow(dead_code, clippy::too_many_arguments)]
pub fn blend_dot(
    canvas: &mut [u8],
    stride: usize,
    cw: i32,
    ch: i32,
    center: (i32, i32),
    radius: i32,
    rgb: [u8; 3],
    alpha: u8,
) {
    blend_round(
        canvas,
        stride,
        cw,
        ch,
        (
            center.0 - radius,
            center.1 - radius,
            center.0 + radius,
            center.1 + radius,
        ),
        radius,
        rgb,
        alpha,
    );
}
