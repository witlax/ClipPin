#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! 截图覆盖层：铺满虚拟桌面的置顶窗口，先把屏幕抓成位图当底，
//! 拖框选区 → 标注 → 复制 / 保存 / 贴图。
//!
//! 为什么不用 egui：覆盖层要在几千万像素上逐帧重绘、而且是「按一下热键必须立刻出现」；
//! 直接 GDI BitBlt + AlphaBlend 的常驻开销只有一张截图 + 一块后备缓冲，
//! 比临时拉起一个 OpenGL 上下文（~100MB 私有内存、首帧几百毫秒）划算得多。

mod annotate;
mod glass;
mod toolbar;

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use anyhow::{Context, Result};
use annotate::{Shape, Tool, PALETTE};
use myco_capture::dib::Dib;
use myco_capture::screen::{capture_screen, save_image, Frame};
use myco_core::config::Config;
use myco_core::paths;
use myco_core::{clipboard, ipc};

use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    AlphaBlend, BeginPaint, BitBlt, CreatePen, CreateSolidBrush, DeleteObject, EndPaint, GetDC,
    GetStockObject, InvalidateRect, LineTo, MoveToEx, Rectangle, ReleaseDC, SelectObject,
    SetStretchBltMode, StretchBlt, UpdateWindow, BLENDFUNCTION, COLORONCOLOR, HDC, HOLLOW_BRUSH,
    PAINTSTRUCT, PS_SOLID, SRCCOPY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{GetCurrentProcessId, Sleep};
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

const CLASS_NAME: &str = "MycoOverlayWindow";

/// 工具栏收尾用：回投给自己，避免在按钮点击里直接销毁窗口。
const WM_FINISH: u32 = WM_APP + 1;
/// 滚动长截图：钩子旁听到滚轮，回投这个消息通知主线程抓一帧。
const WM_SCROLL_TICK: u32 = WM_APP + 2;
/// 悬停气泡的定时器 id（鼠标停住时用它补一次重绘）
const TIMER_HOVER: usize = 1;
/// 滚一格之后等多少毫秒再抓：等下方窗口把新内容画出来。
const SCROLL_SETTLE_MS: u32 = 320;

// 直接用数值，避免 VIRTUAL_KEY(u16) 常量和 u32 的 iparam 匹配不上。
// 只有「取消 / 确认」这类不开放配置的键写在这里，其余都走 Config 的 key_shot_*。
const KEY_ESCAPE: u32 = 0x1B;
const KEY_RETURN: u32 = 0x0D;
const KEY_BRACKET_LEFT: u32 = 0xDB;
const KEY_BRACKET_RIGHT: u32 = 0xDD;
const KEY_DELETE: u32 = 0x2E;

/// SetWindowDisplayAffinity 的「不参与抓屏」标志（Win10 2004+）。
const WDA_EXCLUDE: u32 = 0x11;
/// DWMWA_EXTENDED_FRAME_BOUNDS：贴着视觉边界的窗口矩形，比 GetWindowRect 准。
const DWMWA_FRAME_BOUNDS: u32 = 9;

/// 滚动长截图的输入通路。
///
/// 覆盖层是全屏 topmost，用户的滚轮一定是先到我们这里（不会自己落到下面的窗口），
/// 所以：低层鼠标钩子只「数一下并记住方向」，真正的滚动由我们注入给光标下的那个窗口 ——
/// 注入前必须先把前台焦点交给它，否则真实滚轮会被系统发给前台窗口（也就是我们自己）。
static SCROLL_ON: AtomicBool = AtomicBool::new(false);
static TICKS: AtomicU32 = AtomicU32::new(0);
static DELTA: AtomicI32 = AtomicI32::new(0);
static OVERLAY_HWND: AtomicIsize = AtomicIsize::new(0);
static MOUSE_HOOK: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn ll_mouse(ncode: i32, iparam: usize, lparam: isize) -> isize {
    if ncode >= 0 && SCROLL_ON.load(Ordering::Relaxed) && iparam as u32 == WM_MOUSEWHEEL {
        let hwnd = OVERLAY_HWND.load(Ordering::Relaxed);
        if hwnd != 0 {
            // MSLLHOOKSTRUCT.mouseData 的高位字就是滚轮的 ±120
            let info = &*(lparam as *const MSLLHOOKSTRUCT);
            let delta = ((info.mouseData >> 16) as i16) as i32;
            DELTA.store(if delta == 0 { -120 } else { delta }, Ordering::Relaxed);
            TICKS.fetch_add(1, Ordering::Relaxed);
            PostMessageW(hwnd as HWND, WM_SCROLL_TICK, 0, 0);
        }
    }
    CallNextHookEx(std::ptr::null_mut(), ncode, iparam, lparam)
}

unsafe fn scroll_hook(on: bool, hwnd: HWND) {
    OVERLAY_HWND.store(hwnd as isize, Ordering::Relaxed);
    if on {
        SCROLL_ON.store(true, Ordering::Relaxed);
        if MOUSE_HOOK.load(Ordering::Relaxed) == 0 {
            let module = GetModuleHandleW(std::ptr::null());
            let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(ll_mouse), module, 0);
            MOUSE_HOOK.store(hook as isize, Ordering::Relaxed);
        }
    } else {
        SCROLL_ON.store(false, Ordering::Relaxed);
        TICKS.store(0, Ordering::Relaxed);
        let hook = MOUSE_HOOK.swap(0, Ordering::Relaxed);
        if hook != 0 {
            UnhookWindowsHookEx(hook as *mut std::ffi::c_void);
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// 拖框选区。
    Selecting,
    /// 选区已定，标注中。
    Annotating,
    /// 滚动长截图：滚轮转发给下方窗口，逐帧拼起来。
    Scrolling,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Finish {
    /// 复制到剪贴板（回车 / Ctrl+C）。
    Copy,
    /// 存文件（Ctrl+S）。
    Save,
    /// 贴到桌面（Ctrl+P）。
    Pin,
    /// 识别文字（OCR）。
    Ocr,
}

use toolbar::{Btn, Group};

/// 滚动长截图的累积状态。
struct Scroll {
    /// 抓取区域（覆盖层本地坐标）。
    rect: (i32, i32, i32, i32),
    /// 首帧。方向（纵向/横向）要等真正滚动一下才判得出来，先把它存着当底图。
    first: Option<Dib>,
    /// 拼接缓冲。纵向拉伸时宽固定、高增长；横向拉伸时高固定、宽增长。
    buf: Option<Dib>,
    /// 拼接方向：0 = 未判定，1 = 纵向（上下滚），2 = 横向（左右滚）。
    axis: u8,
    /// 已用像素：纵向是行数，横向是列数。
    used: i32,
    /// 缓冲容量（像素）：纵向是最大行数，横向是最大列数。
    cap: i32,
    /// 最近一帧，画给用户看（覆盖层挡住了下方窗口），也是算位移的参照帧。
    last: Option<Dib>,
    /// 首帧的静态尾部是否已经从画布上裁掉
    trimmed: bool,
}

struct App {
    canvas: Dib,
    back: Dib,
    origin: (i32, i32),
    width: i32,
    height: i32,
    config: Config,
    phase: Phase,
    anchor: Option<(i32, i32)>,
    cursor: (i32, i32),
    dragging: bool,
    sel: Option<(i32, i32, i32, i32)>,
    tool: Tool,
    color_index: usize,
    width_px: i32,
    shapes: Vec<Shape>,
    /// 撤下来的图元，Ctrl+Y 放回去。
    redo: Vec<Shape>,
    draft: Option<Shape>,
    text_buf: String,
    text_at: Option<(i32, i32)>,
    /// 正在改哪个已有文字标注（None = 新建）。
    text_edit: Option<usize>,
    /// 点选中的标注下标，Delete 删掉它。
    selected: Option<usize>,
    /// 取色器取到的颜色，作为第 6 个色块。
    custom: [u8; 3],
    /// 滚动长截图的累积状态。
    scroll: Option<Scroll>,
    /// 滚动长截图拼好的结果，标注和导出都拿它当底图。
    scroll_result: Option<Dib>,
    /// 序号工具的下一个数字。
    next_number: u32,
    /// 鼠标压着的按钮，用来做 hover 高亮。
    hover: Option<Btn>,
    /// 悬停开始计时，停够 500ms 才弹气泡。
    hover_token: std::time::Instant,
    /// 展开中的二级弹层。
    popup: Option<Group>,
    /// 用户把工具栏拖走后的偏移（相对"选区右下"的默认位置）。
    bar_offset: (i32, i32),
    /// 正在拖工具栏：记下鼠标按下时相对工具栏左上角的偏移。
    bar_drag: Option<(i32, i32)>,
    /// 正在挪选区：记下按下时的选区 + 起点。
    sel_grab: Option<(i32, i32, i32, i32, i32, i32)>,
    /// 光标下识别到的窗口矩形，选择阶段画高亮、单击选整窗。
    win_hover: Option<(i32, i32, i32, i32)>,
    hint: Option<String>,
}

static APP: OnceLock<Mutex<App>> = OnceLock::new();

impl App {
    /// 当前颜色：前 5 个来自调色板，第 6 个是取色器抓的自定义色。
    fn color(&self) -> [u8; 3] {
        PALETTE.get(self.color_index).copied().unwrap_or(self.custom)
    }

    /// 底图取样：滚动长截图时取拼接结果，否则取冻结帧。
    fn sample(&self, sx: i32, sy: i32) -> [u8; 3] {
        match (&self.scroll_result, self.sel) {
            (Some(result), Some((x0, y0, _, _))) => result.pixel(sx - x0, sy - y0),
            _ => self.canvas.pixel(sx, sy),
        }
    }

    /// 序号标注永远 1..n 连续：删掉中间一个之后要重排。
    fn renumber(&mut self) {
        let mut next = 1;
        for shape in self.shapes.iter_mut() {
            if shape.tool == Tool::Number {
                shape.text = next.to_string();
                next += 1;
            }
        }
        self.next_number = next;
    }

    fn hit_shape(&self, pt: (i32, i32)) -> Option<usize> {
        self.shapes.iter().enumerate().rev().find_map(|(i, shape)| {
            let (x0, y0, x1, y1) = shape.bounds();
            let pad = 3;
            (pt.0 >= x0 - pad && pt.0 <= x1 + pad && pt.1 >= y0 - pad && pt.1 <= y1 + pad)
                .then_some(i)
        })
    }

    fn hit_text(&self, pt: (i32, i32)) -> Option<usize> {
        self.shapes.iter().enumerate().rev().find_map(|(i, shape)| {
            if shape.tool != Tool::Text {
                return None;
            }
            let (x0, y0, x1, y1) = shape.bounds();
            let pad = 4;
            (pt.0 >= x0 - pad && pt.0 <= x1 + pad && pt.1 >= y0 - pad && pt.1 <= y1 + pad)
                .then_some(i)
        })
    }

    fn delete_selected(&mut self) -> bool {
        let Some(index) = self.selected else {
            return false;
        };
        if index < self.shapes.len() {
            self.shapes.remove(index);
            self.renumber();
            self.redo.clear();
        }
        self.selected = None;
        true
    }
}

fn zero<T>() -> T {
    unsafe { std::mem::zeroed() }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn main() -> Result<()> {
    let config = Config::load();
    unsafe {
        // 必须在建窗口之前：否则拿到的是缩放后的逻辑坐标，截出来会错位。
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let frame = {
        let mut frame = capture_screen().context("抓屏失败")?;
        // HDR / 独占全屏时 BitBlt 会给一张全黑图：退到抓前台窗口，至少能截到东西
        if myco_capture::looks_blank(&frame) {
            match myco_capture::capture_window(0) {
                Ok(iin) => {
                    log(&format!(
                        "BitBlt 拿到黑屏，退回 PrintWindow：{}x{}",
                        iin.width, iin.height
                    ));
                    frame = iin;
                }
                Err(err) => log(&format!("黑屏且回退失败：{err}")),
            }
        }
        frame
    };
    let canvas = Dib::from_frame(&frame)?;
    let back = Dib::new(frame.width, frame.height)?;
    let (origin, width, height) =
        ((frame.x, frame.y), frame.width as i32, frame.height as i32);
    drop(frame);

    let app = App {
        canvas,
        back,
        origin,
        width,
        height,
        config,
        phase: Phase::Selecting,
        anchor: None,
        cursor: (width / 2, height / 2),
        dragging: false,
        sel: None,
        tool: Tool::Move,
        color_index: 0,
        width_px: 3,
        shapes: Vec::new(),
        redo: Vec::new(),
        draft: None,
        text_buf: String::new(),
        text_at: None,
        text_edit: None,
        selected: None,
        custom: PALETTE[0],
        scroll: None,
        scroll_result: None,
        next_number: 1,
        hover: None,
        hover_token: std::time::Instant::now(),
        popup: None,
        bar_offset: (0, 0),
        bar_drag: None,
            sel_grab: None,
        win_hover: None,

        hint: None,
    };
    let _ = APP.set(Mutex::new(app));

    unsafe { run(origin, width, height) }
}

/// 自绘的小十字光标：32×32 单色位图，白线 + 右下 1px 黑影。
///
/// 系统 `IDC_CROSS` 是撑满 32px 的大十字，截图上显得笨重；这里把臂长收到 8px、
/// 中间留 7px 空隙，落在像素上是个"准星"而不是"大十字"。
unsafe fn small_cross() -> windows_sys::Win32::UI::WindowsAndMessaging::HCURSOR {
    static CACHE: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
    let h = *CACHE.get_or_init(|| {
        const S: i32 = 32;
        const CX: i32 = 15;
        const CY: i32 = 15;
        let mut and_bits = [0u8; (S * S / 8) as usize];
        let mut xor_bits = [0u8; (S * S / 8) as usize];
        let mut put = |x: i32, y: i32, white: bool| {
            if !(0..S).contains(&x) || !(0..S).contains(&y) {
                return;
            }
            let idx = (y * S + x) as usize;
            let byte = idx / 8;
            let bit = 0x80 >> (idx % 8);
            and_bits[byte] &= !bit; // AND=0 → 该像素不透明
            if white {
                xor_bits[byte] |= bit;
            } else {
                xor_bits[byte] &= !bit;
            }
        };
        let on_cross = |x: i32, y: i32| {
            let v = x == CX && ((4..=11).contains(&y) || (19..=26).contains(&y));
            let h = y == CY && ((4..=11).contains(&x) || (19..=26).contains(&x));
            v || h
        };
        for y in 0..S {
            for x in 0..S {
                if on_cross(x, y) {
                    put(x, y, true);
                } else if on_cross(x - 1, y - 1) {
                    // 左上侧描一层黑边，浅色背景下也看得清
                    put(x, y, false);
                }
            }
        }
        let inst = GetModuleHandleW(std::ptr::null());
        CreateCursor(
            inst,
            CX,
            CY,
            S,
            S,
            and_bits.as_ptr() as *const core::ffi::c_void,
            xor_bits.as_ptr() as *const core::ffi::c_void,
        ) as isize
    });
    h as windows_sys::Win32::UI::WindowsAndMessaging::HCURSOR
}

unsafe fn run(origin: (i32, i32), width: i32, height: i32) -> Result<()> {
    let instance = GetModuleHandleW(std::ptr::null());
    let mut ic: WNDCLASSW = zero();
    ic.style = CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS;
    ic.lpfnWndProc = Some(wndproc);
    ic.hInstance = instance;
    ic.hCursor = small_cross();
    let class_name = wide(CLASS_NAME);
    ic.lpszClassName = class_name.as_ptr();
    if RegisterClassW(&ic) == 0 && GetLastError() != 1410 {
        anyhow::bail!("RegisterClassW 失败: {}", GetLastError());
    }

    let title = wide("myco overlay");
    // 只用 TOPMOST，不加 TOOLWINDOW：
    // TOOLWINDOW 的窗口永远当不了前台窗口，滚动长截图就没法把焦点交给下面的窗口，
    // 真实滚轮也就到不了它身上。代价是覆盖层在极短时间里会出现在 Alt+Tab 列表里。
    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST,
        class_name.as_ptr(),
        title.as_ptr(),
        WS_POPUP,
        origin.0,
        origin.1,
        width,
        height,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        instance,
        std::ptr::null(),
    );
    if hwnd.is_null() {
        anyhow::bail!("CreateWindowExW 失败: {}", GetLastError());
    }
    OVERLAY_HWND.store(hwnd as isize, Ordering::Relaxed);
    // 工具栏要用内嵌的图标字体（PUA 字形），GDI 只有注册过才画得出来
    glass::ensure_font();

    // 先画一帧再显示，避免先闪一下桌面。
    ShowWindow(hwnd, SW_SHOW);
    // 任务栏本身是 topmost，不主动抢一次的话它会压在我们上面：
    // 鼠标拖到底部（任务栏那一条）松手时事件被它吃掉，选区就卡在选择态、工具栏也不出来。
    SetWindowPos(
        hwnd,
        HWND_TOPMOST,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
    );
    force_foreground(hwnd);
    SetFocus(hwnd);
    SetCapture(hwnd);
    UpdateWindow(hwnd);

    let mut msg: MSG = zero();
    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    Ok(())
}

fn force_foreground(hwnd: HWND) {
    unsafe {
        use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetForegroundWindow, GetWindowThreadProcessId,
        };
        // 覆盖层带 WS_EX_TOOLWINDOW 时永远当不了前台窗口，只能靠挂线程；
        // 这里不再依赖 SetForegroundWindow 的返回值（它会假成功）。
        let fg = GetForegroundWindow();
        let fg_thread = GetWindowThreadProcessId(fg, std::ptr::null_mut());
        let me = GetCurrentThreadId();
        let attach = fg_thread != 0 && fg_thread != me;
        if attach {
            AttachThreadInput(me, fg_thread, 1);
        }
        SetForegroundWindow(hwnd);
        if attach {
            AttachThreadInput(me, fg_thread, 0);
        }
        let fg_thread = GetWindowThreadProcessId(fg, std::ptr::null_mut());
        let me = GetCurrentThreadId();
        if fg_thread != 0 && fg_thread != me {
            AttachThreadInput(me, fg_thread, 1);
            SetForegroundWindow(hwnd);
            AttachThreadInput(me, fg_thread, 0);
        }
    }
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    iparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        // 工具栏按「复制/保存/贴图」时，回投一条消息再收尾：
        // 不能在按钮处理里直接 DestroyWindow，那样 paint 还没结束。
        WM_FINISH => {
            let finish = match iparam as u8 {
                0 => Finish::Copy,
                1 => Finish::Save,
                3 => Finish::Ocr,
                _ => Finish::Pin,
            };
            finish_capture(hwnd, finish);
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zero();
            let hdc = BeginPaint(hwnd, &mut ps);
            if let Some(app) = APP.get() {
                if let Ok(mut app) = app.lock() {
                    paint(hdc, &mut app);
                }
            }
            EndPaint(hwnd, &ps);
            0
        }
        WM_TIMER => {
            if iparam == TIMER_HOVER {
                KillTimer(hwnd, TIMER_HOVER);
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_MOUSEMOVE => {
            let pt = mouse_point(lparam);
            if let Some(app) = APP.get() {
                if let Ok(mut app) = app.lock() {
                    app.cursor = pt;
                    // 拖工具栏：偏移量跟着鼠标走，位置由布局函数夹进屏幕
                    if let Some(grab) = app.bar_drag {
                        app.bar_offset.0 += pt.0 - grab.0;
                        app.bar_offset.1 += pt.1 - grab.1;
                        app.bar_drag = Some(pt);
                    }
                    // 工具栏 hover：换了按钮才重新计时，气泡就不会一直闪
                    let hover = toolbar::layout(&app).and_then(|bar| bar.hit(pt));
                    if hover != app.hover {
                        app.hover = hover;
                        app.hover_token = std::time::Instant::now();
                        // 鼠标停住后不会再有 WM_MOUSEMOVE，用定时器补一帧把气泡亮出来
                        if hover.is_some() {
                            SetTimer(hwnd, TIMER_HOVER, 520, None);
                        } else {
                            KillTimer(hwnd, TIMER_HOVER);
                        }
                    }
                    // 鼠标一动就自己定一次光标：新进程刚起时系统会给一个"转圈"
                    // （IDC_APPSTARTING），只在 WM_SETCURSOR 里设会被它压住，
                    // 走一次 WM_MOUSEMOVE 就彻底顶掉了。
                    let inside_sel = app.sel.is_some_and(|s| {
                        pt.0 > s.0 && pt.0 < s.2 && pt.1 > s.1 && pt.1 < s.3
                    });
                    let cur = if hover.is_some() {
                        LoadCursorW(std::ptr::null_mut(), IDC_ARROW)
                    } else if inside_sel && app.phase == Phase::Annotating && app.tool == Tool::Move {
                        LoadCursorW(std::ptr::null_mut(), IDC_SIZEALL)
                    } else {
                        small_cross()
                    };
                    SetCursor(cur);

                    // 选择阶段没拖框时，跟随鼠标识别下面的窗口
                    if app.phase == Phase::Selecting && !app.dragging {
                        app.win_hover = top_window_under_cursor(hwnd, app.origin).map(|hit| hit.rect);
                    } else {
                        app.win_hover = None;
                    }
                    // 挪选区：按住选区内部拖，整体跟着走（夹在画布内）
                    if let Some((x0, y0, x1, y1, px, py)) = app.sel_grab {
                        let (dx, dy) = (pt.0 - px, pt.1 - py);
                        let (w, h) = (x1 - x0, y1 - y0);
                        let nx = (x0 + dx).clamp(0, (app.width - w).max(0));
                        let ny = (y0 + dy).clamp(0, (app.height - h).max(0));
                        app.sel = Some((nx, ny, nx + w, ny + h));
                    }
                    if app.dragging {
                        match app.phase {
                            Phase::Selecting | Phase::Scrolling => {}
                            Phase::Annotating => {
                                if let Some(draft) = app.draft.as_mut() {
                                    draft.b = pt;
                                    // 画笔/高亮靠轨迹，点要密才不断线；小于 2px 的位移不记
                                    if matches!(draft.tool, Tool::Pen | Tool::Highlight) {
                                        let far = match draft.points.last() {
                                            Some(&last) => {
                                                let (dx, dy) = (pt.0 - last.0, pt.1 - last.1);
                                                dx * dx + dy * dy > 4
                                            }
                                            None => true,
                                        };
                                        if far {
                                            draft.points.push(pt);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_LBUTTONDOWN => {
            let pt = mouse_point(lparam);
            let mut handled = false;
            if let Some(app) = APP.get() {
                if let Ok(mut app) = app.lock() {
                    // 先判工具栏：点按钮不落笔，避免在选区上划出图形
                    if app.phase == Phase::Annotating {
                        if let Some(bar) = toolbar::layout(&app) {
                            // 握把 → 进入拖动
                            if pt.0 >= bar.handle.0
                                && pt.0 < bar.handle.2
                                && pt.1 >= bar.handle.1
                                && pt.1 < bar.handle.3
                            {
                                app.bar_drag = Some(pt);
                                handled = true;
                                SetCapture(hwnd);
                            } else if let Some(btn) = bar.hit(pt) {
                                handled = true;
                                apply_btn(&mut app, btn);
                            } else if bar.contains(pt) {
                                // 点底板空白处：只吃掉，不动笔
                                handled = true;
                            } else if app.popup.is_some() {
                                // 点别处收起二级弹层
                                app.popup = None;
                            }
                        }
                    }
                    if !handled {
                        match app.phase {
                            Phase::Selecting => {
                                app.anchor = Some(pt);
                                app.sel = None;

                                app.dragging = true;
                                SetCapture(hwnd);
                            }
                            Phase::Annotating => match app.tool {
                                Tool::Move => {
                                    // 选区内按下 = 整体挪；选外面按下不动，免得误清标注
                                    if let Some(sel) = app.sel {
                                        let inside = pt.0 >= sel.0
                                            && pt.0 <= sel.2
                                            && pt.1 >= sel.1
                                            && pt.1 <= sel.3;
                                        if inside {
                                            commit_text(&mut app);
                                            app.selected = None;
                                            app.sel_grab =
                                                Some((sel.0, sel.1, sel.2, sel.3, pt.0, pt.1));
                                            app.dragging = true;
                                            SetCapture(hwnd);
                                        }
                                    }
                                }
                                Tool::Text => {
                                    // 点到已有文字就接着改，空白处新建
                                    let hit = app.hit_text(pt);
                                    commit_text(&mut app);
                                    if let Some(index) = hit {
                                        let at = app.shapes[index].a;
                                        let text = app.shapes[index].text.clone();
                                        app.selected = Some(index);
                                        app.text_edit = Some(index);
                                        app.text_at = Some(at);
                                        app.text_buf = text;
                                    } else {
                                        app.selected = None;
                                        app.text_edit = None;
                                        app.text_at = Some(pt);
                                        app.text_buf.clear();
                                    }
                                }
                                Tool::Number => {
                                    // 序号是「点一下放一个」，不需要拖
                                    commit_text(&mut app);
                                    let mut shape =
                                        Shape::new(Tool::Number, pt, app.color(), app.width_px);
                                    shape.text = app.next_number.to_string();
                                    app.next_number += 1;
                                    push_shape(&mut app, shape);
                                    app.selected = None;
                                }
                                Tool::Picker => {
                                    commit_text(&mut app);
                                    let rgb = app.sample(pt.0, pt.1);
                                    app.custom = rgb;
                                    app.color_index = PALETTE.len();
                                    let hex =
                                        format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
                                    let _ = clipboard::write_text(&hex);
                                    app.hint = Some(format!("已取色 {hex}（已复制到剪贴板）"));
                                    app.selected = None;
                                }
                                _ => {
                                    commit_text(&mut app);
                                    app.selected = None;
                                    let mut shape =
                                        Shape::new(app.tool, pt, app.color(), app.width_px);
                                    shape.b = pt;
                                    app.draft = Some(shape);
                                    app.dragging = true;
                                    SetCapture(hwnd);
                                }
                            },
                            Phase::Scrolling => {}
                        }
                    }
                }
            }
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_LBUTTONUP => {
            let pt = mouse_point(lparam);
            if let Some(app) = APP.get() {
                if let Ok(mut app) = app.lock() {
                    app.dragging = false;
                    // 拖完工具栏就松手：偏移已经记在 bar_offset 里
                    let was_bar_drag = app.bar_drag.take().is_some();
                    app.sel_grab = None;

                    ReleaseCapture();
                    if was_bar_drag {
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                        return 0;
                    }
                    match app.phase {
                        Phase::Selecting => {
                            if let Some(anchor) = app.anchor.take() {
                                let rect = normalize(anchor, pt);
                                if rect.2 - rect.0 >= 4 && rect.3 - rect.1 >= 4 {
                                    app.sel = Some(rect);
                                    app.phase = Phase::Annotating;
                                    app.tool = Tool::Move;
                                } else if let Some(window) = app.win_hover {
                                    // 没拖动 = 点了一下窗口，直接框住整个窗口
                                    app.sel = Some(window);
                                    app.phase = Phase::Annotating;
                                    app.tool = Tool::Move;
                                } else {
                                    app.sel = None;
                                }
                            }
                        }
                        Phase::Annotating => {
                            if let Some(draft) = app.draft.take() {
                                // 用原始落点算拖动距离：bounds() 带了笔宽内边距，
                                // 拿它判断会把「点一下」误当成 6px 的小图形。
                                let (dx, dy) = (
                                    (draft.b.0 - draft.a.0).abs(),
                                    (draft.b.1 - draft.a.1).abs(),
                                );
                                if dx >= 3 || dy >= 3 {
                                    push_shape(&mut app, draft);
                                } else {
                                    // 点一下 = 选中已有标注，Delete 可删
                                    app.selected = app.hit_shape(pt);
                                }
                            }
                        }
                        Phase::Scrolling => {}
                    }
                }
            }
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_LBUTTONDBLCLK => {
            // 双击 = 整个虚拟桌面
            if let Some(app) = APP.get() {
                if let Ok(mut app) = app.lock() {
                    if app.phase == Phase::Selecting {
                        app.sel = Some((0, 0, app.width, app.height));
                        app.phase = Phase::Annotating;
                        app.tool = Tool::Move;
                        app.anchor = None;
                    }
                }
            }
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_RBUTTONUP => {
            // 右键：正在打字就先取消输入；标注中退回选区；选区中退出
            let mut quit = false;
            if let Some(app) = APP.get() {
                if let Ok(mut app) = app.lock() {
                    if app.text_at.is_some() {
                        app.text_at = None;
                        app.text_buf.clear();
                    } else if app.phase == Phase::Annotating && app.shapes.is_empty() {
                        app.phase = Phase::Selecting;
                        app.sel = None;
                    } else {
                        quit = true;
                    }
                }
            }
            if quit {
                DestroyWindow(hwnd);
            } else {
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_KEYDOWN => {
            if let Some(app_holder) = APP.get() {
                let mut finish = None;
                let mut quit = false;
                if let Ok(mut app) = app_holder.lock() {
                    let ctrl = ctrl_down();
                    let shift = shift_down();
                    let alt = alt_down();
                    let key = iparam as u32;
                    // 截图内的快捷键全部走配置，用户想换成别的组合随时能改
                    let cfg = app.config.clone();
                    let hit = |spec: &str| cfg.shot_hit(spec, ctrl, shift, alt, key);
                    if std::env::var("MYCO_KEY_DEBUG").is_ok() {
                        use std::io::Write;
                        let _ = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(std::env::temp_dir().join("myco-keys.log"))
                            .and_then(|mut f| {
                                writeln!(
                                    f,
                                    "key=0x{key:02x} ctrl={ctrl} shift={shift} alt={alt} save={} close={} phase={:?} cfg={:?}",
                                    cfg.key_shot_save,
                                    cfg.key_shot_close,
                                    app.phase,
                                    myco_core::paths::config_path()
                                )
                            });
                    }
                    if hit(&cfg.key_shot_close) || key == KEY_ESCAPE {
                        if app.text_at.is_some() {
                            app.text_at = None;
                            app.text_buf.clear();
                            app.text_edit = None;
                        } else if app.selected.is_some() {
                            app.selected = None;
                        } else if app.phase == Phase::Scrolling {
                            finish_scroll(&mut app, hwnd);
                        } else {
                            quit = true;
                        }
                    } else if app.phase == Phase::Scrolling {
                        // 滚动模式下只认结束键，其余留给下方窗口
                        if hit(&cfg.key_shot_confirm) || hit(&cfg.key_shot_save) {
                            finish_scroll(&mut app, hwnd);
                        }
                    } else if app.phase == Phase::Selecting {
                        if hit(&cfg.key_shot_confirm) {
                            app.sel = Some((0, 0, app.width, app.height));
                            app.phase = Phase::Annotating;
                        }
                    } else if app.text_at.is_some() {
                        // 打字阶段只认 Esc/Backspace/回车，其余交给 WM_CHAR
                        if key == KEY_RETURN {
                            commit_text(&mut app);
                        }
                    } else if hit(&cfg.key_shot_confirm) {
                        finish = Some(Finish::Copy);
                    } else if hit(&cfg.key_shot_copy) {
                        finish = Some(Finish::Copy);
                    } else if hit(&cfg.key_shot_scroll) {
                        if !start_scroll(&mut app, hwnd) {
                            app.hint = Some("长截图需要先框选一块区域".to_owned());
                        }
                    } else if hit(&cfg.key_shot_save) {
                        finish = Some(Finish::Save);
                    } else if hit(&cfg.key_shot_pin) {
                        finish = Some(Finish::Pin);
                    } else if hit(&cfg.key_shot_undo) {
                        if let Some(shape) = app.shapes.pop() {
                            app.renumber();
                            app.redo.push(shape);
                        }
                    } else if hit(&cfg.key_shot_redo) {
                        if let Some(shape) = app.redo.pop() {
                            app.shapes.push(shape);
                            app.renumber();
                        }
                    } else if hit(&cfg.key_shot_back) {
                        app.sel = None;
                        app.shapes.clear();
                        app.redo.clear();
                        app.scroll_result = None;
                        app.selected = None;
                        app.text_edit = None;
                        app.next_number = 1;
                        app.phase = Phase::Selecting;
                    } else {
                        match key {
                            KEY_DELETE => {
                                app.delete_selected();
                            }
                            // 1-9 选工具
                            0x31..=0x39 if !ctrl => {
                                app.tool = Tool::ALL[((key - 0x31) as usize).min(Tool::ALL.len() - 1)];
                                app.text_at = None;
                            }
                            // Ctrl+1..6 选颜色（6 号是做取色器抓的自定义色）
                            0x31..=0x36 if ctrl => {
                                app.color_index = (key - 0x31) as usize;
                            }
                            KEY_BRACKET_LEFT => app.width_px = (app.width_px - 1).max(1),
                            KEY_BRACKET_RIGHT => app.width_px = (app.width_px + 1).min(12),
                            _ => {}
                        }
                    }
                }
                if quit {
                    DestroyWindow(hwnd);
                    return 0;
                }
                if let Some(finish) = finish {
                    finish_capture(hwnd, finish);
                    return 0;
                }
            }
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_CHAR => {
            let ch = iparam as u32;
            let mut dirty = false;
            if let Some(app) = APP.get() {
                if let Ok(mut app) = app.lock() {
                    if app.text_at.is_some() {
                        match ch {
                            8 => {
                                app.text_buf.pop();
                                dirty = true;
                            }
                            13 => {
                                commit_text(&mut app);
                                dirty = true;
                            }
                            32..=0xFFFF => {
                                if let Some(c) = char::from_u32(ch) {
                                    if c != '\r' && c != '\n' && app.text_buf.chars().count() < 200 {
                                        app.text_buf.push(c);
                                        dirty = true;
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            if dirty {
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((iparam >> 16) as i16) as i32;
            if let Some(app) = APP.get() {
                if let Ok(mut app) = app.lock() {
                    if app.phase != Phase::Scrolling {
                        // 非滚动模式：滚轮调粗细，和 [ ] 等价
                        let step = if delta > 0 { 1 } else { -1 };
                        app.width_px = (app.width_px + step).clamp(1, 12);
                    }
                    // 滚动模式下覆盖层是「可穿透」的，滚轮直接落到下面那个窗口，
                    // 我们只在钩子里计数（见 ll_mouse / WM_SCROLL_TICK）。
                }
            }
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_SCROLL_TICK => {
            // 钩子只负责「数了一下」，抓帧放在消息循环里做：钩子里不能阻塞。
            // 一次把攒下的滚动都处理掉（连滚 5 格就抓 5 帧），避免漏帧。
            if let Some(app) = APP.get() {
                if let Ok(mut app) = app.lock() {
                    while TICKS.load(Ordering::Relaxed) > 0 && app.phase == Phase::Scrolling {
                        TICKS.fetch_sub(1, Ordering::Relaxed);
                        let delta = DELTA.load(Ordering::Relaxed);
                        scroll_forward(&mut app, hwnd, delta);
                    }
                }
            }
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_NCHITTEST => {
            // 滚动模式下把整个覆盖层报成「透明」：系统的鼠标路由（含滚轮的悬停路由）
            // 会跳过我们，直接落到下面的窗口上，滚动完全是那个窗口的原生行为。
            // 注意 WS_EX_TRANSPARENT 不够用 —— WindowFromPoint / 悬停路由看的是 NCHITTEST。
            if let Some(app) = APP.get() {
                if let Ok(mut app) = app.lock() {
                    if app.phase == Phase::Scrolling {
                        return HTTRANSPARENT as isize;
                    }
                }
            }
            DefWindowProcW(hwnd, msg, iparam, lparam)
        }
        WM_SETCURSOR => {
            let mut p = POINT { x: 0, y: 0 };
            if GetCursorPos(&mut p) == 0 {
                p.x = 0;
                p.y = 0;
            }
            let mut over_bar = false;
            let mut over_sel = false;
            let mut moving_tool = false;
            if let Some(m) = APP.get() {
                if let Ok(app) = m.lock() {
                    let inside = (p.x - app.origin.0, p.y - app.origin.1);
                    over_bar = toolbar::layout(&app).is_some_and(|bar| bar.contains(inside));
                    over_sel = app.sel.is_some_and(|s| {
                        inside.0 > s.0 && inside.0 < s.2 && inside.1 > s.1 && inside.1 < s.3
                    });
                    moving_tool = app.phase == Phase::Annotating && app.tool == Tool::Move;
                }
            }
            // 工具栏上给箭头，选区里给四向移动，其余给细十字。
            // 全部在 WM_SETCURSOR 里定，窗口一显示就把系统那个转圈顶掉。
            let cur = if over_bar {
                LoadCursorW(std::ptr::null_mut(), IDC_ARROW)
            } else if over_sel && moving_tool {
                LoadCursorW(std::ptr::null_mut(), IDC_SIZEALL)
            } else {
                small_cross()
            };
            SetCursor(cur);
            1
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, iparam, lparam),
    }
}

fn ctrl_down() -> bool {
    unsafe {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL};
        GetKeyState(VK_CONTROL as i32) < 0
    }
}

fn shift_down() -> bool {
    unsafe {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_SHIFT};
        GetKeyState(VK_SHIFT as i32) < 0
    }
}

fn alt_down() -> bool {
    unsafe {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_MENU};
        GetKeyState(VK_MENU as i32) < 0
    }
}

/// 光标下面那个「真正的」窗口。
///
/// 覆盖层自己是 topmost，`WindowFromPoint` 只会返回我们自己，
/// 所以按 z 序枚举顶层窗口，取第一个包含光标、可见、不是本进程的。
struct WindowHit {
    hwnd: HWND,
    /// 转成覆盖层本地坐标的矩形。
    rect: (i32, i32, i32, i32),
}

struct HitCtx {
    pt: POINT,
    self_pid: u32,
    hwnd_self: HWND,
    origin: (i32, i32),
    hit: Option<WindowHit>,
}

unsafe extern "system" fn enum_hit(hwnd: HWND, lparam: LPARAM) -> i32 {
    let ctx = unsafe { &mut *(lparam as *mut HitCtx) };
    if hwnd == ctx.hwnd_self {
        return 1;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid == ctx.self_pid {
        return 1;
    }
    if unsafe { IsWindowVisible(hwnd) } == 0 {
        return 1;
    }
    // 工具窗口（托盘气泡、隐形辅助窗）不当作可截目标
    let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) };
    if ex_style & (WS_EX_TOOLWINDOW as i32) != 0 {
        return 1;
    }

    let mut rect: RECT = zero();
    let hresult = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_FRAME_BOUNDS,
            &mut rect as *mut RECT as *mut std::ffi::c_void,
            std::mem::size_of::<RECT>() as u32,
        )
    };
    if hresult < 0 || rect.right <= rect.left || rect.bottom <= rect.top {
        let mut fallback: RECT = zero();
        if unsafe { GetWindowRect(hwnd, &mut fallback) } == 0 {
            return 1;
        }
        rect = fallback;
    }
    if rect.right - rect.left < 24 || rect.bottom - rect.top < 24 {
        return 1;
    }
    if ctx.pt.x < rect.left
        || ctx.pt.x >= rect.right
        || ctx.pt.y < rect.top
        || ctx.pt.y >= rect.bottom
    {
        return 1;
    }

    let mut buf = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    let class = String::from_utf16_lossy(&buf[..len.max(0) as usize]);
    if matches!(
        class.as_str(),
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    ) {
        return 1;
    }

    ctx.hit = Some(WindowHit {
        hwnd,
        rect: (
            rect.left - ctx.origin.0,
            rect.top - ctx.origin.1,
            rect.right - ctx.origin.0,
            rect.bottom - ctx.origin.1,
        ),
    });
    0
}

fn top_window_under_cursor(hwnd_self: HWND, origin: (i32, i32)) -> Option<WindowHit> {
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut pt) == 0 {
            return None;
        }
        let mut ctx = HitCtx {
            pt,
            self_pid: GetCurrentProcessId(),
            hwnd_self,
            origin,
            hit: None,
        };
        EnumWindows(Some(enum_hit), &mut ctx as *mut HitCtx as LPARAM);
        ctx.hit
    }
}

unsafe fn mouse_point(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam as i32) & 0xFFFF;
    let y = ((lparam as i32) >> 16) & 0xFFFF;
    (x as i16 as i32, y as i16 as i32)
}

fn normalize(a: (i32, i32), b: (i32, i32)) -> (i32, i32, i32, i32) {
    (a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1))
}

fn push_shape(app: &mut App, shape: Shape) {
    app.shapes.push(shape);
    app.redo.clear();
}

fn commit_text(app: &mut App) {
    let Some(at) = app.text_at.take() else {
        return;
    };
    let text = app.text_buf.trim().to_owned();
    app.text_buf.clear();

    // 正在改已有的文字：内容清空就等于删掉它
    if let Some(index) = app.text_edit.take() {
        if index >= app.shapes.len() {
            return;
        }
        if text.is_empty() {
            app.shapes.remove(index);
            app.renumber();
            app.selected = None;
        } else {
            let (a, width) = (app.shapes[index].a, app.shapes[index].width);
            if let Some(shape) = app.shapes.get_mut(index) {
                shape.b = text_extent(a, &text, width);
                shape.text = text;
            }
        }
        app.redo.clear();
        return;
    }

    if text.is_empty() {
        return;
    }
    let color = app.color();
    let width = app.width_px;
    let mut shape = Shape::new(Tool::Text, at, color, width);
    shape.b = text_extent(at, &text, width);
    shape.text = text;
    push_shape(app, shape);
}

/// 文字块的大致外框（给点选命中和边框用）。
fn text_extent(at: (i32, i32), text: &str, width: i32) -> (i32, i32) {
    let font = width + 12;
    let cols = text
        .lines()
        .map(|line| line.chars().count() as i32)
        .max()
        .unwrap_or(1)
        .max(1);
    let lines = text.lines().count().max(1) as i32;
    (at.0 + cols * font / 2 + 8, at.1 + lines * (font + 6))
}

fn apply_btn(app: &mut App, btn: Btn) {
    match btn {
        Btn::Tool(i) | Btn::PopTool(i) => {
            let picked = Tool::ALL[i.min(Tool::ALL.len() - 1)];
            // 再点一次同一个工具 = 取消这个功能，退回「移动截图框」
            if picked == app.tool && picked != Tool::Move {
                app.tool = Tool::Move;
            } else {
                app.tool = picked;
            }
            app.text_at = None;
            // 从弹层里选完就收起来，别挡着画面
            if matches!(btn, Btn::PopTool(_)) {
                app.popup = None;
            }
        }
        Btn::Group(group) => {
            let in_group = match group {
                Group::Shapes => matches!(app.tool, Tool::Rect | Tool::Ellipse | Tool::Arrow),
                Group::Brushes => matches!(app.tool, Tool::Pen | Tool::Highlight | Tool::Mosaic),
                _ => false,
            };
            let was_open = app.popup == Some(group);
            if in_group && was_open && group != Group::Colors {
                // 同一个功能图标再点一次：收起弹层，退回「移动截图框」
                app.tool = Tool::Move;
                app.popup = None;
            } else {
                app.popup = if was_open { None } else { Some(group) };
                // 点组图标 = 直接拿起这一组当前的形状/笔刷，下面立刻多出设置行
                if !in_group {
                    match group {
                        Group::Shapes => app.tool = Tool::Rect,
                        Group::Brushes => app.tool = Tool::Pen,
                        _ => {}
                    }
                }
            }
            // 打开颜色板时顺手把画笔切回去，不然点色块没反应（取色工具下滑点=取色）
            if app.popup.is_some() && app.tool == Tool::Picker {
                app.tool = Tool::Move;
            }
        }
        Btn::PopColor(i) | Btn::Opt(toolbar::Opt::Color(i)) => {
            app.color_index = i.min(PALETTE.len());
            app.popup = None;
        }
        Btn::Opt(toolbar::Opt::Dec) => {
            app.width_px = (app.width_px - 1).max(1);
        }
        Btn::Opt(toolbar::Opt::Inc) => {
            app.width_px = (app.width_px + 1).min(12);
        }
        Btn::Width(dir) => {
            app.width_px = if dir > 0 {
                (app.width_px + 1).min(12)
            } else {
                (app.width_px - 1).max(1)
            };
        }
        Btn::Undo => {
            if let Some(shape) = app.shapes.pop() {
                app.renumber();
                app.redo.push(shape);
            }
            app.selected = None;
        }
        Btn::Redo => {
            if let Some(shape) = app.redo.pop() {
                app.shapes.push(shape);
                app.renumber();
            }
            app.selected = None;
        }
        Btn::Copy | Btn::Save | Btn::Pin | Btn::Ocr => {
            let finish = match btn {
                Btn::Copy => Finish::Copy,
                Btn::Save => Finish::Save,
                Btn::Ocr => Finish::Ocr,
                _ => Finish::Pin,
            };
            // 交给 finish_capture 在消息循环里处理（它会销毁窗口）
            let hwnd = OVERLAY_HWND.load(Ordering::SeqCst) as HWND;
            unsafe {
                // 用自定义消息回投，避免在窗口过程里直接销毁自己
                PostMessageW(hwnd, WM_FINISH, finish as usize, 0);
            }
        }
        Btn::Emoji => {
            // ★ = 收藏菜单：展开两项（表情包 / 收藏夹），再点一次收起
            app.popup = if app.popup == Some(Group::Collect) {
                None
            } else {
                Some(Group::Collect)
            };
        }
        Btn::CollectEmoji => {
            app.popup = None;
            // 不关窗口：收藏是"顺手存一张"，存完接着修图
            match compose(app) {
                Ok(frame) => {
                    let max = if app.config.emoji_auto_compress {
                        app.config.emoji_max_px
                    } else {
                        u32::MAX
                    };
                    match myco_capture::screen::to_png_bytes(&frame)
                        .ok()
                        .map(|bytes| myco_core::emoji::import_png(&bytes, max, None))
                    {
                        Some(Ok(_)) => app.hint = Some("已收藏到表情包".to_owned()),
                        Some(Err(err)) => app.hint = Some(format!("收藏失败: {err}")),
                        None => app.hint = Some("收藏失败: 合成图片出错".to_owned()),
                    }
                }
                Err(err) => app.hint = Some(format!("收藏失败: {err}")),
            }
        }
        Btn::CollectFolder => {
            app.popup = None;
            // 快速保存：不弹对话框，按配置的收藏夹目录直接落一张原图
            match compose(app) {
                Ok(frame) => match save_to_collect_dir(app, &frame) {
                    Ok(path) => {
                        app.hint = Some(format!("已存入收藏夹：{}", path.display()))
                    }
                    Err(err) => app.hint = Some(format!("保存失败: {err}")),
                },
                Err(err) => app.hint = Some(format!("保存失败: {err}")),
            }
        }
        Btn::Scroll => {
            let hwnd = OVERLAY_HWND.load(Ordering::SeqCst) as HWND;
            if app.phase == Phase::Scrolling {
                finish_scroll(app, hwnd);
            } else if start_scroll(app, hwnd) {
                app.popup = None;
            }
        }
        Btn::Close => {
            let hwnd = OVERLAY_HWND.load(Ordering::SeqCst) as HWND;
            unsafe {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
        }
    }
}

// ---------------------------------------------------------------- 滚动长截图

/// 直接从屏幕 DC 抓一块（覆盖层已设「不参与抓屏」，所以不会把自己也拍进去）。
unsafe fn grab_region(rect: (i32, i32, i32, i32), origin: (i32, i32)) -> Option<Dib> {
    let (x0, y0, x1, y1) = rect;
    let i = (x1 - x0).max(1) as u32;
    let h = (y1 - y0).max(1) as u32;
    let dib = Dib::new(i, h).ok()?;
    let screen = unsafe { GetDC(std::ptr::null_mut()) };
    if screen.is_null() {
        return None;
    }
    unsafe {
        BitBlt(
            dib.dc,
            0,
            0,
            i as i32,
            h as i32,
            screen,
            x0 + origin.0,
            y0 + origin.1,
            SRCCOPY,
        );
        ReleaseDC(std::ptr::null_mut(), screen);
    }
    Some(dib)
}

/// 进入滚动模式：框已经被用户选定，先抓一帧打底。
fn start_scroll(app: &mut App, hwnd: HWND) -> bool {
    let Some(rect) = app.sel else {
        return false;
    };
    let i = (rect.2 - rect.0).max(1) as u32;
    let h = (rect.3 - rect.1).max(1) as u32;
    let _ = (i, h);

    // 让覆盖层从抓屏里消失，否则每帧拍到的都是它自己。
    // 注意要用自己的 hwnd：前面若点过别的窗口，前台窗口可能是记事本，
    // 把 affinity 设在它身上会让抓屏直接变黑。
    unsafe {
        SetWindowDisplayAffinity(hwnd, WDA_EXCLUDE);
        // 先把自己加成前台窗口：这样桌面一定有个前台窗口，
        // 滚轮的路由（按光标悬停）才不会因为「无前台窗口」被系统丢掉。
        force_foreground(hwnd);
        // 先把自己加成前台窗口：桌面必须有个前台窗口，否则系统会把滚轮事件直接丢掉。
        force_foreground(hwnd);
        // 再把自己降到目标窗口下面一层：滚轮才会被它原生收下（我们不转发、不注入）。
        let below = drop_below_cursor_window(hwnd, app.origin);
        scroll_dbg(format!(
            "start below={:x}",
            below.map(|h| h as isize).unwrap_or(0)
        ));
        scroll_hook(true, hwnd);
    }

    app.scroll = Some(Scroll {
        rect,
        first: None,
        buf: None,
        axis: 0,
        used: 0,
        cap: 0,
        last: None,
        trimmed: false,
    });
    app.phase = Phase::Scrolling;
    // 已经画在冻结帧上的标注没法跟着滚动内容走，清掉避免错位
    app.shapes.clear();
    app.redo.clear();
    app.selected = None;
    app.text_edit = None;
    scroll_step(app);
    true
}

/// 给「下面那个窗口」补一发真实滚轮。
///
/// 为什么不用 PostMessage：现代控件（WinUI 记事本、Chromium 的滚动容器）只认真实输入，
/// posted 的 WM_MOUSEWHEEL 直接忽略；而真实滚轮又只会发给前台窗口，
/// 所以顺序必须是「先把焦点交过去 → 再 SendInput → 等它画完 → 把焦点收回来」。
unsafe fn inject_wheel(delta: i32) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT,
    };
    let input = [INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: delta as u32,
                dwFlags: MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }];
    SendInput(1, input.as_ptr(), std::mem::size_of::<INPUT>() as i32);
}

/// 把前台焦点交给另一个窗口。
/// 我们自己就是前台进程时（滚动模式一进来就 force_foreground 了），这一步才真正生效。
unsafe fn bring_target(hwnd: HWND) {
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    let fg = GetForegroundWindow();
    let fg_thread = GetWindowThreadProcessId(fg, std::ptr::null_mut());
    let me = GetCurrentThreadId();
    let attach = fg_thread != 0 && fg_thread != me;
    if attach {
        AttachThreadInput(me, fg_thread, 1);
    }
    SetForegroundWindow(hwnd);
    if attach {
        AttachThreadInput(me, fg_thread, 0);
    }
}

/// 把自己插到「光标下面那个窗口」的下一层。
///
/// 覆盖层是全屏 topmost，只要它压在上面，系统的滚轮悬停路由就永远命中我们，
/// 下面那个窗口根本收不到滚轮。把自己降到目标窗口下面一层后：
/// 目标窗口露出来、滚轮直接打到它身上（原生滚动），我们只在钩子里数滚动次数。
unsafe fn drop_below_cursor_window(hwnd: HWND, origin: (i32, i32)) -> Option<HWND> {
    let hit = top_window_under_cursor(hwnd, origin)?;
    SetWindowPos(
        hwnd,
        hit.hwnd,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
    );
    Some(hit.hwnd)
}

/// 滚一下之后等窗口画完再抓一帧。
fn scroll_forward(app: &mut App, _hwnd: HWND, delta: i32) {
    // 覆盖层已经降到目标窗口下面一层，用户的滚轮由那个窗口原生处理，
    // 这里只需要等它重绘完再抓帧。
    let _ = delta;
    unsafe { Sleep(SCROLL_SETTLE_MS) };
    scroll_step(app);
}

/// 滚动长截图期间的诊断日志：只有设了 MYCO_SCROLL_DEBUG=1 才写文件。
fn scroll_dbg(line: String) {
    if std::env::var("MYCO_SCROLL_DEBUG").is_err() {
        return;
    }
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(std::env::temp_dir().join("myco-scroll.log"))
        .and_then(|mut f| {
            use std::io::Write;
            writeln!(f, "{line}")
        });
}

/// 等下面那个窗口把这一格滚动画完：连续两帧完全一样才算「稳」。
///
/// 记事本这类 WinUI 控件是带惯性动画的，固定 sleep 很容易抓到动画中间帧，
/// 拼起来就会错行 —— 表现为「重叠 0 行」，整屏被当成新内容重复追加。
unsafe fn grab_settled(rect: (i32, i32, i32, i32), origin: (i32, i32)) -> Option<Dib> {
    let mut fresh = grab_region(rect, origin)?;
    for _ in 0..10 {
        Sleep(110);
        let next = grab_region(rect, origin)?;
        if frames_equal(&fresh, &next) {
            return Some(next);
        }
        fresh = next;
    }
    Some(fresh)
}

fn frames_equal(a: &Dib, b: &Dib) -> bool {
    if a.width != b.width || a.height != b.height {
        return false;
    }
    let len = a.stride * a.height as usize;
    if b.stride * b.height as usize != len {
        return false;
    }
    a.bits()[..len] == b.bits()[..len]
}

/// 抓一帧，和上一帧比对出「滚了多少行」，把新露出来的那几行接到画布底部。
///
/// 为什么不再用「图像尾部 == 新帧头部」的重叠搜索：滚动窗口里有静态区（记事本的
/// 状态栏、浏览器的标签栏/地址栏），新帧头部永远对不上图像尾部；而且静态尾部
/// 会把「整帧都对上」当成没滚动。这里改成按行求「位移量」：
/// 先量出两帧之间固定不动的尾部（footer），再在正文区里找出整体上移了几行，
/// 只追加这 s 行新内容，静态区不重复。
fn scroll_step(app: &mut App) {
    let origin = app.origin;
    let Some(scroll) = app.scroll.as_mut() else {
        return;
    };
    let Some(fresh) = (unsafe { grab_settled(scroll.rect, origin) }) else {
        return;
    };

    let fw = fresh.width as i32;
    let fh = fresh.height as i32;
    let stride = fresh.stride;

    // 首帧：先存着当底图。方向要等真滚一下才判得了（有的页面上下滚、有的左右滚）。
    if scroll.first.is_none() {
        let Ok(first) = Dib::new(fresh.width, fresh.height) else {
            return;
        };
        unsafe {
            BitBlt(first.dc, 0, 0, fw, fh, fresh.dc, 0, 0, SRCCOPY);
        }
        scroll.first = Some(first);
        scroll.last = Some(fresh);
        return;
    }

    let Some(prev) = scroll.last.as_ref() else {
        scroll.last = Some(fresh);
        return;
    };

    // 两帧底部/右侧完全一样的行/列 = 静态区（状态栏、标题栏之类）
    let footer = trailing_equal_rois(prev.bits(), fresh.bits(), fh as usize, stride);
    let right = trailing_equal_cols(prev.bits(), fresh.bits(), fw as usize, fh as usize, stride);

    // 先判方向：哪种位移占画面的比例更大就是哪种，太小的一律当没滚
    if scroll.axis == 0 {
        let dy = find_shift(prev.bits(), fresh.bits(), fh as usize, stride, footer);
        let dx = find_shift_x(prev.bits(), fresh.bits(), fw as usize, fh as usize, stride, right);
        let vy = dy as f32 / fh.max(1) as f32;
        let vx = dx as f32 / fw.max(1) as f32;
        scroll_dbg(format!(
            "probe dy={dy} dx={dx} vy={vy:.3} vx={vx:.3} footer={footer} right={right}"
        ));
        if vy < 0.012 && vx < 0.012 {
            scroll.last = Some(fresh);
            return;
        }
        let axis = if vx > vy { 2 } else { 1 };
        let (cap, buf) = if axis == 1 {
            let cap = scroll_capacity(fw as u32, fh as u32);
            match Dib::new(fw as u32, cap as u32) {
                Ok(b) => (cap, b),
                Err(_) => return,
            }
        } else {
            let cap = scroll_capacity(fh as u32, fw as u32);
            match Dib::new(cap as u32, fh as u32) {
                Ok(b) => (cap, b),
                Err(_) => return,
            }
        };
        // 把首帧铺进画布：纵向铺满整高，横向铺满整宽
        if let Some(first) = scroll.first.as_ref() {
            unsafe {
                BitBlt(buf.dc, 0, 0, fw, fh, first.dc, 0, 0, SRCCOPY);
            }
        }
        scroll.axis = axis;
        scroll.cap = cap;
        scroll.buf = Some(buf);
        scroll.used = if axis == 1 { fh } else { fw };
    }

    let cap = scroll.cap;
    let Some(buf) = scroll.buf.as_ref() else {
        scroll.last = Some(fresh);
        return;
    };

    if scroll.axis == 1 {
        let shift = find_shift(prev.bits(), fresh.bits(), fh as usize, stride, footer);
        scroll_dbg(format!("v fresh_h={fh} used={} footer={footer} shift={shift}", scroll.used));
        if shift > 0 {
            // 第一次确认在滚动：首帧是整屏拷进去的，把它的静态尾部从画布底边去掉
            if !scroll.trimmed {
                scroll.used = (scroll.used - footer as i32).max(1);
                scroll.trimmed = true;
            }
            let new_rois = (shift as i32).min(fh - footer as i32);
            let src_y = (fh - footer as i32 - new_rois).max(0);
            let append = new_rois.min(cap - scroll.used);
            if append > 0 {
                unsafe {
                    BitBlt(buf.dc, 0, scroll.used, fw, append, fresh.dc, 0, src_y, SRCCOPY);
                }
                scroll.used += append;
            }
        }
    } else {
        let shift = find_shift_x(
            prev.bits(),
            fresh.bits(),
            fw as usize,
            fh as usize,
            stride,
            right,
        );
        scroll_dbg(format!("h fresh_w={fw} used={} right={right} shift={shift}", scroll.used));
        if shift > 0 {
            if !scroll.trimmed {
                scroll.used = (scroll.used - right as i32).max(1);
                scroll.trimmed = true;
            }
            let new_cols = (shift as i32).min(fw - right as i32);
            let src_x = (fw - right as i32 - new_cols).max(0);
            let append = new_cols.min(cap - scroll.used);
            if append > 0 {
                unsafe {
                    BitBlt(
                        buf.dc,
                        scroll.used,
                        0,
                        append,
                        fh,
                        fresh.dc,
                        src_x,
                        0,
                        SRCCOPY,
                    );
                }
                scroll.used += append;
            }
        }
    }
    scroll.last = Some(fresh);
}

/// 拼接容量：短边 × 12，最多 8192，总像素压在 4000 万以内（800×5000 约 16MB）。
fn scroll_capacity(short_side: u32, long_side: u32) -> i32 {
    let mut cap = long_side.saturating_mul(12).min(8192);
    if short_side as u64 * cap as u64 > 40_000_000 {
        cap = ((40_000_000 / short_side.max(1) as u64) as u32).max(long_side);
    }
    cap as i32
}

/// 两帧之间「右侧完全一样」的列数：横向滚动时这就是静态区。
fn trailing_equal_cols(a: &[u8], b: &[u8], width: usize, height: usize, stride: usize) -> usize {
    let mut n = 0;
    while n < width / 2 {
        let x = width - 1 - n;
        if !col_equal(a, b, x, height, stride) {
            break;
        }
        n += 1;
    }
    n
}

fn col_equal(a: &[u8], b: &[u8], x: usize, height: usize, stride: usize) -> bool {
    let mut y = 0;
    while y < height {
        let off = y * stride + x * 4;
        if off + 4 > a.len() || off + 4 > b.len() {
            return false;
        }
        if a[off..off + 4] != b[off..off + 4] {
            return false;
        }
        y += 1;
    }
    true
}

/// 在正文区里找「新帧相对上一帧整体左移了几列」。
fn find_shift_x(
    prev: &[u8],
    next: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    right: usize,
) -> usize {
    let content = width.saturating_sub(right);
    if content < 24 {
        return 0;
    }
    let hprev: Vec<u64> = (0..content)
        .map(|x| col_hash(prev, stride, x, height))
        .collect();
    let hnext: Vec<u64> = (0..content)
        .map(|x| col_hash(next, stride, x, height))
        .collect();

    let mut best = 0;
    for s in 1..=(content - 16) {
        let compare = content - s;
        let budget = 2.max(compare / 40);
        let mut bad = 0usize;
        for x in 0..compare {
            if hprev[x + s] != hnext[x] {
                bad += 1;
                if bad > budget {
                    break;
                }
            }
        }
        if bad <= budget {
            best = s;
            break;
        }
    }
    best
}

/// 逐列指纹（每 4 像素取一个，够用且快）。
fn col_hash(bytes: &[u8], stride: usize, x: usize, height: usize) -> u64 {
    let mut hash: u64 = 0xcbf9_9ce4_8422_2325;
    let mut y = 0;
    while y < height {
        let off = y * stride + x * 4;
        if off + 4 > bytes.len() {
            break;
        }
        hash = (hash ^ u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]]) as u64)
            .wrapping_mul(0x0000_0100_0000_01b3);
        y += 4;
    }
    hash
}

/// 两帧之间「底部完全一样」的行数：那就是滚动窗口里的静态区。
fn trailing_equal_rois(a: &[u8], b: &[u8], height: usize, stride: usize) -> usize {
    let mut n = 0;
    while n < height / 2 {
        let y = height - 1 - n;
        if a.len() < (y + 1) * stride || b.len() < (y + 1) * stride {
            break;
        }
        if a[y * stride..(y + 1) * stride] != b[y * stride..(y + 1) * stride] {
            break;
        }
        n += 1;
    }
    n
}

/// 在正文区里找「新帧相对上一帧整体上移了几行」。
/// 只搜索 8 行以上、且剩余可比对的行数够多的位移，避免一两条相同的空行误判。
fn find_shift(prev: &[u8], next: &[u8], height: usize, stride: usize, footer: usize) -> usize {
    let content = height.saturating_sub(footer);
    if content < 24 {
        return 0;
    }
    let rois_prev: Vec<u64> = (0..content).map(|y| roi_hash(prev, stride, y)).collect();
    let rois_next: Vec<u64> = (0..content).map(|y| roi_hash(next, stride, y)).collect();

    let mut best = 0;
    for s in 1..=(content - 16) {
        let compare = content - s;
        let budget = 2.max(compare / 40);
        let mut bad = 0usize;
        for y in 0..compare {
            if rois_prev[y + s] != rois_next[y] {
                bad += 1;
                if bad > budget {
                    break;
                }
            }
        }
        if bad <= budget {
            best = s; // 取最小的可信位移：惯性动画常会滑过头，小步更稳
            break;
        }
    }
    best
}

/// 结束滚动：把缓冲裁到实际高度，交给标注阶段继续画。
fn finish_scroll(app: &mut App, hwnd: HWND) {
    unsafe {
        scroll_hook(false, hwnd);
        SetWindowDisplayAffinity(hwnd, 0);
        // 焦点拿回来，后续标注快捷键（Ctrl+S / Ctrl+P / Del…）才收得到
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
    }
    let Some(scroll) = app.scroll.take() else {
        return;
    };
    let used = scroll.used.max(1);
    // 没滚过（方向没判定出来、也没拼到东西）就把首帧原样交出去
    let Some(buf) = scroll.buf.as_ref() else {
        if let Some(first) = scroll.first {
            let (x0, y0) = (scroll.rect.0, scroll.rect.1);
            app.sel = Some((
                x0,
                y0,
                x0 + first.width as i32,
                y0 + first.height as i32,
            ));
            app.scroll_result = Some(first);
            app.phase = Phase::Annotating;
            app.hint = None;
            return;
        }
        app.phase = Phase::Annotating;
        return;
    };
    let (out_w, out_h) = if scroll.axis == 2 {
        (used as u32, buf.height)
    } else {
        (buf.width, used as u32)
    };
    let Ok(cropped) = Dib::new(out_w, out_h) else {
        app.phase = Phase::Annotating;
        return;
    };
    unsafe {
        BitBlt(
            cropped.dc,
            0,
            0,
            cropped.width as i32,
            cropped.height as i32,
            buf.dc,
            0,
            0,
            SRCCOPY,
        );
    }
    let (x0, y0) = (scroll.rect.0, scroll.rect.1);
    app.sel = Some((
        x0,
        y0,
        x0 + cropped.width as i32,
        y0 + cropped.height as i32,
    ));
    app.scroll_result = Some(cropped);
    app.phase = Phase::Annotating;
    app.hint = None;
}

/// 逐行指纹（每 4 字节取一个，够用且快）。
fn roi_hash(bytes: &[u8], stride: usize, y: usize) -> u64 {
    let start = y * stride;
    let end = (start + stride).min(bytes.len());
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i = start;
    while i < end {
        hash = (hash ^ bytes[i] as u64).wrapping_mul(0x0000_0100_0000_01b3);
        i += 4;
    }
    hash
}

#[cfg(test)]
mod scroll_tests {
    use super::{find_shift, find_shift_x, trailing_equal_cols, trailing_equal_rois};

    /// 造一张「高 200、宽 4」的假图，每个像素就是行号，方便验证位移。
    fn tall(height: usize, width: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(height * width * 4);
        for y in 0..height {
            for x in 0..width {
                out.extend_from_slice(&[(y * 7 + x) as u8, x as u8, 0, 255]);
            }
        }
        out
    }

    /// 造一张「宽 200、高 4」的假图，每个像素就是列号，方便验证横向位移。
    fn wide(width: usize, height: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(height * width * 4);
        for y in 0..height {
            for x in 0..width {
                out.extend_from_slice(&[x as u8, (x * 3 + y) as u8, 0, 255]);
            }
        }
        out
    }

    /// 从整幅长图里裁出 [from, from+h) 行，模拟「窗口里看到的那一屏」。
    fn window(scene: &[u8], stride: usize, from: usize, h: usize) -> Vec<u8> {
        scene[from * stride..(from + h) * stride].to_vec()
    }

    #[test]
    fn finds_scroll_shift() {
        // 200 行的页面，前一屏是 0..120，滚了 37 行之后是 37..157
        let scene = tall(200, 4);
        let stride = 16;
        let prev = window(&scene, stride, 0, 120);
        let next = window(&scene, stride, 37, 120);
        assert_eq!(find_shift(&prev, &next, 120, stride, 0), 37);
    }

    #[test]
    fn static_footer_is_measured_and_ignored() {
        // 正文 100 行 + 底部 20 行静态状态栏
        let scene = tall(300, 4);
        let stride = 16;
        let footer = tall(20, 4);
        let make = |from: usize| {
            let mut v = window(&scene, stride, from, 100);
            v.extend_from_slice(&footer);
            v
        };
        let prev = make(0);
        let next = make(60);
        assert_eq!(trailing_equal_rois(&prev, &next, 120, stride), 20);
        assert_eq!(find_shift(&prev, &next, 120, stride, 20), 60);
    }

    #[test]
    fn no_scroll_returns_zero_shift() {
        let scene = tall(200, 4);
        let stride = 16;
        let prev = window(&scene, stride, 0, 100);
        let next = prev.clone();
        assert_eq!(find_shift(&prev, &next, 100, stride, 0), 0);
    }

    /// 横向：从第 from 列起裁一块 120×40 的「视口」。
    fn window_x(scene: &[u8], stride: usize, from: usize, w: usize, h: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            let start = y * stride + from * 4;
            out.extend_from_slice(&scene[start..start + w * 4]);
        }
        out
    }

    #[test]
    fn finds_horizontal_shift() {
        // 200 列宽的页面，先看 0..120，左滚 45 列后是 45..165
        let scene = wide(200, 40);
        let stride = 200 * 4;
        let prev = window_x(&scene, stride, 0, 120, 40);
        let next = window_x(&scene, stride, 45, 120, 40);
        assert_eq!(find_shift_x(&prev, &next, 120, 40, 120 * 4, 0), 45);
        // 反过来，纵向函数在横向场景里不该误报
        assert_eq!(find_shift(&prev, &next, 40, 120 * 4, 0), 0);
    }

    #[test]
    fn static_right_rail_is_measured_and_ignored() {
        let scene = wide(300, 40);
        let stride = 300 * 4;
        // 静态右栏：16 列固定内容（每帧都一样）
        let rail_row: Vec<u8> = wide(16, 1);
        let make = |from: usize| {
            let body = window_x(&scene, stride, from, 100, 40);
            let mut v = Vec::with_capacity(116 * 40 * 4);
            for y in 0..40 {
                // 一行 100 列正文 + 16 列右栏 = 116 列
                v.extend_from_slice(&body[y * 400..(y + 1) * 400]);
                v.extend_from_slice(&rail_row);
            }
            v
        };
        let prev = make(0);
        let next = make(30);
        let w = 116;
        assert_eq!(trailing_equal_cols(&prev, &next, w, 40, w * 4), 16);
        assert_eq!(find_shift_x(&prev, &next, w, 40, w * 4, 16), 30);
    }
}

/// 把底图裁出来、把标注烧上去。
fn compose(app: &App) -> Result<Frame> {
    let (x0, y0, x1, y1) = app.sel.context("还没有选区")?;
    let i = (x1 - x0).max(1) as u32;
    let h = (y1 - y0).max(1) as u32;
    let out = Dib::new(i, h)?;
    // 滚动长截图的底图已经是裁好的整张图，源点从 (0,0) 取
    let (base, bx, by) = match &app.scroll_result {
        Some(result) => (result, 0, 0),
        None => (&app.canvas, x0, y0),
    };
    unsafe {
        BitBlt(out.dc, 0, 0, i as i32, h as i32, base.dc, bx, by, SRCCOPY);
        let sample = |sx: i32, sy: i32| app.sample(sx, sy);
        for shape in &app.shapes {
            shape.draw(out.dc, (x0, y0), &sample);
        }
        if let Some(draft) = app.draft.as_ref() {
            draft.draw(out.dc, (x0, y0), &sample);
        }
    }
    Ok(out.to_frame(app.origin.0 + x0, app.origin.1 + y0))
}

fn finish_capture(hwnd: HWND, finish: Finish) {
    let mut composed: Option<(Frame, Config)> = None;
    if let Some(app) = APP.get() {
        if let Ok(mut app) = app.lock() {
            // 打字还没提交就按复制，先把它落成图元
            commit_text(&mut app);
            match compose(&app) {
                Ok(frame) => composed = Some((frame, app.config.clone())),
                Err(err) => app.hint = Some(format!("{err}")),
            }
        }
    }

    if let Some((frame, config)) = composed {
        // OCR 不入库、不碰剪贴板，直接把图交给识别窗口
        if finish == Finish::Ocr {
            if let Err(err) = spawn_ocr(&frame) {
                if let Some(app) = APP.get() {
                    if let Ok(mut app) = app.lock() {
                        app.hint = Some(format!("打开识别窗口失败: {err}"));
                    }
                }
                return;
            }
            unsafe { DestroyWindow(hwnd) };
            return;
        }
        let mut errors = Vec::new();
        let want_save = finish == Finish::Save || config.capture_auto_save || finish == Finish::Pin;
        let mut saved: Option<String> = None;
        let mut cancelled = false;
        if want_save {
            if finish == Finish::Save && !config.capture_auto_save {
                // 点「保存」按钮 = 要自己挑位置和格式，走 PixPin 式对话框
                match save_with_dialog(hwnd, &frame) {
                    Ok(Some(path)) => saved = Some(path),
                    Ok(None) => cancelled = true,
                    Err(err) => errors.push(format!("保存失败: {err}")),
                }
            } else {
                match save_to_file(&config, &frame) {
                    Ok(path) => saved = Some(path),
                    Err(err) => errors.push(format!("保存失败: {err}")),
                }
            }
        }
        if cancelled {
            unsafe { DestroyWindow(hwnd) };
            return;
        }

        // 剪贴板只装一样东西：保存后想粘路径就优先放路径
        let mut copied_image = false;
        let copy_path = config.copy_path_after_save && saved.is_some() && finish != Finish::Pin;
        if copy_path {
            if let Some(path) = &saved {
                if let Err(err) = clipboard::write_text(path) {
                    errors.push(format!("路径入剪贴板失败: {err}"));
                }
            }
        } else if finish == Finish::Copy || (config.capture_to_clipboard && finish != Finish::Pin)
        {
            if let Err(err) = clipboard::write_image_bgra(&frame.bgra, frame.width, frame.height) {
                errors.push(format!("复制失败: {err}"));
            } else {
                copied_image = true;
            }
        }

        if finish == Finish::Pin {
            if let Some(path) = &saved {
                spawn_pin(path);
            }
        }

        if config.store_images {
            if let Err(err) = push_to_daemon(&frame) {
                errors.push(format!("入库失败: {err}"));
            }
        }

        // 气泡提示：点一下直接打开刚存的文件
        if config.notify_after_capture {
            let (title, text) = if let Some(path) = &saved {
                ("截图已保存", path.clone())
            } else if copy_path {
                ("路径已复制", "文件路径已在剪贴板".to_owned())
            } else if copied_image {
                ("截图已复制", format!("{} × {}", frame.width, frame.height))
            } else {
                ("截图完成", format!("{} × {}", frame.width, frame.height))
            };
            let _ = ipc::call(&ipc::Request::Notify {
                title: title.to_owned(),
                text,
                open_path: saved.clone(),
            });
        }

        if !errors.is_empty() {
            // 出错也要让用户看见，先把提示写进日志再关窗。
            log(&errors.join("；"));
        }
    }
    unsafe { DestroyWindow(hwnd) };
}

pub(crate) fn log(message: &str) {
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths::log_path())
    {
        let _ = writeln!(file, "[overlay] {message}");
    }
}

/// 「★ → 存到收藏夹」：不走保存窗口，按设置里的收藏夹目录直接落一张 PNG。
fn save_to_collect_dir(app: &App, frame: &Frame) -> Result<std::path::PathBuf> {
    let dir = app.config.collect_dir();
    std::fs::create_dir_all(&dir).context("建收藏夹目录失败")?;
    let path = app.config.next_collect_path();
    save_image(frame, &path.to_string_lossy(), "png", 100)?;
    Ok(path)
}

fn save_to_file(config: &Config, frame: &Frame) -> Result<String> {
    let dir = config.save_dir();
    std::fs::create_dir_all(&dir).context("建截图目录失败")?;
    // 模板 + 重名自动加序号，都在 Config 里
    let path = config.next_save_path(frame.width, frame.height);
    let path_str = path.to_string_lossy().into_owned();
    save_image(
        frame,
        &path_str,
        config.image_format.as_str(),
        config.jpg_quality,
    )?;
    Ok(path_str)
}

/// 手动保存：拉起 myco-save 那个 PixPin 式的保存窗口，让它选路径 / 格式 / 缩放。
/// 返回 Ok(None) 表示用户点了取消。
/// 把选区写成 PNG 交给 `myco-ocr.exe`，窗口自己去识别、自己显示。
fn spawn_ocr(frame: &Frame) -> Result<()> {
    let exe = paths::sibling_exe("myco-ocr");
    if !exe.exists() {
        return Err(anyhow::anyhow!("找不到 myco-ocr.exe"));
    }
    let stamp = myco_core::timefmt::now().iso_minute().replace([':', '-', ' '], "");
    let tmp = std::env::temp_dir().join(format!("pickboard-ocr-{stamp}-{}.png", std::process::id()));
    let bytes = myco_capture::screen::to_png_bytes(frame)?;
    std::fs::write(&tmp, &bytes).context("写临时 PNG 失败")?;
    std::process::Command::new(&exe)
        .arg(&tmp)
        .spawn()
        .context("启动识别窗口失败")?;
    Ok(())
}

fn save_with_dialog(hwnd: HWND, frame: &Frame) -> Result<Option<String>> {
    let exe = paths::sibling_exe("myco-save");
    if !exe.exists() {
        // 没有这个程序就退回老路，直接把图存进默认目录
        return save_to_file(&Config::load(), frame).map(Some);
    }

    let stamp = myco_core::timefmt::now().iso_minute().replace([':', '-', ' '], "");
    let tmp = std::env::temp_dir().join(format!("pickboard-save-{stamp}-{}.png", std::process::id()));
    let out = std::env::temp_dir().join(format!("pickboard-save-{stamp}-{}.txt", std::process::id()));
    let bytes = myco_capture::screen::to_png_bytes(frame)?;
    std::fs::write(&tmp, &bytes).context("写临时 PNG 失败")?;
    let _ = std::fs::remove_file(&out);

    // 对话框是模态的，先把覆盖层藏起来，别让用户以为自己卡住了
    unsafe {
        ShowWindow(hwnd, SW_HIDE);
    }
    let status = std::process::Command::new(&exe)
        .arg(&tmp)
        .arg("--out")
        .arg(&out)
        .status();

    let saved = std::fs::read_to_string(&out)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&out);

    match status {
        Ok(_) => Ok(saved),
        Err(err) => Err(anyhow::anyhow!("启动保存窗口失败: {err}")),
    }
}

/// 写进 incoming 目录，让 daemon 自己算指纹后搬进 blobs。
fn push_to_daemon(frame: &Frame) -> Result<()> {
    let dir = paths::incoming_dir();
    std::fs::create_dir_all(&dir).ok();
    let path = dir.join(format!(
        "{}.png",
        myco_core::timefmt::now().iso_minute().replace([':', '-', ' '], "")
    ));
    let bytes = myco_capture::screen::to_png_bytes(frame)?;
    std::fs::write(&path, &bytes).context("写临时 PNG 失败")?;
    let _ = ipc::call(&ipc::Request::SaveImage {
        png_path: path.to_string_lossy().into_owned(),
        width: frame.width,
        height: frame.height,
    });
    Ok(())
}

fn spawn_pin(path: &str) -> bool {
    let exe = paths::sibling_exe("myco-pin");
    if !exe.exists() {
        return false;
    }
    std::process::Command::new(exe).arg(path).spawn().is_ok()
}

// ---------------------------------------------------------------- 绘制

unsafe fn paint(hdc: HDC, app: &mut App) {
    // 双缓冲：整屏画进后备 DIB 再一次性 BitBlt，拖框不闪。
    let back_dc = app.back.dc;
    paint_into(back_dc, app);
    BitBlt(
        hdc,
        0,
        0,
        app.width,
        app.height,
        app.back.dc,
        0,
        0,
        SRCCOPY,
    );
}

unsafe fn paint_into(hdc: HDC, app: &mut App) {
    let (w, h) = (app.width, app.height);
    let dim = (app.config.overlay_dim.clamp(0.0, 0.9) * 255.0) as u8;

    // 滚动模式：把最新抓到的一帧贴在选区里，让用户看得见下方窗口正在滚
    if app.phase == Phase::Scrolling {
        BitBlt(hdc, 0, 0, w, h, app.canvas.dc, 0, 0, SRCCOPY);
        if let Some(scroll) = &app.scroll {
            let (x0, y0, x1, y1) = scroll.rect;
            dim_rect(hdc, 0, 0, w, y0, dim);
            dim_rect(hdc, 0, y1, w, h, dim);
            dim_rect(hdc, 0, y0, x0, y1, dim);
            dim_rect(hdc, x1, y0, w, y1, dim);
            if let Some(last) = &scroll.last {
                BitBlt(
                    hdc,
                    x0,
                    y0,
                    last.width as i32,
                    last.height as i32,
                    last.dc,
                    0,
                    0,
                    SRCCOPY,
                );
            }
            draw_selection_frame(hdc, scroll.rect, app);
            let tip = format!(
                "滚动捕获中 · 已拼 {} px · 滚轮滚动下方内容 · Enter / Esc 结束",
                scroll.used
            );
            let ty = (y1 + 10).min(h - 26);
            annotate::label(hdc, x0 + 4, ty, &tip, 15, [235, 235, 235]);
        }
        return;
    }

    // 1. 底图
    BitBlt(hdc, 0, 0, w, h, app.canvas.dc, 0, 0, SRCCOPY);

    let rect = match app.phase {
        Phase::Selecting => app.anchor.map(|anchor| normalize(anchor, app.cursor)),
        Phase::Annotating => app.sel,
        Phase::Scrolling => None,
    };

    match rect {
        Some((x0, y0, x1, y1)) if x1 - x0 > 1 && y1 - y0 > 1 => {
            // 2. 选区外压暗
            dim_rect(hdc, 0, 0, w, y0, dim);
            dim_rect(hdc, 0, y1, w, h, dim);
            dim_rect(hdc, 0, y0, x0, y1, dim);
            dim_rect(hdc, x1, y0, w, y1, dim);
            draw_selection_frame(hdc, (x0, y0, x1, y1), app);

            // 3. 标注
            if app.phase == Phase::Annotating {
                // 滚动长截图的底图是拼出来的，先把它铺进选区
                if let Some(result) = &app.scroll_result {
                    BitBlt(
                        hdc,
                        x0,
                        y0,
                        result.width as i32,
                        result.height as i32,
                        result.dc,
                        0,
                        0,
                        SRCCOPY,
                    );
                }
                let sample = |sx: i32, sy: i32| app.sample(sx, sy);
                for shape in &app.shapes {
                    shape.draw(hdc, (0, 0), &sample);
                }
                if let Some(draft) = app.draft.as_ref() {
                    draft.draw(hdc, (0, 0), &sample);
                }
                if let Some(at) = app.text_at {
                    let text = if app.text_buf.is_empty() {
                        "输入文字，回车确认"
                    } else {
                        app.text_buf.as_str()
                    };
                    annotate::label(hdc, at.0, at.1, text, app.width_px + 12, app.color());
                }
                // 选中的标注套一圈白框：Delete 就能删
                if let Some(index) = app.selected {
                    if let Some(shape) = app.shapes.get(index) {
                        let (bx0, by0, bx1, by1) = shape.bounds();
                        outline(hdc, (bx0 - 4, by0 - 4, bx1 + 4, by1 + 4), [255, 255, 255], 1);
                    }
                }
                if app.tool == Tool::Picker {
                    magnifier(hdc, app);
                }
            }
        }
        _ => {
            // 没框选时优先高亮光标下的窗口，再退回普通提示
            if let Some((x0, y0, x1, y1)) = app.win_hover {
                dim_rect(hdc, 0, 0, w, y0, dim);
                dim_rect(hdc, 0, y1, w, h, dim);
                dim_rect(hdc, 0, y0, x0, y1, dim);
                dim_rect(hdc, x1, y0, w, y1, dim);
                draw_selection_frame(hdc, (x0, y0, x1, y1), app);
                let tip = "单击选中这个窗口 · 拖动可自选区域 · 双击全屏 · Esc 退出";
                let ty = (y1 + 8).min(h - 26);
                annotate::label(hdc, (x0 + 2).max(12), ty, tip, 15, [235, 235, 235]);
            } else {
                dim_rect(hdc, 0, 0, w, h, dim);
                crosshair(hdc, app.cursor);
                let tip = app
                    .hint
                    .as_deref()
                    .unwrap_or("拖动选择区域 · 单击选窗口 · 双击全屏 · Esc 退出");
                let x = (w / 2 - 200).max(12);
                annotate::label(hdc, x, app.height / 2 + 48, tip, 18, [235, 235, 235]);
            }
        }
    }

    if app.phase == Phase::Annotating {
        if let Some(hint) = app.hint.as_deref() {
            if let Some((_, sy1, _, _)) = app.sel {
                let ty = (sy1 + 28).min(h - 26);
                annotate::label(hdc, 12, ty, hint, 14, [235, 235, 235]);
            }
        }
        if let Some(d) = toolbar::build(app) {
            // 先把色块混进画布（真 alpha），再压图标与气泡文字
            let (w, h, stride) = (app.width, app.height, app.back.stride);
            let bits = app.back.bits_mut();
            for tint in &d.tints {
                glass::blend_round(bits, stride, w, h, tint.rect, tint.radius, tint.rgb, tint.alpha);
            }
            for glyph in &d.glyphs {
                glass::icon_in(hdc, glyph.ch, glyph.rect, glyph.size, glyph.rgb);
            }
            for text in &d.texts {
                glass::caption(hdc, text.rect, &text.body, text.size, text.rgb);
            }
        }
    }
}

/// 放大镜：光标处 11×11 的像素按 8 倍最近邻放大，配 HEX 值。
unsafe fn magnifier(hdc: HDC, app: &App) {
    const N: i32 = 11;
    const Z: i32 = 8;
    let box_side = N * Z;
    let (cx, cy) = app.cursor;
    let ox = (cx + 26).min(app.width - box_side - 10).max(6);
    let oy = (cy + 26).min(app.height - box_side - 44).max(6);

    fill_rect(
        hdc,
        (ox - 3, oy - 3, ox + box_side + 3, oy + box_side + 3),
        [0x1C, 0x1C, 0x1E],
    );
    outline(
        hdc,
        (ox - 3, oy - 3, ox + box_side + 3, oy + box_side + 3),
        [0x3A, 0x3A, 0x40],
        1,
    );

    fill_rect(hdc, (ox, oy, ox + box_side, oy + box_side), [0, 0, 0]);
    SetStretchBltMode(hdc, COLORONCOLOR);
    StretchBlt(
        hdc,
        ox,
        oy,
        box_side,
        box_side,
        app.canvas.dc,
        cx - N / 2,
        cy - N / 2,
        N,
        N,
        SRCCOPY,
    );

    // 光标压着的那一格
    let cell = (ox + (N / 2) * Z, oy + (N / 2) * Z);
    outline(hdc, (cell.0, cell.1, cell.0 + Z, cell.1 + Z), [255, 255, 255], 1);

    let rgb = app.sample(cx, cy);
    fill_rect(
        hdc,
        (ox, oy + box_side + 6, ox + 18, oy + box_side + 24),
        rgb,
    );
    outline(
        hdc,
        (ox, oy + box_side + 6, ox + 18, oy + box_side + 24),
        [255, 255, 255],
        1,
    );
    let hex = format!(
        "#{:02X}{:02X}{:02X}   RGB({},{},{})",
        rgb[0], rgb[1], rgb[2], rgb[0], rgb[1], rgb[2]
    );
    annotate::label(hdc, ox + 24, oy + box_side + 8, &hex, 14, [235, 235, 235]);

    // 顶部小窗：实时坐标 + 选区尺寸，跟 PixPin 那个取色悬浮窗一个信息量
    let (sw, sh) = app.sel.map(|s| (s.2 - s.0, s.3 - s.1)).unwrap_or((0, 0));
    // 坐标用屏幕绝对值（跟 PixPin 一致），覆盖层 origin 是负的，这里补回来
    let head = format!(
        "{}, {}   {}×{} px",
        cx + app.origin.0,
        cy + app.origin.1,
        sw,
        sh
    );
    let hw = head.chars().count() as i32 * 8 + 18;
    let hy = if oy > 32 { oy - 26 } else { oy + box_side + 30 };
    fill_rect(hdc, (ox - 3, hy, ox - 3 + hw, hy + 20), [0x1C, 0x1C, 0x1E]);
    outline(
        hdc,
        (ox - 3, hy, ox - 3 + hw, hy + 20),
        [0x3A, 0x3A, 0x40],
        1,
    );
    annotate::label(hdc, ox + 4, hy + 3, &head, 13, [235, 235, 235]);
}
unsafe fn dim_rect(hdc: HDC, x0: i32, y0: i32, x1: i32, y1: i32, alpha: u8) {
    if x1 <= x0 || y1 <= y0 || alpha == 0 {
        return;
    }
    let Ok(src) = Dib::new(1, 1) else { return };
    src.copy_from(&[0, 0, 0, 255]);
    let blend = BLENDFUNCTION {
        BlendOp: 0, // AC_SRC_OVER
        BlendFlags: 0,
        SourceConstantAlpha: alpha,
        AlphaFormat: 0,
    };
    AlphaBlend(hdc, x0, y0, x1 - x0, y1 - y0, src.dc, 0, 0, 1, 1, blend);
}

unsafe fn draw_selection_frame(hdc: HDC, rect: (i32, i32, i32, i32), app: &App) {
    let (x0, y0, x1, y1) = rect;
    let pen = CreatePen(PS_SOLID, 2, annotate::colorref(PALETTE[4]));
    let old_pen = SelectObject(hdc, pen);
    let old_brush = SelectObject(hdc, GetStockObject(HOLLOW_BRUSH));
    Rectangle(hdc, x0, y0, x1, y1);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen);

    let size = format!("{} × {}", x1 - x0, y1 - y0);
    let label_y = if y0 >= 24 { y0 - 22 } else { y0 + 4 };
    annotate::label(hdc, x0 + 2, label_y, &size, 14, [255, 255, 255]);

    if app.phase == Phase::Selecting {
        let brush = CreateSolidBrush(0x00FF_FFFF);
        let old = SelectObject(hdc, brush);
        for (cx, cy) in [(x0, y0), (x1, y0), (x0, y1), (x1, y1)] {
            Rectangle(hdc, cx - 3, cy - 3, cx + 3, cy + 3);
        }
        SelectObject(hdc, old);
        DeleteObject(brush);
    }
}

unsafe fn crosshair(hdc: HDC, pt: (i32, i32)) {
    let pen = CreatePen(PS_SOLID, 1, annotate::colorref([0x60, 0xA5, 0xFA]));
    let old = SelectObject(hdc, pen);
    let mut p: POINT = zero();
    MoveToEx(hdc, 0, pt.1, &mut p);
    LineTo(hdc, 20_000, pt.1);
    MoveToEx(hdc, pt.0, 0, &mut p);
    LineTo(hdc, pt.0, 20_000);
    SelectObject(hdc, old);
    DeleteObject(pen);
}

unsafe fn fill_rect(hdc: HDC, r: (i32, i32, i32, i32), rgb: [u8; 3]) {
    let brush = CreateSolidBrush(annotate::colorref(rgb));
    let old = SelectObject(hdc, brush);
    let pen = CreatePen(PS_SOLID, 1, annotate::colorref(rgb));
    let old_pen = SelectObject(hdc, pen);
    Rectangle(hdc, r.0, r.1, r.2, r.3);
    SelectObject(hdc, old_pen);
    DeleteObject(pen);
    SelectObject(hdc, old);
    DeleteObject(brush);
}

unsafe fn outline(hdc: HDC, r: (i32, i32, i32, i32), rgb: [u8; 3], width: i32) {
    let pen = CreatePen(PS_SOLID, width, annotate::colorref(rgb));
    let old_pen = SelectObject(hdc, pen);
    let old_brush = SelectObject(hdc, GetStockObject(HOLLOW_BRUSH));
    Rectangle(hdc, r.0, r.1, r.2, r.3);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen);
}






