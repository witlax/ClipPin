//! 抓屏回退：BitBlt 拿到全黑（HDR、独占全屏、部分显卡）时，
//! 退而抓「当前前台窗口」——用 `PrintWindow(PW_RENDERFULLCONTENT)`，
//! 至少能把用户正在看的那一个窗口截下来，而不是给一张黑图。

use anyhow::{bail, Context, Result};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetWindowDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC, HGDIOBJ,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowRect};

// windows-sys 0.101 把 PrintWindow 放在了 Xps 模块下，这里直接声明 user32 的导出，
// 免得为了一个函数去拉一整套 Storage 依赖。
#[link(name = "user32")]
extern "system" {
    fn PrintWindow(hwnd: HWND, hdc: HDC, flags: u32) -> i32;
}

use crate::screen::Frame;

/// DWMWA_EXTENDED_FRAME_BOUNDS：比 GetWindowRect 更贴近肉眼看到的边框
const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
/// PW_RENDERFULLCONTENT：让 DirectComposition / UWP 窗口也能被 PrintWindow 抓到
const PW_RENDERFULLCONTENT: u32 = 0x0000_0002;

/// 一帧是不是基本全黑（HDR / 独占全屏时 BitBlt 的典型产物）。
///
/// 每 64 个像素抽一个点，99% 以上都接近纯黑才算黑屏——
/// 深色壁纸、黑底终端都不会被误判。
pub fn looks_blank(frame: &Frame) -> bool {
    let total_px = frame.bgra.len() / 4;
    if total_px == 0 {
        return true;
    }
    let mut dark = 0usize;
    let mut seen = 0usize;
    let mut i = 0usize;
    while i < total_px {
        let o = i * 4;
        let sum = frame.bgra[o] as u32 + frame.bgra[o + 1] as u32 + frame.bgra[o + 2] as u32;
        if sum < 24 {
            dark += 1;
        }
        seen += 1;
        i += 64;
    }
    seen > 0 && dark * 100 >= seen * 99
}

/// 抓一个窗口。`hwnd = 0` 时自动取前台窗口。
pub fn capture_window(hwnd: isize) -> Result<Frame> {
    unsafe {
        let hwnd: HWND = if hwnd == 0 {
            let fg = GetForegroundWindow();
            if fg.is_null() {
                bail!("没有前台窗口");
            }
            fg
        } else {
            hwnd as HWND
        };

        // DWM 的扩展边框才是屏幕上真正看到的那块
        let mut rect: RECT = std::mem::zeroed();
        let ok = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut RECT as *mut core::ffi::c_void,
            std::mem::size_of::<RECT>() as u32,
        );
        if (ok != 0 || rect.right <= rect.left || rect.bottom <= rect.top)
            && GetWindowRect(hwnd, &mut rect) == 0
        {
            bail!("拿不到窗口尺寸");
        }
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        if width <= 0 || height <= 0 {
            bail!("窗口尺寸为 0");
        }

        let window_dc = GetWindowDC(hwnd);
        if window_dc.is_null() {
            bail!("GetWindowDC 失败");
        }
        let mem_dc = CreateCompatibleDC(window_dc);
        if mem_dc.is_null() {
            ReleaseDC(hwnd, window_dc);
            bail!("CreateCompatibleDC 失败");
        }

        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // 负高度 = 自上而下
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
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
            ReleaseDC(hwnd, window_dc);
            bail!("CreateDIBSection 失败");
        }
        let old: HGDIOBJ = SelectObject(mem_dc, dib);

        let printed = PrintWindow(hwnd, mem_dc, PW_RENDERFULLCONTENT);

        // 像素必须在 DeleteObject 之前拷出来，否则就是野指针
        let len = width as usize * height as usize * 4;
        let bgra = std::slice::from_raw_parts(bits as *const u8, len).to_vec();

        SelectObject(mem_dc, old);
        DeleteObject(dib);
        DeleteDC(mem_dc);
        ReleaseDC(hwnd, window_dc);

        if printed == 0 {
            bail!("PrintWindow 失败");
        }

        Ok(Frame {
            x: rect.left,
            y: rect.top,
            width: width as u32,
            height: height as u32,
            bgra,
        })
    }
}

/// 便捷入口：先试窗口，失败再说。
pub fn capture_window_best() -> Result<Frame> {
    capture_window(0).context("回退抓窗口失败")
}

/// HDR / 硬件加速窗口导致 BitBlt 黑屏时的整桌面合成回退：
/// 按 Z 序自底向上枚举可见顶层窗口，用 `PrintWindow(PW_RENDERFULLCONTENT)` 逐个
/// 抓取并合成到虚拟桌面画布，避免只救回一个前台窗口。
pub fn capture_desktop_composited() -> Result<Frame> {
    use windows_sys::Win32::Foundation::LPARAM;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowLongW, IsIconic, IsWindowVisible, GWL_EXSTYLE, WS_EX_TOOLWINDOW,
    };

    let vscreen = crate::screen::virtual_screen();
    if vscreen.width <= 0 || vscreen.height <= 0 {
        bail!("拿不到虚拟桌面尺寸");
    }

    unsafe extern "system" fn collect_hwnds(hwnd: HWND, lparam: LPARAM) -> i32 {
        let list = &mut *(lparam as *mut Vec<HWND>);
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return 1;
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex & WS_EX_TOOLWINDOW) != 0 {
            return 1;
        }
        list.push(hwnd);
        1
    }

    let mut hwnds: Vec<HWND> = Vec::new();
    unsafe {
        EnumWindows(Some(collect_hwnds), &mut hwnds as *mut Vec<HWND> as LPARAM);
    }
    if hwnds.is_empty() {
        bail!("未枚举到可见顶层窗口");
    }

    let mut canvas = Frame {
        x: vscreen.x,
        y: vscreen.y,
        width: vscreen.width as u32,
        height: vscreen.height as u32,
        bgra: vec![0u8; (vscreen.width as usize) * (vscreen.height as usize) * 4],
    };
    // 填暗灰底（alpha=255），无窗口区域不透明
    for px in canvas.bgra.as_chunks_mut::<4>().0 {
        px[0] = 0x1E;
        px[1] = 0x1C;
        px[2] = 0x1A;
        px[3] = 0xFF;
    }

    // EnumWindows 按顶层到底层顺序给出，反向遍历即可自底向上正确遮挡。
    let mut painted = 0usize;
    for hwnd in hwnds.into_iter().rev().take(48) {
        if let Ok(win) = capture_window(hwnd as isize) {
            if !looks_blank(&win) {
                blit_frame(&mut canvas, &win);
                painted += 1;
            }
        }
    }
    if painted == 0 {
        bail!("多窗合成回退未能抓到有效窗口");
    }
    Ok(canvas)
}

/// 把 `src` 按虚拟桌面坐标贴到 `dst` 上（越界部分自动裁切）。
pub fn blit_frame(dst: &mut Frame, src: &Frame) {
    let dx0 = (src.x - dst.x).max(0);
    let dy0 = (src.y - dst.y).max(0);
    let dx1 = (src.x - dst.x + src.width as i32).min(dst.width as i32);
    let dy1 = (src.y - dst.y + src.height as i32).min(dst.height as i32);
    if dx1 <= dx0 || dy1 <= dy0 {
        return;
    }
    let sx0 = (dx0 - (src.x - dst.x)) as usize;
    let sy0 = (dy0 - (src.y - dst.y)) as usize;
    let copy_w = (dx1 - dx0) as usize;
    let copy_bytes = copy_w * 4;
    let dst_stride = dst.stride();
    let src_stride = src.stride();
    for row in 0..(dy1 - dy0) as usize {
        let doff = (dy0 as usize + row) * dst_stride + dx0 as usize * 4;
        let soff = (sy0 + row) * src_stride + sx0 * 4;
        dst.bgra[doff..doff + copy_bytes].copy_from_slice(&src.bgra[soff..soff + copy_bytes]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_looks_blank_distinguishes_black_and_normal_frames() {
        let black = Frame {
            x: 0,
            y: 0,
            width: 32,
            height: 32,
            bgra: vec![0u8; 32 * 32 * 4],
        };
        assert!(looks_blank(&black));

        let mut lit = black;
        for px in lit.bgra.as_chunks_mut::<4>().0 {
            px[0] = 60;
            px[1] = 80;
            px[2] = 100;
            px[3] = 255;
        }
        assert!(!looks_blank(&lit));
    }

    #[test]
    fn fallback_blit_frame_clips_negative_and_overflow_bounds() {
        let mut dst = Frame {
            x: 0,
            y: 0,
            width: 4,
            height: 4,
            bgra: vec![0u8; 4 * 4 * 4],
        };
        let src = Frame {
            x: -1,
            y: 2,
            width: 3,
            height: 3,
            bgra: vec![0xAA; 3 * 3 * 4],
        };
        blit_frame(&mut dst, &src);
        // 落在 dst 的区域应为 x in 0..2, y in 2..4
        assert_eq!(dst.bgra[(2 * 4) * 4], 0xAA);
        assert_eq!(dst.bgra[(3 * 4 + 1) * 4], 0xAA);
        assert_eq!(dst.bgra[(2 * 4 + 2) * 4], 0x00);
        assert_eq!(dst.bgra[0], 0x00);
    }
}
