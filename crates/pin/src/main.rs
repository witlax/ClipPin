#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! 贴图窗口（PixPin 风格）：把一张图钉在桌面最上层。
//!
//! 用分层窗口（WS_EX_LAYERED + UpdateLayeredWindow）而不是普通窗口，
//! 这样 PNG 的透明区域真的是透明的，也不用自己处理 WM_ERASEBKGND 闪烁。
//! 支持：光标锚点滚轮缩放、Ctrl+滚轮不透明度、90° 旋转/水平垂直翻转、
//! 双击关闭、锁定、鼠标穿透、置顶开关、贴图内 OCR、关闭后记录以便恢复。

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use anyhow::{Context, Result};
use clippin_capture::dib::{premultiply, Dib};
use clippin_capture::screen::{load_png, save_image, Frame};
use clippin_core::i18n::{self, is_en, tr};
use clippin_core::{clipboard, ipc, paths};

use windows_sys::Win32::Foundation::{
    GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, FillRect, GetDC, GetMonitorInfoW,
    MonitorFromWindow, ReleaseDC, SelectObject, SetBkMode, SetStretchBltMode, SetTextColor,
    StretchBlt, AC_SRC_ALPHA, BLENDFUNCTION, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DT_CALCRECT, DT_LEFT, DT_TOP, DT_WORDBREAK, FW_NORMAL,
    FW_SEMIBOLD, HALFTONE, MONITORINFO, MONITOR_DEFAULTTOPRIMARY, OUT_DEFAULT_PRECIS, SRCCOPY,
    TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetSaveFileNameW, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetFocus, VK_CONTROL, VK_SHIFT,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS_NAME: &str = "ClipPinPinWindow";

const MENU_COPY: usize = 1;
const MENU_SAVE: usize = 2;
const MENU_EDIT: usize = 3;
const MENU_ORIGINAL: usize = 4;
const MENU_OPAQUE_100: usize = 5;
const MENU_OPAQUE_80: usize = 6;
const MENU_OPAQUE_60: usize = 7;
const MENU_OPAQUE_40: usize = 8;
const MENU_PASS: usize = 9;
const MENU_TOPMOST: usize = 10;
const MENU_COPY_PATH: usize = 11;
const MENU_ROTATE_CW: usize = 12;
const MENU_ROTATE_CCW: usize = 13;
const MENU_FLIP_H: usize = 14;
const MENU_FLIP_V: usize = 15;
const MENU_LOCK: usize = 16;
const MENU_OCR: usize = 17;
const MENU_CLOSE: usize = 18;

const KEY_ESCAPE: u32 = 0x1B;
const KEY_SPACE: u32 = 0x20;
const KEY_0: u32 = 0x30;
const KEY_1: u32 = 0x31;
const KEY_2: u32 = 0x32;
const KEY_3: u32 = 0x33;
const KEY_4: u32 = 0x34;
const KEY_C: u32 = 0x43;
const KEY_L: u32 = 0x4C;
const KEY_O: u32 = 0x4F;
const KEY_R: u32 = 0x52;
const KEY_S: u32 = 0x53;

/// 贴图四周留出的边距：1px 深色边框 + 柔和黑色投影（类似 PixPin / Win11 浮窗）。
const PAD: i32 = 12;
const RIM: [u8; 3] = [0x18, 0x1B, 0x22];
const LOCK_RIM: [u8; 3] = clippin_ui_kit::Role::Accent.rgb(clippin_ui_kit::Theme::Light);

struct Pin {
    hwnd: HWND,
    path: PathBuf,
    /// 当前未预乘 BGRA 帧（旋转/翻转会直接更新它，保证复制/另存为与看到的一致）。
    frame: Frame,
    /// 预乘后的源 DIB，供 StretchBlt 高质量缩放。
    src: Dib,
    /// 是否做过旋转/翻转变换（用于决定复制/保存时是否重新编码）。
    transformed: bool,
    /// 当前缩放（1.0 = 原尺寸像素）。
    scale: f32,
    /// 当前内容显示尺寸（不含 PAD）。
    size: (i32, i32),
    /// 整图不透明度（Ctrl+滚轮调），1.0 完全不透明。
    opacity: f32,
    /// 鼠标穿透：开着时点击落到下方窗口。
    pass_through: bool,
    /// 窗口置顶状态（支持菜单切换）。
    topmost: bool,
    /// 锁定：禁止拖动、缩放和双击关闭。
    locked: bool,
}

static PIN: OnceLock<Mutex<Pin>> = OnceLock::new();

// Pin 里存着窗口句柄，只在创建它的 UI 线程上访问。
unsafe impl Send for Pin {}

fn zero<T>() -> T {
    unsafe { std::mem::zeroed() }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn build_dib(frame: &Frame) -> Result<Dib> {
    let mut bgra = frame.bgra.clone();
    premultiply(&mut bgra);
    let src = Dib::new(frame.width, frame.height)?;
    src.copy_from(&bgra);
    Ok(src)
}

enum LaunchSource {
    File(PathBuf),
    Clipboard,
}

fn parse_args() -> Result<(LaunchSource, Option<(i32, i32)>)> {
    let mut source: Option<LaunchSource> = None;
    let mut pos: Option<(i32, i32)> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--clipboard" {
            source = Some(LaunchSource::Clipboard);
        } else if arg == "--pos" {
            if let Some(val) = args.next() {
                if let Some((xs, ys)) = val.split_once(',') {
                    if let (Ok(x), Ok(y)) = (xs.trim().parse::<i32>(), ys.trim().parse::<i32>()) {
                        pos = Some((x, y));
                    }
                }
            }
        } else if !arg.starts_with('-') && source.is_none() {
            source = Some(LaunchSource::File(PathBuf::from(arg)));
        }
    }
    let source = source.context("用法: clippin-pin <图片路径> | --clipboard [--pos X,Y]")?;
    Ok((source, pos))
}

fn parse_hex_color(s: &str) -> Option<[u8; 3]> {
    let t = s.trim();
    let hex = t.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r, g, b])
}

fn render_color_card(rgb: [u8; 3]) -> Result<Frame> {
    let (w, h) = (260u32, 136u32);
    let dib = Dib::new(w, h)?;
    let swatch_h = 84;
    let bg = [0xFFu8, 0xFF, 0xFF];
    unsafe {
        let full = RECT {
            left: 0,
            top: 0,
            right: w as i32,
            bottom: h as i32,
        };
        let bg_brush = CreateSolidBrush(rgb_to_colorref(bg));
        FillRect(dib.dc, &full, bg_brush);
        DeleteObject(bg_brush);

        let top = RECT {
            left: 0,
            top: 0,
            right: w as i32,
            bottom: swatch_h,
        };
        let sw_brush = CreateSolidBrush(rgb_to_colorref(rgb));
        FillRect(dib.dc, &top, sw_brush);
        DeleteObject(sw_brush);

        let font = make_ui_font(16, FW_SEMIBOLD as i32);
        let old = SelectObject(dib.dc, font);
        SetBkMode(dib.dc, TRANSPARENT as i32);
        SetTextColor(dib.dc, rgb_to_colorref([0x18, 0x22, 0x30]));
        let text = format!(
            "#{:02X}{:02X}{:02X}   RGB({}, {}, {})",
            rgb[0], rgb[1], rgb[2], rgb[0], rgb[1], rgb[2]
        );
        let wtext: Vec<u16> = text.encode_utf16().collect();
        let mut r = RECT {
            left: 14,
            top: swatch_h + 15,
            right: w as i32 - 14,
            bottom: h as i32 - 8,
        };
        DrawTextW(
            dib.dc,
            wtext.as_ptr(),
            wtext.len() as i32,
            &mut r,
            DT_LEFT | DT_TOP,
        );
        SelectObject(dib.dc, old);
        DeleteObject(font);
    }
    Ok(dib.to_frame(0, 0))
}

fn render_text_card(text: &str, dark: bool) -> Result<Frame> {
    let clipped: String = text.chars().take(1200).collect();
    let max_w = 520i32;
    let pad = 16i32;
    let probe = Dib::new(16, 16)?;
    let (card_w, card_h) = unsafe {
        let font = make_ui_font(16, FW_NORMAL as i32);
        let old = SelectObject(probe.dc, font);
        let wtext: Vec<u16> = clipped.encode_utf16().collect();
        let mut calc = RECT {
            left: 0,
            top: 0,
            right: max_w - pad * 2,
            bottom: 0,
        };
        DrawTextW(
            probe.dc,
            wtext.as_ptr(),
            wtext.len() as i32,
            &mut calc,
            DT_CALCRECT | DT_LEFT | DT_TOP | DT_WORDBREAK,
        );
        SelectObject(probe.dc, old);
        DeleteObject(font);
        let cw = (calc.right - calc.left + pad * 2).clamp(180, max_w) as u32;
        let ch = (calc.bottom - calc.top + pad * 2).clamp(56, 680) as u32;
        (cw, ch)
    };

    let ui_theme = if dark {
        clippin_ui_kit::Theme::Dark
    } else {
        clippin_ui_kit::Theme::Light
    };
    let bg = clippin_ui_kit::Role::Surface.rgb(ui_theme);
    let fg = clippin_ui_kit::Role::TextPrimary.rgb(ui_theme);
    let dib = Dib::new(card_w, card_h)?;
    unsafe {
        let full = RECT {
            left: 0,
            top: 0,
            right: card_w as i32,
            bottom: card_h as i32,
        };
        let brush = CreateSolidBrush(rgb_to_colorref(bg));
        FillRect(dib.dc, &full, brush);
        DeleteObject(brush);

        let font = make_ui_font(16, FW_NORMAL as i32);
        let old = SelectObject(dib.dc, font);
        SetBkMode(dib.dc, TRANSPARENT as i32);
        SetTextColor(dib.dc, rgb_to_colorref(fg));
        let wtext: Vec<u16> = clipped.encode_utf16().collect();
        let mut r = RECT {
            left: pad,
            top: pad,
            right: card_w as i32 - pad,
            bottom: card_h as i32 - pad,
        };
        DrawTextW(
            dib.dc,
            wtext.as_ptr(),
            wtext.len() as i32,
            &mut r,
            DT_LEFT | DT_TOP | DT_WORDBREAK,
        );
        SelectObject(dib.dc, old);
        DeleteObject(font);
    }
    Ok(dib.to_frame(0, 0))
}

fn rgb_to_colorref(rgb: [u8; 3]) -> u32 {
    (rgb[0] as u32) | ((rgb[1] as u32) << 8) | ((rgb[2] as u32) << 16)
}

unsafe fn make_ui_font(px: i32, weight: i32) -> windows_sys::Win32::Graphics::Gdi::HFONT {
    let face = wide("Microsoft YaHei UI");
    CreateFontW(
        -px,
        0,
        0,
        0,
        weight,
        0,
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

fn save_clipboard_pin_png(frame: &Frame) -> Result<PathBuf> {
    let dir = paths::pins_dir();
    std::fs::create_dir_all(&dir)?;
    let now = clippin_core::timefmt::now();
    let name = format!(
        "pin_{}_{}_{}.png",
        now.date(),
        now.time(),
        std::process::id()
    );
    let path = dir.join(name);
    save_image(frame, &path.to_string_lossy(), "png", 100)?;
    Ok(path)
}

fn load_from_clipboard() -> Result<Option<(PathBuf, Frame)>> {
    if let Some((png, _, _)) = clipboard::read_image_png() {
        let dir = paths::pins_dir();
        std::fs::create_dir_all(&dir)?;
        let now = clippin_core::timefmt::now();
        let path = dir.join(format!(
            "pin_{}_{}_{}.png",
            now.date(),
            now.time(),
            std::process::id()
        ));
        std::fs::write(&path, &png)?;
        let frame = load_png(&path.to_string_lossy())?;
        return Ok(Some((path, frame)));
    }
    if let Some(text) = clipboard::read_rich_text().or_else(clipboard::read_text) {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            let cfg = clippin_core::config::Config::load();
            let dark = clippin_core::shell::resolve_dark_theme(&cfg.theme);
            let frame = if let Some(rgb) = parse_hex_color(trimmed) {
                render_color_card(rgb)?
            } else {
                render_text_card(trimmed, dark)?
            };
            let path = save_clipboard_pin_png(&frame)?;
            return Ok(Some((path, frame)));
        }
    }
    Ok(None)
}

fn main() -> Result<()> {
    clippin_core::logging::install_panic_hook("pin");
    let (source, init_pos) = parse_args()?;
    let (path, frame) = match source {
        LaunchSource::File(p) => {
            let f = load_png(&p.to_string_lossy()).context("读不到图片")?;
            (p, f)
        }
        LaunchSource::Clipboard => match load_from_clipboard()? {
            Some(pair) => pair,
            None => {
                let _ = ipc::call(&ipc::Request::Notify {
                    title: "ClipPin 贴图".to_owned(),
                    text: "当前剪贴板没有可贴图的图片、色值或文本".to_owned(),
                    open_path: None,
                });
                return Ok(());
            }
        },
    };
    let src = build_dib(&frame)?;

    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        run(path, frame, src, init_pos)
    }
}

unsafe fn run(path: PathBuf, frame: Frame, src: Dib, init_pos: Option<(i32, i32)>) -> Result<()> {
    let instance = GetModuleHandleW(std::ptr::null());
    let mut wc: WNDCLASSW = zero();
    wc.style = CS_DBLCLKS;
    wc.lpfnWndProc = Some(wndproc);
    wc.hInstance = instance;
    wc.hCursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
    let class_name = wide(CLASS_NAME);
    wc.lpszClassName = class_name.as_ptr();
    if RegisterClassW(&wc) == 0 && GetLastError() != 1410 {
        anyhow::bail!("RegisterClassW 失败: {}", GetLastError());
    }

    let native = (frame.width, frame.height);
    let scale = if init_pos.is_some() {
        1.0
    } else {
        initial_scale(native)
    };
    let size = (
        (native.0 as f32 * scale).round().max(1.0) as i32,
        (native.1 as f32 * scale).round().max(1.0) as i32,
    );
    let outer_size = (size.0 + PAD * 2, size.1 + PAD * 2);
    let pos = init_pos
        .map(|(x, y)| (x - PAD, y - PAD))
        .unwrap_or_else(|| centered(outer_size));

    let title = wide("ClipPin 贴图");
    let hwnd = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        class_name.as_ptr(),
        title.as_ptr(),
        WS_POPUP,
        pos.0,
        pos.1,
        outer_size.0,
        outer_size.1,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        instance,
        std::ptr::null(),
    );
    if hwnd.is_null() {
        anyhow::bail!("CreateWindowExW 失败: {}", GetLastError());
    }

    let pin = Pin {
        hwnd,
        path,
        frame,
        src,
        transformed: false,
        scale,
        size,
        opacity: 1.0,
        pass_through: false,
        topmost: true,
        locked: false,
    };
    let _ = PIN.set(Mutex::new(pin));

    if let Some(holder) = PIN.get() {
        if let Ok(pin) = holder.lock() {
            render(&pin)?;
        }
    }

    ShowWindow(hwnd, SW_SHOW);
    SetForegroundWindow(hwnd);
    SetFocus(hwnd);

    let mut msg: MSG = zero();
    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    Ok(())
}

/// 大于工作区 85% 的图先缩到能放下。
fn initial_scale(native: (u32, u32)) -> f32 {
    let (w, h) = work_area_size();
    let sx = (w as f32 * 0.85) / native.0.max(1) as f32;
    let sy = (h as f32 * 0.85) / native.1.max(1) as f32;
    sx.min(sy).clamp(0.05, 1.0)
}

fn work_area_size() -> (i32, i32) {
    unsafe {
        let mut info: MONITORINFO = zero();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let monitor = MonitorFromWindow(std::ptr::null_mut(), MONITOR_DEFAULTTOPRIMARY);
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return (1280, 800);
        }
        (
            info.rcWork.right - info.rcWork.left,
            info.rcWork.bottom - info.rcWork.top,
        )
    }
}

fn centered(size: (i32, i32)) -> (i32, i32) {
    unsafe {
        let mut info: MONITORINFO = zero();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let monitor = MonitorFromWindow(std::ptr::null_mut(), MONITOR_DEFAULTTOPRIMARY);
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return (200, 200);
        }
        let work = info.rcWork;
        (
            work.left + ((work.right - work.left) - size.0) / 2,
            work.top + ((work.bottom - work.top) - size.1) / 2,
        )
    }
}

/// 光标锚点缩放后的窗口左上角位置，保证光标下的像素不跳动。
fn zoom_anchored_origin(
    win_left: i32,
    win_top: i32,
    cursor_x: i32,
    cursor_y: i32,
    old_size: (i32, i32),
    new_size: (i32, i32),
    pad: i32,
) -> (i32, i32) {
    if old_size.0 <= 0 || old_size.1 <= 0 {
        return (win_left, win_top);
    }
    let rel_x = (cursor_x - (win_left + pad)) as f32 / old_size.0 as f32;
    let rel_y = (cursor_y - (win_top + pad)) as f32 / old_size.1 as f32;
    let rel_x = rel_x.clamp(0.0, 1.0);
    let rel_y = rel_y.clamp(0.0, 1.0);
    let next_left = cursor_x - pad - (rel_x * new_size.0 as f32).round() as i32;
    let next_top = cursor_y - pad - (rel_y * new_size.1 as f32).round() as i32;
    (next_left, next_top)
}

/// 顺时针旋转 90°。
fn rotate_90_cw(src: &Frame) -> Frame {
    let (w, h) = (src.width as usize, src.height as usize);
    let mut bgra = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let si = (y * w + x) * 4;
            let nx = h - 1 - y;
            let ny = x;
            let di = (ny * h + nx) * 4;
            bgra[di..di + 4].copy_from_slice(&src.bgra[si..si + 4]);
        }
    }
    Frame {
        x: src.x,
        y: src.y,
        width: src.height,
        height: src.width,
        bgra,
    }
}

/// 逆时针旋转 90°。
fn rotate_90_ccw(src: &Frame) -> Frame {
    let (w, h) = (src.width as usize, src.height as usize);
    let mut bgra = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let si = (y * w + x) * 4;
            let nx = y;
            let ny = w - 1 - x;
            let di = (ny * h + nx) * 4;
            bgra[di..di + 4].copy_from_slice(&src.bgra[si..si + 4]);
        }
    }
    Frame {
        x: src.x,
        y: src.y,
        width: src.height,
        height: src.width,
        bgra,
    }
}

/// 水平翻转。
fn flip_horizontal(src: &Frame) -> Frame {
    let (w, h) = (src.width as usize, src.height as usize);
    let mut bgra = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let si = (y * w + x) * 4;
            let di = (y * w + (w - 1 - x)) * 4;
            bgra[di..di + 4].copy_from_slice(&src.bgra[si..si + 4]);
        }
    }
    Frame {
        x: src.x,
        y: src.y,
        width: src.width,
        height: src.height,
        bgra,
    }
}

/// 垂直翻转。
fn flip_vertical(src: &Frame) -> Frame {
    let (w, h) = (src.width as usize, src.height as usize);
    let row_bytes = w * 4;
    let mut bgra = vec![0u8; w * h * 4];
    for y in 0..h {
        let src_start = y * row_bytes;
        let dst_start = (h - 1 - y) * row_bytes;
        bgra[dst_start..dst_start + row_bytes]
            .copy_from_slice(&src.bgra[src_start..src_start + row_bytes]);
    }
    Frame {
        x: src.x,
        y: src.y,
        width: src.width,
        height: src.height,
        bgra,
    }
}

/// 把 `src` 按 scale 重采样，再叠上描边与柔光，最后交给 UpdateLayeredWindow。
fn render(pin: &Pin) -> Result<()> {
    let (w, h) = pin.size;
    let pad = PAD;
    let (ow, oh) = (w + pad * 2, h + pad * 2);

    let scaled = Dib::new(w as u32, h as u32)?;
    unsafe {
        SetStretchBltMode(scaled.dc, HALFTONE);
        StretchBlt(
            scaled.dc,
            0,
            0,
            w,
            h,
            pin.src.dc,
            0,
            0,
            pin.src.width as i32,
            pin.src.height as i32,
            SRCCOPY,
        );
    }

    let rim = if pin.locked { LOCK_RIM } else { RIM };
    let shadow_radius = (pad - 1).max(1) as f32;
    let mut out = Dib::new(ow as u32, oh as u32)?;
    {
        let inner = scaled.to_frame(0, 0);
        let stride = out.stride;
        let bits = out.bits_mut();
        for y in 0..oh {
            for x in 0..ow {
                let o = y as usize * stride + x as usize * 4;
                let dx = if x < pad {
                    pad - x
                } else if x >= pad + w {
                    x - (pad + w) + 1
                } else {
                    0
                };
                let dy = if y < pad {
                    pad - y
                } else if y >= pad + h {
                    y - (pad + h) + 1
                } else {
                    0
                };
                let d = dx.max(dy);
                if d == 0 {
                    let si = ((y - pad) as usize * inner.stride()) + (x - pad) as usize * 4;
                    bits[o] = inner.bgra[si];
                    bits[o + 1] = inner.bgra[si + 1];
                    bits[o + 2] = inner.bgra[si + 2];
                    bits[o + 3] = 255;
                } else if d == 1 || (pin.locked && d == 2) {
                    // 1px 清晰深色边框（锁定时为 2px Fluent 强调蓝边框），亮/暗桌面都轮廓分明
                    let alpha = if pin.locked { 245u16 } else { 195u16 };
                    bits[o] = ((rim[2] as u16 * alpha) / 255) as u8;
                    bits[o + 1] = ((rim[1] as u16 * alpha) / 255) as u8;
                    bits[o + 2] = ((rim[0] as u16 * alpha) / 255) as u8;
                    bits[o + 3] = alpha as u8;
                } else {
                    // 柔和黑色外部投影（略向下偏移 2px，欧氏距离三次方衰减，圆润自然）
                    let sdx = if x < pad {
                        (pad - x) as f32
                    } else if x >= pad + w {
                        (x - (pad + w) + 1) as f32
                    } else {
                        0.0
                    };
                    let sy0 = pad + 2;
                    let sy1 = pad + h + 2;
                    let sdy = if y < sy0 {
                        (sy0 - y) as f32
                    } else if y >= sy1 {
                        (y - sy1 + 1) as f32
                    } else {
                        0.0
                    };
                    let dist = (sdx * sdx + sdy * sdy).sqrt();
                    let t = (dist / shadow_radius).clamp(0.0, 1.0);
                    let falloff = (1.0 - t) * (1.0 - t) * (1.0 - t);
                    let a = (108.0 * falloff).round() as u8;
                    // 预乘纯黑投影：RGB=0，Alpha=a
                    bits[o] = 0;
                    bits[o + 1] = 0;
                    bits[o + 2] = 0;
                    bits[o + 3] = a;
                }
            }
        }
    }

    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        if screen.is_null() {
            return Ok(());
        }
        let mut rect: RECT = zero();
        GetWindowRect(pin.hwnd, &mut rect);
        let dst = POINT {
            x: rect.left,
            y: rect.top,
        };
        let size = SIZE { cx: ow, cy: oh };
        let src_pt = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: 0,
            BlendFlags: 0,
            SourceConstantAlpha: (255.0 * pin.opacity).clamp(0.0, 255.0) as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let ok = UpdateLayeredWindow(
            pin.hwnd, screen, &dst, &size, out.dc, &src_pt, 0, &blend, ULW_ALPHA,
        );
        ReleaseDC(std::ptr::null_mut(), screen);
        if ok == 0 {
            anyhow::bail!("UpdateLayeredWindow 失败: {}", GetLastError());
        }
    }
    Ok(())
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_LBUTTONDOWN => {
            let locked = PIN
                .get()
                .and_then(|m| m.lock().ok().map(|p| p.locked))
                .unwrap_or(false);
            let topmost = PIN
                .get()
                .and_then(|m| m.lock().ok().map(|p| p.topmost))
                .unwrap_or(true);
            if topmost {
                SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            if !locked {
                ReleaseCapture();
                SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as WPARAM, 0);
            }
            0
        }
        WM_LBUTTONDBLCLK => {
            let locked = PIN
                .get()
                .and_then(|m| m.lock().ok().map(|p| p.locked))
                .unwrap_or(false);
            if !locked {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as i16) as i32 / 120;
            if ctrl_down() {
                fade(delta as f32 * 0.08);
            } else {
                zoom(hwnd, delta as f32 * 0.1);
            }
            0
        }
        WM_RBUTTONUP => {
            show_menu(hwnd);
            0
        }
        WM_KEYDOWN => {
            let ctrl = ctrl_down();
            let shift = shift_down();
            match wparam as u32 {
                KEY_ESCAPE => {
                    DestroyWindow(hwnd);
                }
                KEY_C if ctrl => copy(hwnd),
                KEY_S if ctrl => save_as(hwnd),
                KEY_1 => apply_transform(hwnd, rotate_90_cw),
                KEY_2 => apply_transform(hwnd, rotate_90_ccw),
                KEY_3 => apply_transform(hwnd, flip_horizontal),
                KEY_4 => apply_transform(hwnd, flip_vertical),
                KEY_R if !ctrl => {
                    if shift {
                        apply_transform(hwnd, rotate_90_ccw);
                    } else {
                        apply_transform(hwnd, rotate_90_cw);
                    }
                }
                KEY_0 | KEY_SPACE if !ctrl => reset_zoom(hwnd),
                KEY_L if !ctrl => toggle_lock(),
                KEY_O if !ctrl => launch_ocr(hwnd),
                _ => {}
            }
            0
        }
        WM_PAINT => 0,
        WM_DESTROY => {
            remember_last_pin();
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn ctrl_down() -> bool {
    unsafe { GetKeyState(VK_CONTROL as i32) < 0 }
}

fn shift_down() -> bool {
    unsafe { GetKeyState(VK_SHIFT as i32) < 0 }
}

fn remember_last_pin() {
    let Some(holder) = PIN.get() else { return };
    let Ok(pin) = holder.lock() else { return };
    if pin.path.exists() {
        let state = paths::last_pin_path();
        if let Some(parent) = state.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(state, pin.path.to_string_lossy().as_bytes());
    }
}

fn zoom(hwnd: HWND, delta: f32) {
    let Some(holder) = PIN.get() else { return };
    let Ok(mut pin) = holder.lock() else { return };
    if pin.locked {
        return;
    }
    let next = (pin.scale + delta).clamp(0.1, 5.0);
    if (next - pin.scale).abs() < f32::EPSILON {
        return;
    }
    let old_size = pin.size;
    let new_size = (
        (pin.frame.width as f32 * next).round().max(1.0) as i32,
        (pin.frame.height as f32 * next).round().max(1.0) as i32,
    );
    pin.scale = next;
    pin.size = new_size;
    unsafe {
        let mut rect: RECT = zero();
        GetWindowRect(hwnd, &mut rect);
        let mut cur: POINT = zero();
        GetCursorPos(&mut cur);
        let (nx, ny) =
            zoom_anchored_origin(rect.left, rect.top, cur.x, cur.y, old_size, new_size, PAD);
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            nx,
            ny,
            new_size.0 + PAD * 2,
            new_size.1 + PAD * 2,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    let _ = render(&pin);
}

fn apply_transform(hwnd: HWND, f: fn(&Frame) -> Frame) {
    let Some(holder) = PIN.get() else { return };
    let Ok(mut pin) = holder.lock() else { return };
    let next_frame = f(&pin.frame);
    let Ok(next_dib) = build_dib(&next_frame) else {
        return;
    };
    let old_size = pin.size;
    let new_size = (
        (next_frame.width as f32 * pin.scale).round().max(1.0) as i32,
        (next_frame.height as f32 * pin.scale).round().max(1.0) as i32,
    );
    pin.frame = next_frame;
    pin.src = next_dib;
    pin.size = new_size;
    pin.transformed = true;
    unsafe {
        let mut rect: RECT = zero();
        GetWindowRect(hwnd, &mut rect);
        // 围绕窗口中心保持居中
        let cx = rect.left + (old_size.0 + PAD * 2) / 2;
        let cy = rect.top + (old_size.1 + PAD * 2) / 2;
        let nx = cx - (new_size.0 + PAD * 2) / 2;
        let ny = cy - (new_size.1 + PAD * 2) / 2;
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            nx,
            ny,
            new_size.0 + PAD * 2,
            new_size.1 + PAD * 2,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    let _ = render(&pin);
}

/// Ctrl+滚轮：调整窗不透明度，不重新采样图片，只改混合系数。
fn fade(delta: f32) {
    let Some(holder) = PIN.get() else { return };
    let Ok(mut pin) = holder.lock() else { return };
    pin.opacity = (pin.opacity + delta).clamp(0.15, 1.0);
    let _ = render(&pin);
}

fn reset_zoom(hwnd: HWND) {
    let Some(holder) = PIN.get() else { return };
    let Ok(mut pin) = holder.lock() else { return };
    if pin.locked {
        return;
    }
    pin.scale = 1.0;
    pin.size = (pin.frame.width as i32, pin.frame.height as i32);
    unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            pin.size.0 + PAD * 2,
            pin.size.1 + PAD * 2,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    let _ = render(&pin);
}

fn copy(hwnd: HWND) {
    let Some(holder) = PIN.get() else { return };
    let Ok(pin) = holder.lock() else { return };
    let transformed = pin.transformed;
    let path = pin.path.to_string_lossy().into_owned();
    let frame = transformed.then(|| pin.frame.clone());
    drop(pin);
    let res = if let Some(frame) = frame {
        clipboard::write_image_bgra(&frame.bgra, frame.width, frame.height)
    } else {
        clipboard::write_image_file(&path)
    };
    match res {
        Ok(()) => toast(hwnd, tr("已复制贴图到剪贴板", "Pinned image copied")),
        Err(err) => toast(
            hwnd,
            &if is_en() {
                format!("Copy failed: {err}")
            } else {
                format!("复制失败: {err}")
            },
        ),
    }
}

fn launch_ocr(hwnd: HWND) {
    let exe = paths::sibling_exe("clippin-ocr");
    if !exe.exists() {
        toast(hwnd, "找不到 clippin-ocr.exe");
        return;
    }
    let Some(holder) = PIN.get() else { return };
    let Ok(pin) = holder.lock() else { return };
    let transformed = pin.transformed;
    let path = pin.path.clone();
    let frame = transformed.then(|| pin.frame.clone());
    drop(pin);

    let target = if let Some(frame) = frame {
        static OCR_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let seq = OCR_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = clippin_core::temp_image::ocr_temp_dir();
        match clippin_capture::screen::to_png_bytes(&frame).and_then(|bytes| {
            clippin_core::temp_image::create_owned(&dir, std::process::id(), seq, &bytes)
        }) {
            Ok(p) => p,
            Err(err) => {
                toast(hwnd, &format!("准备 OCR 图片失败: {err}"));
                return;
            }
        }
    } else {
        path
    };
    if let Err(err) = std::process::Command::new(exe).arg(&target).spawn() {
        toast(hwnd, &format!("启动文字识别失败: {err}"));
    }
}

fn save_as(hwnd: HWND) {
    let Some(holder) = PIN.get() else { return };
    let Ok(pin) = holder.lock() else { return };
    let source = pin.path.clone();
    let transformed = pin.transformed;
    let current_frame = pin.frame.clone();
    drop(pin);

    let mut buf = vec![0u16; 1024];
    let name = source
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "clippin.png".to_owned());
    for (i, c) in name.encode_utf16().take(buf.len() - 1).enumerate() {
        buf[i] = c;
    }
    let filter: Vec<u16> = "PNG 图片\0*.png\0JPG 图片\0*.jpg\0BMP 图片\0*.bmp\0所有文件\0*.*\0"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut ofn: OPENFILENAMEW = zero();
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = hwnd;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST;

    let ok = unsafe { GetSaveFileNameW(&mut ofn) };
    if ok == 0 {
        return;
    }
    let target = {
        let end = buf.iter().position(|c| *c == 0).unwrap_or(0);
        String::from_utf16_lossy(&buf[..end])
    };
    if target.is_empty() {
        return;
    }
    let is_png = Path::new(&target)
        .extension()
        .map(|e| e.eq_ignore_ascii_case("png"))
        .unwrap_or(false);
    let result = if !transformed && is_png {
        std::fs::copy(&source, &target)
            .map(|_| ())
            .map_err(|e| anyhow::anyhow!(e))
    } else {
        let format = Path::new(&target)
            .extension()
            .map(|e| e.to_string_lossy().into_owned())
            .unwrap_or_else(|| "png".to_owned());
        save_image(&current_frame, &target, &format, 92)
    };
    match result {
        Ok(()) => toast(
            hwnd,
            &if is_en() {
                format!("Saved to {target}")
            } else {
                format!("已保存到 {target}")
            },
        ),
        Err(err) => toast(
            hwnd,
            &if is_en() {
                format!("Save failed: {err}")
            } else {
                format!("保存失败: {err}")
            },
        ),
    }
}

fn open_external(hwnd: HWND) {
    let Some(holder) = PIN.get() else { return };
    let Ok(pin) = holder.lock() else { return };
    let path = pin.path.to_string_lossy().into_owned();
    drop(pin);
    let verb = wide("open");
    let file = wide(&path);
    unsafe {
        let ret = ShellExecuteW(
            hwnd,
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
        if ret as usize <= 32 {
            toast(hwnd, "打不开这张图，可能原文件已经被删了");
        }
    }
}

/// 优先走 daemon 非阻塞托盘提示，daemon 不在时退回弹窗。
fn toast(hwnd: HWND, text: &str) {
    let sent = ipc::call(&ipc::Request::Notify {
        title: tr("ClipPin 贴图", "ClipPin Pin").to_owned(),
        text: text.to_owned(),
        open_path: None,
    });
    if sent.is_err() {
        unsafe {
            let title = wide("ClipPin");
            let body = wide(text);
            MessageBoxW(
                hwnd,
                body.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONINFORMATION,
            );
        }
    }
}

unsafe fn show_menu(hwnd: HWND) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let (pass, top, locked, opacity) = PIN
        .get()
        .and_then(|m| {
            m.lock()
                .ok()
                .map(|p| (p.pass_through, p.topmost, p.locked, p.opacity))
        })
        .unwrap_or((false, true, false, 1.0));

    i18n::set_lang_str(&clippin_core::config::Config::load().language);
    let add = |text: &str, id: usize, flags: u32| {
        let w = wide(text);
        AppendMenuW(menu, flags | MF_STRING, id, w.as_ptr());
    };
    let check = |on: bool| if on { MF_CHECKED } else { 0 };

    add(tr("复制图像\tCtrl+C", "Copy Image\tCtrl+C"), MENU_COPY, 0);
    add(tr("识别文字（OCR）\tO", "Recognize Text (OCR)\tO"), MENU_OCR, 0);
    add(tr("保存图像...\tCtrl+S", "Save Image...\tCtrl+S"), MENU_SAVE, 0);
    add(
        tr("编辑（用默认图片程序打开）", "Open in Default Viewer"),
        MENU_EDIT,
        0,
    );
    add(tr("复制文件路径", "Copy File Path"), MENU_COPY_PATH, 0);
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());

    add(tr("原始大小\t0", "Original Size\t0"), MENU_ORIGINAL, 0);
    add(tr("顺时针旋转 90°\t1", "Rotate 90° CW\t1"), MENU_ROTATE_CW, 0);
    add(tr("逆时针旋转 90°\t2", "Rotate 90° CCW\t2"), MENU_ROTATE_CCW, 0);
    add(tr("水平翻转\t3", "Flip Horizontal\t3"), MENU_FLIP_H, 0);
    add(tr("垂直翻转\t4", "Flip Vertical\t4"), MENU_FLIP_V, 0);
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());

    let op100 = if is_en() {
        format!("Opacity 100% (Current {:.0}%)", opacity * 100.0)
    } else {
        format!("不透明度 100%（当前 {:.0}%）", opacity * 100.0)
    };
    add(&op100, MENU_OPAQUE_100, check(opacity > 0.9));
    add(
        tr("不透明度 80%", "Opacity 80%"),
        MENU_OPAQUE_80,
        check((opacity - 0.8).abs() < 0.05),
    );
    add(
        tr("不透明度 60%", "Opacity 60%"),
        MENU_OPAQUE_60,
        check((opacity - 0.6).abs() < 0.05),
    );
    add(
        tr("不透明度 40%", "Opacity 40%"),
        MENU_OPAQUE_40,
        check((opacity - 0.4).abs() < 0.05),
    );
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    add(
        tr("锁定位置与缩放\tL", "Lock Position & Zoom\tL"),
        MENU_LOCK,
        check(locked),
    );
    add(tr("鼠标穿透", "Click-Through"), MENU_PASS, check(pass));
    add(tr("窗口置顶", "Always on Top"), MENU_TOPMOST, check(top));
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    add(
        tr("关闭贴图\tEsc / 双击", "Close Pin\tEsc / Double-Click"),
        MENU_CLOSE,
        0,
    );

    let mut pt: POINT = zero();
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        menu,
        TPM_RIGHTBUTTON | TPM_RETURNCMD,
        pt.x,
        pt.y,
        0,
        hwnd,
        std::ptr::null(),
    );
    DestroyMenu(menu);
    match cmd as usize {
        MENU_COPY => copy(hwnd),
        MENU_OCR => launch_ocr(hwnd),
        MENU_SAVE => save_as(hwnd),
        MENU_EDIT => open_external(hwnd),
        MENU_ORIGINAL => reset_zoom(hwnd),
        MENU_ROTATE_CW => apply_transform(hwnd, rotate_90_cw),
        MENU_ROTATE_CCW => apply_transform(hwnd, rotate_90_ccw),
        MENU_FLIP_H => apply_transform(hwnd, flip_horizontal),
        MENU_FLIP_V => apply_transform(hwnd, flip_vertical),
        MENU_OPAQUE_100 => set_opacity(1.0),
        MENU_OPAQUE_80 => set_opacity(0.8),
        MENU_OPAQUE_60 => set_opacity(0.6),
        MENU_OPAQUE_40 => set_opacity(0.4),
        MENU_LOCK => toggle_lock(),
        MENU_PASS => toggle_pass(hwnd),
        MENU_TOPMOST => toggle_topmost(hwnd),
        MENU_COPY_PATH => {
            let path = PIN
                .get()
                .and_then(|m| m.lock().ok().map(|p| p.path.to_string_lossy().into_owned()));
            if let Some(path) = path {
                match clippin_core::clipboard::write_text(&path) {
                    Ok(()) => toast(hwnd, tr("已复制文件路径", "File path copied")),
                    Err(err) => toast(
                        hwnd,
                        &if is_en() {
                            format!("Copy failed: {err}")
                        } else {
                            format!("复制失败: {err}")
                        },
                    ),
                }
            }
        }
        MENU_CLOSE => {
            DestroyWindow(hwnd);
        }
        _ => {}
    }
}

fn set_opacity(value: f32) {
    let Some(holder) = PIN.get() else { return };
    let Ok(mut pin) = holder.lock() else { return };
    pin.opacity = value.clamp(0.15, 1.0);
    let _ = render(&pin);
}

fn toggle_lock() {
    let Some(holder) = PIN.get() else { return };
    let Ok(mut pin) = holder.lock() else { return };
    pin.locked = !pin.locked;
    let _ = render(&pin);
}

fn toggle_topmost(hwnd: HWND) {
    let Some(holder) = PIN.get() else { return };
    let Ok(mut pin) = holder.lock() else { return };
    pin.topmost = !pin.topmost;
    let after = if pin.topmost {
        HWND_TOPMOST
    } else {
        HWND_NOTOPMOST
    };
    drop(pin);
    unsafe {
        SetWindowPos(
            hwnd,
            after,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

fn toggle_pass(hwnd: HWND) {
    let Some(holder) = PIN.get() else { return };
    let Ok(mut pin) = holder.lock() else { return };
    pin.pass_through = !pin.pass_through;
    let flag = pin.pass_through;
    drop(pin);
    unsafe {
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        let next = if flag {
            ex | WS_EX_TRANSPARENT
        } else {
            ex & !WS_EX_TRANSPARENT
        };
        SetWindowLongW(hwnd, GWL_EXSTYLE, next as i32);
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_2x3() -> Frame {
        // 2x3 像素：用每个像素的 B 通道标记原始索引 0..6
        let mut bgra = Vec::new();
        for i in 0..6u8 {
            bgra.extend_from_slice(&[i, 10, 20, 255]);
        }
        Frame {
            x: 0,
            y: 0,
            width: 2,
            height: 3,
            bgra,
        }
    }

    #[test]
    fn pin_rotate_four_times_restores_original() {
        let f = sample_2x3();
        let r1 = rotate_90_cw(&f);
        assert_eq!((r1.width, r1.height), (3, 2));
        // 原左上角 (0,0)=0 顺时针 90° 后落到右上角 (2,0)
        assert_eq!(r1.bgra[2 * 4], 0);
        let r4 = rotate_90_cw(&rotate_90_cw(&rotate_90_cw(&r1)));
        assert_eq!((r4.width, r4.height), (f.width, f.height));
        assert_eq!(r4.bgra, f.bgra);
        // CW + CCW 互逆
        let back = rotate_90_ccw(&r1);
        assert_eq!(back.bgra, f.bgra);
    }

    #[test]
    fn pin_flip_horizontal_and_vertical_are_involutions() {
        let f = sample_2x3();
        let fh = flip_horizontal(&f);
        assert_eq!(fh.bgra[0], 1);
        assert_eq!(fh.bgra[4], 0);
        assert_eq!(flip_horizontal(&fh).bgra, f.bgra);

        let fv = flip_vertical(&f);
        assert_eq!(fv.bgra[0], 4);
        assert_eq!(flip_vertical(&fv).bgra, f.bgra);
    }

    #[test]
    fn pin_zoom_anchored_keeps_center_stationary() {
        // 窗口在 (100, 100)，内容 200x100，pad=6 → 中心在 (206, 156)
        // 光标就在中心，放大 2 倍成 400x200 → 新左上角应在 (0, 50) 附近使中心仍为 (206, 156)
        let (nx, ny) = zoom_anchored_origin(100, 100, 206, 156, (200, 100), (400, 200), 6);
        assert_eq!(nx, 0);
        assert_eq!(ny, 50);
    }

    #[test]
    fn pin_parses_hex_color_strings() {
        assert_eq!(parse_hex_color("#155BD7"), Some([0x15, 0x5B, 0xD7]));
        assert_eq!(parse_hex_color("  #ff00aa  "), Some([0xFF, 0x00, 0xAA]));
        assert_eq!(parse_hex_color("155BD7"), None);
        assert_eq!(parse_hex_color("#12345"), None);
        assert_eq!(parse_hex_color("#ZZZZZZ"), None);
    }
}
