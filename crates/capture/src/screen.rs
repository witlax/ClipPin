//! 抓屏：BitBlt 抓整块虚拟桌面，得到一张 BGRA 位图。
//!
//! 后续 WGC 回退（HDR / 独占全屏）留接口在 [`capture_screen_wgc`]。

use anyhow::{bail, Context, Result};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, HGDIOBJ,
    SRCCOPY,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// 整个虚拟桌面（多屏合并后的矩形）。
pub fn virtual_screen() -> ScreenRect {
    unsafe {
        ScreenRect {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            width: GetSystemMetrics(SM_CXVIRTUALSCREEN),
            height: GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

/// 一张 32bpp 的位图（BGRA，行序自上而下）。
#[derive(Clone)]
pub struct Frame {
    /// 左上角在虚拟桌面坐标系里的位置。
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl Frame {
    pub fn stride(&self) -> usize {
        self.width as usize * 4
    }

    /// 从本帧里裁一块（坐标相对本帧左上角）。
    pub fn crop(&self, x: i32, y: i32, width: u32, height: u32) -> Option<Frame> {
        if width == 0 || height == 0 {
            return None;
        }
        let x0 = x.max(0) as u32;
        let y0 = y.max(0) as u32;
        let x1 = (x + width as i32).min(self.width as i32).max(0) as u32;
        let y1 = (y + height as i32).min(self.height as i32).max(0) as u32;
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        let (w, h) = (x1 - x0, y1 - y0);
        let mut bgra = Vec::with_capacity(w as usize * h as usize * 4);
        for row in y0..y1 {
            let start = row as usize * self.stride() + x0 as usize * 4;
            bgra.extend_from_slice(&self.bgra[start..start + w as usize * 4]);
        }
        Some(Frame {
            x: self.x + x0 as i32,
            y: self.y + y0 as i32,
            width: w,
            height: h,
            bgra,
        })
    }
}

/// 抓整个虚拟桌面（默认不含光标）。失败（HDR / 独占全屏黑屏）时由调用方决定是否走回退。
pub fn capture_screen() -> Result<Frame> {
    capture_screen_with_options(false)
}

/// 抓整个虚拟桌面，可选是否把当前系统鼠标指针一并画入冻结帧。
pub fn capture_screen_with_options(include_cursor: bool) -> Result<Frame> {
    let rect = virtual_screen();
    if rect.width <= 0 || rect.height <= 0 {
        bail!("拿不到屏幕尺寸");
    }
    let width = rect.width as u32;
    let height = rect.height as u32;

    unsafe {
        let screen_dc = GetDC(std::ptr::null_mut());
        if screen_dc.is_null() {
            bail!("GetDC 失败");
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_null() {
            ReleaseDC(std::ptr::null_mut(), screen_dc);
            bail!("CreateCompatibleDC 失败");
        }

        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            // 负高度 = 自上而下，这样内存里行序和屏幕一致
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };

        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(
            mem_dc,
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if dib.is_null() || bits.is_null() {
            DeleteDC(mem_dc);
            ReleaseDC(std::ptr::null_mut(), screen_dc);
            bail!("CreateDIBSection 失败");
        }
        let old: HGDIOBJ = SelectObject(mem_dc, dib);

        let ok = BitBlt(
            mem_dc,
            0,
            0,
            width as i32,
            height as i32,
            screen_dc,
            rect.x,
            rect.y,
            SRCCOPY | CAPTUREBLT,
        );

        if ok != 0 && include_cursor {
            draw_system_cursor(mem_dc, rect.x, rect.y);
        }

        // 注意：像素必须在 DeleteObject 之前拷出来——DIB 一旦删除，
        // CreateDIBSection 给的那块内存就跟着释放了，再读就是野指针（实测会 AV 崩在 memcpy）。
        let len = width as usize * height as usize * 4;
        let bgra = std::slice::from_raw_parts(bits as *const u8, len).to_vec();

        SelectObject(mem_dc, old);
        DeleteObject(dib);
        DeleteDC(mem_dc);
        ReleaseDC(std::ptr::null_mut(), screen_dc);

        if ok == 0 {
            bail!("BitBlt 失败");
        }

        Ok(Frame {
            x: rect.x,
            y: rect.y,
            width,
            height,
            bgra,
        })
    }
}

/// 把当前可见的系统鼠标指针按 hotspot 偏移绘制到抓取 DC 上。
unsafe fn draw_system_cursor(
    hdc: windows_sys::Win32::Graphics::Gdi::HDC,
    origin_x: i32,
    origin_y: i32,
) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DrawIconEx, GetCursorInfo, GetIconInfo, CURSORINFO, CURSOR_SHOWING, DI_NORMAL, ICONINFO,
    };

    let mut ci: CURSORINFO = std::mem::zeroed();
    ci.cbSize = std::mem::size_of::<CURSORINFO>() as u32;
    if GetCursorInfo(&mut ci) == 0 || (ci.flags & CURSOR_SHOWING) == 0 || ci.hCursor.is_null() {
        return;
    }
    let mut ii: ICONINFO = std::mem::zeroed();
    let (hx, hy) = if GetIconInfo(ci.hCursor, &mut ii) != 0 {
        if !ii.hbmMask.is_null() {
            DeleteObject(ii.hbmMask);
        }
        if !ii.hbmColor.is_null() {
            DeleteObject(ii.hbmColor);
        }
        (ii.xHotspot as i32, ii.yHotspot as i32)
    } else {
        (0, 0)
    };
    DrawIconEx(
        hdc,
        ci.ptScreenPos.x - origin_x - hx,
        ci.ptScreenPos.y - origin_y - hy,
        ci.hCursor,
        0,
        0,
        0,
        std::ptr::null_mut(),
        DI_NORMAL,
    );
}

/// 抓屏回退：HDR / 独占全屏时 BitBlt 只给黑屏，优先按 Z 序多窗合成整桌面，失败再退回前台窗口。
pub fn capture_screen_wgc() -> Result<Frame> {
    crate::fallback::capture_desktop_composited().or_else(|_| crate::fallback::capture_window_best())
}

/// 存成 PNG。
pub fn save_png(frame: &Frame, path: &str) -> Result<()> {
    save_image(frame, path, "png", 92)
}

/// 按扩展名存 png / jpg / bmp。
pub fn save_image(frame: &Frame, path: &str, format: &str, quality: u8) -> Result<()> {
    let buffer = to_rgba(frame);
    if let Some(dir) = std::path::Path::new(path).parent() {
        std::fs::create_dir_all(dir).ok();
    }
    if format.eq_ignore_ascii_case("jpg") || format.eq_ignore_ascii_case("jpeg") {
        let rgb = image::DynamicImage::ImageRgba8(buffer).to_rgb8();
        let file = std::fs::File::create(path).context("创建文件失败")?;
        let mut writer = std::io::BufWriter::new(file);
        let mut encoder =
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut writer, quality.clamp(1, 100));
        encoder.encode_image(&rgb).context("写 JPEG 失败")?;
    } else if format.eq_ignore_ascii_case("bmp") {
        let rgb = image::DynamicImage::ImageRgba8(buffer).to_rgb8();
        rgb.save_with_format(path, image::ImageFormat::Bmp)
            .context("写 BMP 失败")?;
    } else {
        buffer
            .save_with_format(path, image::ImageFormat::Png)
            .context("写 PNG 失败")?;
    }
    Ok(())
}

pub fn to_rgba(frame: &Frame) -> image::RgbaImage {
    let mut rgba = Vec::with_capacity(frame.width as usize * frame.height as usize * 4);
    for px in frame.bgra.as_chunks::<4>().0 {
        rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
    }
    image::RgbaImage::from_raw(frame.width, frame.height, rgba)
        .unwrap_or_else(|| image::RgbaImage::new(1, 1))
}

/// 编码成 PNG 字节（走 IPC 交给 daemon 入库）。
pub fn to_png_bytes(frame: &Frame) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    to_rgba(frame)
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .context("PNG 编码失败")?;
    Ok(out)
}

/// 读一张 PNG 成 [`Frame`]，贴图窗口用。
pub fn load_png(path: &str) -> Result<Frame> {
    let img = image::open(path).context("读取图片失败")?.to_rgba8();
    let (width, height) = img.dimensions();
    let mut bgra = Vec::with_capacity((width * height * 4) as usize);
    for px in img.pixels() {
        bgra.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
    }
    Ok(Frame {
        x: 0,
        y: 0,
        width,
        height,
        bgra,
    })
}
