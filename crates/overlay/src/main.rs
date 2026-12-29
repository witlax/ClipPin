#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! 截图覆盖层：铺满虚拟桌面的置顶窗口，先把屏幕抓成位图当底，
//! 拖框选区 → 标注 → 复制 / 保存 / 贴图。
//!
//! 为什么不用 egui：覆盖层要在几千万像素上逐帧重绘、而且是「按一下热键必须立刻出现」；
//! 直接 GDI BitBlt + AlphaBlend 的常驻开销只有一张截图 + 一块后备缓冲，
//! 比临时拉起一个 OpenGL 上下文（~100MB 私有内存、首帧几百毫秒）划算得多。

mod annotate;
mod glass;
mod handoff;
mod interaction;
mod selection;
mod toolbar;
mod uia;

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use annotate::{Shape, Tool, PALETTE};
use anyhow::{Context, Result};
use clippin_capture::dib::Dib;
use clippin_capture::screen::{save_image, Frame};
use clippin_core::config::Config;
use clippin_core::paths;
use clippin_core::shot_actions::{BindingProfile, InputEvent, ShotAction};
use clippin_core::{clipboard, ipc};

use interaction::{
    FinishAction, FinishRules, LayerStep, Phase as UiPhase, ToolKindExt, UiSnapshot,
};

use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    AlphaBlend, BeginPaint, BitBlt, CreatePen, CreateSolidBrush, DeleteObject, Ellipse, EndPaint,
    GetDC, GetStockObject, InvalidateRect, LineTo, MoveToEx, Rectangle, ReleaseDC, SelectObject,
    SetStretchBltMode, StretchBlt, UpdateWindow, BLENDFUNCTION, COLORONCOLOR, HDC, HOLLOW_BRUSH,
    PAINTSTRUCT, PS_SOLID, SRCCOPY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{GetCurrentProcessId, Sleep};
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS_NAME: &str = "ClipPinOverlayWindow";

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
    /// 正在拖动参数行滑杆（粗细/字号）
    slider_drag: bool,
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
    /// 放大镜色值显示与复制格式：false = HEX (`#RRGGBB`)，true = RGB (`rgb(r, g, b)`)。
    picker_rgb_mode: bool,
    /// 矩形 / 椭圆是否实心填充。
    shape_filled: bool,
    /// 马赛克模式：false = 像素马赛克，true = 平滑模糊。
    mosaic_blur: bool,
    /// 聚光灯形状：false = 矩形，true = 椭圆。
    spotlight_round: bool,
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
    /// 选区/标注对象的拖动状态（纯几何见 `selection`）。
    drag: Option<selection::Drag>,
    /// 「退回重选」时保留的标注快照，撤销可恢复，确认放弃才丢弃。
    snapshot: Option<SavedWork>,
    toolbar_visible: bool,
    exit_guard: bool,
    discard_armed: bool,
    /// 0=未按当前屏键 1=已选当前屏 2=已选虚拟桌面（Ctrl+A 循环用）。
    screen_stage: u8,
    /// 双击序列守卫：一次双击只提交一次复制。
    dbl: selection::DoubleClickTracker,
    started: std::time::Instant,
    /// 光标下识别到的窗口/内部卡片矩形，选择阶段画高亮、单击选该区域。
    win_hover: Option<(i32, i32, i32, i32)>,
    /// 光标下识别到的嵌套区域栈（小控件 → 卡片 → 面板 → 整窗），滚轮可逐层切换。
    win_stack: Vec<(i32, i32, i32, i32)>,
    /// 当前选中的嵌套层级下标（0 = 最贴合光标的内部卡片/控件）。
    win_depth: usize,
    /// 表情贴纸资源（首次打开贴纸面板时从图库加载）。
    sticker_src: Vec<annotate::Sticker>,
    /// 贴纸面板当前页（每页 10 张）。
    sticker_page: usize,
    /// 选中待放置的贴纸（在画布上点一下即放下）。
    pending_sticker: Option<annotate::Sticker>,
    /// 正在拖动某个贴纸：(shapes 下标, 上次指针位置)。
    sticker_drag: Option<(usize, (i32, i32))>,
    /// 次级栏数值框内联编辑缓冲（直接键入字号/线宽/强度）。
    size_edit: Option<String>,
    hint: Option<String>,
}

/// 退回重选时保存的标注工作，恢复时原样放回。
#[derive(Clone)]
struct SavedWork {
    shapes: Vec<Shape>,
    redo: Vec<Shape>,
    next_number: u32,
    sel: Option<(i32, i32, i32, i32)>,
}

/// 输入法组合状态：候选阶段的 Enter 不得复制截图。
static IME_COMPOSING: AtomicBool = AtomicBool::new(false);

static APP: OnceLock<Mutex<App>> = OnceLock::new();

impl App {
    fn ime_clear(&self) {
        IME_COMPOSING.store(false, Ordering::Relaxed);
    }

    /// 首次调用时从表情包图库加载缩略图（RGBA→BGRA），之后复用缓存。
    fn ensure_stickers(&mut self) {
        if !self.sticker_src.is_empty() {
            return;
        }
        for item in clippin_core::emoji::list() {
            if let Some((rgba, w, h)) = clippin_core::emoji::load_rgba(&item.path) {
                let mut bgra = Vec::with_capacity(rgba.len());
                for px in rgba.as_chunks::<4>().0 {
                    bgra.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
                }
                if !bgra.is_empty() {
                    self.sticker_src.push(annotate::Sticker {
                        bgra: std::sync::Arc::new(bgra),
                        w,
                        h,
                    });
                }
            }
        }
    }

    /// 当前颜色：前 5 个来自调色板，第 6 个是取色器抓的自定义色。
    fn color(&self) -> [u8; 3] {
        PALETTE
            .get(self.color_index)
            .copied()
            .unwrap_or(self.custom)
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

/// 把右键/Esc 的分层动作应用到真实窗口状态；返回 true 表示应退出覆盖层。
fn apply_layer_to_app(app: &mut App, before: &UiSnapshot, step: LayerStep, hwnd: HWND) -> bool {
    match step {
        LayerStep::ClosePopup => {
            app.popup = None;
            app.hint = Some("已收起弹层".to_owned());
        }
        LayerStep::CancelText => {
            app.text_at = None;
            app.text_buf.clear();
            app.text_edit = None;
            app.ime_clear();
            app.dragging = false;
            app.hint = Some("已取消文字输入".to_owned());
        }
        LayerStep::CancelDraft => {
            app.draft = None;
            app.dragging = false;
            unsafe {
                ReleaseCapture();
            }
            app.hint = Some("已取消当前草稿".to_owned());
        }
        LayerStep::CancelObject => {
            app.selected = None;
            app.hint = Some("已取消选中对象".to_owned());
        }
        LayerStep::ToMoveTool => {
            app.tool = Tool::Move;
            app.popup = None;
            app.selected = None;
            app.hint = Some("已回到移动工具".to_owned());
        }
        LayerStep::Reselect => {
            app.snapshot = Some(SavedWork {
                shapes: app.shapes.clone(),
                redo: app.redo.clone(),
                next_number: app.next_number,
                sel: app.sel,
            });
            app.phase = Phase::Selecting;
            app.sel = None;
            app.tool = Tool::Move;
            app.selected = None;
            app.draft = None;
            app.text_at = None;
            app.text_buf.clear();
            app.text_edit = None;
            app.dragging = false;
            app.popup = None;
            app.drag = None;
            app.toolbar_visible = false;
            app.exit_guard = false;
            app.discard_armed = false;
            app.hint = Some("已退回重选，标注已保留（Ctrl+Z 可恢复）".to_owned());
        }
        LayerStep::DiscardGuard => {
            app.discard_armed = true;
            app.exit_guard = false;
            app.hint = Some("标注已保留：再按一次右键/退出键放弃并退出".to_owned());
        }
        LayerStep::GuardExit => {
            app.exit_guard = true;
            app.hint = Some("还有未提交标注：再按 Esc 放弃并退出".to_owned());
        }
        LayerStep::ExitScroll => {
            finish_scroll(app, hwnd);
            app.hint = Some("已退出滚动模式".to_owned());
        }
        LayerStep::Exit => {
            app.snapshot = None;
            app.discard_armed = false;
            app.exit_guard = false;
            return true;
        }
        _ => {
            sync_app_after_step(app, before, step);
        }
    }
    false
}

fn zero<T>() -> T {
    unsafe { std::mem::zeroed() }
}

fn ui_phase(p: Phase) -> UiPhase {
    match p {
        Phase::Selecting => UiPhase::Selecting,
        Phase::Annotating => UiPhase::Annotating,
        Phase::Scrolling => UiPhase::Scrolling,
    }
}

fn tool_kind(tool: Tool) -> ToolKindExt {
    match tool {
        Tool::Move => ToolKindExt::Move,
        Tool::Rect | Tool::Ellipse | Tool::Arrow | Tool::Spotlight => ToolKindExt::Shape,
        Tool::Pen | Tool::Highlight | Tool::Mosaic | Tool::Eraser => ToolKindExt::Brush,
        Tool::Text => ToolKindExt::Text,
        Tool::Number => ToolKindExt::Number,
        Tool::Picker => ToolKindExt::Picker,
        // 贴纸和序号一样是「点一下放一个」，复用同一套交互语义。
        Tool::Sticker => ToolKindExt::Number,
    }
}

fn snapshot_of(app: &App) -> UiSnapshot {
    UiSnapshot {
        phase: ui_phase(app.phase),
        popup_open: app.popup.is_some(),
        text_editing: app.text_at.is_some(),
        ime_composing: IME_COMPOSING.load(Ordering::Relaxed),
        dragging: app.dragging,
        tool_move: app.tool == Tool::Move,
        selected_object: app.selected.is_some(),
        has_draft: app.draft.is_some(),
        shapes_count: app.shapes.len(),
        has_snapshot: app.snapshot.is_some(),
        scroll_active: app.phase == Phase::Scrolling,
        exit_guard: app.exit_guard,
        discard_armed: app.discard_armed,
        toolbar_visible: app.toolbar_visible,
        screen_stage: app.screen_stage,
        exit_requested: false,
    }
}

/// 把 Win32 按键转成 `shot_actions` 认识的规范写法；不认识的键返回 None。
fn key_spec(vk: u32, ctrl: bool, shift: bool, alt: bool) -> Option<String> {
    let name = match vk {
        0x1B => "Esc".to_owned(),
        0x0D => "Enter".to_owned(),
        0x08 => "Backspace".to_owned(),
        0x09 => "Tab".to_owned(),
        0x20 => "Space".to_owned(),
        0x2E => "Delete".to_owned(),
        0x2D => "Insert".to_owned(),
        0x24 => "Home".to_owned(),
        0x23 => "End".to_owned(),
        0x21 => "PageUp".to_owned(),
        0x22 => "PageDown".to_owned(),
        0x25 => "Left".to_owned(),
        0x26 => "Up".to_owned(),
        0x27 => "Right".to_owned(),
        0x28 => "Down".to_owned(),
        0xDB => "[".to_owned(),
        0xDD => "]".to_owned(),
        0x30..=0x39 | 0x41..=0x5A => char::from_u32(vk)?.to_ascii_uppercase().to_string(),
        0x70..=0x7B => format!("F{}", vk - 0x70 + 1),
        _ => return None,
    };
    let mut spec = String::new();
    if ctrl {
        spec.push_str("Ctrl+");
    }
    if alt {
        spec.push_str("Alt+");
    }
    if shift {
        spec.push_str("Shift+");
    }
    spec.push_str(&name);
    Some(spec)
}

fn mods_from_keys() -> selection::Modifiers {
    selection::Modifiers {
        shift: shift_down(),
        alt: alt_down(),
        ctrl: ctrl_down(),
    }
}

fn space_down() -> bool {
    unsafe {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_SPACE};
        GetKeyState(VK_SPACE as i32) < 0
    }
}

/// 当前屏的物理矩形（覆盖层本地坐标）。
fn current_monitor_rect(app: &App, pt: (i32, i32)) -> (i32, i32, i32, i32) {
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    let screen_pt = POINT {
        x: pt.0 + app.origin.0,
        y: pt.1 + app.origin.1,
    };
    let mon = unsafe { MonitorFromPoint(screen_pt, MONITOR_DEFAULTTONEAREST) };
    if mon.is_null() {
        return (0, 0, app.width, app.height);
    }
    let mut mi: MONITORINFO = unsafe { std::mem::zeroed() };
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if unsafe { GetMonitorInfoW(mon, &mut mi) } == 0 {
        return (0, 0, app.width, app.height);
    }
    let r = mi.rcMonitor;
    (
        (r.left - app.origin.0).clamp(0, app.width),
        (r.top - app.origin.1).clamp(0, app.height),
        (r.right - app.origin.0).clamp(0, app.width),
        (r.bottom - app.origin.1).clamp(0, app.height),
    )
}

/// 把 `interaction::apply_step` 的结果同步回 App 的真实字段。
/// 快照的保存/恢复由调用方处理，这里只改界面状态。
fn sync_app_after_step(app: &mut App, before: &UiSnapshot, step: LayerStep) {
    let mut ui = snapshot_of(app);
    ui.phase = before.phase;
    ui.popup_open = before.popup_open;
    ui.text_editing = before.text_editing;
    ui.dragging = before.dragging;
    ui.has_draft = before.has_draft;
    ui.tool_move = before.tool_move;
    ui.selected_object = before.selected_object;
    ui.toolbar_visible = before.toolbar_visible;
    ui.exit_guard = before.exit_guard;
    ui.discard_armed = before.discard_armed;
    let visual = interaction::apply_step(&mut ui, step);
    app.phase = match ui.phase {
        UiPhase::Selecting => Phase::Selecting,
        UiPhase::Annotating => Phase::Annotating,
        UiPhase::Scrolling => Phase::Scrolling,
    };
    app.popup = if ui.popup_open { app.popup } else { None };
    app.dragging = ui.dragging;
    app.toolbar_visible = ui.toolbar_visible;
    app.exit_guard = ui.exit_guard;
    app.discard_armed = ui.discard_armed;
    if ui.tool_move {
        app.tool = Tool::Move;
    }
    app.hint = visual.hint;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn main() -> Result<()> {
    clippin_core::logging::install_panic_hook("overlay");
    let config = Config::load();
    unsafe {
        // 必须在建窗口之前：否则拿到的是缩放后的逻辑坐标，截出来会错位。
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let frame = {
        let mut frame =
            clippin_capture::capture_screen_with_options(config.include_cursor).context("抓屏失败")?;
        // HDR / 独占全屏时 BitBlt 会给一张全黑图：优先按 Z 序多窗合成整桌面，再退回前台窗口
        if clippin_capture::looks_blank(&frame) {
            match clippin_capture::capture_screen_wgc() {
                Ok(iin) => {
                    log(&format!(
                        "BitBlt 拿到黑屏，已切到合成回退：{}x{}",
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
    let (origin, width, height) = ((frame.x, frame.y), frame.width as i32, frame.height as i32);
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
        slider_drag: false,
        sel: None,
        tool: Tool::Move,
        color_index: 3,
        width_px: 3,
        shapes: Vec::new(),
        redo: Vec::new(),
        draft: None,
        text_buf: String::new(),
        text_at: None,
        text_edit: None,
        selected: None,
        custom: PALETTE[0],
        picker_rgb_mode: false,
        shape_filled: false,
        mosaic_blur: false,
        spotlight_round: false,
        scroll: None,
        scroll_result: None,
        next_number: 1,
        hover: None,
        hover_token: std::time::Instant::now(),
        popup: None,
        bar_offset: (0, 0),
        bar_drag: None,
        drag: None,
        snapshot: None,
        toolbar_visible: true,
        exit_guard: false,
        discard_armed: false,
        screen_stage: 0,
        dbl: selection::DoubleClickTracker::default(),
        started: std::time::Instant::now(),
        win_hover: None,
        win_stack: Vec::new(),
        win_depth: 0,
        sticker_src: Vec::new(),
        sticker_page: 0,
        pending_sticker: None,
        sticker_drag: None,
        size_edit: None,
        hint: None,
    };
    let _ = APP.set(Mutex::new(app));

    unsafe { run(origin, width, height) }
}

/// 自绘的十字光标：32×32 单色位图，3px 宽实心十字 + 1px 深色描边。
///
/// 纯反色十字在复杂背景（灰底、照片、彩色界面）上仍会看不清；这里改成
/// 「白色实体 + 1px 黑描边」的经典准星：先在描边层填黑，再在十字层填白。
/// 描边只贴着十字走，不会形成方框。臂长 11px、线宽 3px，够粗也够醒目。
unsafe fn small_cross() -> windows_sys::Win32::UI::WindowsAndMessaging::HCURSOR {
    static CACHE: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
    let h = *CACHE.get_or_init(|| {
        const S: i32 = 32;
        const CX: i32 = 15;
        const CY: i32 = 15;
        const ARM: i32 = 8; // 中心到端点，总长 17px
        const HALF: i32 = 1; // 线宽 = HALF*2+1 = 3px
        let mut and_bits = [0xFFu8; (S * S / 8) as usize]; // 默认全透明
        let mut xor_bits = [0u8; (S * S / 8) as usize];
        // white=true → 白(XOR=1)，false → 黑(XOR=0)；两者都置为不透明(AND=0)
        let mut put = |x: i32, y: i32, white: bool| {
            if !(0..S).contains(&x) || !(0..S).contains(&y) {
                return;
            }
            let idx = (y * S + x) as usize;
            let byte = idx / 8;
            let bit = 0x80 >> (idx % 8);
            and_bits[byte] &= !bit;
            if white {
                xor_bits[byte] |= bit;
            } else {
                xor_bits[byte] &= !bit;
            }
        };
        // 十字本体（含 3px 宽度）：横竖贯穿、中心连通。
        let on_cross = |x: i32, y: i32| -> bool {
            let dx = (x - CX).abs();
            let dy = (y - CY).abs();
            (dy <= HALF && dx <= ARM) || (dx <= HALF && dy <= ARM)
        };
        // 先画描边：十字外扩一圈；再画白色本体盖住中间，留下 1px 黑边。
        for y in 0..S {
            for x in 0..S {
                if on_cross(x, y) {
                    put(x, y, true);
                } else if on_cross(x - 1, y)
                    || on_cross(x + 1, y)
                    || on_cross(x, y - 1)
                    || on_cross(x, y + 1)
                {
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

    let title = wide("clippin overlay");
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

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, iparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        // 工具栏按「复制/保存/贴图」时，回投一条消息再收尾：
        // 不能在按钮处理里直接 DestroyWindow，那样 paint 还没结束。
        WM_FINISH => {
            let finish = FinishAction::parse_tag(iparam as u8).unwrap_or(FinishAction::Copy);
            finish_capture(hwnd, finish);
            0
        }
        uia::WM_UIA_READY => {
            if let Some(app) = APP.get() {
                if let Ok(mut app) = app.lock() {
                    if app.phase == Phase::Selecting && !app.dragging {
                        refresh_hover_target(&mut app, hwnd);
                    }
                }
            }
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_IME_STARTCOMPOSITION => {
            IME_COMPOSING.store(true, Ordering::Relaxed);
            DefWindowProcW(hwnd, msg, iparam, lparam)
        }
        WM_IME_ENDCOMPOSITION => {
            IME_COMPOSING.store(false, Ordering::Relaxed);
            DefWindowProcW(hwnd, msg, iparam, lparam)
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
                    // 滑杆拖动：按指针位置换算线宽/字号（1..=12）
                    if app.slider_drag {
                        let value = toolbar::layout(&app)
                            .and_then(|bar| toolbar::slider_value_at(&bar, pt.0));
                        if let Some(v) = value {
                            app.width_px = v;
                        }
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
                    // 鼠标一动就统一按当前状态刷新光标：
                    // 1) 新进程刚起时系统会给 IDC_APPSTARTING，在 WM_MOUSEMOVE 里设一次即可顶掉；
                    // 2) 拖拽调整截图框大小时（SetCapture 期间）系统不会发 WM_SETCURSOR，
                    //    必须在这里同步维持双向缩放箭头，绝不能被细十字覆盖。
                    SetCursor(cursor_for_app(&app, pt));

                    // 选择阶段没拖框时，跟随鼠标自动识别应用内部卡片/控件/窗口（UIA + 像素兜底）
                    if app.phase == Phase::Selecting && !app.dragging {
                        refresh_hover_target(&mut app, hwnd);
                    } else {
                        app.win_hover = None;
                        app.win_stack.clear();
                        app.win_depth = 0;
                    }
                    // 选区拖动/缩放：纯几何层统一处理 Shift 锁轴/正方形、Alt 中心、空格暂移与边界夹取
                    if let Some(drag) = app.drag {
                        let bounds = (0, 0, app.width, app.height);
                        let rect = selection::update_drag(
                            drag,
                            pt,
                            bounds,
                            mods_from_keys(),
                            space_down(),
                        );
                        app.sel = Some(rect);
                    }
                    // 贴纸拖动：按指针位移整体平移中心点 a。
                    if let Some((index, last)) = app.sticker_drag {
                        let dx = pt.0 - last.0;
                        let dy = pt.1 - last.1;
                        if let Some(shape) = app.shapes.get_mut(index) {
                            shape.a = (shape.a.0 + dx, shape.a.1 + dy);
                        }
                        app.sticker_drag = Some((index, pt));
                    }
                    if app.dragging {
                        match app.phase {
                            Phase::Selecting | Phase::Scrolling => {}
                            Phase::Annotating => {
                                if app.tool == Tool::Eraser {
                                    erase_at(&mut app, pt);
                                } else if let Some(draft) = app.draft.as_mut() {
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
                            // 参考图没有单独握把：按住主条空白处即可拖动工具栏
                            if let Some(btn) = bar.hit(pt) {
                                handled = true;
                                if btn != Btn::Opt(toolbar::Opt::ValueEdit) {
                                    commit_size_edit(&mut app);
                                }
                                if btn == Btn::Slider {
                                    if let Some(v) = toolbar::slider_value_at(&bar, pt.0) {
                                        app.width_px = v;
                                    }
                                    app.slider_drag = true;
                                    SetCapture(hwnd);
                                } else {
                                    apply_btn(&mut app, btn);
                                }
                            } else if pt.0 >= bar.outer.0
                                && pt.0 < bar.outer.2
                                && pt.1 >= bar.outer.1
                                && pt.1 < bar.outer.3
                            {
                                commit_size_edit(&mut app);
                                app.bar_drag = Some(pt);
                                handled = true;
                                SetCapture(hwnd);
                            } else if bar.contains(pt) {
                                // 点底板空白处：提交数值输入并吃掉点击，不动笔
                                commit_size_edit(&mut app);
                                handled = true;
                            } else {
                                commit_size_edit(&mut app);
                                if app.popup.is_some() {
                                    // 点别处收起二级弹层
                                    app.popup = None;
                                }
                            }
                        }
                    }
                    if !handled {
                        match app.phase {
                            Phase::Selecting => {
                                app.anchor = Some(pt);
                                app.sel = None;
                                app.drag = Some(selection::begin_selecting_drag(pt));
                                app.dragging = true;
                                SetCapture(hwnd);
                            }
                            Phase::Annotating => {
                                // 任何工具下点中选区边缘/角手柄都能直接拖拽调整截图框大小（对齐 PixPin）
                                let on_edge = app.sel.and_then(|sel| {
                                    let h = selection::hit_handle(sel, pt, HANDLE_HIT_PX);
                                    if matches!(h, selection::Handle::Inside | selection::Handle::None) {
                                        None
                                    } else {
                                        selection::begin_move_drag(sel, pt, HANDLE_HIT_PX)
                                    }
                                });
                                if let Some(drag) = on_edge {
                                    commit_text(&mut app);
                                    app.drag = Some(drag);
                                    app.dragging = true;
                                    SetCapture(hwnd);
                                    SetCursor(cursor_for_app(&app, pt));
                                } else {
                                    match app.tool {
                                        Tool::Move => {
                                            // 先判贴纸：点中贴纸就拖动它（优先于整图移动）。
                                            let hit_sticker = app.hit_shape(pt).filter(|i| {
                                                app.shapes[*i].tool == Tool::Sticker
                                            });
                                            if let Some(index) = hit_sticker {
                                                commit_text(&mut app);
                                                app.selected = Some(index);
                                                app.sticker_drag = Some((index, pt));
                                                app.dragging = true;
                                                SetCapture(hwnd);
                                            } else if let Some(sel) = app.sel {
                                                // 选区内按下 = 整体挪；贴近边/角 = 缩放；选外面不动
                                                if let Some(drag) =
                                                    selection::begin_move_drag(sel, pt, HANDLE_HIT_PX)
                                                {
                                                    if matches!(drag.kind, selection::DragKind::Move { .. })
                                                    {
                                                        commit_text(&mut app);
                                                        app.selected = None;
                                                    }
                                                    app.drag = Some(drag);
                                                    app.dragging = true;
                                                    SetCapture(hwnd);
                                                    SetCursor(cursor_for_app(&app, pt));
                                                }
                                            }
                                        }
                                        Tool::Eraser => {
                                            commit_text(&mut app);
                                            erase_at(&mut app, pt);
                                            app.dragging = true;
                                            SetCapture(hwnd);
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
                                        Tool::Sticker => {
                                            commit_text(&mut app);
                                            if let Some(s) = app.pending_sticker.take() {
                                                // 一次性放置：放完就回到移动工具，不再每点一下冒一个。
                                                let mut shape =
                                                    Shape::new(Tool::Sticker, pt, app.color(), app.width_px);
                                                shape.sticker = Some(s);
                                                push_shape(&mut app, shape);
                                                app.selected = Some(app.shapes.len() - 1);
                                                app.tool = Tool::Move;
                                                app.hint =
                                                    Some("贴纸已放下：拖动可调整位置，Delete 可删除".to_owned());
                                            } else {
                                                // 手上没贴纸：重新打开选择面板
                                                app.ensure_stickers();
                                                app.popup = Some(Group::Sticker);
                                            }
                                        }
                                        Tool::Picker => {
                                            commit_text(&mut app);
                                            let rgb = app.sample(pt.0, pt.1);
                                            app.custom = rgb;
                                            app.color_index = PALETTE.len();
                                            let text = format_color(rgb, app.picker_rgb_mode);
                                            let _ = clipboard::write_text(&text);
                                            app.hint = Some(format!("已取色 {text}（已复制到剪贴板）"));
                                            app.selected = None;
                                        }
                                        _ => {
                                            commit_text(&mut app);
                                            app.selected = None;
                                            let mut shape =
                                                Shape::new(app.tool, pt, app.color(), app.width_px);
                                            shape.b = pt;
                                            shape.filled = app.shape_filled;
                                            shape.blur = app.mosaic_blur;
                                            shape.round_spotlight = app.spotlight_round;
                                            app.draft = Some(shape);
                                            app.dragging = true;
                                            SetCapture(hwnd);
                                        }
                                    }
                                }
                            }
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
                    // 拖完工具栏/滑杆就松手：偏移已经记在 bar_offset 里
                    let was_bar_drag = app.bar_drag.take().is_some();
                    let was_slider = app.slider_drag;
                    app.slider_drag = false;
                    let finished_drag = app.drag.take();
                    if app.sticker_drag.take().is_some() {
                        app.selected = app.hit_shape(pt);
                    }

                    ReleaseCapture();
                    if was_bar_drag || was_slider {
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                        return 0;
                    }
                    match app.phase {
                        Phase::Selecting => {
                            if let Some(anchor) = app.anchor.take() {
                                let bounds = (0, 0, app.width, app.height);
                                let drag = finished_drag
                                    .unwrap_or_else(|| selection::begin_selecting_drag(anchor));
                                let rect = selection::update_drag(
                                    drag,
                                    pt,
                                    bounds,
                                    mods_from_keys(),
                                    false,
                                );
                                if rect.2 - rect.0 >= 4 && rect.3 - rect.1 >= 4 {
                                    app.sel = Some(rect);
                                    app.phase = Phase::Annotating;
                                    app.tool = Tool::Move;
                                    app.toolbar_visible = true;
                                    app.screen_stage = 0;
                                } else if let Some(window) = app.win_hover {
                                    // 没拖动 = 点了一下窗口，直接框住整个窗口
                                    app.sel =
                                        selection::select_window(window, bounds).or(Some(window));
                                    app.phase = Phase::Annotating;
                                    app.tool = Tool::Move;
                                    app.toolbar_visible = true;
                                } else {
                                    app.sel = None;
                                }
                            }
                        }
                        Phase::Annotating => {
                            if let Some(draft) = app.draft.take() {
                                // 用原始落点算拖动距离：bounds() 带了笔宽内边距，
                                // 拿它判断会把「点一下」误当成 6px 的小图形。
                                let (dx, dy) =
                                    ((draft.b.0 - draft.a.0).abs(), (draft.b.1 - draft.a.1).abs());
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
            let pt = mouse_point(lparam);
            let mut finish: Option<FinishAction> = None;
            if let Some(app) = APP.get() {
                if let Ok(mut app) = app.lock() {
                    if app.phase == Phase::Selecting {
                        // 选择阶段双击 = 整个虚拟桌面
                        app.sel = Some((0, 0, app.width, app.height));
                        app.phase = Phase::Annotating;
                        app.tool = Tool::Move;
                        app.toolbar_visible = true;
                        app.anchor = None;
                    } else if app.phase == Phase::Annotating {
                        let over_bar = toolbar::layout(&app).is_some_and(|bar| bar.contains(pt));
                        let profile = BindingProfile::from_config(&app.config);
                        let now = app.started.elapsed().as_millis() as u64;
                        let out = if over_bar {
                            interaction::double_click_on_control()
                        } else {
                            let hit_object = app.hit_shape(pt).is_some();
                            interaction::double_click_step(
                                &snapshot_of(&app),
                                !hit_object,
                                &profile,
                                &mut app.dbl,
                                now,
                                pt,
                            )
                        };
                        if out.1 == Some(ShotAction::Copy) {
                            finish = Some(FinishAction::Copy);
                        }
                    }
                }
            }
            if let Some(finish) = finish {
                finish_capture(hwnd, finish);
                return 0;
            }
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_RBUTTONUP => {
            // 右键逐层：收弹层 → 取消输入/草稿/对象 → 回移动工具 → 退回重选(保留快照) → 确认放弃 → 退出
            let mut quit = false;
            if let Some(app) = APP.get() {
                if let Ok(mut app) = app.lock() {
                    let before = snapshot_of(&app);
                    let step = interaction::right_click_step(&before);
                    match step {
                        LayerStep::ClosePopup => {
                            app.popup = None;
                            app.hint = Some("已收起弹层".to_owned());
                        }
                        LayerStep::CancelText => {
                            app.text_at = None;
                            app.text_buf.clear();
                            app.text_edit = None;
                            app.dragging = false;
                            app.hint = Some("已取消文字输入".to_owned());
                        }
                        LayerStep::CancelDraft => {
                            app.draft = None;
                            app.dragging = false;
                            ReleaseCapture();
                            app.hint = Some("已取消当前草稿".to_owned());
                        }
                        LayerStep::CancelObject => {
                            app.selected = None;
                            app.hint = Some("已取消选中对象".to_owned());
                        }
                        LayerStep::ToMoveTool => {
                            app.tool = Tool::Move;
                            app.popup = None;
                            app.selected = None;
                            app.hint = Some("已回到移动工具".to_owned());
                        }
                        LayerStep::Reselect => {
                            app.snapshot = Some(SavedWork {
                                shapes: app.shapes.clone(),
                                redo: app.redo.clone(),
                                next_number: app.next_number,
                                sel: app.sel,
                            });
                            app.phase = Phase::Selecting;
                            app.sel = None;
                            app.tool = Tool::Move;
                            app.selected = None;
                            app.draft = None;
                            app.text_at = None;
                            app.text_buf.clear();
                            app.text_edit = None;
                            app.dragging = false;
                            app.popup = None;
                            app.drag = None;
                            app.toolbar_visible = false;
                            app.exit_guard = false;
                            app.discard_armed = false;
                            app.hint = Some("已退回重选，标注已保留（Ctrl+Z 可恢复）".to_owned());
                        }
                        LayerStep::DiscardGuard => {
                            app.discard_armed = true;
                            app.exit_guard = false;
                            app.hint = Some("标注已保留：再按一次右键放弃并退出".to_owned());
                        }
                        LayerStep::ExitScroll => {
                            finish_scroll(&mut app, hwnd);
                            app.hint = Some("已退出滚动模式".to_owned());
                        }
                        LayerStep::Exit => {
                            app.snapshot = None;
                            app.discard_armed = false;
                            app.exit_guard = false;
                            quit = true;
                        }
                        _ => {
                            sync_app_after_step(&mut app, &before, step);
                        }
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
            let mut pass_to_def = false;
            if let Some(app_holder) = APP.get() {
                let mut finish: Option<FinishAction> = None;
                let mut quit = false;
                if let Ok(mut app) = app_holder.lock() {
                    let ctrl = ctrl_down();
                    let shift = shift_down();
                    let alt = alt_down();
                    let key = iparam as u32;
                    let repeat = ((lparam >> 30) & 1) != 0;
                    let cfg = app.config.clone();
                    if std::env::var("CLIPPIN_KEY_DEBUG").is_ok() {
                        use std::io::Write;
                        let _ = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(std::env::temp_dir().join("clippin-keys.log"))
                            .and_then(|mut f| {
                                writeln!(
                                    f,
                                    "key=0x{key:02x} ctrl={ctrl} shift={shift} alt={alt} profile={} phase={:?}",
                                    cfg.shot_profile, app.phase
                                )
                            });
                    }
                    let ime = IME_COMPOSING.load(Ordering::Relaxed);
                    if ime {
                        // 中文输入法组合期间所有按键（含候选回车/数字）都交给输入法窗口处理，
                        // 不能在这里吞掉，否则候选无法选、汉字永远上不了屏。
                        pass_to_def = true;
                    } else if app.size_edit.is_some() {
                        // 次级栏字号/线宽直接输入模式：Esc 取消、Enter 确认、数字/退格交给 WM_CHAR
                        if key == KEY_ESCAPE {
                            app.size_edit = None;
                            app.hint = Some("已取消数值输入".to_owned());
                        } else if key == KEY_RETURN {
                            commit_size_edit(&mut app);
                        } else {
                            pass_to_def = true;
                        }
                    } else if app.text_at.is_some() {
                        // 文字编辑：Esc 取消、回车提交；其余按键（字符、退格、方向键、输入法切换）
                        // 必须继续走 DefWindowProc -> TranslateMessage -> WM_CHAR，之前在这里
                        // 全部返回 0，导致标注文字完全打不出来。
                        if key == KEY_ESCAPE {
                            app.text_at = None;
                            app.text_buf.clear();
                            app.text_edit = None;
                            app.hint = Some("已取消文字输入".to_owned());
                        } else if key == KEY_RETURN {
                            commit_text(&mut app);
                        } else if ctrl && key == 0x56 {
                            // Ctrl+V：把剪贴板文本贴进标注输入框
                            if let Some(text) = clipboard::read_text() {
                                for c in text.chars() {
                                    if c != '\r' && c != '\n' && app.text_buf.chars().count() < 200 {
                                        app.text_buf.push(c);
                                    }
                                }
                            }
                        } else {
                            pass_to_def = true;
                        }
                    } else if let Some(spec) = key_spec(key, ctrl, shift, alt) {
                        let profile = BindingProfile::from_config(&cfg);
                        let before = snapshot_of(&app);
                        let resolved = interaction::resolve_ui(
                            &before,
                            tool_kind(app.tool),
                            &InputEvent::Key { spec, repeat },
                            &profile,
                        );
                        match resolved.action {
                            ShotAction::Ime => {}
                            ShotAction::DismissPopup => {
                                app.popup = None;
                                app.hint = Some("已收起弹层".to_owned());
                            }
                            ShotAction::Close
                            | ShotAction::ExitScroll
                            | ShotAction::CancelDraft => {
                                let step = if before.phase == UiPhase::Scrolling {
                                    LayerStep::ExitScroll
                                } else if resolved.action == ShotAction::CancelDraft {
                                    LayerStep::CancelDraft
                                } else {
                                    interaction::escape_step(&before)
                                };
                                quit = apply_layer_to_app(&mut app, &before, step, hwnd);
                            }
                            ShotAction::Back => {
                                if before.phase == UiPhase::Selecting
                                    && before.has_snapshot
                                    && !before.discard_armed
                                {
                                    app.discard_armed = true;
                                    app.hint =
                                        Some("标注已保留：再按一次返回键放弃并退出".to_owned());
                                } else if before.phase == UiPhase::Selecting {
                                    quit = true;
                                } else {
                                    let step = interaction::right_click_step(&before);
                                    quit = apply_layer_to_app(&mut app, &before, step, hwnd);
                                }
                            }
                            ShotAction::Confirm => {
                                if before.phase == UiPhase::Scrolling {
                                    finish_scroll(&mut app, hwnd);
                                    app.hint = Some("已结束滚动并生成标注底图".to_owned());
                                } else if before.phase == UiPhase::Selecting {
                                    app.sel = Some((0, 0, app.width, app.height));
                                    app.phase = Phase::Annotating;
                                    app.tool = Tool::Move;
                                    app.toolbar_visible = true;
                                    app.screen_stage = 2;
                                } else {
                                    finish = Some(FinishAction::Copy);
                                }
                            }
                            ShotAction::Copy => finish = Some(FinishAction::Copy),
                            ShotAction::SaveAs => finish = Some(FinishAction::SaveAs),
                            ShotAction::QuickSave => finish = Some(FinishAction::QuickSave),
                            ShotAction::Pin => finish = Some(FinishAction::Pin),
                            ShotAction::Ocr => finish = Some(FinishAction::Ocr),
                            ShotAction::ScrollCapture => {
                                if !start_scroll(&mut app, hwnd) {
                                    app.hint = Some("长截图需要先框选一块区域".to_owned());
                                }
                            }
                            ShotAction::Undo => {
                                if app.phase == Phase::Selecting && app.snapshot.is_some() {
                                    if let Some(saved) = app.snapshot.take() {
                                        app.shapes = saved.shapes;
                                        app.redo = saved.redo;
                                        app.next_number = saved.next_number;
                                        app.sel = saved.sel;
                                        app.phase = Phase::Annotating;
                                        app.tool = Tool::Move;
                                        app.toolbar_visible = true;
                                        app.exit_guard = false;
                                        app.discard_armed = false;
                                        app.hint = Some("已恢复标注".to_owned());
                                    }
                                } else if let Some(shape) = app.shapes.pop() {
                                    app.renumber();
                                    app.redo.push(shape);
                                }
                                app.selected = None;
                            }
                            ShotAction::Redo => {
                                if let Some(shape) = app.redo.pop() {
                                    app.shapes.push(shape);
                                    app.renumber();
                                }
                                app.selected = None;
                            }
                            ShotAction::DeleteSelected => {
                                app.delete_selected();
                            }
                            ShotAction::Deselect => {
                                app.selected = None;
                                app.hint = Some("已取消选中对象".to_owned());
                            }
                            ShotAction::Fullscreen => {
                                let rect = current_monitor_rect(&app, app.cursor);
                                if rect.2 - rect.0 > 1 && rect.3 - rect.1 > 1 {
                                    app.sel = Some(rect);
                                    app.phase = Phase::Annotating;
                                    app.tool = Tool::Move;
                                    app.toolbar_visible = true;
                                    app.screen_stage = 1;
                                    app.hint = Some("已选中当前屏（再按选虚拟桌面）".to_owned());
                                }
                            }
                            ShotAction::VirtualDesktop => {
                                app.sel = Some((0, 0, app.width, app.height));
                                app.phase = Phase::Annotating;
                                app.tool = Tool::Move;
                                app.toolbar_visible = true;
                                app.screen_stage = 2;
                                app.hint = Some("已选中虚拟桌面".to_owned());
                            }
                            ShotAction::Nudge => {
                                if let Some(sel) = app.sel {
                                    let bounds = (0, 0, app.width, app.height);
                                    app.sel = Some(selection::nudge_rect(
                                        sel,
                                        resolved.delta.0,
                                        resolved.delta.1,
                                        bounds,
                                    ));
                                }
                            }
                            ShotAction::Resize => {
                                if let Some(sel) = app.sel {
                                    let bounds = (0, 0, app.width, app.height);
                                    app.sel = Some(selection::resize_edge(
                                        sel,
                                        resolved.edge,
                                        resolved.delta,
                                        bounds,
                                    ));
                                }
                            }
                            ShotAction::ToggleToolbar => {
                                app.toolbar_visible = !app.toolbar_visible;
                                app.popup = None;
                                app.hint = Some(if app.toolbar_visible {
                                    "工具栏已显示".to_owned()
                                } else {
                                    "工具栏已隐藏，按空格再显示".to_owned()
                                });
                            }
                            ShotAction::TextInput => {}
                            _ => {
                                // 未绑定到动作表的按键保留原有局部快捷：
                                // 选区/取色阶段支持 Shift 切换 HEX/RGB、C 复制光标色值（对齐 PixPin）；
                                // 1-9 选工具、Ctrl+1..6 选色、[ ] 调粗细。
                                if app.text_at.is_none()
                                    && (app.phase == Phase::Selecting || app.tool == Tool::Picker)
                                {
                                    if key == 0x10 && !repeat {
                                        app.picker_rgb_mode = !app.picker_rgb_mode;
                                        app.hint = Some(if app.picker_rgb_mode {
                                            "取色格式已切换为 RGB".to_owned()
                                        } else {
                                            "取色格式已切换为 HEX".to_owned()
                                        });
                                        InvalidateRect(hwnd, std::ptr::null(), 0);
                                        return 0;
                                    }
                                    if key == 0x43 && !ctrl && !alt && !shift {
                                        let rgb = app.sample(app.cursor.0, app.cursor.1);
                                        app.custom = rgb;
                                        app.color_index = PALETTE.len();
                                        let text = format_color(rgb, app.picker_rgb_mode);
                                        let _ = clipboard::write_text(&text);
                                        app.hint = Some(format!(
                                            "已复制色值 {text}（按 Esc 退出或继续选区）"
                                        ));
                                        InvalidateRect(hwnd, std::ptr::null(), 0);
                                        return 0;
                                    }
                                }
                                match key {
                                    KEY_DELETE => {
                                        app.delete_selected();
                                    }
                                    0x31..=0x39 if !ctrl && !alt => {
                                        commit_text(&mut app);
                                        app.popup = None;
                                        app.tool = Tool::ALL
                                            [((key - 0x31) as usize).min(Tool::ALL.len() - 1)];
                                    }
                                    0x31..=0x36 if ctrl => {
                                        app.color_index = (key - 0x31) as usize;
                                    }
                                    KEY_BRACKET_LEFT => {
                                        app.width_px = (app.width_px - 1).max(1);
                                    }
                                    KEY_BRACKET_RIGHT => {
                                        app.width_px = (app.width_px + 1).min(36);
                                    }
                                    _ => {}
                                }
                            }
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
            if pass_to_def {
                // 交给系统生成 WM_CHAR / 喂给当前输入法（文字输入与 IME 组合必须走这条路）
                return DefWindowProcW(hwnd, msg, iparam, lparam);
            }
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_IME_CHAR => {
            let ch = iparam as u32;
            if let Some(app) = APP.get() {
                if let Ok(mut app) = app.lock() {
                    if app.text_at.is_some() {
                        if let Some(c) = char::from_u32(ch) {
                            if !c.is_control() && app.text_buf.chars().count() < 200 {
                                app.text_buf.push(c);
                                InvalidateRect(hwnd, std::ptr::null(), 0);
                            }
                        }
                    }
                }
            }
            0
        }
        WM_CHAR => {
            let ch = iparam as u32;
            let mut dirty = false;
            if let Some(app) = APP.get() {
                if let Ok(mut app) = app.lock() {
                    if let Some(buf) = app.size_edit.as_mut() {
                        match ch {
                            8 => {
                                buf.pop();
                                dirty = true;
                            }
                            13 => {
                                commit_size_edit(&mut app);
                                dirty = true;
                            }
                            b if (b'0' as u32..=b'9' as u32).contains(&b) && buf.len() < 3 => {
                                buf.push(b as u8 as char);
                                dirty = true;
                            }
                            _ => {}
                        }
                    } else if app.text_at.is_some() {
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
                                    if c != '\r' && c != '\n' && app.text_buf.chars().count() < 200
                                    {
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
                    // 选择阶段滚轮：在光标下识别到的嵌套卡片/面板/整窗层级间切换（对齐 PixPin）
                    if app.phase == Phase::Selecting && !app.dragging && app.win_stack.len() > 1 {
                        if delta > 0 {
                            app.win_depth = (app.win_depth + 1).min(app.win_stack.len() - 1);
                        } else if delta < 0 {
                            app.win_depth = app.win_depth.saturating_sub(1);
                        }
                        app.win_hover = app.win_stack.get(app.win_depth).copied();
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                        return 0;
                    }
                    let profile = BindingProfile::from_config(&app.config);
                    let before = snapshot_of(&app);
                    let resolved = interaction::resolve_ui(
                        &before,
                        tool_kind(app.tool),
                        &InputEvent::Wheel { delta },
                        &profile,
                    );
                    match resolved.action {
                        ShotAction::WheelWidth => {
                            let step = if delta > 0 { 1 } else { -1 };
                            app.width_px = (app.width_px + step).clamp(1, 36);
                        }
                        ShotAction::WheelZoom => {
                            // 移动工具滚轮缩放选区（以中心为轴，至少 8px，夹在画布内）
                            let step = if delta > 0 { 1 } else { -1 };
                            if let Some((x0, y0, x1, y1)) = app.sel {
                                let w = (x1 - x0).max(1);
                                let h = (y1 - y0).max(1);
                                let factor = if step > 0 { 1.06_f32 } else { 1.0 / 1.06_f32 };
                                let max_w = app.width.max(1);
                                let max_h = app.height.max(1);
                                let nw =
                                    ((w as f32 * factor).round() as i32).clamp(8.min(max_w), max_w);
                                let nh =
                                    ((h as f32 * factor).round() as i32).clamp(8.min(max_h), max_h);
                                let cx = (x0 + x1) / 2;
                                let cy = (y0 + y1) / 2;
                                let nx0 = (cx - nw / 2).clamp(0, (max_w - nw).max(0));
                                let ny0 = (cy - nh / 2).clamp(0, (max_h - nh).max(0));
                                app.sel = Some((nx0, ny0, nx0 + nw, ny0 + nh));
                            }
                        }
                        ShotAction::ScrollStep => {
                            // 滚动模式下覆盖层是「可穿透」的，滚轮由钩子计数（见 ll_mouse）
                        }
                        _ => {}
                    }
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
                if let Ok(app) = app.lock() {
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
            let cur = if let Some(m) = APP.get() {
                if let Ok(app) = m.lock() {
                    let pt = (p.x - app.origin.0, p.y - app.origin.1);
                    cursor_for_app(&app, pt)
                } else {
                    small_cross()
                }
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

/// 截图框边/角手柄命中半径（光标提示与点击判定共用，保证手感一致）。
const HANDLE_HIT_PX: i32 = 10;

unsafe fn cursor_for_handle(handle: selection::Handle) -> Option<HCURSOR> {
    match handle {
        selection::Handle::TopLeft | selection::Handle::BottomRight => {
            Some(LoadCursorW(std::ptr::null_mut(), IDC_SIZENWSE))
        }
        selection::Handle::TopRight | selection::Handle::BottomLeft => {
            Some(LoadCursorW(std::ptr::null_mut(), IDC_SIZENESW))
        }
        selection::Handle::Top | selection::Handle::Bottom => {
            Some(LoadCursorW(std::ptr::null_mut(), IDC_SIZENS))
        }
        selection::Handle::Left | selection::Handle::Right => {
            Some(LoadCursorW(std::ptr::null_mut(), IDC_SIZEWE))
        }
        _ => None,
    }
}

/// 统一计算当前鼠标指针样式（`WM_MOUSEMOVE` 与 `WM_SETCURSOR` 共享）。
unsafe fn cursor_for_app(app: &App, pt: (i32, i32)) -> HCURSOR {
    if app.bar_drag.is_some() || app.sticker_drag.is_some() {
        return LoadCursorW(std::ptr::null_mut(), IDC_SIZEALL);
    }
    if let Some(drag) = app.drag {
        match drag.kind {
            selection::DragKind::Resize { handle, .. } => {
                if let Some(c) = cursor_for_handle(handle) {
                    return c;
                }
            }
            selection::DragKind::Move { .. } => {
                return LoadCursorW(std::ptr::null_mut(), IDC_SIZEALL);
            }
            _ => {
                return small_cross();
            }
        }
    }
    if app.phase == Phase::Annotating {
        if toolbar::layout(app).is_some_and(|bar| bar.contains(pt)) {
            return LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
        }
        if let Some(sel) = app.sel {
            let handle = selection::hit_handle(sel, pt, HANDLE_HIT_PX);
            if let Some(c) = cursor_for_handle(handle) {
                return c;
            }
            if handle == selection::Handle::Inside {
                if app.tool == Tool::Move {
                    return LoadCursorW(std::ptr::null_mut(), IDC_SIZEALL);
                }
                if app.tool == Tool::Text {
                    return LoadCursorW(std::ptr::null_mut(), IDC_IBEAM);
                }
            }
        }
    }
    small_cross()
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

fn refresh_hover_target(app: &mut App, hwnd: HWND) {
    let Some(hit) = top_window_under_cursor(hwnd, app.origin) else {
        app.win_hover = None;
        app.win_stack.clear();
        app.win_depth = 0;
        return;
    };
    let (mut stack, _ready) = uia::query_stack(
        hit.hwnd as isize,
        hit.rect,
        app.cursor,
        app.origin,
        hwnd as isize,
    );
    // 若 UIA 未暴露内部卡片（如自绘 Canvas/GPU 界面），用像素边界探测补一张局部卡片
    if stack.len() <= 1 {
        if let Some(card) = uia::detect_visual_card(
            app.canvas.bits(),
            app.canvas.stride,
            app.width,
            app.height,
            hit.rect,
            app.cursor,
        ) {
            stack.insert(0, card);
        }
    }
    let prev_inner = app.win_stack.first().copied();
    let next_inner = stack.first().copied();
    if prev_inner != next_inner {
        app.win_depth = 0;
    } else if !stack.is_empty() {
        app.win_depth = app.win_depth.min(stack.len() - 1);
    }
    app.win_hover = stack.get(app.win_depth).copied();
    app.win_stack = stack;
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

fn commit_size_edit(app: &mut App) {
    let Some(raw) = app.size_edit.take() else {
        return;
    };
    let Ok(val) = raw.trim().parse::<i32>() else {
        return;
    };
    if matches!(app.tool, Tool::Text | Tool::Number) {
        // 字号 = width_px + 12，支持直接键入 13..=48
        app.width_px = (val - 12).clamp(1, 36);
    } else {
        app.width_px = val.clamp(1, 36);
    }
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
    if std::env::var("CLIPPIN_BAR_DEBUG").is_ok() {
        log(&format!("apply_btn: {btn:?} tool={:?}", app.tool));
    }
    match btn {
        Btn::Tool(i) | Btn::PopTool(i) => {
            commit_text(app);
            let picked = Tool::ALL[i.min(Tool::ALL.len() - 1)];
            // 任何工具切换先清掉旧弹层，彻底杜绝上一个功能的二级栏/菜单残留
            app.popup = None;
            if matches!(btn, Btn::Tool(_)) && picked == app.tool && picked != Tool::Move {
                // 主栏同一功能图标再点一次 = 取消该工具，退回「移动截图框」
                app.tool = Tool::Move;
            } else {
                app.tool = picked;
                if picked == Tool::Sticker {
                    app.ensure_stickers();
                    app.popup = Some(Group::Sticker);
                    app.pending_sticker = None;
                }
            }
        }
        Btn::StickerPick(slot) => {
            let start = app.sticker_page * 10;
            if let Some(s) = app.sticker_src.get(start + slot).cloned() {
                app.pending_sticker = Some(s);
                app.tool = Tool::Sticker;
                app.popup = None;
                app.hint = Some("在选区里点一下放下表情贴纸".to_owned());
            }
        }
        Btn::StickerPrev => {
            app.sticker_page = app.sticker_page.saturating_sub(1);
        }
        Btn::StickerNext => {
            let pages = app.sticker_src.len().div_ceil(10).saturating_sub(1);
            app.sticker_page = (app.sticker_page + 1).min(pages);
        }
        Btn::Group(group) => {
            commit_text(app);
            let was_open = app.popup == Some(group);
            if was_open {
                // 再次点击当前已展开的分组：收起二级菜单；若为工具组则退回移动态
                app.popup = None;
                if matches!(group, Group::Shapes | Group::Brushes | Group::Mosaic) {
                    app.tool = Tool::Move;
                }
            } else {
                // 切换到新的分组菜单：旧弹层自动被替换，且参数行在弹层展开时隐藏
                app.popup = Some(group);
                match group {
                    Group::Shapes => {
                        if !matches!(app.tool, Tool::Rect | Tool::Ellipse | Tool::Spotlight) {
                            app.tool = Tool::Rect;
                        }
                    }
                    Group::Brushes => {
                        if !matches!(app.tool, Tool::Pen | Tool::Highlight) {
                            app.tool = Tool::Pen;
                        }
                    }
                    Group::Mosaic => {
                        app.tool = Tool::Mosaic;
                    }
                    Group::More | Group::Collect => {
                        // 点开「更多」菜单时切回移动态，关闭后不会意外残留上一个绘制工具的次级栏
                        app.tool = Tool::Move;
                    }
                    Group::Sticker => {
                        app.ensure_stickers();
                        app.tool = Tool::Sticker;
                        app.pending_sticker = None;
                    }
                }
            }
        }
        Btn::Slider => {}
        Btn::PopColor(i) | Btn::Opt(toolbar::Opt::Color(i)) => {
            app.color_index = i.min(PALETTE.len());
            app.popup = None;
        }
        Btn::Opt(toolbar::Opt::ShapeHollow) => {
            app.shape_filled = false;
            app.popup = None;
        }
        Btn::Opt(toolbar::Opt::ShapeFilled) => {
            app.shape_filled = true;
            app.popup = None;
        }
        Btn::Opt(toolbar::Opt::MosaicPixel) => {
            app.tool = Tool::Mosaic;
            app.mosaic_blur = false;
            app.popup = None;
        }
        Btn::Opt(toolbar::Opt::MosaicBlur) => {
            app.tool = Tool::Mosaic;
            app.mosaic_blur = true;
            app.popup = None;
        }
        Btn::Opt(toolbar::Opt::SpotRect) => {
            app.tool = Tool::Spotlight;
            app.spotlight_round = false;
            app.popup = None;
        }
        Btn::Opt(toolbar::Opt::SpotEllipse) => {
            app.tool = Tool::Spotlight;
            app.spotlight_round = true;
            app.popup = None;
        }
        Btn::Opt(toolbar::Opt::ValueEdit) => {
            if app.size_edit.is_some() {
                commit_size_edit(app);
            } else {
                let cur = if matches!(app.tool, Tool::Text | Tool::Number) {
                    app.width_px + 12
                } else {
                    app.width_px
                };
                app.size_edit = Some(cur.to_string());
                app.hint = Some("直接输入数字并按 Enter 确认，Esc 取消".to_owned());
            }
        }
        Btn::Opt(toolbar::Opt::Dec) => {
            app.width_px = (app.width_px - 1).max(1);
        }
        Btn::Opt(toolbar::Opt::Inc) => {
            app.width_px = (app.width_px + 1).min(36);
        }
        Btn::Width(dir) => {
            app.width_px = if dir > 0 {
                (app.width_px + 1).min(36)
            } else {
                (app.width_px - 1).max(1)
            };
        }
        Btn::Undo => {
            commit_text(app);
            app.popup = None;
            if let Some(shape) = app.shapes.pop() {
                app.renumber();
                app.redo.push(shape);
            }
            app.selected = None;
        }
        Btn::Redo => {
            commit_text(app);
            app.popup = None;
            if let Some(shape) = app.redo.pop() {
                app.shapes.push(shape);
                app.renumber();
            }
            app.selected = None;
        }
        Btn::Copy | Btn::Save | Btn::Pin | Btn::Ocr => {
            commit_text(app);
            app.popup = None;
            let finish = match btn {
                Btn::Copy => FinishAction::Copy,
                Btn::Save => FinishAction::SaveAs,
                Btn::Ocr => FinishAction::Ocr,
                _ => FinishAction::Pin,
            };
            // 交给 finish_capture 在消息循环里处理（它会销毁窗口或保持编辑）
            let hwnd = OVERLAY_HWND.load(Ordering::SeqCst) as HWND;
            unsafe {
                PostMessageW(hwnd, WM_FINISH, finish.tag() as usize, 0);
            }
        }
        Btn::Emoji => {
            commit_text(app);
            app.tool = Tool::Move;
            if app.popup == Some(Group::More) {
                app.popup = Some(Group::Collect);
            } else {
                app.popup = if app.popup == Some(Group::Collect) {
                    None
                } else {
                    Some(Group::Collect)
                };
            }
        }
        Btn::CollectEmoji => {
            commit_text(app);
            app.popup = None;
            app.tool = Tool::Move;
            // 不关窗口：收藏是"顺手存一张"，存完接着修图
            match compose(app) {
                Ok(frame) => {
                    let max = if app.config.emoji_auto_compress {
                        app.config.emoji_max_px
                    } else {
                        u32::MAX
                    };
                    match clippin_capture::screen::to_png_bytes(&frame)
                        .ok()
                        .map(|bytes| clippin_core::emoji::import_png(&bytes, max, None))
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
            commit_text(app);
            app.popup = None;
            app.tool = Tool::Move;
            // 快速保存：不弹对话框，按配置的收藏夹目录直接落一张原图
            match compose(app) {
                Ok(frame) => match save_to_collect_dir(app, &frame) {
                    Ok(path) => app.hint = Some(format!("已存入收藏夹：{}", path.display())),
                    Err(err) => app.hint = Some(format!("保存失败: {err}")),
                },
                Err(err) => app.hint = Some(format!("保存失败: {err}")),
            }
        }
        Btn::Scroll => {
            commit_text(app);
            app.popup = None;
            app.tool = Tool::Move;
            let hwnd = OVERLAY_HWND.load(Ordering::SeqCst) as HWND;
            if app.phase == Phase::Scrolling {
                finish_scroll(app, hwnd);
            } else {
                let _ = start_scroll(app, hwnd);
            }
        }
        Btn::Close => {
            app.popup = None;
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
#[allow(dead_code)]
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
#[allow(dead_code)]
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

/// 滚动长截图期间的诊断日志：只有设了 CLIPPIN_SCROLL_DEBUG=1 才写文件。
fn scroll_dbg(line: String) {
    if std::env::var("CLIPPIN_SCROLL_DEBUG").is_err() {
        return;
    }
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(std::env::temp_dir().join("clippin-scroll.log"))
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
        let dx = find_shift_x(
            prev.bits(),
            fresh.bits(),
            fw as usize,
            fh as usize,
            stride,
            right,
        );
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
        scroll_dbg(format!(
            "v fresh_h={fh} used={} footer={footer} shift={shift}",
            scroll.used
        ));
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
                    BitBlt(
                        buf.dc,
                        0,
                        scroll.used,
                        fw,
                        append,
                        fresh.dc,
                        0,
                        src_y,
                        SRCCOPY,
                    );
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
        scroll_dbg(format!(
            "h fresh_w={fw} used={} right={right} shift={shift}",
            scroll.used
        ));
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
        hash = (hash
            ^ u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
                as u64)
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
            app.sel = Some((x0, y0, x0 + first.width as i32, y0 + first.height as i32));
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

#[allow(clippy::items_after_test_module)]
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
        annotate::draw_spotlights(out.dc, (x0, y0, x1, y1), (x0, y0), &app.shapes, app.draft.as_ref());
        for shape in &app.shapes {
            shape.draw(out.dc, (x0, y0), &sample);
        }
        if let Some(draft) = app.draft.as_ref() {
            draft.draw(out.dc, (x0, y0), &sample);
        }
    }
    Ok(out.to_frame(app.origin.0 + x0, app.origin.1 + y0))
}

fn set_overlay_hint(message: &str) {
    if let Some(app) = APP.get() {
        if let Ok(mut app) = app.lock() {
            app.hint = Some(message.to_owned());
        }
    }
    log(message);
}

fn finish_capture(hwnd: HWND, action: FinishAction) {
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

    let Some((frame, config)) = composed else {
        return;
    };
    let save_dir = config.save_dir();
    let rules = FinishRules {
        auto_save: config.capture_auto_save,
        copy_to_clipboard: config.capture_to_clipboard,
        copy_path_after_save: config.copy_path_after_save,
        store_images: config.store_images,
        quick_dir_ready: interaction::validate_quick_save_dir(&save_dir).is_ok(),
        save_dialog_available: paths::sibling_exe("clippin-save").exists(),
    };
    let plan = match interaction::plan_finish(action, rules) {
        Ok(plan) => plan,
        Err(err) => {
            set_overlay_hint(&err);
            unsafe {
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            return;
        }
    };

    // OCR 不入库、不碰剪贴板，直接把图交给识别窗口
    if plan.ocr {
        if let Err(err) = spawn_ocr(&frame) {
            set_overlay_hint(&format!("打开识别窗口失败: {err}"));
            unsafe {
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            return;
        }
        unsafe { DestroyWindow(hwnd) };
        return;
    }

    let mut errors = Vec::new();
    let mut saved: Option<String> = None;
    match plan.save {
        interaction::SaveMode::None => {}
        interaction::SaveMode::Dialog => match save_with_dialog(hwnd, &frame) {
            Ok(Some(path)) => saved = Some(path),
            Ok(None) => {
                // 另存为取消：回到编辑，不关闭选区、不写库、不碰剪贴板
                unsafe {
                    ShowWindow(hwnd, SW_SHOW);
                    SetForegroundWindow(hwnd);
                }
                set_overlay_hint("已取消保存，继续编辑");
                return;
            }
            Err(err) => {
                unsafe {
                    ShowWindow(hwnd, SW_SHOW);
                    SetForegroundWindow(hwnd);
                }
                set_overlay_hint(&format!("保存失败: {err}"));
                return;
            }
        },
        interaction::SaveMode::QuickDir => {
            // 写入失败可重试一次；仍失败则按计划回到错误提示
            let attempts = if plan.allow_save_retry { 2 } else { 1 };
            let mut last_err: Option<anyhow::Error> = None;
            for _ in 0..attempts {
                match save_to_file(&config, &frame) {
                    Ok(path) => {
                        saved = Some(path);
                        last_err = None;
                        break;
                    }
                    Err(err) => last_err = Some(err),
                }
            }
            if let Some(err) = last_err {
                if plan.requires_save_success {
                    set_overlay_hint(&format!("保存失败（已重试 {attempts} 次）: {err}"));
                    unsafe {
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                    }
                    return;
                } else {
                    errors.push(format!("自动保存失败: {err}"));
                }
            }
        }
    }
    if plan.requires_save_success && saved.is_none() {
        set_overlay_hint("保存未完成，保持在编辑状态");
        unsafe {
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
        return;
    }

    // 剪贴板只装一样东西：显式复制图片优先；保存后复制路径按计划，不覆盖显式复制
    let mut copied_image = false;
    let mut copy_path = false;
    if plan.copy_path {
        if let Some(path) = &saved {
            if let Err(err) = clipboard::write_text(path) {
                errors.push(format!("路径入剪贴板失败: {err}"));
            } else {
                copy_path = true;
            }
        }
    } else if plan.copy_image {
        // 先登记回声（按 BGRA 像素指纹），再写剪贴板：daemon 的剪贴板监听会精确吞掉这次
        // 回声，图片只由下方 push_to_daemon 一条路径入库；写入失败则撤销登记。
        let mut echo_hash: Option<String> = None;
        if config.store_images && frame.width > 0 && frame.height > 0 {
            let hash =
                clippin_core::image_util::fingerprint_bgra(&frame.bgra, frame.width, frame.height);
            if matches!(
                ipc::call(&ipc::Request::EchoRegister {
                    hash: hash.clone(),
                    text: String::new(),
                }),
                Ok(ipc::Response::Ok)
            ) {
                echo_hash = Some(hash);
            }
        }
        if let Err(err) = clipboard::write_image_bgra(&frame.bgra, frame.width, frame.height) {
            if let Some(hash) = echo_hash {
                let _ = ipc::call(&ipc::Request::EchoRevoke {
                    hash,
                    text: String::new(),
                });
            }
            errors.push(format!("复制失败: {err}"));
        } else {
            copied_image = true;
        }
    }

    if plan.pin_after {
        if let Some(path) = &saved {
            if !spawn_pin(path, Some((frame.x, frame.y))) {
                errors.push("贴图失败：找不到 clippin-pin.exe".to_owned());
            }
        }
    }

    let mut history_error: Option<String> = None;
    if plan.history {
        if let Err(err) = push_to_daemon(&frame) {
            history_error = Some(format!("{err:#}"));
            errors.push(format!("入库失败: {err:#}"));
        }
    }

    // 气泡提示：点一下直接打开刚存的文件
    if config.notify_after_capture {
        let (title, text) = if let Some(reason) = &history_error {
            if copied_image {
                ("已复制，未入历史", reason.clone())
            } else if let Some(path) = &saved {
                ("截图已保存，未入历史", format!("{path}\n{reason}"))
            } else {
                ("截图完成，未入历史", reason.clone())
            }
        } else if let Some(path) = &saved {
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
    unsafe { DestroyWindow(hwnd) };
}

pub(crate) fn log(message: &str) {
    clippin_core::logging::log_line("overlay", message);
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

/// 手动保存：拉起 clippin-save 那个 PixPin 式的保存窗口，让它选路径 / 格式 / 缩放。
/// 返回 Ok(None) 表示用户点了取消。
/// 用专属目录独占写临时 PNG 交给 `clippin-ocr.exe`；启动失败时父进程立即回收。
/// OCR 窗口只回收符合自有命名与归属的文件，外部命令行传入的文件保持只读。
fn spawn_ocr(frame: &Frame) -> Result<()> {
    let exe = paths::sibling_exe("clippin-ocr");
    if !exe.exists() {
        return Err(anyhow::anyhow!("找不到 clippin-ocr.exe"));
    }
    static OCR_SEQ: AtomicU64 = AtomicU64::new(1);
    let dir = clippin_core::temp_image::ocr_temp_dir();
    let bytes = clippin_capture::screen::to_png_bytes(frame)?;
    let seq = OCR_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = clippin_core::temp_image::create_owned(&dir, std::process::id(), seq, &bytes)
        .context("写临时 PNG 失败")?;
    match std::process::Command::new(&exe).arg(&tmp).spawn() {
        Ok(_) => Ok(()),
        Err(err) => {
            let _ = clippin_core::temp_image::release_owned(&dir, &tmp);
            Err(err).context("启动识别窗口失败")
        }
    }
}

fn save_with_dialog(hwnd: HWND, frame: &Frame) -> Result<Option<String>> {
    let exe = paths::sibling_exe("clippin-save");
    if !exe.exists() {
        // 保存窗口缺失时绝不静默快速落盘，保持覆盖层让用户看到错误
        return Err(anyhow::anyhow!("找不到 clippin-save.exe，未保存"));
    }

    let stamp = clippin_core::timefmt::now()
        .iso_minute()
        .replace([':', '-', ' '], "");
    let tmp =
        std::env::temp_dir().join(format!("clippin-save-{stamp}-{}.png", std::process::id()));
    let out =
        std::env::temp_dir().join(format!("clippin-save-{stamp}-{}.txt", std::process::id()));
    let bytes = clippin_capture::screen::to_png_bytes(frame)?;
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

/// 独占写入 incoming 的临时 PNG，再按 v2 协议只传文件名交接；
/// 失败时由 handoff 清理自己的文件并返回错误供界面提示“已复制、未入历史”。
fn push_to_daemon(frame: &Frame) -> Result<()> {
    let dir = paths::incoming_dir();
    let bytes = clippin_capture::screen::to_png_bytes(frame)?;
    let name = handoff::unique_name(std::process::id(), handoff::next_seq());
    handoff::deliver(
        &dir,
        &name,
        &bytes,
        frame.width,
        frame.height,
        |name, width, height| {
            ipc::call(&ipc::Request::HandoffImage {
                name: name.to_owned(),
                width,
                height,
            })
        },
    )
}

fn spawn_pin(path: &str, pos: Option<(i32, i32)>) -> bool {
    let exe = paths::sibling_exe("clippin-pin");
    if !exe.exists() {
        return false;
    }
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(path);
    if let Some((x, y)) = pos {
        cmd.arg("--pos").arg(format!("{x},{y}"));
    }
    cmd.spawn().is_ok()
}

// ---------------------------------------------------------------- 绘制

unsafe fn paint(hdc: HDC, app: &mut App) {
    // 双缓冲：整屏画进后备 DIB 再一次性 BitBlt，拖框不闪。
    let back_dc = app.back.dc;
    paint_into(back_dc, app);
    BitBlt(hdc, 0, 0, app.width, app.height, app.back.dc, 0, 0, SRCCOPY);
}

unsafe fn paint_into(hdc: HDC, app: &mut App) {
    let (w, h) = (app.width, app.height);
    let dim = (app.config.overlay_dim.clamp(0.0, 0.9) * 255.0) as u8;

    // 滚动模式：把最新抓到的一帧贴在选区里，让用户看得见下方窗口正在滚
    if app.phase == Phase::Scrolling {
        BitBlt(hdc, 0, 0, w, h, app.canvas.dc, 0, 0, SRCCOPY);
        let scroll_info = app.scroll.as_ref().map(|scroll| {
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
            (scroll.rect, scroll.used)
        });
        if let Some((rect, used)) = scroll_info {
            let (x0, _, _, y1) = rect;
            draw_selection_frame(hdc, rect, app);
            let tip = format!(
                "滚动捕获中 · 已拼 {} px · 滚轮滚动下方内容 · Enter / Esc 结束",
                used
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
                annotate::draw_spotlights(
                    hdc,
                    (x0, y0, x1, y1),
                    (0, 0),
                    &app.shapes,
                    app.draft.as_ref(),
                );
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
                        outline(
                            hdc,
                            (bx0 - 4, by0 - 4, bx1 + 4, by1 + 4),
                            [255, 255, 255],
                            1,
                        );
                    }
                }
                let over_bar = toolbar::layout(app).is_some_and(|bar| bar.contains(app.cursor));
                if app.tool == Tool::Picker && !over_bar {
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
                let tip = if app.win_stack.len() > 1 {
                    format!(
                        "单击选中 · 滚轮切换父/子层级 ({}/{}) · 拖动自选 · 双击全屏 · Esc 退出",
                        app.win_depth + 1,
                        app.win_stack.len()
                    )
                } else {
                    "单击选中此区域 · 拖动可自选区域 · 双击全屏 · C 复制色值 · Esc 退出".to_owned()
                };
                let ty = (y1 + 8).min(h - 26);
                annotate::label(hdc, (x0 + 2).max(12), ty, &tip, 15, [235, 235, 235]);
            } else {
                dim_rect(hdc, 0, 0, w, y0_or_0(h), dim);
                crosshair(hdc, app.cursor);
                let tip = app
                    .hint
                    .as_deref()
                    .unwrap_or("拖动选择区域 · 单击选窗口 · 双击全屏 · C 复制色值 · Esc 退出");
                let x = (w / 2 - 230).max(12);
                annotate::label(hdc, x, app.height / 2 + 48, tip, 18, [235, 235, 235]);
            }
        }
    }

    if app.phase == Phase::Selecting {
        magnifier(hdc, app);
        if let Some(hint) = app.hint.as_deref() {
            annotate::label(hdc, 16, (h - 32).max(12), hint, 14, [235, 235, 235]);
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
                glass::blend_round(
                    bits,
                    stride,
                    w,
                    h,
                    tint.rect,
                    tint.radius,
                    tint.rgb,
                    tint.alpha,
                );
            }
            for glyph in &d.glyphs {
                glass::blend_icon(
                    bits,
                    stride,
                    w,
                    h,
                    glyph.ch,
                    glyph.rect,
                    glyph.size,
                    glyph.rgb,
                );
            }
            for text in &d.texts {
                glass::caption_aligned(
                    hdc,
                    text.rect,
                    &text.body,
                    text.size,
                    text.rgb,
                    text.left_align,
                );
            }
            for img in &d.images {
                draw_image_scaled(hdc, img.rect, &img.bgra, img.w, img.h);
            }
        }
    }
}

/// 把 BGRA 图片按目标矩形缩放贴出（贴纸缩略图用，透明 PNG 预乘 alpha）。
unsafe fn draw_image_scaled(
    hdc: windows_sys::Win32::Graphics::Gdi::HDC,
    r: (i32, i32, i32, i32),
    bgra: &[u8],
    w: u32,
    h: u32,
) {
    let Ok(src) = clippin_capture::dib::Dib::new(w.max(1), h.max(1)) else {
        return;
    };
    let mut premul = bgra.to_vec();
    clippin_capture::dib::premultiply(&mut premul);
    src.copy_from(&premul);
    let blend = windows_sys::Win32::Graphics::Gdi::BLENDFUNCTION {
        BlendOp: 0,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: windows_sys::Win32::Graphics::Gdi::AC_SRC_ALPHA as u8,
    };
    windows_sys::Win32::Graphics::Gdi::AlphaBlend(
        hdc,
        r.0,
        r.1,
        r.2 - r.0,
        r.3 - r.1,
        src.dc,
        0,
        0,
        w as i32,
        h as i32,
        blend,
    );
}

fn format_color(rgb: [u8; 3], rgb_mode: bool) -> String {
    if rgb_mode {
        format!("rgb({}, {}, {})", rgb[0], rgb[1], rgb[2])
    } else {
        format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
    }
}

fn y0_or_0(h: i32) -> i32 {
    h
}

/// 橡皮擦：擦除命中的最顶层标注并压进 redo（Ctrl+Z 可还原）。
fn erase_at(app: &mut App, pt: (i32, i32)) {
    if let Some(idx) = app.hit_shape(pt) {
        let removed = app.shapes.remove(idx);
        app.redo.push(removed);
        app.renumber();
        app.selected = None;
    }
}

/// 紧凑型 PixPin 风格取色放大镜：无嵌套黑底，圆角半透明深色卡片 + 9×9 放大网格 + 透明文字。
unsafe fn magnifier(hdc: HDC, app: &mut App) {
    const N: i32 = 9;
    const Z: i32 = 12;
    let grid = N * Z; // 108px
    let pad = 6;
    let card_w = grid + pad * 2; // 120px
    let card_h = grid + pad * 2 + 34; // 154px
    let (cx, cy) = app.cursor;
    let ox = if cx + 22 + card_w <= app.width - 8 {
        cx + 22
    } else {
        (cx - 22 - card_w).max(8)
    };
    let oy = if cy + 22 + card_h <= app.height - 8 {
        cy + 22
    } else {
        (cy - 22 - card_h).max(8)
    };

    let (w, h, stride) = (app.width, app.height, app.back.stride);
    let rgb = app.sample(cx, cy);
    {
        let bits = app.back.bits_mut();
        // 柔和阴影 + 细边 + 圆角深灰底
        glass::blend_round(
            bits,
            stride,
            w,
            h,
            (ox - 2, oy + 2, ox + card_w + 2, oy + card_h + 4),
            10,
            [0, 0, 0],
            60,
        );
        glass::blend_round(
            bits,
            stride,
            w,
            h,
            (ox, oy, ox + card_w, oy + card_h),
            8,
            [0x3E, 0x48, 0x56],
            245,
        );
        glass::blend_round(
            bits,
            stride,
            w,
            h,
            (ox + 1, oy + 1, ox + card_w - 1, oy + card_h - 1),
            7,
            [0x1A, 0x1E, 0x24],
            236,
        );
        // 底部色块小圆角方块
        let sw_x = ox + pad;
        let sw_y = oy + pad + grid + 6;
        glass::blend_round(
            bits,
            stride,
            w,
            h,
            (sw_x, sw_y, sw_x + 12, sw_y + 12),
            3,
            [255, 255, 255],
            220,
        );
        glass::blend_round(
            bits,
            stride,
            w,
            h,
            (sw_x + 1, sw_y + 1, sw_x + 11, sw_y + 11),
            2,
            rgb,
            255,
        );
    }

    let gx = ox + pad;
    let gy = oy + pad;
    fill_rect(hdc, (gx, gy, gx + grid, gy + grid), [0, 0, 0]);
    SetStretchBltMode(hdc, COLORONCOLOR);
    StretchBlt(
        hdc,
        gx,
        gy,
        grid,
        grid,
        app.canvas.dc,
        cx - N / 2,
        cy - N / 2,
        N,
        N,
        SRCCOPY,
    );
    outline(hdc, (gx, gy, gx + grid, gy + grid), [0x38, 0x44, 0x54], 1);

    // 中心细十字 + 中心像素白黑双框（深浅底都清晰）
    let cell_x = gx + (N / 2) * Z;
    let cell_y = gy + (N / 2) * Z;
    outline(
        hdc,
        (cell_x - 1, cell_y - 1, cell_x + Z + 1, cell_y + Z + 1),
        [0x15, 0x5B, 0xD7],
        1,
    );
    outline(
        hdc,
        (cell_x, cell_y, cell_x + Z, cell_y + Z),
        [255, 255, 255],
        1,
    );

    // 底部两行透明文字：第一行色值，第二行坐标 + 快捷提示
    let col_txt = if app.picker_rgb_mode {
        format!("{},{},{}", rgb[0], rgb[1], rgb[2])
    } else {
        format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
    };
    let row1_y = gy + grid + 4;
    glass::caption(
        hdc,
        (ox + pad + 16, row1_y, ox + card_w - pad, row1_y + 16),
        &col_txt,
        12,
        [241, 245, 250],
    );
    let meta = format!("{},{} · C", cx + app.origin.0, cy + app.origin.1);
    glass::caption(
        hdc,
        (ox + pad, row1_y + 16, ox + card_w - pad, row1_y + 30),
        &meta,
        11,
        [156, 170, 190],
    );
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

unsafe fn draw_selection_frame(hdc: HDC, rect: (i32, i32, i32, i32), app: &mut App) {
    let (x0, y0, x1, y1) = rect;
    let blue = [0x26, 0x7A, 0xFF];
    let pen = CreatePen(PS_SOLID, 2, annotate::colorref(blue));
    let old_pen = SelectObject(hdc, pen);
    let old_brush = SelectObject(hdc, GetStockObject(HOLLOW_BRUSH));
    Rectangle(hdc, x0, y0, x1, y1);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen);

    // 左上角 PixPin 风格圆角胶囊：`694,322  595 × 273 px`
    let badge = format!(
        "{},{}  {} × {} px",
        x0 + app.origin.0,
        y0 + app.origin.1,
        x1 - x0,
        y1 - y0
    );
    let pill_w = (badge.len() as i32 * 7 + 18).max(96);
    let pill_h = 24;
    let pill_x = x0.clamp(6, (app.width - pill_w - 6).max(6));
    let pill_y = if y0 >= pill_h + 8 {
        y0 - pill_h - 6
    } else {
        (y0 + 6).min(app.height - pill_h - 6)
    };
    let (w, h, stride) = (app.width, app.height, app.back.stride);
    {
        let bits = app.back.bits_mut();
        glass::blend_round(
            bits,
            stride,
            w,
            h,
            (pill_x, pill_y, pill_x + pill_w, pill_y + pill_h),
            12,
            [0x1E, 0x22, 0x28],
            218,
        );
    }
    glass::caption(
        hdc,
        (pill_x, pill_y, pill_x + pill_w, pill_y + pill_h),
        &badge,
        12,
        [242, 245, 250],
    );

    // 8 个 PixPin 风格圆形拖拽手柄（白描边 + 蓝色实心），任何工具下悬停边角都可直接缩放
    if app.phase == Phase::Selecting || app.phase == Phase::Annotating {
        let h_pen = CreatePen(PS_SOLID, 2, annotate::colorref([255, 255, 255]));
        let h_brush = CreateSolidBrush(annotate::colorref(blue));
        let old_p = SelectObject(hdc, h_pen);
        let old_b = SelectObject(hdc, h_brush);
        let mx = (x0 + x1) / 2;
        let my = (y0 + y1) / 2;
        let r = 4;
        for (cx, cy) in [
            (x0, y0),
            (mx, y0),
            (x1, y0),
            (x1, my),
            (x1, y1),
            (mx, y1),
            (x0, y1),
            (x0, my),
        ] {
            Ellipse(hdc, cx - r, cy - r, cx + r + 1, cy + r + 1);
        }
        SelectObject(hdc, old_b);
        SelectObject(hdc, old_p);
        DeleteObject(h_brush);
        DeleteObject(h_pen);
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
