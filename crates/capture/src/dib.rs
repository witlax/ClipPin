//! 一块 32bpp 自上而下的 DIB + 配套内存 DC。
//!
//! 覆盖层和贴图窗口都靠它：谁需要「离屏画布」就 new 一块，
//! 画完把 bits 读出来当像素用。句柄在 Drop 里统一还回去。

use anyhow::{bail, Result};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};

use crate::screen::Frame;

pub struct Dib {
    pub dc: HDC,
    pub bitmap: HBITMAP,
    old: HGDIOBJ,
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    bits: *mut u8,
    len: usize,
}

// 句柄本身只在本进程的 UI 线程用，跨线程只是为了让静态变量能持有它。
unsafe impl Send for Dib {}

impl Dib {
    pub fn new(width: u32, height: u32) -> Result<Self> {
        if width == 0 || height == 0 {
            bail!("DIB 尺寸不能为 0");
        }
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            if dc.is_null() {
                bail!("CreateCompatibleDC 失败");
            }
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                // 负高度 = 自上而下
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(
                dc,
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            if bitmap.is_null() || bits.is_null() {
                DeleteDC(dc);
                bail!("CreateDIBSection 失败");
            }
            let old = SelectObject(dc, bitmap);
            Ok(Self {
                dc,
                bitmap,
                old,
                width,
                height,
                stride: width as usize * 4,
                bits: bits as *mut u8,
                len: width as usize * height as usize * 4,
            })
        }
    }

    pub fn from_frame(frame: &Frame) -> Result<Self> {
        let dib = Self::new(frame.width, frame.height)?;
        dib.copy_from(&frame.bgra);
        Ok(dib)
    }

    pub fn copy_from(&self, bgra: &[u8]) {
        let n = bgra.len().min(self.len);
        unsafe {
            std::ptr::copy_nonoverlapping(bgra.as_ptr(), self.bits, n);
        }
    }

    pub fn bits(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.bits, self.len) }
    }

    pub fn bits_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.len) }
    }

    /// 第 (x, y) 个像素的 RGB。
    ///
    /// 内存里 32bpp DIB 是 B,G,R,A，这里换回 R,G,B，
    /// 免得调用方直接拿去喂 COLORREF 时红蓝互换（马赛克取色踩过）。
    pub fn pixel(&self, x: i32, y: i32) -> [u8; 3] {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return [0, 0, 0];
        }
        let idx = y as usize * self.stride + x as usize * 4;
        let bits = self.bits();
        [bits[idx + 2], bits[idx + 1], bits[idx]]
    }

    /// 读成 [`Frame`]，左上角坐标由调用方给。
    pub fn to_frame(&self, x: i32, y: i32) -> Frame {
        Frame {
            x,
            y,
            width: self.width,
            height: self.height,
            bgra: self.bits().to_vec(),
        }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

/// 直通 alpha → 预乘 alpha，`UpdateLayeredWindow` 只吃预乘格式。
pub fn premultiply(bgra: &mut [u8]) {
    for px in bgra.as_chunks_mut::<4>().0 {
        let a = px[3] as u32;
        if a == 255 {
            continue;
        }
        for ch in &mut px[..3] {
            *ch = ((*ch as u32 * a) / 255) as u8;
        }
    }
}
