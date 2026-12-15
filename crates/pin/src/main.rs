#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! 贴图窗口：把一张图钉在桌面最上层。
//!
//! 用分层窗口（WS_EX_LAYERED + UpdateLayeredWindow）而不是普通窗口，
//! 这样 PNG 的透明区域真的是透明的，也不用自己处理 WM_ERASEBKGND 闪烁。
//! 一个进程只管一张图，关掉就退，常驻内存只有图本身 + 一块缩放缓冲。

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use anyhow::{Context, Result};
use myco_capture::dib::{premultiply, Dib};
use myco_capture::screen::{load_png, save_image, Frame};
use myco_core::clipboard;

use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    GetDC, GetMonitorInfoW, MonitorFromWindow, ReleaseDC, SetStretchBltMode, StretchBlt,
    AC_SRC_ALPHA, BLENDFUNCTION, HALFTONE, MONITORINFO, MONITOR_DEFAULTTOPRIMARY, SRCCOPY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetSaveFileNameW, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::Win32::UI::Shell::ShellExecuteW;

const CLASS_NAME: &str = "MycoPinWindow";

const MENU_COPY: usize = 1;
const MENU_SAVE: usize = 2;
const MENU_EDIT: usize = 3;
const MENU_ORIGINAL: usize = 4;
const MENU_OPAQUE_100: usize = 5;
const MENU_OPAQUE_80: usize = 6;
const MENU_OPAQUE_60: usize = 7;
const MENU_PASS: usize = 8;
const MENU_TOPMOST: usize = 9;
const MENU_COPY_PATH: usize = 10;
const MENU_CLOSE: usize = 11;

const KEY_ESCAPE: u32 = 0x1B;
const KEY_C: u32 = 0x43;
const KEY_S: u32 = 0x53;

/// 贴图四周留出的边距：1px 亮色描边 + 向外渐隐的白色柔光，
/// 比之前的粗黑框轻很多，深色背景上也能看出边界。
const PAD: i32 = 6;
/// 描边颜色：接近白，但不是纯白，避免在浅色桌面上刺眼。
const RIM: [u8; 3] = [236, 240, 246];

struct Pin {
    hwnd: HWND,
    path: PathBuf,
    src: Dib,
    /// 当前缩放（1.0 = 原尺寸像素）。
    scale: f32,
    /// 当前显示尺寸。
    size: (i32, i32),
    /// 原图尺寸。
    native: (u32, u32),
    /// 整图不透明度（Ctrl+滚轮调），1.0 完全不透明。
    opacity: f32,
    /// 鼠标穿透：开着时点不到这张贴图，方便在下面操作别的窗口。
    pass_through: bool,
}

static PIN: OnceLock<Mutex<Pin>> = OnceLock::new();

// Pin 里存着窗口句柄，只在创建它的 UI 线程上访问；放在静态变量里只是为了
// 让 wndproc 回调能在没有 self 的情况下取到状态（Windows 回调的固定套路）。
unsafe impl Send for Pin {}

fn zero<T>() -> T {
    unsafe { std::mem::zeroed() }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn main() -> Result<()> {
    let path = std::env::args()
        .nth(1)
        .filter(|s| !s.starts_with('-'))
        .context("用法: myco-pin <图片路径>")?;
    let path = PathBuf::from(path);
    let frame = load_png(&path.to_string_lossy()).context("读不到图片")?;
    let native = (frame.width, frame.height);

    let mut bgra = frame.bgra;
    premultiply(&mut bgra);
    let src = Dib::new(frame.width, frame.height)?;
    src.copy_from(&bgra);
    drop(bgra);

    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        run(path, src, native)
    }
}

unsafe fn run(path: PathBuf, src: Dib, native: (u32, u32)) -> Result<()> {
    let instance = GetModuleHandleW(std::ptr::null());
    let mut wc: WNDCLASSW = zero();
    wc.lpfnWndProc = Some(wndproc);
    wc.hInstance = instance;
    wc.hCursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
    let class_name = wide(CLASS_NAME);
    wc.lpszClassName = class_name.as_ptr();
    if RegisterClassW(&wc) == 0 && GetLastError() != 1410 {
        anyhow::bail!("RegisterClassW 失败: {}", GetLastError());
    }

    let scale = initial_scale(native);
    let size = (
        (native.0 as f32 * scale).round().max(1.0) as i32,
        (native.1 as f32 * scale).round().max(1.0) as i32,
    );
    let outer_size = (size.0 + PAD * 2, size.1 + PAD * 2);
    let pos = centered(outer_size);

    let title = wide("PickBoard pin");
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
        src,
        scale,
        size,
        native,
        opacity: 1.0,
        pass_through: false,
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
    let sx = (w as f32 * 0.85) / native.0 as f32;
    let sy = (h as f32 * 0.85) / native.1 as f32;
    sx.min(sy).min(1.0).max(0.05)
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

/// 把 `src` 按 scale 重采样，再叠上描边与阴影，最后交给 UpdateLayeredWindow。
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

    let mut out = Dib::new(ow as u32, oh as u32)?;
    // 手工拼画布：图 + 1px 亮色描边 + 向外渐隐的白色柔光。
    // 不走 GDI 的 BitBlt —— 它会把 32bpp 的 alpha 通道清掉，图会整片变透明。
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
                } else if d == 1 {
                    // 贴着图的一圈：亮色实线
                    bits[o] = RIM[2];
                    bits[o + 1] = RIM[1];
                    bits[o + 2] = RIM[0];
                    bits[o + 3] = 210;
                } else {
                    // 再往外：白色柔光，按距离平方衰减（premultiplied）
                    let t = (d - 1) as f32 / (pad - 1).max(1) as f32;
                    let a = (70.0 * (1.0 - t) * (1.0 - t)) as u8;
                    bits[o] = a;
                    bits[o + 1] = a;
                    bits[o + 2] = a;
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
        let mut dst = POINT {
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
            pin.hwnd,
            screen,
            &mut dst,
            &size,
            out.dc,
            &src_pt,
            0,
            &blend,
            ULW_ALPHA,
        );
        ReleaseDC(std::ptr::null_mut(), screen);
        if ok == 0 {
            anyhow::bail!("UpdateLayeredWindow 失败: {}", GetLastError());
        }
    }
    Ok(())
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_LBUTTONDOWN => {
            // 有别的置顶窗口盖上来时，点一下先把自己抢回最上层
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            // 直接交给系统的「拖动标题栏」逻辑，省掉自己算偏移。
            ReleaseCapture();
            SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as WPARAM, 0);
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as i16) as i32 / 120;
            if ctrl_down() {
                fade(hwnd, delta as f32 * 0.08);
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
            match wparam as u32 {
                KEY_ESCAPE => {
                    DestroyWindow(hwnd);
                }
                KEY_C if ctrl => copy(hwnd),
                KEY_S if ctrl => save_as(hwnd),
                _ => {}
            }
            0
        }
        WM_PAINT => 0, // 分层窗口内容由 DWM 保存，不需要重画
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn ctrl_down() -> bool {
    unsafe {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL};
        GetKeyState(VK_CONTROL as i32) < 0
    }
}

fn zoom(hwnd: HWND, delta: f32) {
    let Some(holder) = PIN.get() else { return };
    let Ok(mut pin) = holder.lock() else { return };
    let next = (pin.scale + delta).clamp(0.1, 5.0);
    if (next - pin.scale).abs() < f32::EPSILON {
        return;
    }
    pin.scale = next;
    pin.size = (
        (pin.native.0 as f32 * next).round().max(1.0) as i32,
        (pin.native.1 as f32 * next).round().max(1.0) as i32,
    );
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

/// Ctrl+滚轮：调整窗不透明度，不重新采样图片，只改混合系数。
fn fade(hwnd: HWND, delta: f32) {
    let Some(holder) = PIN.get() else { return };
    let Ok(mut pin) = holder.lock() else { return };
    pin.opacity = (pin.opacity + delta).clamp(0.15, 1.0);
    let _ = render(&pin);
    let _ = hwnd;
}

fn reset_zoom(hwnd: HWND) {
    let Some(holder) = PIN.get() else { return };
    let Ok(mut pin) = holder.lock() else { return };
    pin.scale = 1.0;
    pin.size = (pin.native.0 as i32, pin.native.1 as i32);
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
    let path = pin.path.to_string_lossy().into_owned();
    drop(pin);
    if let Err(err) = clipboard::write_image_file(&path) {
        toast(hwnd, &format!("复制失败: {err}"));
    }
}

fn save_as(hwnd: HWND) {
    let Some(holder) = PIN.get() else { return };
    let Ok(pin) = holder.lock() else { return };
    let source = pin.path.clone();
    drop(pin);

    let mut buf = vec![0u16; 1024];
    let name = source
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "myco.png".to_owned());
    for (i, c) in name.encode_utf16().take(buf.len() - 1).enumerate() {
        buf[i] = c;
    }
    let filter: Vec<u16> = "图片\0*.png;*.jpg\0所有文件\0*.*\0"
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
    let result = if Path::new(&target)
        .extension()
        .map(|e| e.eq_ignore_ascii_case("png"))
        .unwrap_or(false)
    {
        std::fs::copy(&source, &target)
            .map(|_| ())
            .map_err(|e| anyhow::anyhow!(e))
    } else {
        reload_frame(&source).and_then(|frame| {
            let format = Path::new(&target)
                .extension()
                .map(|e| e.to_string_lossy().into_owned())
                .unwrap_or_else(|| "png".to_owned());
            save_image(&frame, &target, &format, 92)
        })
    };
    match result {
        Ok(()) => toast(hwnd, "已保存"),
        Err(err) => toast(hwnd, &format!("保存失败: {err}")),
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
        // ShellExecuteW 返回值 >32 才算成功
        if ret as usize <= 32 {
            toast(hwnd, "打不开这张图，可能原文件已经被删了");
        }
    }
}

fn reload_frame(path: &Path) -> Result<Frame> {
    load_png(&path.to_string_lossy())
}

unsafe fn notify(hwnd: HWND, text: &str) {
    let title = wide("PickBoard");
    let body = wide(text);
    MessageBoxW(hwnd, body.as_ptr(), title.as_ptr(), MB_OK | MB_ICONINFORMATION);
}

fn toast(hwnd: HWND, text: &str) {
    unsafe { notify(hwnd, text) };
}

unsafe fn show_menu(hwnd: HWND) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let (pass, top, opacity) = PIN
        .get()
        .and_then(|m| m.lock().ok().map(|p| (p.pass_through, true, p.opacity)))
        .unwrap_or((false, true, 1.0));
    let _ = top;

    let add = |text: &str, id: usize, flags: u32| {
        let w = wide(text);
        AppendMenuW(menu, flags | MF_STRING, id, w.as_ptr());
    };

    add("复制图像", MENU_COPY, 0);
    add("保存图像...", MENU_SAVE, 0);
    add("编辑（用默认图片程序打开）", MENU_EDIT, 0);
    add("复制文件路径", MENU_COPY_PATH, 0);
    add("原始大小", MENU_ORIGINAL, 0);
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());

    let check = |on: bool| if on { MF_CHECKED } else { 0 };
    add(
        &format!("不透明度 100%（当前 {:.0}%）", opacity * 100.0),
        MENU_OPAQUE_100,
        check(opacity > 0.9),
    );
    add("不透明度 80%", MENU_OPAQUE_80, check((opacity - 0.8).abs() < 0.05));
    add("不透明度 60%", MENU_OPAQUE_60, check((opacity - 0.6).abs() < 0.05));
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    add("鼠标穿透", MENU_PASS, check(pass));
    add("窗口置顶", MENU_TOPMOST, MF_CHECKED);
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    add("删除贴图", MENU_CLOSE, 0);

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
        MENU_SAVE => save_as(hwnd),
        MENU_EDIT => open_external(hwnd),
        MENU_ORIGINAL => reset_zoom(hwnd),
        MENU_OPAQUE_100 => set_opacity(hwnd, 1.0),
        MENU_OPAQUE_80 => set_opacity(hwnd, 0.8),
        MENU_OPAQUE_60 => set_opacity(hwnd, 0.6),
        MENU_PASS => toggle_pass(hwnd),
        MENU_TOPMOST => {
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
        MENU_COPY_PATH => {
            let path = PIN
                .get()
                .and_then(|m| m.lock().ok().map(|p| p.path.to_string_lossy().into_owned()));
            if let Some(path) = path {
                match myco_core::clipboard::write_text(&path) {
                    Ok(()) => toast(hwnd, "已复制文件路径"),
                    Err(err) => toast(hwnd, &format!("复制失败: {err}")),
                }
            }
        }
        MENU_CLOSE => {
            DestroyWindow(hwnd);
        }
        _ => {}
    }
}

fn set_opacity(hwnd: HWND, value: f32) {
    let Some(holder) = PIN.get() else { return };
    let Ok(mut pin) = holder.lock() else { return };
    pin.opacity = value.clamp(0.15, 1.0);
    let _ = render(&pin);
    let _ = hwnd;
}

/// 鼠标穿透：加上 WS_EX_TRANSPARENT，点击直接落到下面的窗口，
/// 再点一次取消（快捷键还是 Ctrl+滚轮那套，这里给个菜单开关）。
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
